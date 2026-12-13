use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::case::GoldenTerm;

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
    #[serde(default)]
    pub unbalanced_punctuation: Vec<String>,
    #[serde(default)]
    pub copy_suspect: bool,
    #[serde(default)]
    pub repeat_suspect: bool,
    pub romaji_honorifics: Vec<String>,
    pub kana_leaks: Vec<String>,
    pub glossary_source_leaks: Vec<String>,
    pub glossary_target_misses: Vec<String>,
    pub colloquial_hints: Vec<String>,
}

#[allow(dead_code)]
impl SectionDiagnostics {
    pub fn issue_count(&self) -> usize {
        self.unbalanced_punctuation
            .len()
            .max(usize::from(self.unbalanced_quotes))
            + usize::from(self.copy_suspect)
            + usize::from(self.repeat_suspect)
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
    #[serde(default)]
    pub total_source_chars: usize,
    #[serde(default)]
    pub missing_source_chars: usize,
    pub unbalanced_quote_sections: usize,
    #[serde(default)]
    pub unbalanced_punct_hits: usize,
    #[serde(default)]
    pub copy_suspect_sections: usize,
    #[serde(default)]
    pub repeat_suspect_sections: usize,
    pub romaji_honorific_hits: usize,
    pub kana_leak_hits: usize,
    pub glossary_source_leak_hits: usize,
    pub glossary_target_miss_hits: usize,
    pub colloquial_hint_hits: usize,
    pub avg_length_ratio: f64,
    /// 第 1 层确定性硬规则分（0..100，0 LLM 成本，100% 稳定可复现）
    #[serde(default)]
    pub hard_score: f64,
}

impl RunMetrics {
    /// 基于漏翻原文字符占比 + 每千字原文质量扣分计算 0..100 确定性基础分（跨任意切块粒度公平）。
    pub fn compute_hard_score(&mut self) {
        if self.total_sections == 0 && self.total_source_chars == 0 {
            self.hard_score = 0.0;
            return;
        }
        let missing_penalty = if self.total_source_chars > 0 {
            if self.missing_source_chars > 0 {
                ((self.missing_source_chars as f64) / (self.total_source_chars as f64))
                    * 100.0
                    * 1.5
            } else {
                0.0
            }
        } else if self.failed_sections > 0 && self.total_sections > 0 {
            ((self.failed_sections as f64) / (self.total_sections as f64)) * 100.0 * 1.5
        } else {
            0.0
        };
        let per_1k = if self.total_source_chars > 0 {
            (self.total_source_chars as f64 / 1000.0).max(1.0)
        } else {
            (self.total_sections as f64 / 10.0).max(1.0)
        };
        let punct_hits = self
            .unbalanced_punct_hits
            .max(self.unbalanced_quote_sections);
        let defect_raw = self.romaji_honorific_hits as f64 * 3.0
            + self.kana_leak_hits as f64 * 2.5
            + self.glossary_source_leak_hits as f64 * 3.0
            + self.glossary_target_miss_hits as f64 * 1.2
            + punct_hits as f64 * 1.5
            + self.copy_suspect_sections as f64 * 4.0
            + self.repeat_suspect_sections as f64 * 5.0
            + self.colloquial_hint_hits as f64 * 0.4;
        let defect_penalty = defect_raw / per_1k;
        self.hard_score = (100.0 - missing_penalty - defect_penalty).clamp(0.0, 100.0);
    }
}

const PAIRED_PUNCTUATION: &[(char, char, &str); 6] = &[
    ('「', '」', "「」"),
    ('『', '』', "『』"),
    ('“', '”', "“”"),
    ('（', '）', "（）"),
    ('(', ')', "()"),
    ('【', '】', "【】"),
];
const ROMAJI_HONORIFICS: &[&str] = &["-san", "-kun", "-chan", "-sama", "-sensei", "-senpai"];
const COLLOQUIAL_TOKENS: &[&str] = &["啥", "瞅见", "找不着", "干嘛", "拐来", "愣是"];

pub fn is_japanese_source(source_language: &str) -> bool {
    let norm = source_language.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "ja" | "jp" | "jpn" | "japanese")
        || norm.starts_with("ja-")
        || norm.starts_with("ja_")
}

