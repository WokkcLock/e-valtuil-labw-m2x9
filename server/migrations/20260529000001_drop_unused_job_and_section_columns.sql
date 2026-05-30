PRAGMA foreign_keys = OFF;

CREATE TABLE translation_jobs_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    start_idx INTEGER NOT NULL,
    end_idx INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'retrying', 'done', 'failed', 'cancelled')),
    progress REAL NOT NULL DEFAULT 0.0,
    retry_count INTEGER NOT NULL DEFAULT 0,
    max_retries INTEGER NOT NULL DEFAULT 3,
    error_message TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

INSERT INTO translation_jobs_new (
    id,
    user_id,
    novel_id,
    start_idx,
    end_idx,
    status,
    progress,
    retry_count,
    max_retries,
    error_message,
    created_at,
    updated_at
)
SELECT
    id,
    user_id,
    novel_id,
    start_idx,
    end_idx,
    status,
    progress,
    retry_count,
    max_retries,
    error_message,
    created_at,
    updated_at
FROM translation_jobs;

DROP TABLE translation_jobs;
ALTER TABLE translation_jobs_new RENAME TO translation_jobs;

CREATE INDEX IF NOT EXISTS idx_jobs_user_status
    ON translation_jobs(user_id, status, created_at DESC);

CREATE TABLE sections_new (
    id TEXT PRIMARY KEY NOT NULL,
    chapter_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    idx INTEGER NOT NULL,
    source_start INTEGER NOT NULL,
    source_end INTEGER NOT NULL,
    source_text TEXT NOT NULL,
    char_count INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    created_at INTEGER NOT NULL
);

INSERT INTO sections_new (
    id,
    chapter_id,
    novel_id,
    idx,
    source_start,
    source_end,
    source_text,
    char_count,
    status,
    created_at
)
SELECT
    id,
    chapter_id,
    novel_id,
    idx,
    source_start,
    source_end,
    source_text,
    char_count,
    status,
    created_at
FROM sections;

DROP TABLE sections;
ALTER TABLE sections_new RENAME TO sections;

CREATE INDEX IF NOT EXISTS idx_sections_chapter_idx ON sections(chapter_id, idx);
CREATE INDEX IF NOT EXISTS idx_sections_novel ON sections(novel_id);

PRAGMA foreign_keys = ON;
