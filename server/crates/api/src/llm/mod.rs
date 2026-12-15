//! 用户级 LLM 配置：provider CRUD、连通性测试、以及「流水线装载」（槽位 ↔ provider/model）。
//!
//! provider 明文存库（见 docs/database-design.md），任务开始时由 `ProviderResolver` 按装载组装 LlmClient。

pub mod handlers;
pub mod models;
pub mod routes;
