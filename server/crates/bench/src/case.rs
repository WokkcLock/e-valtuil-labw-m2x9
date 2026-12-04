use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchCase {
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 相对于 `crates/bench/` 的原版 EPUB 路径
    pub source_epub: String,
    /// 可选：相对于 `crates/bench/` 的人工参照译本 EPUB 路径
    #[serde(default)]
    pub reference_epub: Option<String>,
    /// 参照译本前导非正文章节偏移（如 制作信息/简介 占前 2 项则设为 2）
    #[serde(default)]
    pub reference_chapter_offset: usize,
    /// 默认评测章节索引（0-based，跳过未指定章节以节省 Token）
    #[serde(default)]
    pub default_chapters: Vec<usize>,
    #[serde(default)]
    pub style_tags: Vec<String>,
}

impl BenchCase {
    pub fn resolve_source(&self, bench_root: &Path) -> PathBuf {
        bench_root.join(&self.source_epub)
    }

    pub fn resolve_reference(&self, bench_root: &Path) -> Option<PathBuf> {
        self.reference_epub.as_ref().map(|p| bench_root.join(p))
    }
}

/// 定位 `crates/bench/` 根目录（兼容从 `server/` 或 `crates/bench/` 运行）。
pub fn bench_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if manifest_dir.join("cases").is_dir() {
        return manifest_dir;
    }
    PathBuf::from("crates/bench")
}

/// 加载 `cases/*.toml` 中的全部评测案例。
pub fn load_all_cases(root: &Path) -> Result<Vec<BenchCase>> {
    let cases_dir = root.join("cases");
    let mut cases = Vec::new();
    let entries = std::fs::read_dir(&cases_dir)
        .with_context(|| format!("failed to read cases dir: {}", cases_dir.display()))?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("toml") {
            continue;
        }
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let parsed: BenchCase = toml::from_str(&raw)
            .with_context(|| format!("failed to parse {}", path.display()))?;
        cases.push(parsed);
    }
    cases.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(cases)
}

pub fn load_case(root: &Path, name: &str) -> Result<BenchCase> {
    let all = load_all_cases(root)?;
    all.into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| anyhow::anyhow!("benchmark case '{}' not found in {}/cases", name, root.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_bundled_benchmark_cases() {
        let root = bench_root();
        let cases = load_all_cases(&root).expect("load cases");
        assert!(cases.iter().any(|c| c.name == "shoshimin"));
        assert!(cases.iter().any(|c| c.name == "instant-death"));
    }
}
