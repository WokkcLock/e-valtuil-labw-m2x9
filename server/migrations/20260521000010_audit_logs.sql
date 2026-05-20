CREATE TABLE IF NOT EXISTS audit_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT,
    action TEXT NOT NULL,
    resource_id TEXT,
    ip TEXT,
    user_agent TEXT,
    result TEXT NOT NULL CHECK (result IN ('success', 'fail')),
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_audit_user_action
    ON audit_logs(user_id, action, created_at DESC);
