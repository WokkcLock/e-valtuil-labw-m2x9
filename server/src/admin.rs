use crate::modules::auth::models::{hash_password, verify_password};
use sqlx::SqlitePool;
use uuid::Uuid;

pub async fn admin_create_user(pool: &SqlitePool, email: &str, password: &str) -> Result<(), String> {
    let email = email.trim().to_lowercase();

    let existing = sqlx::query_as::<_, (String,)>(
        "SELECT id FROM users WHERE email = ?",
    )
    .bind(&email)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("Database error: {}", e))?;

    if existing.is_some() {
        return Err(format!("Email '{}' already registered", email));
    }

    let password_hash = hash_password(password).map_err(|e| format!("Hash error: {}", e))?;
    let user_id = format!("u_{}", Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();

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
    .execute(pool)
    .await
    .map_err(|e| format!("Insert error: {}", e))?;

    sqlx::query(
        "INSERT INTO audit_logs (user_id, action, resource_id, result, created_at)
         VALUES (?, 'admin_create_user', ?, 'success', ?)",
    )
    .bind(&user_id)
    .bind(&email)
    .bind(now)
    .execute(pool)
    .await
    .ok();

    println!("User created successfully:");
    println!("  ID:    {}", user_id);
    println!("  Email: {}", email);
    Ok(())
}

pub fn admin_verify_password(password: &str, hash: &str) -> Result<bool, String> {
    verify_password(password, hash).map_err(|e| format!("Verify error: {}", e))
}