/// 对单个 section 做零 LLM 成本的自动化质量诊断（面向人工审阅标红与跨流水线公平硬规则打分）。
pub fn analyze_section(
    source_text: &str,
    translation_text: &str,
    golden_terms: &[GoldenTerm],
    source_language: &str,
) -> SectionDiagnostics {
    if translation_text.trim().is_empty() {
        return SectionDiagnostics::default();
    }

    let src_chars = source_text.chars().count();
    let tr_chars = translation_text.chars().count();
    let length_ratio = if src_chars > 0 {
        (tr_chars as f64) / (src_chars as f64)
    } else {
        0.0
    };

    let mut open_counts = [0usize; 6];
    let mut close_counts = [0usize; 6];
    for c in translation_text.chars() {
        match c {
            '「' => open_counts[0] += 1,
            '」' => close_counts[0] += 1,
            '『' => open_counts[1] += 1,
            '』' => close_counts[1] += 1,
            '“' => open_counts[2] += 1,
            '”' => close_counts[2] += 1,
            '（' => open_counts[3] += 1,
            '）' => close_counts[3] += 1,
            '(' => open_counts[4] += 1,
            ')' => close_counts[4] += 1,
            '【' => open_counts[5] += 1,
            '】' => close_counts[5] += 1,
            _ => {}
        }
    }
    let mut unbalanced_punctuation = Vec::new();
    let mut unbalanced_quotes = false;
    for (idx, &(open, _, label)) in PAIRED_PUNCTUATION.iter().enumerate() {
        if open_counts[idx] != close_counts[idx] {
            unbalanced_punctuation.push(label.to_string());
            if open == '「' || open == '“' {
                unbalanced_quotes = true;
            }
        }
    }

    let is_ja = is_japanese_source(source_language);

    let copy_suspect = detect_copy_suspect(source_text, translation_text, is_ja);
    let repeat_suspect = detect_degenerate_repetition(translation_text);

    let romaji_honorifics: Vec<String> = if is_ja {
        let lower = translation_text.to_lowercase();
        ROMAJI_HONORIFICS
            .iter()
            .filter(|tok| lower.contains(**tok))
            .map(|s| (*s).to_string())
            .collect()
    } else {
        Vec::new()
    };

    let kana_leaks = if is_ja {
        extract_kana_runs(translation_text)
    } else {
        Vec::new()
    };

    let mut glossary_source_leaks = Vec::new();
    let mut glossary_target_misses = Vec::new();
    for term in golden_terms {
        let src = term.source.trim();
        if src.is_empty() || src.chars().count() < 2 {
            continue;
        }
        let targets: Vec<&str> = term
            .acceptable_targets
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .collect();
        if targets.is_empty() {
            continue;
        }
        if !targets.iter().any(|t| t.contains(src)) && translation_text.contains(src) {
            glossary_source_leaks.push(format!("{src} → {}", targets.join("/")));
        }
        if source_text.contains(src) && !targets.iter().any(|t| translation_text.contains(*t)) {
            glossary_target_misses.push(format!("{src} (期望: {})", targets.join("/")));
        }
    }

    let colloquial_hints: Vec<String> = if is_ja {
        COLLOQUIAL_TOKENS
            .iter()
            .filter(|tok| translation_text.contains(**tok))
            .map(|s| (*s).to_string())
            .collect()
    } else {
        Vec::new()
    };

    SectionDiagnostics {
        length_ratio,
        unbalanced_quotes,
        unbalanced_punctuation,
        copy_suspect,
        repeat_suspect,
        romaji_honorifics,
        kana_leaks,
        glossary_source_leaks,
        glossary_target_misses,
        colloquial_hints,
    }
}

