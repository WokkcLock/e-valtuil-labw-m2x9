CREATE TABLE IF NOT EXISTS novels (
    id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    folder_id TEXT REFERENCES folders(id) ON DELETE SET NULL,
    title TEXT NOT NULL,
    author TEXT,
    format TEXT NOT NULL CHECK (format IN ('epub', 'pdf')),
    source_filename TEXT NOT NULL,
    storage_path TEXT NOT NULL,
    cover_path TEXT,
    filesize_bytes INTEGER NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS idx_novels_user_created
    ON novels(user_id, created_at DESC);
