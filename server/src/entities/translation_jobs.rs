use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_jobs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub status: String,
    pub retry_count: i64,
    pub max_retries: i64,
    pub last_error_message: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub job_kind: String,
    pub checkpoint_json: String,
    pub attempt_total: i64,
    pub attempt_done: i64,
    pub last_error_code: Option<String>,
    /// 翻译模式: 'fast'（边看边翻）| 'premium'（精翻）
    pub mode: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
