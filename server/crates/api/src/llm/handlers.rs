//! 设置页 LLM 配置接口：provider 增删改查、连通性测试、流水线装载（槽位 ↔ provider/model）。
//!
//! 所有 provider 按当前用户隔离；api_key 明文入库，响应里只回脱敏值。
//! 任务开始时由 `ProviderResolver` 读取同一套装载记录组装 LlmClient，接口层不缓存任何 key。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::response::Response;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, TransactionTrait,
    EntityTrait, PaginatorTrait, QueryFilter, QueryOrder,
};

use super::models::*;
use crate::auth::middleware::AuthUser;
use crate::state::AppState;
use common::audit::{AuditEntry, log_audit};
use common::config::{LlmApiTypes, LlmModelConfig, LlmProviderConfig, ProviderKind};
use common::entities::{user_llm_providers as P, user_pipeline_bindings as B};
use common::error::{ApiResponse, AppError, AppResult};
use common::user_llm::{mask_secret, model_options, provider_config_from_row};
use translate::llm_client::{LlmClient, LlmMessage, LlmRequest};
use translate::pipeline::default_registry;

/// 请求体 + 明文 key → 可入库的 provider 配置（含基本校验）。省略的字段取与 TOML 相同的默认值。
fn build_config(
    body: &ProviderBody,
    api_key: String,
    api_types: &LlmApiTypes,
) -> AppResult<LlmProviderConfig> {
    let kind = if body.kind.trim().is_empty() {
        ProviderKind::default()
    } else {
        ProviderKind::parse(body.kind.trim()).map_err(|e| AppError::BadRequest(e.to_string()))?
    };
    // 类型开关（[llm.api_types]）在接口层就拦住，避免存进一条永远跑不起来的 provider
    if !api_types.is_enabled(kind) {
        return Err(AppError::BadRequest(format!(
            "api_type_disabled: provider 类型「{}」已在配置 [llm.api_types] 中关闭",
            kind.as_str()
        )));
    }
    let mut models = HashMap::new();
    for (model, raw) in &body.models {
        let cfg: LlmModelConfig = serde_json::from_value(raw.clone())
            .map_err(|e| AppError::BadRequest(format!("models.{model}: {e}")))?;
        models.insert(model.clone(), cfg);
    }
    let cfg = LlmProviderConfig {
        kind,
        api_key,
        base_url: body.base_url.trim().to_owned(),
        chat_path: body
            .chat_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("/chat/completions")
            .to_owned(),
        headers: body.headers.clone(),
        timeout_seconds: body.timeout_seconds.unwrap_or(20),
        stream: body.stream.unwrap_or(false),
        default_model: body.default_model.trim().to_owned(),
        default_temperature: body.default_temperature.unwrap_or(0.3),
        models,
        rate_limit_per_min: body.rate_limit_per_min,
        max_concurrency: body.max_concurrency,
    };
    cfg.validate().map_err(|e| AppError::BadRequest(e.to_string()))?;
    Ok(cfg)
}

/// 全字段的 ActiveModel：新建与更新共用（更新时保留 id / created_at）。
fn active_model(
    existing: Option<(&P::Model, i64)>,
    user_id: &str,
    body: &ProviderBody,
    cfg: &LlmProviderConfig,
    now: i64,
) -> P::ActiveModel {
    P::ActiveModel {
        id: match existing {
            Some((row, _)) => Set(row.id.clone()),
            None => Set(common::utils::uuid::new_llm_provider_id()),
        },
        user_id: Set(user_id.to_owned()),
        name: Set(body.name.trim().to_owned()),
        kind: Set(cfg.kind.as_str().to_owned()),
        base_url: Set(cfg.base_url.clone()),
        api_key: Set(cfg.api_key.clone()),
        chat_path: Set(cfg.chat_path.clone()),
        headers_json: Set(serde_json::to_string(&cfg.headers).unwrap_or_else(|_| "{}".into())),
        timeout_seconds: Set(cfg.timeout_seconds as i64),
        stream: Set(cfg.stream),
        default_model: Set(cfg.default_model.clone()),
        default_temperature: Set(cfg.default_temperature),
        models_json: Set(serde_json::to_string(&cfg.models).unwrap_or_else(|_| "{}".into())),
        rate_limit_per_min: Set(cfg.rate_limit_per_min.map(|v| v as i64)),
        max_concurrency: Set(cfg.max_concurrency.map(|v| v as i64)),
        created_at: Set(existing.map(|(_, c)| c).unwrap_or(now)),
        updated_at: Set(now),
    }
}

