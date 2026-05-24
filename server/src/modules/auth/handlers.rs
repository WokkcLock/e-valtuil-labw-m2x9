use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use uuid::Uuid;

use crate::error::{AppError, AppResult, ApiResponse};
use crate::state::AppState;
use crate::audit::{AuditEntry, log_audit};

use super::models::*;
use super::session;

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

    let existing = sqlx::query_as::<_, User>(
        "SELECT * FROM users WHERE email = ?",
    )
    .bind(&email)
    .fetch_optional(&state.pool)
    .await?;

    if existing.is_some() {
        return Err(AppError::Conflict("email_already_registered".into()));
    }

    let now = chrono::Utc::now().timestamp();
    let cooldown = state.config.auth_verify_code_resend_cooldown_seconds;
    let recent = sqlx::query_as::<_, EmailVerificationCode>(
        "SELECT * FROM email_verification_codes
         WHERE email = ? AND purpose = 'register' AND created_at > ?
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&email)
    .bind(now - cooldown)
    .fetch_optional(&state.pool)
    .await?;

    if recent.is_some() {
        return Err(AppError::BadRequest("code_sent_recently_please_wait".into()));
    }

    let code = generate_verification_code();
    let code_hash = hash_verification_code(&code);
    let id = format!("evc_{}", Uuid::now_v7());

    sqlx::query(
        "INSERT INTO email_verification_codes (id, email, code_hash, purpose, expires_at, created_at)
         VALUES (?, ?, ?, 'register', ?, ?)",
    )
    .bind(&id)
    .bind(&email)
    .bind(&code_hash)
    .bind(now + state.config.auth_verify_code_ttl_seconds)
    .bind(now)
    .execute(&state.pool)
    .await?;

    send_verification_email(&state, &email, &code).await?;

    log_audit(
        &state.pool,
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

    let code_record = sqlx::query_as::<_, EmailVerificationCode>(
        "SELECT * FROM email_verification_codes
         WHERE email = ? AND purpose = 'register' AND used_at IS NULL AND expires_at > ?
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&email)
    .bind(chrono::Utc::now().timestamp())
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::BadRequest("no_valid_verification_code".into()))?;

    if code_record.attempt_count >= state.config.auth_verify_code_max_attempts {
        return Err(AppError::BadRequest("too_many_attempts".into()));
    }

    if !verify_code_hash(&req.verification_code, &code_record.code_hash) {
        sqlx::query(
            "UPDATE email_verification_codes SET attempt_count = attempt_count + 1 WHERE id = ?",
        )
        .bind(&code_record.id)
        .execute(&state.pool)
        .await?;
        return Err(AppError::BadRequest("invalid_verification_code".into()));
    }

    let now = chrono::Utc::now().timestamp();
    sqlx::query("UPDATE email_verification_codes SET used_at = ? WHERE id = ?")
        .bind(now)
        .bind(&code_record.id)
        .execute(&state.pool)
        .await?;

    let existing = sqlx::query_as::<_, User>("SELECT * FROM users WHERE email = ?")
        .bind(&email)
        .fetch_optional(&state.pool)
        .await?;

    if existing.is_some() {
        return Err(AppError::Conflict("email_already_registered".into()));
    }

    let password_hash = hash_password(&req.password)?;
    let user_id = format!("u_{}", Uuid::now_v7());

    sqlx::query(
        "INSERT INTO users (id, email, password_hash, email_verified_at, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&user_id)
    .bind(&email)
    .bind(&password_hash)
    .bind(now)
    .bind(now)
    .bind(now)
    .execute(&state.pool)
    .await?;

    log_audit(
        &state.pool,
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

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    axum::Json(req): axum::Json<LoginRequest>,
) -> AppResult<Response> {
    let email = req.email.trim().to_lowercase();

    let user = sqlx::query_as::<_, User>("SELECT * FROM users WHERE email = ?")
        .bind(&email)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::Unauthorized)?;

    if !verify_password(&req.password, &user.password_hash)? {
        log_audit(
            &state.pool,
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

    let sess = session::create_session(
        &state.pool,
        &user.id,
        state.config.session_ttl_seconds,
    )
    .await?;

    let cookie = session::build_session_cookie(
        &sess.id,
        state.config.session_ttl_seconds,
        state.config.session_cookie_secure,
    );

    log_audit(
        &state.pool,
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

pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> AppResult<Response> {
    if let Some(session_id) = session::extract_session_id(&headers) {
        session::delete_session(&state.pool, &session_id).await.ok();
    }

    let cookie = session::build_logout_cookie(state.config.session_cookie_secure);
    let mut response = ApiResponse::success();
    session::set_session_cookie(&mut response, &cookie);
    Ok(response)
}

pub async fn get_session_info(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> AppResult<Response> {
    let session_id = session::extract_session_id(&headers)
        .ok_or(AppError::Unauthorized)?;

    let sess = session::get_session(&state.pool, &session_id)
        .await?
        .ok_or(AppError::Unauthorized)?;

    let user = sqlx::query_as::<_, User>("SELECT * FROM users WHERE id = ?")
        .bind(&sess.user_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(AppError::Unauthorized)?;

    Ok(ApiResponse::success_with(SessionResponse {
        user: UserInfo::from(&user),
    }))
}

fn extract_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .or_else(|| headers.get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_string())
        .or_else(|| headers.get("remote-addr").and_then(|v| v.to_str().ok()).map(|s| s.to_string()))
}

fn extract_user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

async fn send_verification_email(
    state: &AppState,
    email: &str,
    code: &str,
) -> AppResult<()> {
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
            state.config.smtp_from.parse().map_err(|e| {
                AppError::Internal(anyhow::anyhow!("invalid smtp_from: {}", e))
            })?,
        )
        .to(email.parse().map_err(|e| {
            AppError::Internal(anyhow::anyhow!("invalid recipient email: {}", e))
        })?)
        .subject("Your Verification Code")
        .header(ContentType::TEXT_PLAIN)
        .body(format!(
            "Your verification code is: {}\n\nThis code expires in {} seconds.",
            code,
            state.config.auth_verify_code_ttl_seconds,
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

pub async fn get_public_config(
    State(state): State<AppState>,
) -> AppResult<Response> {
    Ok(ApiResponse::success_with(serde_json::json!({
        "registration_enabled": state.config.auth_registration_enabled,
    })))
}
