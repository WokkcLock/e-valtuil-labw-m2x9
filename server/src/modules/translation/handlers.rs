use axum::extract::State;
use axum::response::Response;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect, ActiveValue::Set,
};

use crate::entities;
use crate::error::AppResult;
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;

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

// --- Glossary CRUD ---

pub async fn list_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params.get("novel_id");

    let entries: Vec<GlossaryEntry> = if let Some(nid) = novel_id {
        entities::translation_glossary::Entity::find()
            .filter(entities::translation_glossary::Column::UserId.eq(&auth_user.user.id))
            .filter(
                Condition::any()
                    .add(entities::translation_glossary::Column::NovelId.eq(nid))
                    .add(entities::translation_glossary::Column::NovelId.is_null()),
            )
            .order_by_desc(entities::translation_glossary::Column::UpdatedAt)
            .all(&state.db)
            .await?
            .into_iter()
            .map(GlossaryEntry::from)
            .collect()
    } else {
        entities::translation_glossary::Entity::find()
            .filter(entities::translation_glossary::Column::UserId.eq(&auth_user.user.id))
            .order_by_desc(entities::translation_glossary::Column::UpdatedAt)
            .all(&state.db)
            .await?
            .into_iter()
            .map(GlossaryEntry::from)
            .collect()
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

    let active_model = entities::translation_glossary::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(req.novel_id.clone()),
        source_term: Set(req.source_term.clone()),
        target_term: Set(req.target_term.clone()),
        term_type: Set(term_type),
        note: Set(req.note.clone()),
        version: Set(1),
        updated_at: Set(now),
    };
    active_model.insert(&state.db).await?;

    let model = entities::translation_glossary::Entity::find_by_id(&id)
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
    let existing = entities::translation_glossary::Entity::find()
        .filter(entities::translation_glossary::Column::Id.eq(&entry_id))
        .filter(entities::translation_glossary::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("glossary_entry_not_found".into()))?;

    let now = chrono::Utc::now().timestamp();

    let mut active: entities::translation_glossary::ActiveModel = existing.into();
    if let Some(source) = req.source_term {
        active.source_term = Set(source);
    }
    if let Some(target) = req.target_term {
        active.target_term = Set(target);
    }
    if let Some(tt) = req.term_type {
        active.term_type = Set(tt);
    }
    if let Some(note) = req.note {
        active.note = Set(Some(note));
    }
    active.version = Set(active.version.unwrap() + 1);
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
    let _existing = entities::translation_glossary::Entity::find()
        .filter(entities::translation_glossary::Column::Id.eq(&entry_id))
        .filter(entities::translation_glossary::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| crate::error::AppError::NotFound("glossary_entry_not_found".into()))?;

    entities::translation_glossary::Entity::delete_by_id(entry_id)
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
    let start_idx = req.start_idx.unwrap_or(0);
    let end_idx = req.end_idx.unwrap_or(-1);

    // Check for existing queued/running job (dedup)
    let existing = entities::translation_jobs::Entity::find()
        .filter(entities::translation_jobs::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::translation_jobs::Column::NovelId.eq(&req.novel_id))
        .filter(
            Condition::any()
                .add(entities::translation_jobs::Column::Status.eq("queued"))
                .add(entities::translation_jobs::Column::Status.eq("running")),
        )
        .order_by_desc(entities::translation_jobs::Column::CreatedAt)
        .limit(1)
        .one(&state.db)
        .await?;

    if let Some(job) = existing {
        let job: TranslationJob = TranslationJob::from(job);
        return Ok(crate::error::ApiResponse::success_with(PrefetchResponse {
            job_id: job.id,
            status: job.status,
        }));
    }

    let id = format!("tj_{}", uuid::Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

    let active_model = entities::translation_jobs::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(req.novel_id.clone()),
        start_idx: Set(start_idx),
        end_idx: Set(end_idx),
        batch_chars: Set(state.config.prefetch_batch_chars as i64),
        concurrency: Set(state.config.prefetch_concurrency as i64),
        status: Set("queued".to_string()),
        progress: Set(0.0),
        error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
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

    match (req.section_id, req.chapter_id) {
        // Mode A: retranslate by section_id (no splitting)
        (Some(section_id), None) => {
            let _section = entities::sections::Entity::find_by_id(&section_id)
                .one(&state.db)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("section_not_found".into()))?;

            // Invalidate cache for this section
            state.translation_cache.invalidate_by_section(&section_id).await?;

            // Create async job for retranslation
            let job_id = create_retranslate_job(
                &state.db, user_id, &req.novel_id, &[section_id.clone()],
            ).await?;

            Ok(crate::error::ApiResponse::success_with(RetranslateResponse {
                affected_section_ids: vec![section_id],
                job_id,
            }))
        }
        // Mode B: retranslate by text selection (with splitting)
        (None, Some(chapter_id)) => {
            let sel_start = req.selection_start
                .ok_or_else(|| crate::error::AppError::BadRequest("selection_start required".into()))?;
            let sel_end = req.selection_end
                .ok_or_else(|| crate::error::AppError::BadRequest("selection_end required".into()))?;

            // Minimum granularity check (20 chars)
            if sel_end - sel_start < 20 {
                return Err(crate::error::AppError::BadRequest(
                    "selection_too_small_min_20_chars".into(),
                ));
            }

            // UTF-8 boundary validation
            let chapter = entities::chapters_or_pages::Entity::find_by_id(&chapter_id)
                .one(&state.db)
                .await?
                .ok_or_else(|| crate::error::AppError::NotFound("chapter_not_found".into()))?;

            let text_bytes = chapter.source_text.as_bytes();
            if sel_start < 0 || sel_end < 0
                || (sel_end as usize) > text_bytes.len()
                || !chapter.source_text.is_char_boundary(sel_start as usize)
                || !chapter.source_text.is_char_boundary(sel_end as usize)
            {
                return Err(crate::error::AppError::BadRequest(
                    "invalid_selection_boundary".into(),
                ));
            }

            // Execute split in transaction
            let affected = execute_split(
                &state.db, &chapter_id, &req.novel_id,
                sel_start as usize, sel_end as usize,
                &chapter.source_text,
            ).await?;

            // Create async job
            let job_id = create_retranslate_job(
                &state.db, user_id, &req.novel_id, &affected,
            ).await?;

            Ok(crate::error::ApiResponse::success_with(RetranslateResponse {
                affected_section_ids: affected,
                job_id,
            }))
        }
        _ => Err(crate::error::AppError::BadRequest(
            "must provide section_id or (chapter_id + selection)".into(),
        )),
    }
}

