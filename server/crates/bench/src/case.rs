use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 案例级中立关键专名表（独立于流水线内部 `glossary_entries`，保证跨流水线评分公平）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoldenTerm {
    pub source: String,
    #[serde(default)]
    pub acceptable_targets: Vec<String>,
    #[serde(default)]
    pub note: String,
}

fn default_source_language() -> String {
    "Japanese".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchCase {
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 原文语种（如 `"Japanese"` / `"English"`；默认 `"Japanese"`）
    #[serde(default = "default_source_language")]
    pub source_language: String,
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
    /// 中立关键专名表（用于跨流水线硬规则与裁判术语校验）
    #[serde(default)]
    pub golden_terms: Vec<GoldenTerm>,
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

    #[test]
    fn loads_source_language_and_golden_terms_from_shoshimin() {
        let root = bench_root();
        let all_cases = load_all_cases(&root).expect("load all cases");
        for c in &all_cases {
            for term in &c.golden_terms {
                assert!(
                    !term.source.trim().is_empty(),
                    "case '{}' has empty golden_term source",
                    c.name
                );
                assert!(
                    !term.acceptable_targets.is_empty(),
                    "case '{}' golden_term '{}' must define acceptable_targets",
                    c.name,
                    term.source
                );
                assert!(
                    term.acceptable_targets.iter().all(|t| !t.trim().is_empty()),
                    "case '{}' golden_term '{}' has blank acceptable_target",
                    c.name,
                    term.source
                );
            }
        }

        let case = load_case(&root, "shoshimin").expect("load shoshimin");
        assert_eq!(case.source_language, "Japanese");
        assert!(
            case.golden_terms.len() >= 4,
            "shoshimin should define neutral golden_terms"
        );
        assert!(case.golden_terms.iter().any(|t| {
            t.source == "オルカ" && t.acceptable_targets.iter().any(|a| a == "ORCA")
        }));
        assert!(case.golden_terms.iter().any(|t| {
            t.source == "マカロン" && t.acceptable_targets.iter().any(|a| a == "马卡龙")
        }));

        let minimal: BenchCase = toml::from_str(
            r#"
name = "minimal"
title = "Minimal Case"
source_epub = "datasets/minimal.epub"
"#,
        )
        .expect("parse minimal case");
        assert_eq!(minimal.source_language, "Japanese");
        assert!(minimal.golden_terms.is_empty());

        let english_case: BenchCase = toml::from_str(
            r#"
name = "english-sample"
title = "English Sample"
source_language = "English"
source_epub = "datasets/english.epub"

[[golden_terms]]
source = "Hogwarts"
"#,
        )
        .expect("parse english case with minimal golden_term");
        assert_eq!(english_case.source_language, "English");
        assert_eq!(
            english_case.golden_terms,
            vec![GoldenTerm {
                source: "Hogwarts".to_string(),
                acceptable_targets: vec![],
                note: String::new(),
            }]
        );
    }
}
