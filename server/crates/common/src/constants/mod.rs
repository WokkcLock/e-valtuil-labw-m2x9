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
    pub const QUEUED: &str = "queued";
    pub const RUNNING: &str = "running";
    pub const DONE: &str = "done";
    pub const CANCELLED: &str = "cancelled";
    pub const FAILED: &str = "failed";
}

/// translation_jobs.stage 的常见取值（stage 是自由文本，流水线可写任意值）。
pub mod premium_job_stage {
    pub const BOOTSTRAP: &str = "bootstrap";
    pub const GLOSSARY: &str = "glossary";
    pub const TRANSLATING: &str = "translating";
}

pub mod premium_job_mode {
    pub const TRANSLATE: &str = "translate"; // 只译待翻译章节
    pub const RETRANSLATE: &str = "retranslate"; // 清空译文后整本重译
}
