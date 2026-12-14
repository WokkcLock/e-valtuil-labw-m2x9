use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

use crate::judge::DEFAULT_JUDGE_VERSION;

/// 裁判配置段（`bench.toml` 中的 `[judge]`）。
/// 强烈建议使用与翻译模型**不同家族（异构）**的模型，且 `temperature = 0.0`。
#[derive(Debug, Clone, Deserialize)]
pub struct JudgeConfig {
    /// 是否启用 LLM 量化裁判（默认 false，0 额外 Token；开启后计算 MQM 5 维分与可选盲测胜率）
    #[serde(default)]
    pub enabled: bool,
    /// 裁判使用的 provider 名称（来自 `llm_config` 的 `[providers.*]`）
    #[serde(default)]
    pub provider: Option<String>,
    /// 裁判使用的具体模型 ID（留空则用该 provider 的 `default_model`）
    #[serde(default)]
    pub model: Option<String>,
    /// 裁判采样温度（默认 0.0 保证评分稳定复现）
    #[serde(default)]
    pub temperature: f32,
    /// 冻结的裁判 Prompt 版本标签，写入 `summary.json` 避免跨版本混比
    #[serde(default = "default_judge_version")]
    pub judge_version: String,
    /// 每个 profile 最多评审的对齐单元数（0 = 不限制，评测全部；日常快跑可设如 6）
    #[serde(default)]
    pub max_units: usize,
    /// 若 profile 配置了 `compare`，是否额外跑位置交换 Pairwise 盲测算胜率（默认 false）
    #[serde(default)]
    pub pairwise_enabled: bool,
    /// 裁判单元级并发信号量上限（默认 3）
    #[serde(default = "default_judge_concurrency")]
    pub concurrency: usize,
    /// 是否启用按输入内容 SHA-256 键控的裁判单元缓存（默认 true）
    #[serde(default = "default_cache_enabled")]
    pub cache_enabled: bool,
    /// 当案例具备人工参照译本时，是否额外执行「候选译文 vs 人工参照」位置交换盲测（默认 false）
    #[serde(default)]
    pub pairwise_vs_reference: bool,
}

fn default_judge_version() -> String {
    DEFAULT_JUDGE_VERSION.to_string()
}

fn default_judge_concurrency() -> usize {
    3
}

fn default_cache_enabled() -> bool {
    true
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: None,
            model: None,
            temperature: 0.0,
            judge_version: default_judge_version(),
            max_units: 0,
            pairwise_enabled: false,
            concurrency: default_judge_concurrency(),
            cache_enabled: default_cache_enabled(),
            pairwise_vs_reference: false,
        }
    }
}

/// 总控配置：`crates/bench/bench.toml`
/// 只需执行 `cargo run -p bench`，自动读取此文件并依次执行 `profiles` 中指定的全部评测配置。
#[derive(Debug, Clone, Deserialize)]
pub struct MasterConfig {
    /// 全局日志过滤规则
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// 模型池配置文件路径（相对 `crates/bench/` 或绝对路径）。
    /// 留空时自动按顺序查找：`crates/bench/llm.toml` → `../../backend-config.toml`。
    #[serde(default)]
    pub llm_config: Option<String>,
    /// 量化裁判配置
    #[serde(default)]
    pub judge: JudgeConfig,
    /// 要依次执行的子配置文件路径列表（相对 `crates/bench/` 或绝对路径）
    #[serde(default)]
    pub profiles: Vec<String>,
}

