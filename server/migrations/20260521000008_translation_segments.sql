CREATE TABLE IF NOT EXISTS translation_segments (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    chapter_or_page_id TEXT NOT NULL,
    range_start INTEGER NOT NULL,
    range_end INTEGER NOT NULL,
    direction TEXT NOT NULL DEFAULT 'src->dst',
    model_provider TEXT NOT NULL,
    model_name TEXT NOT NULL,
    prompt_version INTEGER NOT NULL DEFAULT 1,
    glossary_version INTEGER NOT NULL DEFAULT 1,
    source_text_hash TEXT NOT NULL,
    translated_text TEXT NOT NULL,
    cache_key TEXT UNIQUE NOT NULL,
    status TEXT NOT NULL DEFAULT 'ready' CHECK (status IN ('ready', 'invalidated')),
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_translation_cache_key
    ON translation_segments(cache_key);
