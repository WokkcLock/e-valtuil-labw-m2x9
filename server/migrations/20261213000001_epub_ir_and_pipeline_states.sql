-- 1. chapters 扩展：章节分类 + 译文标题 + 标准原文/译文 JSON IR
ALTER TABLE chapters ADD COLUMN chapter_kind TEXT NOT NULL DEFAULT 'story';
ALTER TABLE chapters ADD COLUMN translated_title TEXT;
ALTER TABLE chapters ADD COLUMN source_doc_json TEXT NOT NULL DEFAULT '';
ALTER TABLE chapters ADD COLUMN translation_doc_json TEXT NOT NULL DEFAULT '';

-- 2. translation_jobs 扩展：绑定流水线名称 + 通用进度上报字段（解耦 chapter_sections）
ALTER TABLE translation_jobs ADD COLUMN pipeline_name TEXT NOT NULL DEFAULT 'bootstrap_qa';
ALTER TABLE translation_jobs ADD COLUMN progress_total INTEGER NOT NULL DEFAULT 0;
ALTER TABLE translation_jobs ADD COLUMN progress_done INTEGER NOT NULL DEFAULT 0;
ALTER TABLE translation_jobs ADD COLUMN progress_unit TEXT NOT NULL DEFAULT 'block';

-- 3. pipeline_states：多流水线私有中间态隔离存储表
CREATE TABLE IF NOT EXISTS pipeline_states (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    novel_id      TEXT    NOT NULL,
    pipeline_name TEXT    NOT NULL,
    scope_type    TEXT    NOT NULL,
    scope_id      TEXT    NOT NULL,
    state_key     TEXT    NOT NULL,
    payload_json  TEXT    NOT NULL,
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (novel_id, pipeline_name, scope_type, scope_id, state_key)
);

CREATE INDEX IF NOT EXISTS idx_pipeline_states_novel
    ON pipeline_states(novel_id, pipeline_name, scope_type);
