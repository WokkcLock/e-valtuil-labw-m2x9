use sqlx::SqlitePool;

#[derive(Debug, Clone)]
pub struct AuditEntry {
    pub user_id: Option<String>,
    pub action: String,
    pub resource_id: Option<String>,
    pub ip: Option<String>,
    pub user_agent: Option<String>,
    pub result: String,
}

pub async fn log_audit(pool: &SqlitePool, entry: AuditEntry) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_logs (user_id, action, resource_id, ip, user_agent, result, created_at)
         VALUES (?, ?, ?, ?, ?, ?, unixepoch())",
    )
    .bind(&entry.user_id)
    .bind(&entry.action)
    .bind(&entry.resource_id)
    .bind(&entry.ip)
    .bind(&entry.user_agent)
    .bind(&entry.result)
    .execute(pool)
    .await?;
    Ok(())
}
