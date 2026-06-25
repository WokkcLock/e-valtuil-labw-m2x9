mod bootstrap_agent;

use std::mem;
use std::sync::Arc;

use crate::config::Config;
use crate::contants::chapter_status;
use crate::contants::glossary_default_priority;
use crate::contants::glossary_origin;
use crate::contants::glossary_scope_type;
use crate::contants::glossary_status;
use crate::contants::glossary_term_type;
use crate::contants::premium_job_status;
use crate::entities;
use crate::entities::chapter_sections as OrmSection;
use crate::entities::chapters as OrmChapter;
use crate::entities::glossary_entries as OrmGlossaryEntry;
use crate::entities::translation_jobs as OrmTranslationJob;
use crate::modules::translation::llm_client::LlmClient;
use crate::utils::uuid::new_glossary_entry_id;
use anyhow::Result;
use sea_orm::ActiveValue::NotSet;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect,
};

pub use bootstrap_agent::{BootStrapAgent, BootstrapAnalysis, ChapterSegment, CheckpointState};
use tracing::debug;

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

    /// 取指定章节的 section 原文，按 `bootstrap_segment_size` 累积后拆分为多组。
    /// 每组合计 scalar 数逼近但不超过 `bootstrap_segment_size`，单个超限的 section 单独成组。
    async fn get_segments(
        &self,
        chapter_id: &str,
        bootstrap_segment_size: usize,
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

            if scalars >= bootstrap_segment_size {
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
                    bootstrap_segment_size,
                    "bootstrap: oversized section, single segment"
                );
                segments.push(ChapterSegment {
                    section_ids: vec![id],
                    text,
                });
                continue;
            }

            if buf_scalars + scalars > bootstrap_segment_size && !buf.is_empty() {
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
            bootstrap_segment_size,
            "bootstrap: chapter split into segments"
        );
        Ok(segments)
    }

    pub async fn do_bootstrap(&self, novel_id: &str) -> Result<()> {
        let bootstrap_segment_size = self.llm_client.bootstrap_segment_size;
        tracing::debug!(novel_id, bootstrap_segment_size, "bootstrap: start");

        // 更新chapter状态 为 premuim_running

        OrmChapter::Entity::update_many()
            .col_expr(
                OrmChapter::Column::TranslationStatus,
                chapter_status::PREMIUM_TRANSLATE_RUNNING.into(),
            )
            .filter(OrmChapter::Column::NovelId.eq(novel_id))
            .exec(&self.db)
            .await?;

        let (job_id, mut checkpoint) = self.init_checkpoint(novel_id).await?;

        let mut agent = BootStrapAgent::new(Arc::clone(&self.llm_client), Arc::clone(&self.config));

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

            let segments = self.get_segments(&chapter_id, bootstrap_segment_size).await?;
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

                let analysis_state = &mut checkpoint.analysis;
                agent
                    .run_segment(chapter_idx, sec_idx + start_idx, &seg.text, analysis_state)
                    .await?;

                checkpoint.last_completed_section_id = seg.section_ids.last().cloned();
                self.save_checkpoint(&job_id, &checkpoint).await?;
            }

            checkpoint.last_completed_section_id = None;
            self.save_checkpoint(&job_id, &checkpoint).await?;
            tracing::debug!(
                chapter_id,
                "bootstrap: chapter complete, section anchor cleared"
            );
        }

        // 全部完成：清空进度锚点，标记 job 为 done
        checkpoint.current_chapter_id = None;
        self.save_checkpoint(&job_id, &checkpoint).await?;
        self.finish_bootstrap(job_id, checkpoint, novel_id).await?;
        tracing::info!(novel_id, "bootstrap: complete");
        Ok(())
    }

    /// 查找已有 job 或创建新 job，返回 (job_id, checkpoint, analysis_state)
    async fn init_checkpoint(&self, novel_id: &str) -> Result<(String, CheckpointState)> {
        let existing_job = OrmTranslationJob::Entity::find()
            .filter(OrmTranslationJob::Column::NovelId.eq(novel_id))
            .filter(OrmTranslationJob::Column::Status.eq(premium_job_status::BOOTSRAP)) // 仅还在bootstrap状态的job有效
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
                Ok((job.id, cp))
            }
            None => {
                let job_id = crate::utils::uuid::new_translation_job_id();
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
                Ok((job_id, CheckpointState::default()))
            }
        }
    }

    /// bootstrap 完成，将 job 状态改为 running，准备进入正式翻译
    async fn finish_bootstrap(
        &self,
        job_id: String,
        checkpoint: CheckpointState,
        novel_id: &str,
    ) -> Result<()> {
        debug!(
            "finish_boorstrap debug, analysis_state {}",
            serde_json::to_string_pretty(&checkpoint)?
        );
        let now = chrono::Utc::now().timestamp();
        OrmTranslationJob::Entity::update_many()
            .col_expr(
                OrmTranslationJob::Column::Status,
                Expr::value(premium_job_status::RUNNING),
            )
            .col_expr(OrmTranslationJob::Column::UpdatedAt, Expr::value(now))
            .filter(OrmTranslationJob::Column::Id.eq(job_id))
            .exec(&self.db)
            .await?;

        let mut analysis_state = checkpoint.analysis;

        let now_ts = chrono::Utc::now().timestamp();

        // 1. 插入文风 glossary 和 基础语言 glossary
        let base_glossary = format!(
            "原始语言: {}, 文风翻译提示: {}",
            analysis_state.source_language, analysis_state.style_notes
        );

        let insert_model = OrmGlossaryEntry::ActiveModel {
            id: Set(new_glossary_entry_id()),
            scope_type: Set(glossary_scope_type::NOVEL.into()),
            scope_id: Set(Some(novel_id.into())),
            source_term: NotSet,
            target_term: NotSet,
            term_type: Set(glossary_term_type::PERSON.into()),
            prompt_hint: Set(Some(base_glossary)),
            description: NotSet,
            status: Set(glossary_status::FROZEN.into()),
            origin: Set(glossary_origin::BOOTSTRAP_AGENT.into()),
            priority: Set(glossary_default_priority::BOOTSTRAP_AGENT),
            note: NotSet,
            created_at: Set(now_ts),
            updated_at: Set(now_ts),
        };

        insert_model.insert(&self.db).await?;

        // 2.插入角色glossary 信息
        if !analysis_state.characters.is_empty() {
            // 1.获取所有角色信息
            let mut character_glossary = String::from("[已知角色信息]\n");
            let mut idx = 1;
            for entry in analysis_state.characters.iter_mut() {
                let mut entry_glossary = format!(
                    "角色{}\n名字: {}\n角色画像: {}\n角色特点: {}",
                    idx, entry.name, entry.role, entry.traits
                );

                let alias_list: Vec<String> =
                    mem::replace(&mut entry.aliases, Vec::with_capacity(0));
                if !alias_list.is_empty() {
                    let aliases_str = alias_list.join(", ");
                    entry_glossary.push_str(&format!("\n与名字等效的称呼:{}", aliases_str));
                }
                entry_glossary.push_str("\n\n");
                character_glossary.push_str(&entry_glossary);
                idx += 1;
            }

            // 2. 将角色相关的glossary插入表
            let insert_model = OrmGlossaryEntry::ActiveModel {
                id: Set(new_glossary_entry_id()),
                scope_type: Set(glossary_scope_type::NOVEL.into()),
                scope_id: Set(Some(novel_id.into())),
                source_term: NotSet,
                target_term: NotSet,
                term_type: Set(glossary_term_type::PERSON.into()),
                prompt_hint: Set(Some(character_glossary)),
                description: NotSet,
                status: Set(glossary_status::FROZEN.into()),
                origin: Set(glossary_origin::BOOTSTRAP_AGENT.into()),
                priority: Set(glossary_default_priority::BOOTSTRAP_AGENT),
                note: NotSet,
                created_at: Set(now_ts),
                updated_at: Set(now_ts),
            };

            insert_model.insert(&self.db).await?;
        }

        Ok(())
    }

    /// 将 CheckpointState 序列化后写入 translation_jobs.checkpoint_json
    async fn save_checkpoint(&self, job_id: &str, state: &CheckpointState) -> Result<()> {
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
            .exec(&self.db)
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
