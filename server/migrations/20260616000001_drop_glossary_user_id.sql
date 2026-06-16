-- 删除 glossary_entries.user_id 字段：术语表改为按 scope 隔离，不再绑定单个用户

-- 删除依赖 user_id 的复合索引（必须在 DROP COLUMN 之前，否则 SQLite 报错）
DROP INDEX IF EXISTS idx_glossary_entries_user_scope;

-- SQLite 不支持直接 DROP COLUMN（旧版本），用重建表的方式迁移
CREATE TABLE IF NOT EXISTS glossary_entries_new (
    id TEXT PRIMARY KEY,
    scope_type TEXT NOT NULL,
    scope_id TEXT,
    source_term TEXT,
    target_term TEXT,
    term_type TEXT NOT NULL,
    prompt_hint TEXT,
    description TEXT,
    status TEXT NOT NULL,
    origin TEXT NOT NULL,
    priority INTEGER NOT NULL,
    note TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

INSERT INTO glossary_entries_new (
    id, scope_type, scope_id, source_term, target_term, term_type,
    prompt_hint, description, status, origin, priority, note, created_at, updated_at
)
SELECT
    id, scope_type, scope_id, source_term, target_term, term_type,
    prompt_hint, description, status, origin, priority, note, created_at, updated_at
FROM glossary_entries;

DROP TABLE glossary_entries;
ALTER TABLE glossary_entries_new RENAME TO glossary_entries;

-- 新索引：仅按 scope 维度建立
CREATE INDEX IF NOT EXISTS idx_glossary_entries_scope
    ON glossary_entries(scope_type, scope_id);
CREATE INDEX IF NOT EXISTS idx_glossary_entries_status
    ON glossary_entries(status);
