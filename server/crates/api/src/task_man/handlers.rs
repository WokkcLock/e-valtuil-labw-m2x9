//! 任务管理：premium 任务生命周期的 HTTP handlers。
//!
//! 5 个 handler 对应 premium job 的生命周期：
//! - `start`：建 job(queued) + enqueue + 去重（同 novel 已有活跃 job 则返回已有）
//! - `detail`：查询单个 job 详情 + 章节 section 粒度翻译进度
//! - `list`：当前用户的 premium job 分页列表
//! - `cancel`：触发 CancellationToken + 落库 cancelled
//! - `delete`：仅删 job 记录（译文保留）
//!
//! 路由 RESTful 化为 /api/v1/tasks/*，注册见 `routes::task_man_routes`。

use axum::extract::{Path, Query, State};
use axum::response::Response;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder,
};

use super::models::{ListQuery, StartBody};
use common::constants::{chapter_section_status, premium_job_status};
use common::entities::{chapter_sections as S, novels, translation_jobs as J};
use common::error::{ApiResponse, AppError, AppResult};
use crate::auth::middleware::AuthUser;
use crate::state::AppState;

/// POST /tasks：建 job(queued) + enqueue + 去重。
///
/// 流水线：请求里的 `pipeline_name` 必须是已注册的名称；不传或留空时用配置的 `active_pipeline`。
///
/// 去重规则：同 novel 已有**同一流水线**的活跃 job（queued/running/bootstrap/translating）时，
/// 直接返回该 job_id，避免重复入队；已有别的流水线的活跃 job 时返回 BadRequest——
/// 两条流水线会同时改写同一批章节的译文，不能并行。
#[utoipa::path(
    post,
    summary = "触发任务",
    path = "/api/v1/tasks",
    request_body = StartBody,
    responses((status = 200, description = "job 已创建/复用并 enqueue，返回 job_id / status", body = serde_json::Value)),
    tag = "任务管理",
    security(("session" = [])),
)]
pub async fn start(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(body): axum::Json<StartBody>,
) -> AppResult<Response> {
    // 取 novel 并做归属校验
    let novel = novels::Entity::find_by_id(&body.novel_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))?;
    if novel.user_id != auth_user.user.id {
        return Err(AppError::Forbidden("novel_not_owned".into()));
    }

    // 请求显式指定的流水线必须已注册；未指定时沿用配置的 active_pipeline（历史行为，原样记录）
    let pipeline_name = match body.pipeline_name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => {
            if !translate::pipeline::is_registered(name) {
                return Err(AppError::BadRequest(format!("unknown_pipeline: {name}")));
            }
            name.to_owned()
        }
        _ => match state.config.active_pipeline.trim() {
            "" => "bootstrap_qa".to_string(),
            name => name.to_owned(),
        },
    };

    // 去重：查同 novel 的活跃 premium job
    let active_pipeline = state.config.active_pipeline.trim();
    let active_jobs = J::Entity::find()
        .filter(J::Column::NovelId.eq(&body.novel_id))
        .filter(J::Column::JobKind.eq("premium"))
        .filter(J::Column::Status.is_in(vec![
            premium_job_status::QUEUED,
            premium_job_status::RUNNING,
            premium_job_status::BOOTSRAP,
            premium_job_status::TRANSLATING,
        ]))
        .order_by_desc(J::Column::CreatedAt)
        .all(&state.db)
        .await?;

    let job_id = if let Some(j) = active_jobs
        .iter()
        .find(|j| job_runs_pipeline(j, active_pipeline) == pipeline_name)
    {
        // 同一流水线已有活跃 job → 复用，不再新建
        j.id.clone()
    } else if let Some(j) = active_jobs.first() {
        // 别的流水线正在翻译这本小说 → 不能并行
        return Err(AppError::BadRequest(format!(
            "novel_busy: pipeline '{}' is already running on this novel",
            job_runs_pipeline(j, active_pipeline)
        )));
    } else {
        // 逐字段构造（translation_jobs ActiveModel 不支持 ..Default::default()）
        let id = common::utils::uuid::new_translation_job_id();
        let now = chrono::Utc::now().timestamp();
        J::ActiveModel {
            id: Set(id.clone()),
            user_id: Set(auth_user.user.id.clone()),
            novel_id: Set(body.novel_id.clone()),
            status: Set(premium_job_status::QUEUED.into()),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("premium".into()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set(pipeline_name),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
        }
        .insert(&state.db)
        .await?
        .id
    };

    // 入队（fire and forget）
    state.job_queue.enqueue(job_id.clone()).await;

    Ok(ApiResponse::success_with(serde_json::json!({
        "job_id": job_id,
        "status": premium_job_status::QUEUED,
    })))
}

/// 任务实际会执行的流水线名称：登记为空的历史任务按配置的 `active_pipeline` 计。
fn job_runs_pipeline<'a>(job: &'a J::Model, active_pipeline: &'a str) -> &'a str {
    let name = translate::pipeline::effective_pipeline_name(&job.pipeline_name, active_pipeline);
    if name.is_empty() {
        "bootstrap_qa"
    } else {
        name
    }
}

