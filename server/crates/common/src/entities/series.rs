use sea_orm::entity::prelude::*;

/// 系列小说分组。
///
/// 将多本 novels 关联到同一个系列，支持跨书术语共享。
/// 关联关系（逻辑外键，未在 DB 层声明）：
/// - user_id → users.id
/// - novels.series_id → series.id
///
/// glossary_entries 中 scope_type='series' 时 scope_id → series.id
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "series")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub name: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::users::Entity",
        from = "Column::UserId",
        to = "super::users::Column::Id"
    )]
    User,
}

impl Related<super::users::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::User.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
