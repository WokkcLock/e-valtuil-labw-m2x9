mod bootstrap_agent;

use std::sync::Arc;

use crate::config::Config;
use crate::contants::job_status::premium_job_status;
use crate::entities;
use crate::entities::chapter_sections as OrmSection;
use crate::entities::chapters as OrmChapter;
use crate::entities::translation_jobs as OrmTranslationJob;
use crate::modules::translation::llm_client::LlmClient;
use anyhow::Result;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect,
};

pub use bootstrap_agent::{BootStrapAgent, BootstrapAnalysis, ChapterSegment, CheckpointState};

pub struct BootStrapNode {
    db: DatabaseConnection,
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
}

impl BootStrapNode {
    pub fn new(db: DatabaseConnection, llm_client: Arc<LlmClient>, config: Arc<Config>) -> Self {
        Self {
            db,
            llm_client,
            config,
        }
    }
}

impl BootStrapNode {
    /// 查询并采样章节 id，直接返回可 for 循环的迭代器。
    /// 采样策略：前3章 + 中间均匀分布 + 尾章，共最多 max_chapters 章。
    async fn sampled_chapter_ids(
        &self,
        novel_id: &str,
        max_chapters: usize,
    ) -> Result<impl Iterator<Item = String>> {
        let all_ids: Vec<String> = OrmChapter::Entity::find()
            .filter(OrmChapter::Column::NovelId.eq(novel_id))
            .select_only()
            .column(OrmChapter::Column::Id)
            .order_by_asc(OrmChapter::Column::ChapterIdx)
            .into_tuple::<(String,)>()
            .all(&self.db)
            .await?
            .into_iter()
            .map(|r| r.0)
            .collect();

        let total = all_ids.len();
        let indices: Vec<usize> = if total == 0 {
            vec![]
        } else if total <= max_chapters {
            (0..total).collect()
        } else {
            let mut idx = vec![0usize, 1, 2];
            let mid_count = max_chapters.saturating_sub(4);
            for k in 0..mid_count {
                idx.push(3 + (total - 4) * k / mid_count.max(1));
            }
            idx.push(total - 1);
            idx.sort_unstable();
            idx.dedup();
            idx
        };

        tracing::debug!(
            novel_id,
            total_chapters = total,
            sampled = indices.len(),
            "bootstrap: sampling plan"
        );

        Ok(indices.into_iter().map(move |i| all_ids[i].clone()))
    }

    /// 取指定章节的 section 原文，按 `segment_size` 累积后拆分为多组。
    /// 每组合计 scalar 数逼近但不超过 `segment_size`，单个超限的 section 单独成组。
    async fn fetch_chapter_sections(
        &self,
        chapter_id: &str,
        segment_size: usize,
    ) -> Result<Vec<ChapterSegment>> {
        let rows: Vec<(String, String)> = OrmSection::Entity::find()
            .filter(OrmSection::Column::ChapterId.eq(chapter_id))
            .filter(OrmSection::Column::Status.eq("active"))
            .order_by_asc(OrmSection::Column::SectionIdx)
            .select_only()
            .column(OrmSection::Column::Id)
            .column(OrmSection::Column::SourceText)
            .into_tuple::<(String, String)>()
            .all(&self.db)
            .await?;

        let mut segments: Vec<ChapterSegment> = Vec::new();
        let mut buf = String::new();
        let mut buf_ids: Vec<String> = Vec::new();
        let mut buf_scalars = 0usize;

        for (id, text) in rows {
            let scalars = text.chars().count();

            if scalars >= segment_size {
                if !buf.is_empty() {
                    segments.push(ChapterSegment {
                        section_ids: std::mem::take(&mut buf_ids),
                        text: std::mem::take(&mut buf),
                    });
                    buf_scalars = 0;
                }
                tracing::debug!(
                    chapter_id,
                    scalars,
                    segment_size,
                    "bootstrap: oversized section, single segment"
                );
                segments.push(ChapterSegment {
                    section_ids: vec![id],
                    text,
                });
                continue;
            }

            if buf_scalars + scalars > segment_size && !buf.is_empty() {
                segments.push(ChapterSegment {
                    section_ids: std::mem::take(&mut buf_ids),
                    text: std::mem::take(&mut buf),
                });
                buf_scalars = 0;
            }

            if !buf.is_empty() {
                buf.push('\n');
            }
            buf.push_str(&text);
            buf_scalars += scalars;
            buf_ids.push(id);
        }
        if !buf.is_empty() {
            segments.push(ChapterSegment {
                section_ids: buf_ids,
                text: buf,
            });
        }

        tracing::debug!(
            chapter_id,
            segment_count = segments.len(),
            segment_size,
            "bootstrap: chapter split into segments"
        );
        Ok(segments)
    }

