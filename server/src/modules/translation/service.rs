use sea_orm::{ColumnTrait, Condition, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};
use sha2::{Digest, Sha256};

use crate::entities;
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
    db: &'a DatabaseConnection,
    cache: &'a TranslationCache,
    provider: &'a dyn TranslateProvider,
}

impl<'a> TranslationService<'a> {
    pub fn new(
        db: &'a DatabaseConnection,
        cache: &'a TranslationCache,
        provider: &'a dyn TranslateProvider,
    ) -> Self {
        Self { db, cache, provider }
    }

    /// Section-based translation entry point.
    /// Translates a section, with optional cache bypass for retranslate.
    pub async fn translate_section(
        &self,
        section: &entities::sections::Model,
        user_id: &str,
        force_refresh: bool,
    ) -> AppResult<TranslationResponse> {
        let source_hash = compute_source_hash(&section.source_text);
        let direction = "src->dst";
        let model = "gpt-4.1-mini";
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
                return Ok(TranslationResponse {
                    translated_text: cached,
                    cache_hit: true,
                    provider: provider_name.to_string(),
                    model: model.to_string(),
                });
            }
        }

        let glossary_version = compute_glossary_version(self.db, user_id, &section.novel_id).await;
        let glossary_text = self.build_glossary_text(user_id, &section.novel_id).await?;
        let context_before = self.build_context_before_for_section(section).await?;

        let provider_request = ProviderRequest {
            source_text: section.source_text.clone(),
            direction: direction.to_string(),
            model: model.to_string(),
            system_prompt: SYSTEM_PROMPT.to_string(),
            glossary_text,
            context_before,
        };

        let provider_response = self.call_with_retry(provider_request).await?;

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
