//! 账户管理接口：全部要求当前用户是管理员（`AdminUser`，否则 403）。

use axum::Json;
use axum::extract::{Path, State};
use axum::response::Response;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
};

use super::models::*;
use crate::auth::middleware::AdminUser;
use crate::auth::models::hash_password;
use crate::state::AppState;
use common::audit::{AuditEntry, log_audit};
use common::entities::{sessions, users};
use common::error::{ApiResponse, AppError, AppResult};

/// 与注册、admin CLI 一致：邮箱去空格转小写。
fn normalize_email(email: &str) -> AppResult<String> {
    let email = email.trim().to_lowercase();
    if !email.contains('@') || email.len() < 5 {
        return Err(AppError::BadRequest("invalid email".into()));
    }
    Ok(email)
}

/// 与注册一致：至少 8 位。
fn ensure_valid_password(password: &str) -> AppResult<()> {
    if password.len() < 8 {
        return Err(AppError::BadRequest(
            "password must be at least 8 characters".into(),
        ));
    }
    Ok(())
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

/// GET /admin/users：全部账户。
#[utoipa::path(
    get,
    summary = "账户列表（管理员）",
    path = "/api/v1/admin/users",
    responses(
        (status = 200, description = "全部账户", body = AdminUserListResponse),
        (status = 403, description = "不是管理员"),
    ),
    tag = "账户管理",
    security(("session" = [])),
)]
pub async fn list_users(State(state): State<AppState>, _admin: AdminUser) -> AppResult<Response> {
    let rows = users::Entity::find()
        .order_by_asc(users::Column::CreatedAt)
        .all(&state.db)
        .await?;
    Ok(ApiResponse::success_with(AdminUserListResponse {
        items: rows.into_iter().map(AdminUserItem::from).collect(),
    }))
}

/// POST /admin/users：新建账户（直接视为已验证邮箱，不是管理员）。
#[utoipa::path(
    post,
    summary = "新建账户（管理员）",
    path = "/api/v1/admin/users",
    request_body(content = CreateUserBody, description = "邮箱 + 初始密码；建成的账户直接视为已验证邮箱"),
    responses(
        (status = 200, description = "新建后的账户", body = AdminUserItem),
        (status = 400, description = "邮箱或密码不合法"),
        (status = 403, description = "不是管理员"),
        (status = 409, description = "邮箱已被注册"),
    ),
    tag = "账户管理",
    security(("session" = [])),
)]
pub async fn create_user(
    State(state): State<AppState>,
    admin: AdminUser,
    Json(body): Json<CreateUserBody>,
) -> AppResult<Response> {
    let email = normalize_email(&body.email)?;
    ensure_valid_password(&body.password)?;
    if users::Entity::find()
        .filter(users::Column::Email.eq(&email))
        .one(&state.db)
        .await?
        .is_some()
    {
        return Err(AppError::Conflict("email_already_registered".into()));
    }

    let now = chrono::Utc::now().timestamp();
    let user_id = common::utils::uuid::new_user_id();
    let row = users::ActiveModel {
        id: Set(user_id.clone()),
        email: Set(email),
        password_hash: Set(hash_password(&body.password)?),
        email_verified_at: Set(Some(now)),
        is_admin: Set(false),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(&state.db)
    .await?;
    audit(&state, &admin.user.id, "admin_create_user", &user_id).await;
    Ok(ApiResponse::success_with(AdminUserItem::from(row)))
}

/// POST /admin/users/{id}/password：重置密码，并让该账户的全部会话失效。
#[utoipa::path(
    post,
    summary = "重置账户密码（管理员）",
    path = "/api/v1/admin/users/{id}/password",
    params(("id" = String, Path, description = "用户 ID")),
    request_body(content = ResetPasswordBody, description = "新密码"),
    responses(
        (status = 200, description = "已重置；该账户所有会话失效，需要重新登录"),
        (status = 400, description = "密码不合法"),
        (status = 403, description = "不是管理员"),
        (status = 404, description = "账户不存在"),
    ),
    tag = "账户管理",
    security(("session" = [])),
)]
pub async fn reset_password(
    State(state): State<AppState>,
    admin: AdminUser,
    Path(id): Path<String>,
    Json(body): Json<ResetPasswordBody>,
) -> AppResult<Response> {
    ensure_valid_password(&body.password)?;
    let user = users::Entity::find_by_id(&id)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("user_not_found".into()))?;

    let mut active: users::ActiveModel = user.into();
    active.password_hash = Set(hash_password(&body.password)?);
    active.updated_at = Set(chrono::Utc::now().timestamp());
    active.update(&state.db).await?;

    sessions::Entity::delete_many()
        .filter(sessions::Column::UserId.eq(&id))
        .exec(&state.db)
        .await?;
    audit(&state, &admin.user.id, "admin_reset_password", &id).await;
    Ok(ApiResponse::success())
}
