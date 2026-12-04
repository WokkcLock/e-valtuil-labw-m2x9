use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "chapter_sections")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub chapter_id: String,
    pub novel_id: String,
    #[sea_orm(column_name = "idx")]
    pub section_idx: i64,
    pub source_text_scalar_start: i64,
    pub source_text_scalar_end: i64,
    pub source_text: String,
    pub source_text_scalar_count: i64,
    pub status: String,
    /// section 级译文（premium pipeline 内部状态，最终不直接对外）
    pub translation_text: String,
    /// section 级翻译状态，取值见 `contants::chapter_section_status`：
    /// no_translate / tranlate_running / translate_done
    pub translation_status: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::chapters::Entity",
        from = "Column::ChapterId",
        to = "super::chapters::Column::Id"
    )]
    Chapter,
    #[sea_orm(
        belongs_to = "super::novels::Entity",
        from = "Column::NovelId",
        to = "super::novels::Column::Id"
    )]
    Novel,
}

impl Related<super::chapters::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Chapter.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
