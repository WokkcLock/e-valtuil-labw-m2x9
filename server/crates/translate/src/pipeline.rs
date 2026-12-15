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
//! - **前向**：`contract::load_pending_story_chapters` 取本流水线待翻译章节，
//!   `contract::resolve_chapter_source_doc` + `ChapterTranslationInput::from_doc` 得到块粒度输入。
//! - **后向**：最终译文经 `contract::persist_chapter_translation` 清洗后写入 `chapter_translations`
//!   （主键 `(chapter_id, pipeline_name)`），各流水线的译文互不覆盖；阅读 / 目录 / 进度按流水线取用，
//!   `bench` 按 `translation_doc_json` 的 span 对齐评测。
//! - **私有状态**：中间态只写 `pipeline_states`（`common::pipeline_state::PipelineStateStore`），
//!   不得借用其他流水线的表（`chapter_sections` 归 `bootstrap_qa` 私有）。
//! - **可选（预分析/术语）**：可写入 `novels.source_language`；预分析产物与术语是流水线私有的，
//!   存 `pipeline_states`，通过 [`TranslationPipeline::glossary`] 以 [`GlossaryEditor`] 能力对外暴露。
//! - **任务**：进度走 `contract::report_job_progress`，所处阶段走 `contract::report_job_stage`，
//!   全部结算后调用 `contract::mark_job_done`；任务状态本身只有 queued / running / done / failed / cancelled。
//! - **按任务选流水线**：`worker::run_job` 用 `translation_jobs.pipeline_name` 从注册表解析执行器
//!   （按 [`pipeline_name_for_job`] 统一规则：登记名已注册就用它，否则退默认流水线 [`DEFAULT_PIPELINE_NAME`]；
//!   没有服务级「当前流水线」配置，每个任务都显式登记自己的流水线）。
//!   `POST /tasks` 可选传 `pipeline_name`。
//! - **任务模式**（[`JobMode`]，存 `translation_jobs.mode`）：全局只有 `translate` / `retranslate` 两个值，
//!   其余一律是流水线用 [`TranslationPipeline::actions`] 声明的动作 key（[`JobMode::Action`]），
//!   由 worker 转交给 [`TranslationPipeline::run_action`]。
//!   `translate` 开始前，同一本书上其他没译完的流水线会被清掉译文与进度（产物保留）；
//!   `retranslate` 只针对同一流水线：先清它自己的译文与中间态（[`worker::clear_for_retranslation`]），再整本重跑。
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobMode {
    /// 只译待翻译章节。
    Translate,
    /// 先清掉本流水线这本书已有的译文与中间态，再整本重译。
    Retranslate,
    /// 流水线自己声明的动作（key 见 [`TranslationPipeline::actions`]），由 [`TranslationPipeline::run_action`] 执行。
    Action(String),
}

impl JobMode {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Translate => premium_job_mode::TRANSLATE,
            Self::Retranslate => premium_job_mode::RETRANSLATE,
            Self::Action(key) => key,
        }
    }

    /// 全局的两个模式按名称解析；其余非空字符串都是动作 key。空串视为没有模式。
    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        match value {
            premium_job_mode::TRANSLATE => Some(Self::Translate),
            premium_job_mode::RETRANSLATE => Some(Self::Retranslate),
            "" => None,
            _ => Some(Self::Action(value.to_owned())),
        }
    }

    /// 任务行上登记的模式；老任务行或空值一律按普通翻译。
    pub fn from_stored(mode: &str) -> JobMode {
        JobMode::parse(mode).unwrap_or(JobMode::Translate)
    }

    /// 已有同流水线的活跃任务 `active` 时，本次请求能否直接复用它而不新建任务。
    ///
    /// 正在整本重译的任务也算在翻译；其余模式必须完全一致——清空译文和任何动作都不能搭别的任务的便车。
    pub fn is_satisfied_by(self, active: JobMode) -> bool {
        matches!(
            (&self, &active),
            (Self::Translate, Self::Translate) | (Self::Translate, Self::Retranslate)
        ) || self == active
    }
}

/// 流水线对外声明的一个可单独触发的动作（存 `translation_jobs.mode` 时就是它的 key）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipelineAction {
    /// 写入任务行的模式值；流水线内唯一。
    pub key: &'static str,
    /// 界面显示名。
    pub label: &'static str,
    /// 这个动作做什么、不做什么。
    pub description: &'static str,
}

