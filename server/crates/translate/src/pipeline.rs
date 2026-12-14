//! 翻译流水线统一契约与注册表。
//!
//! 任何新的翻译流水线（如两阶段润色、多 Agent 反思审校、整章直翻等）只需：
//! 1. 在 `crates/translate/src/pipelines/<name>/` 下新增模块并实现 [`TranslationPipeline`]；
//! 2. 在 [`default_registry`] 中注册唯一名称（如 `"my_pipeline"`）；
//! 3. 在 `crates/bench/profiles/*.toml` 里写 `pipeline = "my_pipeline"` 即可直接参与评测。
//!
//! ## 目录约定
//! - crate 根目录放契约与基础设施（[`contract`](crate::contract)、
//!   [`llm_client`](crate::llm_client)、[`worker`](crate::worker) 等），
//!   `pipelines/` 下每个目录是一条独立流水线。
//! - 流水线可以依赖根目录模块；根目录模块不得依赖具体流水线（注册表除外）；流水线之间不得互相依赖。
//!
//! ## 输入输出契约（详见 [`crate::contract`]）
//! - **前向**：`contract::load_pending_story_chapters` 取待翻译章节，
//!   `contract::resolve_chapter_source_doc` + `ChapterTranslationInput::from_doc` 得到块粒度输入。
//! - **后向**：最终译文经 `contract::persist_chapter_translation` 清洗后写入
//!   `chapters.translation_text` / `translation_doc_json` / `translation_status`
//!   （`"translated"` / `"qa_failed"`），`bench` 按 `translation_doc_json` 的 span 对齐评测。
//! - **私有状态**：中间态只写 `pipeline_states`（`common::pipeline_state::PipelineStateStore`），
//!   不得借用其他流水线的表（`chapter_sections` 归 `bootstrap_qa` 私有）。
//! - **可选（预分析/术语）**：可写入 `novels.source_language` 与 `glossary_entries`
//!   （`scope_type = "novel"`, `scope_id = ctx.novel_id`），`bench` 会自动展示并统计术语命中率。
//! - **任务**：进度走 `contract::report_job_progress`，全部结算后调用 `contract::mark_job_done`。
//! - **按任务选流水线**：`worker::run_job` 用 `translation_jobs.pipeline_name` 从注册表解析执行器
//!   （为空 → `config.active_pipeline`；未注册 → 告警并回退）。`POST /tasks` 可选传 `pipeline_name`。
//! - **取消协作**：在关键检查点检查 `ctx.cancel.is_cancelled()`，被取消时提交已完成部分后尽快安全退出。

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use common::config::Config;
use common::error::AppResult;
use sea_orm::DatabaseConnection;
use tokio_util::sync::CancellationToken;

use crate::llm_client::LlmClient;
use crate::pipelines::{BootstrapQaPipeline, JsonlWindowPipeline};

/// 控制单次流水线运行的范围与可选参数。
#[derive(Debug, Clone)]
pub struct PipelineRunOptions {
    /// true：入口处先把 `failed` section 重置为 `no_translate` 再续跑
    pub retry_failed: bool,
    /// `None` = 翻译全书（生产默认）；`Some(vec)` = 仅翻译指定的 0-based 章节索引（bench 切片快跑）
    pub target_chapters: Option<Vec<usize>>,
    /// true = 若流水线包含预分析阶段（Bootstrap、术语提取等），跑完该阶段即返回；无预分析阶段可直接返回 Ok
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

    /// 已注册则返回实例；名称不会自动去除首尾空白。
    pub fn get_if_registered(&self, name: &str) -> Option<Arc<dyn TranslationPipeline>> {
        self.pipelines.get(name).cloned()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.pipelines.contains_key(name)
    }

    /// 已注册的名称，按字典序。
    pub fn names(&self) -> Vec<&'static str> {
        self.pipelines.keys().copied().collect()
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
    reg.register(JsonlWindowPipeline);
    reg
}

/// 便捷入口：按名称从默认注册表获取流水线实例。
pub fn build_pipeline(name: &str) -> anyhow::Result<Arc<dyn TranslationPipeline>> {
    default_registry().get(name)
}

/// `name`（去除首尾空白后）是否为默认注册表里的流水线。
pub fn is_registered(name: &str) -> bool {
    default_registry().contains(name.trim())
}

/// 任务 / 请求实际使用的流水线名称：登记了名称就用登记的，否则沿用配置的 `active_pipeline`。
///
/// 返回的字符串借用自两个入参之一；两者都为空白时返回空串，由调用方决定兜底值。
pub fn effective_pipeline_name<'a>(stored: &'a str, active: &'a str) -> &'a str {
    let stored = stored.trim();
    if !stored.is_empty() {
        stored
    } else {
        active.trim()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_lists_builtin_pipelines_and_rejects_unknown() {
        let reg = default_registry();
        let p = reg
            .get("bootstrap_qa")
            .expect("bootstrap_qa should be registered");
        assert_eq!(p.name(), "bootstrap_qa");
        assert!(!p.description().is_empty());

        let p = reg
            .get("jsonl_window")
            .expect("jsonl_window should be registered");
        assert_eq!(p.name(), "jsonl_window");
        assert!(!p.description().is_empty());

        let listed: Vec<(&str, &str)> = reg.list();
        assert_eq!(
            listed.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            vec!["bootstrap_qa", "jsonl_window"],
            "按名称排序"
        );

        let err = reg.get("nonexistent_pipeline").err().unwrap();
        let msg = err.to_string();
        assert!(msg.contains("nonexistent_pipeline"));
        assert!(msg.contains("bootstrap_qa"));
        assert!(msg.contains("jsonl_window"));

        assert_eq!(
            build_pipeline("jsonl_window").unwrap().name(),
            "jsonl_window"
        );
    }

    #[test]
    fn lookup_helpers_trim_only_where_documented() {
        assert!(is_registered(" jsonl_window "));
        assert!(!is_registered("nonexistent_pipeline"));
        assert_eq!(
            default_registry().names(),
            vec!["bootstrap_qa", "jsonl_window"]
        );
        assert!(
            default_registry()
                .get_if_registered("bootstrap_qa")
                .is_some()
        );
        assert!(
            default_registry()
                .get_if_registered(" bootstrap_qa ")
                .is_none(),
            "精确匹配，不替调用方修剪名称"
        );

        assert_eq!(
            effective_pipeline_name(" jsonl_window ", "bootstrap_qa"),
            "jsonl_window"
        );
        assert_eq!(
            effective_pipeline_name("   ", " bootstrap_qa "),
            "bootstrap_qa"
        );
        assert_eq!(
            effective_pipeline_name("", ""),
            "",
            "都为空时交给调用方兜底"
        );
    }
}
