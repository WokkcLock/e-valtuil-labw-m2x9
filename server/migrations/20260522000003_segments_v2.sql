-- Rebuild translation_segments: remove old range columns, make section_id NOT NULL
-- Using SQLite table rebuild strategy
-- Note: sqlx wraps migrations in transactions automatically

CREATE TABLE translation_segments_v2 (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL,
    section_id TEXT NOT NULL REFERENCES sections(id),
    novel_id TEXT NOT NULL,
    direction TEXT NOT NULL,
    model_provider TEXT NOT NULL,
    model_name TEXT NOT NULL,
    prompt_version INTEGER NOT NULL,
    glossary_version INTEGER NOT NULL,
    source_text_hash TEXT NOT NULL,
    translated_text TEXT NOT NULL,
    cache_key TEXT NOT NULL UNIQUE,
    status TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

-- Old data cannot be migrated (no section_id mapping), start fresh
DROP TABLE IF EXISTS translation_segments;
ALTER TABLE translation_segments_v2 RENAME TO translation_segments;

CREATE UNIQUE INDEX IF NOT EXISTS idx_segments_cache_key ON translation_segments(cache_key);
CREATE INDEX IF NOT EXISTS idx_segments_section ON translation_segments(section_id);
CREATE INDEX IF NOT EXISTS idx_segments_novel ON translation_segments(novel_id);

