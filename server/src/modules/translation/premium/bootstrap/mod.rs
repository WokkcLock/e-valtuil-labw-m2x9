mod bootstrap_agent;

use std::sync::Arc;

use crate::config::Config;
use crate::entities::chapter_sections as OrmSection;
use crate::entities::chapters as OrmChapter;
use crate::entities;
use crate::modules::translation::llm_client::LlmClient;
use anyhow::Result;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, QuerySelect};
use sea_orm::sea_query::Expr;

pub use bootstrap_agent::{BootstrapAnalysis, BootStrapAgent, ChapterSegment, CheckpointState};

pub struct BootStrapNode {
    db: DatabaseConnection,
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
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
                tracing::debug!(chapter_id, scalars, segment_size, "bootstrap: oversized section, single segment");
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

            if !buf.is_empty() { buf.push('\n'); }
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

    pub async fn do_bootstrap(&self, job: &entities::translation_jobs::Model) -> Result<()> {
        let segment_size = self.llm_client.segment_size;
        let novel_id = &job.novel_id;

        // 恢复 checkpoint
        let mut checkpoint = Self::load_checkpoint(&job.checkpoint_json)?;
        let analysis_state = if checkpoint.analysis.source_language.is_empty()
            && checkpoint.analysis.characters.is_empty()
            && checkpoint.analysis.terminology.is_empty()
        {
            None
        } else {
            Some(checkpoint.analysis.clone())
        };
        let mut agent = BootStrapAgent::new_with_state(Arc::clone(&self.llm_client), analysis_state);

        let chapter_ids: Vec<String> = self.sampled_chapter_ids(novel_id, 15).await?.collect();
        let skip_to = checkpoint.current_chapter_id.clone();

        for (chapter_idx, chapter_id) in chapter_ids.into_iter().enumerate() {
            // 如果有恢复锚点，跳过已完成的章节
            if let Some(ref skip_id) = skip_to {
                if skip_id != &chapter_id {
                    tracing::debug!(chapter_id, "bootstrap: skipping completed chapter");
                    continue;
                }
            }

            let segments = self.fetch_chapter_sections(&chapter_id, segment_size).await?;
            if segments.is_empty() {
                tracing::debug!(chapter_id, "bootstrap: chapter has no sections, skipping");
                continue;
            }

            // 更新 checkpoint 标记当前 chapter
            checkpoint.current_chapter_id = Some(chapter_id.clone());

            // 找到恢复起始 segment（如果有 last_completed_section_id）
            let start_idx = checkpoint
                .last_completed_section_id
                .as_ref()
                .and_then(|last_id| {
                    segments.iter().position(|seg| seg.section_ids.contains(last_id))
                })
                .map(|idx| idx + 1)
                .unwrap_or(0);

            for (sec_idx, seg) in segments[start_idx..].iter().enumerate() {
                agent.run_section(chapter_idx, sec_idx + start_idx, &seg.text).await?;

                // 更新 checkpoint 并存盘
                if let Some(s) = agent.state() {
                    checkpoint.analysis = s.clone();
                }
                checkpoint.last_completed_section_id = seg.section_ids.last().cloned();
                Self::save_checkpoint(&self.db, &job.id, &checkpoint).await?;
            }

            // 本章完成：清除 section 锚点
            checkpoint.last_completed_section_id = None;
            Self::save_checkpoint(&self.db, &job.id, &checkpoint).await?;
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
