use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait, Condition, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect,
};
use sha2::{Digest, Sha256};

use super::cache::TranslationCache;
use super::models::*;
use super::providers::TranslateProvider;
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
    provider: &'a dyn TranslateProvider,
    llm_limiter: Option<&'a super::rate_limiter::SharedLlmRateLimiter>,
}

impl<'a> TranslationService<'a> {
    pub fn new(
        db: &'a DatabaseConnection,
        cache: &'a TranslationCache,
        provider: &'a dyn TranslateProvider,
    ) -> Self {
        Self {
            db,
            cache,
            provider,
            llm_limiter: None,
        }
    }

    pub fn with_limiter(mut self, limiter: &'a super::rate_limiter::SharedLlmRateLimiter) -> Self {
        self.llm_limiter = Some(limiter);
        self
    }

    /// NOTE: Prefer using `AgentKind::translate()` via the agent module.
    /// This method is retained for backward compatibility.
    ///
    /// Section-based translation entry point.
    /// Translates a section, with optional cache bypass for retranslate.
    pub async fn translate_section(
        &self,
        section: &entities::chapter_sections::Model,
        user_id: &str,
        force_refresh: bool,
        model: &str,
        temperature: f32,
        source_lang: &str,
        target_lang: &str,
        extra_params: &serde_json::Value,
    ) -> AppResult<TranslationResponse> {
        // 计算源文本的哈希值，用于缓存键的生成
        let source_hash = compute_source_hash(&section.source_text);
        // 构建翻译方向字符串，格式为 "源语言 -> 目标语言"
        let direction = format!("{} -> {}", source_lang, target_lang);
        // 获取当前翻译提供者的名称
        let provider_name = self.provider.name();

        // 构建缓存键，包含章节ID、源文本哈希、提示词版本和翻译方向
        let cache_key = CacheKey {
            section_id: section.id.clone(),
            source_text_hash: source_hash,
            prompt_version: PROMPT_VERSION,
            direction: direction.to_string(),
        };

        // 当 force_refresh 为 false 时（非强制刷新），尝试从缓存中读取已翻译的结果
        if !force_refresh {
            if let Some(cached) = self.cache.get(&cache_key).await {
                // 缓存命中，记录调试日志并直接返回缓存的翻译结果
                tracing::debug!(section = %section.id, "cache hit, skipping translation");
                return Ok(TranslationResponse {
                    translated_text: cached,
                    cache_hit: true,
                    provider: provider_name.to_string(),
                    model: model.to_string(),
                });
            }
        }

        // 记录翻译开始信息，包括章节ID、所属章节、索引、源文本字符数和是否强制刷新
        tracing::info!(
            section = %section.id,
            chapter = %section.chapter_id,
            section_idx = section.section_idx,
            source_scalar_count = section.source_text.chars().count(),
            force_refresh,
            "translating section",
        );

        // 计算术语表版本号，用于缓存失效判断
        let glossary_version = compute_glossary_version(self.db, user_id, &section.novel_id).await;
        // 构建术语表文本，包含用户定义的翻译术语对照
        let glossary_text = self.build_glossary_text(user_id, &section.novel_id, false).await?;
        // 构建当前章节的上下文（前一个章节的末尾文本），帮助翻译模型保持连贯性
        let context_before = self.build_context_before_for_section(section).await?;

        // 记录翻译上下文准备情况的调试信息
        tracing::debug!(
            section = %section.id,
            glossary_version,
            glossary_entries = !glossary_text.is_empty(),
            context_scalar_count = context_before.chars().count(),
            "translation context prepared",
        );

        // 构建翻译提供者的请求对象，包含所有翻译所需的参数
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

        // 调用翻译提供者进行翻译，内置重试机制（最多重试3次）
        let provider_response = self.call_with_retry(provider_request).await?;

        // 记录翻译完成信息，包括翻译结果的字符数
        tracing::info!(
            section = %section.id,
            result_scalar_count = provider_response.translated_text.chars().count(),
            "translation completed",
        );

        // 将翻译结果写入缓存，以便后续相同请求可以直接命中缓存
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

        // 返回翻译响应，标记为非缓存命中
        Ok(TranslationResponse {
            translated_text: provider_response.translated_text,
            cache_hit: false,
            provider: provider_name.to_string(),
            model: model.to_string(),
        })
    }

    /// NOTE: Prefer using `AgentKind::translate()` via the agent module.
    /// This method is retained for backward compatibility.
    ///
    /// Translate a chapter title. Uses a simple, focused prompt.
    /// No cache/glossary/context — title translation is lightweight and idempotent.
    pub async fn translate_title(
        &self,
        title: &str,
        source_lang: &str,
        target_lang: &str,
        model: &str,
        temperature: f32,
        extra_params: &serde_json::Value,
    ) -> AppResult<String> {
        let system_prompt = format!(
            "You are a professional translator. Translate the following chapter title from {} into {}. Output ONLY the translated title, nothing else.",
            source_lang, target_lang,
        );

        let request = ProviderRequest {
            source_text: title.to_string(),
            direction: format!("{} -> {}", source_lang, target_lang),
            model: model.to_string(),
            temperature,
            system_prompt,
            glossary_text: String::new(),
            context_before: String::new(),
            extra_params: extra_params.clone(),
        };

        let response = self.call_with_retry(request).await?;
        Ok(response.translated_text.trim().to_string())
    }

    async fn build_context_before_for_section(
        &self,
        section: &entities::chapter_sections::Model,
    ) -> AppResult<String> {
        build_context_before_for_section(self.db, section).await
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
                    tracing::warn!(
                        "translation attempt {} failed: {}, retrying in {:?}",
                        attempts,
                        e,
                        delay
                    );
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
            }
        }
    }

    async fn build_glossary_text(&self, user_id: &str, novel_id: &str, premium_mode: bool) -> AppResult<String> {
        build_glossary_text(self.db, user_id, novel_id, premium_mode).await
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

/// Detect the source language of a novel by sampling text from its chapter sections.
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
    // COUNT → OFFSET/LIMIT: only load ~5 rows instead of all sections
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
        .col_expr(entities::novels::Column::UpdatedAt, Expr::value(now))
        .filter(entities::novels::Column::Id.eq(novel_id))
        .exec(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(detected)
}
