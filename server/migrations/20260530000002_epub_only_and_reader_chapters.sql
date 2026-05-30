PRAGMA foreign_keys = OFF;

CREATE TABLE novels_new (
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
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);

INSERT INTO novels_new (
    id,
    user_id,
    folder_id,
    title,
    author,
    format,
    source_filename,
    storage_path,
    cover_path,
    filesize_bytes,
    source_language,
    created_at,
    updated_at
)
SELECT
    id,
    user_id,
    folder_id,
    title,
    author,
    format,
    source_filename,
    storage_path,
    cover_path,
    filesize_bytes,
    source_language,
    created_at,
    updated_at
FROM novels;

DROP TABLE novels;
ALTER TABLE novels_new RENAME TO novels;
CREATE INDEX IF NOT EXISTS idx_novels_user_created ON novels(user_id, created_at DESC);

ALTER TABLE chapters_or_pages RENAME TO chapters;
CREATE INDEX IF NOT EXISTS idx_chapters_novel_idx ON chapters(novel_id, idx);

CREATE TABLE reading_progress_new (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    novel_id TEXT NOT NULL,
    chapter_idx INTEGER NOT NULL DEFAULT 0,
    scroll_y INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(user_id, novel_id)
);

INSERT INTO reading_progress_new (
    id,
    user_id,
    novel_id,
    chapter_idx,
    scroll_y,
    updated_at
)
SELECT
    id,
    user_id,
    novel_id,
    chapter_or_page_idx,
    offset_in_segment,
    updated_at
FROM reading_progress;

DROP TABLE reading_progress;
ALTER TABLE reading_progress_new RENAME TO reading_progress;

PRAGMA foreign_keys = ON;
