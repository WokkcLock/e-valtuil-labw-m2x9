CREATE TABLE IF NOT EXISTS chapters_or_pages (
    id TEXT PRIMARY KEY,
    novel_id TEXT NOT NULL REFERENCES novels(id) ON DELETE CASCADE,
    idx INTEGER NOT NULL,
    title TEXT,
    source_text TEXT NOT NULL,
    source_text_hash TEXT NOT NULL,
    char_count INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_chapters_novel_idx
    ON chapters_or_pages(novel_id, idx);
