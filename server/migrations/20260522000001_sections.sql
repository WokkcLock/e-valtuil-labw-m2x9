CREATE TABLE IF NOT EXISTS sections (
    id TEXT PRIMARY KEY NOT NULL,
    chapter_id TEXT NOT NULL REFERENCES chapters_or_pages(id),
    novel_id TEXT NOT NULL REFERENCES novels(id),
    idx INTEGER NOT NULL,
    source_start INTEGER NOT NULL,
    source_end INTEGER NOT NULL,
    source_text TEXT NOT NULL,
    char_count INTEGER NOT NULL,
    parent_id TEXT,
    status TEXT NOT NULL DEFAULT 'active',
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sections_chapter_idx ON sections(chapter_id, idx);
CREATE INDEX IF NOT EXISTS idx_sections_novel ON sections(novel_id);
CREATE INDEX IF NOT EXISTS idx_sections_parent ON sections(parent_id);