fn default_log_level() -> String {
    "bench=info,translate=info,common=warn".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchMode {
    /// 导入（或复用）DB → 执行流水线翻译指定章节
    #[default]
    Live,
    /// 仅跑预分析（Bootstrap）阶段并产出种子库 bench.db + 报告
    BootstrapOnly,
    /// 零翻译 Token：只读已有 SQLite 导出对照报告（若 `[judge].enabled = true` 仍可对其进行量化打分）
    FromDb,
}

/// 单个评测任务配置：`crates/bench/profiles/*.toml`
#[derive(Debug, Clone, Deserialize)]
pub struct ProfileConfig {
    /// 关联的小说数据集案例名称（对应 `cases/<case>.toml`）
    pub case: String,
    /// 本次评测标签（留空则自动用子配置文件名）
    #[serde(default)]
    pub tag: Option<String>,
    /// 要执行的翻译流水线名称（对应 `translate::pipeline` 注册名，默认 `"bootstrap_qa"`）
    #[serde(default = "default_pipeline")]
    pub pipeline: String,
    /// 透传给该流水线的自定义实验超参（`[pipeline_params]` 表）
    #[serde(default = "default_pipeline_params")]
    pub pipeline_params: toml::Value,
    /// 运行模式：live / bootstrap_only / from_db
    #[serde(default)]
    pub mode: BenchMode,
    /// 要评测的章节索引（0-based）；留空时 live 用 case.default_chapters，from_db 导出全部章节
    #[serde(default)]
    pub chapters: Vec<usize>,
    /// 可选：覆盖全局模型池文件（默认继承 `bench.toml` 的 `llm_config`）
    #[serde(default)]
    pub llm_config: Option<String>,
    /// 可选：从模型池中按名选择翻译 Provider（留空则用模型池的 `[llm].active_provider`）
    #[serde(default)]
    pub provider: Option<String>,
    /// 可选：从选定 Provider 中覆盖翻译 Model ID（留空则用该 Provider 的 `default_model`）
    #[serde(default)]
    pub model: Option<String>,
    /// 可选：复用已有 bench.db（会复制副本，不改动原库）
    #[serde(default)]
    pub reuse_db: Option<String>,
    /// 配合 reuse_db：true 时保留 Bootstrap 成果，仅清空目标章节的旧译文重翻
    #[serde(default)]
    pub reset_target_chapters: bool,
    /// mode = "from_db" 时读取的已有 SQLite 路径
    #[serde(default)]
    pub from_db: Option<String>,
    /// 可选：对比历史运行目录（或其 summary.json）
    #[serde(default)]
    pub compare: Option<String>,
}

fn default_pipeline() -> String {
    "bootstrap_qa".to_string()
}

fn default_pipeline_params() -> toml::Value {
    toml::Value::Table(Default::default())
}

impl ProfileConfig {
    pub fn pipeline_params_json(&self) -> serde_json::Value {
        serde_json::to_value(&self.pipeline_params)
            .unwrap_or_else(|_| serde_json::Value::Object(Default::default()))
    }
}

impl MasterConfig {
    pub fn load(bench_root: &Path) -> Result<(Self, PathBuf)> {
        let path = bench_root.join("bench.toml");
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read master config: {}", path.display()))?;
        let cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("failed to parse master config: {}", path.display()))?;
        Ok((cfg, path))
    }
}

impl ProfileConfig {
    pub fn load(bench_root: &Path, raw_path: &str) -> Result<(Self, PathBuf)> {
        let path = resolve_path(bench_root, raw_path);
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read profile config: {}", path.display()))?;
        let cfg: Self = toml::from_str(&raw)
            .with_context(|| format!("failed to parse profile config: {}", path.display()))?;
        Ok((cfg, path))
    }
}

/// 将配置里的相对路径统一按 `crates/bench/` 目录解析，绝对路径原样保留。
pub fn resolve_path(bench_root: &Path, raw: &str) -> PathBuf {
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        p
    } else {
        bench_root.join(p)
    }
}

