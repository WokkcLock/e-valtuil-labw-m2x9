pub mod default;
pub mod react;

use std::collections::HashMap;
use sea_orm::DatabaseConnection;
use crate::error::AppResult;
use super::providers::TranslateProvider;
pub use default::DefaultTranslationAgent;

/// Agent 工厂配置
pub struct AgentConfig {
    pub db: DatabaseConnection,
    pub user_id: String,
    pub novel_id: String,
    pub provider: Box<dyn TranslateProvider>,
    pub model: String,
    pub temperature: f32,
    pub extra_params: serde_json::Value,
}

/// 翻译 Agent 枚举
pub enum AgentEnum {
    Default(DefaultTranslationAgent),
    // 在此添加自定义变体（如 ReactTranslator）
}

impl AgentEnum {
    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        match self {
            AgentEnum::Default(agent) => {
                agent.translate(inputs, source_lang, target_lang).await
            }
        }
    }
}

/// 创建默认 agent
pub fn create_default_agent(config: AgentConfig) -> AgentEnum {
    AgentEnum::Default(DefaultTranslationAgent::new(config))
}
