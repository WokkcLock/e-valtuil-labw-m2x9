//! 任务管理：premium 任务生命周期的 HTTP handlers。
//!
//! 5 个 handler 对应 premium job 的生命周期：
//! - `start`：建 job(queued) + enqueue + 去重（同 novel 已有同流水线、模式兼容的活跃 job 则返回已有）
//! - `detail`：查询单个 job 详情 + 流水线自己上报的进度
//! - `list`：当前用户的 premium job 分页列表
//! - `cancel`：触发 CancellationToken + 落库 cancelled
//! - `delete`：仅删 job 记录（译文保留）
//!
//! 路由 RESTful 化为 /api/v1/tasks/*，注册见 `routes::task_man_routes`。

use std::collections::{HashMap, HashSet};

use axum::extract::{Path, Query, State};
use axum::response::Response;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait,
    PaginatorTrait, QueryFilter, QueryOrder, QuerySelect,
};
use translate::pipeline::{JobMode, pipeline_name_for_job};

use super::models::{
    ListQuery, StartBody, StartResponse, TaskDetail, TaskListItem, TaskListResponse, TaskProgress,
};
use crate::auth::middleware::AuthUser;
use crate::state::AppState;
use common::constants::{chapter_section_status, premium_job_status};
use common::entities::{chapter_sections as S, novels, translation_jobs as J};
use common::error::{ApiResponse, AppError, AppResult};

