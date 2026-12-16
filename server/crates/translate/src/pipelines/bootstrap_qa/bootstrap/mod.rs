mod bootstrap_agent;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::pipelines::bootstrap_qa::product::BootstrapProduct;
use crate::pipelines::bootstrap_qa::segment::group_by_scalar;
use crate::llm_client::LlmClient;
use common::config::Config;
use common::constants::chapter_kind;
use common::constants::premium_job_mode;
use common::constants::premium_job_stage;
use common::constants::premium_job_status;
use common::entities;
use common::entities::chapter_sections as OrmSection;
use common::entities::chapters as OrmChapter;
use common::entities::novels as OrmNovel;
use common::entities::translation_jobs as OrmTranslationJob;
use anyhow::Result;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect,
};

pub use bootstrap_agent::{
    BootStrapAgent, BootstrapAnalysis, BootstrapState, ChapterSegment, CharacterEntry,
    CheckpointState, SourceLanguage, TerminologyEntry,
};
use tracing::debug;

pub struct BootStrapNode {
    db: DatabaseConnection,
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
    /// 预分析一次调用的参考文本大小（scalar 数），由流水线参数 `BootstrapQaParams` 给出
    bootstrap_segment_size: usize,
    temperature: f32,
}

impl BootStrapNode {
    pub fn new(
        db: DatabaseConnection,
        llm_client: Arc<LlmClient>,
        config: Arc<Config>,
        bootstrap_segment_size: usize,
        temperature: f32,
    ) -> Self {
        Self {
            db,
            llm_client,
            config,
            bootstrap_segment_size,
            temperature,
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
            .filter(OrmChapter::Column::ChapterKind.eq(chapter_kind::STORY))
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

        // 复用 premium::segment::group_by_scalar：核心"按字符累积拆组、单超限单独成组"算法统一。
        // 适配为 ChapterSegment：每组的 section 用 \n 拼接成单段文本 + 收集 id 列表。
        let segments: Vec<ChapterSegment> =
            group_by_scalar(
                &rows,
                bootstrap_segment_size,
                |(_, text)| text.chars().count(),
            )
            .into_iter()
            .map(|group| ChapterSegment {
                section_ids: group.iter().map(|(id, _)| id.clone()).collect(),
                text: group
                    .iter()
                    .map(|(_, t)| t.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
            })
            .collect();

        tracing::debug!(
            chapter_id,
            segment_count = segments.len(),
            bootstrap_segment_size,
            "bootstrap: chapter split into segments"
        );
        Ok(segments)
    }

    /// 执行 bootstrap 主循环。
    /// `job` 为已确定（查到或新建）的 premium job，本方法不再负责查/建 job。
    /// 从 `job.checkpoint_json` 反序列化 CheckpointState（空串得默认空 checkpoint）后开始续跑。
    /// `cancel`：章间 / section 间检查点；用户 cancel 时提前退出（已保存的 checkpoint 下次续跑）。
    pub async fn do_bootstrap(
        &self,
        job: &OrmTranslationJob::Model,
        novel_id: &str,
        cancel: CancellationToken,
    ) -> Result<()> {
        let bootstrap_segment_size = self.bootstrap_segment_size;
        tracing::debug!(novel_id, bootstrap_segment_size, "bootstrap: start");

        // job 已由调用方确定，这里只反序列化 checkpoint
        let job_id = job.id.clone();
        let mut checkpoint = parse_checkpoint_json_str(&job.checkpoint_json)?;

        // 幂等：bootstrap 已完成则直接跳过（避免重跑 LLM 分析或覆盖章节状态）。
        // bootstrap_completed 由本函数末尾在 finish 前置 true 并 save；recover 不重置 checkpoint。
        if checkpoint.bootstrap_completed {
            tracing::debug!(novel_id, "bootstrap already completed, skip");
            return Ok(());
        }

        // 取消前不修改任何章节状态（保证 pre-cancelled token 零 DB 写入）
        if cancel.is_cancelled() {
            tracing::info!(novel_id, "bootstrap cancelled before start, exit");
            return Ok(());
        }

        let mut agent = BootStrapAgent::new(
            Arc::clone(&self.llm_client),
            Arc::clone(&self.config),
            Some(cancel.clone()),
            self.temperature,
        );

        let chapter_ids: Vec<String> = self.sampled_chapter_ids(novel_id, 15).await?.collect();
        tracing::debug!(
            novel_id,
            total_chapters = chapter_ids.len(),
            "bootstrap: sampled chapter IDs"
        );
        if cancel.is_cancelled() {
            tracing::info!(novel_id, "bootstrap cancelled before sampling loop, exit");
            return Ok(());
        }
        let mut skip_to = checkpoint.current_chapter_id.clone();

        for (chapter_idx, chapter_id) in chapter_ids.into_iter().enumerate() {
            // 章间检查点：已取消则提前退出
            if cancel.is_cancelled() {
                tracing::info!(novel_id, "bootstrap cancelled between chapters, exit");
                return Ok(());
            }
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
                // section 间检查点：已取消则提前退出
                if cancel.is_cancelled() {
                    tracing::info!(novel_id, chapter_id, "bootstrap cancelled mid-chapter, exit");
                    return Ok(());
                }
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

        // 全部完成：清空进度锚点 + 标记 bootstrap 完成（持久化，recover 不重置）
        checkpoint.current_chapter_id = None;
        checkpoint.bootstrap_completed = true;
        self.save_checkpoint(&job_id, &checkpoint).await?;
        self.finish_bootstrap(job_id, checkpoint, novel_id).await?;
        tracing::info!(novel_id, "bootstrap: complete");
        Ok(())
    }

    /// 取该 novel 下最早的 premium job，没有则新建一个（只作断点持有者，直接标记 done）。
    ///
    /// 这一行的 `checkpoint_json` 是 Bootstrap 的断点持有者：续跑、只做预分析、之后再次翻译都沿用它记录的
    /// 进度与 `bootstrap_completed`，所以同一本书每次都取同一行。按 `created_at`、`id` 升序取最早的一条，
    /// 结果不随查询计划变化（resume 场景下 bootstrap 可能已完成、需续跑 translating）。
    pub async fn get_or_create_job(
        &self,
        novel_id: &str,
    ) -> Result<OrmTranslationJob::Model> {
        let existing_job = OrmTranslationJob::Entity::find()
            .filter(OrmTranslationJob::Column::NovelId.eq(novel_id))
            .filter(OrmTranslationJob::Column::JobKind.eq("premium"))
            .order_by_asc(OrmTranslationJob::Column::CreatedAt)
            .order_by_asc(OrmTranslationJob::Column::Id)
            .one(&self.db)
            .await?;

        if let Some(job) = existing_job {
            tracing::debug!(
                novel_id,
                job_id = job.id,
                job_status = %job.status,
                "bootstrap: reuse existing premium job"
            );
            return Ok(job);
        }

        // 无则新建 status=bootstrap 的 job
        let job_id = common::utils::uuid::new_translation_job_id();
        let now = chrono::Utc::now().timestamp();
        let new_job = OrmTranslationJob::ActiveModel {
            id: Set(job_id.clone()),
            user_id: Set(String::new()),
            novel_id: Set(novel_id.to_string()),
            status: Set(premium_job_status::DONE.to_string()),
            stage: Set(premium_job_stage::BOOTSTRAP.to_string()),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("premium".to_string()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set(premium_job_mode::TRANSLATE.to_string()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
        };
        let inserted = new_job.insert(&self.db).await?;
        tracing::info!(novel_id, job_id, "bootstrap: created new job for fresh run");
        Ok(inserted)
    }

    /// bootstrap 完成：落预分析产物并把 job 阶段改为 translating，准备进入正式翻译。
    /// 持久化逻辑委托给自由函数 [`persist_bootstrap_result`]，便于直接测试幂等性。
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
        persist_bootstrap_result(&self.db, &job_id, &checkpoint.analysis, novel_id).await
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

/// 把 bootstrap 结果持久化：整体覆盖预分析产物 + 上报 job 阶段 translating。
///
/// 预分析产物（源语言 / 文风 / 角色 / 术语）存进 `pipeline_states`（见 [`super::super::product`]），
/// 整体覆盖，所以 bootstrap 重跑（断点重启、resume、只跑预分析）不会让产物翻倍；
/// 它是资产，重译与切换流水线都不清。
///
/// - `db`：数据库连接
/// - `job_id`：对应的 translation_jobs.id（只用来上报阶段）
/// - `analysis`：bootstrap 分析结果
/// - `novel_id`：产物所属的书
pub(super) async fn persist_bootstrap_result(
    db: &DatabaseConnection,
    job_id: &str,
    analysis: &BootstrapState,
    novel_id: &str,
) -> Result<()> {
    // 1. job 阶段置为 translating（进入正式翻译阶段）。
    //    断点持有者可能是更早那条已结束的任务行：已结束的不动，否则它会永远显示「进行中」
    crate::contract::report_job_stage(db, job_id, premium_job_stage::TRANSLATING).await?;

    // 把 source_language 写入 novels 表（translator 据此拼 source 特定规则段）
    OrmNovel::Entity::update_many()
        .col_expr(
            OrmNovel::Column::SourceLanguage,
            Expr::value(analysis.source_language.as_db_str()),
        )
        .filter(OrmNovel::Column::Id.eq(novel_id))
        .exec(db)
        .await?;

    // 2. 预分析产物整体覆盖
    crate::pipelines::bootstrap_qa::product::save_product(
        db,
        novel_id,
        &BootstrapProduct::from_analysis(analysis),
    )
    .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::persist_bootstrap_result;
    use crate::pipelines::bootstrap_qa::bootstrap::bootstrap_agent::{
        CharacterEntry, SourceLanguage, TerminologyEntry,
    };
    use crate::pipelines::bootstrap_qa::bootstrap::BootstrapState;
    use crate::pipelines::bootstrap_qa::product::{load_product, BootstrapProduct};
    use crate::test_support::{insert_novel, insert_premium_job, setup_test_db};
    use common::constants::premium_job_stage;
    use common::constants::premium_job_status;
    use sea_orm::EntityTrait;

    fn analysis() -> BootstrapState {
        BootstrapState {
            source_language: SourceLanguage::English,
            style_notes: "dry wit".into(),
            characters: vec![CharacterEntry {
                name: "Alice".into(),
                role: "lead".into(),
                traits: "brave".into(),
                aliases: vec!["Al".into()],
                voice: "calm".into(),
            }],
            terminology: vec![TerminologyEntry {
                term: "Hogwarts".into(),
                target_term: "霍格沃茨".into(),
                category: "location".into(),
                description: "magic school".into(),
            }],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn persist_saves_the_product_and_updates_source_language() {
        let db = setup_test_db().await;
        insert_novel(&db, "n1").await;
        insert_premium_job(&db, "job_running", "n1", "bootstrap_qa", premium_job_status::RUNNING).await;

        persist_bootstrap_result(&db, "job_running", &analysis(), "n1")
            .await
            .unwrap();

        let product = load_product(&db, "n1").await.unwrap().expect("product saved");
        assert_eq!(product, BootstrapProduct::from_analysis(&analysis()));
        assert_eq!(product.terminology[0].target_term, "霍格沃茨");

        let novel = common::entities::novels::Entity::find_by_id("n1")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(novel.source_language.as_deref(), Some("English"));

        let job = common::entities::translation_jobs::Entity::find_by_id("job_running")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.status, premium_job_status::RUNNING, "阶段不覆盖任务状态");
        assert_eq!(job.stage, premium_job_stage::TRANSLATING);
    }

    #[tokio::test]
    async fn persist_is_idempotent_and_leaves_finished_jobs_alone() {
        let db = setup_test_db().await;
        insert_novel(&db, "n1").await;
        insert_premium_job(&db, "job_done", "n1", "bootstrap_qa", premium_job_status::DONE).await;
        insert_premium_job(&db, "job_missing", "n_other", "bootstrap_qa", premium_job_status::RUNNING).await;

        for _ in 0..2 {
            persist_bootstrap_result(&db, "job_done", &analysis(), "n1")
                .await
                .unwrap();
        }
        // 任务不存在或已结束时安全 no-op，产物仍落盘
        persist_bootstrap_result(&db, "no_such_job", &analysis(), "n1")
            .await
            .unwrap();

        let product = load_product(&db, "n1").await.unwrap().expect("product saved");
        assert_eq!(product.characters.len(), 1, "整体覆盖而不是追加");
        assert_eq!(product.terminology.len(), 1);

        let job = common::entities::translation_jobs::Entity::find_by_id("job_done")
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(job.stage, "", "已结束的任务不再上报阶段");
    }
}
