use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// translator 的 response_format strict 输出：per-section 译文，id 对齐
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TranslationOutput {
    pub sections: Vec<TranslatedSection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TranslatedSection {
    /// 对齐输入的 section id
    pub id: String,
    /// 该 section 的译文
    pub translation: String,
}

/// QA 程序检查报告
#[derive(Debug, Clone)]
pub struct QaReport {
    pub passed: bool,
    pub issues: Vec<QaIssue>,
}

#[derive(Debug, Clone)]
pub struct QaIssue {
    pub kind: QaIssueKind,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub enum QaIssueKind {
    /// 输出 section id 集合 != 输入
    IdMismatch,
    /// 术语未命中
    TermMissing,
    /// 引号不配对
    UnbalancedQuote,
    /// 长度比例异常
    LengthRatio,
    /// 译文残留人物原文 name（人物未译成中文）
    CharacterNotTranslated,
}

impl QaReport {
    pub fn fail(issues: Vec<QaIssue>) -> Self {
        Self { passed: false, issues }
    }
    pub fn pass() -> Self {
        Self { passed: true, issues: vec![] }
    }
    /// 给 repair 的文本反馈
    pub fn to_feedback(&self) -> String {
        self.issues
            .iter()
            .map(|i| format!("- {:?}: {}", i.kind, i.detail))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// 一个翻译 segment：多 section 合并
#[derive(Debug, Clone)]
pub struct Segment {
    /// section 的 (idx, id, 原文)
    pub sections: Vec<(usize, String, String)>,
}
impl Segment {
    pub fn section_ids(&self) -> Vec<&str> {
        self.sections.iter().map(|(_, id, _)| id.as_str()).collect()
    }
    pub fn original_text_marked(&self) -> String {
        // 带 [Section <id>] 标记的拼接，给 LLM
        self.sections
            .iter()
            .map(|(_, id, text)| format!("[Section {}]\n{}", id, text))
            .collect::<Vec<_>>()
            .join("\n\n")
    }
    pub fn total_original_chars(&self) -> usize {
        self.sections.iter().map(|(_, _, t)| t.chars().count()).sum()
    }
}
