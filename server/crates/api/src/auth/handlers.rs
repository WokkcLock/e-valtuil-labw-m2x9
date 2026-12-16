use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, IntoActiveModel, QueryFilter,
    QueryOrder, QuerySelect,
};

use common::audit::{AuditEntry, log_audit};
use common::entities;
use common::error::{ApiResponse, AppError, AppResult};
use crate::state::AppState;

use super::models::*;
use super::session;

#[utoipa::path(
    post,
    summary = "发送注册验证码",
    path = "/api/v1/auth/register/send-code",
    request_body = RegisterSendCodeRequest,
    responses((status = 200, description = "验证码已发送", body = serde_json::Value)),
    tag = "认证",
)]
pub async fn register_send_code(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<RegisterSendCodeRequest>,
) -> AppResult<Response> {
    if !state.config.auth_registration_enabled {
        return Err(AppError::Forbidden("registration_disabled".into()));
    }

    let email = req.email.trim().to_lowercase();

    if !email.contains('@') || email.len() < 5 {
        return Err(AppError::BadRequest("invalid_email".into()));
    }

    let existing = entities::users::Entity::find()
        .filter(entities::users::Column::Email.eq(&email))
        .one(&state.db)
        .await?;

    if existing.is_some() {
        return Err(AppError::Conflict("email_already_registered".into()));
    }

    let now = chrono::Utc::now().timestamp();
    let cooldown = state.config.auth_verify_code_resend_cooldown_seconds;
    let recent = entities::email_verification_codes::Entity::find()
        .filter(entities::email_verification_codes::Column::Email.eq(&email))
        .filter(entities::email_verification_codes::Column::Purpose.eq("register"))
        .filter(entities::email_verification_codes::Column::CreatedAt.gt(now - cooldown))
        .order_by_desc(entities::email_verification_codes::Column::CreatedAt)
        .limit(1)
        .one(&state.db)
        .await?;

    if recent.is_some() {
        return Err(AppError::BadRequest(
            "code_sent_recently_please_wait".into(),
        ));
    }

    let code = generate_verification_code();
    let code_hash = hash_verification_code(&code);
    let id = common::utils::uuid::new_email_verification_code_id();

    let active = entities::email_verification_codes::ActiveModel {
        id: Set(id),
        email: Set(email.clone()),
        code_hash: Set(code_hash),
        purpose: Set("register".to_string()),
        expires_at: Set(now + state.config.auth_verify_code_ttl_seconds),
        used_at: Set(None),
        attempt_count: Set(0),
        created_at: Set(now),
    };
    active.insert(&state.db).await?;

    send_verification_email(&state, &email, &code).await?;

    log_audit(
        &state.db,
        AuditEntry {
            user_id: None,
            action: "send_code".into(),
            resource_id: Some(email.clone()),
            ip: extract_ip(&headers),
            user_agent: extract_user_agent(&headers),
            result: "success".into(),
        },
    )
    .await
    .ok();

    Ok(ApiResponse::success())
}

