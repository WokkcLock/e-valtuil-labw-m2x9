use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
};

use common::entities;
use api::auth::models::{hash_password, verify_password};

pub async fn admin_create_user(
    db: &DatabaseConnection,
    email: &str,
    password: &str,
    is_admin: bool,
) -> Result<(), String> {
    let email = email.trim().to_lowercase();

    let existing = entities::users::Entity::find()
        .filter(entities::users::Column::Email.eq(&email))
        .one(db)
        .await
        .map_err(|e| format!("Database error: {}", e))?;

    if existing.is_some() {
        return Err(format!("Email '{}' already registered", email));
    }

    let password_hash = hash_password(password).map_err(|e| format!("Hash error: {}", e))?;
    let user_id = common::utils::uuid::new_user_id();
    let now = chrono::Utc::now().timestamp();

    let user = entities::users::ActiveModel {
        id: Set(user_id.clone()),
        email: Set(email.clone()),
        password_hash: Set(password_hash),
        email_verified_at: Set(Some(now)),
        is_admin: Set(is_admin),
        created_at: Set(now),
        updated_at: Set(now),
    };
    user.insert(db)
        .await
        .map_err(|e| format!("Insert error: {}", e))?;

    let audit = entities::audit_logs::ActiveModel {
        id: Default::default(), // auto-increment
        user_id: Set(Some(user_id.clone())),
        action: Set("admin_create_user".to_string()),
        resource_id: Set(Some(email.clone())),
        ip: Set(None),
        user_agent: Set(None),
        result: Set("success".to_string()),
        created_at: Set(now),
    };
    audit.insert(db).await.ok();

    println!("User created successfully:");
    println!("  ID:    {}", user_id);
    println!("  Email: {}", email);
    println!("  Admin:  {}", if is_admin { "yes" } else { "no" });
    Ok(())
}

pub fn admin_verify_password(password: &str, hash: &str) -> Result<bool, String> {
    verify_password(password, hash).map_err(|e| format!("Verify error: {}", e))
}