/// 当前用户的 provider；不存在或不属于当前用户都按 404 处理（不泄露他人 provider 的存在性）。
async fn owned_provider(db: &DatabaseConnection, user_id: &str, id: &str) -> AppResult<P::Model> {
    P::Entity::find_by_id(id)
        .one(db)
        .await?
        .filter(|row| row.user_id == user_id)
        .ok_or_else(|| AppError::NotFound(format!("provider_not_found: {id}")))
}

async fn ensure_name_free(
    db: &DatabaseConnection,
    user_id: &str,
    name: &str,
    except_id: Option<&str>,
) -> AppResult<()> {
    let mut query = P::Entity::find().filter(P::Column::UserId.eq(user_id)).filter(P::Column::Name.eq(name));
    if let Some(id) = except_id {
        query = query.filter(P::Column::Id.ne(id));
    }
    if query.count(db).await? > 0 {
        return Err(AppError::Conflict(format!(
            "provider_name_taken: 已有同名 provider「{name}」"
        )));
    }
    Ok(())
}

async fn bindings_for_user(db: &DatabaseConnection, user_id: &str) -> AppResult<Vec<B::Model>> {
    Ok(B::Entity::find()
        .filter(B::Column::UserId.eq(user_id))
        .order_by_asc(B::Column::PipelineName)
        .order_by_asc(B::Column::Slot)
        .all(db)
        .await?)
}

fn to_item(
    row: P::Model,
    bindings: Vec<ProviderBindingRef>,
    api_types: &LlmApiTypes,
) -> AppResult<ProviderItem> {
    let cfg = provider_config_from_row(&row)?;
    let model_options = model_options(&cfg);
    let models = cfg
        .models
        .iter()
        .map(|(k, v)| (k.clone(), serde_json::to_value(v).unwrap_or(serde_json::Value::Null)))
        .collect();
    Ok(ProviderItem {
        id: row.id,
        name: row.name,
        kind: row.kind,
        enabled: api_types.is_enabled(cfg.kind),
        base_url: row.base_url,
        api_key_masked: mask_secret(&row.api_key),
        chat_path: row.chat_path,
        headers: cfg.headers,
        timeout_seconds: cfg.timeout_seconds,
        stream: row.stream,
        default_model: row.default_model,
        default_temperature: row.default_temperature,
        models,
        rate_limit_per_min: cfg.rate_limit_per_min,
        max_concurrency: cfg.max_concurrency,
        model_options,
        bindings,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

/// 审计（失败不影响主流程）。
async fn audit(state: &AppState, user_id: &str, action: &str, resource_id: &str) {
    log_audit(
        &state.db,
        AuditEntry {
            user_id: Some(user_id.to_owned()),
            action: action.into(),
            resource_id: Some(resource_id.to_owned()),
            ip: None,
            user_agent: None,
            result: "success".into(),
        },
    )
    .await
    .ok();
}

/// GET /llm/providers：当前用户的全部 provider（含被哪些流水线装载）。
#[utoipa::path(
    get,
    summary = "当前用户的 LLM provider 列表",
    path = "/api/v1/llm/providers",
    responses((status = 200, description = "provider 列表，api_key 只回脱敏值", body = ProviderListResponse)),
    tag = "LLM 配置",
    security(("session" = [])),
)]
pub async fn list_providers(State(state): State<AppState>, auth_user: AuthUser) -> AppResult<Response> {
    let uid = auth_user.user.id;
    let rows = P::Entity::find()
        .filter(P::Column::UserId.eq(uid.as_str()))
        .order_by_asc(P::Column::Name)
        .all(&state.db)
        .await?;
    let mut by_provider: HashMap<String, Vec<ProviderBindingRef>> = HashMap::new();
    for b in bindings_for_user(&state.db, &uid).await? {
        by_provider.entry(b.provider_id).or_default().push(ProviderBindingRef {
            pipeline_name: b.pipeline_name,
            slot: b.slot,
        });
    }
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let refs = by_provider.remove(&row.id).unwrap_or_default();
        items.push(to_item(row, refs, &state.config.llm_api_types)?);
    }
    Ok(ApiResponse::success_with(ProviderListResponse { items }))
}