/// 解析模型池文件：显式路径 → `crates/bench/llm.toml` → `server/backend-config.toml`。
pub fn resolve_llm_config_path(bench_root: &Path, explicit: Option<&str>) -> Result<PathBuf> {
    if let Some(p) = explicit.filter(|s| !s.trim().is_empty()) {
        let resolved = resolve_path(bench_root, p);
        if resolved.exists() {
            return Ok(resolved);
        }
        anyhow::bail!("specified llm_config not found: {}", resolved.display());
    }
    let bench_llm = bench_root.join("llm.toml");
    if bench_llm.exists() {
        return Ok(bench_llm);
    }
    let fallback = bench_root.join("../../backend-config.toml");
    if fallback.exists() {
        return Ok(fallback);
    }
    anyhow::bail!(
        "no LLM config found (create crates/bench/llm.toml from llm.example.toml, or ensure server/backend-config.toml exists)"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::case::bench_root;
    use common::config::LlmConfig;

    #[test]
    fn loads_master_all_profiles_and_llm_example() {
        let root = bench_root();
        let (master, _) = MasterConfig::load(&root).expect("load bench.toml");
        assert!(!master.profiles.is_empty(), "bench.toml should list at least one profile");

        // 校验 llm.example.toml 可以被 LlmConfig 正常解析
        let llm_ex = LlmConfig::from_path(&root.join("llm.example.toml"))
            .expect("parse llm.example.toml");
        assert!(llm_ex.providers.contains_key("ark_agent_plan"));
        assert!(llm_ex.providers.contains_key("deepseek"));
        assert!(llm_ex.providers.contains_key("ark"));
        let oc = llm_ex.providers.get("opencode_go").expect("opencode_go provider");
        assert_eq!(
            oc.headers.get("x-opencode-session").map(String::as_str),
            Some("{{session_id}}")
        );

        let profiles_dir = root.join("profiles");
        let mut count = 0;
        for entry in std::fs::read_dir(&profiles_dir).expect("read profiles dir") {
            let p = entry.unwrap().path();
            if p.extension().and_then(|e| e.to_str()) == Some("toml") {
                let (prof, _) =
                    ProfileConfig::load(&root, p.to_str().unwrap()).expect("parse profile");
                assert!(!prof.pipeline.is_empty());
                count += 1;
            }
        }
        assert!(count >= 4, "expected bundled profiles + example.toml");
    }

    /// 自带的 profile 必须指向已注册的流水线，`[pipeline_params]` 也必须是该流水线认得的键。
    #[test]
    fn bundled_profiles_name_registered_pipelines_and_ship_valid_params() {
        let root = bench_root();
        let registry = translate::pipeline::default_registry();
        let mut seen_jsonl_window = false;
        for entry in std::fs::read_dir(root.join("profiles")).expect("read profiles dir") {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let (profile, _) =
                ProfileConfig::load(&root, path.to_str().unwrap()).expect("parse profile");
            assert!(
                registry.contains(&profile.pipeline),
                "{} names an unregistered pipeline {:?}",
                path.display(),
                profile.pipeline
            );
            if profile.pipeline == "jsonl_window" {
                let params =
                    translate::pipelines::jsonl_window::params::JsonlWindowParams::from_value(
                        &profile.pipeline_params_json(),
                    )
                    .unwrap_or_else(|err| {
                        panic!(
                            "{} has [pipeline_params] rejected by jsonl_window: {err:?}",
                            path.display()
                        )
                    });
                seen_jsonl_window = true;
                let _ = params;
            }
        }
        assert!(
            seen_jsonl_window,
            "a jsonl_window example profile should ship"
        );
    }

    #[test]
    fn judge_config_defaults_concurrency_cache_and_ref_pairwise() {
        let cfg = JudgeConfig::default();
        assert_eq!(cfg.concurrency, 3);
        assert!(cfg.cache_enabled);
        assert!(!cfg.pairwise_vs_reference);

        let partial: JudgeConfig = toml::from_str(
            r#"
enabled = true
max_units = 4
"#,
        )
        .expect("parse partial judge config");
        assert!(partial.enabled);
        assert_eq!(partial.max_units, 4);
        assert_eq!(partial.concurrency, 3);
        assert!(partial.cache_enabled);
        assert!(!partial.pairwise_vs_reference);

        let overridden: JudgeConfig = toml::from_str(
            r#"
concurrency = 6
cache_enabled = false
pairwise_vs_reference = true
"#,
        )
        .expect("parse overridden judge config");
        assert_eq!(overridden.concurrency, 6);
        assert!(!overridden.cache_enabled);
        assert!(overridden.pairwise_vs_reference);
    }
}