/// POST /tasks：建 job(queued) + enqueue + 去重。
///
/// 流水线：请求里的 `pipeline_name` 必填且必须是已注册的名称（见 GET /pipelines）。
///
/// 模式（`mode`，默认 `translate`）：`translate` 只译待翻译章节；`retranslate` 先清掉本流水线在这本书上的译文与进度再整本重译；
/// 其他值必须是该流水线 `GET /pipelines` 里 `actions[]` 的 key（如 `bootstrap` 预分析、`glossary` 提取术语），否则 400 `unknown_mode`。
/// 任务状态是通用的 queued/running/done/failed/cancelled，当前阶段由流水线自报在 `stage` 里。
///
/// 去重规则：同 novel 已有活跃 job（queued/running）时，同一流水线且模式兼容（`translate` 可搭 `retranslate` 的便车，其余必须相同）
/// 直接返回该 job_id；模式不兼容或活跃 job 属于别的流水线时返回 400 `novel_busy`——一本书同时只有一个活动任务。
#[utoipa::path(
    post,
    summary = "触发任务",
    path = "/api/v1/tasks",
    request_body = StartBody,
    responses((status = 200, description = "job 已创建/复用并 enqueue，返回 job_id / status / mode / pipeline_name / reused", body = StartResponse)),
    tag = "任务管理",
    security(("session" = [])),
)]
pub async fn start(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(body): axum::Json<StartBody>,
) -> AppResult<Response> {
    // 先校验请求体：流水线必须显式指定且已注册（服务没有「当前流水线」配置），再查库
    let pipeline_name = body
        .pipeline_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| AppError::BadRequest("pipeline_name is required (see GET /api/v1/pipelines)".into()))?;
    let pipeline_name = pipeline_name.to_owned();
    if !translate::pipeline::is_registered(&pipeline_name) {
        return Err(AppError::BadRequest(format!("unknown_pipeline: {pipeline_name}")));
    }

    // 取 novel 并做归属校验
    let novel = novels::Entity::find_by_id(&body.novel_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))?;
    if novel.user_id != auth_user.user.id {
        return Err(AppError::Forbidden("novel_not_owned".into()));
    }

    // 流水线的每个 LLM 槽位都必须已装载 provider，否则任务一开跑就会失败；在这里直接拒绝
    if let Some(executor) = translate::pipeline::default_registry().get_if_registered(&pipeline_name) {
        state
            .resolver
            .resolve(&state.db, &auth_user.user.id, executor.as_ref())
            .await
            .map_err(|e| AppError::BadRequest(format!("pipeline_not_configured: {e}")))?;
    }

    // 模式：不传按普通翻译；translate / retranslate 之外的都是流水线自声明的动作，
    // 动作 key 必须在所选流水线的 actions() 里
    let mode = match body.mode.as_deref().map(str::trim) {
        None | Some("") => JobMode::Translate,
        Some(raw) => {
            let mode = JobMode::parse(raw)
                .ok_or_else(|| AppError::BadRequest(format!("unknown_mode: {raw}")))?;
            if let JobMode::Action(key) = &mode {
                let known = translate::pipeline::default_registry()
                    .actions(&pipeline_name)
                    .iter()
                    .any(|action| action.key == key);
                if !known {
                    return Err(AppError::BadRequest(format!("unknown_mode: {raw}")));
                }
            }
            mode
        }
    };

    // 去重：查同 novel 的活跃 premium job（最新的在前）
    let active_jobs = J::Entity::find()
        .filter(J::Column::NovelId.eq(&body.novel_id))
        .filter(J::Column::JobKind.eq("premium"))
        .filter(J::Column::Status.is_in(vec![
            premium_job_status::QUEUED,
            premium_job_status::RUNNING,
        ]))
        .order_by_desc(J::Column::CreatedAt)
        .order_by_desc(J::Column::Id)
        .all(&state.db)
        .await?;

    // (job_id, 任务当前状态, 任务实际的模式, 是否复用)
    let (job_id, status, job_mode, reused) = match active_jobs
        .iter()
        .find(|j| pipeline_name_for_job(&j.pipeline_name) == pipeline_name)
    {
        // 同一流水线已有活跃 job：模式兼容就复用，否则它正在做另一件事，不能搭便车
        Some(j) => {
            let active_mode = JobMode::from_stored(&j.mode);
            if !mode.is_satisfied_by(active_mode.clone()) {
                return Err(AppError::BadRequest(format!(
                    "novel_busy: pipeline '{}' is already running on this novel in '{}' mode",
                    pipeline_name,
                    active_mode.as_str()
                )));
            }
            (j.id.clone(), j.status.clone(), active_mode, true)
        }
        // 别的流水线正在翻译这本小说 → 不能并行
        None if !active_jobs.is_empty() => {
            return Err(AppError::BadRequest(format!(
                "novel_busy: pipeline '{}' is already running on this novel",
                pipeline_name_for_job(&active_jobs[0].pipeline_name)
            )));
        }
        None => {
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
                stage: Set(String::new()),
                pipeline_name: Set(pipeline_name.clone()),
                mode: Set(mode.as_str().to_owned()),
                progress_total: Set(0),
                progress_done: Set(0),
                progress_unit: Set("block".into()),
            }
            .insert(&state.db)
            .await?;
            (id, premium_job_status::QUEUED.to_owned(), mode, false)
        }
    };

    // 入队（fire and forget）
    state.job_queue.enqueue(job_id.clone()).await;

    Ok(ApiResponse::success_with(StartResponse {
        job_id,
        status,
        pipeline_name,
        mode: job_mode.as_str().to_owned(),
        reused,
    }))
}

/// 任务行上流水线自己上报的进度（还没上报时为 0 / 0）。
fn reported_progress(job: &J::Model) -> TaskProgress {
    let total = job.progress_total.max(0);
    TaskProgress {
        unit: job.progress_unit.clone(),
        done: job.progress_done.clamp(0, total),
        total,
    }
}

