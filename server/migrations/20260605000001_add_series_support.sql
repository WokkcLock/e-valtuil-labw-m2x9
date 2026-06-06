-- 系列小说支持
CREATE TABLE IF NOT EXISTS series (
    id          TEXT PRIMARY KEY,
    user_id     TEXT NOT NULL,
    name        TEXT NOT NULL,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_series_user_id ON series(user_id);

-- novels 关联系列
ALTER TABLE novels ADD COLUMN series_id TEXT;

-- glossary_entries scope_type 预留 'series'（TEXT 类型无需 ALTER）
