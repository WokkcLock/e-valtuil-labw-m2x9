-- Drop legacy fields replaced by workset_json + attempt_total/attempt_done
ALTER TABLE translation_jobs DROP COLUMN start_idx;
ALTER TABLE translation_jobs DROP COLUMN end_idx;
ALTER TABLE translation_jobs DROP COLUMN progress;
