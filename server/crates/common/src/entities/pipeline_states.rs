use sea_orm::entity::prelude::*;

/// 多流水线私有中间态隔离存储表。
///
/// 按 `(novel_id, pipeline_name, scope_type, scope_id, state_key)` 唯一键隔离，
/// 承载各翻译流水线强类型中间状态的 JSON 序列化快照。
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "pipeline_states")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub id: i64,
    pub novel_id: String,
    pub pipeline_name: String,
    pub scope_type: String,
    pub scope_id: String,
    pub state_key: String,
    pub payload_json: String,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
