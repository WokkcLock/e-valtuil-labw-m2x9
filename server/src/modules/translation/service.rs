use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};
use super::cache::TranslationCache;
use super::models::*;
use super::providers::TranslateProvider;

const PROMPT_VERSION: i64 = 1;
const SYSTEM_PROMPT: &str = r#"You are a professional literary translator. Translate the given text faithfully while preserving the style, tone, and nuance of the original work.

Rules:
1. Maintain the literary quality and flow of the original text.
2. Preserve formatting (paragraphs, dialogue markers).
3. Use the provided glossary for consistent terminology.
4. If uncertain about a term, use the most common translation.
5. Output ONLY the translated text, no explanations or notes."#;

pub struct TranslationService<'a> {
    pool: &'a SqlitePool,
    cache: &'a TranslationCache,
    provider: &'a dyn TranslateProvider,
}

impl<'a> TranslationService<'a> {
    pub fn new(
        pool: &'a SqlitePool,
        cache: &'a TranslationCache,
        provider: &'a dyn TranslateProvider,
    ) -> Self {
        Self { pool, cache, provider }
    }

    pub async fn translate(
        &self,
        request: &InstantTranslationRequest,
        user_id: &str,
    ) -> AppResult<TranslationResponse> {
        let source_hash = compute_source_hash(&request.source_text);
        let direction = request.direction.as_deref().unwrap_or("src->dst");
        let model = request.model.as_deref().unwrap_or("gpt-4.1-mini");
        let provider_name = self.provider.name();

        let cache_key = CacheKey {
            novel_id: request.novel_id.clone(),
            chapter_or_page_id: request.chapter_or_page_id.clone(),
            range_start: request.range_start,
            range_end: request.range_end,
            source_text_hash: source_hash.clone(),
            model_provider: provider_name.to_string(),
            model_name: model.to_string(),
            prompt_version: PROMPT_VERSION,
            glossary_version: compute_glossary_version(self.pool, user_id, &request.novel_id).await,
            direction: direction.to_string(),
        };

        if let Some(cached) = self.cache.get(&cache_key).await {
            return Ok(TranslationResponse {
                translated_text: cached,
                cache_hit: true,
                provider: provider_name.to_string(),
                model: model.to_string(),
            });
        }

        let glossary_text = self.build_glossary_text(user_id, &request.novel_id).await?;
        let context_before = self.build_context_before(
            &request.novel_id,
            &request.chapter_or_page_id,
            request.range_start,
        )
        .await?;

        let provider_request = ProviderRequest {
            source_text: request.source_text.clone(),
            direction: direction.to_string(),
            model: model.to_string(),
            system_prompt: SYSTEM_PROMPT.to_string(),
            glossary_text,
            context_before,
        };

        let provider_response = self.call_with_retry(provider_request).await?;

        self.cache
            .put(&cache_key, user_id, provider_response.translated_text.clone())
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        Ok(TranslationResponse {
            translated_text: provider_response.translated_text,
            cache_hit: false,
            provider: provider_name.to_string(),
            model: model.to_string(),
        })
    }

    async fn call_with_retry(&self, request: ProviderRequest) -> AppResult<ProviderResponse> {
        let mut attempts = 0;
        let max_attempts = 3;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            match self.provider.translate(request.clone()).await {
                Ok(resp) => return Ok(resp),
                Err(e) => {
                    attempts += 1;
                    if attempts >= max_attempts {
                        return Err(e);
                    }
                    tracing::warn!("translation attempt {} failed: {}, retrying in {:?}", attempts, e, delay);
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
            }
        }
    }

    async fn build_glossary_text(
        &self,
        user_id: &str,
        novel_id: &str,
    ) -> AppResult<String> {
        let entries: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT source_term, target_term, term_type FROM translation_glossary
             WHERE user_id = ? AND (novel_id = ? OR novel_id IS NULL)
             ORDER BY novel_id DESC",
        )
        .bind(user_id)
        .bind(novel_id)
        .fetch_all(self.pool)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

        if entries.is_empty() {
            return Ok(String::new());
        }

        let lines: Vec<String> = entries
            .into_iter()
            .map(|(src, tgt, tt)| format!("- {} ({}) → {}", src, tt, tgt))
            .collect();

        Ok(lines.join("\n"))
    }

    async fn build_context_before(
        &self,
        novel_id: &str,
        chapter_id: &str,
        _range_start: i64,
    ) -> AppResult<String> {
        let chapter: Option<(i64,)> =
            sqlx::query_as("SELECT idx FROM chapters_or_pages WHERE id = ?")
                .bind(chapter_id)
                .fetch_optional(self.pool)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;

        let Some((idx,)) = chapter else {
            return Ok(String::new());
        };

        if idx == 0 {
            return Ok(String::new());
        }

        let prev: Option<(String,)> =
            sqlx::query_as("SELECT source_text FROM chapters_or_pages WHERE novel_id = ? AND idx = ?")
                .bind(novel_id)
                .bind(idx - 1)
                .fetch_optional(self.pool)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;

        match prev {
            Some((text,)) => {
                let start = text.len().saturating_sub(500);
                Ok(text[start..].to_string())
            }
            None => Ok(String::new()),
        }
    }
}

fn compute_source_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub async fn compute_glossary_version(
    pool: &SqlitePool,
    user_id: &str,
    novel_id: &str,
) -> i64 {
    let entries: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT source_term, target_term, term_type, novel_id FROM translation_glossary
         WHERE user_id = ? AND (novel_id = ? OR novel_id IS NULL)
         ORDER BY novel_id DESC, source_term",
    )
    .bind(user_id)
    .bind(novel_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    if entries.is_empty() {
        return 1;
    }

    let raw: String = entries
        .iter()
        .map(|(s, t, tt, nid)| format!("{}|{}|{}|{}", s, t, tt, nid.as_deref().unwrap_or("*")))
        .collect::<Vec<_>>()
        .join(";");

    let mut hasher = sha2::Sha256::new();
    hasher.update(raw.as_bytes());
    let hash = hex::encode(hasher.finalize());

    i64::from_str_radix(&hash[..8], 16).unwrap_or(1)
}
