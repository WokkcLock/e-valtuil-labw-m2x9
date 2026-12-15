use sea_orm::entity::prelude::*;

/// 流水线装载：某用户给某条流水线的某个 LLM 槽位绑定的 provider 与 model。
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "user_pipeline_bindings")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub user_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub pipeline_name: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub slot: String,
    pub provider_id: String,
    /// NULL = 用 provider 的 default_model
    pub model: Option<String>,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
