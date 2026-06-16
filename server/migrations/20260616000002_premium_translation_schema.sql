-- premium 模式数据库重构
-- 1. 删除 translation_results 表（译文不再走独立缓存表）
-- 2. chapters 表新增 translation_text + status（章节级译文）
-- 3. chapter_sections 表新增 translation_text + status（section 级译文，premium pipeline 内部状态）

DROP TABLE IF EXISTS translation_results;

ALTER TABLE chapters ADD COLUMN translation_text TEXT NOT NULL DEFAULT '';
ALTER TABLE chapters ADD COLUMN translation_status TEXT NOT NULL DEFAULT 'no_translate';

ALTER TABLE chapter_sections ADD COLUMN translation_text TEXT NOT NULL DEFAULT '';
ALTER TABLE chapter_sections ADD COLUMN translation_status TEXT NOT NULL DEFAULT 'no_translate';
