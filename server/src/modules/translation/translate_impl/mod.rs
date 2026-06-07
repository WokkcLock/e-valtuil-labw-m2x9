pub mod default;

use std::collections::HashMap;
use std::sync::Arc;
use sea_orm::DatabaseConnection;
use crate::error::AppResult;
use crate::modules::translation::llm_client::LlmClient;
pub use default::DefaultTranslationAgent;

/// 翻译器工厂配置
pub struct TranslatorConfig {
    pub db: DatabaseConnection,
    pub user_id: String,
    pub novel_id: String,
    pub llm: Arc<LlmClient>,
}

/// 翻译器枚举
pub enum TranslatorEnum {
    Default(DefaultTranslationAgent),
}

impl TranslatorEnum {
    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        match self {
            TranslatorEnum::Default(agent) => {
                agent.translate(inputs, source_lang, target_lang).await
            }
        }
    }
}

/// 创建默认翻译器
pub fn create_default_translator(config: TranslatorConfig) -> TranslatorEnum {
    TranslatorEnum::Default(DefaultTranslationAgent::new(config))
}
