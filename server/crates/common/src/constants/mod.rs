pub mod chapter_status {
    pub const NO_TRANSLATE: &str = "no_translate";
    pub const PREMIUM_TRANSLATE_RUNNING: &str = "premium_translate_running";
    pub const PREMIUM_TRANSLATE_DONE: &str = "premium_translate_done";
    pub const FLEX_TRANSLATE_RUNNING: &str = "flex_translate_running";
    pub const FLEX_TRANSLATE_DONE: &str = "flex_translate_done";
    // —— premium 断点重启用 ——
    pub const TRANSLATING: &str = "translating";
    pub const TRANSLATED: &str = "translated";
    pub const QA_FAILED: &str = "qa_failed";
    pub const SKIPPED: &str = "skipped";
}

pub mod chapter_kind {
    pub const STORY: &str = "story";
    pub const ILLUSTRATION: &str = "illustration";
    pub const META: &str = "meta";
}

pub mod chapter_section_status {
    pub const NO_TRANSLATE: &str = "no_translate";
    pub const TRANSLATE_RUNNING: &str = "tranlate_running";   // 保留（旧值）
    pub const TRANSLATE_DONE: &str = "translate_done";         // 保留
    // —— 新增 ——
    pub const TRANSLATING: &str = "translating";
    pub const TRANSLATED: &str = "translated";
    pub const FAILED: &str = "failed";
}


pub mod premium_job_status {
    pub const BOOTSRAP: &str = "bootstrap";   // 保留现有拼写
    pub const RUNNING: &str = "running";       // 保留（弃用，不再新增引用）
    pub const DONE: &str = "done";
    // —— 新增 ——
    pub const TRANSLATING: &str = "translating";
    pub const QUEUED: &str = "queued";
    pub const CANCELLED: &str = "cancelled";
    pub const FAILED: &str = "failed";
}

pub mod premium_job_mode {
    pub const TRANSLATE: &str = "translate"; // 只译待翻译章节
    pub const ANALYZE: &str = "analyze"; // 只跑预分析（Bootstrap / 术语提取）后结束
    pub const RETRANSLATE: &str = "retranslate"; // 清空译文后整本重译
}

pub mod glossary_scope_type {
    pub const GLOBAL: &str = "global";
    pub const NOVEL: &str = "novel";
    pub const SERIES: &str = "series";
    pub const CHAPTER: &str = "chapter";
}

pub mod glossary_term_type {
    pub const PERSON: &str = "person";
    pub const PLACE: &str = "place";
    pub const TERM: &str = "term";
    pub const STYLE: &str = "style";
    pub const ALIAS: &str = "alias";

}

pub mod glossary_status {
    pub const FROZEN: &str = "frozen";
    pub const APPROVED: &str = "approved";
    pub const REJECTED: &str = "rejected";
    pub const SUPERSEDED: &str = "superseded";
}

pub mod glossary_origin {
    pub const USER: &str = "user";
    pub const BOOTSTRAP_AGENT: &str = "bootstrap_agent";
    pub const REVIEW_AGENT: &str = "review_agent";
    pub const MANUAL: &str = "manual";
}

pub mod glossary_default_priority {
    pub const USER: i64 = 999999;
    pub const BOOTSTRAP_AGENT: i64 = 5599;
    pub const REVIEW_AGENT: i64 = 1000;
    pub const MANUAL: i64 = 9999;

}


