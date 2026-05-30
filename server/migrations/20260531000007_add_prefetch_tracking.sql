-- Add per-chapter prefetch tracking flag
ALTER TABLE chapters ADD COLUMN is_prefetch BOOLEAN NOT NULL DEFAULT FALSE;

-- Add novel-level completion flag (optimization to skip prefetch logic entirely)
ALTER TABLE novels ADD COLUMN all_prefetched BOOLEAN NOT NULL DEFAULT FALSE;

-- Backfill: chapters with existing ready translations count as already prefetched
UPDATE chapters SET is_prefetch = true
WHERE id IN (
    SELECT DISTINCT c.id FROM chapters c
    JOIN chapter_sections cs ON cs.chapter_id = c.id
    JOIN translation_results tr ON tr.section_id = cs.id AND tr.status = 'ready'
);

-- Backfill: novels where all chapters are prefetched
UPDATE novels SET all_prefetched = true
WHERE id IN (
    SELECT n.id FROM novels n
    JOIN chapters c ON c.novel_id = n.id
    GROUP BY n.id
    HAVING COUNT(*) = SUM(CASE WHEN c.is_prefetch THEN 1 ELSE 0 END)
);
