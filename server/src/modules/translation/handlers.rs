use axum::extract::State;
use axum::response::Response;

use crate::error::AppResult;
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;
use super::providers::openai_chat::OpenAIChatProvider;
use super::providers::openai_responses::OpenAIResponsesProvider;
use super::service::TranslationService;

pub async fn instant_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<InstantTranslationRequest>,
) -> AppResult<Response> {
    let api_mode = req.api_mode.as_deref().unwrap_or("chat");
    let timeout = state.config.openai_timeout_seconds;

    let result = if api_mode == "responses" {
        let provider = OpenAIResponsesProvider::new(
            &state.config.openai_api_key,
            &state.config.openai_base_url,
            timeout,
        );
        let service = TranslationService::new(
            &state.pool,
            &state.translation_cache,
            &provider,
        );
        service.translate(&req, &auth_user.user.id).await?
    } else {
        let provider = OpenAIChatProvider::new(
            &state.config.openai_api_key,
            &state.config.openai_base_url,
            timeout,
        );
        let service = TranslationService::new(
            &state.pool,
            &state.translation_cache,
            &provider,
        );
        service.translate(&req, &auth_user.user.id).await?
    };

    Ok(crate::error::ApiResponse::success_with(result))
}

// --- Glossary CRUD ---

pub async fn list_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params.get("novel_id");

    let entries: Vec<GlossaryEntry> = if let Some(nid) = novel_id {
        sqlx::query_as(
            "SELECT * FROM translation_glossary WHERE user_id = ? AND (novel_id = ? OR novel_id IS NULL) ORDER BY updated_at DESC",
        )
        .bind(&auth_user.user.id)
        .bind(nid)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT * FROM translation_glossary WHERE user_id = ? ORDER BY updated_at DESC",
        )
        .bind(&auth_user.user.id)
        .fetch_all(&state.pool)
        .await?
    };

    Ok(crate::error::ApiResponse::success_with(entries))
}

pub async fn create_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<CreateGlossaryRequest>,
) -> AppResult<Response> {
    let id = format!("tg_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();
    let term_type = req.term_type.unwrap_or_else(|| "term".to_string());

    sqlx::query(
        "INSERT INTO translation_glossary (id, user_id, novel_id, source_term, target_term, term_type, note, version, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, 1, ?)",
    )
    .bind(&id)
    .bind(&auth_user.user.id)
    .bind(&req.novel_id)
    .bind(&req.source_term)
    .bind(&req.target_term)
    .bind(&term_type)
    .bind(&req.note)
    .bind(now)
    .execute(&state.pool)
    .await?;

    if let Some(ref nid) = req.novel_id {
        state.translation_cache.invalidate_by_novel(nid).await?;
    } else {
        state.translation_cache.invalidate_by_novel("%").await.ok();
    }

    let entry: GlossaryEntry = sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    Ok(crate::error::ApiResponse::success_with(entry))
}

pub async fn update_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
    axum::Json(req): axum::Json<UpdateGlossaryRequest>,
) -> AppResult<Response> {
    let existing: GlossaryEntry = sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ? AND user_id = ?")
        .bind(&entry_id)
        .bind(&auth_user.user.id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("glossary_entry_not_found".into()))?;

    let now = chrono::Utc::now().timestamp();
    let source = req.source_term.unwrap_or(existing.source_term);
    let target = req.target_term.unwrap_or(existing.target_term);
    let tt = req.term_type.unwrap_or(existing.term_type);
    let note = req.note.or(existing.note);

    sqlx::query(
        "UPDATE translation_glossary SET source_term = ?, target_term = ?, term_type = ?, note = ?, version = version + 1, updated_at = ? WHERE id = ?",
    )
    .bind(&source)
    .bind(&target)
    .bind(&tt)
    .bind(&note)
    .bind(now)
    .bind(&entry_id)
    .execute(&state.pool)
    .await?;

    if let Some(ref nid) = existing.novel_id {
        state.translation_cache.invalidate_by_novel(nid).await?;
    } else {
        state.translation_cache.invalidate_by_novel("%").await.ok();
    }

    let entry: GlossaryEntry = sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ?")
        .bind(&entry_id)
        .fetch_one(&state.pool)
        .await?;

    Ok(crate::error::ApiResponse::success_with(entry))
}

