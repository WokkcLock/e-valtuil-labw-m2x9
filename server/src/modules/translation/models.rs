use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct InstantTranslationRequest {
    pub novel_id: String,
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
    pub source_text: String,
    pub direction: Option<String>,
    pub provider: Option<String>,
    pub api_mode: Option<String>,
    pub model: Option<String>,
}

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
    pub system_prompt: String,
    pub glossary_text: String,
    pub context_before: String,
}

#[derive(Debug, Clone)]
pub struct ProviderResponse {
    pub translated_text: String,
}

#[derive(Debug, Clone)]
pub struct CacheKey {
    pub novel_id: String,
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
    pub source_text_hash: String,
    pub model_provider: String,
    pub model_name: String,
    pub prompt_version: i64,
    pub glossary_version: i64,
    pub direction: String,
}

impl CacheKey {
    pub fn compute_hash(&self) -> String {
        use sha2::{Digest, Sha256};
        let raw = format!(
            "{}/{}/{}/{}/{}/{}/{}/{}/{}/{}",
            self.novel_id,
            self.chapter_or_page_id,
            self.range_start,
            self.range_end,
            self.source_text_hash,
            self.model_provider,
            self.model_name,
            self.prompt_version,
            self.glossary_version,
            self.direction,
        );
        let mut hasher = Sha256::new();
        hasher.update(raw.as_bytes());
        hex::encode(hasher.finalize())
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct TranslationSegment {
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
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

// --- Prefetch ---

#[derive(Debug, Deserialize)]
pub struct PrefetchRequest {
    pub novel_id: String,
    pub start_idx: Option<i64>,
    pub end_idx: Option<i64>,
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
    pub segment_keys: Vec<SegmentKey>,
    pub target_lang: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SegmentKey {
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
}

#[derive(Debug, Serialize)]
pub struct RetranslateResponse {
    pub results: Vec<RetranslateItem>,
}

#[derive(Debug, Serialize)]
pub struct RetranslateItem {
    pub chapter_or_page_id: String,
    pub range_start: i64,
    pub range_end: i64,
    pub translated_text: String,
}

// --- Job Status ---

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct TranslationJob {
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub start_idx: i64,
    pub end_idx: i64,
    pub batch_chars: i64,
    pub concurrency: i64,
    pub status: String,
    pub progress: f64,
    pub error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Serialize)]
pub struct JobStatusResponse {
    pub job_id: String,
    pub status: String,
    pub progress: f64,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl From<TranslationJob> for JobStatusResponse {
    fn from(j: TranslationJob) -> Self {
        Self {
            job_id: j.id,
            status: j.status,
            progress: j.progress,
            error: j.error_message,
            created_at: j.created_at,
            updated_at: j.updated_at,
        }
    }
}

// --- Glossary ---

#[derive(Debug, Deserialize)]
pub struct CreateGlossaryRequest {
    pub novel_id: Option<String>,
    pub source_term: String,
    pub target_term: String,
    pub term_type: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct UpdateGlossaryRequest {
    pub source_term: Option<String>,
    pub target_term: Option<String>,
    pub term_type: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct GlossaryEntry {
    pub id: String,
    pub user_id: String,
    pub novel_id: Option<String>,
    pub source_term: String,
    pub target_term: String,
    pub term_type: String,
    pub note: Option<String>,
    pub version: i64,
    pub updated_at: i64,
}
