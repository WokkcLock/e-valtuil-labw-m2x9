use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// 总控配置：`crates/bench/bench.toml`
/// 只需执行 `cargo run -p bench`，自动读取此文件并依次执行 `profiles` 中指定的全部评测配置。
#[derive(Debug, Clone, Deserialize)]
pub struct MasterConfig {
    /// 全局日志过滤规则
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// 可选：全局默认后端配置文件（单个 profile 可单独覆盖）
    #[serde(default)]
    pub backend_config: Option<String>,
    /// 要依次执行的子配置文件路径列表（相对 `crates/bench/` 或绝对路径）
    #[serde(default)]
    pub profiles: Vec<String>,
}

fn default_log_level() -> String {
    "bench=info,translate=info,common=warn".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchMode {
    /// 导入（或复用）DB → Bootstrap → 翻译指定章节
    Live,
    /// 仅跑 Bootstrap 预分析并产出种子库 bench.db + 报告
    BootstrapOnly,
    /// 零 Token：只读已有 SQLite 导出对照报告
    FromDb,
}

impl Default for BenchMode {
    fn default() -> Self {
        Self::Live
    }
}

/// 单个评测任务配置：`crates/bench/profiles/*.toml`
#[derive(Debug, Clone, Deserialize)]
pub struct ProfileConfig {
    /// 关联的小说数据集案例名称（对应 `cases/<case>.toml`）
    pub case: String,
    /// 本次评测标签（留空则自动用子配置文件名 + 时间戳）
    #[serde(default)]
    pub tag: Option<String>,
    /// 要执行的翻译流水线名称（对应 `translate::pipeline` 注册名，默认 `"premium_v1"`）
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
    /// 可选：覆盖全局 backend_config（用于同一本书对比不同模型/温度配置）
    #[serde(default)]
    pub backend_config: Option<String>,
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
    "premium_v1".to_string()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::case::bench_root;

    #[test]
    fn loads_master_and_all_bundled_profiles() {
        let root = bench_root();
        let (master, _) = MasterConfig::load(&root).expect("load bench.toml");
        assert!(!master.profiles.is_empty(), "bench.toml should list at least one profile");

        let profiles_dir = root.join("profiles");
        let mut count = 0;
        for entry in std::fs::read_dir(&profiles_dir).expect("read profiles dir") {
            let p = entry.unwrap().path();
            if p.extension().and_then(|e| e.to_str()) == Some("toml") {
                ProfileConfig::load(&root, p.to_str().unwrap()).expect("parse profile");
                count += 1;
            }
        }
        assert!(count >= 3, "expected at least 3 bundled profiles");
    }
}
