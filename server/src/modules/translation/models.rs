use serde::{Deserialize, Serialize};

use crate::entities;

// --- Translation Segment ---

#[derive(Debug, Clone, Serialize)]
pub struct TranslationSegment {
    pub id: String,
    pub user_id: String,
    pub section_id: String,
    pub novel_id: String,
    pub direction: String,
    pub model_provider: String,
    pub model_name: String,
    pub prompt_version: i64,
    pub glossary_version: i64,
    pub source_text_hash: String,
    pub translated_text: String,
    pub cache_key: String,
    pub status: String,
    pub created_at: i64,
}

impl From<entities::translation_results::Model> for TranslationSegment {
    fn from(m: entities::translation_results::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            section_id: m.section_id,
            novel_id: m.novel_id,
            direction: m.direction,
            model_provider: m.model_provider,
            model_name: m.model_name,
            prompt_version: m.prompt_version,
            glossary_version: m.glossary_version,
            source_text_hash: m.source_text_hash,
            translated_text: m.translated_text,
            cache_key: m.cache_key,
            status: m.status,
            created_at: m.created_at,
        }
    }
}

// --- Translation Job ---

#[derive(Debug, Clone, Serialize)]
pub struct TranslationJob {
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub job_kind: String,
    pub workset_json: String,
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

impl From<entities::translation_jobs::Model> for TranslationJob {
    fn from(m: entities::translation_jobs::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
            novel_id: m.novel_id,
            job_kind: m.job_kind,
            workset_json: m.workset_json,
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
    pub user_id: String,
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

impl From<entities::glossary_entries::Model> for GlossaryEntry {
    fn from(m: entities::glossary_entries::Model) -> Self {
        Self {
            id: m.id,
            user_id: m.user_id,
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

// --- Request / Response types ---

#[derive(Debug, Serialize)]
pub struct TranslationResponse {
    pub translated_text: String,
    pub cache_hit: bool,
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone)]
pub struct ProviderRequest {
    pub source_text: String,
    pub direction: String,
    pub model: String,
    pub temperature: f32,
    pub system_prompt: String,
    pub glossary_text: String,
    pub context_before: String,
    pub extra_params: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct ProviderResponse {
    pub translated_text: String,
}

#[derive(Debug, Clone)]
pub struct CacheKey {
    pub section_id: String,
    pub source_text_hash: String,
    pub prompt_version: i64,
    pub direction: String,
}

impl CacheKey {
    pub fn compute_hash(&self) -> String {
        use sha2::{Digest, Sha256};
        let raw = format!(
            "{}/{}/{}/{}",
            self.section_id, self.source_text_hash, self.prompt_version, self.direction,
        );
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        hex::encode(hasher.finalize())
    }
}

// --- Prefetch ---

#[derive(Debug, Deserialize)]
pub struct PrefetchRequest {
    pub novel_id: String,
    pub chapter_start_index: Option<i64>,
    pub chapter_end_index: Option<i64>,
    pub target_lang: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct PrefetchResponse {
    pub job_id: String,
    pub status: String,
}

// --- Retranslate ---

#[derive(Debug, Deserialize)]
pub struct RetranslateRequest {
    pub novel_id: String,
    /// Mode A: batch retranslate by section ids
    pub section_ids: Option<Vec<String>>,
    /// Mode B: retranslate all active sections in a chapter
    pub chapter_id: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RetranslateResponse {
    pub affected_section_ids: Vec<String>,
    pub job_id: String,
}

// --- Job Status ---

#[derive(Debug, Serialize)]
pub struct JobStatusResponse {
    pub job_id: String,
    pub status: String,
    pub progress: f64,
    pub attempt_total: i64,
    pub attempt_done: i64,
    pub retry_count: i64,
    pub max_retries: i64,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<TranslationJob> for JobStatusResponse {
    fn from(j: TranslationJob) -> Self {
        let progress = if j.attempt_total > 0 {
            j.attempt_done as f64 / j.attempt_total as f64
        } else {
            0.0
        };
        Self {
            job_id: j.id,
            status: j.status,
            progress,
            attempt_total: j.attempt_total,
            attempt_done: j.attempt_done,
            retry_count: j.retry_count,
            max_retries: j.max_retries,
            last_error_code: j.last_error_code,
            last_error_message: j.last_error_message,
            created_at: j.created_at,
            updated_at: j.updated_at,
        }
    }
}

// --- Glossary ---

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

// --- Section related types ---

#[derive(Debug, Serialize)]
pub struct SectionInfo {
    pub id: String,
    pub section_idx: i64,
    pub source_text_scalar_count: i64,
    pub translation_status: String, // "ready" | "translating" | "none"
}

#[derive(Debug, Serialize)]
pub struct SectionsResponse {
    pub chapter_id: String,
    pub sections: Vec<SectionInfo>,
}

#[derive(Debug, Deserialize)]
pub struct SectionsStatusRequest {
    pub section_ids: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct SectionStatusItem {
    pub id: String,
    pub status: String, // "ready" | "translating" | "none"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translated_text: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct SectionsStatusResponse {
    pub sections: Vec<SectionStatusItem>,
}

#[derive(Debug, Serialize)]
pub struct ChapterTranslationResponse {
    pub translated_title: Option<String>,
    pub translated_text: String,
    pub sections: Vec<SectionTranslationItem>,
}

#[derive(Debug, Serialize)]
pub struct SectionTranslationItem {
    pub id: String,
    pub translated_text: String,
}

#[derive(Debug, Serialize)]
pub struct StaleSectionItem {
    pub section_id: String,
    pub chapter_id: String,
    pub chapter_idx: i64,
    pub glossary_version: i64,
}

#[derive(Debug, Serialize)]
pub struct StaleSectionsResponse {
    pub current_glossary_version: i64,
    pub stale_sections: Vec<StaleSectionItem>,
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
