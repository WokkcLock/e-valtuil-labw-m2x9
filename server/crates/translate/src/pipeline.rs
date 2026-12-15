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
//!   （按 [`pipeline_name_for_job`] 统一规则：登记名已注册就用它，否则回退 `config.active_pipeline`）。
//!   `POST /tasks` 可选传 `pipeline_name`。
//! - **任务模式**（[`JobMode`]，存 `translation_jobs.mode`）：`translate` 照常翻译；`analyze` 只跑预分析
//!   （即流水线把 `options.bootstrap_only` 当 true 跑完就返回）；`retranslate` 由 worker 先调
//!   [`crate::contract::clear_novel_translation`] 与 [`TranslationPipeline::clear_translation_state`]
//!   清掉旧译文和中间态，再照常翻译。
//! - **界面对接**：[`TranslationPipeline::supports_analysis`] 声明能否单独跑预分析，
//!   [`TranslationPipeline::analysis_terms`] 交出预分析得到的术语。两者都有默认实现，接口层不读流水线私有状态。
//! - **取消协作**：在关键检查点检查 `ctx.cancel.is_cancelled()`，被取消时提交已完成部分后尽快安全退出。

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use common::config::Config;
use common::constants::premium_job_mode;
use common::error::AppResult;
use sea_orm::DatabaseConnection;
use tokio_util::sync::CancellationToken;

use crate::llm_client::LlmClient;
use crate::pipelines::{BootstrapQaPipeline, JsonlWindowPipeline};

/// 任务的运行模式（`translation_jobs.mode`）：决定 worker 在调用流水线前后做什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobMode {
    /// 只译待翻译章节。
    Translate,
    /// 只跑预分析阶段（Bootstrap、术语提取）后结束。
    Analyze,
    /// 先清空这本书已有的译文与流水线中间态，再整本重译。
    Retranslate,
}

impl JobMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Translate => premium_job_mode::TRANSLATE,
            Self::Analyze => premium_job_mode::ANALYZE,
            Self::Retranslate => premium_job_mode::RETRANSLATE,
        }
    }

    /// 名称去除首尾空白后不在已知集合里时返回 `None`。
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            premium_job_mode::TRANSLATE => Some(Self::Translate),
            premium_job_mode::ANALYZE => Some(Self::Analyze),
            premium_job_mode::RETRANSLATE => Some(Self::Retranslate),
            _ => None,
        }
    }

    /// 任务行上登记的模式；老任务行或写坏的值一律按普通翻译。
    pub fn from_stored(mode: &str) -> JobMode {
        JobMode::parse(mode).unwrap_or(JobMode::Translate)
    }

    /// 已有同流水线的活跃任务 `active` 时，本次请求能否直接复用它而不新建任务。
    ///
    /// 正在整本重译的任务也算在翻译；其余模式必须完全一致——清空译文和只做分析都不能搭别的任务的便车。
    pub fn is_satisfied_by(self, active: JobMode) -> bool {
        matches!(
            (self, active),
            (Self::Translate, Self::Translate)
                | (Self::Translate, Self::Retranslate)
                | (Self::Analyze, Self::Analyze)
                | (Self::Retranslate, Self::Retranslate)
        )
    }
}

/// 预分析产出的术语，字段已整理成可以直接展示的形式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalysisTerm {
    /// 原文写法；纯说明类条目（如文风提示）可能为空。
    pub source: String,
    /// 固定译文，可能为空。
    pub target: String,
    /// 影响译法或身份的补充说明，可能为空。
    pub note: String,
}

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

/// 流水线声明的一个 LLM 槽位：流水线说明自己需要几种模型能力，用户在设置页逐槽装载自己的 provider。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LlmSlot {
    /// 槽位标识（同一流水线内唯一，也是 `user_pipeline_bindings.slot` 的值）
    pub key: &'static str,
    /// 界面显示名
    pub label: &'static str,
    /// 这个槽位做什么、对模型有什么要求
    pub description: &'static str,
}

