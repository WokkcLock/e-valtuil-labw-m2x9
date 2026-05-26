use sea_orm::{
    ColumnTrait, DatabaseBackend, DatabaseConnection,
    EntityTrait, FromQueryResult, QueryFilter, QueryOrder, Statement,
};
use sea_orm::sea_query::Expr;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::entities;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::providers::build_provider;
use crate::modules::translation::rate_limiter::SharedLlmRateLimiter;
use crate::modules::translation::service::TranslationService;

pub async fn run_worker(
    db: DatabaseConnection,
    cache: TranslationCache,
    config: Config,
    llm_limiter: SharedLlmRateLimiter,
    cancel: CancellationToken,
) {
    tracing::info!("translation worker started");

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::info!("translation worker shutting down, recovering running jobs");
                recover_running_jobs(&db).await;
                break;
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                if let Err(e) = poll_and_execute(&db, &cache, &config, &llm_limiter).await {
                    tracing::error!("worker poll error: {:?}", e);
                }
            }
        }
    }
}

async fn recover_running_jobs(db: &DatabaseConnection) {
    let now = chrono::Utc::now().timestamp();
    let result = entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value("queued"),
        )
        .col_expr(
            entities::translation_jobs::Column::Progress,
            Expr::value(0.0_f64),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Status.eq("running"))
        .exec(db)
        .await;

    match result {
        Ok(result) => {
            if result.rows_affected > 0 {
                tracing::info!(
                    "recovered {} running jobs back to queued",
                    result.rows_affected
                );
            }
        }
        Err(e) => tracing::error!("failed to recover jobs: {:?}", e),
    }
}

#[derive(FromQueryResult)]
struct ClaimedJob {
    id: String,
    user_id: String,
    novel_id: String,
    start_idx: i64,
    end_idx: i64,
}

/// User translation settings resolved for the worker
struct UserSettings {
    target_language: String,
    extra_params: serde_json::Value,
}

fn merge_json(base: serde_json::Value, overlay: serde_json::Value) -> serde_json::Value {
    match (base, overlay) {
        (serde_json::Value::Object(mut b), serde_json::Value::Object(o)) => {
            for (k, ov) in o {
                let bv = b.remove(&k).unwrap_or(serde_json::Value::Null);
                b.insert(k, merge_json(bv, ov));
            }
            serde_json::Value::Object(b)
        }
        (_, overlay_other) => overlay_other,
    }
}

async fn resolve_user_settings(
    db: &DatabaseConnection,
    user_id: &str,
    config: &Config,
) -> UserSettings {
    match entities::user_translation_settings::Entity::find_by_id(user_id)
        .one(db)
        .await
    {
        Ok(Some(s)) => {
            let extra = serde_json::from_str(&s.extra_params).unwrap_or_else(|_| serde_json::json!({}));
            UserSettings {
                target_language: s.target_language,
                extra_params: extra,
            }
        }
        _ => UserSettings {
            target_language: config.translation_target_language.clone(),
            extra_params: serde_json::json!({}),
        },
    }
}

