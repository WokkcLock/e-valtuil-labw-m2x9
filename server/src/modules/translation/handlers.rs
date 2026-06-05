use axum::extract::State;
use axum::response::sse::{Event, Sse};
use axum::response::Response;
use futures::stream::Stream;
use std::collections::HashSet;
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::StreamExt;

use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, Condition, EntityTrait, QueryFilter,
    QueryOrder,
};

use crate::entities;
use crate::error::AppResult;
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;

// --- Glossary CRUD ---

pub async fn list_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params.get("novel_id");

    let mut query = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::UserId.eq(&auth_user.user.id));

    if let Some(nid) = novel_id {
        query = query.filter(
            Condition::any()
                .add(entities::glossary_entries::Column::ScopeType.eq("global"))
                .add(
                    Condition::all()
                        .add(entities::glossary_entries::Column::ScopeType.eq("novel"))
                        .add(entities::glossary_entries::Column::ScopeId.eq(nid)),
                ),
        );
    }

    let entries: Vec<GlossaryEntry> = query
        .order_by_desc(entities::glossary_entries::Column::UpdatedAt)
        .all(&state.db)
        .await?
        .into_iter()
        .map(GlossaryEntry::from)
        .collect();

    Ok(crate::error::ApiResponse::success_with(entries))
}

pub async fn create_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<CreateGlossaryRequest>,
) -> AppResult<Response> {
    let id = format!("ge_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();
    let scope_type = req.scope_type.unwrap_or_else(|| "novel".to_string());
    let term_type = req.term_type.unwrap_or_else(|| "term".to_string());

    let active_model = entities::glossary_entries::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        scope_type: Set(scope_type),
        scope_id: Set(req.scope_id.clone()),
        source_term: Set(req.source_term.clone()),
        target_term: Set(req.target_term.clone()),
        term_type: Set(term_type),
        prompt_hint: Set(req.prompt_hint.clone()),
        description: Set(req.description.clone()),
        status: Set("approved".to_string()),
        origin: Set("user".to_string()),
        priority: Set(req.priority.unwrap_or(0)),
        note: Set(req.note.clone()),
        created_at: Set(now),
        updated_at: Set(now),
    };
    active_model.insert(&state.db).await?;

    let model = entities::glossary_entries::Entity::find_by_id(&id)
        .one(&state.db)
        .await?
        .unwrap();
    let entry = GlossaryEntry::from(model);

    Ok(crate::error::ApiResponse::success_with(entry))
}

pub async fn update_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
    axum::Json(req): axum::Json<UpdateGlossaryRequest>,
) -> AppResult<Response> {
    let existing = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::Id.eq(&entry_id))
        .filter(entities::glossary_entries::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("glossary_entry_not_found".into()))?;

    let now = chrono::Utc::now().timestamp();

    let mut active: entities::glossary_entries::ActiveModel = existing.into();
    if let Some(source) = req.source_term {
        active.source_term = Set(Some(source));
    }
    if let Some(target) = req.target_term {
        active.target_term = Set(Some(target));
    }
    if let Some(tt) = req.term_type {
        active.term_type = Set(tt);
    }
    if let Some(hint) = req.prompt_hint {
        active.prompt_hint = Set(Some(hint));
    }
    if let Some(desc) = req.description {
        active.description = Set(Some(desc));
    }
    if let Some(pri) = req.priority {
        active.priority = Set(pri);
    }
    if let Some(note) = req.note {
        active.note = Set(Some(note));
    }
    if let Some(status) = req.status {
        active.status = Set(status);
    }
    active.updated_at = Set(now);
    let updated = active.update(&state.db).await?;

    let entry = GlossaryEntry::from(updated);

    Ok(crate::error::ApiResponse::success_with(entry))
}

pub async fn delete_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(entry_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let _existing = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::Id.eq(&entry_id))
        .filter(entities::glossary_entries::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("glossary_entry_not_found".into()))?;

    entities::glossary_entries::Entity::delete_by_id(entry_id)
        .exec(&state.db)
        .await?;

    Ok(crate::error::ApiResponse::success())
}

// --- Prefetch / Retranslate / Job Status ---

