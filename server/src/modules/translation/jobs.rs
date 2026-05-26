use sea_orm::{
    ColumnTrait, DatabaseBackend, DatabaseConnection,
    EntityTrait, FromQueryResult, QueryFilter, QueryOrder, Statement,
};
use sea_orm::sea_query::Expr;
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::entities;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::providers::openai_chat::OpenAIChatProvider;
use crate::modules::translation::service::TranslationService;

pub async fn run_worker(
    db: DatabaseConnection,
    cache: TranslationCache,
    config: Config,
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
                if let Err(e) = poll_and_execute(&db, &cache, &config).await {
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

async fn poll_and_execute(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    config: &Config,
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

    let provider = OpenAIChatProvider::new(
        &config.openai_api_key,
        &config.openai_base_url,
        config.openai_timeout_seconds,
    );
    let service = TranslationService::new(db, cache, &provider);

    let mut completed = 0usize;
    let mut last_error: Option<String> = None;

    for chapter in &chapters {
        let chapter_sections = entities::sections::Entity::find()
            .filter(entities::sections::Column::ChapterId.eq(&chapter.id))
            .filter(entities::sections::Column::Status.eq("active"))
            .order_by_asc(entities::sections::Column::Idx)
            .all(db)
            .await?;

        for sec in &chapter_sections {
            match service.translate_section(sec, &job.user_id, false).await {
                Ok(_) => {}
                Err(e) => {
                    last_error = Some(format!("{:?}", e));
                    tracing::warn!("worker translate error for section {}: {:?}", sec.id, e);
                }
            }
        }

        completed += 1;
        let progress = completed as f64 / total;
        update_progress(db, &job.id, progress).await?;
    }

    let (final_status, final_progress) = if completed == chapters.len() {
        ("done", 1.0)
    } else {
        ("failed", completed as f64 / total)
    };

    finish_job(db, &job.id, final_status, final_progress, last_error).await?;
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
