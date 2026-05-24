use sqlx::{Row, SqlitePool};
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::providers::openai_chat::OpenAIChatProvider;
use crate::modules::translation::service::TranslationService;
use crate::modules::translation::models::InstantTranslationRequest;

pub async fn run_worker(
    pool: SqlitePool,
    cache: TranslationCache,
    config: Config,
    cancel: CancellationToken,
) {
    tracing::info!("translation worker started");

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                tracing::info!("translation worker shutting down, recovering running jobs");
                recover_running_jobs(&pool).await;
                break;
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                if let Err(e) = poll_and_execute(&pool, &cache, &config).await {
                    tracing::error!("worker poll error: {:?}", e);
                }
            }
        }
    }
}

async fn recover_running_jobs(pool: &SqlitePool) {
    let now = chrono::Utc::now().timestamp();
    match sqlx::query(
        "UPDATE translation_jobs SET status = 'queued', progress = 0.0, updated_at = ? WHERE status = 'running'",
    )
    .bind(now)
    .execute(pool)
    .await
    {
        Ok(result) => {
            if result.rows_affected() > 0 {
                tracing::info!("recovered {} running jobs back to queued", result.rows_affected());
            }
        }
        Err(e) => tracing::error!("failed to recover jobs: {:?}", e),
    }
}

async fn poll_and_execute(
    pool: &SqlitePool,
    cache: &TranslationCache,
    config: &Config,
) -> Result<(), sqlx::Error> {
    // Atomically claim one queued job
    let claimed: Option<sqlx::sqlite::SqliteRow> = sqlx::query(
        "UPDATE translation_jobs SET status = 'running', updated_at = (unixepoch()) WHERE id = (
            SELECT id FROM translation_jobs WHERE status = 'queued' ORDER BY created_at LIMIT 1
        ) RETURNING id, user_id, novel_id, start_idx, end_idx",
    )
    .fetch_optional(pool)
    .await?;

    let row = match claimed {
        Some(r) => r,
        None => return Ok(()),
    };

    let job_id: String = row.get("id");
    let user_id: String = row.get("user_id");
    let novel_id: String = row.get("novel_id");
    let start_idx: i64 = row.get("start_idx");
    let end_idx: i64 = row.get("end_idx");

    tracing::info!("worker claimed job {} for novel {}", job_id, novel_id);

    // Get chapters to translate
    let chapters: Vec<(String, i64, String)> = if start_idx == 0 && end_idx < 0 {
        sqlx::query_as(
            "SELECT id, idx, source_text FROM chapters_or_pages WHERE novel_id = ? ORDER BY idx",
        )
        .bind(&novel_id)
        .fetch_all(pool)
        .await?
    } else if start_idx > 0 && end_idx >= 0 {
        sqlx::query_as(
            "SELECT id, idx, source_text FROM chapters_or_pages WHERE novel_id = ? AND idx >= ? AND idx <= ? ORDER BY idx",
        )
        .bind(&novel_id)
        .bind(start_idx)
        .bind(end_idx)
        .fetch_all(pool)
        .await?
    } else if start_idx > 0 {
        sqlx::query_as(
            "SELECT id, idx, source_text FROM chapters_or_pages WHERE novel_id = ? AND idx >= ? ORDER BY idx",
        )
        .bind(&novel_id)
        .bind(start_idx)
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT id, idx, source_text FROM chapters_or_pages WHERE novel_id = ? AND idx <= ? ORDER BY idx",
        )
        .bind(&novel_id)
        .bind(end_idx)
        .fetch_all(pool)
        .await?
    };

    let total = chapters.len() as f64;
    if total == 0.0 {
        finish_job(pool, &job_id, "done", 1.0, None).await?;
        return Ok(());
    }

    let provider = OpenAIChatProvider::new(
        &config.openai_api_key,
        &config.openai_base_url,
        config.openai_timeout_seconds,
    );
    let service = TranslationService::new(pool, cache, &provider);

    let mut completed = 0usize;
    let mut last_error: Option<String> = None;

    for (chapter_id, _idx, source_text) in &chapters {
        let text_len = source_text.len() as i64;
        let batch_chars = config.prefetch_batch_chars as i64;

        let mut pos = 0i64;
        while pos < text_len {
            let end = std::cmp::min(pos + batch_chars, text_len);
            let segment = &source_text[pos as usize..end as usize];

            let req = InstantTranslationRequest {
                novel_id: novel_id.clone(),
                chapter_or_page_id: chapter_id.clone(),
                range_start: pos,
                range_end: end,
                source_text: segment.to_string(),
                direction: None,
                provider: None,
                api_mode: None,
                model: None,
            };

            match service.translate(&req, &user_id).await {
                Ok(_) => {}
                Err(e) => {
                    last_error = Some(format!("{:?}", e));
                    tracing::warn!("worker translate error for job {}: {:?}", job_id, e);
                }
            }

            pos = end;
        }

        completed += 1;
        let progress = completed as f64 / total;
        update_progress(pool, &job_id, progress).await?;
    }

    let (final_status, final_progress) = if completed == chapters.len() {
        ("done", 1.0)
    } else {
        ("failed", completed as f64 / total)
    };

    finish_job(pool, &job_id, final_status, final_progress, last_error).await?;
    Ok(())
}

async fn update_progress(
    pool: &SqlitePool,
    job_id: &str,
    progress: f64,
) -> Result<(), sqlx::Error> {
    let now = chrono::Utc::now().timestamp();
    sqlx::query(
        "UPDATE translation_jobs SET progress = ?, updated_at = ? WHERE id = ?",
    )
    .bind(progress)
    .bind(now)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn finish_job(
    pool: &SqlitePool,
    job_id: &str,
    status: &str,
    progress: f64,
    error: Option<String>,
) -> Result<(), sqlx::Error> {
    let now = chrono::Utc::now().timestamp();
    sqlx::query(
        "UPDATE translation_jobs SET status = ?, progress = ?, error_message = ?, updated_at = ? WHERE id = ?",
    )
    .bind(status)
    .bind(progress)
    .bind(&error)
    .bind(now)
    .bind(job_id)
    .execute(pool)
    .await?;
    Ok(())
}