#[utoipa::path(
    post,
    summary = "注册账号",
    path = "/api/v1/auth/register",
    request_body = RegisterRequest,
    responses((status = 200, description = "注册成功", body = serde_json::Value)),
    tag = "认证",
)]
pub async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<RegisterRequest>,
) -> AppResult<Response> {
    if !state.config.auth_registration_enabled {
        return Err(AppError::Forbidden("registration_disabled".into()));
    }

    let email = req.email.trim().to_lowercase();

    if req.password.len() < 8 {
        return Err(AppError::BadRequest("password_too_short".into()));
    }

    let now = chrono::Utc::now().timestamp();

    let code_record = entities::email_verification_codes::Entity::find()
        .filter(entities::email_verification_codes::Column::Email.eq(&email))
        .filter(entities::email_verification_codes::Column::Purpose.eq("register"))
        .filter(entities::email_verification_codes::Column::UsedAt.is_null())
        .filter(entities::email_verification_codes::Column::ExpiresAt.gt(now))
        .order_by_desc(entities::email_verification_codes::Column::CreatedAt)
        .limit(1)
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::BadRequest("no_valid_verification_code".into()))?;

    let code_dto = EmailVerificationCode::from(code_record.clone());

    if code_dto.attempt_count >= state.config.auth_verify_code_max_attempts {
        return Err(AppError::BadRequest("too_many_attempts".into()));
    }

    if !verify_code_hash(&req.verification_code, &code_dto.code_hash) {
        // increment attempt_count
        let mut active = code_record.into_active_model();
        active.attempt_count = Set(code_dto.attempt_count + 1);
        active.update(&state.db).await?;
        return Err(AppError::BadRequest("invalid_verification_code".into()));
    }

    // mark code as used
    {
        let mut active = code_record.into_active_model();
        active.used_at = Set(Some(now));
        active.update(&state.db).await?;
    }

    let existing = entities::users::Entity::find()
        .filter(entities::users::Column::Email.eq(&email))
        .one(&state.db)
        .await?;

    if existing.is_some() {
        return Err(AppError::Conflict("email_already_registered".into()));
    }

    let password_hash = hash_password(&req.password)?;
    let user_id = common::utils::uuid::new_user_id();

    let user_active = entities::users::ActiveModel {
        id: Set(user_id.clone()),
        email: Set(email.clone()),
        password_hash: Set(password_hash),
        email_verified_at: Set(Some(now)),
        is_admin: Set(false),
        created_at: Set(now),
        updated_at: Set(now),
    };
    user_active.insert(&state.db).await?;

    log_audit(
        &state.db,
        AuditEntry {
            user_id: Some(user_id.clone()),
            action: "register".into(),
            resource_id: Some(email.clone()),
            ip: extract_ip(&headers),
            user_agent: extract_user_agent(&headers),
            result: "success".into(),
        },
    )
    .await
    .ok();

    Ok(ApiResponse::success())
}

#[utoipa::path(
    post,
    summary = "登录",
    path = "/api/v1/auth/login",
    request_body = LoginRequest,
    responses((status = 200, description = "登录成功，返回用户信息并设置 session cookie", body = LoginResponse)),
    tag = "认证",
)]
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<LoginRequest>,
) -> AppResult<Response> {
    let email = req.email.trim().to_lowercase();

    let user_model = entities::users::Entity::find()
        .filter(entities::users::Column::Email.eq(&email))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::Unauthorized)?;

    let user = User::from(user_model);

    if !verify_password(&req.password, &user.password_hash)? {
        log_audit(
            &state.db,
            AuditEntry {
                user_id: Some(user.id.clone()),
                action: "login".into(),
                resource_id: None,
                ip: extract_ip(&headers),
                user_agent: extract_user_agent(&headers),
                result: "fail".into(),
            },
        )
        .await
        .ok();
        return Err(AppError::Unauthorized);
    }

    let sess =
        session::create_session(&state.db, &user.id, state.config.session_ttl_seconds).await?;

    let cookie = session::build_session_cookie(
        &sess.id,
        state.config.session_ttl_seconds,
        state.config.session_cookie_secure,
    );

    log_audit(
        &state.db,
        AuditEntry {
            user_id: Some(user.id.clone()),
            action: "login".into(),
            resource_id: Some(sess.id.clone()),
            ip: extract_ip(&headers),
            user_agent: extract_user_agent(&headers),
            result: "success".into(),
        },
    )
    .await
    .ok();

    let user_info = UserInfo::from(&user);
    let mut response = ApiResponse::success_with(LoginResponse { user: user_info });
    session::set_session_cookie(&mut response, &cookie);
    Ok(response)
}

