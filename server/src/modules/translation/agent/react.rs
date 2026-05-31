use std::collections::HashMap;
use sea_orm::{DatabaseConnection, EntityTrait};
use crate::error::{AppError, AppResult};
use crate::modules::translation::providers::TranslateProvider;
use super::AgentConfig;

/// 默认翻译 Agent —— 封装现有 TranslationService 逻辑
pub struct ReactTranslationAgent {
    db: DatabaseConnection,
    user_id: String,
    novel_id: String,
    provider: Box<dyn TranslateProvider>,
    model: String,
    temperature: f32,
    extra_params: serde_json::Value,
}

impl ReactTranslationAgent {
        pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {

        todo!()
    }
}
