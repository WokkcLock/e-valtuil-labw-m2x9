use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "translation_jobs")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub user_id: String,
    pub novel_id: String,
    pub status: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub job_kind: String,
    pub checkpoint_json: String,
    pub pipeline_name: String,
    /// 运行模式，取值见 `constants::premium_job_mode`：translate / bootstrap / glossary / retranslate
    pub mode: String,
    /// 当前阶段（自由文本），常见值见 `constants::premium_job_stage`
    pub stage: String,
    pub progress_total: i64,
    pub progress_done: i64,
    pub progress_unit: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
