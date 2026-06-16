use serde::{Deserialize, Serialize};

// --- Translation Job ---
//
// premium 模式重构后，job 仍由 translation_jobs 表持久化，
// 但 DTO 仅保留最小对外字段。具体语义见 premium/ 子模块。

#[derive(Debug, Clone, Serialize)]
pub struct TranslationJob {
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub job_kind: String,
    pub checkpoint_json: String,
    pub attempt_total: i64,
    pub attempt_done: i64,
    pub status: String,
    pub retry_count: i64,
    pub max_retries: i64,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<crate::entities::translation_jobs::Model> for TranslationJob {
    fn from(m: crate::entities::translation_jobs::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            novel_id: m.novel_id,
            job_kind: m.job_kind,
            checkpoint_json: m.checkpoint_json,
            attempt_total: m.attempt_total,
            attempt_done: m.attempt_done,
            status: m.status,
            retry_count: m.retry_count,
            max_retries: m.max_retries,
            last_error_code: m.last_error_code,
            last_error_message: m.last_error_message,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

// --- Glossary Entry ---

#[derive(Debug, Clone, Serialize)]
pub struct GlossaryEntry {
    pub id: String,
    pub scope_type: String,
    pub scope_id: Option<String>,
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: String,
    pub prompt_hint: Option<String>,
    pub description: Option<String>,
    pub status: String,
    pub origin: String,
    pub priority: i64,
    pub note: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<crate::entities::glossary_entries::Model> for GlossaryEntry {
    fn from(m: crate::entities::glossary_entries::Model) -> Self {
        Self {
            id: m.id,
            scope_type: m.scope_type,
            scope_id: m.scope_id,
            source_term: m.source_term,
            target_term: m.target_term,
            term_type: m.term_type,
            prompt_hint: m.prompt_hint,
            description: m.description,
            status: m.status,
            origin: m.origin,
            priority: m.priority,
            note: m.note,
            created_at: m.created_at,
            updated_at: m.updated_at,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateGlossaryRequest {
    pub scope_type: Option<String>,
    pub scope_id: Option<String>,
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: Option<String>,
    pub prompt_hint: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGlossaryRequest {
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: Option<String>,
    pub prompt_hint: Option<String>,
    pub description: Option<String>,
    pub priority: Option<i64>,
    pub note: Option<String>,
    pub status: Option<String>,
}

// --- Novel Language ---

#[derive(Debug, Serialize)]
pub struct NovelLanguageResponse {
    pub novel_id: String,
    pub source_language: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateNovelLanguageRequest {
    pub source_language: String,
}
