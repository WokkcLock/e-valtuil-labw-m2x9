-- 1. translation_jobs: 重建去掉 CHECK 约束，workset_json → checkpoint_json
ALTER TABLE translation_jobs RENAME TO _translation_jobs_old;

CREATE TABLE translation_jobs (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued',
    job_kind TEXT NOT NULL DEFAULT 'prefetch_chapters',
    checkpoint_json TEXT NOT NULL DEFAULT '[]',
    attempt_total INTEGER NOT NULL DEFAULT 0,
    attempt_done INTEGER NOT NULL DEFAULT 0,
    retry_count INTEGER NOT NULL DEFAULT 0,
    max_retries INTEGER NOT NULL DEFAULT 3,
    last_error_code TEXT,
    last_error_message TEXT,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    mode TEXT NOT NULL DEFAULT 'fast'
);

INSERT INTO translation_jobs
    SELECT id, user_id, novel_id, status, job_kind,
           workset_json, attempt_total, attempt_done,
           retry_count, max_retries, last_error_code,
           last_error_message, created_at, updated_at, mode
    FROM _translation_jobs_old;

DROP TABLE _translation_jobs_old;

CREATE INDEX idx_jobs_user_status
    ON translation_jobs(user_id, status, created_at DESC);

-- 2. novels: 删 premium_status, bootstrap_data_json
ALTER TABLE novels DROP COLUMN premium_status;
ALTER TABLE novels DROP COLUMN bootstrap_data_json;

-- 3. chapters: 删 premium_status
ALTER TABLE chapters DROP COLUMN premium_status;
