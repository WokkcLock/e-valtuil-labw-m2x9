use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
};

use common::entities;
use common::error::{ApiResponse, AppError, AppResult};
use crate::auth::middleware::AuthUser;
use crate::pipeline::handlers::resolve_reading_pipeline;
use crate::pipeline::models::PipelineQuery;
use crate::state::AppState;

use super::models::*;
use super::render;

#[utoipa::path(
    get,
    summary = "章节目录",
    path = "/api/v1/novels/{novel_id}/toc",
    params(
        ("novel_id" = String, Path, description = "小说 ID"),
        PipelineQuery,
    ),
    responses((status = 200, description = "章节目录（按 chapter_idx 升序；状态按 pipeline 参数对应的流水线）", body = TocResponse)),
    tag = "阅读",
    security(("session" = [])),
)]
pub async fn get_toc(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    Query(query): Query<PipelineQuery>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;
    let pipeline =
        resolve_reading_pipeline(query.pipeline.as_deref(), &novel_id, &state.db).await?;

    let chapters = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .order_by_asc(entities::chapters::Column::ChapterIdx)
        .all(&state.db)
        .await?;
    let statuses =
        translate::contract::chapter_translation_statuses(&state.db, &novel_id, &pipeline).await?;

    let items: Vec<TocItem> = chapters
        .into_iter()
        .map(|c| {
            let translation_status = statuses
                .get(&c.id)
                .cloned()
                .unwrap_or_else(|| common::constants::chapter_status::NO_TRANSLATE.to_owned());
            TocItem {
                id: c.id,
                chapter_idx: c.chapter_idx,
                title: c.title,
                source_text_scalar_count: c.source_text_scalar_count,
                translation_status,
                chapter_kind: c.chapter_kind,
            }
        })
        .collect();

    let total = items.len() as i64;

    Ok(ApiResponse::success_with(TocResponse {
        pipeline,
        items,
        total,
    }))
}

#[utoipa::path(
    get,
    summary = "获取章节（结构保持渲染文档 + 整章译文）",
    path = "/api/v1/translation/chapter/{chapter_id}",
    params(
        ("chapter_id" = String, Path, description = "章节 ID"),
        PipelineQuery,
    ),
    responses((status = 200, description = "章节渲染文档 `doc`（逐块原文 / 译文，插画与场景分隔按原位；按 pipeline 参数对应的流水线，不传用这本书的主流水线）+ 整章拼接译文 `translation_text`（旧客户端用）", body = ChapterResponse)),
    tag = "阅读",
    security(("session" = [])),
)]
pub async fn get_chapter_translation(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(chapter_id): AxumPath<String>,
    Query(query): Query<PipelineQuery>,
) -> AppResult<Response> {
    let chapter = entities::chapters::Entity::find_by_id(&chapter_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("chapter_not_found".into()))?;

    // 归属校验：通过 chapter.novel_id 反查 novel，确认属于当前用户
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &chapter.novel_id).await?;
    let pipeline_name =
        resolve_reading_pipeline(query.pipeline.as_deref(), &chapter.novel_id, &state.db).await?;
    let translation =
        translate::contract::load_chapter_translation(&state.db, &chapter_id, &pipeline_name)
            .await?;

    let total = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&chapter.novel_id))
        .count(&state.db)
        .await? as i64;
    // 结构保持渲染：源文档 + 本流水线译文合成逐块对照的 doc；没有译文也下发（阅读器退回原文）
    let source_doc = translate::contract::resolve_chapter_source_doc(&chapter)?;
    let output = translation
        .as_ref()
        .and_then(|row| render::parse_translation_output(&row.translation_doc_json));
    let doc = render::compose_render_doc(&source_doc, chapter.title.as_deref(), output.as_ref());
    let (translation_text, translation_status) = translation
        .map(|row| (row.translation_text, row.translation_status))
        .unwrap_or_else(|| {
            (
                String::new(),
                common::constants::chapter_status::NO_TRANSLATE.to_owned(),
            )
        });
    Ok(ApiResponse::success_with(ChapterResponse {
        id: chapter.id,
        chapter_idx: chapter.chapter_idx,
        title: chapter.title,
        translation_text,
        total_chapters: total,
        translation_status,
        pipeline_name,
        chapter_kind: chapter.chapter_kind,
        doc,
    }))
}

#[utoipa::path(
    get,
    summary = "获取阅读进度",
    path = "/api/v1/novels/{novel_id}/progress",
    params(("novel_id" = String, Path, description = "小说 ID")),
    responses((status = 200, description = "当前用户在该小说的阅读进度（无记录返回默认值）", body = ProgressResponse)),
    tag = "阅读",
    security(("session" = [])),
)]
pub async fn get_progress(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let progress = entities::reading_progress::Entity::find()
        .filter(entities::reading_progress::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::reading_progress::Column::NovelId.eq(&novel_id))
        .one(&state.db)
        .await?;

    match progress {
        Some(p) => Ok(ApiResponse::success_with(ProgressResponse {
            novel_id,
            section_idx: p.chapter_idx,
            scroll_y: p.scroll_y,
            updated_at: Some(p.updated_at),
        })),
        None => Ok(ApiResponse::success_with(ProgressResponse {
            novel_id,
            section_idx: 0,
            scroll_y: 0,
            updated_at: None,
        })),
    }
}

#[utoipa::path(
    put,
    summary = "上报阅读进度",
    path = "/api/v1/novels/{novel_id}/progress",
    params(("novel_id" = String, Path, description = "小说 ID")),
    request_body = UpdateProgressRequest,
    responses((status = 200, description = "进度已更新（upsert）", body = serde_json::Value)),
    tag = "阅读",
    security(("session" = [])),
)]
pub async fn update_progress(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    axum::Json(req): axum::Json<UpdateProgressRequest>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;
    let previous_progress = entities::reading_progress::Entity::find()
        .filter(entities::reading_progress::Column::UserId.eq(&auth_user.user.id))
        .filter(entities::reading_progress::Column::NovelId.eq(&novel_id))
        .one(&state.db)
        .await?;
    let chapter_changed = previous_progress
        .as_ref()
        .map(|progress| progress.chapter_idx != req.section_idx)
        .unwrap_or(true);

    let now = chrono::Utc::now().timestamp();

    let progress = entities::reading_progress::ActiveModel {
        id: Set(common::utils::uuid::new_reading_progress_id()),
        user_id: Set(auth_user.user.id.clone()),
        novel_id: Set(novel_id.clone()),
        chapter_idx: Set(req.section_idx),
        scroll_y: Set(req.scroll_y),
        updated_at: Set(now),
    };
    entities::reading_progress::Entity::insert(progress)
        .on_conflict(
            OnConflict::columns([
                entities::reading_progress::Column::UserId,
                entities::reading_progress::Column::NovelId,
            ])
            .update_columns([
                entities::reading_progress::Column::ChapterIdx,
                entities::reading_progress::Column::ScrollY,
                entities::reading_progress::Column::UpdatedAt,
            ])
            .to_owned(),
        )
        .exec(&state.db)
        .await?;

    Ok(ApiResponse::success())
}

async fn fetch_user_novel(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> AppResult<crate::novel::models::Novel> {
    entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(novel_id))
        .filter(entities::novels::Column::UserId.eq(user_id))
        .one(db)
        .await?
        .map(crate::novel::models::Novel::from)
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}