impl LlmSlot {
    /// 正文翻译与修复，所有流水线都有
    pub const TRANSLATE: LlmSlot = LlmSlot {
        key: "translate",
        label: "翻译",
        description: "章节正文翻译与 QA 修复",
    };
    /// 全书抽样预分析
    pub const BOOTSTRAP: LlmSlot = LlmSlot {
        key: "bootstrap",
        label: "预分析",
        description: "全书抽样预分析（人物、文风、术语约束）",
    };
    /// 翻译前的术语提取
    pub const GLOSSARY: LlmSlot = LlmSlot {
        key: "glossary",
        label: "术语提取",
        description: "翻译前从原文提取术语表",
    };
}

/// 一个任务运行时可用的 LLM 客户端，按槽位 key 索引（见 [`ProviderResolver`](crate::provider_resolver::ProviderResolver)）。
#[derive(Clone)]
pub struct LlmSlots {
    clients: HashMap<String, Arc<LlmClient>>,
    /// 兜底：槽位没单独装载时用它（bench / 测试用同一个客户端填满所有槽位）
    fallback: Option<Arc<LlmClient>>,
}

impl LlmSlots {
    /// 所有槽位共用同一个客户端
    pub fn uniform(client: Arc<LlmClient>) -> Self {
        Self { clients: HashMap::new(), fallback: Some(client) }
    }

    /// 按槽位装载；key 应来自 [`TranslationPipeline::llm_slots`]，缺的槽位在取用时报错。
    pub fn from_pairs(pairs: impl IntoIterator<Item = (String, Arc<LlmClient>)>) -> Self {
        Self { clients: pairs.into_iter().collect(), fallback: None }
    }

    pub fn get(&self, key: &str) -> Option<Arc<LlmClient>> {
        self.clients.get(key).cloned().or_else(|| self.fallback.clone())
    }

    /// 取槽位客户端；没装载 → BadRequest（调用方一般在任务开始前已经校验过）
    pub fn client(&self, slot: &LlmSlot) -> AppResult<Arc<LlmClient>> {
        self.get(slot.key).ok_or_else(|| {
            common::error::AppError::BadRequest(format!(
                "LLM slot '{}' ({}) is not configured for this job",
                slot.key, slot.label
            ))
        })
    }
}

/// 传给 [`TranslationPipeline::run`] 的完整运行时上下文。
pub struct PipelineRunContext {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub llm: LlmSlots,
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

    /// 该流水线需要的 LLM 槽位；默认只要一个正文翻译槽位。用户需在设置页为每个槽位装载自己的 provider，
    /// 任务开始时由 `ProviderResolver` 按槽位组装客户端。
    fn llm_slots(&self) -> Vec<LlmSlot> {
        vec![LlmSlot::TRANSLATE]
    }

    /// 执行流水线，按模块顶部文档的 DB 契约读写结果。
    async fn run(&self, ctx: &PipelineRunContext) -> AppResult<()>;

    /// 是否包含可以单独运行的预分析阶段（Bootstrap、术语提取等）。
    ///
    /// 默认没有；声明了有的流水线才能接 `analyze` 模式的任务。
    fn supports_analysis(&self) -> bool {
        false
    }

    /// 该流水线为某本书预分析得到的术语，供界面展示；没有或尚未分析时返回空列表。
    ///
    /// 只交出真正的术语（有原文的条目）。角色设定、文风提示这类没有原文的附注不算术语，
    /// 留在流水线自己的存储里。
    async fn analysis_terms(
        &self,
        _db: &DatabaseConnection,
        _novel_id: &str,
    ) -> AppResult<Vec<AnalysisTerm>> {
        Ok(Vec::new())
    }