/// GET /llm/api-types：配置 `[llm.api_types]` 里各 provider 接口类型的开关，设置页据此决定「类型」下拉有哪些选项。
#[utoipa::path(
    get,
    summary = "provider 接口类型开关",
    path = "/api/v1/llm/api-types",
    responses((status = 200, description = "全部接口类型及其是否开启", body = ApiTypeListResponse)),
    tag = "LLM 配置",
    security(("session" = [])),
)]
pub async fn list_api_types(
    State(state): State<AppState>,
    _auth_user: AuthUser,
) -> AppResult<Response> {
    let api_types = &state.config.llm_api_types;
    let items = LlmApiTypes::KINDS
        .iter()
        .map(|kind| ApiTypeItem { kind: kind.as_str().to_owned(), enabled: api_types.is_enabled(*kind) })
        .collect();
    Ok(ApiResponse::success_with(ApiTypeListResponse { items }))
}

/// POST /llm/providers：新建 provider。
#[utoipa::path(
    post,
    summary = "新建 LLM provider",
    path = "/api/v1/llm/providers",
    request_body(content = ProviderBody, description = "provider 配置，api_key 必填"),
    responses(
        (status = 200, description = "新建后的 provider", body = ProviderItem),
        (status = 400, description = "配置不合法"),
        (status = 409, description = "同名 provider 已存在"),
    ),
    tag = "LLM 配置",
    security(("session" = [])),
)]
pub async fn create_provider(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(body): axum::Json<ProviderBody>,
) -> AppResult<Response> {
    let uid = auth_user.user.id;
    if body.name.trim().is_empty() {
        return Err(AppError::BadRequest("name is required".into()));
    }
    if body.api_key.trim().is_empty() {
        return Err(AppError::BadRequest("api_key is required".into()));
    }
    ensure_name_free(&state.db, &uid, body.name.trim(), None).await?;
    let cfg = build_config(&body, body.api_key.trim().to_owned(), &state.config.llm_api_types)?;
    let row = active_model(None, &uid, &body, &cfg, chrono::Utc::now().timestamp())
        .insert(&state.db)
        .await?;
    audit(&state, &uid, "llm_provider_create", &row.id).await;
    Ok(ApiResponse::success_with(to_item(row, vec![], &state.config.llm_api_types)?))
}

/// PUT /llm/providers/{id}：全量更新（api_key 留空 = 沿用）。
#[utoipa::path(
    put,
    summary = "更新 LLM provider",
    path = "/api/v1/llm/providers/{id}",
    params(("id" = String, Path, description = "provider ID")),
    request_body(content = ProviderBody, description = "provider 配置；api_key 留空表示沿用已存 key"),
    responses(
        (status = 200, description = "更新后的 provider", body = ProviderItem),
        (status = 404, description = "provider 不存在"),
        (status = 409, description = "同名 provider 已存在"),
    ),
    tag = "LLM 配置",
    security(("session" = [])),
)]
pub async fn update_provider(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<ProviderBody>,
) -> AppResult<Response> {
    let uid = auth_user.user.id;
    let existing = owned_provider(&state.db, &uid, &id).await?;
    if body.name.trim().is_empty() {
        return Err(AppError::BadRequest("name is required".into()));
    }
    ensure_name_free(&state.db, &uid, body.name.trim(), Some(&id)).await?;
    let api_key = if body.api_key.trim().is_empty() {
        existing.api_key.clone()
    } else {
        body.api_key.trim().to_owned()
    };
    let cfg = build_config(&body, api_key, &state.config.llm_api_types)?;
    let created_at = existing.created_at;
    let bindings = bindings_for_user(&state.db, &uid)
        .await?
        .into_iter()
        .filter(|b| b.provider_id == id)
        .map(|b| ProviderBindingRef { pipeline_name: b.pipeline_name, slot: b.slot })
        .collect();
    let row = active_model(Some((&existing, created_at)), &uid, &body, &cfg, chrono::Utc::now().timestamp())
        .update(&state.db)
        .await?;
    audit(&state, &uid, "llm_provider_update", &row.id).await;
    Ok(ApiResponse::success_with(to_item(row, bindings, &state.config.llm_api_types)?))
}

