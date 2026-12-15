use sea_orm::entity::prelude::*;

/// 按 (chapter_id, pipeline_name) 隔离的整章译文。
///
/// 每条流水线对同一章各存一份最终译文；阅读器按当前流水线名读取。
/// 中间态不入此表，存 `pipeline_states`。
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "chapter_translations")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub chapter_id: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub pipeline_name: String,
    pub translation_text: String,
    pub translation_doc_json: String,
    /// 翻译状态，取值见 `constants::chapter_status`
    pub translation_status: String,
    pub translated_title: Option<String>,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::chapters::Entity",
        from = "Column::ChapterId",
        to = "super::chapters::Column::Id",
        on_delete = "Cascade"
    )]
    Chapter,
}

impl Related<super::chapters::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Chapter.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
