-- Remove all foreign key constraints from the database.
-- SQLite does not support ALTER TABLE ... DROP CONSTRAINT, so we use
-- the standard rebuild strategy: create new table → copy data → drop old → rename.
-- Tables are processed in reverse dependency order (dependents first).

-- PRAGMA foreign_keys is disabled during this migration to avoid
-- cascading side-effects while we rebuild.

PRAGMA foreign_keys = OFF;

-- ============================================================
-- 1. folders (references users)
-- ============================================================
CREATE TABLE folders_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
INSERT INTO folders_new SELECT * FROM folders;
DROP TABLE folders;
ALTER TABLE folders_new RENAME TO folders;
CREATE INDEX IF NOT EXISTS idx_folders_user_id ON folders(user_id);

-- ============================================================
-- 2. novels (references users, folders)
-- ============================================================
CREATE TABLE novels_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    folder_id TEXT,
    title TEXT NOT NULL,
    author TEXT,
    format TEXT NOT NULL CHECK (format IN ('epub', 'pdf')),
    source_filename TEXT NOT NULL,
    storage_path TEXT NOT NULL,
    cover_path TEXT,
    filesize_bytes INTEGER NOT NULL,
    source_language TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
INSERT INTO novels_new
    SELECT id, user_id, folder_id, title, author, format, source_filename,
           storage_path, cover_path, filesize_bytes, source_language,
           created_at, updated_at
    FROM novels;
DROP TABLE novels;
ALTER TABLE novels_new RENAME TO novels;
CREATE INDEX IF NOT EXISTS idx_novels_user_created ON novels(user_id, created_at DESC);

-- ============================================================
-- 3. chapters_or_pages (references novels)
-- ============================================================
CREATE TABLE chapters_or_pages_new (
    id TEXT PRIMARY KEY,
    novel_id TEXT NOT NULL,
    idx INTEGER NOT NULL,
    title TEXT,
    source_text TEXT NOT NULL,
    source_text_hash TEXT NOT NULL,
    char_count INTEGER NOT NULL
);
INSERT INTO chapters_or_pages_new SELECT * FROM chapters_or_pages;
DROP TABLE chapters_or_pages;
ALTER TABLE chapters_or_pages_new RENAME TO chapters_or_pages;
CREATE INDEX IF NOT EXISTS idx_chapters_novel_idx ON chapters_or_pages(novel_id, idx);

-- ============================================================
-- 4. sections (references chapters_or_pages, novels)
-- ============================================================
CREATE TABLE sections_new (
    id TEXT PRIMARY KEY NOT NULL,
    chapter_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    idx INTEGER NOT NULL,
    source_start INTEGER NOT NULL,
    source_end INTEGER NOT NULL,
    source_text TEXT NOT NULL,
    char_count INTEGER NOT NULL,
    parent_id TEXT,
    status TEXT NOT NULL DEFAULT 'active',
    created_at INTEGER NOT NULL
);
INSERT INTO sections_new SELECT * FROM sections;
DROP TABLE sections;
ALTER TABLE sections_new RENAME TO sections;
CREATE INDEX IF NOT EXISTS idx_sections_chapter_idx ON sections(chapter_id, idx);
CREATE INDEX IF NOT EXISTS idx_sections_novel ON sections(novel_id);
CREATE INDEX IF NOT EXISTS idx_sections_parent ON sections(parent_id);

-- ============================================================
-- 5. reading_progress (references users, novels)
-- ============================================================
CREATE TABLE reading_progress_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    chapter_or_page_idx INTEGER NOT NULL DEFAULT 0,
    offset_in_segment INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(user_id, novel_id)
);
INSERT INTO reading_progress_new SELECT * FROM reading_progress;
DROP TABLE reading_progress;
ALTER TABLE reading_progress_new RENAME TO reading_progress;

-- ============================================================
-- 6. translation_glossary (references users, novels)
-- ============================================================
CREATE TABLE translation_glossary_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT,
    source_term TEXT NOT NULL,
    target_term TEXT NOT NULL,
    term_type TEXT NOT NULL DEFAULT 'term' CHECK (term_type IN ('person', 'place', 'term', 'alias')),
    note TEXT,
    version INTEGER NOT NULL DEFAULT 1,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
INSERT INTO translation_glossary_new SELECT * FROM translation_glossary;
DROP TABLE translation_glossary;
ALTER TABLE translation_glossary_new RENAME TO translation_glossary;

-- ============================================================
-- 7. translation_segments (references sections)
-- ============================================================
CREATE TABLE translation_segments_new (
    id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL,
    section_id TEXT NOT NULL,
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
INSERT INTO translation_segments_new SELECT * FROM translation_segments;
DROP TABLE translation_segments;
ALTER TABLE translation_segments_new RENAME TO translation_segments;
CREATE UNIQUE INDEX IF NOT EXISTS idx_segments_cache_key ON translation_segments(cache_key);
CREATE INDEX IF NOT EXISTS idx_segments_section ON translation_segments(section_id);
CREATE INDEX IF NOT EXISTS idx_segments_novel ON translation_segments(novel_id);

-- ============================================================
-- 8. sessions (references users)
-- ============================================================
CREATE TABLE sessions_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
INSERT INTO sessions_new SELECT * FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_new RENAME TO sessions;
CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);

-- ============================================================
-- 9. user_translation_settings (references users)
-- ============================================================
CREATE TABLE user_translation_settings_new (
    user_id TEXT PRIMARY KEY NOT NULL,
    target_language TEXT NOT NULL DEFAULT 'Chinese Simplified',
    extra_params TEXT NOT NULL DEFAULT '{}',
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
INSERT INTO user_translation_settings_new SELECT * FROM user_translation_settings;
DROP TABLE user_translation_settings;
ALTER TABLE user_translation_settings_new RENAME TO user_translation_settings;

-- Re-enable foreign keys (will be turned off by application code anyway)
PRAGMA foreign_keys = ON;
