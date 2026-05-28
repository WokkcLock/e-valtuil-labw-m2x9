# Job Retry Design

## Problem

Translation jobs that fail (LLM timeout, rate limit, transient error) are permanently marked `failed`. There is no automatic recovery — the user must manually re-trigger translation. A single transient error wastes all progress for the job.

## Solution

Add limited automatic retries at the job level. When a job fails and has not exceeded its retry budget, the worker re-queues it with a distinct `retrying` status (differentiated from first-time `queued`).

## State Machine

```
queued ──claim──▶ running ──success──▶ done
                    │
                    │ failure & retry_count < max_retries
                    ▼
                 retrying ──claim──▶ running ──success──▶ done
                                       │
                                       │ failure & retry_count >= max_retries
                                       ▼
                                    failed (permanent)

cancelled: reachable from any active state.
```

Status values: `queued`, `running`, `retrying`, `done`, `failed`, `cancelled`.

The `retrying` status is semantically identical to `queued` (both are claimable by the worker), but distinguishes first-run jobs from retries. This lets the UI show retry progress and allows future prioritization (fresh jobs before retries).

## Database Changes

Single migration following the project's established SQLite rebuild pattern (see `20260527000001_drop_all_foreign_keys.sql` for precedent):

```sql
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
```

New columns:

| Column | Type | Default | Purpose |
|---|---|---|---|
| `retry_count` | INTEGER NOT NULL | 0 | How many times this job has been retried |
| `max_retries` | INTEGER NOT NULL | 3 | Maximum retry attempts before permanent failure |

## Worker Changes

### `JobQueue::refill()`

Change filter from `status = 'queued'` to `status IN ('queued', 'retrying')`, ordered by `created_at ASC` (fresh jobs naturally sort before retried ones since retrying jobs have the same `created_at`).

### `poll_and_execute()` failure handling

After the chapter loop completes with errors:

1. If `job.retry_count < job.max_retries`: set status to `retrying`, increment `retry_count`, preserve `progress`
2. Else: set status to `failed` with error message (current behavior, unchanged)

### `recover_running_jobs()`

On graceful shutdown, `running` → `queued` (existing behavior). The `retry_count` is preserved — when the worker restarts and claims the job, it will either succeed or continue counting retries.

## Entity Changes

`server/src/entities/translation_jobs.rs`: add `retry_count: i64` and `max_retries: i64` to the Model struct.

## API Changes

`JobStatusResponse` and `TranslationJob` model gain two fields:

```rust
pub retry_count: i64,
pub max_retries: i64,
```

No new endpoints. Existing `GET /api/v1/translation/jobs/:id` response naturally includes the new fields.

## Frontend Impact

- Status display: show `retrying` as a distinct state (e.g., badge with "重试中 1/3")
- No functional changes — polling `JobStatusResponse` already drives UI updates

## Out of Scope

- Exponential backoff between retries (retrying jobs compete in the same queue with 2s poll interval)
- Section-level partial retry
- Manual retry API endpoint (can be added later)
- Configurable max_retries per job (uses default 3 for now)
