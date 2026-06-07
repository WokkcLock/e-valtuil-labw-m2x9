use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait, Condition, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect,
};
use sha2::{Digest, Sha256};

use super::cache::TranslationCache;
use super::llm_client::{LlmMessage, LlmRequest};
use super::models::*;
use crate::entities;
use crate::error::{AppError, AppResult};

pub const PROMPT_VERSION: i64 = 2;

pub fn build_system_prompt(source_lang: &str, target_lang: &str) -> String {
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

pub async fn build_glossary_text(
    db: &DatabaseConnection,
    user_id: &str,
    novel_id: &str,
    premium_mode: bool,
) -> AppResult<String> {
    let mut query = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::UserId.eq(user_id))
        .filter(
            Condition::any()
                .add(entities::glossary_entries::Column::ScopeType.eq("global"))
                .add(
                    Condition::all()
                        .add(entities::glossary_entries::Column::ScopeType.eq("novel"))
                        .add(entities::glossary_entries::Column::ScopeId.eq(novel_id)),
                ),
        )
        .filter(
            Condition::any()
                .add(entities::glossary_entries::Column::Status.eq("approved"))
                .add(entities::glossary_entries::Column::Status.eq("frozen")),
        );

    if !premium_mode {
        query = query.filter(entities::glossary_entries::Column::Origin.eq("user"));
    }

    let entries = query
        .order_by_desc(entities::glossary_entries::Column::Priority)
        .order_by_asc(entities::glossary_entries::Column::SourceTerm)
        .all(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    if entries.is_empty() {
        return Ok(String::new());
    }

    let lines: Vec<String> = entries.iter().map(render_prompt_hint).collect();
    Ok(lines.join("\n"))
}

fn render_prompt_hint(entry: &entities::glossary_entries::Model) -> String {
    if let Some(hint) = &entry.prompt_hint {
        return hint.clone();
    }
    let base = match (&entry.source_term, &entry.target_term) {
        (Some(s), Some(t)) => format!("{} → {}", s, t),
        (Some(s), None) => s.clone(),
        (None, Some(t)) => t.clone(),
        (None, None) => return String::new(),
    };
    match &entry.description {
        Some(desc) if !desc.is_empty() => format!("{} ({})", base, desc),
        _ => base,
    }
}

pub async fn build_context_before_for_section(
    db: &DatabaseConnection,
    section: &entities::chapter_sections::Model,
) -> AppResult<String> {
    // First section in chapter: get tail of previous chapter's last section
    if section.section_idx == 0 {
        // Find previous chapter
        let chapter = entities::chapters::Entity::find_by_id(&section.chapter_id)
            .one(db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        let chapter_idx = match chapter {
            Some(c) => c.chapter_idx,
            None => return Ok(String::new()),
        };

        if chapter_idx == 0 {
            return Ok(String::new());
        }

        // Get last section of previous chapter
        let prev_chapter = entities::chapters::Entity::find()
            .filter(entities::chapters::Column::NovelId.eq(&section.novel_id))
            .filter(entities::chapters::Column::ChapterIdx.eq(chapter_idx - 1))
            .one(db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        if let Some(prev_ch) = prev_chapter {
            let last_section = entities::chapter_sections::Entity::find()
                .filter(entities::chapter_sections::Column::ChapterId.eq(&prev_ch.id))
                .filter(entities::chapter_sections::Column::Status.eq("active"))
                .order_by_desc(entities::chapter_sections::Column::SectionIdx)
                .one(db)
                .await
                .map_err(|e| AppError::Internal(e.into()))?;

            return Ok(last_section
                .map(|s| {
                    let text = s.source_text;
                    let total_scalars = text.chars().count();
                    let start_scalar = total_scalars.saturating_sub(500);
                    let start_byte =
                        super::splitter::scalar_offset_to_byte_index(&text, start_scalar);
                    text[start_byte..].to_string()
                })
                .unwrap_or_default());
        }
        return Ok(String::new());
    }

    // Get previous section in same chapter
    let prev_section = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::ChapterId.eq(&section.chapter_id))
        .filter(entities::chapter_sections::Column::SectionIdx.eq(section.section_idx - 1))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .one(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(prev_section
        .map(|s| {
            let text = s.source_text;
            let total_scalars = text.chars().count();
            let start_scalar = total_scalars.saturating_sub(500);
            let start_byte = super::splitter::scalar_offset_to_byte_index(&text, start_scalar);
            text[start_byte..].to_string()
        })
        .unwrap_or_default())
}

pub struct TranslationService<'a> {
    db: &'a DatabaseConnection,
    cache: &'a TranslationCache,
    llm: &'a super::llm_client::LlmClient,
}

impl<'a> TranslationService<'a> {
    pub fn new(
        db: &'a DatabaseConnection,
        cache: &'a TranslationCache,
        llm: &'a super::llm_client::LlmClient,
    ) -> Self {
        Self { db, cache, llm }
    }

    pub async fn translate_section(
        &self,
        section: &entities::chapter_sections::Model,
        user_id: &str,
        force_refresh: bool,
        source_lang: &str,
        target_lang: &str,
        extra_params: &serde_json::Value,
    ) -> AppResult<TranslationResponse> {
        let source_hash = compute_source_hash(&section.source_text);
        let direction = format!("{} -> {}", source_lang, target_lang);
        let provider_name = self.llm.provider_name();
        let model = self.llm.model();

        let cache_key = CacheKey {
            section_id: section.id.clone(),
            source_text_hash: source_hash,
            prompt_version: PROMPT_VERSION,
            direction: direction.to_string(),
        };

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
            section_idx = section.section_idx,
            source_scalar_count = section.source_text.chars().count(),
            force_refresh,
            "translating section",
        );

        let glossary_version = compute_glossary_version(self.db, user_id, &section.novel_id).await;
        let glossary_text = build_glossary_text(self.db, user_id, &section.novel_id, false).await?;
        let context_before = build_context_before_for_section(self.db, section).await?;

        tracing::debug!(
            section = %section.id,
            glossary_version,
            glossary_entries = !glossary_text.is_empty(),
            context_scalar_count = context_before.chars().count(),
            "translation context prepared",
        );

        let mut messages = vec![
            LlmMessage::system(build_system_prompt(source_lang, target_lang)),
        ];
        if !glossary_text.is_empty() {
            messages.push(LlmMessage::system(format!("Glossary:\n{}", glossary_text)));
        }
        if !context_before.is_empty() {
            messages.push(LlmMessage::assistant(format!("Previous context:\n{}", context_before)));
        }
        messages.push(LlmMessage::user(format!(
            "Translate the following text (direction: {}):\n\n{}",
            direction, section.source_text
        )));

        let llm_request = LlmRequest {
            messages,
            extra_params: extra_params.clone(),
        };

        let translated_text = self.llm.complete(&llm_request).await
            .map_err(|e| AppError::Internal(e))?;

        tracing::info!(
            section = %section.id,
            result_scalar_count = translated_text.chars().count(),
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
                translated_text.clone(),
            )
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        Ok(TranslationResponse {
            translated_text,
            cache_hit: false,
            provider: provider_name.to_string(),
            model: model.to_string(),
        })
    }

    pub async fn translate_title(
        &self,
        title: &str,
        source_lang: &str,
        target_lang: &str,
        extra_params: &serde_json::Value,
    ) -> AppResult<String> {
        let system_prompt = format!(
            "You are a professional translator. Translate the following chapter title from {} into {}. Output ONLY the translated title, nothing else.",
            source_lang, target_lang,
        );

        let llm_request = LlmRequest {
            messages: vec![
                LlmMessage::system(system_prompt),
                LlmMessage::user(title.to_string()),
            ],
            extra_params: extra_params.clone(),
        };

        let result = self.llm.complete(&llm_request).await
            .map_err(|e| AppError::Internal(e))?;
        Ok(result.trim().to_string())
    }
}

pub fn compute_source_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex::encode(hasher.finalize())
}