fn detect_copy_suspect(source_text: &str, translation_text: &str, is_ja: bool) -> bool {
    let mut src_freq: HashMap<char, usize> = HashMap::new();
    let mut src_len = 0usize;
    let mut alnum_src = 0usize;
    for c in source_text.chars().filter(|c| !c.is_whitespace()) {
        src_len += 1;
        if c.is_alphanumeric() {
            alnum_src += 1;
        }
        *src_freq.entry(c).or_insert(0) += 1;
    }
    if src_len < 20 || alnum_src < 10 {
        return false;
    }

    let mut tr_len = 0usize;
    let mut overlap = 0usize;
    let mut alnum_overlap = 0usize;
    let mut kana_overlap = 0usize;
    for c in translation_text.chars().filter(|c| !c.is_whitespace()) {
        tr_len += 1;
        if let Some(cnt) = src_freq.get_mut(&c)
            && *cnt > 0
        {
            *cnt -= 1;
            overlap += 1;
            if c.is_alphanumeric() {
                alnum_overlap += 1;
            }
            if is_kana(c) {
                kana_overlap += 1;
            }
        }
    }
    if tr_len == 0 || alnum_overlap < 10 {
        return false;
    }

    let similarity = (2.0 * overlap as f64) / ((src_len + tr_len) as f64);
    if similarity < 0.85 {
        return false;
    }
    if is_ja {
        kana_overlap > 0 || overlap >= 30
    } else {
        true
    }
}

