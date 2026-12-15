use sea_orm::entity::prelude::*;

/// 用户自己维护的 LLM provider（api_key 明文存储）。
#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "user_llm_providers")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub name: String,
    /// provider 类型：openai_chat / openai_responses
    pub kind: String,
    pub base_url: String,
    pub api_key: String,
    pub chat_path: String,
    pub headers_json: String,
    pub timeout_seconds: i64,
    pub stream: bool,
    pub default_model: String,
    pub default_temperature: f32,
    /// model 级覆盖：JSON 对象，结构同 common::config::LlmModelConfig
    pub models_json: String,
    pub bootstrap_segment_size: i64,
    pub translation_segment_size: i64,
    pub rate_limit_per_min: Option<i64>,
    pub max_concurrency: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
