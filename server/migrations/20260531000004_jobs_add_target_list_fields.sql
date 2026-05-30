-- Add target list fields to translation_jobs
ALTER TABLE translation_jobs ADD COLUMN job_kind TEXT NOT NULL DEFAULT 'prefetch_chapter_range';
ALTER TABLE translation_jobs ADD COLUMN target_ids_json TEXT NOT NULL DEFAULT '[]';
ALTER TABLE translation_jobs ADD COLUMN progress_total INTEGER NOT NULL DEFAULT 0;
ALTER TABLE translation_jobs ADD COLUMN progress_done INTEGER NOT NULL DEFAULT 0;
ALTER TABLE translation_jobs ADD COLUMN error_code TEXT;
