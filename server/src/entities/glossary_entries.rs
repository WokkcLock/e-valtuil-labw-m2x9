use sea_orm::entity::prelude::*;

/// 翻译术语表条目（替代原 translation_glossary 表）。
///
/// 统一存储用户术语、bootstrap 分析产出的术语、以及精翻流程中 agent 提议并经裁决的术语。
/// 两种翻译模式（fast/premium）共享此表，通过 origin 和 status 字段区分可见范围：
/// - fast mode（边看边翻）：仅读取 origin='user' 且 status IN ('approved','frozen') 的条目
/// - premium mode（精翻）：读取所有 status IN ('approved','frozen') 的条目
///
/// 关联关系（逻辑外键，未在 DB 层声明）：
/// - user_id → users.id
/// - scope_type='global' 时 scope_id 为 NULL（全局词条）
/// - scope_type='series' 时 scope_id → series.id（跨书共享术语）
/// - scope_type='novel' 时 scope_id → novels.id
/// - scope_type='chapter' 时 scope_id → chapters.id
///
/// 与 glossary_proposals 的关系：
/// - agent 在翻译过程中提议新术语 → 先写入 glossary_proposals（status='pending'）
/// - 章末 GlossaryCurator 裁决通过后 → 复制到本表（origin 保留 agent 标识）
/// - 用户直接创建的词条 → 直接写入本表（origin='user', status='approved'）
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "glossary_entries")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    /// 作用域类型: 'global' | 'series' | 'novel' | 'chapter'
    pub scope_type: String,
    /// 作用域目标 ID: novel_id / chapter_id，global 时为 NULL
    pub scope_id: Option<String>,
    /// 源语言术语，可为 NULL（风格规则类条目无 source_term）
    pub source_term: Option<String>,
    /// 目标语言术语，可为 NULL（纯描述性条目）
    pub target_term: Option<String>,
    /// 术语类型: 'person' | 'place' | 'term' | 'style' | 'alias'
    pub term_type: String,
    /// 手写时 LLM 直接读此字段；NULL 则业务层从 source/target/description 自动渲染
    pub prompt_hint: Option<String>,
    /// 补充说明（角色背景、使用场合等），渲染进 prompt
    pub description: Option<String>,
    /// 条目状态: 'approved' | 'frozen' | 'rejected' | 'superseded'
    pub status: String,
    /// 条目来源: 'user' | 'bootstrap_agent' | 'review_agent' | 'manual'
    pub origin: String,
    /// 优先级，越大越优先进入 chunk 子集注入
    pub priority: i64,
    /// 内部备注，不进 prompt
    pub note: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
