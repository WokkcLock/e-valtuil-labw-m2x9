use std::collections::HashMap;
use std::sync::Arc;
use sea_orm::EntityTrait;
use crate::error::{AppError, AppResult};
use crate::modules::translation::llm_client::{LlmClient, LlmMessage, LlmRequest};
use super::TranslatorConfig;

/// 默认翻译器 —— 封装现有 TranslationService 逻辑
pub struct DefaultTranslationAgent {
    db: sea_orm::DatabaseConnection,
    user_id: String,
    novel_id: String,
    llm: Arc<LlmClient>,
    extra_params: serde_json::Value,
}

impl DefaultTranslationAgent {
    pub fn new(config: TranslatorConfig) -> Self {
        Self {
            db: config.db,
            user_id: config.user_id,
            novel_id: config.novel_id,
            llm: config.llm,
            extra_params: serde_json::json!({}),
        }
    }

    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        let mut results = HashMap::new();

        let mut section_inputs: Vec<(String, String)> = Vec::new();
        let mut title_inputs: Vec<(String, String)> = Vec::new();

        for (id, text) in inputs {
            if id.starts_with("s_") {
                section_inputs.push((id, text));
            } else {
                title_inputs.push((id, text));
            }
        }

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

        let request = LlmRequest {
            messages: vec![
                LlmMessage::system(system_prompt),
                LlmMessage::user(title.to_string()),
            ],
            extra_params: self.extra_params.clone(),
        };

        let result = self.llm.complete(&request).await
            .map_err(|e| AppError::Internal(e))?;
        Ok(result.trim().to_string())
    }

    async fn translate_section_text(
        &self,
        section_id: &str,
        source_text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<String> {
        let glossary_text =
            crate::modules::translation::service::build_glossary_text(&self.db, &self.user_id, &self.novel_id, false).await?;
        let context_before = self.build_context_for_section(section_id).await?;
        let system_prompt = crate::modules::translation::service::build_system_prompt(source_lang, target_lang);

        let direction = format!("{} -> {}", source_lang, target_lang);
        let mut messages = vec![LlmMessage::system(system_prompt)];
        if !glossary_text.is_empty() {
            messages.push(LlmMessage::system(format!("Glossary:\n{}", glossary_text)));
        }
        if !context_before.is_empty() {
            messages.push(LlmMessage::assistant(format!("Previous context:\n{}", context_before)));
        }
        messages.push(LlmMessage::user(format!(
            "Translate the following text (direction: {}):\n\n{}",
            direction, source_text
        )));

        let request = LlmRequest {
            messages,
            extra_params: self.extra_params.clone(),
        };

        let result = self.llm.complete(&request).await
            .map_err(|e| AppError::Internal(e))?;
        Ok(result)
    }

    async fn build_context_for_section(&self, section_id: &str) -> AppResult<String> {
        let section = crate::entities::chapter_sections::Entity::find_by_id(section_id)
            .one(&self.db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .ok_or_else(|| AppError::NotFound(format!("section {} not found", section_id)))?;

        crate::modules::translation::service::build_context_before_for_section(&self.db, &section).await
    }
}
