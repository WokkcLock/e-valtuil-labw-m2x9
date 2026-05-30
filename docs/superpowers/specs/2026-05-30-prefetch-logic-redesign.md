# Prefetch Translation Logic Redesign

## Problem

Current prefetch logic has a coarse-grained dedup mechanism: it checks whether the novel has *any* active job (queued/running/retrying) and skips entirely if so. This causes:

1. **Blocked prefetch at new locations** — User navigates to chapter 50 while a job for chapters 1-5 is still running. Chapters 51-55 are never prefetched.
2. **Repeated chapter IDs in jobs** — Same chapter can appear in multiple prefetch jobs' `workset_json`. Cache prevents duplicate LLM calls, but the job itself is wasted work.
3. **No completion awareness** — The system never knows when all chapters of a novel have been prefetched.

## Design

### Data Model Changes

**`chapters` table**: Add `is_prefetch BOOLEAN NOT NULL DEFAULT FALSE`

Marks whether a chapter has ever been included in a prefetch job's workset. Set to `true` at enqueue time, regardless of translation success/failure.

**`novels` table**: Add `all_prefetched BOOLEAN NOT NULL DEFAULT FALSE`

Optimization flag. Set to `true` when all chapters of the novel have `is_prefetch = true`. Checked at the entry point of `trigger_prefetch` to skip all logic with zero query overhead.

### New `trigger_prefetch` Logic

```
Entry: update_progress → trigger_prefetch

1. Check novel.all_prefetched → true → return immediately
2. Query candidate chapters:
   a. Forward: WHERE novel_index > current AND is_prefetch = false
      ORDER BY novel_index ASC LIMIT window
   b. If count < window, backfill backward:
      WHERE novel_index <= current AND is_prefetch = false
      ORDER BY novel_index DESC LIMIT (window - forward_count)
3. If no candidates → set novel.all_prefetched = true → return
4. Mark candidates: UPDATE chapters SET is_prefetch = true WHERE id IN (candidates)
5. Create prefetch job (workset_json = candidate chapter_id list)
6. Remove old "check for active job" dedup logic
```

Key changes from current behavior:
- **No global dedup by novel** — Multiple prefetch jobs can coexist for the same novel.
- **Per-chapter dedup** — `is_prefetch` field guarantees a chapter appears in at most one job.
- **Forward-first** — Prioritize chapters after current position, backfill from before only when forward candidates are exhausted.

### Worker Changes

`execute_prefetch_chapters` is mostly unchanged. One addition:

After `finalize_job`, check whether all chapters are prefetched:
```sql
SELECT COUNT(*) FROM chapters WHERE novel_id = ? AND is_prefetch = false
```
If 0, update `novels.all_prefetched = true`.

### Other Trigger Points

| Trigger | Change |
|---------|--------|
| `prefetch_translate` handler (manual API) | Use same `is_prefetch`-based logic, remove old active-job check |
| `upload_novel` (first chapter prefetch) | Mark enqueued chapters' `is_prefetch = true` |
| `retranslate` | No change — independent path (invalidate cache + force_refresh) |

### Migration

```sql
-- Schema changes
ALTER TABLE chapters ADD COLUMN is_prefetch BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE novels ADD COLUMN all_prefetched BOOLEAN NOT NULL DEFAULT FALSE;

-- Backfill: chapters with existing translations count as already prefetched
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
```

### Fallback

Failed prefetch translations are **not** automatically retried by the prefetch system. Users can trigger `retranslate` on specific chapters to force re-translation (invalidate cache + `force_refresh = true`).
