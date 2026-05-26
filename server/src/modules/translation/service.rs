use sea_orm::{ColumnTrait, Condition, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};
use sea_orm::sea_query::Expr;
use sha2::{Digest, Sha256};

use crate::entities;
use crate::error::{AppError, AppResult};
use super::cache::TranslationCache;
use super::models::*;
use super::providers::TranslateProvider;

const PROMPT_VERSION: i64 = 2;

fn build_system_prompt(source_lang: &str, target_lang: &str) -> String {
    format!(
        r#"You are a professional literary translator. Translate the given text from {source_lang} into {target_lang} faithfully while preserving the style, tone, and nuance of the original work.

Rules:
1. Maintain the literary quality and flow of the original text.
2. Preserve formatting (paragraphs, dialogue markers).
3. Use the provided glossary for consistent terminology.
4. If uncertain about a term, use the most common translation.
5. Output ONLY the translated text, no explanations or notes."#,
        source_lang = source_lang,
        target_lang = target_lang,
    )
}

pub struct TranslationService<'a> {
    db: &'a DatabaseConnection,
    cache: &'a TranslationCache,
    provider: &'a dyn TranslateProvider,
    llm_limiter: Option<&'a super::rate_limiter::SharedLlmRateLimiter>,
}

impl<'a> TranslationService<'a> {
    pub fn new(
        db: &'a DatabaseConnection,
        cache: &'a TranslationCache,
        provider: &'a dyn TranslateProvider,
    ) -> Self {
        Self { db, cache, provider, llm_limiter: None }
    }

    pub fn with_limiter(mut self, limiter: &'a super::rate_limiter::SharedLlmRateLimiter) -> Self {
        self.llm_limiter = Some(limiter);
        self
    }

    /// Section-based translation entry point.
    /// Translates a section, with optional cache bypass for retranslate.
    pub async fn translate_section(
        &self,
        section: &entities::sections::Model,
        user_id: &str,
        force_refresh: bool,
        model: &str,
        temperature: f32,
        source_lang: &str,
        target_lang: &str,
        extra_params: &serde_json::Value,
    ) -> AppResult<TranslationResponse> {
        let source_hash = compute_source_hash(&section.source_text);
        let direction = format!("{} -> {}", source_lang, target_lang);
        let provider_name = self.provider.name();

        let cache_key = CacheKey {
            section_id: section.id.clone(),
            source_text_hash: source_hash,
            prompt_version: PROMPT_VERSION,
            direction: direction.to_string(),
        };

        // Skip cache read when force_refresh is true (retranslate)
        if !force_refresh {
            if let Some(cached) = self.cache.get(&cache_key).await {
                tracing::debug!(section = %section.id, "cache hit, skipping translation");
                return Ok(TranslationResponse {
                    translated_text: cached,
                    cache_hit: true,
                    provider: provider_name.to_string(),
                    model: model.to_string(),
                });
            }
        }

        tracing::info!(
            section = %section.id,
            chapter = %section.chapter_id,
            idx = section.idx,
            chars = section.source_text.len(),
            force_refresh,
            "translating section",
        );

        let glossary_version = compute_glossary_version(self.db, user_id, &section.novel_id).await;
        let glossary_text = self.build_glossary_text(user_id, &section.novel_id).await?;
        let context_before = self.build_context_before_for_section(section).await?;

        tracing::debug!(
            section = %section.id,
            glossary_version,
            glossary_entries = !glossary_text.is_empty(),
            context_chars = context_before.len(),
            "translation context prepared",
        );

        let provider_request = ProviderRequest {
            source_text: section.source_text.clone(),
            direction: direction.clone(),
            model: model.to_string(),
            temperature,
            system_prompt: build_system_prompt(source_lang, target_lang),
            glossary_text,
            context_before,
            extra_params: extra_params.clone(),
        };

        let provider_response = self.call_with_retry(provider_request).await?;

        tracing::info!(
            section = %section.id,
            result_chars = provider_response.translated_text.len(),
            "translation completed",
        );

        self.cache
            .put(
                &cache_key,
                user_id,
                &section.novel_id,
                provider_name,
                model,
                glossary_version,
                provider_response.translated_text.clone(),
            )
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        Ok(TranslationResponse {
            translated_text: provider_response.translated_text,
            cache_hit: false,
            provider: provider_name.to_string(),
            model: model.to_string(),
        })
    }

