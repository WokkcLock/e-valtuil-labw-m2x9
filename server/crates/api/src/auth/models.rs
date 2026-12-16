use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use common::error::AppError;

#[derive(Debug, Clone, Serialize)]
pub struct User {
    pub id: String,
    pub email: String,
    #[serde(skip)]
    pub password_hash: String,
    pub email_verified_at: Option<i64>,
    pub is_admin: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<common::entities::users::Model> for User {
    fn from(m: common::entities::users::Model) -> Self {
        Self {
            id: m.id,
            email: m.email,
            password_hash: m.password_hash,
            email_verified_at: m.email_verified_at,
            is_admin: m.is_admin,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub id: String,
    pub user_id: String,
    pub created_at: i64,
    pub expires_at: i64,
}

impl From<common::entities::sessions::Model> for Session {
    fn from(m: common::entities::sessions::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            created_at: m.created_at,
            expires_at: m.expires_at,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EmailVerificationCode {
    pub id: String,
    pub email: String,
    pub code_hash: String,
    pub purpose: String,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    pub attempt_count: i32,
    pub created_at: i64,
}

impl From<common::entities::email_verification_codes::Model> for EmailVerificationCode {
    fn from(m: common::entities::email_verification_codes::Model) -> Self {
        Self {
            id: m.id,
            email: m.email,
            code_hash: m.code_hash,
            purpose: m.purpose,
            expires_at: m.expires_at,
            used_at: m.used_at,
            attempt_count: m.attempt_count,
            created_at: m.created_at,
        }
    }
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RegisterSendCodeRequest {
    /// 邮箱地址
    pub email: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RegisterRequest {
    /// 邮箱地址
    pub email: String,
    /// 密码（至少 8 位）
    pub password: String,
    /// 邮箱验证码
    pub verification_code: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct LoginRequest {
    /// 邮箱地址
    pub email: String,
    /// 密码
    pub password: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UserInfo {
    /// 用户 ID
    pub id: String,
    /// 邮箱地址
    pub email: String,
    /// 是否管理员（可以管理账户）
    pub is_admin: bool,
}

impl From<&User> for UserInfo {
    fn from(user: &User) -> Self {
        Self {
            id: user.id.clone(),
            email: user.email.clone(),
            is_admin: user.is_admin,
        }
    }
}

#[derive(Debug, Serialize, ToSchema)]
pub struct LoginResponse {
    /// 登录成功的用户信息
    pub user: UserInfo,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionResponse {
    /// 当前会话的用户信息
    pub user: UserInfo,
}

// -- Password hashing utilities --

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use rand::Rng;
use sha2::{Digest, Sha256};

pub fn hash_password(password: &str) -> Result<String, AppError> {
    let salt_bytes: [u8; 32] = rand::rng().random();
    let salt = SaltString::encode_b64(&salt_bytes)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("salt generation failed: {}", e)))?;
    let argon2 = Argon2::default();
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("password hash failed: {}", e)))?;
    Ok(hash.to_string())
}

pub fn verify_password(password: &str, hash: &str) -> Result<bool, AppError> {
    let parsed = PasswordHash::new(hash)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("invalid hash format: {}", e)))?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

// -- Verification code utilities --

pub fn generate_verification_code() -> String {
    let code: u32 = rand::rng().random_range(100000..999999);
    code.to_string()
}

pub fn hash_verification_code(code: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(code.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn verify_code_hash(code: &str, hash: &str) -> bool {
    let computed = hash_verification_code(code);
    timing_safe_eq(&computed, hash)
}

fn timing_safe_eq(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut result = 0u8;
    for (x, y) in a.bytes().zip(b.bytes()) {
        result |= x ^ y;
    }
    result == 0
}
