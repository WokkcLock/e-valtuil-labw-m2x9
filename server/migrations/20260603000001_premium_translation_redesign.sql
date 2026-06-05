-- novels: 精翻状态 + bootstrap 数据
ALTER TABLE novels ADD COLUMN premium_status TEXT;
ALTER TABLE novels ADD COLUMN bootstrap_data_json TEXT;

-- chapters: 章级精翻状态 + 摘要
ALTER TABLE chapters ADD COLUMN premium_status TEXT;
ALTER TABLE chapters ADD COLUMN summary TEXT;

-- translation_jobs: 翻译模式
ALTER TABLE translation_jobs ADD COLUMN mode TEXT NOT NULL DEFAULT 'fast';

-- 替代 translation_glossary 的新表
CREATE TABLE IF NOT EXISTS glossary_entries (
    id          TEXT PRIMARY KEY,
    user_id     TEXT NOT NULL,
    scope_type  TEXT NOT NULL DEFAULT 'novel',
    scope_id    TEXT,
    source_term TEXT,
    target_term TEXT,
    term_type   TEXT NOT NULL DEFAULT 'term',
    prompt_hint TEXT,
    description TEXT,
    status      TEXT NOT NULL DEFAULT 'approved',
    origin      TEXT NOT NULL DEFAULT 'user',
    priority    INTEGER NOT NULL DEFAULT 0,
    note        TEXT,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_glossary_entries_user_scope
    ON glossary_entries(user_id, scope_type, scope_id);
CREATE INDEX IF NOT EXISTS idx_glossary_entries_status
    ON glossary_entries(status);

-- agent 术语提案表
CREATE TABLE IF NOT EXISTS glossary_proposals (
    id              TEXT PRIMARY KEY,
    novel_id        TEXT NOT NULL,
    chapter_id      TEXT,
    source_term     TEXT NOT NULL,
    proposed_target TEXT NOT NULL,
    term_type       TEXT NOT NULL DEFAULT 'term',
    origin          TEXT NOT NULL,
    reason          TEXT,
    status          TEXT NOT NULL DEFAULT 'pending',
    created_at      INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_glossary_proposals_novel_status
    ON glossary_proposals(novel_id, status);

-- 废弃旧 translation_glossary 表
DROP TABLE IF EXISTS translation_glossary;
