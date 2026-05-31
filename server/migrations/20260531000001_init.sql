-- Consolidated schema: all migrations merged into single init

PRAGMA foreign_keys = OFF;

CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    email TEXT UNIQUE NOT NULL,
    password_hash TEXT NOT NULL,
    email_verified_at INTEGER,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE IF NOT EXISTS email_verification_codes (
    id TEXT PRIMARY KEY,
    email TEXT NOT NULL,
    code_hash TEXT NOT NULL,
    purpose TEXT NOT NULL DEFAULT 'register',
    expires_at INTEGER NOT NULL,
    used_at INTEGER,
    attempt_count INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_ev_codes_email_purpose
    ON email_verification_codes(email, purpose, created_at DESC);

CREATE TABLE IF NOT EXISTS folders (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    name TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_folders_user_id ON folders(user_id);

CREATE TABLE IF NOT EXISTS novels (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    folder_id TEXT,
    title TEXT NOT NULL,
    author TEXT,
    format TEXT NOT NULL CHECK (format = 'epub'),
    source_filename TEXT NOT NULL,
    storage_path TEXT NOT NULL,
    cover_path TEXT,
    filesize_bytes INTEGER NOT NULL,
    source_language TEXT,
    all_prefetched BOOLEAN NOT NULL DEFAULT FALSE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_novels_user_created
    ON novels(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS chapters (
    id TEXT PRIMARY KEY,
    novel_id TEXT NOT NULL,
    idx INTEGER NOT NULL,
    title TEXT,
    source_text TEXT NOT NULL,
    source_text_hash TEXT NOT NULL,
    source_text_scalar_count INTEGER NOT NULL,
    is_prefetch BOOLEAN NOT NULL DEFAULT FALSE,
    translated_title TEXT
);
CREATE INDEX IF NOT EXISTS idx_chapters_novel_idx ON chapters(novel_id, idx);

CREATE TABLE IF NOT EXISTS chapter_sections (
    id TEXT PRIMARY KEY NOT NULL,
    chapter_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    idx INTEGER NOT NULL,
    source_text_scalar_start INTEGER NOT NULL,
    source_text_scalar_end INTEGER NOT NULL,
    source_text TEXT NOT NULL,
    source_text_scalar_count INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chapter_sections_chapter_idx ON chapter_sections(chapter_id, idx);
CREATE INDEX IF NOT EXISTS idx_chapter_sections_novel ON chapter_sections(novel_id);

CREATE TABLE IF NOT EXISTS reading_progress (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    chapter_idx INTEGER NOT NULL DEFAULT 0,
    scroll_y INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(user_id, novel_id)
);

CREATE TABLE IF NOT EXISTS translation_glossary (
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

CREATE TABLE IF NOT EXISTS translation_results (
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
CREATE UNIQUE INDEX IF NOT EXISTS idx_translation_results_cache_key ON translation_results(cache_key);
CREATE INDEX IF NOT EXISTS idx_translation_results_section ON translation_results(section_id);
CREATE INDEX IF NOT EXISTS idx_translation_results_novel ON translation_results(novel_id);

CREATE TABLE IF NOT EXISTS translation_jobs (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'retrying', 'done', 'failed', 'cancelled')),
    job_kind TEXT NOT NULL DEFAULT 'prefetch_chapters',
    workset_json TEXT NOT NULL DEFAULT '[]',
    attempt_total INTEGER NOT NULL DEFAULT 0,
    attempt_done INTEGER NOT NULL DEFAULT 0,
    retry_count INTEGER NOT NULL DEFAULT 0,
    max_retries INTEGER NOT NULL DEFAULT 3,
    last_error_code TEXT,
    last_error_message TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_jobs_user_status
    ON translation_jobs(user_id, status, created_at DESC);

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

CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);

PRAGMA foreign_keys = ON;