async fn poll_and_execute(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    config: &Config,
    llm_limiter: &SharedLlmRateLimiter,
) -> Result<(), sea_orm::DbErr> {
    // Atomically claim one queued job (raw SQL — SeaORM can't express subquery in UPDATE)
    let claimed = ClaimedJob::find_by_statement(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        r#"UPDATE translation_jobs SET status = 'running', updated_at = (unixepoch())
           WHERE id = (SELECT id FROM translation_jobs WHERE status = 'queued' ORDER BY created_at LIMIT 1)
           RETURNING id, user_id, novel_id, start_idx, end_idx"#,
        [],
    ))
    .one(db)
    .await?;

    let job = match claimed {
        Some(j) => j,
        None => return Ok(()),
    };

    tracing::info!("worker claimed job {} for novel {}", job.id, job.novel_id);

    // Resolve user settings (target_language, extra_params)
    let user_settings = resolve_user_settings(db, &job.user_id, config).await;

    // Resolve novel source language
    let source_lang = match entities::novels::Entity::find_by_id(&job.novel_id)
        .one(db)
        .await?
    {
        Some(novel) => novel.source_language.unwrap_or_else(|| "auto-detect".to_string()),
        None => "auto-detect".to_string(),
    };

    tracing::info!(
        job = %job.id,
        novel = %job.novel_id,
        source_lang = %source_lang,
        target_lang = %user_settings.target_language,
        chapter_range = %format!("{}..{}", job.start_idx, if job.end_idx < 0 { "end".to_string() } else { job.end_idx.to_string() }),
        "job details",
    );

    // Get chapters to translate
    let mut query = entities::chapters_or_pages::Entity::find()
        .filter(entities::chapters_or_pages::Column::NovelId.eq(&job.novel_id));

    if job.start_idx > 0 {
        query = query.filter(entities::chapters_or_pages::Column::Idx.gte(job.start_idx));
    }
    if job.end_idx >= 0 {
        query = query.filter(entities::chapters_or_pages::Column::Idx.lte(job.end_idx));
    }

    let chapters = query
        .order_by_asc(entities::chapters_or_pages::Column::Idx)
        .all(db)
        .await?;

    let total = chapters.len() as f64;
    if total == 0.0 {
        finish_job(db, &job.id, "done", 1.0, None).await?;
        return Ok(());
    }

    let max_concurrent = config.prefetch_concurrency.max(1) as usize;
    let provider_cfg = config.active_provider().clone();
    let resolved_model = config.resolve_model_config(None);
    let model = resolved_model.model;
    let temperature = resolved_model.temperature;
    let target_lang = user_settings.target_language.clone();
    let extra_params = merge_json(resolved_model.extra_params, user_settings.extra_params.clone());

    tracing::info!(
        job = %job.id,
        max_concurrent,
        model = %model,
        "section concurrency limit",
    );

    let mut completed = 0usize;
    let mut last_error: Option<String> = None;

    for chapter in &chapters {
        tracing::debug!(
            job = %job.id,
            chapter_idx = chapter.idx,
            chapter_title = %chapter.title.as_deref().unwrap_or("(untitled)"),
            "processing chapter",
        );

        let chapter_sections = entities::sections::Entity::find()
            .filter(entities::sections::Column::ChapterId.eq(&chapter.id))
            .filter(entities::sections::Column::Status.eq("active"))
            .order_by_asc(entities::sections::Column::Idx)
            .all(db)
            .await?;

        tracing::debug!(
            job = %job.id,
            chapter_idx = chapter.idx,
            section_count = chapter_sections.len(),
            "chapter sections loaded",
        );

        // Translate sections with bounded concurrency
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(max_concurrent));
        let mut tasks = tokio::task::JoinSet::new();

        for sec in chapter_sections {
            let permit = semaphore.clone().acquire_owned().await.unwrap();
            let db_clone = db.clone();
            let cache_clone = cache.clone();
            let user_id = job.user_id.clone();
            let model = model.clone();
            let provider_cfg = provider_cfg.clone();
            let temperature = temperature;
            let source_lang = source_lang.clone();
            let target_lang = target_lang.clone();
            let extra_params = extra_params.clone();
            let limiter_clone = llm_limiter.clone();

            tasks.spawn(async move {
                let _permit = permit;
                let provider = build_provider(&provider_cfg);
                let service = TranslationService::new(&db_clone, &cache_clone, provider.as_ref())
                    .with_limiter(&limiter_clone);
                let result = service.translate_section(
                    &sec, &user_id, false, &model,
                    temperature, &source_lang, &target_lang, &extra_params,
                ).await;
                (sec.id, result)
            });
        }

        while let Some(res) = tasks.join_next().await {
            match res {
                Ok((sec_id, result)) => {
                    if let Err(e) = result {
                        last_error = Some(format!("{:?}", e));
                        tracing::warn!("worker translate error for section {}: {:?}", sec_id, e);
                    }
                }
                Err(e) => {
                    last_error = Some(format!("task join error: {:?}", e));
                }
            }
        }

        completed += 1;
        let progress = completed as f64 / total;
        tracing::debug!(
            job = %job.id,
            chapter_idx = chapter.idx,
            progress = format!("{:.0}%", progress * 100.0),
            "chapter done",
        );
        update_progress(db, &job.id, progress).await?;
    }

    let (final_status, final_progress) = if completed == chapters.len() {
        ("done", 1.0)
    } else {
        ("failed", completed as f64 / total)
    };

    finish_job(db, &job.id, final_status, final_progress, last_error).await?;
    tracing::info!(
        job = %job.id,
        status = final_status,
        progress = format!("{:.0}%", final_progress * 100.0),
        "job finished",
    );
    Ok(())
}

async fn update_progress(
    db: &DatabaseConnection,
    job_id: &str,
    progress: f64,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Progress,
            Expr::value(progress),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}

async fn finish_job(
    db: &DatabaseConnection,
    job_id: &str,
    status: &str,
    progress: f64,
    error: Option<String>,
) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    entities::translation_jobs::Entity::update_many()
        .col_expr(
            entities::translation_jobs::Column::Status,
            Expr::value(status),
        )
        .col_expr(
            entities::translation_jobs::Column::Progress,
            Expr::value(progress),
        )
        .col_expr(
            entities::translation_jobs::Column::ErrorMessage,
            Expr::value(error),
        )
        .col_expr(
            entities::translation_jobs::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::translation_jobs::Column::Id.eq(job_id))
        .exec(db)
        .await?;
    Ok(())
}