    /// Build context before for a section (last 500 chars of previous section in same chapter)
    async fn build_context_before_for_section(
        &self,
        section: &entities::sections::Model,
    ) -> AppResult<String> {
        // First section in chapter: get tail of previous chapter's last section
        if section.idx == 0 {
            // Find previous chapter
            let chapter = entities::chapters_or_pages::Entity::find_by_id(&section.chapter_id)
                .one(self.db)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;

            let chapter_idx = match chapter {
                Some(c) => c.idx,
                None => return Ok(String::new()),
            };

            if chapter_idx == 0 {
                return Ok(String::new());
            }

            // Get last section of previous chapter
            let prev_chapter = entities::chapters_or_pages::Entity::find()
                .filter(entities::chapters_or_pages::Column::NovelId.eq(&section.novel_id))
                .filter(entities::chapters_or_pages::Column::Idx.eq(chapter_idx - 1))
                .one(self.db)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;

            if let Some(prev_ch) = prev_chapter {
                let last_section = entities::sections::Entity::find()
                    .filter(entities::sections::Column::ChapterId.eq(&prev_ch.id))
                    .filter(entities::sections::Column::Status.eq("active"))
                    .order_by_desc(entities::sections::Column::Idx)
                    .one(self.db)
                    .await
                    .map_err(|e| AppError::Internal(e.into()))?;

                return Ok(last_section
                    .map(|s| {
                        let text = s.source_text;
                        let start = text.len().saturating_sub(500);
                        text[start..].to_string()
                    })
                    .unwrap_or_default());
            }
            return Ok(String::new());
        }

        // Get previous section in same chapter
        let prev_section = entities::sections::Entity::find()
            .filter(entities::sections::Column::ChapterId.eq(&section.chapter_id))
            .filter(entities::sections::Column::Idx.eq(section.idx - 1))
            .filter(entities::sections::Column::Status.eq("active"))
            .one(self.db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        Ok(prev_section
            .map(|s| {
                let text = s.source_text;
                let start = text.len().saturating_sub(500);
                text[start..].to_string()
            })
            .unwrap_or_default())
    }

    async fn call_with_retry(&self, request: ProviderRequest) -> AppResult<ProviderResponse> {
        let mut attempts = 0;
        let max_attempts = 3;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            // Acquire limiter per attempt so retries are also rate-limited.
            // Keep the permit scoped to one upstream request only.
            let resp = {
                let _permit = match self.llm_limiter {
                    Some(limiter) => Some(limiter.acquire().await),
                    None => None,
                };
                self.provider.translate(request.clone()).await
            };

            match resp {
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
        let entries = entities::translation_glossary::Entity::find()
            .filter(entities::translation_glossary::Column::UserId.eq(user_id))
            .filter(
                Condition::any()
                    .add(entities::translation_glossary::Column::NovelId.eq(novel_id))
                    .add(entities::translation_glossary::Column::NovelId.is_null()),
            )
            .order_by_desc(entities::translation_glossary::Column::NovelId)
            .all(self.db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        if entries.is_empty() {
            return Ok(String::new());
        }

        let lines: Vec<String> = entries
            .into_iter()
            .map(|e| format!("- {} ({}) → {}", e.source_term, e.term_type, e.target_term))
            .collect();

        Ok(lines.join("\n"))
    }

}

fn compute_source_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub async fn compute_glossary_version(
    db: &DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> i64 {
    let entries = entities::translation_glossary::Entity::find()
        .filter(entities::translation_glossary::Column::UserId.eq(user_id))
        .filter(
            Condition::any()
                .add(entities::translation_glossary::Column::NovelId.eq(novel_id))
                .add(entities::translation_glossary::Column::NovelId.is_null()),
        )
        .order_by_desc(entities::translation_glossary::Column::NovelId)
        .order_by_asc(entities::translation_glossary::Column::SourceTerm)
        .all(db)
        .await
        .unwrap_or_default();

    if entries.is_empty() {
        return 1;
    }

    let raw: String = entries
        .iter()
        .map(|e| {
            format!(
                "{}|{}|{}|{}",
                e.source_term,
                e.target_term,
                e.term_type,
                e.novel_id.as_deref().unwrap_or("*")
            )
        })
        .collect::<Vec<_>>()
        .join(";");

    let mut hasher = sha2::Sha256::new();
    hasher.update(raw.as_bytes());
    let hash = hex::encode(hasher.finalize());

    i64::from_str_radix(&hash[..8], 16).unwrap_or(1)
}

/// Detect the source language of a novel by sampling text from its sections.
/// Uses the LLM to identify the language.
pub async fn detect_novel_language(
    db: &DatabaseConnection,
    novel_id: &str,
    provider: &dyn super::providers::TranslateProvider,
    model: &str,
    temperature: f32,
    extra_params: &serde_json::Value,
    limiter: Option<&super::rate_limiter::SharedLlmRateLimiter>,
) -> AppResult<String> {
    // Get sections from the middle of the novel
    let sections = entities::sections::Entity::find()
        .filter(entities::sections::Column::NovelId.eq(novel_id))
        .filter(entities::sections::Column::Status.eq("active"))
        .order_by_asc(entities::sections::Column::Idx)
        .all(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    if sections.is_empty() {
        return Ok("Unknown".to_string());
    }

    // Sample from middle sections (~500 chars)
    let mid = sections.len() / 2;
    let mut sample = String::new();
    for sec in sections.iter().skip(mid.saturating_sub(2)).take(5) {
        if sample.len() >= 500 {
            break;
        }
        sample.push_str(&sec.source_text);
    }
    let sample: String = sample.chars().take(500).collect();

    if sample.trim().is_empty() {
        return Ok("Unknown".to_string());
    }

    tracing::info!(novel = %novel_id, sample_chars = sample.len(), "detecting source language");

    let request = super::models::ProviderRequest {
        source_text: sample,
        direction: "detect".to_string(),
        model: model.to_string(),
        temperature,
        system_prompt: "You are a language detection assistant. Identify the language of the given text. Reply with ONLY the English name of the language (e.g. Japanese, Korean, Chinese, English, French). Do not add any explanation.".to_string(),
        glossary_text: String::new(),
        context_before: String::new(),
        extra_params: extra_params.clone(),
    };

    let response = {
        let _permit = match limiter {
            Some(lim) => Some(lim.acquire().await),
            None => None,
        };
        provider.translate(request).await?
    };
    let detected = response.translated_text.trim().to_string();

    tracing::info!(novel = %novel_id, detected = %detected, "source language detected");

    // Update novel record
    let now = chrono::Utc::now().timestamp();
    entities::novels::Entity::update_many()
        .col_expr(
            entities::novels::Column::SourceLanguage,
            Expr::value(detected.clone()),
        )
        .col_expr(
            entities::novels::Column::UpdatedAt,
            Expr::value(now),
        )
        .filter(entities::novels::Column::Id.eq(novel_id))
        .exec(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(detected)
}
