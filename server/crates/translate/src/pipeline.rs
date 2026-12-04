//! 翻译流水线统一契约与注册表。
//!
//! 任何新的翻译流水线（如两阶段润色、多 Agent 反思审校、整章直翻等）只需：
//! 1. 在 `crates/translate/src/` 下新增模块并实现 [`TranslationPipeline`]；
//! 2. 在 [`default_registry`] 中注册唯一名称（如 `"my_pipeline"`）；
//! 3. 在 `crates/bench/profiles/*.toml` 里写 `pipeline = "my_pipeline"` 即可直接参与评测。
//!
//! ## 数据库读写契约（供 `bench` 评测与 `api` 阅读器统一消费）
//! - **输入**（均已在 `ctx.db` 就绪）：
//!   - `novels`（小说元信息）
//!   - `chapters`（每章原文 `source_text` / 归一化文本 `normalized_text` / `chapter_idx`）
//!   - `chapter_sections`（按句切分好的最小原子段 `source_text` / `section_idx`）
//! - **输出约定**：
//!   - **必写**：整章译文写入 `chapters.translation_text` 与 `chapters.translation_status`
//!     （`"translated"` / `"qa_failed"`）。
//!   - **推荐（section 粒度流水线）**：同步写入 `chapter_sections.translation_text` 与
//!     `chapter_sections.translation_status`（`"translated"` / `"failed"`），`bench` 将按段逐一对照；
//!     若你的流水线是整章直翻不走 section 切分，只写 `chapters.translation_text` 也可正常生成报告。
//!   - **可选（预分析/术语）**：写入 `novels.source_language` 与 `glossary_entries`
//!     （`scope_type = "novel"`, `scope_id = ctx.novel_id`），`bench` 会自动展示并统计术语命中率。
//! - **取消协作**：在关键检查点检查 `ctx.cancel.is_cancelled()`，被取消时尽快安全退出。

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use common::config::Config;
use common::error::AppResult;
use sea_orm::DatabaseConnection;
use tokio_util::sync::CancellationToken;

use crate::llm_client::LlmClient;
use crate::pipelines::BootstrapQaPipeline;

/// 控制单次流水线运行的范围与可选参数。
#[derive(Debug, Clone)]
pub struct PipelineRunOptions {
    /// true：入口处先把 `failed` section 重置为 `no_translate` 再续跑
    pub retry_failed: bool,
    /// `None` = 翻译全书（生产默认）；`Some(vec)` = 仅翻译指定的 0-based 章节索引（bench 切片快跑）
    pub target_chapters: Option<Vec<usize>>,
    /// true = 若流水线包含预分析（Bootstrap）阶段，跑完该阶段即返回；无预分析阶段可直接返回 Ok
    pub bootstrap_only: bool,
    /// 透传给具体流水线的自定义实验参数（由 profile TOML 的 `[pipeline_params]` 转换而来）
    pub params: serde_json::Value,
}

impl Default for PipelineRunOptions {
    fn default() -> Self {
        Self {
            retry_failed: false,
            target_chapters: None,
            bootstrap_only: false,
            params: serde_json::Value::Object(Default::default()),
        }
    }
}

/// 传给 [`TranslationPipeline::run`] 的完整运行时上下文。
pub struct PipelineRunContext {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub llm_client: Arc<LlmClient>,
    pub novel_id: String,
    pub job_id: String,
    pub options: PipelineRunOptions,
    pub cancel: CancellationToken,
}

/// 所有翻译流水线必须实现的统一契约。
#[async_trait]
pub trait TranslationPipeline: Send + Sync {
    /// 流水线唯一标识，与配置文件的 `pipeline = "..."` 对应。
    fn name(&self) -> &'static str;

    /// 简短说明该流水线的策略特点，用于日志、清单与报告展示。
    fn description(&self) -> &'static str;

    /// 执行流水线，按模块顶部文档的 DB 契约读写结果。
    async fn run(&self, ctx: &PipelineRunContext) -> AppResult<()>;
}

/// 流水线注册表：按名称查找与实例化已注册的 [`TranslationPipeline`]。
pub struct PipelineRegistry {
    pipelines: BTreeMap<&'static str, Arc<dyn TranslationPipeline>>,
}

impl PipelineRegistry {
    pub fn new() -> Self {
        Self {
            pipelines: BTreeMap::new(),
        }
    }

    pub fn register<P: TranslationPipeline + 'static>(&mut self, pipeline: P) {
        self.pipelines.insert(pipeline.name(), Arc::new(pipeline));
    }

    pub fn get(&self, name: &str) -> anyhow::Result<Arc<dyn TranslationPipeline>> {
        self.pipelines.get(name).cloned().ok_or_else(|| {
            let available: Vec<&str> = self.pipelines.keys().copied().collect();
            anyhow::anyhow!(
                "unknown pipeline '{}'; registered pipelines: {:?}",
                name,
                available
            )
        })
    }

    pub fn list(&self) -> Vec<(&'static str, &'static str)> {
        self.pipelines
            .values()
            .map(|p| (p.name(), p.description()))
            .collect()
    }
}

impl Default for PipelineRegistry {
    fn default() -> Self {
        default_registry()
    }
}

/// 默认内置注册表：后续新增实验流水线只需在此 `reg.register(...)` 一行即可。
pub fn default_registry() -> PipelineRegistry {
    let mut reg = PipelineRegistry::new();
    reg.register(BootstrapQaPipeline);
    reg
}

/// 便捷入口：按名称从默认注册表获取流水线实例。
pub fn build_pipeline(name: &str) -> anyhow::Result<Arc<dyn TranslationPipeline>> {
    default_registry().get(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_contains_bootstrap_qa_and_rejects_unknown() {
        let reg = default_registry();
        let p = reg
            .get("bootstrap_qa")
            .expect("bootstrap_qa should be registered");
        assert_eq!(p.name(), "bootstrap_qa");
        assert!(!p.description().is_empty());

        let err = reg.get("nonexistent_pipeline").err().unwrap();
        let msg = err.to_string();
        assert!(msg.contains("nonexistent_pipeline"));
        assert!(msg.contains("bootstrap_qa"));
    }
}
