//! Translation HTTP handlers.
//!
//! premium 模式重构后，原边读边翻（fast mode）相关接口（prefetch/retranslate/
//! sections status/stale sections/chapter translation 等）已下线，待 premium
//! pipeline 完整接入后由 premium 模块重新对外暴露。
//! 当前仅保留 glossary CRUD 和 novel 语言检测/设置接口。

use axum::extract::{Path, State};
use axum::response::Response;
use sea_orm::{ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

use crate::error::{AppError, AppResult, ApiResponse};
use crate::modules::auth::AuthUser;
use crate::state::AppState;

use super::models::{
    CreateGlossaryRequest, GlossaryEntry, NovelLanguageResponse, UpdateGlossaryRequest,
    UpdateNovelLanguageRequest,
};
use crate::entities;
use crate::utils::uuid::new_glossary_entry_id;

// ---------------------------------------------------------------------------
// Glossary CRUD
// ---------------------------------------------------------------------------

pub async fn list_glossary(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    let novel_id = params.get("novel_id");

    let mut query = entities::glossary_entries::Entity::find();

    if let Some(nid) = novel_id {
        query = query.filter(
            sea_orm::Condition::any()
                .add(entities::glossary_entries::Column::ScopeType.eq("global"))
                .add(
                    sea_orm::Condition::all()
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

    Ok(ApiResponse::success_with(entries))
}

pub async fn create_glossary(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    axum::Json(req): axum::Json<CreateGlossaryRequest>,
) -> AppResult<Response> {
    let id = new_glossary_entry_id();
    let now = chrono::Utc::now().timestamp();
    let scope_type = req.scope_type.unwrap_or_else(|| "novel".to_string());
    let term_type = req.term_type.unwrap_or_else(|| "term".to_string());

    let active_model = entities::glossary_entries::ActiveModel {
        id: Set(id.clone()),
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

    Ok(ApiResponse::success_with(entry))
}

pub async fn update_glossary(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    Path(entry_id): Path<String>,
    axum::Json(req): axum::Json<UpdateGlossaryRequest>,
) -> AppResult<Response> {
    let existing = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::Id.eq(&entry_id))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("glossary_entry_not_found".into()))?;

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

    Ok(ApiResponse::success_with(entry))
}

pub async fn delete_glossary(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    Path(entry_id): Path<String>,
) -> AppResult<Response> {
    let _existing = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::Id.eq(&entry_id))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("glossary_entry_not_found".into()))?;

    entities::glossary_entries::Entity::delete_by_id(entry_id)
        .exec(&state.db)
        .await?;

    Ok(ApiResponse::success())
}

// ---------------------------------------------------------------------------
// Novel language
// ---------------------------------------------------------------------------

pub async fn get_novel_language(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    Path(novel_id): Path<String>,
) -> AppResult<Response> {
    let novel = entities::novels::Entity::find_by_id(&novel_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))?;

    Ok(ApiResponse::success_with(NovelLanguageResponse {
        novel_id,
        source_language: novel.source_language,
    }))
}

pub async fn update_novel_language(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    Path(novel_id): Path<String>,
    axum::Json(req): axum::Json<UpdateNovelLanguageRequest>,
) -> AppResult<Response> {
    let now = chrono::Utc::now().timestamp();
    entities::novels::Entity::update_many()
        .col_expr(
            entities::novels::Column::SourceLanguage,
            sea_orm::sea_query::Expr::value(req.source_language),
        )
        .col_expr(entities::novels::Column::UpdatedAt, sea_orm::sea_query::Expr::value(now))
        .filter(entities::novels::Column::Id.eq(&novel_id))
        .exec(&state.db)
        .await?;

    Ok(ApiResponse::success())
}

pub async fn detect_novel_language(
    State(state): State<AppState>,
    _auth_user: AuthUser,
    Path(novel_id): Path<String>,
) -> AppResult<Response> {
    let detected =
        super::service::detect_novel_language(&state.db, &novel_id, &state.llm).await?;
    Ok(ApiResponse::success_with(NovelLanguageResponse {
        novel_id,
        source_language: Some(detected),
    }))
}

// ---------------------------------------------------------------------------
// 待 premium pipeline 接入后重新实现的占位 handler
// ---------------------------------------------------------------------------

pub async fn prefetch_translate(
    State(_state): State<AppState>,
    _auth_user: AuthUser,
    axum::Json(_req): axum::Json<serde_json::Value>,
) -> AppResult<Response> {
    Err(AppError::BadRequest(
        "prefetch_translate: fast mode removed, premium pipeline not yet wired".into(),
    ))
}

pub async fn retranslate(
    State(_state): State<AppState>,
    _auth_user: AuthUser,
    axum::Json(_req): axum::Json<serde_json::Value>,
) -> AppResult<Response> {
    Err(AppError::BadRequest(
        "retranslate: fast mode removed, premium pipeline not yet wired".into(),
    ))
}

pub async fn get_job_status(
    State(_state): State<AppState>,
    _auth_user: AuthUser,
    Path(_job_id): Path<String>,
) -> AppResult<Response> {
    Err(AppError::BadRequest(
        "get_job_status: fast mode removed, premium pipeline not yet wired".into(),
    ))
}

pub async fn translation_events(
    State(_state): State<AppState>,
    _auth_user: AuthUser,
    axum::extract::Query(_params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    Err(AppError::BadRequest(
        "translation_events: fast mode SSE removed, premium pipeline not yet wired".into(),
    ))
}

pub async fn get_chapter_translation(
    State(_state): State<AppState>,
    _auth_user: AuthUser,
    Path(_chapter_id): Path<String>,
) -> AppResult<Response> {
    Err(AppError::BadRequest(
        "get_chapter_translation: fast mode removed, premium pipeline not yet wired".into(),
    ))
}

pub async fn batch_sections_status(
    State(_state): State<AppState>,
    _auth_user: AuthUser,
    axum::Json(_req): axum::Json<serde_json::Value>,
) -> AppResult<Response> {
    Err(AppError::BadRequest(
        "batch_sections_status: fast mode removed, premium pipeline not yet wired".into(),
    ))
}

pub async fn stale_sections(
    State(_state): State<AppState>,
    _auth_user: AuthUser,
    axum::extract::Query(_params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> AppResult<Response> {
    Err(AppError::BadRequest(
        "stale_sections: fast mode removed, premium pipeline not yet wired".into(),
    ))
}

pub async fn get_sections(
    State(_state): State<AppState>,
    _auth_user: AuthUser,
    Path((_novel_id, _chapter_id)): Path<(String, String)>,
) -> AppResult<Response> {
    Err(AppError::BadRequest(
        "get_sections: fast mode removed, premium pipeline not yet wired".into(),
    ))
}
