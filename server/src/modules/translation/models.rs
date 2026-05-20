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
