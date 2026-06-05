use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "chapters")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub novel_id: String,
    #[sea_orm(column_name = "idx")]
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_hash: String,
    pub normalized_text: String,
    pub source_text_scalar_count: i64,
    pub is_prefetch: bool,
    pub translated_title: Option<String>,
    /// 精翻模式章级状态: NULL=未处理 | 'pending' | 'translating' | 'draft_ready' | 'reviewing' | 'approved' | 'failed'
    pub premium_status: Option<String>,
    /// 章节摘要，由 BootstrapAgent 一次性产出
    pub summary: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::novels::Entity",
        from = "Column::NovelId",
        to = "super::novels::Column::Id"
    )]
    Novel,
}

impl Related<super::novels::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Novel.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