/// DELETE /llm/providers/{id}：被装载中的 provider 不能删（先解除装载）。
#[utoipa::path(
    delete,
    summary = "删除 LLM provider",
    path = "/api/v1/llm/providers/{id}",
    params(("id" = String, Path, description = "provider ID")),
    responses(
        (status = 200, description = "已删除", body = ProviderListResponse),
        (status = 404, description = "provider 不存在"),
        (status = 409, description = "仍被流水线装载"),
    ),
    tag = "LLM 配置",
    security(("session" = [])),
)]
pub async fn delete_provider(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let uid = auth_user.user.id.clone();
    let existing = owned_provider(&state.db, &uid, &id).await?;
    let in_use: Vec<String> = bindings_for_user(&state.db, &uid)
        .await?
        .into_iter()
        .filter(|b| b.provider_id == id)
        .map(|b| format!("{}[{}]", b.pipeline_name, b.slot))
        .collect();
    if !in_use.is_empty() {
        return Err(AppError::Conflict(format!(
            "provider_in_use: 这条 provider 仍装载在 {}，请先解除装载",
            in_use.join(", ")
        )));
    }
    P::Entity::delete_by_id(&existing.id).exec(&state.db).await?;
    audit(&state, &uid, "llm_provider_delete", &id).await;
    list_providers(State(state), auth_user).await
}

/// POST /llm/providers/{id}/test：用 default_model 发一次最小补全，验证 key / 网络 / 模型名。
#[utoipa::path(
    post,
    summary = "测试 LLM provider 连通性",
    path = "/api/v1/llm/providers/{id}/test",
    params(("id" = String, Path, description = "provider ID")),
    responses((status = 200, description = "测试结果（失败也返回 200，看 ok / error）", body = TestResponse)),
    tag = "LLM 配置",
    security(("session" = [])),
)]
pub async fn test_provider(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(id): Path<String>,
) -> AppResult<Response> {
    let row = owned_provider(&state.db, &auth_user.user.id, &id).await?;
    let cfg = provider_config_from_row(&row)?;
    if !state.config.llm_api_types.is_enabled(cfg.kind) {
        return Ok(ApiResponse::success_with(TestResponse {
            ok: false,
            model: cfg.default_model.clone(),
            latency_ms: None,
            error: Some(format!(
                "api_type_disabled: 这条 provider 的接口类型「{}」已在配置 [llm.api_types] 中关闭",
                cfg.kind.as_str()
            )),
        }));
    }
    let budget = Duration::from_secs(cfg.timeout_seconds + 5);
    let model = cfg.default_model.clone();
    let client = LlmClient::with_provider_default_model(cfg);
    let started = Instant::now();
    let mut history = vec![LlmMessage::user("Reply with the single word OK.")];
    let attempt = tokio::time::timeout(
        budget,
        client.complete(LlmRequest {
            history: &mut history,
            system: "You are a connectivity probe.",
            fallback_system: None,
            schema: None,
            extra_param_overlay: None,
        }),
    )
    .await;
    let outcome = match attempt {
        Ok(Ok(_)) => TestResponse { ok: true, model, latency_ms: Some(started.elapsed().as_millis() as u64), error: None },
        Ok(Err(e)) => TestResponse { ok: false, model, latency_ms: None, error: Some(e.to_string()) },
        Err(_) => TestResponse { ok: false, model, latency_ms: None, error: Some(format!("timed out after {}s", budget.as_secs())) },
    };
    Ok(ApiResponse::success_with(outcome))
}

/// GET /llm/bindings：当前用户的全部装载记录。
#[utoipa::path(
    get,
    summary = "当前用户的流水线装载记录",
    path = "/api/v1/llm/bindings",
    responses((status = 200, description = "装载记录", body = BindingListResponse)),
    tag = "LLM 配置",
    security(("session" = [])),
)]
pub async fn list_bindings(State(state): State<AppState>, auth_user: AuthUser) -> AppResult<Response> {
    let uid = auth_user.user.id;
    let items = bindings_for_user(&state.db, &uid)
        .await?
        .into_iter()
        .map(|b| BindingItem { pipeline_name: b.pipeline_name, slot: b.slot, provider_id: Some(b.provider_id), model: b.model })
        .collect();
    Ok(ApiResponse::success_with(BindingListResponse { items }))
}

