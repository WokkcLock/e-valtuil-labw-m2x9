-- Add retry_count and max_retries columns to translation_jobs.
-- SQLite cannot ALTER CHECK constraints, so we use the rebuild strategy:
-- create new table → copy data → drop old → rename.

PRAGMA foreign_keys = OFF;

CREATE TABLE translation_jobs_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    start_idx INTEGER NOT NULL,
    end_idx INTEGER NOT NULL,
    batch_chars INTEGER NOT NULL DEFAULT 1200,
    concurrency INTEGER NOT NULL DEFAULT 2,
    status TEXT NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'retrying', 'done', 'failed', 'cancelled')),
    progress REAL NOT NULL DEFAULT 0.0,
    retry_count INTEGER NOT NULL DEFAULT 0,
    max_retries INTEGER NOT NULL DEFAULT 3,
    error_message TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

INSERT INTO translation_jobs_new
    SELECT id, user_id, novel_id, start_idx, end_idx, batch_chars, concurrency,
           status, progress, 0, 3, error_message, created_at, updated_at
    FROM translation_jobs;

DROP TABLE translation_jobs;
ALTER TABLE translation_jobs_new RENAME TO translation_jobs;

CREATE INDEX IF NOT EXISTS idx_jobs_user_status
    ON translation_jobs(user_id, status, created_at DESC);

PRAGMA foreign_keys = ON;