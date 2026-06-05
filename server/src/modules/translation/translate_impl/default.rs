use std::collections::HashMap;
use sea_orm::{DatabaseConnection, EntityTrait};
use crate::error::{AppError, AppResult};
use crate::modules::translation::providers::TranslateProvider;
use super::TranslatorConfig;

/// 默认翻译器 —— 封装现有 TranslationService 逻辑
pub struct DefaultTranslationAgent {
    db: DatabaseConnection,
    user_id: String,
    novel_id: String,
    provider: Box<dyn TranslateProvider>,
    model: String,
    temperature: f32,
    extra_params: serde_json::Value,
}

impl DefaultTranslationAgent {
    pub fn new(config: TranslatorConfig) -> Self {
        Self {
            db: config.db,
            user_id: config.user_id,
            novel_id: config.novel_id,
            provider: config.provider,
            model: config.model,
            temperature: config.temperature,
            extra_params: config.extra_params,
        }
    }

    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        let mut results = HashMap::new();

        // 按 ID 前缀区分 section (s_) 和 title (其他)
        let mut section_inputs: Vec<(String, String)> = Vec::new();
        let mut title_inputs: Vec<(String, String)> = Vec::new();

        for (id, text) in inputs {
            if id.starts_with("s_") {
                section_inputs.push((id, text));
            } else {
                title_inputs.push((id, text));
            }
        }

        // 翻译标题
        for (chapter_id, title) in &title_inputs {
            match self.translate_title(title, source_lang, target_lang).await {
                Ok(translated) => {
                    results.insert(chapter_id.clone(), translated);
                }
                Err(e) => {
                    tracing::warn!("agent title translation error for {}: {:?}", chapter_id, e);
                    return Err(e);
                }
            }
        }

        // 翻译 sections
        for (section_id, source_text) in &section_inputs {
            match self
                .translate_section_text(section_id, source_text, source_lang, target_lang)
                .await
            {
                Ok(translated) => {
                    results.insert(section_id.clone(), translated);
                }
                Err(e) => {
                    tracing::warn!("agent section translation error for {}: {:?}", section_id, e);
                    return Err(e);
                }
            }
        }

        Ok(results)
    }

    async fn translate_title(
        &self,
        title: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<String> {
        let system_prompt = format!(
            "You are a professional translator. Translate the following chapter title from {} into {}. Output ONLY the translated title, nothing else.",
            source_lang, target_lang,
        );

        let request = crate::modules::translation::models::ProviderRequest {
            source_text: title.to_string(),
            direction: format!("{} -> {}", source_lang, target_lang),
            model: self.model.clone(),
            temperature: self.temperature,
            system_prompt,
            glossary_text: String::new(),
            context_before: String::new(),
            extra_params: self.extra_params.clone(),
        };

        let response = self.call_with_retry(request).await?;
        Ok(response.translated_text.trim().to_string())
    }

    async fn translate_section_text(
        &self,
        section_id: &str,
        source_text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<String> {
        // 构建 glossary
        let glossary_text =
            crate::modules::translation::service::build_glossary_text(&self.db, &self.user_id, &self.novel_id, false).await?;

        // 查询 section 元数据以构建上下文
        let context_before = self.build_context_for_section(section_id).await?;

        // 构建 prompt
        let system_prompt = crate::modules::translation::service::build_system_prompt(source_lang, target_lang);

        let request = crate::modules::translation::models::ProviderRequest {
            source_text: source_text.to_string(),
            direction: format!("{} -> {}", source_lang, target_lang),
            model: self.model.clone(),
            temperature: self.temperature,
            system_prompt,
            glossary_text,
            context_before,
            extra_params: self.extra_params.clone(),
        };

        let response = self.call_with_retry(request).await?;
        Ok(response.translated_text)
    }

    async fn call_with_retry(
        &self,
        request: crate::modules::translation::models::ProviderRequest,
    ) -> AppResult<crate::modules::translation::models::ProviderResponse> {
        let mut attempts = 0;
        let max_attempts = 3;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            let resp = self.provider.translate(request.clone()).await;
            match resp {
                Ok(resp) => return Ok(resp),
                Err(e) => {
                    attempts += 1;
                    if attempts >= max_attempts {
                        return Err(e);
                    }
                    tracing::warn!(
                        "agent translation attempt {} failed: {}, retrying in {:?}",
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

    async fn build_context_for_section(&self, section_id: &str) -> AppResult<String> {
        // 查询 section 元数据
        let section = crate::entities::chapter_sections::Entity::find_by_id(section_id)
            .one(&self.db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .ok_or_else(|| AppError::NotFound(format!("section {} not found", section_id)))?;

        // 复用 service 层的上下文构建逻辑
        crate::modules::translation::service::build_context_before_for_section(&self.db, &section).await
    }
}