async fn execute_split(
    db: &sea_orm::DatabaseConnection,
    chapter_id: &str,
    novel_id: &str,
    sel_start: usize,
    sel_end: usize,
    full_text: &str,
) -> AppResult<Vec<String>> {
    use sea_orm::TransactionTrait;

    let txn = db.begin().await.map_err(|e| crate::error::AppError::Internal(e.into()))?;

    // Find active sections (SQLite serializes access)
    let sections: Vec<_> = entities::sections::Entity::find()
        .filter(entities::sections::Column::ChapterId.eq(chapter_id))
        .filter(entities::sections::Column::Status.eq("active"))
        .order_by_asc(entities::sections::Column::Idx)
        .all(&txn)
        .await
        .map_err(|e| crate::error::AppError::Internal(e.into()))?;

    let section_ranges: Vec<(usize, usize, &str)> = sections.iter()
        .map(|s| (s.source_start as usize, s.source_end as usize, s.source_text.as_str()))
        .collect();

    let range_only: Vec<(usize, usize)> = section_ranges.iter()
        .map(|&(s, e, _)| (s, e))
        .collect();

    let overlapping = super::splitter::find_overlapping_sections(
        &range_only, sel_start, sel_end,
    );

    if overlapping.is_empty() {
        txn.commit().await.map_err(|e| crate::error::AppError::Internal(e.into()))?;
        return Err(crate::error::AppError::NotFound("no_overlapping_sections".into()));
    }

    let mut affected_ids = Vec::new();
    let now = chrono::Utc::now().timestamp();

    // Mark all overlapping sections as replaced
    for &idx in &overlapping {
        let sec = &sections[idx];
        entities::sections::Entity::update_many()
            .col_expr(entities::sections::Column::Status, sea_orm::sea_query::Expr::value("replaced"))
            .filter(entities::sections::Column::Id.eq(&sec.id))
            .exec(&txn)
            .await
            .map_err(|e| crate::error::AppError::Internal(e.into()))?;
    }

    // Plan the split
    let plan = super::splitter::plan_split(
        &section_ranges, sel_start, sel_end, full_text,
    );

    let base_idx = sections[overlapping[0]].idx;
    let mut new_idx = base_idx;

    match plan {
        super::splitter::SplitPlan::SingleSection { left, mid, right } => {
            if let Some(s) = left {
                let id = insert_section(&txn, chapter_id, novel_id, new_idx, &s, now).await?;
                affected_ids.push(id);
                new_idx += 1;
            }
            let id = insert_section(&txn, chapter_id, novel_id, new_idx, &mid, now).await?;
            affected_ids.push(id);
            new_idx += 1;
            if let Some(s) = right {
                let id = insert_section(&txn, chapter_id, novel_id, new_idx, &s, now).await?;
                affected_ids.push(id);
            }
        }
        super::splitter::SplitPlan::MultiSection { first_left, mid, last_right, full_count } => {
            if let Some(s) = first_left {
                let id = insert_section(&txn, chapter_id, novel_id, new_idx, &s, now).await?;
                affected_ids.push(id);
                new_idx += 1;
            }
            let id = insert_section(&txn, chapter_id, novel_id, new_idx, &mid, now).await?;
            affected_ids.push(id);
            new_idx += 1;
            // Fully covered middle sections need retranslation too
            for i in 1..=full_count {
                if i < overlapping.len() - 1 {
                    let orig = &sections[overlapping[i]];
                    let split = super::splitter::SplitSection {
                        source_start: orig.source_start as usize,
                        source_end: orig.source_end as usize,
                        source_text: orig.source_text.clone(),
                    };
                    let new_id = insert_section(&txn, chapter_id, novel_id, new_idx, &split, now).await?;
                    affected_ids.push(new_id);
                    new_idx += 1;
                }
            }
            if let Some(s) = last_right {
                let id = insert_section(&txn, chapter_id, novel_id, new_idx, &s, now).await?;
                affected_ids.push(id);
            }
        }
    }

    txn.commit().await.map_err(|e| crate::error::AppError::Internal(e.into()))?;
    Ok(affected_ids)
}

