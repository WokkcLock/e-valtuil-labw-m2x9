//! 流水线相关接口：列出可用的翻译流水线及其自声明的动作与能力，按 (书, 流水线) 读写术语表。
//!
//! 接口层只通过 `translate::pipeline` 的公开入口与流水线打交道：注册表说明有哪些流水线、各自声明了哪些动作、
//! 是否带术语表编辑器；术语的存取全部交给流水线自己的 `GlossaryEditor`。接口层不读任何流水线的私有状态。

use axum::extract::{Path as AxumPath, State};
use axum::response::Response;
use axum::Json;

use super::models::*;
use crate::auth::middleware::AuthUser;
use crate::state::AppState;
use common::error::{ApiResponse, AppError, AppResult};
use std::sync::Arc;

use translate::pipeline::{default_registry, pipeline_name_for_job, TranslationPipeline};

/// 请求里的流水线名称：显式给出的（去除首尾空白后）必须已注册；不传或留空时退默认流水线
/// （`DEFAULT_PIPELINE_NAME`，服务没有「当前流水线」配置，每个任务显式登记自己的流水线）。
pub(crate) fn resolve_pipeline_name(requested: Option<&str>) -> AppResult<String> {
    match requested.map(str::trim) {
        Some(name) if !name.is_empty() => {
            if !translate::pipeline::is_registered(name) {
                return Err(AppError::BadRequest(format!("unknown_pipeline: {name}")));
            }
            Ok(name.to_owned())
        }
        _ => Ok(pipeline_name_for_job("")),
    }
}

/// 阅读接口的 `pipeline` 参数：显式给出的必须是已注册流水线；不传时用这本书的主流水线。
pub(crate) async fn resolve_reading_pipeline(
    requested: Option<&str>,
    novel_id: &str,
    db: &sea_orm::DatabaseConnection,
) -> AppResult<String> {
    match requested.map(str::trim) {
        Some(name) if !name.is_empty() => resolve_pipeline_name(Some(name)).map(|_| name.to_owned()),
        _ => translate::contract::primary_pipeline(db, novel_id).await,
    }
}

/// GET /pipelines：已注册的流水线；`active` 是前端下拉的默认选中项（固定为默认流水线）。
#[utoipa::path(
    get,
    summary = "已注册的翻译流水线",
    path = "/api/v1/pipelines",
    responses((status = 200, description = "流水线列表（含各自声明的动作与能力）与服务的默认流水线", body = PipelineListResponse)),
    tag = "流水线",
    security(("session" = [])),
)]
pub async fn list_pipelines(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> AppResult<Response> {
    let registry = default_registry();
    let user_id = auth_user.user.id;
    let mut items = Vec::new();
    for (name, description) in registry.list() {
        let pipeline = registry
            .get_if_registered(name)
            .expect("listed pipeline is registered");
        // 装载是否齐全由 ProviderResolver 判定（与任务开始时同一套规则）
        let configured = state
            .resolver
            .resolve(&state.db, &user_id, pipeline.as_ref())
            .await
            .is_ok();
        let editor = registry.glossary_editor(name);
        items.push(PipelineItem {
            name: name.to_owned(),
            description: description.to_owned(),
            actions: registry
                .actions(name)
                .into_iter()
                .map(|action| PipelineAction {
                    key: action.key.to_owned(),
                    label: action.label.to_owned(),
                    description: action.description.to_owned(),
                })
                .collect(),
            capabilities: PipelineCapabilities {
                glossary: editor.is_some(),
                glossary_editable: editor.is_some_and(|editor| editor.editable()),
            },
            slots: pipeline
                .llm_slots()
                .into_iter()
                .map(|s| PipelineSlot {
                    key: s.key.to_owned(),
                    label: s.label.to_owned(),
                    description: s.description.to_owned(),
                })
                .collect(),
            configured,
        });
    }
    let active = resolve_pipeline_name(None)?;
    Ok(ApiResponse::success_with(PipelineListResponse {
        active,
        items,
    }))
}

/// 归属校验：别人的书和不存在的书同样回 404，不区分。
async fn ensure_novel_owned(state: &AppState, user_id: &str, novel_id: &str) -> AppResult<()> {
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
    common::entities::novels::Entity::find()
        .filter(common::entities::novels::Column::Id.eq(novel_id))
        .filter(common::entities::novels::Column::UserId.eq(user_id))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))?;
    Ok(())
}

