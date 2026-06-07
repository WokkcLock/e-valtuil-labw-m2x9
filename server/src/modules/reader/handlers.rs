use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use sea_orm::sea_query::OnConflict;
use sea_orm::{
    ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
    QuerySelect,
};
use uuid::Uuid;

use crate::entities;
use crate::error::{ApiResponse, AppError, AppResult};
use crate::modules::auth::middleware::AuthUser;
use crate::state::AppState;

use super::models::*;

pub async fn get_toc(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let chapters = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .order_by_asc(entities::chapters::Column::ChapterIdx)
        .all(&state.db)
        .await?;

    let items: Vec<TocItem> = chapters
        .into_iter()
        .map(|c| TocItem {
            chapter_idx: c.chapter_idx,
            title: c.title,
            translated_title: c.translated_title,
            source_text_scalar_count: c.source_text_scalar_count,
        })
        .collect();

    let total = items.len() as i64;

    Ok(ApiResponse::success_with(TocResponse { items, total }))
}

pub async fn get_chapter(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    Query(query): Query<ChapterQuery>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let chapter_idx = query.chapter_idx.unwrap_or(0);

    let chapter = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .filter(entities::chapters::Column::ChapterIdx.eq(chapter_idx))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("chapter_not_found".into()))?;

    let total = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .count(&state.db)
        .await? as i64;
    let chapter_scalar_count = chapter.source_text_scalar_count;

    Ok(ApiResponse::success_with(ChapterResponse {
        id: chapter.id,
        chapter_idx: chapter.chapter_idx,
        title: chapter.title,
        translated_title: chapter.translated_title,
        source_text: chapter.source_text,
        source_text_scalar_count: chapter_scalar_count,
        total_chapters: total,
    }))
}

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
        id: Set(format!("rp_{}", Uuid::now_v7())),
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

    if chapter_changed {
        let db = state.db.clone();
        let user_id = auth_user.user.id.clone();
        let nid = novel_id;
        let current_chapter_idx = req.section_idx;
        let window = state.config.prefetch_window_size;

        tokio::spawn(async move {
            if let Err(e) = trigger_prefetch(&db, &user_id, &nid, current_chapter_idx, window).await {
                tracing::warn!("prefetch trigger failed: {:?}", e);
            }
        });
    }

    Ok(ApiResponse::success())
}

async fn fetch_user_novel(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> AppResult<crate::modules::novel::models::Novel> {
    entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(novel_id))
        .filter(entities::novels::Column::UserId.eq(user_id))
        .one(db)
        .await?
        .map(crate::modules::novel::models::Novel::from)
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}

async fn trigger_prefetch(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    current_chapter_idx: i64,
    window: i32,
) -> Result<(), AppError> {
    use sea_orm::ActiveModelTrait;
    use sea_orm::sea_query::Expr;

    // 1. 检查小说是否已全部预取完成
    let novel = entities::novels::Entity::find_by_id(novel_id)
        .one(db)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))?;

    if novel.all_prefetched {
        return Ok(());
    }

    // 2. 查询未预取的候选章节。始终优先从当前章节之后向后取，
    //    如果向后不足一个窗口，再回头补齐当前章节及之前尚未预取的章节。
    let window = window as i64;
    let forward: Vec<entities::chapters::Model> = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(novel_id))
        .filter(entities::chapters::Column::ChapterIdx.gt(current_chapter_idx))
        .filter(entities::chapters::Column::IsPrefetch.eq(false))
        .order_by_asc(entities::chapters::Column::ChapterIdx)
        .limit(Some(window as u64))
        .all(db)
        .await?;

    let forward_count = forward.len() as i64;
    let remaining = window - forward_count;

    let backward: Vec<entities::chapters::Model> = if remaining > 0 {
        entities::chapters::Entity::find()
            .filter(entities::chapters::Column::NovelId.eq(novel_id))
            .filter(entities::chapters::Column::ChapterIdx.lte(current_chapter_idx))
            .filter(entities::chapters::Column::IsPrefetch.eq(false))
            .order_by_desc(entities::chapters::Column::ChapterIdx)
            .limit(Some(remaining as u64))
            .all(db)
            .await?
    } else {
        Vec::new()
    };

    // 3. 合并候选（forward 正序在前，backward 反转后追加）
    let mut candidates = forward;
    let mut backward_sorted = backward;
    backward_sorted.reverse();
    candidates.extend(backward_sorted);

    if candidates.is_empty() {
        // 没有未预取的章节了，标记小说为全部预取完成
        entities::novels::Entity::update_many()
            .col_expr(
                entities::novels::Column::AllPrefetched,
                Expr::value(true),
            )
            .filter(entities::novels::Column::Id.eq(novel_id))
            .exec(db)
            .await?;
        return Ok(());
    }

    let target_ids: Vec<String> = candidates.iter().map(|c| c.id.clone()).collect();

    // 4. 标记候选章节为已入队预取
    entities::chapters::Entity::update_many()
        .col_expr(
            entities::chapters::Column::IsPrefetch,
            Expr::value(true),
        )
        .filter(entities::chapters::Column::Id.is_in(&target_ids))
        .exec(db)
        .await?;

    // 5. 创建 prefetch job
    let now = chrono::Utc::now().timestamp();
    let job = entities::translation_jobs::ActiveModel {
        id: Set(format!("tj_{}", Uuid::new_v4())),
        user_id: Set(user_id.to_string()),
        novel_id: Set(novel_id.to_string()),
        status: Set("queued".to_string()),
        retry_count: Set(0),
        max_retries: Set(3),
        last_error_message: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        job_kind: Set("prefetch_chapters".to_string()),
        checkpoint_json: Set(serde_json::to_string(&target_ids).unwrap()),
        attempt_total: Set(target_ids.len() as i64),
        attempt_done: Set(0),
        last_error_code: Set(None),
        mode: Set("fast".to_string()),
    };
    job.insert(db).await?;

    Ok(())
}