async fn insert_section<C>(db: &C, chapter_id: &str, novel_id: &str, idx: i64, split: &super::splitter::SplitSection, now: i64) -> AppResult<String>
where
    C: sea_orm::ConnectionTrait,
{
    let id = format!("s_{}", uuid::Uuid::now_v7());
    let section = entities::sections::ActiveModel {
        id: Set(id.clone()),
        chapter_id: Set(chapter_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        idx: Set(idx),
        source_start: Set(split.source_start as i64),
        source_end: Set(split.source_end as i64),
        source_text: Set(split.source_text.clone()),
        char_count: Set((split.source_end - split.source_start) as i64),
        parent_id: Set(None),
        status: Set("active".to_string()),
        created_at: Set(now),
    };
    section.insert(db).await.map_err(|e| crate::error::AppError::Internal(e.into()))?;
    Ok(id)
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
        start_idx: Set(0),
        end_idx: Set(-1),
        batch_chars: Set(0),
        concurrency: Set(1),
        status: Set("queued".to_string()),
        progress: Set(0.0),
        error_message: Set(Some(format!("retranslate:{}", section_ids.join(",")))),
        created_at: Set(now),
        updated_at: Set(now),
    };
    job.insert(db).await.map_err(|e| crate::error::AppError::Internal(e.into()))?;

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
    Ok(crate::error::ApiResponse::success_with(JobStatusResponse::from(job)))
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

    let sections = entities::sections::Entity::find()
        .filter(entities::sections::Column::ChapterId.eq(&chapter_id))
        .filter(entities::sections::Column::Status.eq("active"))
        .order_by_asc(entities::sections::Column::Idx)
        .all(&state.db)
        .await?;

    let mut result = Vec::with_capacity(sections.len());
    for sec in &sections {
        let has_translation = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::SectionId.eq(&sec.id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .filter(entities::translation_segments::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?
            .is_some();

        let has_job = entities::translation_jobs::Entity::find()
            .filter(entities::translation_jobs::Column::NovelId.eq(&novel_id))
            .filter(
                Condition::any()
                    .add(entities::translation_jobs::Column::Status.eq("queued"))
                    .add(entities::translation_jobs::Column::Status.eq("running")),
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
            idx: sec.idx,
            char_count: sec.char_count,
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
        return Err(crate::error::AppError::BadRequest("too_many_sections_max_100".into()));
    }

    let mut result = Vec::with_capacity(req.section_ids.len());

    for sid in &req.section_ids {
        let segment = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::SectionId.eq(sid))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .filter(entities::translation_segments::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?;

        let section_exists = entities::sections::Entity::find_by_id(sid)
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

    Ok(crate::error::ApiResponse::success_with(SectionsStatusResponse {
        sections: result,
    }))
}

pub async fn get_chapter_translation(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Path(chapter_id): axum::extract::Path<String>,
) -> AppResult<Response> {
    let sections = entities::sections::Entity::find()
        .filter(entities::sections::Column::ChapterId.eq(&chapter_id))
        .filter(entities::sections::Column::Status.eq("active"))
        .order_by_asc(entities::sections::Column::Idx)
        .all(&state.db)
        .await?;

    if sections.is_empty() {
        return Err(crate::error::AppError::NotFound("no_sections_found".into()));
    }

    let mut section_translations = Vec::with_capacity(sections.len());
    let mut all_ready = true;

    for sec in &sections {
        let segment = entities::translation_segments::Entity::find()
            .filter(entities::translation_segments::Column::SectionId.eq(&sec.id))
            .filter(entities::translation_segments::Column::Status.eq("ready"))
            .filter(entities::translation_segments::Column::UserId.eq(&auth_user.user.id))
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

    Ok(crate::error::ApiResponse::success_with(ChapterTranslationResponse {
        translated_text,
        sections: section_translations,
    }))
}

pub async fn stale_sections(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params.get("novel_id")
        .ok_or_else(|| crate::error::AppError::BadRequest("novel_id required".into()))?;

    let current_version = super::service::compute_glossary_version(
        &state.db, &auth_user.user.id, novel_id,
    ).await;

    let segments = entities::translation_segments::Entity::find()
        .filter(entities::translation_segments::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::translation_segments::Column::NovelId.eq(novel_id))
        .filter(entities::translation_segments::Column::Status.eq("ready"))
        .filter(entities::translation_segments::Column::GlossaryVersion.lt(current_version))
        .all(&state.db)
        .await?;

    let mut stale = Vec::new();
    for seg in segments {
        let section_id = &seg.section_id;
        if let Some(section) = entities::sections::Entity::find_by_id(section_id)
            .one(&state.db)
            .await?
        {
            // Look up chapter idx
            let chapter_idx = entities::chapters_or_pages::Entity::find_by_id(&section.chapter_id)
                .one(&state.db)
                .await?
                .map(|c| c.idx)
                .unwrap_or(0);

            stale.push(StaleSectionItem {
                section_id: section.id,
                chapter_id: section.chapter_id,
                chapter_idx,
                glossary_version: seg.glossary_version,
            });
        }
    }

    Ok(crate::error::ApiResponse::success_with(StaleSectionsResponse {
        current_glossary_version: current_version,
        stale_sections: stale,
    }))
}

// --- Translation Settings ---

pub async fn get_translation_settings(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> AppResult<Response> {
    let settings = entities::user_translation_settings::Entity::find_by_id(&auth_user.user.id)
        .one(&state.db)
        .await?;

    let resp = match settings {
        Some(s) => TranslationSettingsResponse {
            target_language: s.target_language,
            extra_params: serde_json::from_str(&s.extra_params).unwrap_or_else(|_| serde_json::json!({})),
        },
        None => TranslationSettingsResponse {
            target_language: state.config.translation_target_language.clone(),
            extra_params: serde_json::json!({}),
        },
    };

    Ok(crate::error::ApiResponse::success_with(resp))
}

pub async fn update_translation_settings(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<UpdateTranslationSettingsRequest>,
) -> AppResult<Response> {
    let now = chrono::Utc::now().timestamp();
    let user_id = auth_user.user.id.clone();

    let existing = entities::user_translation_settings::Entity::find_by_id(&user_id)
        .one(&state.db)
        .await?;

    match existing {
        Some(model) => {
            let mut active: entities::user_translation_settings::ActiveModel = model.into();
            if let Some(lang) = req.target_language {
                active.target_language = Set(lang);
            }
            if let Some(params) = req.extra_params {
                active.extra_params = Set(serde_json::to_string(&params).unwrap_or_else(|_| "{}".to_string()));
            }
            active.updated_at = Set(now);
            active.update(&state.db).await?;
        }
        None => {
            let active = entities::user_translation_settings::ActiveModel {
                user_id: Set(user_id.clone()),
                target_language: Set(req.target_language.unwrap_or_else(|| state.config.translation_target_language.clone())),
                extra_params: Set(serde_json::to_string(&req.extra_params.unwrap_or_else(|| serde_json::json!({}))).unwrap_or_else(|_| "{}".to_string())),
                updated_at: Set(now),
            };
            active.insert(&state.db).await?;
        }
    }

    // Return updated settings
    let updated = entities::user_translation_settings::Entity::find_by_id(&user_id)
        .one(&state.db)
        .await?
        .unwrap();

    Ok(crate::error::ApiResponse::success_with(TranslationSettingsResponse {
        target_language: updated.target_language,
        extra_params: serde_json::from_str(&updated.extra_params).unwrap_or_else(|_| serde_json::json!({})),
    }))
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

    Ok(crate::error::ApiResponse::success_with(NovelLanguageResponse {
        novel_id: novel.id,
        source_language: novel.source_language,
    }))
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

    Ok(crate::error::ApiResponse::success_with(NovelLanguageResponse {
        novel_id: updated.id,
        source_language: updated.source_language,
    }))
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

    // Resolve user extra_params for the detection call
    let user_settings = entities::user_translation_settings::Entity::find_by_id(&auth_user.user.id)
        .one(&state.db)
        .await?;
    let extra_params = user_settings
        .and_then(|s| serde_json::from_str(&s.extra_params).ok())
        .unwrap_or_else(|| serde_json::json!({}));

    let provider_cfg = state.config.active_provider().clone();
    let provider = super::providers::build_provider(&provider_cfg);
    let model_cfg = state.config.resolve_model_config(None);

    let detected = super::service::detect_novel_language(
        &state.db,
        &novel.id,
        provider.as_ref(),
        &model_cfg.model,
        model_cfg.temperature,
        &merge_json(model_cfg.extra_params, extra_params),
        Some(&state.llm_rate_limiter),
    )
    .await?;

    Ok(crate::error::ApiResponse::success_with(NovelLanguageResponse {
        novel_id: novel.id,
        source_language: Some(detected),
    }))
}