pub async fn prefetch_translate(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<PrefetchRequest>,
) -> AppResult<Response> {
    let chapter_start = req.chapter_start_index.unwrap_or(0);
    let chapter_end = req.chapter_end_index.unwrap_or(-1);

    // 查询指定范围内未预取的章节
    let mut chapter_query = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&req.novel_id))
        .filter(entities::chapters::Column::IsPrefetch.eq(false));
    if chapter_start > 0 {
        chapter_query =
            chapter_query.filter(entities::chapters::Column::ChapterIdx.gte(chapter_start));
    }
    if chapter_end >= 0 {
        chapter_query =
            chapter_query.filter(entities::chapters::Column::ChapterIdx.lte(chapter_end));
    }
    let chapters = chapter_query
        .order_by_asc(entities::chapters::Column::ChapterIdx)
        .all(&state.db)
        .await?;

    let target_ids: Vec<String> = chapters.into_iter().map(|c| c.id).collect();
    if target_ids.is_empty() {
        return Err(crate::error::AppError::BadRequest(
            "no_unprefetched_chapters_in_range".into(),
        ));
    }

    // 标记候选章节为已入队预取
    entities::chapters::Entity::update_many()
        .col_expr(
            entities::chapters::Column::IsPrefetch,
            sea_orm::sea_query::Expr::value(true),
        )
        .filter(entities::chapters::Column::Id.is_in(&target_ids))
        .exec(&state.db)
        .await?;

    // 创建 prefetch job
    let id = format!("tj_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

    let active_model = entities::translation_jobs::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(req.novel_id.clone()),
        status: Set("queued".to_string()),
        retry_count: Set(0),
        max_retries: Set(3),
        last_error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("prefetch_chapters".to_string()),
        workset_json: Set(serde_json::to_string(&target_ids).unwrap()),
        attempt_total: Set(target_ids.len() as i64),
        attempt_done: Set(0),
        last_error_code: Set(None),
        mode: Set("fast".to_string()),
    };
    active_model.insert(&state.db).await?;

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
    let user_id = &auth_user.user.id;
    ensure_user_owns_novel(&state.db, user_id, &req.novel_id).await?;

    match (req.section_ids.as_ref(), req.chapter_id.as_ref()) {
        (Some(section_ids), None) => {
            let normalized = normalize_section_ids(section_ids);
            if normalized.is_empty() {
                return Err(crate::error::AppError::BadRequest(
                    "section_ids required".into(),
                ));
            }

            let sections =
                load_active_sections_by_ids(&state.db, &req.novel_id, &normalized).await?;
            if sections.len() != normalized.len() {
                return Err(crate::error::AppError::BadRequest(
                    "invalid_section_ids".into(),
                ));
            }

            invalidate_sections(&state.translation_cache, &normalized).await?;
            let job_id =
                create_retranslate_job(&state.db, user_id, &req.novel_id, &normalized).await?;

            Ok(crate::error::ApiResponse::success_with(
                RetranslateResponse {
                    affected_section_ids: normalized,
                    job_id,
                },
            ))
        }
        (None, Some(chapter_id)) => {
            let sections =
                load_active_sections_for_chapter(&state.db, &req.novel_id, chapter_id).await?;
            let affected_section_ids: Vec<String> = sections.into_iter().map(|s| s.id).collect();

            invalidate_sections(&state.translation_cache, &affected_section_ids).await?;
            let job_id =
                create_retranslate_job(&state.db, user_id, &req.novel_id, &affected_section_ids)
                    .await?;

            Ok(crate::error::ApiResponse::success_with(
                RetranslateResponse {
                    affected_section_ids,
                    job_id,
                },
            ))
        }
        _ => Err(crate::error::AppError::BadRequest(
            "must provide section_ids or chapter_id".into(),
        )),
    }
}

async fn ensure_user_owns_novel(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> AppResult<()> {
    entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(novel_id))
        .filter(entities::novels::Column::UserId.eq(user_id))
        .one(db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("novel_not_found".into()))?;
    Ok(())
}