pub async fn delete_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let existing: GlossaryEntry = sqlx::query_as("SELECT * FROM translation_glossary WHERE id = ? AND user_id = ?")
        .bind(&entry_id)
        .bind(&auth_user.user.id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("glossary_entry_not_found".into()))?;

    sqlx::query("DELETE FROM translation_glossary WHERE id = ?")
        .bind(&entry_id)
        .execute(&state.pool)
        .await?;

    if let Some(ref nid) = existing.novel_id {
        state.translation_cache.invalidate_by_novel(nid).await?;
    } else {
        state.translation_cache.invalidate_by_novel("%").await.ok();
    }

    Ok(crate::error::ApiResponse::success())
}

// --- Prefetch / Retranslate / Job Status (stubs) ---

pub async fn prefetch_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<PrefetchRequest>,
) -> AppResult<Response> {
    let start_idx = req.start_idx.unwrap_or(0);
    let end_idx = req.end_idx.unwrap_or(-1);

    // Check for existing queued/running job (dedup)
    let existing: Option<TranslationJob> = sqlx::query_as(
        "SELECT * FROM translation_jobs WHERE user_id = ? AND novel_id = ? AND status IN ('queued', 'running') ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&auth_user.user.id)
    .bind(&req.novel_id)
    .fetch_optional(&state.pool)
    .await?;

    if let Some(job) = existing {
        return Ok(crate::error::ApiResponse::success_with(PrefetchResponse {
            job_id: job.id,
            status: job.status,
        }));
    }

    let id = format!("tj_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

    sqlx::query(
        "INSERT INTO translation_jobs (id, user_id, novel_id, start_idx, end_idx, batch_chars, concurrency, status, progress, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, 'queued', 0.0, ?, ?)",
    )
    .bind(&id)
    .bind(&auth_user.user.id)
    .bind(&req.novel_id)
    .bind(start_idx)
    .bind(end_idx)
    .bind(state.config.prefetch_batch_chars)
    .bind(state.config.prefetch_concurrency)
    .bind(now)
    .bind(now)
    .execute(&state.pool)
    .await?;

    Ok(crate::error::ApiResponse::success_with(PrefetchResponse {
        job_id: id,
        status: "queued".to_string(),
    }))
}

pub async fn retranslate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<RetranslateRequest>,
) -> AppResult<Response> {
    if req.segment_keys.len() > 50 {
        return Err(crate::error::AppError::BadRequest(
            "too_many_segments_max_50".into(),
        ));
    }

    let timeout = state.config.openai_timeout_seconds;
    let provider = OpenAIChatProvider::new(
        &state.config.openai_api_key,
        &state.config.openai_base_url,
        timeout,
    );
    let service = TranslationService::new(&state.pool, &state.translation_cache, &provider);

    let mut results = Vec::with_capacity(req.segment_keys.len());

    for key in &req.segment_keys {
        // Invalidate specific segment cache
        state
            .translation_cache
            .invalidate_segment(
                &req.novel_id,
                &key.chapter_or_page_id,
                key.range_start,
                key.range_end,
            )
            .await?;

        // Fetch source text from chapter
        let chapter: Option<(String,)> = sqlx::query_as(
            "SELECT source_text FROM chapters_or_pages WHERE id = ?",
        )
        .bind(&key.chapter_or_page_id)
        .fetch_optional(&state.pool)
        .await?;

        let source_text = chapter
            .map(|(t,)| {
                let start = (key.range_start as usize).min(t.len());
                let end = (key.range_end as usize).min(t.len());
                t[start..end].to_string()
            })
            .unwrap_or_default();

        let instant_req = InstantTranslationRequest {
            novel_id: req.novel_id.clone(),
            chapter_or_page_id: key.chapter_or_page_id.clone(),
            range_start: key.range_start,
            range_end: key.range_end,
            source_text,
            direction: None,
            provider: None,
            api_mode: None,
            model: req.model.clone(),
        };

        let result = service.translate(&instant_req, &auth_user.user.id).await?;

        results.push(RetranslateItem {
            chapter_or_page_id: key.chapter_or_page_id.clone(),
            range_start: key.range_start,
            range_end: key.range_end,
            translated_text: result.translated_text,
        });
    }

    Ok(crate::error::ApiResponse::success_with(RetranslateResponse {
        results,
    }))
}

pub async fn get_job_status(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    axum::extract::Path(job_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let job: TranslationJob = sqlx::query_as("SELECT * FROM translation_jobs WHERE id = ?")
        .bind(&job_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("job_not_found".into()))?;

    Ok(crate::error::ApiResponse::success_with(JobStatusResponse::from(job)))
}