/// 取带术语表的流水线：未注册 → 404 `unknown_pipeline`；注册了但没有术语表 → 404 `glossary_not_supported`。
fn glossary_pipeline(pipeline_name: &str) -> AppResult<Arc<dyn TranslationPipeline>> {
    let pipeline = default_registry()
        .get_if_registered(pipeline_name)
        .ok_or_else(|| AppError::NotFound(format!("unknown_pipeline: {pipeline_name}")))?;
    if pipeline.glossary().is_none() {
        return Err(AppError::NotFound(format!(
            "glossary_not_supported: {pipeline_name}"
        )));
    }
    Ok(pipeline)
}
/// GET /novels/{novel_id}/pipelines/{pipeline_name}/glossary：某本书在某条流水线下的术语表。
#[utoipa::path(
    get,
    summary = "术语表（用户术语 + 流水线产出）",
    path = "/api/v1/novels/{novel_id}/pipelines/{pipeline_name}/glossary",
    params(
        ("novel_id" = String, Path, description = "小说 ID"),
        ("pipeline_name" = String, Path, description = "流水线名"),
    ),
    responses(
        (status = 200, description = "术语列表与是否可编辑", body = GlossaryResponse),
        (status = 404, description = "novel_not_found / unknown_pipeline / glossary_not_supported", body = serde_json::Value),
    ),
    tag = "流水线",
    security(("session" = [])),
)]
pub async fn get_glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath((novel_id, pipeline_name)): AxumPath<(String, String)>,
) -> AppResult<Response> {
    ensure_novel_owned(&state, &auth_user.user.id, &novel_id).await?;
    let pipeline = glossary_pipeline(&pipeline_name)?;
    let editor = pipeline.glossary().expect("pipeline has a glossary editor");
    let terms = editor
        .list(&state.db, &novel_id)
        .await?
        .into_iter()
        .map(GlossaryTerm::from)
        .collect();
    Ok(ApiResponse::success_with(GlossaryResponse {
        novel_id,
        pipeline: pipeline_name,
        terms,
        editable: editor.editable(),
    }))
}

/// PUT /novels/{novel_id}/pipelines/{pipeline_name}/glossary：新增或修改一条用户术语。
#[utoipa::path(
    put,
    summary = "新增 / 修改用户术语",
    path = "/api/v1/novels/{novel_id}/pipelines/{pipeline_name}/glossary",
    params(
        ("novel_id" = String, Path, description = "小说 ID"),
        ("pipeline_name" = String, Path, description = "流水线名"),
    ),
    request_body = GlossaryTermInput,
    responses(
        (status = 200, description = "写入后的术语", body = GlossaryTerm),
        (status = 400, description = "glossary_read_only / glossary_term_requires_source_and_target", body = serde_json::Value),
        (status = 404, description = "novel_not_found / unknown_pipeline / glossary_not_supported", body = serde_json::Value),
    ),
    tag = "流水线",
    security(("session" = [])),
)]
pub async fn put_glossary_term(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath((novel_id, pipeline_name)): AxumPath<(String, String)>,
    Json(input): Json<GlossaryTermInput>,
) -> AppResult<Response> {
    ensure_novel_owned(&state, &auth_user.user.id, &novel_id).await?;
    let pipeline = glossary_pipeline(&pipeline_name)?;
    let editor = pipeline.glossary().expect("pipeline has a glossary editor");
    if !editor.editable() {
        return Err(AppError::BadRequest(format!(
            "glossary_read_only: {pipeline_name}"
        )));
    }
    let term = editor
        .upsert(
            &state.db,
            &novel_id,
            translate::pipeline::GlossaryTermInput {
                id: input.id,
                source: input.source,
                target: input.target,
                note: input.note,
            },
        )
        .await?;
    Ok(ApiResponse::success_with(GlossaryTerm::from(term)))
}

/// DELETE /novels/{novel_id}/pipelines/{pipeline_name}/glossary/{term_id}：删除一条用户术语。
#[utoipa::path(
    delete,
    summary = "删除用户术语",
    path = "/api/v1/novels/{novel_id}/pipelines/{pipeline_name}/glossary/{term_id}",
    params(
        ("novel_id" = String, Path, description = "小说 ID"),
        ("pipeline_name" = String, Path, description = "流水线名"),
        ("term_id" = String, Path, description = "术语 id"),
    ),
    responses(
        (status = 200, description = "已删除", body = serde_json::Value),
        (status = 400, description = "glossary_read_only", body = serde_json::Value),
        (status = 404, description = "novel_not_found / unknown_pipeline / glossary_not_supported / glossary_term_not_found", body = serde_json::Value),
    ),
    tag = "流水线",
    security(("session" = [])),
)]
pub async fn delete_glossary_term(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath((novel_id, pipeline_name, term_id)): AxumPath<(String, String, String)>,
) -> AppResult<Response> {
    ensure_novel_owned(&state, &auth_user.user.id, &novel_id).await?;
    let pipeline = glossary_pipeline(&pipeline_name)?;
    let editor = pipeline.glossary().expect("pipeline has a glossary editor");
    if !editor.editable() {
        return Err(AppError::BadRequest(format!(
            "glossary_read_only: {pipeline_name}"
        )));
    }
    editor.delete(&state.db, &novel_id, &term_id).await?;
    Ok(ApiResponse::success())
}