/// GET /tasks/{id}：job 详情 + 章节 section 粒度翻译进度。
///
/// 进度统计：novel 下全部 section 数 vs 已 translated 数。
#[utoipa::path(
    get,
    summary = "任务详情 + 进度",
    path = "/api/v1/tasks/{id}",
    params(("id" = String, Path, description = "job ID")),
    responses((status = 200, description = "job 详情 + 章节 section 粒度翻译进度", body = serde_json::Value)),
    tag = "任务管理",
    security(("session" = [])),
)]
pub async fn detail(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(job_id): Path<String>,
) -> AppResult<Response> {
    let job = J::Entity::find_by_id(&job_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("job_not_found".into()))?;
    if job.user_id != auth_user.user.id {
        return Err(AppError::Forbidden("job_not_owned".into()));
    }

    let (total, translated) = if job.progress_total > 0 {
        (
            job.progress_total as u64,
            job.progress_done.clamp(0, job.progress_total) as u64,
        )
    } else {
        let total: u64 = S::Entity::find()
            .filter(S::Column::NovelId.eq(&job.novel_id))
            .count(&state.db)
            .await
            .unwrap_or(0);
        let translated: u64 = S::Entity::find()
            .filter(S::Column::NovelId.eq(&job.novel_id))
            .filter(S::Column::TranslationStatus.eq(chapter_section_status::TRANSLATED))
            .count(&state.db)
            .await
            .unwrap_or(0);
        (total, translated)
    };

    Ok(ApiResponse::success_with(serde_json::json!({
        "job_id": job.id,
        "status": job.status,
        "novel_id": job.novel_id,
        "pipeline_name": job.pipeline_name,
        "progress": {
            "unit": job.progress_unit,
            "sections": {
                "total": total,
                "translated": translated,
            }
        }
    })))
}

/// GET /tasks/page：分页列表（仅当前用户的 premium job，可按 novel_id 过滤）。
#[utoipa::path(
    get,
    summary = "任务分页查询",
    path = "/api/v1/tasks/page",
    params(ListQuery),
    responses((status = 200, description = "当前用户的 premium job 分页列表", body = serde_json::Value)),
    tag = "任务管理",
    security(("session" = [])),
)]
pub async fn task_page_list(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Query(q): Query<ListQuery>,
) -> AppResult<Response> {
    let page = q.page.unwrap_or(1).max(1);
    let per_page = q.per_page.unwrap_or(20).clamp(1, 100);

    let mut query = J::Entity::find()
        .filter(J::Column::UserId.eq(&auth_user.user.id))
        .filter(J::Column::JobKind.eq("premium"));
    if let Some(novel_id) = &q.novel_id {
        query = query.filter(J::Column::NovelId.eq(novel_id));
    }
    let pager = query
        .order_by_desc(J::Column::CreatedAt)
        .paginate(&state.db, per_page as u64);

    let total = pager.num_items().await.unwrap_or(0);
    let rows = pager.fetch_page((page - 1) as u64).await.unwrap_or_default();

    Ok(ApiResponse::success_with(serde_json::json!({
        "page": page,
        "per_page": per_page,
        "total": total,
        "items": rows.iter().map(|j| serde_json::json!({
            "job_id": j.id,
            "novel_id": j.novel_id,
            "status": j.status,
            "created_at": j.created_at,
        })).collect::<Vec<_>>(),
    })))
}

/// POST /tasks/{id}/cancel：触发 cancel + 落库 cancelled。
///
/// 流程：
/// 1. 取 job + 归属校验
/// 2. 从 cancel_registry 取出该 job 的 CancellationToken 并 cancel()
/// 3. 落库 status=cancelled（即使 worker 未注册 token，也强行标记）
#[utoipa::path(
    post,
    summary = "取消任务",
    path = "/api/v1/tasks/{id}/cancel",
    params(("id" = String, Path, description = "job ID")),
    responses((status = 200, description = "已触发取消并落库 cancelled", body = serde_json::Value)),
    tag = "任务管理",
    security(("session" = [])),
)]
pub async fn cancel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(job_id): Path<String>,
) -> AppResult<Response> {
    let job = J::Entity::find_by_id(&job_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("job_not_found".into()))?;
    if job.user_id != auth_user.user.id {
        return Err(AppError::Forbidden("job_not_owned".into()));
    }

    // 触发运行中的 task 取消（若 worker 尚未注册 token 则跳过）
    if let Some(token) = state.cancel_registry.read().await.get(&job_id) {
        token.cancel();
    }

    // 落库 cancelled；忽略错误（最坏情况：DB 写失败仍返回 ok，前端刷新可见真实状态）
    let now = chrono::Utc::now().timestamp();
    let _ = J::Entity::update_many()
        .col_expr(J::Column::Status, Expr::value(premium_job_status::CANCELLED))
        .col_expr(J::Column::UpdatedAt, Expr::value(now))
        .filter(J::Column::Id.eq(&job_id))
        .exec(&state.db)
        .await;

    Ok(ApiResponse::success())
}

/// DELETE /tasks/{id}（语义 A：只删 job 记录，译文保留）。
///
/// 仅允许终态（done/failed/cancelled）的 job 被删除。
#[utoipa::path(
    delete,
    summary = "删除任务记录",
    path = "/api/v1/tasks/{id}",
    params(("id" = String, Path, description = "job ID")),
    responses((status = 200, description = "job 记录已删除（译文保留；仅终态 job 可删）", body = serde_json::Value)),
    tag = "任务管理",
    security(("session" = [])),
)]
pub async fn delete(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(job_id): Path<String>,
) -> AppResult<Response> {
    let job = J::Entity::find_by_id(&job_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("job_not_found".into()))?;
    if job.user_id != auth_user.user.id {
        return Err(AppError::Forbidden("job_not_owned".into()));
    }

    // 仅终态可删
    if !matches!(
        job.status.as_str(),
        "done" | "failed" | "cancelled"
    ) {
        return Err(AppError::BadRequest("job_not_finished".into()));
    }

    // 删除 job 记录；忽略错误（如已被并发删除）
    J::Entity::delete_by_id(job_id.clone())
        .exec(&state.db)
        .await
        .ok();

    Ok(ApiResponse::success())
}