/// PUT /llm/bindings/{pipeline_name}：整条流水线的装载全量替换。
///
/// 槽位必须属于该流水线（见 /pipelines 的 `slots`），provider 必须属于当前用户；未提及的槽位视为清空。
#[utoipa::path(
    put,
    summary = "替换某条流水线的装载",
    path = "/api/v1/llm/bindings/{pipeline_name}",
    params(("pipeline_name" = String, Path, description = "流水线名称")),
    request_body(content = PutBindingsBody, description = "每个槽位用哪条 provider 的哪个 model"),
    responses(
        (status = 200, description = "替换后的装载记录", body = BindingListResponse),
        (status = 400, description = "流水线未注册 / 槽位不存在 / 槽位重复 / provider 类型已在配置中关闭"),
        (status = 404, description = "provider 不存在"),
    ),
    tag = "LLM 配置",
    security(("session" = [])),
)]
pub async fn put_bindings(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Path(pipeline_name): Path<String>,
    axum::Json(body): axum::Json<PutBindingsBody>,
) -> AppResult<Response> {
    let uid = auth_user.user.id;
    let pipeline = default_registry()
        .get_if_registered(&pipeline_name)
        .ok_or_else(|| AppError::BadRequest(format!("unknown_pipeline: {pipeline_name}")))?;
    let slots = pipeline.llm_slots();

    let mut seen: HashSet<&str> = HashSet::new();
    let mut inputs = Vec::with_capacity(body.items.len());
    for item in body.items {
        let slot = slots
            .iter()
            .find(|s| s.key == item.slot)
            .ok_or_else(|| {
                let keys: Vec<&str> = slots.iter().map(|s| s.key).collect();
                AppError::BadRequest(format!(
                    "unknown_slot: {} (流水线「{}」的槽位有 {})",
                    item.slot, pipeline_name, keys.join(" / ")
                ))
            })?;
        if !seen.insert(slot.key) {
            return Err(AppError::BadRequest(format!("duplicate_slot: {}", slot.key)));
        }
        let model = item.model.map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
        inputs.push((slot.key, item.provider_id, model));
    }
    for (_, provider_id, _) in &inputs {
        let provider = owned_provider(&state.db, &uid, provider_id).await?;
        let kind = ProviderKind::parse(&provider.kind).map_err(|e| AppError::BadRequest(e.to_string()))?;
        if !state.config.llm_api_types.is_enabled(kind) {
            return Err(AppError::BadRequest(format!(
                "api_type_disabled: provider「{}」的接口类型「{}」已在配置 [llm.api_types] 中关闭，不能装载",
                provider.name,
                kind.as_str()
            )));
        }
    }

    let now = chrono::Utc::now().timestamp();
    let txn = state.db.begin().await?;
    B::Entity::delete_many()
        .filter(B::Column::UserId.eq(uid.as_str()))
        .filter(B::Column::PipelineName.eq(pipeline_name.as_str()))
        .exec(&txn)
        .await?;
    for (slot, provider_id, model) in inputs {
        B::ActiveModel {
            user_id: Set(uid.clone()),
            pipeline_name: Set(pipeline_name.clone()),
            slot: Set(slot.to_owned()),
            provider_id: Set(provider_id),
            model: Set(model),
            updated_at: Set(now),
        }
        .insert(&txn)
        .await?;
    }
    txn.commit().await?;
    audit(&state, &uid, "llm_bindings_put", &pipeline_name).await;

    let items = bindings_for_user(&state.db, &uid)
        .await?
        .into_iter()
        .filter(|b| b.pipeline_name == pipeline_name)
        .map(|b| BindingItem { pipeline_name: b.pipeline_name, slot: b.slot, provider_id: Some(b.provider_id), model: b.model })
        .collect();
    Ok(ApiResponse::success_with(BindingListResponse { items }))
}