/// 控制单次流水线运行的范围与可选参数。
#[derive(Debug, Clone)]
pub struct PipelineRunOptions {
    /// true：入口处先把 `failed` section 重置为 `no_translate` 再续跑
    pub retry_failed: bool,
    /// `None` = 翻译全书（生产默认）；`Some(vec)` = 仅翻译指定的 0-based 章节索引（bench 切片快跑）
    pub target_chapters: Option<Vec<usize>>,
    /// 透传给具体流水线的自定义实验参数（由 profile TOML 的 `[pipeline_params]` 转换而来）
    pub params: serde_json::Value,
}

impl Default for PipelineRunOptions {
    fn default() -> Self {
        Self {
            retry_failed: false,
            target_chapters: None,
            params: serde_json::Value::Object(Default::default()),
        }
    }
}

/// 术语表里的一条术语，来源可以是用户手工维护，也可以是流水线自己提取。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlossaryTerm {
    /// 用户条目的稳定 id；流水线提取的条目为空串。
    pub id: String,
    pub source: String,
    pub target: String,
    /// 影响译法或身份的补充说明。
    pub note: Option<String>,
    /// `"user"` 或 `"pipeline"`。
    pub origin: String,
}

/// 新增 / 编辑一条术语时的输入。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GlossaryTermInput {
    /// `Some` = 编辑这一条；`None` = 新增（或按相同原文覆盖）。
    pub id: Option<String>,
    pub source: String,
    pub target: String,
    pub note: Option<String>,
}

/// 流水线的术语表能力：界面通过它读写某本书在某条流水线下的术语。
///
/// 由 [`TranslationPipeline::glossary`] 交出；没有术语能力的流水线返回 `None`。
#[async_trait]
pub trait GlossaryEditor: Send + Sync {
    /// 术语能否被用户编辑；只读的流水线（如 `bootstrap_qa`，术语来自预分析产物）返回 false。
    fn editable(&self) -> bool {
        true
    }

    /// 列出全部术语（用户条目在前还是流水线条目在前由实现决定，界面按 `origin` 区分）。
    async fn list(&self, db: &DatabaseConnection, novel_id: &str) -> AppResult<Vec<GlossaryTerm>>;

    /// 新增或编辑一条用户术语，返回落库后的条目。
    async fn upsert(
        &self,
        db: &DatabaseConnection,
        novel_id: &str,
        input: GlossaryTermInput,
    ) -> AppResult<GlossaryTerm>;

    /// 按 id 删除一条用户术语。
    async fn delete(&self, db: &DatabaseConnection, novel_id: &str, term_id: &str) -> AppResult<()>;
}