#[utoipa::path(
    post,
    summary = "登出",
    path = "/api/v1/auth/logout",
    responses((status = 200, description = "已登出并清除 session cookie", body = serde_json::Value)),
    tag = "认证",
    security(("session" = [])),
)]
pub async fn logout(State(state): State<AppState>, headers: HeaderMap) -> AppResult<Response> {
    if let Some(session_id) = session::extract_session_id(&headers) {
        session::delete_session(&state.db, &session_id).await.ok();
    }

    let cookie = session::build_logout_cookie(state.config.session_cookie_secure);
    let mut response = ApiResponse::success();
    session::set_session_cookie(&mut response, &cookie);
    Ok(response)
}

#[utoipa::path(
    get,
    summary = "获取当前会话信息",
    path = "/api/v1/auth/session",
    responses((status = 200, description = "返回当前登录用户信息", body = SessionResponse)),
    tag = "认证",
    security(("session" = [])),
)]
pub async fn get_session_info(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let session_id = session::extract_session_id(&headers).ok_or(AppError::Unauthorized)?;

    let sess = session::get_session(&state.db, &session_id)
        .await?
        .ok_or(AppError::Unauthorized)?;

    let user_model = entities::users::Entity::find()
        .filter(entities::users::Column::Id.eq(&sess.user_id))
        .one(&state.db)
        .await?
        .ok_or(AppError::Unauthorized)?;

    Ok(ApiResponse::success_with(SessionResponse {
        user: UserInfo::from(&User::from(user_model)),
    }))
}

fn extract_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .or_else(|| headers.get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_string())
        .or_else(|| {
            headers
                .get("remote-addr")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
        })
}

fn extract_user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

async fn send_verification_email(state: &AppState, email: &str, code: &str) -> AppResult<()> {
    if !state.config.smtp_configured() {
        if state.config.auth_registration_enabled {
            return Err(AppError::BadRequest("email_service_not_configured".into()));
        }
        tracing::warn!("SMTP not configured, skipping email send for {}", email);
        return Ok(());
    }

    if cfg!(debug_assertions) {
        tracing::info!("Verification code for {}: {}", email, code);
    }

    use lettre::message::header::ContentType;
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::{Message, SmtpTransport, Transport};

    let email_msg = Message::builder()
        .from(
            state
                .config
                .smtp_from
                .parse()
                .map_err(|e| AppError::Internal(anyhow::anyhow!("invalid smtp_from: {}", e)))?,
        )
        .to(email
            .parse()
            .map_err(|e| AppError::Internal(anyhow::anyhow!("invalid recipient email: {}", e)))?)
        .subject("Your Verification Code")
        .header(ContentType::TEXT_PLAIN)
        .body(format!(
            "Your verification code is: {}\n\nThis code expires in {} seconds.",
            code, state.config.auth_verify_code_ttl_seconds,
        ))
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to build email: {}", e)))?;

    let creds = Credentials::new(
        state.config.smtp_username.clone(),
        state.config.smtp_password.clone(),
    );

    let transport_builder = if state.config.smtp_use_starttls {
        SmtpTransport::starttls_relay(&state.config.smtp_host)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("smtp starttls relay error: {}", e)))?
    } else {
        SmtpTransport::relay(&state.config.smtp_host)
            .map_err(|e| AppError::Internal(anyhow::anyhow!("smtp relay error: {}", e)))?
    };

    let transport = transport_builder
        .port(state.config.smtp_port)
        .credentials(creds)
        .build();

    transport
        .send(&email_msg)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("smtp send error: {}", e)))?;

    Ok(())
}

#[utoipa::path(
    get,
    summary = "获取公开配置",
    path = "/api/v1/auth/public-config",
    responses((status = 200, description = "返回公开配置（如是否开放注册）", body = serde_json::Value)),
    tag = "认证",
)]
pub async fn get_public_config(State(state): State<AppState>) -> AppResult<Response> {
    Ok(ApiResponse::success_with(serde_json::json!({
        "registration_enabled": state.config.auth_registration_enabled,
    })))
}
