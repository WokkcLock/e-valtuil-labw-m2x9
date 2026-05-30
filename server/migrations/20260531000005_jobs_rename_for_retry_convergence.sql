-- Rename translation_jobs fields for retry convergence and clarity
ALTER TABLE translation_jobs RENAME COLUMN target_ids_json TO workset_json;
ALTER TABLE translation_jobs RENAME COLUMN progress_total TO attempt_total;
ALTER TABLE translation_jobs RENAME COLUMN progress_done TO attempt_done;
ALTER TABLE translation_jobs RENAME COLUMN error_code TO last_error_code;
ALTER TABLE translation_jobs RENAME COLUMN error_message TO last_error_message;