/// 术语的来源：用户手工维护。
pub const GLOSSARY_ORIGIN_USER: &str = "user";
/// 术语的来源：流水线提取。
pub const GLOSSARY_ORIGIN_PIPELINE: &str = "pipeline";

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

    /// 流水线允许单独触发的动作（如只跑预分析、只提取术语）；默认没有。
    fn actions(&self) -> Vec<PipelineAction> {
        Vec::new()
    }

    /// 执行 [`Self::actions`] 里的一个动作。接口层会先校验 key，这里是兜底：未声明的动作一律 BadRequest。
    async fn run_action(&self, _ctx: &PipelineRunContext, key: &str) -> AppResult<()> {
        Err(common::error::AppError::BadRequest(format!(
            "unknown_action: {key}"
        )))
    }

    /// 流水线的术语表能力；没有术语的流水线返回 `None`。
    fn glossary(&self) -> Option<&dyn GlossaryEditor> {
        None
    }

    /// 清掉某本书在本流水线里的翻译中间态，让它可以被整本重译；预分析产物（术语等）应保留。
    ///
    /// 本流水线的译文行（`chapter_translations`）由 [`crate::worker::clear_for_retranslation`] 负责，这里只管私有状态。默认不动。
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

    /// 已注册流水线 `name` 声明的动作；未注册视为没有动作。
    pub fn actions(&self, name: &str) -> Vec<PipelineAction> {
        self.pipelines
            .get(name)
            .map(|pipeline| pipeline.actions())
            .unwrap_or_default()
    }

    /// 已注册流水线 `name` 的术语表能力；未注册或没有术语能力时为 `None`。
    pub fn glossary_editor(&self, name: &str) -> Option<&dyn GlossaryEditor> {
        self.pipelines.get(name).and_then(|pipeline| pipeline.glossary())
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

/// 配置里没有已注册流水线时的兜底名称。
pub const DEFAULT_PIPELINE_NAME: &str = "bootstrap_qa";

/// 一个已登记的任务实际会由哪条流水线执行：登记的名称已注册就用它，否则（空名 / 已下线的名称）
/// 退到 [`DEFAULT_PIPELINE_NAME`]，兼容早期没有 `pipeline_name` 列的任务行。只给出名称，不保证它已注册。
pub fn pipeline_name_for_job(stored_pipeline_name: &str) -> String {
    let stored = stored_pipeline_name.trim();
    if !stored.is_empty() && is_registered(stored) {
        return stored.to_owned();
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
    fn registry_exposes_actions_and_glossary_per_pipeline() {
        let reg = default_registry();
        assert_eq!(
            reg.actions("bootstrap_qa").iter().map(|a| a.key).collect::<Vec<_>>(),
            vec!["bootstrap"]
        );
        assert_eq!(
            reg.actions("jsonl_window").iter().map(|a| a.key).collect::<Vec<_>>(),
            vec!["glossary"]
        );
        assert!(reg.actions("nonexistent_pipeline").is_empty());

        assert!(reg.glossary_editor("bootstrap_qa").is_some());
        assert!(reg.glossary_editor("jsonl_window").is_some());
        assert!(reg.glossary_editor("nonexistent_pipeline").is_none());
    }

    #[test]
    fn pipeline_name_for_job_prefers_registered_name_then_default() {
        assert_eq!(
            pipeline_name_for_job(" jsonl_window "),
            "jsonl_window"
        );
        assert_eq!(
            pipeline_name_for_job("retired_pipeline"),
            DEFAULT_PIPELINE_NAME,
            "登记名未注册时退默认流水线"
        );
        assert_eq!(
            pipeline_name_for_job("  "),
            DEFAULT_PIPELINE_NAME,
            "空白登记名退默认流水线"
        );
        assert_eq!(pipeline_name_for_job(""), DEFAULT_PIPELINE_NAME);
    }

    #[tokio::test]
    async fn a_pipeline_without_actions_rejects_every_action_key() {
        struct Bare;
        #[async_trait]
        impl TranslationPipeline for Bare {
            fn name(&self) -> &'static str {
                "bare"
            }
            fn description(&self) -> &'static str {
                "no actions"
            }
            async fn run(&self, _ctx: &PipelineRunContext) -> AppResult<()> {
                Ok(())
            }
        }

        let bare = Bare;
        assert!(bare.actions().is_empty());
        assert!(bare.glossary().is_none());

        let db = crate::test_support::setup_test_db().await;
        let (llm, config) = crate::test_support::dummy_llm_and_config();
        let ctx = PipelineRunContext {
            db,
            config,
            llm: LlmSlots::uniform(llm),
            novel_id: "n".into(),
            job_id: "j".into(),
            options: PipelineRunOptions::default(),
            cancel: CancellationToken::new(),
        };
        let err = bare.run_action(&ctx, "bootstrap").await.unwrap_err();
        assert!(matches!(err, common::error::AppError::BadRequest(ref m) if m == "unknown_action: bootstrap"));
    }

    #[test]
    fn job_modes_round_trip_and_only_reuse_compatible_active_jobs() {
        for mode in [JobMode::Translate, JobMode::Retranslate] {
            assert_eq!(JobMode::parse(mode.as_str()), Some(mode.clone()));
            assert_eq!(
                JobMode::parse(&format!("  {} ", mode.as_str())),
                Some(mode)
            );
        }
        assert_eq!(JobMode::parse(""), None);
        assert_eq!(JobMode::parse("  "), None);
        assert_eq!(JobMode::parse("fast"), Some(JobMode::Action("fast".into())));

        // 普通翻译可以搭整本重译的便车：那本来就在翻译
        assert!(JobMode::Translate.is_satisfied_by(JobMode::Retranslate));
        assert!(JobMode::Translate.is_satisfied_by(JobMode::Translate));
        // 其余组合都会改变或打断对方的工作，不能复用
        assert!(!JobMode::Retranslate.is_satisfied_by(JobMode::Translate));
        assert!(JobMode::Retranslate.is_satisfied_by(JobMode::Retranslate));
        assert!(JobMode::Action("x".into()).is_satisfied_by(JobMode::Action("x".into())));
        assert!(!JobMode::Action("x".into()).is_satisfied_by(JobMode::Action("y".into())));
        assert!(!JobMode::Action("x".into()).is_satisfied_by(JobMode::Translate));
        assert!(!JobMode::Translate.is_satisfied_by(JobMode::Action("x".into())));
    }
}