    /// 清掉某本书在本流水线里的翻译中间态，让它可以被整本重译；预分析产物（术语等）应保留。
    ///
    /// 公共译文（`chapters`）由 [`crate::contract::clear_novel_translation`] 负责，这里只管私有状态。默认不动。
    async fn clear_translation_state(
        &self,
        _db: &DatabaseConnection,
        _novel_id: &str,
    ) -> AppResult<()> {
        Ok(())
    }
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

/// 已注册流水线 `name`（去除首尾空白后）是否包含可单独运行的预分析阶段；未注册视为没有。
pub fn supports_analysis(name: &str) -> bool {
    default_registry()
        .get_if_registered(name.trim())
        .is_some_and(|pipeline| pipeline.supports_analysis())
}

/// 配置里没有已注册流水线时的兜底名称。
pub const DEFAULT_PIPELINE_NAME: &str = "bootstrap_qa";

/// 一个已登记的任务实际会由哪条流水线执行：登记的名称已注册就用它，否则回退到配置的
/// `active_pipeline`，两者都不可用时是 [`DEFAULT_PIPELINE_NAME`]。只给出名称，不保证它已注册。
pub fn pipeline_name_for_job(stored_pipeline_name: &str, active_pipeline: &str) -> String {
    let stored = stored_pipeline_name.trim();
    if !stored.is_empty() && is_registered(stored) {
        return stored.to_owned();
    }
    let active = active_pipeline.trim();
    if !active.is_empty() {
        return active.to_owned();
    }
    DEFAULT_PIPELINE_NAME.to_owned()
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
        assert!(supports_analysis(" jsonl_window "));
        assert!(supports_analysis("bootstrap_qa"));
        assert!(!supports_analysis("nonexistent_pipeline"));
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
    }

    #[test]
    fn pipeline_name_for_job_prefers_registered_name_then_active() {
        assert_eq!(
            pipeline_name_for_job(" jsonl_window ", "bootstrap_qa"),
            "jsonl_window"
        );
        assert_eq!(
            pipeline_name_for_job("retired_pipeline", " jsonl_window "),
            "jsonl_window",
            "登记名未注册时回退 active_pipeline"
        );
        assert_eq!(
            pipeline_name_for_job("retired_pipeline", "  "),
            DEFAULT_PIPELINE_NAME,
            "两者都不可用时的兜底名称"
        );
        assert_eq!(pipeline_name_for_job("", ""), DEFAULT_PIPELINE_NAME);
        assert_eq!(
            pipeline_name_for_job("", "custom_pipe_v2"),
            "custom_pipe_v2",
            "active_pipeline 原样返回，不保证已注册"
        );
    }

    #[test]
    fn job_modes_round_trip_and_only_reuse_compatible_active_jobs() {
        for mode in [JobMode::Translate, JobMode::Analyze, JobMode::Retranslate] {
            assert_eq!(JobMode::parse(mode.as_str()), Some(mode));
            assert_eq!(JobMode::parse(&format!("  {} ", mode.as_str())), Some(mode));
        }
        assert_eq!(JobMode::parse(""), None);
        assert_eq!(JobMode::parse("fast"), None);

        // 普通翻译可以搭整本重译的便车：那本来就在翻译
        assert!(JobMode::Translate.is_satisfied_by(JobMode::Retranslate));
        assert!(JobMode::Translate.is_satisfied_by(JobMode::Translate));
        // 其余组合都会改变或打断对方的工作，不能复用
        assert!(!JobMode::Retranslate.is_satisfied_by(JobMode::Translate));
        assert!(!JobMode::Translate.is_satisfied_by(JobMode::Analyze));
        assert!(!JobMode::Analyze.is_satisfied_by(JobMode::Translate));
        assert!(!JobMode::Analyze.is_satisfied_by(JobMode::Retranslate));
        assert!(!JobMode::Retranslate.is_satisfied_by(JobMode::Analyze));
    }

    #[tokio::test]
    async fn builtin_pipelines_declare_analysis_while_the_default_is_none() {
        struct Bare;
        #[async_trait]
        impl TranslationPipeline for Bare {
            fn name(&self) -> &'static str {
                "bare"
            }
            fn description(&self) -> &'static str {
                "no analysis stage"
            }
            async fn run(&self, _ctx: &PipelineRunContext) -> AppResult<()> {
                Ok(())
            }
        }

        let db = crate::test_support::setup_test_db().await;
        let bare = Bare;
        assert!(!bare.supports_analysis());
        assert!(bare.analysis_terms(&db, "n").await.unwrap().is_empty());
        bare.clear_translation_state(&db, "n").await.unwrap();

        let reg = default_registry();
        assert!(reg.get("bootstrap_qa").unwrap().supports_analysis());
        assert!(reg.get("jsonl_window").unwrap().supports_analysis());
    }
}
