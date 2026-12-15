//! 按表分类的 UUID 生成工具。
//!
//! 所有需要主键 id 的表都通过对应函数生成 `<prefix>_<uuid_v7>` 格式的字符串。
//! 使用 v7（时间有序）以利于 B-tree 局部写入与按时间近似排序。

use uuid::Uuid;

/// 生成 `<prefix>_<uuid_v7>` 格式的 id
fn prefixed(prefix: &str) -> String {
    format!("{}_{}", prefix, Uuid::now_v7())
}

pub fn new_user_id() -> String {
    prefixed("u")
}

pub fn new_novel_id() -> String {
    prefixed("n")
}

pub fn new_chapter_id() -> String {
    prefixed("ch")
}

pub fn new_section_id() -> String {
    prefixed("s")
}

pub fn new_folder_id() -> String {
    prefixed("f")
}

pub fn new_series_id() -> String {
    prefixed("sr")
}

pub fn new_session_id() -> String {
    prefixed("sess")
}

pub fn new_email_verification_code_id() -> String {
    prefixed("evc")
}

pub fn new_reading_progress_id() -> String {
    prefixed("rp")
}

pub fn new_translation_result_id() -> String {
    prefixed("ts")
}

pub fn new_translation_job_id() -> String {
    prefixed("tj")
}

pub fn new_glossary_entry_id() -> String {
    prefixed("ge")
}

pub fn new_glossary_proposal_id() -> String {
    prefixed("gp")
}

pub fn new_audit_log_id() -> String {
    prefixed("al")
}

pub fn new_llm_provider_id() -> String {
    prefixed("lp")
}
