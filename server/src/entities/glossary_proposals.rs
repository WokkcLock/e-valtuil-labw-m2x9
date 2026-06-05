use sea_orm::entity::prelude::*;

/// 翻译术语提案（精翻模式专用）。
///
/// Agent（Bootstrap / Translator / Reviewer）在翻译过程中提议的新术语暂存于此。
/// 经章末 GlossaryCurator 裁决后：
/// - status → 'accepted': 复制到 glossary_entries 表（origin 保留 agent 标识）
/// - status → 'rejected': 保留在此表用于审计
/// - status → 'escalated': 需人工介入
///
/// 关联关系（逻辑外键，未在 DB 层声明）：
/// - novel_id → novels.id
/// - chapter_id → chapters.id（该提案产生自哪一章，可为 NULL 表示全书级）
///
/// 生命周期：pending → accepted/rejected/escalated
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "glossary_proposals")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub novel_id: String,
    pub chapter_id: Option<String>,
    pub source_term: String,
    pub proposed_target: String,
    /// 术语类型: 'person' | 'place' | 'term' | 'style' | 'alias'
    pub term_type: String,
    /// 提案来源: 'translator_agent' | 'bootstrap_agent' | 'review_agent' 等
    pub origin: String,
    /// agent 给出的理由
    pub reason: Option<String>,
    /// 提案状态: 'pending' | 'accepted' | 'rejected' | 'escalated'
    pub status: String,
    pub created_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