pub async fn compute_glossary_version(
    db: &DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> i64 {
    let entries = entities::glossary_entries::Entity::find()
        .filter(entities::glossary_entries::Column::UserId.eq(user_id))
        .filter(
            Condition::any()
                .add(entities::glossary_entries::Column::ScopeType.eq("global"))
                .add(
                    Condition::all()
                        .add(entities::glossary_entries::Column::ScopeType.eq("novel"))
                        .add(entities::glossary_entries::Column::ScopeId.eq(novel_id)),
                ),
        )
        .filter(
            Condition::any()
                .add(entities::glossary_entries::Column::Status.eq("approved"))
                .add(entities::glossary_entries::Column::Status.eq("frozen")),
        )
        .order_by_desc(entities::glossary_entries::Column::Priority)
        .order_by_asc(entities::glossary_entries::Column::SourceTerm)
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
                "{}|{}|{}|{}|{}",
                e.source_term.as_deref().unwrap_or(""),
                e.target_term.as_deref().unwrap_or(""),
                e.term_type,
                e.scope_type,
                e.scope_id.as_deref().unwrap_or("*")
            )
        })
        .collect::<Vec<_>>()
        .join(";");

    let mut hasher = sha2::Sha256::new();
    hasher.update(raw.as_bytes());
    let hash = hex::encode(hasher.finalize());

    i64::from_str_radix(&hash[..8], 16).unwrap_or(1)
}

pub async fn detect_novel_language(
    db: &DatabaseConnection,
    novel_id: &str,
    llm: &super::llm_client::LlmClient,
) -> AppResult<String> {
    let total = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .count(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    if total == 0 {
        return Ok("Unknown".to_string());
    }

    let mid = (total / 2) as u64;
    let offset = mid.saturating_sub(2);

    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .order_by_asc(entities::chapter_sections::Column::SectionIdx)
        .offset(Some(offset))
        .limit(Some(5))
        .all(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    let mut sample = String::new();
    for sec in &sections {
        if sample.chars().count() >= 500 {
            break;
        }
        sample.push_str(&sec.source_text);
    }
    let sample: String = sample.chars().take(500).collect();

    if sample.trim().is_empty() {
        return Ok("Unknown".to_string());
    }

    tracing::info!(
        novel = %novel_id,
        sample_scalar_count = sample.chars().count(),
        "detecting source language"
    );

    let llm_request = super::llm_client::LlmRequest {
        messages: vec![
            super::llm_client::LlmMessage::system("You are a language detection assistant. Identify the language of the given text. Reply with ONLY the English name of the language (e.g. Japanese, Korean, Chinese, English, French). Do not add any explanation.".to_string()),
            super::llm_client::LlmMessage::user(sample),
        ],
        extra_params: serde_json::json!({}),
    };

    let detected = llm.complete(&llm_request).await
        .map_err(|e| AppError::Internal(e))?;
    let detected = detected.trim().to_string();

    tracing::info!(novel = %novel_id, detected = %detected, "source language detected");

    let now = chrono::Utc::now().timestamp();
    entities::novels::Entity::update_many()
        .col_expr(
            entities::novels::Column::SourceLanguage,
            Expr::value(detected.clone()),
        )
        .col_expr(entities::novels::Column::UpdatedAt, Expr::value(now))
        .filter(entities::novels::Column::Id.eq(novel_id))
        .exec(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(detected)
}