    pub async fn do_bootstrap(&self, novel_id: &str) -> Result<()> {
        let segment_size = self.llm_client.segment_size;
        tracing::debug!(novel_id, segment_size, "bootstrap: start");

        let (job_id, mut checkpoint, analysis_state) = self.init_checkpoint(novel_id).await?;

        let mut agent =
            BootStrapAgent::new_with_state(Arc::clone(&self.llm_client), analysis_state);

        let chapter_ids: Vec<String> = self.sampled_chapter_ids(novel_id, 15).await?.collect();
        tracing::debug!(
            novel_id,
            total_chapters = chapter_ids.len(),
            "bootstrap: sampled chapter IDs"
        );
        let mut skip_to = checkpoint.current_chapter_id.clone();

        for (chapter_idx, chapter_id) in chapter_ids.into_iter().enumerate() {
            if let Some(ref skip_id) = skip_to {
                if skip_id != &chapter_id {
                    continue;
                }
                skip_to = None;
            }

            let segments = self
                .fetch_chapter_sections(&chapter_id, segment_size)
                .await?;
            if segments.is_empty() {
                continue;
            }

            checkpoint.current_chapter_id = Some(chapter_id.clone());

            let start_idx = checkpoint
                .last_completed_section_id
                .as_ref()
                .and_then(|last_id| {
                    segments
                        .iter()
                        .position(|seg| seg.section_ids.contains(last_id))
                })
                .map(|idx| idx + 1)
                .unwrap_or(0);

            for (sec_idx, seg) in segments[start_idx..].iter().enumerate() {
                tracing::debug!(
                    chapter_id,
                    seg_index = sec_idx + start_idx,
                    seg_text_len = seg.text.len(),
                    "bootstrap: running section"
                );
                agent
                    .run_section(chapter_idx, sec_idx + start_idx, &seg.text)
                    .await?;

                if let Some(s) = agent.state() {
                    checkpoint.analysis = s.clone();
                }
                checkpoint.last_completed_section_id = seg.section_ids.last().cloned();
                Self::save_checkpoint(&self.db, &job_id, &checkpoint).await?;
            }

            checkpoint.last_completed_section_id = None;
            Self::save_checkpoint(&self.db, &job_id, &checkpoint).await?;
            tracing::debug!(
                chapter_id,
                "bootstrap: chapter complete, section anchor cleared"
            );
        }

        // 全部完成：清空进度锚点，标记 job 为 done
        checkpoint.current_chapter_id = None;
        Self::save_checkpoint(&self.db, &job_id, &checkpoint).await?;
        Self::finish_bootstrap(&self.db, &job_id).await?;
        tracing::info!(novel_id, "bootstrap: complete");
        Ok(())
    }

    /// 查找已有 job 或创建新 job，返回 (job_id, checkpoint, analysis_state)
    async fn init_checkpoint(
        &self,
        novel_id: &str,
    ) -> Result<(
        String,
        CheckpointState,
        Option<bootstrap_agent::BootstrapState>,
    )> {
        let existing_job = OrmTranslationJob::Entity::find()
            .filter(OrmTranslationJob::Column::NovelId.eq(novel_id))
            .filter(OrmTranslationJob::Column::Status.eq(premium_job_status::BOOTSRAP))     // 仅还在bootstrap状态的job有效
            .one(&self.db)
            .await?;

        match existing_job {
            Some(job) => {
                let cp = parse_checkpoint_json_str(&job.checkpoint_json)?;
                tracing::debug!(
                    novel_id,
                    job_id = job.id,
                    checkpoint_chapter = ?cp.current_chapter_id,
                    has_analysis = !cp.analysis.source_language.is_empty(),
                    "bootstrap: loaded checkpoint from existing job"
                );
                let analysis_state = if cp.analysis.source_language.is_empty()
                    && cp.analysis.characters.is_empty()
                    && cp.analysis.terminology.is_empty()
                {
                    None
                } else {
                    Some(cp.analysis.clone())
                };
                Ok((job.id, cp, analysis_state))
            }
            None => {
                let job_id = uuid::Uuid::new_v4().to_string();
                let now = chrono::Utc::now().timestamp();
                let new_job = OrmTranslationJob::ActiveModel {
                    id: Set(job_id.clone()),
                    user_id: Set(String::new()),
                    novel_id: Set(novel_id.to_string()),
                    status: Set("bootstrap".to_string()),
                    retry_count: Set(0),
                    max_retries: Set(0),
                    last_error_message: Set(None),
                    created_at: Set(now),
                    updated_at: Set(now),
                    job_kind: Set("premium".to_string()),
                    checkpoint_json: Set(String::new()),
                    attempt_total: Set(0),
                    attempt_done: Set(0),
                    last_error_code: Set(None),
                };
                new_job.insert(&self.db).await?;
                tracing::info!(novel_id, job_id, "bootstrap: created new job for fresh run");
                Ok((job_id, CheckpointState::default(), None))
            }
        }
    }

    /// bootstrap 完成，将 job 状态改为 running，准备进入正式翻译
    async fn finish_bootstrap(db: &DatabaseConnection, job_id: &str) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        OrmTranslationJob::Entity::update_many()
            .col_expr(
                OrmTranslationJob::Column::Status,
                Expr::value(premium_job_status::RUNNING),
            )
            .col_expr(OrmTranslationJob::Column::UpdatedAt, Expr::value(now))
            .filter(OrmTranslationJob::Column::Id.eq(job_id))
            .exec(db)
            .await?;

        // todo: 插入glossary表
        Ok(())
    }

    /// 将 CheckpointState 序列化后写入 translation_jobs.checkpoint_json
    async fn save_checkpoint(
        db: &DatabaseConnection,
        job_id: &str,
        state: &CheckpointState,
    ) -> Result<()> {
        let json = serde_json::to_string(state)?;
        let now = chrono::Utc::now().timestamp();
        entities::translation_jobs::Entity::update_many()
            .col_expr(
                entities::translation_jobs::Column::CheckpointJson,
                Expr::value(json),
            )
            .col_expr(
                entities::translation_jobs::Column::UpdatedAt,
                Expr::value(now),
            )
            .filter(entities::translation_jobs::Column::Id.eq(job_id))
            .exec(db)
            .await?;
        Ok(())
    }
}

/// 从 translation_jobs.checkpoint_json 反序列化 CheckpointState
fn parse_checkpoint_json_str(json: &str) -> Result<CheckpointState> {
    if json.is_empty() || json == "[]" || json == "null" {
        return Ok(CheckpointState::default());
    }
    Ok(serde_json::from_str(json)?)
}
