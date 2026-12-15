-- 译文改为按 (chapter_id, pipeline_name) 存储，每条流水线一份整章译文。
-- 不回填：旧译文随 chapters 四列一起丢弃（用户决定旧数据不要）。
CREATE TABLE IF NOT EXISTS chapter_translations (
    chapter_id         TEXT    NOT NULL,
    pipeline_name      TEXT    NOT NULL,
    translation_text   TEXT    NOT NULL DEFAULT '',
    translation_doc_json TEXT  NOT NULL DEFAULT '',
    translation_status TEXT    NOT NULL DEFAULT 'no_translate',
    translated_title   TEXT,
    updated_at         INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (chapter_id, pipeline_name)
);

-- translation_jobs：新增自由文本 stage，记录流水线当前所处阶段。
-- 旧库把 bootstrap / translating 塞在 status 里，这里归一化为 status='running' + stage。
ALTER TABLE translation_jobs ADD COLUMN stage TEXT NOT NULL DEFAULT '';
UPDATE translation_jobs SET stage = 'bootstrap'    WHERE status = 'bootstrap';
UPDATE translation_jobs SET stage = 'translating' WHERE status = 'translating';
UPDATE translation_jobs SET status = 'running'     WHERE status IN ('bootstrap', 'translating');

-- analyze 模式按流水线名改写为动作键：jsonl_window → glossary，其余 → bootstrap。
UPDATE translation_jobs
   SET mode = CASE pipeline_name WHEN 'jsonl_window' THEN 'glossary' ELSE 'bootstrap' END
 WHERE mode = 'analyze';

-- chapters：译文列迁到 chapter_translations。
ALTER TABLE chapters DROP COLUMN translated_title;
ALTER TABLE chapters DROP COLUMN translation_text;
ALTER TABLE chapters DROP COLUMN translation_doc_json;
ALTER TABLE chapters DROP COLUMN translation_status;

-- glossary_entries：术语表不再落库。
DROP TABLE IF EXISTS glossary_entries;
