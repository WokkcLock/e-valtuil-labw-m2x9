use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlossaryPair {
    pub term_type: String,
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub prompt_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SectionDiagnostics {
    pub length_ratio: f64,
    pub unbalanced_quotes: bool,
    pub romaji_honorifics: Vec<String>,
    pub kana_leaks: Vec<String>,
    pub glossary_source_leaks: Vec<String>,
    pub glossary_target_misses: Vec<String>,
    pub colloquial_hints: Vec<String>,
}

#[allow(dead_code)]
impl SectionDiagnostics {
    pub fn issue_count(&self) -> usize {
        usize::from(self.unbalanced_quotes)
            + self.romaji_honorifics.len()
            + self.kana_leaks.len()
            + self.glossary_source_leaks.len()
            + self.glossary_target_misses.len()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunMetrics {
    pub total_sections: usize,
    pub translated_sections: usize,
    pub failed_sections: usize,
    pub unbalanced_quote_sections: usize,
    pub romaji_honorific_hits: usize,
    pub kana_leak_hits: usize,
    pub glossary_source_leak_hits: usize,
    pub glossary_target_miss_hits: usize,
    pub colloquial_hint_hits: usize,
    pub avg_length_ratio: f64,
}

const ROMAJI_HONORIFICS: &[&str] = &["-san", "-kun", "-chan", "-sama", "-sensei", "-senpai"];
const COLLOQUIAL_TOKENS: &[&str] = &["啥", "瞅见", "找不着", "干嘛", "拐来", "愣是"];

/// 对单个 section 做零 LLM 成本的自动化质量诊断（面向人工审阅标红）。
pub fn analyze_section(
    source_text: &str,
    translation_text: &str,
    glossary: &[GlossaryPair],
) -> SectionDiagnostics {
    let src_chars = source_text.chars().count();
    let tr_chars = translation_text.chars().count();
    let length_ratio = if src_chars > 0 {
        (tr_chars as f64) / (src_chars as f64)
    } else {
        0.0
    };

    let open_q = translation_text.chars().filter(|&c| c == '「').count();
    let close_q = translation_text.chars().filter(|&c| c == '」').count();
    let unbalanced_quotes = open_q != close_q;

    let lower = translation_text.to_lowercase();
    let romaji_honorifics: Vec<String> = ROMAJI_HONORIFICS
        .iter()
        .filter(|tok| lower.contains(**tok))
        .map(|s| (*s).to_string())
        .collect();

    let kana_leaks = extract_kana_runs(translation_text);

    let mut glossary_source_leaks = Vec::new();
    let mut glossary_target_misses = Vec::new();
    for g in glossary {
        let Some(src) = g.source_term.as_deref() else {
            continue;
        };
        let tgt = g.target_term.as_deref().unwrap_or("");
        if src.chars().count() < 2 || tgt.is_empty() {
            continue;
        }
        if !tgt.contains(src) && translation_text.contains(src) {
            glossary_source_leaks.push(format!("{src} → {tgt}"));
        }
        // 原文出现该词条但译文未出现约定 target_term
        if source_text.contains(src) && !translation_text.contains(tgt) {
            glossary_target_misses.push(format!("{src} (期望: {tgt})"));
        }
    }

    let colloquial_hints: Vec<String> = COLLOQUIAL_TOKENS
        .iter()
        .filter(|tok| translation_text.contains(**tok))
        .map(|s| (*s).to_string())
        .collect();

    SectionDiagnostics {
        length_ratio,
        unbalanced_quotes,
        romaji_honorifics,
        kana_leaks,
        glossary_source_leaks,
        glossary_target_misses,
        colloquial_hints,
    }
}

fn is_kana(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}')
}

/// 提取译文中连续 ≥2 个日文假名的残留片段（去重，最多保留 8 个）。
fn extract_kana_runs(text: &str) -> Vec<String> {
    let mut runs = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if is_kana(c) {
            cur.push(c);
        } else {
            if cur.chars().count() >= 2 && !runs.contains(&cur) {
                runs.push(cur.clone());
                if runs.len() >= 8 {
                    return runs;
                }
            }
            cur.clear();
        }
    }
    if cur.chars().count() >= 2 && !runs.contains(&cur) && runs.len() < 8 {
        runs.push(cur);
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_romaji_kana_quotes_and_glossary_misses() {
        let glossary = vec![GlossaryPair {
            term_type: "term".into(),
            source_term: Some("ティー&マカロンセット".into()),
            target_term: Some("茶饮马卡龙套餐".into()),
            prompt_hint: None,
        }];
        let src = "小佐内さんはティー&マカロンセットを頼んだ。";
        let tr = "「小佐内-san点了马卡龙红茶套餐，还有タバスコ。";
        let diag = analyze_section(src, tr, &glossary);
        assert!(diag.unbalanced_quotes);
        assert_eq!(diag.romaji_honorifics, vec!["-san"]);
        assert_eq!(diag.kana_leaks, vec!["タバスコ"]);
        assert_eq!(diag.glossary_target_misses.len(), 1);
    }
}