fn normalize_section_ids(section_ids: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut normalized = Vec::new();
    for section_id in section_ids {
        let trimmed = section_id.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_string()) {
            normalized.push(trimmed.to_string());
        }
    }
    normalized
}

async fn load_active_sections_by_ids(
    db: &sea_orm::DatabaseConnection,
    novel_id: &str,
    section_ids: &[String],
) -> AppResult<Vec<entities::chapter_sections::Model>> {
    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .filter(entities::chapter_sections::Column::Id.is_in(section_ids.iter().cloned()))
        .all(db)
        .await?;
    Ok(sections)
}

async fn load_active_sections_for_chapter(
    db: &sea_orm::DatabaseConnection,
    novel_id: &str,
    chapter_id: &str,
) -> AppResult<Vec<entities::chapter_sections::Model>> {
    entities::chapters::Entity::find()
        .filter(entities::chapters::Column::Id.eq(chapter_id))
        .filter(entities::chapters::Column::NovelId.eq(novel_id))
        .one(db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("chapter_not_found".into()))?;

    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::ChapterId.eq(chapter_id))
        .filter(entities::chapter_sections::Column::NovelId.eq(novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .order_by_asc(entities::chapter_sections::Column::SectionIdx)
        .all(db)
        .await?;

    if sections.is_empty() {
        return Err(crate::error::AppError::NotFound("no_sections_found".into()));
    }

    Ok(sections)
}

async fn invalidate_sections(
    cache: &crate::modules::translation::cache::TranslationCache,
    section_ids: &[String],
) -> AppResult<()> {
    for section_id in section_ids {
        cache.invalidate_by_section(section_id).await?;
    }
    Ok(())
}

async fn create_retranslate_job(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    section_ids: &[String],
) -> AppResult<String> {
    let now = chrono::Utc::now().timestamp();
    let job_id = format!("tj_{}", uuid::Uuid::now_v7());

    let job = entities::translation_jobs::ActiveModel {
        id: Set(job_id.clone()),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        status: Set("queued".to_string()),
        retry_count: Set(0),
        max_retries: Set(3),
        last_error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("retranslate_sections".to_string()),
        workset_json: Set(serde_json::to_string(&section_ids).unwrap()),
        attempt_total: Set(section_ids.len() as i64),
        attempt_done: Set(0),
        last_error_code: Set(None),
        mode: Set("fast".to_string()),
    };
    job.insert(db)
        .await
        .map_err(|e| crate::error::AppError::Internal(e.into()))?;

    Ok(job_id)
}

pub async fn get_job_status(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    axum::extract::Path(job_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let job = entities::translation_jobs::Entity::find_by_id(&job_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("job_not_found".into()))?;

    let job: TranslationJob = TranslationJob::from(job);
    Ok(crate::error::ApiResponse::success_with(
        JobStatusResponse::from(job),
    ))
}

// --- Section APIs ---

pub async fn get_sections(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path((novel_id, chapter_id)): axum::extract::Path<(String, String)>,
) -> AppResult<Response> {
    // Verify user owns the novel
    let _novel = entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(&novel_id))
        .filter(entities::novels::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("novel_not_found".into()))?;

    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::ChapterId.eq(&chapter_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .order_by_asc(entities::chapter_sections::Column::SectionIdx)
        .all(&state.db)
        .await?;

    let mut result = Vec::with_capacity(sections.len());
    for sec in &sections {
        let has_translation = entities::translation_results::Entity::find()
            .filter(entities::translation_results::Column::SectionId.eq(&sec.id))
            .filter(entities::translation_results::Column::Status.eq("ready"))
            .filter(entities::translation_results::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?
            .is_some();

        let has_job = entities::translation_jobs::Entity::find()
            .filter(entities::translation_jobs::Column::NovelId.eq(&novel_id))
            .filter(
                Condition::any()
                    .add(entities::translation_jobs::Column::Status.eq("queued"))
                    .add(entities::translation_jobs::Column::Status.eq("running"))
                    .add(entities::translation_jobs::Column::Status.eq("retrying")),
            )
            .one(&state.db)
            .await?
            .is_some();

        let translation_status = if has_translation {
            "ready".to_string()
        } else if has_job {
            "translating".to_string()
        } else {
            "none".to_string()
        };

        result.push(SectionInfo {
            id: sec.id.clone(),
            section_idx: sec.section_idx,
            source_text_scalar_count: sec.source_text_scalar_count,
            translation_status,
        });
    }

    Ok(crate::error::ApiResponse::success_with(SectionsResponse {
        chapter_id,
        sections: result,
    }))
}

pub async fn batch_sections_status(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<SectionsStatusRequest>,
) -> AppResult<Response> {
    if req.section_ids.len() > 100 {
        return Err(crate::error::AppError::BadRequest(
            "too_many_sections_max_100".into(),
        ));
    }

    let mut result = Vec::with_capacity(req.section_ids.len());

    for sid in &req.section_ids {
        let segment = entities::translation_results::Entity::find()
            .filter(entities::translation_results::Column::SectionId.eq(sid))
            .filter(entities::translation_results::Column::Status.eq("ready"))
            .filter(entities::translation_results::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?;

        let section_exists = entities::chapter_sections::Entity::find_by_id(sid)
            .one(&state.db)
            .await?
            .is_some();

        let (status, translated_text) = if let Some(seg) = segment {
            ("ready".to_string(), Some(seg.translated_text))
        } else if section_exists {
            ("none".to_string(), None)
        } else {
            ("none".to_string(), None)
        };

        result.push(SectionStatusItem {
            id: sid.clone(),
            status,
            translated_text,
        });
    }

    Ok(crate::error::ApiResponse::success_with(
        SectionsStatusResponse { sections: result },
    ))
}

pub async fn get_chapter_translation(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(chapter_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::ChapterId.eq(&chapter_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .order_by_asc(entities::chapter_sections::Column::SectionIdx)
        .all(&state.db)
        .await?;

    if sections.is_empty() {
        return Err(crate::error::AppError::NotFound("no_sections_found".into()));
    }

    // 获取章节标题翻译
    let translated_title = entities::chapters::Entity::find_by_id(&chapter_id)
        .one(&state.db)
        .await?
        .and_then(|ch| ch.translated_title);

    let mut section_translations = Vec::with_capacity(sections.len());
    let mut all_ready = true;

    for sec in &sections {
        let segment = entities::translation_results::Entity::find()
            .filter(entities::translation_results::Column::SectionId.eq(&sec.id))
            .filter(entities::translation_results::Column::Status.eq("ready"))
            .filter(entities::translation_results::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?;

        match segment {
            Some(seg) => {
                section_translations.push(SectionTranslationItem {
                    id: sec.id.clone(),
                    translated_text: seg.translated_text,
                });
            }
            None => {
                all_ready = false;
                section_translations.push(SectionTranslationItem {
                    id: sec.id.clone(),
                    translated_text: String::new(),
                });
            }
        }
    }

    if !all_ready {
        return Err(crate::error::AppError::Conflict(
            "chapter_translation_incomplete".into(),
        ));
    }

    let translated_text = section_translations
        .iter()
        .map(|s| s.translated_text.as_str())
        .collect::<Vec<_>>()
        .join("");

    Ok(crate::error::ApiResponse::success_with(
        ChapterTranslationResponse {
            translated_title,
            translated_text,
            sections: section_translations,
        },
    ))
}

pub async fn stale_sections(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params
        .get("novel_id")
        .ok_or_else(|| crate::error::AppError::BadRequest("novel_id required".into()))?;

    let current_version =
        super::service::compute_glossary_version(&state.db, &auth_user.user.id, novel_id).await;

    let segments = entities::translation_results::Entity::find()
        .filter(entities::translation_results::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::translation_results::Column::NovelId.eq(novel_id))
        .filter(entities::translation_results::Column::Status.eq("ready"))
        .filter(entities::translation_results::Column::GlossaryVersion.lt(current_version))
        .all(&state.db)
        .await?;

    let mut stale = Vec::new();
    for seg in segments {
        let section_id = &seg.section_id;
        if let Some(section) = entities::chapter_sections::Entity::find_by_id(section_id)
            .one(&state.db)
            .await?
        {
            // Look up chapter idx
            let chapter_idx = entities::chapters::Entity::find_by_id(&section.chapter_id)
                .one(&state.db)
                .await?
                .map(|c| c.chapter_idx)
                .unwrap_or(0);

            stale.push(StaleSectionItem {
                section_id: section.id,
                chapter_id: section.chapter_id,
                chapter_idx,
                glossary_version: seg.glossary_version,
            });
        }
    }

    Ok(crate::error::ApiResponse::success_with(
        StaleSectionsResponse {
            current_glossary_version: current_version,
            stale_sections: stale,
        },
    ))
}

// --- Novel Language ---

pub async fn get_novel_language(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(novel_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let novel = entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(&novel_id))
        .filter(entities::novels::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("novel_not_found".into()))?;

    Ok(crate::error::ApiResponse::success_with(
        NovelLanguageResponse {
            novel_id: novel.id,
            source_language: novel.source_language,
        },
    ))
}

pub async fn update_novel_language(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(novel_id): axum::extract::Path<String>,
    axum::Json(req): axum::Json<UpdateNovelLanguageRequest>,
) -> AppResult<Response> {
    let novel = entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(&novel_id))
        .filter(entities::novels::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("novel_not_found".into()))?;

    let now = chrono::Utc::now().timestamp();
    let mut active: entities::novels::ActiveModel = novel.into();
    active.source_language = Set(Some(req.source_language));
    active.updated_at = Set(now);
    let updated = active.update(&state.db).await?;

    Ok(crate::error::ApiResponse::success_with(
        NovelLanguageResponse {
            novel_id: updated.id,
            source_language: updated.source_language,
        },
    ))
}

pub async fn detect_novel_language(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(novel_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let novel = entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(&novel_id))
        .filter(entities::novels::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("novel_not_found".into()))?;

    let provider_cfg = state.config.active_provider().clone();
    let provider = super::providers::build_provider(&provider_cfg);
    let model_cfg = state.config.resolve_model_config(None);

    let detected = super::service::detect_novel_language(
        &state.db,
        &novel.id,
        provider.as_ref(),
        &model_cfg.model,
        model_cfg.temperature,
        &model_cfg.extra_params,
        Some(&state.llm_rate_limiter),
    )
    .await?;

    Ok(crate::error::ApiResponse::success_with(
        NovelLanguageResponse {
            novel_id: novel.id,
            source_language: Some(detected),
        },
    ))
}

// --- SSE ---

#[derive(serde::Deserialize)]
pub struct SseQuery {
    pub novel_id: String,
}

pub async fn translation_events(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(query): axum::extract::Query<SseQuery>,
) -> AppResult<Sse<impl Stream<Item = Result<Event, Infallible>>>> {
    let novel_id = query.novel_id;

    // Verify user owns this novel
    entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(&novel_id))
        .filter(entities::novels::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("novel_not_found".into()))?;

    let receiver = state.event_bus.subscribe();

    let stream = BroadcastStream::new(receiver).filter_map(move |result| {
        match result {
            Ok(event) => {
                if event.novel_id == novel_id {
                    let data = serde_json::to_string(&event.kind).unwrap_or_default();
                    let kind_str = match &event.kind {
                        super::events::TranslationEventKind::SectionCompleted { .. } => "section_completed",
                        super::events::TranslationEventKind::TitleCompleted { .. } => "title_completed",
                        super::events::TranslationEventKind::JobProgress { .. } => "job_progress",
                        super::events::TranslationEventKind::JobCompleted { .. } => "job_completed",
                    };
                    Some(Ok(Event::default().event(kind_str).data(data)))
                } else {
                    None
                }
            }
            Err(tokio_stream::wrappers::errors::BroadcastStreamRecvError::Lagged(_)) => {
                // Client fell behind — signal frontend to do a full state reload
                tracing::warn!("SSE client lagged for novel {}, sending stream_reset", novel_id);
                Some(Ok(Event::default().event("stream_reset").data("{}")))
            }
        }
    });

    Ok(Sse::new(stream).keep_alive(
        axum::response::sse::KeepAlive::new()
            .interval(std::time::Duration::from_secs(30))
            .text("ping"),
    ))
}
