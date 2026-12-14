-- translation_jobs 扩展：记录任务让流水线怎么跑。
--   translate  = 只译待翻译章节（原有行为，存量任务全部归到这一类）
--   analyze    = 只跑预分析阶段（Bootstrap / 术语提取）后结束
--   retranslate = 先清空这本书的译文与流水线中间态，再整本重译
ALTER TABLE translation_jobs ADD COLUMN mode TEXT NOT NULL DEFAULT 'translate';
