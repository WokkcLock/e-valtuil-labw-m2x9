mod bootstrap_agent;

use std::sync::Arc;

use crate::config::Config;
use crate::entities;
use crate::entities::chapter_sections as OrmSection;
use crate::entities::chapters as OrmChapter;
use crate::entities::translation_jobs as OrmTranslationJob;
use crate::modules::translation::llm_client::LlmClient;
use anyhow::Result;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};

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

        // 自动检查是否有已有 job，实现对外透明的断点续传
        let existing_job = OrmTranslationJob::Entity::find()
            .filter(OrmTranslationJob::Column::NovelId.eq(novel_id))
            .one(&self.db)
            .await?;
        tracing::debug!(novel_id, has_existing_job = existing_job.is_some(), "bootstrap: checked existing job");

        let (job_id_opt, mut checkpoint) = match &existing_job {
            Some(job) => {
                let cp = Self::load_checkpoint(&job.checkpoint_json)?;
                tracing::debug!(
                    novel_id,
                    job_id = job.id,
                    checkpoint_chapter = ?cp.current_chapter_id,
                    checkpoint_last_section = ?cp.last_completed_section_id,
                    has_analysis = !cp.analysis.source_language.is_empty(),
                    "bootstrap: loaded checkpoint from existing job"
                );
                if cp.current_chapter_id.is_some() {
                    tracing::info!(novel_id, job_id = job.id, "bootstrap: resuming from checkpoint");
                }
                (Some(job.id.clone()), cp)
            }
            None => {
                tracing::info!(novel_id, "bootstrap: starting fresh (no existing job)");
                (None, CheckpointState::default())
            }
        };

        let analysis_state = if checkpoint.analysis.source_language.is_empty()
            && checkpoint.analysis.characters.is_empty()
            && checkpoint.analysis.terminology.is_empty()
        {
            tracing::debug!(novel_id, "bootstrap: no prior analysis state, starting from scratch");
            None
        } else {
            tracing::debug!(
                novel_id,
                lang = %checkpoint.analysis.source_language,
                char_count = checkpoint.analysis.characters.len(),
                term_count = checkpoint.analysis.terminology.len(),
                "bootstrap: resuming with existing analysis state"
            );
            Some(checkpoint.analysis.clone())
        };

        let mut agent = BootStrapAgent::new_with_state(Arc::clone(&self.llm_client), analysis_state);

        let chapter_ids: Vec<String> = self.sampled_chapter_ids(novel_id, 15).await?.collect();
        tracing::debug!(novel_id, total_chapters = chapter_ids.len(), "bootstrap: sampled chapter IDs");
        // 恢复锚点：到达此 chapter_id 后清空，后续章节正常处理
        let mut skip_to = checkpoint.current_chapter_id.clone();
        tracing::debug!(novel_id, skip_to = ?skip_to, "bootstrap: skip-to anchor set");

        for (chapter_idx, chapter_id) in chapter_ids.into_iter().enumerate() {
            if let Some(ref skip_id) = skip_to {
                if skip_id != &chapter_id {
                    tracing::debug!(chapter_id, "bootstrap: skipping completed chapter");
                    continue;
                }
                // 已到达恢复点，清空锚点，后续章节不再跳过
                tracing::debug!(chapter_id, "bootstrap: reached resume anchor, clearing skip-to");
                skip_to = None;
            }

            let segments = self.fetch_chapter_sections(&chapter_id, segment_size).await?;
            if segments.is_empty() {
                tracing::debug!(chapter_id, "bootstrap: chapter has no sections, skipping");
                continue;
            }

            checkpoint.current_chapter_id = Some(chapter_id.clone());

            // 在恢复章节内，从上次完成的 segment 之后继续
            let start_idx = checkpoint
                .last_completed_section_id
                .as_ref()
                .and_then(|last_id| {
                    segments.iter().position(|seg| seg.section_ids.contains(last_id))
                })
                .map(|idx| idx + 1)
                .unwrap_or(0);
            tracing::debug!(
                chapter_id,
                total_segments = segments.len(),
                start_idx,
                "bootstrap: segment range for chapter"
            );

            for (sec_idx, seg) in segments[start_idx..].iter().enumerate() {
                tracing::debug!(
                    chapter_id,
                    seg_index = sec_idx + start_idx,
                    seg_text_len = seg.text.len(),
                    section_ids = ?seg.section_ids,
                    "bootstrap: running section"
                );
                agent.run_section(chapter_idx, sec_idx + start_idx, &seg.text).await?;

                if let Some(s) = agent.state() {
                    checkpoint.analysis = s.clone();
                }
                checkpoint.last_completed_section_id = seg.section_ids.last().cloned();
                if let Some(ref job_id) = job_id_opt {
                    Self::save_checkpoint(&self.db, job_id, &checkpoint).await?;
                }
                tracing::debug!(
                    chapter_id,
                    seg_index = sec_idx + start_idx,
                    last_section_id = ?checkpoint.last_completed_section_id,
                    "bootstrap: section done, checkpoint saved"
                );
            }

            // 本章完成：清除 section 锚点
            checkpoint.last_completed_section_id = None;
            if let Some(ref job_id) = job_id_opt {
                Self::save_checkpoint(&self.db, job_id, &checkpoint).await?;
            }
            tracing::debug!(chapter_id, "bootstrap: chapter complete, section anchor cleared");
        }

        tracing::info!(novel_id, "bootstrap: complete");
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

    /// 从 translation_jobs.checkpoint_json 反序列化 CheckpointState
    fn load_checkpoint(json: &str) -> Result<CheckpointState> {
        if json.is_empty() || json == "[]" || json == "null" {
            return Ok(CheckpointState::default());
        }
        Ok(serde_json::from_str(json)?)
    }
}