/// 详情页的进度：优先用流水线自己上报的数字。
///
/// 只有没登记流水线名称的老任务才回退去数 `chapter_sections`——那时只有 `bootstrap_qa` 一条流水线，
/// 它的进度就是 section 的翻译数。新任务即使还没上报（0 / 0）也不去读别的流水线的私有表。
async fn job_progress(db: &DatabaseConnection, job: &J::Model) -> AppResult<TaskProgress> {
    if !job.pipeline_name.trim().is_empty() || job.progress_total > 0 {
        return Ok(reported_progress(job));
    }
    let of_novel = S::Entity::find().filter(S::Column::NovelId.eq(&job.novel_id));
    let total = i64::try_from(of_novel.clone().count(db).await?).unwrap_or(i64::MAX);
    let translated = i64::try_from(
        of_novel
            .filter(S::Column::TranslationStatus.eq(chapter_section_status::TRANSLATED))
            .count(db)
            .await?,
    )
    .unwrap_or(i64::MAX);
    Ok(TaskProgress {
        unit: job.progress_unit.clone(),
        done: translated,
        total,
    })
}

/// 取这批任务对应小说的标题（只查当前用户名下的，不读别人的书名）。
async fn novel_titles(
    db: &DatabaseConnection,
    user_id: &str,
    jobs: &[J::Model],
) -> AppResult<HashMap<String, String>> {
    let ids: Vec<String> = jobs
        .iter()
        .map(|job| job.novel_id.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, String)> = novels::Entity::find()
        .select_only()
        .column(novels::Column::Id)
        .column(novels::Column::Title)
        .filter(novels::Column::Id.is_in(ids))
        .filter(novels::Column::UserId.eq(user_id))
        .into_tuple::<(String, String)>()
        .all(db)
        .await?;
    Ok(rows.into_iter().collect())
}

/// GET /tasks/{id}：job 详情 + 流水线自己上报的进度。
#[utoipa::path(
    get,
    summary = "任务详情 + 进度",
    path = "/api/v1/tasks/{id}",
    params(("id" = String, Path, description = "job ID")),
    responses((status = 200, description = "job 详情 + 进度（done / total / unit）", body = TaskDetail)),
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

    let progress = job_progress(&state.db, &job).await?;
    let pipeline_name = pipeline_name_for_job(&job.pipeline_name);
    let mode = JobMode::from_stored(&job.mode).as_str().to_owned();
    Ok(ApiResponse::success_with(TaskDetail {
        job_id: job.id,
        status: job.status,
        novel_id: job.novel_id,
        pipeline_name,
        mode,
        stage: job.stage,
        created_at: job.created_at,
        updated_at: job.updated_at,
        progress,
    }))
}

/// GET /tasks/page：分页列表（仅当前用户的 premium job，可按 novel_id 过滤，最新的在前）。
#[utoipa::path(
    get,
    summary = "任务分页查询",
    path = "/api/v1/tasks/page",
    params(ListQuery),
    responses((status = 200, description = "当前用户的 premium job 分页列表", body = TaskListResponse)),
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
    // 创建时间只精确到秒，同一秒内的任务按 id 再排一次，保证「最新在前」是稳定的
    let pager = query
        .order_by_desc(J::Column::CreatedAt)
        .order_by_desc(J::Column::Id)
        .paginate(&state.db, per_page as u64);

    let total = i64::try_from(pager.num_items().await?).unwrap_or(i64::MAX);
    let rows = pager.fetch_page((page - 1) as u64).await?;
    let titles = novel_titles(&state.db, &auth_user.user.id, &rows).await?;

    let items = rows
        .iter()
        .map(|job| TaskListItem {
            job_id: job.id.clone(),
            novel_id: job.novel_id.clone(),
            novel_title: titles.get(&job.novel_id).cloned(),
            status: job.status.clone(),
            pipeline_name: pipeline_name_for_job(&job.pipeline_name),
            mode: JobMode::from_stored(&job.mode).as_str().to_owned(),
            stage: job.stage.clone(),
            created_at: job.created_at,
            updated_at: job.updated_at,
            progress: reported_progress(job),
        })
        .collect();

    Ok(ApiResponse::success_with(TaskListResponse {
        page,
        per_page,
        total,
        items,
    }))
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
