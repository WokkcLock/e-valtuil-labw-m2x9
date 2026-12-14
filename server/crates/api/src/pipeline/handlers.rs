//! 流水线相关接口：列出可用的翻译流水线，查看某本书预分析（“训练”）得到的术语。
//!
//! 接口层只通过 [`translate::pipeline`] 的公开入口与流水线打交道：注册表说明有哪些流水线、
//! 能不能单独跑预分析；术语由流水线自己的 `analysis_terms` 交出。接口层不读任何流水线的私有状态。

use axum::extract::{Path as AxumPath, Query, State};
use axum::response::Response;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};

use super::models::*;
use crate::auth::middleware::AuthUser;
use crate::state::AppState;
use common::constants::{glossary_origin, glossary_scope_type, glossary_status};
use common::entities::{glossary_entries, novels};
use common::error::{ApiResponse, AppError, AppResult};
use translate::pipeline::default_registry;

/// 请求里的流水线名称：显式给出的（去除首尾空白后）必须已注册；不传或留空时沿用配置的
/// `active_pipeline`，连它也是空白时退回 `bootstrap_qa`。
pub(crate) fn resolve_pipeline_name(
    requested: Option<&str>,
    active_pipeline: &str,
) -> AppResult<String> {
    match requested.map(str::trim) {
        Some(name) if !name.is_empty() => {
            if !translate::pipeline::is_registered(name) {
                return Err(AppError::BadRequest(format!("unknown_pipeline: {name}")));
            }
            Ok(name.to_owned())
        }
        _ => Ok(match active_pipeline.trim() {
            "" => "bootstrap_qa".to_owned(),
            name => name.to_owned(),
        }),
    }
}

/// GET /pipelines：已注册的流水线，以及服务的默认流水线。
#[utoipa::path(
    get,
    summary = "已注册的翻译流水线",
    path = "/api/v1/pipelines",
    responses((status = 200, description = "流水线列表与服务的默认流水线", body = PipelineListResponse)),
    tag = "流水线",
    security(("session" = [])),
)]
pub async fn list_pipelines(
    State(state): State<AppState>,
    _auth_user: AuthUser,
) -> AppResult<Response> {
    let registry = default_registry();
    let items = registry
        .list()
        .into_iter()
        .map(|(name, description)| PipelineItem {
            name: name.to_owned(),
            description: description.to_owned(),
            supports_analysis: registry
                .get_if_registered(name)
                .is_some_and(|pipeline| pipeline.supports_analysis()),
        })
        .collect();
    let active = resolve_pipeline_name(None, &state.config.active_pipeline)?;
    Ok(ApiResponse::success_with(PipelineListResponse {
        active,
        items,
    }))
}

/// GET /novels/{novel_id}/glossary：某本书的术语表。
///
/// `terms` 是指定流水线预分析得到的术语（由流水线自己交出）；`user_terms` 是用户手工维护的术语，
/// 与流水线无关，所有流水线翻译时都会遵守。
#[utoipa::path(
    get,
    summary = "术语表（预分析结果 + 用户术语）",
    path = "/api/v1/novels/{novel_id}/glossary",
    params(("novel_id" = String, Path, description = "小说 ID"), GlossaryQuery),
    responses((status = 200, description = "该小说在指定流水线下预分析得到的术语，以及用户手工维护的术语", body = GlossaryResponse)),
    tag = "流水线",
    security(("session" = [])),
)]
pub async fn glossary(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    Query(query): Query<GlossaryQuery>,
) -> AppResult<Response> {
    // 归属校验：别人的书和不存在的书同样回 404，不区分
    novels::Entity::find()
        .filter(novels::Column::Id.eq(&novel_id))
        .filter(novels::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))?;

    let pipeline = resolve_pipeline_name(query.pipeline.as_deref(), &state.config.active_pipeline)?;
    // 名称已经校验过；万一是配置指向了未注册的流水线，按“没有术语”处理而不是让请求失败
    let terms = match default_registry().get_if_registered(&pipeline) {
        Some(executor) => executor
            .analysis_terms(&state.db, &novel_id)
            .await?
            .into_iter()
            .map(|term| GlossaryTerm {
                source: term.source,
                target: term.target,
                note: term.note,
                origin: "pipeline".to_owned(),
                term_type: None,
            })
            .collect(),
        None => Vec::new(),
    };

    // 与各流水线运行时读取用户术语的范围一致：全局或本小说，来源为 user / manual，未被驳回或取代
    let user_rows = glossary_entries::Entity::find()
        .filter(
            glossary_entries::Column::Origin
                .is_in([glossary_origin::USER, glossary_origin::MANUAL]),
        )
        .filter(
            glossary_entries::Column::Status
                .is_not_in([glossary_status::REJECTED, glossary_status::SUPERSEDED]),
        )
        .filter(
            glossary_entries::Column::ScopeType
                .eq(glossary_scope_type::GLOBAL)
                .or(glossary_entries::Column::ScopeType
                    .eq(glossary_scope_type::NOVEL)
                    .and(glossary_entries::Column::ScopeId.eq(&novel_id))),
        )
        .order_by_desc(glossary_entries::Column::Priority)
        .all(&state.db)
        .await?;
    let user_terms = user_rows
        .into_iter()
        .map(|row| GlossaryTerm {
            source: row.source_term.unwrap_or_default().trim().to_owned(),
            target: row.target_term.unwrap_or_default().trim().to_owned(),
            note: row
                .prompt_hint
                .or(row.description)
                .unwrap_or_default()
                .trim()
                .to_owned(),
            origin: row.origin,
            term_type: Some(row.term_type),
        })
        .collect();

    Ok(ApiResponse::success_with(GlossaryResponse {
        novel_id,
        pipeline,
        terms,
        user_terms,
    }))
}
