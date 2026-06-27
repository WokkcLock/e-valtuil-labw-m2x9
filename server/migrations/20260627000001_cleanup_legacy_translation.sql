-- 清理 premium-only 重构后遗留的冗余字段与废弃表。
--
-- 被删字段均无对应索引/约束，直接使用 ALTER TABLE DROP COLUMN（SQLite 3.35+）。
--
-- translation_jobs：retry_count / max_retries / last_error_message / last_error_code
--                  / attempt_total / attempt_done（premium 仅写占位，无人读）
-- chapters：is_prefetch（恒 false）/ source_text_hash（计算但不用）
--           / translated_title（premium 不翻标题，恒 NULL）
-- novels：all_prefetched（prefetch 死代码删除后无引用）
-- glossary_proposals：整表删除（premium 流程不再使用提案表）
-- translation_glossary：早期废弃表，无对应 entity

ALTER TABLE translation_jobs DROP COLUMN retry_count;
ALTER TABLE translation_jobs DROP COLUMN max_retries;
ALTER TABLE translation_jobs DROP COLUMN last_error_message;
ALTER TABLE translation_jobs DROP COLUMN last_error_code;
ALTER TABLE translation_jobs DROP COLUMN attempt_total;
ALTER TABLE translation_jobs DROP COLUMN attempt_done;

ALTER TABLE chapters DROP COLUMN is_prefetch;
ALTER TABLE chapters DROP COLUMN source_text_hash;
ALTER TABLE chapters DROP COLUMN translated_title;

ALTER TABLE novels DROP COLUMN all_prefetched;

DROP TABLE IF EXISTS glossary_proposals;
DROP TABLE IF EXISTS translation_glossary;
