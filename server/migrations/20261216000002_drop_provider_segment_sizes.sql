-- 分段长度改由各流水线自己的 params 控制（bootstrap_qa → BootstrapQaParams），
-- 不再属于 provider 配置：同一条 provider 可被多条流水线装载，分段策略属于流水线。
ALTER TABLE user_llm_providers DROP COLUMN bootstrap_segment_size;
ALTER TABLE user_llm_providers DROP COLUMN translation_segment_size;