fn detect_degenerate_repetition(translation_text: &str) -> bool {
    let chars: Vec<char> = translation_text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if chars.len() < 32 {
        return false;
    }
    for pat_len in 8..=64 {
        let need = pat_len * 4;
        if chars.len() < need {
            break;
        }
        for i in 0..=(chars.len() - need) {
            let pat = &chars[i..i + pat_len];
            if &chars[i + pat_len..i + 2 * pat_len] == pat
                && &chars[i + 2 * pat_len..i + 3 * pat_len] == pat
                && &chars[i + 3 * pat_len..i + 4 * pat_len] == pat
                && pat.iter().any(|c| c.is_alphanumeric())
            {
                return true;
            }
        }
    }
    false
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
    use crate::case::GoldenTerm;

    #[test]
    fn detects_romaji_kana_quotes_and_glossary_misses() {
        let golden_terms = vec![GoldenTerm {
            source: "ティー&マカロンセット".into(),
            acceptable_targets: vec!["茶饮马卡龙套餐".into()],
            note: String::new(),
        }];
        let src = "小佐内さんはティー&マカロンセットを頼んだ。";
        let tr = "「小佐内-san点了马卡龙红茶套餐，还有タバスコ。";
        let diag = analyze_section(src, tr, &golden_terms, "Japanese");
        assert!(diag.unbalanced_quotes);
        assert_eq!(diag.unbalanced_punctuation, vec!["「」"]);
        assert_eq!(diag.romaji_honorifics, vec!["-san"]);
        assert_eq!(diag.kana_leaks, vec!["タバスコ"]);
        assert_eq!(diag.glossary_target_misses.len(), 1);
    }

    #[test]
    fn hard_score_is_invariant_across_section_granularity() {
        let mut coarse = RunMetrics {
            total_sections: 100,
            translated_sections: 100,
            total_source_chars: 10_000,
            kana_leak_hits: 2,
            unbalanced_punct_hits: 1,
            ..Default::default()
        };
        let mut fine = RunMetrics {
            total_sections: 500,
            translated_sections: 500,
            total_source_chars: 10_000,
            kana_leak_hits: 2,
            unbalanced_punct_hits: 1,
            ..Default::default()
        };
        coarse.compute_hard_score();
        fine.compute_hard_score();

        assert!(
            (coarse.hard_score - fine.hard_score).abs() < 1e-9,
            "hard_score must be invariant across section granularity: coarse={} fine={}",
            coarse.hard_score,
            fine.hard_score
        );
        // defect_raw = 2 * 2.5 + 1 * 1.5 = 6.5; per_1k = 10.0; score = 100 - 0.65 = 99.35
        assert!((coarse.hard_score - 99.35).abs() < 1e-9);
    }

    #[test]
    fn missing_source_chars_penalizes_by_char_ratio_not_section_count() {
        let mut one_big_fail = RunMetrics {
            total_sections: 10,
            translated_sections: 9,
            failed_sections: 1,
            total_source_chars: 10_000,
            missing_source_chars: 1_000,
            ..Default::default()
        };
        let mut many_small_fails = RunMetrics {
            total_sections: 200,
            translated_sections: 180,
            failed_sections: 20,
            total_source_chars: 10_000,
            missing_source_chars: 1_000,
            ..Default::default()
        };
        one_big_fail.compute_hard_score();
        many_small_fails.compute_hard_score();

        assert!(
            (one_big_fail.hard_score - 85.0).abs() < 1e-9,
            "10% missing chars must penalize -15.0, got {}",
            one_big_fail.hard_score
        );
        assert!(
            (many_small_fails.hard_score - 85.0).abs() < 1e-9,
            "10% missing chars across 20 sections must also penalize -15.0, got {}",
            many_small_fails.hard_score
        );

        // Legacy fallback when total_source_chars / missing_source_chars are absent
        let mut legacy = RunMetrics {
            total_sections: 10,
            translated_sections: 9,
            failed_sections: 1,
            ..Default::default()
        };
        legacy.compute_hard_score();
        assert!((legacy.hard_score - 85.0).abs() < 1e-9);

        // Legacy summary.json without new fields deserializes cleanly via #[serde(default)]
        let legacy_metrics: RunMetrics = serde_json::from_str(
            r#"{
                "total_sections": 10,
                "translated_sections": 9,
                "failed_sections": 1,
                "unbalanced_quote_sections": 0,
                "romaji_honorific_hits": 0,
                "kana_leak_hits": 0,
                "glossary_source_leak_hits": 0,
                "glossary_target_miss_hits": 0,
                "colloquial_hint_hits": 0,
                "avg_length_ratio": 1.0
            }"#,
        )
        .expect("deserialize legacy RunMetrics");
        assert_eq!(legacy_metrics.total_source_chars, 0);
        assert_eq!(legacy_metrics.missing_source_chars, 0);

        let legacy_diag: SectionDiagnostics = serde_json::from_str(
            r#"{
                "length_ratio": 1.0,
                "unbalanced_quotes": true,
                "romaji_honorifics": [],
                "kana_leaks": [],
                "glossary_source_leaks": [],
                "glossary_target_misses": [],
                "colloquial_hints": []
            }"#,
        )
        .expect("deserialize legacy SectionDiagnostics");
        assert!(legacy_diag.unbalanced_punctuation.is_empty());
        assert!(!legacy_diag.copy_suspect);
        assert!(!legacy_diag.repeat_suspect);
        assert_eq!(legacy_diag.issue_count(), 1);
    }

    #[test]
    fn detects_all_paired_punctuation_copy_and_degenerate_repetition() {
        // 1. Paired punctuation across all 6 pairs
        let diag_punct = analyze_section(
            "原文",
            "“未闭合（括号【方括号(半角『双直角",
            &[],
            "Japanese",
        );
        assert!(diag_punct.unbalanced_quotes);
        assert_eq!(
            diag_punct.unbalanced_punctuation,
            vec!["『』", "“”", "（）", "()", "【】"]
        );

        let diag_balanced = analyze_section(
            "原文",
            "「对话」『内引』“双引”（全角）(半角)【方框】",
            &[],
            "Japanese",
        );
        assert!(!diag_balanced.unbalanced_quotes);
        assert!(diag_balanced.unbalanced_punctuation.is_empty());

        // 2. Untranslated Japanese copy (>= 20 non-ws chars with kana)
        let ja_src = "小佐内さんは静かに紅茶を飲みながら窓の外を眺めていた。";
        let diag_copy = analyze_section(ja_src, ja_src, &[], "Japanese");
        assert!(diag_copy.copy_suspect);
        assert!(diag_copy.issue_count() >= 1);

        // Short pure-kanji heading must NOT false-fire copy_suspect
        let short_kanji = "第一章 春期限定草莓塔事件";
        let diag_short = analyze_section(short_kanji, short_kanji, &[], "Japanese");
        assert!(!diag_short.copy_suspect);

        // 22-char pure-kanji without kana (< 30 overlap) must NOT false-fire for Japanese
        let medium_kanji = "一二三四五六七八九十百千万亿甲乙丙丁戊己庚辛";
        let diag_med_kanji = analyze_section(medium_kanji, medium_kanji, &[], "Japanese");
        assert!(!diag_med_kanji.copy_suspect);

        // Empty translation must NOT trigger copy_suspect
        let diag_empty = analyze_section(ja_src, "", &[], "Japanese");
        assert!(!diag_empty.copy_suspect);

        // 3. Degenerate repetition: >= 4 consecutive repeats of >= 8 non-ws chars
        let repeated = "这句话一直在重复。\n".repeat(4);
        let diag_rep = analyze_section("普通の文です。", &repeated, &[], "Japanese");
        assert!(diag_rep.repeat_suspect);
        assert!(diag_rep.issue_count() >= 1);

        let repeated_3x = "这句话一直在重复。".repeat(3);
        let diag_rep3 = analyze_section("普通の文です。", &repeated_3x, &[], "Japanese");
        assert!(!diag_rep3.repeat_suspect);
    }

    #[test]
    fn english_source_language_disables_japanese_only_rules_and_uses_golden_terms() {
        let terms = vec![
            GoldenTerm {
                source: "ORCA".into(),
                acceptable_targets: vec!["ORCA".into(), "奥尔卡".into()],
                note: String::new(),
            },
            GoldenTerm {
                source: "Ministry".into(),
                acceptable_targets: vec!["魔法部".into(), "部里".into()],
                note: String::new(),
            },
            GoldenTerm {
                source: "Hogwarts".into(),
                acceptable_targets: vec![],
                note: String::new(),
            },
        ];

        // Multi-acceptable target hit ("奥尔卡") + Japanese-only patterns ignored on English source
        let src = "He visited ORCA with Alice-san and read カタカナ notes.";
        let tr = "他和Alice-san一起去了奥尔卡，干嘛还看了カタカナ笔记。";
        let diag = analyze_section(src, tr, &terms, "English");
        assert!(!is_japanese_source("English"));
        assert!(is_japanese_source("Japanese"));
        assert!(is_japanese_source("ja-JP"));
        assert!(diag.romaji_honorifics.is_empty());
        assert!(diag.kana_leaks.is_empty());
        assert!(diag.colloquial_hints.is_empty());
        assert!(diag.glossary_source_leaks.is_empty());
        assert!(diag.glossary_target_misses.is_empty());

        // Identity/keep-as-is acceptable target ("ORCA") does NOT trigger source leak or target miss
        let tr_identity = "他去了ORCA，并在魔法部提交了文件。";
        let diag_id = analyze_section("He visited ORCA and the Ministry.", tr_identity, &terms, "en-US");
        assert!(diag_id.glossary_source_leaks.is_empty());
        assert!(diag_id.glossary_target_misses.is_empty());

        // Non-identity term leaked in translation triggers both leak and miss
        let tr_leak = "他去了ORCA，但没有翻译Ministry。";
        let diag_leak = analyze_section("He visited ORCA and the Ministry.", tr_leak, &terms, "English");
        assert_eq!(diag_leak.glossary_source_leaks, vec!["Ministry → 魔法部/部里"]);
        assert_eq!(diag_leak.glossary_target_misses, vec!["Ministry (期望: 魔法部/部里)"]);

        // English untranslated copy (>= 20 non-ws chars) triggers copy_suspect
        let en_src = "The quick brown fox jumps over the lazy dog in London.";
        let diag_en_copy = analyze_section(en_src, en_src, &[], "English");
        assert!(diag_en_copy.copy_suspect);
    }

    #[test]
    fn hard_score_edge_cases_and_legacy_fallback_gate() {
        // When total_source_chars > 0 and missing_source_chars == 0, a failed 0-char section
        // must NOT trigger legacy section-ratio missing penalty.
        let mut zero_char_fail = RunMetrics {
            total_sections: 10,
            translated_sections: 9,
            failed_sections: 1,
            total_source_chars: 10_000,
            missing_source_chars: 0,
            ..Default::default()
        };
        zero_char_fail.compute_hard_score();
        assert!(
            (zero_char_fail.hard_score - 100.0).abs() < 1e-9,
            "missing_penalty must be 0.0 when total_source_chars > 0 and missing_source_chars == 0, got {}",
            zero_char_fail.hard_score
        );

        // Empty run -> 0.0
        let mut empty = RunMetrics::default();
        empty.compute_hard_score();
        assert!((empty.hard_score - 0.0).abs() < 1e-9);

        // Extreme defects + missing chars clamp cleanly at 0.0
        let mut clamped = RunMetrics {
            total_sections: 5,
            failed_sections: 5,
            total_source_chars: 1_000,
            missing_source_chars: 1_000,
            repeat_suspect_sections: 50,
            ..Default::default()
        };
        clamped.compute_hard_score();
        assert!((clamped.hard_score - 0.0).abs() < 1e-9);
    }

    #[test]
    fn empty_translation_short_circuits_and_invalid_golden_terms_are_ignored() {
        let terms = vec![
            GoldenTerm {
                source: "小佐内".into(),
                acceptable_targets: vec!["小佐内".into()],
                note: String::new(),
            },
            GoldenTerm {
                source: "オルカ".into(),
                acceptable_targets: vec!["ORCA".into()],
                note: String::new(),
            },
            GoldenTerm {
                source: "   ".into(),
                acceptable_targets: vec!["空".into()],
                note: String::new(),
            },
            GoldenTerm {
                source: "A".into(),
                acceptable_targets: vec!["甲".into()],
                note: String::new(),
            },
            GoldenTerm {
                source: "マカロン".into(),
                acceptable_targets: vec!["   ".into(), "\t".into()],
                note: String::new(),
            },
        ];

        // Empty or whitespace-only translation short-circuits to default (no double-penalization)
        let diag_empty = analyze_section("小佐内さんはオルカへ行った。", "", &terms, "Japanese");
        assert_eq!(diag_empty.length_ratio, 0.0);
        assert_eq!(diag_empty.issue_count(), 0);
        assert!(diag_empty.glossary_target_misses.is_empty());

        let diag_ws = analyze_section("小佐内さんはオルカへ行った。", "   \n\t ", &terms, "Japanese");
        assert_eq!(diag_ws.issue_count(), 0);
        assert!(diag_ws.glossary_target_misses.is_empty());

        // Empty/1-char source terms and whitespace-only acceptable_targets are ignored safely
        let diag_invalid = analyze_section(
            "Aとマカロンを注文した。",
            "点了A和马卡龙。",
            &terms,
            "Japanese",
        );
        assert!(diag_invalid.glossary_source_leaks.is_empty());
        assert!(diag_invalid.glossary_target_misses.is_empty());
    }

    #[test]
    fn copy_and_repetition_avoid_false_positives_on_dividers_and_kanji_sentences() {
        // Kanji-heavy 20-29 char JA sentence whose kana ("の") is properly translated to Chinese ("的")
        // has 0 kana left in overlap and < 30 chars, so must NOT false-fire copy_suspect.
        let ja_kanji_src = "特別調査委員会活動報告書提出確認事項一覧の提出";
        let zh_kanji_tr = "特別調査委員会活動報告書提出確認事項一覧的提出";
        let diag_kanji = analyze_section(ja_kanji_src, zh_kanji_tr, &[], "Japanese");
        assert!(
            !diag_kanji.copy_suspect,
            "translated kanji-heavy JA sentence with 0 kana overlap must not trigger copy_suspect"
        );

        // Decorative dividers must NOT trigger copy_suspect or repeat_suspect
        for divider in ["―".repeat(32), "…".repeat(32)] {
            let diag_div = analyze_section(&divider, &divider, &[], "Japanese");
            assert!(
                !diag_div.copy_suspect,
                "divider must not trigger copy_suspect"
            );
            assert!(
                !diag_div.repeat_suspect,
                "divider must not trigger repeat_suspect"
            );
        }

        // Medium-sentence LLM loop (40 non-ws chars, within 8..=64 window) repeated 4x triggers repeat_suspect
        let med_sentence = "窗外的雨一直下个不停，他站在空荡荡的走廊尽头，默默望着远处昏暗的路灯一言不发。";
        assert!((33..=64).contains(&med_sentence.chars().count()));
        let diag_med_rep = analyze_section("普通の文です。", &med_sentence.repeat(4), &[], "Japanese");
        assert!(
            diag_med_rep.repeat_suspect,
            "40-char pattern repeated 4x must trigger repeat_suspect"
        );

        // Additional Japanese source language aliases ("jp", "jpn")
        assert!(is_japanese_source("jp"));
        assert!(is_japanese_source("JPN"));
        assert!(is_japanese_source("ja_JP"));
    }
}
