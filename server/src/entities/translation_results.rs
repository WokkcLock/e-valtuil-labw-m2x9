use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_results")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub section_id: String,
    pub novel_id: String,
    pub direction: String,
    pub model_provider: String,
    pub model_name: String,
    pub prompt_version: i64,
    pub glossary_version: i64,
    pub source_text_hash: String,
    pub translated_text: String,
    pub cache_key: String,
    pub status: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::chapter_sections::Entity",
        from = "Column::SectionId",
        to = "super::chapter_sections::Column::Id"
    )]
    Section,
}

impl ActiveModelBehavior for ActiveModel {}
