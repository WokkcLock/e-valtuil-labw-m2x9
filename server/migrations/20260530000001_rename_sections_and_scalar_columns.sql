PRAGMA foreign_keys = OFF;

CREATE TABLE chapters_or_pages_new (
    id TEXT PRIMARY KEY,
    novel_id TEXT NOT NULL,
    idx INTEGER NOT NULL,
    title TEXT,
    source_text TEXT NOT NULL,
    source_text_hash TEXT NOT NULL,
    source_text_scalar_count INTEGER NOT NULL
);

INSERT INTO chapters_or_pages_new (
    id,
    novel_id,
    idx,
    title,
    source_text,
    source_text_hash,
    source_text_scalar_count
)
SELECT
    id,
    novel_id,
    idx,
    title,
    source_text,
    source_text_hash,
    char_count
FROM chapters_or_pages;

DROP TABLE chapters_or_pages;
ALTER TABLE chapters_or_pages_new RENAME TO chapters_or_pages;
CREATE INDEX IF NOT EXISTS idx_chapters_novel_idx ON chapters_or_pages(novel_id, idx);

CREATE TABLE chapter_sections_new (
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

INSERT INTO chapter_sections_new (
    id,
    chapter_id,
    novel_id,
    idx,
    source_text_scalar_start,
    source_text_scalar_end,
    source_text,
    source_text_scalar_count,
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
ALTER TABLE chapter_sections_new RENAME TO chapter_sections;
CREATE INDEX IF NOT EXISTS idx_chapter_sections_chapter_idx ON chapter_sections(chapter_id, idx);
CREATE INDEX IF NOT EXISTS idx_chapter_sections_novel ON chapter_sections(novel_id);

PRAGMA foreign_keys = ON;
