use crate::entities;
use sea_orm::{ActiveModelTrait, DatabaseConnection, ActiveValue::Set};

#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub user_id: Option<String>,
    pub action: String,
    pub resource_id: Option<String>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub result: String,
}

pub async fn log_audit(db: &DatabaseConnection, entry: AuditEntry) -> Result<(), sea_orm::DbErr> {
    let now = chrono::Utc::now().timestamp();
    let audit = entities::audit_logs::ActiveModel {
        id: Default::default(),
        user_id: Set(entry.user_id),
        action: Set(entry.action),
        resource_id: Set(entry.resource_id),
        ip: Set(entry.ip),
        user_agent: Set(entry.user_agent),
        result: Set(entry.result),
        created_at: Set(now),
    };
    audit.insert(db).await?;
    Ok(())
}
