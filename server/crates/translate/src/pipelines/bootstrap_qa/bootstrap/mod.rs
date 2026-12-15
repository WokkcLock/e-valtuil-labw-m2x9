mod bootstrap_agent;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::pipelines::bootstrap_qa::segment::group_by_scalar;
use common::config::Config;
use common::constants::chapter_kind;
use common::constants::chapter_status;
use common::constants::glossary_default_priority;
use common::constants::glossary_origin;
use common::constants::glossary_scope_type;
use common::constants::glossary_status;
use common::constants::glossary_term_type;
use common::constants::premium_job_mode;
use common::constants::premium_job_status;
use common::entities;
use common::entities::chapter_sections as OrmSection;
use common::entities::chapters as OrmChapter;
use common::entities::glossary_entries as OrmGlossaryEntry;
use common::entities::novels as OrmNovel;
use common::entities::translation_jobs as OrmTranslationJob;
use crate::llm_client::LlmClient;
use common::utils::uuid::new_glossary_entry_id;
use anyhow::Result;
use sea_orm::ActiveValue::NotSet;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QueryOrder, QuerySelect,
};

pub use bootstrap_agent::{
    BootStrapAgent, BootstrapAnalysis, BootstrapState, ChapterSegment, CheckpointState,
    SourceLanguage,
};
use tracing::debug;

pub struct BootStrapNode {
    db: DatabaseConnection,
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
    /// 预分析一次调用的参考文本大小（scalar 数），由流水线参数 `BootstrapQaParams` 给出
    bootstrap_segment_size: usize,
}

impl BootStrapNode {
    pub fn new(
        db: DatabaseConnection,
        llm_client: Arc<LlmClient>,
        config: Arc<Config>,
        bootstrap_segment_size: usize,
    ) -> Self {
        Self {
            db,
            llm_client,
            config,
            bootstrap_segment_size,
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
            .filter(OrmChapter::Column::TranslationStatus.ne(chapter_status::SKIPPED))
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

        // 仅将待翻译的 story 章节标为 premium_translate_running（不触碰 illustration/meta/skipped/已翻译/qa_failed 章）
        mark_story_chapters_bootstrap_running(&self.db, novel_id).await?;

        let mut agent = BootStrapAgent::new(Arc::clone(&self.llm_client), Arc::clone(&self.config));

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

    /// 取该 novel 下最早的 premium job，没有则新建一个。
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
            status: Set(premium_job_status::BOOTSRAP.to_string()),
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

    /// bootstrap 完成，将 job 状态改为 translating，准备进入正式翻译。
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

/// 将指定 novel 下待翻译的 `story` 章节状态更新为 `premium_translate_running`，
/// 不触碰 `illustration` / `meta` 等非 story 章节，以及 `skipped` / `translated` / `qa_failed` 章节。
pub(crate) async fn mark_story_chapters_bootstrap_running(
    db: &DatabaseConnection,
    novel_id: &str,
) -> Result<()> {
    OrmChapter::Entity::update_many()
        .col_expr(
            OrmChapter::Column::TranslationStatus,
            chapter_status::PREMIUM_TRANSLATE_RUNNING.into(),
        )
        .filter(OrmChapter::Column::NovelId.eq(novel_id))
        .filter(OrmChapter::Column::ChapterKind.eq(chapter_kind::STORY))
        .filter(OrmChapter::Column::TranslationStatus.is_not_in([
            chapter_status::SKIPPED,
            chapter_status::TRANSLATED,
            chapter_status::QA_FAILED,
        ]))
        .exec(db)
        .await?;
    Ok(())
}

/// 从 translation_jobs.checkpoint_json 反序列化 CheckpointState
fn parse_checkpoint_json_str(json: &str) -> Result<CheckpointState> {
    if json.is_empty() || json == "[]" || json == "null" {
        return Ok(CheckpointState::default());
    }
    Ok(serde_json::from_str(json)?)
}

/// bootstrap terminology 的 category（LLM 自由文本，schema 建议值见 bootstrap prompt）
/// 映射到 glossary_entries.term_type。
/// location → PLACE；其余（organization/concept/artifact/ability/title/other/未知）→ TERM。
/// 注：person 不应出现（角色走 characters，单独落库为 PERSON）；若误入 terminology，按 TERM 兜底。
fn category_to_term_type(category: &str) -> &'static str {
    use common::constants::glossary_term_type;
    match category.trim().to_lowercase().as_str() {
        "location" => glossary_term_type::PLACE,
        _ => glossary_term_type::TERM,
    }
}

/// 把 bootstrap 结果持久化：幂等地写 glossary + 置 job status=translating。
///
/// 幂等保证：开头先删除该 novel 下所有 `origin='bootstrap_agent'` 的旧 glossary 条目，
/// 再插入本次分析得到的文风 / 角色 glossary。这样 bootstrap 重跑（断点重启、resume）
/// 不会导致 glossary 翻倍。
///
/// - `db`：数据库连接
/// - `job_id`：对应的 translation_jobs.id
/// - `analysis`：bootstrap 分析结果（文风 + 角色）
/// - `novel_id`：glossary 的 scope_id
pub(super) async fn persist_bootstrap_result(
    db: &DatabaseConnection,
    job_id: &str,
    analysis: &BootstrapState,
    novel_id: &str,
) -> Result<()> {
    let now = chrono::Utc::now().timestamp();

    // 1. job 状态置为 translating（进入正式翻译阶段）
    //    断点持有者可能是更早那条已结束的任务行：已结束的不动，否则它会被卡在 translating
    OrmTranslationJob::Entity::update_many()
        .col_expr(
            OrmTranslationJob::Column::Status,
            Expr::value(premium_job_status::TRANSLATING),
        )
        .col_expr(OrmTranslationJob::Column::UpdatedAt, Expr::value(now))
        .filter(OrmTranslationJob::Column::Id.eq(job_id))
        .filter(OrmTranslationJob::Column::Status.is_not_in([
            premium_job_status::CANCELLED,
            premium_job_status::FAILED,
            premium_job_status::DONE,
        ]))
        .exec(db)
        .await?;

    // 把 source_language 写入 novels 表（translator 据此拼 source 特定规则段）
    OrmNovel::Entity::update_many()
        .col_expr(
            OrmNovel::Column::SourceLanguage,
            Expr::value(analysis.source_language.as_db_str()),
        )
        .filter(OrmNovel::Column::Id.eq(novel_id))
        .exec(db)
        .await?;

    // 2. 幂等清理：删除该 novel 下所有 bootstrap_agent 产出的旧 glossary，避免重跑翻倍
    OrmGlossaryEntry::Entity::delete_many()
        .filter(OrmGlossaryEntry::Column::ScopeType.eq(glossary_scope_type::NOVEL))
        .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
        .filter(OrmGlossaryEntry::Column::Origin.eq(glossary_origin::BOOTSTRAP_AGENT))
        .exec(db)
        .await?;

    let now_ts = chrono::Utc::now().timestamp();

    // 3. 插入文风 glossary（原始语言 + 文风翻译提示）
    let base_glossary = format!(
        "原始语言: {}, 文风翻译提示: {}",
        analysis.source_language, analysis.style_notes
    );
    let style_model = OrmGlossaryEntry::ActiveModel {
        id: Set(new_glossary_entry_id()),
        scope_type: Set(glossary_scope_type::NOVEL.into()),
        scope_id: Set(Some(novel_id.into())),
        source_term: NotSet,
        target_term: NotSet,
        term_type: Set(glossary_term_type::STYLE.into()),
        prompt_hint: Set(Some(base_glossary)),
        description: NotSet,
        status: Set(glossary_status::FROZEN.into()),
        origin: Set(glossary_origin::BOOTSTRAP_AGENT.into()),
        priority: Set(glossary_default_priority::BOOTSTRAP_AGENT),
        note: NotSet,
        created_at: Set(now_ts),
        updated_at: Set(now_ts),
    };
    style_model.insert(db).await?;

    // 4. 插入角色 glossary（仅在非空时）
    if !analysis.characters.is_empty() {
        let mut character_glossary = String::from("[已知角色信息]\n");
        for (idx, entry) in analysis.characters.iter().enumerate() {
            let mut entry_glossary = format!(
                "角色{}\n名字: {}\n角色画像: {}\n角色特点: {}\n语气: {}",
                idx + 1,
                entry.name,
                entry.role,
                entry.traits,
                entry.voice
            );
            if !entry.aliases.is_empty() {
                let aliases_str = entry.aliases.join(", ");
                entry_glossary.push_str(&format!("\n与名字等效的称呼:{}", aliases_str));
            }
            entry_glossary.push_str("\n\n");
            character_glossary.push_str(&entry_glossary);
        }

        let char_model = OrmGlossaryEntry::ActiveModel {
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
        char_model.insert(db).await?;
    }

    // 5. 插入术语 glossary：每条 terminology 一行（原文 source_term → 中文 target_term）
    for entry in analysis.terminology.iter() {
        let term_model = OrmGlossaryEntry::ActiveModel {
            id: Set(new_glossary_entry_id()),
            scope_type: Set(glossary_scope_type::NOVEL.into()),
            scope_id: Set(Some(novel_id.into())),
            source_term: Set(Some(entry.term.clone())),
            target_term: Set(Some(entry.target_term.clone())),
            term_type: Set(category_to_term_type(&entry.category).to_string()),
            prompt_hint: NotSet,
            description: Set(Some(entry.description.clone())),
            status: Set(glossary_status::FROZEN.into()),
            origin: Set(glossary_origin::BOOTSTRAP_AGENT.into()),
            priority: Set(glossary_default_priority::BOOTSTRAP_AGENT),
            note: NotSet,
            created_at: Set(now_ts),
            updated_at: Set(now_ts),
        };
        term_model.insert(db).await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::persist_bootstrap_result;
    use common::constants::glossary_origin;
    use common::constants::glossary_scope_type;
    use common::constants::premium_job_status;
    use common::entities::{glossary_entries as OrmGlossaryEntry, novels as OrmNovel,
        translation_jobs as OrmTranslationJob};
    use crate::pipelines::bootstrap_qa::bootstrap::BootstrapState;
    use crate::pipelines::bootstrap_qa::params::BootstrapQaParams;
    use crate::test_support::setup_test_db;
    // bootstrap_agent 是 bootstrap mod 的私有子模块，tests 同属 bootstrap，
    // 可通过 super:: 相对路径访问其 pub 项。
    use super::bootstrap_agent::CharacterEntry;
    use super::bootstrap_agent::TerminologyEntry;
    use super::category_to_term_type;
    use common::constants::glossary_status;
    use common::constants::glossary_term_type;
    use common::constants::premium_job_mode;
    use sea_orm::ActiveValue::Set;
    use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

    /// 构造一条最小的 novels 行用于测试。
    async fn seed_novel(db: &sea_orm::DatabaseConnection, novel_id: &str) {
        let now = chrono::Utc::now().timestamp();
        let am = OrmNovel::ActiveModel {
            id: Set(novel_id.into()),
            user_id: Set("u_test".into()),
            folder_id: Set(None),
            title: Set("test novel".into()),
            author: Set(None),
            format: Set("epub".into()),
            source_filename: Set("t.epub".into()),
            storage_path: Set("t".into()),
            cover_path: Set(None),
            filesize_bytes: Set(0),
            source_language: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            series_id: Set(None),
        };
        am.insert(db).await.expect("insert novel");
    }

    /// 构造一条 translation_jobs 行（status=bootstrap）。
    async fn seed_job(db: &sea_orm::DatabaseConnection, job_id: &str, novel_id: &str) {
        seed_job_at(db, job_id, novel_id, chrono::Utc::now().timestamp()).await;
    }

    /// 同 [`seed_job`]，但指定创建时间——断点持有者按创建时间取最早的一条。
    async fn seed_job_at(
        db: &sea_orm::DatabaseConnection,
        job_id: &str,
        novel_id: &str,
        created_at: i64,
    ) {
        let am = OrmTranslationJob::ActiveModel {
            id: Set(job_id.into()),
            user_id: Set(String::new()),
            novel_id: Set(novel_id.into()),
            status: Set(premium_job_status::BOOTSRAP.into()),
            created_at: Set(created_at),
            updated_at: Set(created_at),
            job_kind: Set("premium".to_string()),
            checkpoint_json: Set(String::new()),
            pipeline_name: Set("bootstrap_qa".into()),
            mode: Set(premium_job_mode::TRANSLATE.into()),
            progress_total: Set(0),
            progress_done: Set(0),
            progress_unit: Set("block".into()),
        };
        am.insert(db).await.expect("insert job");
    }

    async fn job_status(db: &sea_orm::DatabaseConnection, job_id: &str) -> String {
        OrmTranslationJob::Entity::find_by_id(job_id)
            .one(db)
            .await
            .expect("query job")
            .expect("job exists")
            .status
    }

    /// 构造一份带 1 个角色的 BootstrapState。
    fn sample_analysis() -> BootstrapState {
        let mut state = BootstrapState::default();
        state.source_language = crate::pipelines::bootstrap_qa::bootstrap::bootstrap_agent::SourceLanguage::English;
        state.style_notes = "formal literary tone".into();
        state.characters.push(CharacterEntry {
            name: "Alice".into(),
            role: "protagonist".into(),
            traits: "brave and curious".into(),
            aliases: vec!["Al".into()],
            voice: "confident and articulate".into(),
        });
        state
    }

    /// 统计 novel 作用域下 bootstrap_agent 产出的 glossary 条数。
    async fn count_bootstrap_glossary(
        db: &sea_orm::DatabaseConnection,
        novel_id: &str,
    ) -> u64 {
        OrmGlossaryEntry::Entity::find()
            .filter(OrmGlossaryEntry::Column::ScopeType.eq(glossary_scope_type::NOVEL))
            .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
            .filter(OrmGlossaryEntry::Column::Origin.eq(glossary_origin::BOOTSTRAP_AGENT))
            .count(db)
            .await
            .expect("count glossary")
    }

    /// 多次调用 persist_bootstrap_result 不应让 glossary 翻倍（先删后插幂等）。
    #[tokio::test]
    async fn persist_bootstrap_result_is_idempotent() {
        let db = setup_test_db().await;
        let novel_id = "n_boot";
        let job_id = "j_boot";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;
        let analysis = sample_analysis();

        // 第一次持久化：应得到 2 条（文风 + 角色）
        persist_bootstrap_result(&db, job_id, &analysis, novel_id)
            .await
            .expect("first persist");
        let after_first = count_bootstrap_glossary(&db, novel_id).await;
        assert_eq!(after_first, 2, "首次持久化应有 2 条 glossary");

        // 第二次持久化（模拟 bootstrap 重跑 / 断点重启）
        persist_bootstrap_result(&db, job_id, &analysis, novel_id)
            .await
            .expect("second persist");
        let after_second = count_bootstrap_glossary(&db, novel_id).await;
        assert_eq!(
            after_second, 2,
            "重跑后 glossary 条数不应翻倍（期望幂等）"
        );

        // 第三次仍应稳定
        persist_bootstrap_result(&db, job_id, &analysis, novel_id)
            .await
            .expect("third persist");
        let after_third = count_bootstrap_glossary(&db, novel_id).await;
        assert_eq!(after_third, 2, "第三次持久化仍应有 2 条");
    }

    /// persist_bootstrap_result 应把 job 状态从 bootstrap 推进到 translating。
    #[tokio::test]
    async fn persist_bootstrap_result_sets_status_to_translating() {
        let db = setup_test_db().await;
        let novel_id = "n_status";
        let job_id = "j_status";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &sample_analysis(), novel_id)
            .await
            .expect("persist");

        let job = OrmTranslationJob::Entity::find_by_id(job_id)
            .one(&db)
            .await
            .expect("query job")
            .expect("job exists");
        assert_eq!(
            job.status, premium_job_status::TRANSLATING,
            "job 状态应为 translating"
        );
    }

    /// 断点持有者固定是这本书最早的那条任务行，不随查询计划漂移。
    #[tokio::test]
    async fn get_or_create_job_always_picks_the_oldest_job_of_the_novel() {
        use super::BootStrapNode;

        let db = setup_test_db().await;
        let novel_id = "n_holder";
        seed_novel(&db, novel_id).await;
        // 故意让 id 的字典序与创建顺序相反：只按 id 排序会选错
        for (job_id, created_at) in [("c_late", 300), ("a_middle", 200), ("b_early", 100)] {
            seed_job_at(&db, job_id, novel_id, created_at).await;
        }
        // 另一本书更早的任务不参与
        seed_novel(&db, "n_other").await;
        seed_job_at(&db, "z_other", "n_other", 50).await;

        let (llm, cfg) = crate::test_support::dummy_llm_and_config();
        let node = BootStrapNode::new(db.clone(), llm, cfg, BootstrapQaParams::default().bootstrap_segment_size);

        assert_eq!(
            node.get_or_create_job(novel_id).await.expect("lookup").id,
            "b_early"
        );
        assert_eq!(
            node.get_or_create_job(novel_id)
                .await
                .expect("lookup again")
                .id,
            "b_early",
            "重复取还是同一行"
        );
        let fresh = node.get_or_create_job("n_fresh").await.expect("create");
        assert_eq!(fresh.status, premium_job_status::BOOTSRAP);
        assert_eq!(fresh.mode, premium_job_mode::TRANSLATE);
    }

    /// 持有者若是早已结束的任务行，不能被拉回 translating（否则它会永远显示「进行中」）。
    #[tokio::test]
    async fn persist_bootstrap_result_leaves_finished_jobs_alone() {
        use sea_orm::sea_query::Expr;

        let db = setup_test_db().await;
        let novel_id = "n_finished";
        seed_novel(&db, novel_id).await;
        let finished = [
            ("j_done", premium_job_status::DONE),
            ("j_failed", premium_job_status::FAILED),
            ("j_cancelled", premium_job_status::CANCELLED),
        ];
        for (job_id, status) in finished {
            seed_job(&db, job_id, novel_id).await;
            OrmTranslationJob::Entity::update_many()
                .col_expr(OrmTranslationJob::Column::Status, Expr::value(status))
                .filter(OrmTranslationJob::Column::Id.eq(job_id))
                .exec(&db)
                .await
                .expect("set status");
        }

        for (job_id, status) in finished {
            persist_bootstrap_result(&db, job_id, &sample_analysis(), novel_id)
                .await
                .expect("persist");
            assert_eq!(
                job_status(&db, job_id).await,
                status,
                "{job_id} 已结束，不应被改写"
            );
        }
        // 分析结果照常落库：每个任务各写一次，先删后插，最后仍是 2 条
        assert_eq!(count_bootstrap_glossary(&db, novel_id).await, 2);
    }

    #[test]
    fn category_to_term_type_maps_location_to_place() {
        assert_eq!(category_to_term_type("location"), glossary_term_type::PLACE);
        assert_eq!(category_to_term_type("Location"), glossary_term_type::PLACE);
        assert_eq!(category_to_term_type(" LOCATION "), glossary_term_type::PLACE);
    }

    #[test]
    fn category_to_term_type_maps_others_to_term() {
        assert_eq!(category_to_term_type("organization"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("concept"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("artifact"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("ability"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("title"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("other"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type("something_unknown"), glossary_term_type::TERM);
        assert_eq!(category_to_term_type(""), glossary_term_type::TERM);
    }

    /// 构造带 2 条 terminology 的 analysis（独立于 sample_analysis，后者不含 terminology）。
    fn analysis_with_terminology() -> BootstrapState {
        let mut state = BootstrapState::default();
        state.source_language = crate::pipelines::bootstrap_qa::bootstrap::bootstrap_agent::SourceLanguage::Japanese;
        state.style_notes = "轻松明快".into();
        state.terminology.push(TerminologyEntry {
            term: "タバスコ".into(),
            target_term: "塔巴斯科".into(),
            category: "concept".into(),
            description: "超辣辣椒酱".into(),
        });
        state.terminology.push(TerminologyEntry {
            term: "パティスリー・コギ".into(),
            target_term: "甜点店Kogi".into(),
            category: "location".into(),
            description: "甜点门店".into(),
        });
        state
    }

    #[tokio::test]
    async fn persist_writes_terminology_glossary_with_source_target() {
        let db = setup_test_db().await;
        let novel_id = "n_term";
        let job_id = "j_term";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &analysis_with_terminology(), novel_id)
            .await
            .expect("persist");

        // 取该 novel 下所有 source_term 非空的 glossary（即术语条目，区别于文风/角色的 prompt_hint 条目）
        let terms = OrmGlossaryEntry::Entity::find()
            .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
            .filter(OrmGlossaryEntry::Column::SourceTerm.is_not_null())
            .all(&db)
            .await
            .expect("query terms");
        assert_eq!(terms.len(), 2, "应落库 2 条术语");

        let by_source: std::collections::HashMap<String, OrmGlossaryEntry::Model> =
            terms.into_iter().map(|m| (m.source_term.clone().unwrap_or_default(), m)).collect();

        let tabasco = by_source.get("タバスコ").expect("含タバスコ");
        assert_eq!(tabasco.target_term.as_deref(), Some("塔巴斯科"));
        assert_eq!(tabasco.term_type, glossary_term_type::TERM); // concept → TERM
        assert_eq!(tabasco.status, glossary_status::FROZEN);

        let kogi = by_source.get("パティスリー・コギ").expect("含パティスリー・コギ");
        assert_eq!(kogi.target_term.as_deref(), Some("甜点店Kogi"));
        assert_eq!(kogi.term_type, glossary_term_type::PLACE); // location → PLACE
    }

    #[tokio::test]
    async fn persist_style_glossary_uses_style_term_type() {
        // 修正现有 bug：文风条目 term_type 应为 STYLE，不是 PERSON
        let db = setup_test_db().await;
        let novel_id = "n_style";
        let job_id = "j_style";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &analysis_with_terminology(), novel_id)
            .await
            .expect("persist");

        // 文风条目：无 source_term，prompt_hint 含「文风翻译提示」
        let style_entry = OrmGlossaryEntry::Entity::find()
            .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
            .filter(OrmGlossaryEntry::Column::SourceTerm.is_null())
            .all(&db)
            .await
            .expect("query no-source entries")
            .into_iter()
            .find(|e| e.prompt_hint.as_deref().unwrap_or("").contains("文风翻译提示"))
            .expect("文风条目应存在");
        assert_eq!(style_entry.term_type, glossary_term_type::STYLE);
    }

    #[tokio::test]
    async fn analysis_terms_hands_out_only_the_rows_that_have_a_source_term() {
        use crate::pipeline::TranslationPipeline;
        use crate::pipelines::bootstrap_qa::BootstrapQaPipeline;

        // 落库的三种行里，文风提示与角色信息是没有原文的伪条目：术语表界面不该把它们当术语展示
        let db = setup_test_db().await;
        let novel_id = "n_terms";
        let job_id = "j_terms";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;
        let mut analysis = analysis_with_terminology();
        analysis.characters.push(CharacterEntry {
            name: "リーラ".into(),
            role: "protagonist".into(),
            traits: "好奇心旺盛".into(),
            aliases: vec![],
            voice: "语气明快".into(),
        });
        persist_bootstrap_result(&db, job_id, &analysis, novel_id)
            .await
            .expect("persist");

        let terms = BootstrapQaPipeline
            .analysis_terms(&db, novel_id)
            .await
            .expect("analysis terms");
        let sources: Vec<String> = {
            let mut sources = terms.iter().map(|t| t.source.clone()).collect::<Vec<_>>();
            sources.sort();
            sources
        };
        assert_eq!(sources, ["タバスコ", "パティスリー・コギ"], "{terms:?}");
        assert!(
            terms
                .iter()
                .all(|t| !t.target.is_empty() && !t.note.is_empty()),
            "{terms:?}"
        );

        // 别的书查不到这本书的术语
        assert!(
            BootstrapQaPipeline
                .analysis_terms(&db, "n_other")
                .await
                .expect("other novel")
                .is_empty()
        );
    }

    fn analysis_with_voice_and_lang() -> BootstrapState {
        let mut state = BootstrapState::default();
        state.source_language = super::bootstrap_agent::SourceLanguage::Japanese;
        state.style_notes = "文风".into();
        state.characters.push(super::bootstrap_agent::CharacterEntry {
            name: "小佐内さん".into(),
            role: "protagonist".into(),
            traits: "女生".into(),
            aliases: vec![],
            voice: "语气活泼带撒娇".into(),
        });
        state
    }

    #[tokio::test]
    async fn persist_writes_source_language_to_novel() {
        let db = setup_test_db().await;
        let novel_id = "n_lang";
        let job_id = "j_lang";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &analysis_with_voice_and_lang(), novel_id)
            .await
            .expect("persist");

        let novel = OrmNovel::Entity::find_by_id(novel_id).one(&db).await.unwrap().unwrap();
        assert_eq!(novel.source_language.as_deref(), Some("Japanese"));
    }

    #[tokio::test]
    async fn persist_character_glossary_contains_voice() {
        let db = setup_test_db().await;
        let novel_id = "n_voice";
        let job_id = "j_voice";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        persist_bootstrap_result(&db, job_id, &analysis_with_voice_and_lang(), novel_id)
            .await
            .expect("persist");

        let char_entry = OrmGlossaryEntry::Entity::find()
            .filter(OrmGlossaryEntry::Column::ScopeId.eq(novel_id))
            .filter(OrmGlossaryEntry::Column::TermType.eq("person"))
            .one(&db).await.unwrap().unwrap();
        assert!(char_entry.prompt_hint.unwrap().contains("语气: 语气活泼带撒娇"));
    }

    #[tokio::test]
    async fn do_bootstrap_leaves_illustration_and_meta_chapters_skipped_and_excludes_from_sampling() {
        use super::{BootStrapNode, mark_story_chapters_bootstrap_running};
        use crate::test_support::dummy_llm_and_config;
        use common::constants::{chapter_kind, chapter_status};
        use common::entities::chapters as OrmChapter;
        use tokio_util::sync::CancellationToken;

        let db = setup_test_db().await;
        let novel_id = "n_boot_skip";
        let job_id = "j_boot_skip";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        let cases = [
            ("ch_illus", 0, chapter_kind::ILLUSTRATION, chapter_status::SKIPPED),
            ("ch_meta", 1, chapter_kind::META, chapter_status::SKIPPED),
            ("ch_illus_unmarked", 2, chapter_kind::ILLUSTRATION, chapter_status::NO_TRANSLATE),
            ("ch_story_pending", 3, chapter_kind::STORY, chapter_status::NO_TRANSLATE),
            ("ch_story_done", 4, chapter_kind::STORY, chapter_status::TRANSLATED),
            ("ch_story_skipped", 5, chapter_kind::STORY, chapter_status::SKIPPED),
            ("ch_story_qa_failed", 6, chapter_kind::STORY, chapter_status::QA_FAILED),
        ];
        for (cid, idx, kind, status) in cases {
            OrmChapter::ActiveModel {
                id: Set(cid.into()),
                novel_id: Set(novel_id.into()),
                chapter_idx: Set(idx),
                title: Set(Some(cid.into())),
                translated_title: Set(None),
                chapter_kind: Set(kind.into()),
                source_text: Set(String::new()),
                normalized_text: Set(String::new()),
                source_doc_json: Set(String::new()),
                source_text_scalar_count: Set(0),
                summary: Set(None),
                translation_text: Set(String::new()),
                translation_doc_json: Set(String::new()),
                translation_status: Set(status.into()),
            }
            .insert(&db)
            .await
            .expect("insert chapter");
        }

        let (llm, cfg) = dummy_llm_and_config();
        let node = BootStrapNode::new(db.clone(), llm, cfg, BootstrapQaParams::default().bootstrap_segment_size);

        // Sampling must only include story chapters that are not skipped
        let sampled: Vec<String> = node
            .sampled_chapter_ids(novel_id, 15)
            .await
            .expect("sampled_chapter_ids")
            .collect();
        assert_eq!(
            sampled,
            vec!["ch_story_pending", "ch_story_done", "ch_story_qa_failed"]
        );

        let status_of = |cid: &'static str| {
            let db = db.clone();
            async move {
                OrmChapter::Entity::find_by_id(cid)
                    .one(&db)
                    .await
                    .unwrap()
                    .unwrap()
                    .translation_status
            }
        };

        // Pre-cancelled do_bootstrap must make ZERO DB status mutations
        let job = OrmTranslationJob::Entity::find_by_id(job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        node.do_bootstrap(&job, novel_id, cancel)
            .await
            .expect("do_bootstrap with pre-cancelled token");
        for (cid, _, _, initial_status) in cases {
            assert_eq!(
                status_of(cid).await,
                initial_status,
                "pre-cancelled do_bootstrap must not mutate {cid}"
            );
        }

        // Direct test of mark_story_chapters_bootstrap_running:
        // only unsettled story chapters transition to premium_translate_running
        mark_story_chapters_bootstrap_running(&db, novel_id)
            .await
            .expect("mark_story_chapters_bootstrap_running");

        assert_eq!(status_of("ch_illus").await, chapter_status::SKIPPED);
        assert_eq!(status_of("ch_meta").await, chapter_status::SKIPPED);
        assert_eq!(
            status_of("ch_illus_unmarked").await,
            chapter_status::NO_TRANSLATE
        );
        assert_eq!(status_of("ch_story_skipped").await, chapter_status::SKIPPED);
        assert_eq!(status_of("ch_story_done").await, chapter_status::TRANSLATED);
        assert_eq!(
            status_of("ch_story_qa_failed").await,
            chapter_status::QA_FAILED
        );
        assert_eq!(
            status_of("ch_story_pending").await,
            chapter_status::PREMIUM_TRANSLATE_RUNNING
        );
    }

    #[tokio::test]
    async fn do_bootstrap_on_illustration_only_novel_finishes_without_llm_and_keeps_skipped() {
        use super::{BootStrapNode, parse_checkpoint_json_str};
        use crate::test_support::dummy_llm_and_config;
        use common::constants::{chapter_kind, chapter_status};
        use common::entities::chapters as OrmChapter;
        use tokio_util::sync::CancellationToken;

        let db = setup_test_db().await;
        let novel_id = "n_illus_only";
        let job_id = "j_illus_only";
        seed_novel(&db, novel_id).await;
        seed_job(&db, job_id, novel_id).await;

        for (cid, idx, kind) in [
            ("ch_i0", 0, chapter_kind::ILLUSTRATION),
            ("ch_m1", 1, chapter_kind::META),
        ] {
            OrmChapter::ActiveModel {
                id: Set(cid.into()),
                novel_id: Set(novel_id.into()),
                chapter_idx: Set(idx),
                title: Set(Some(cid.into())),
                translated_title: Set(None),
                chapter_kind: Set(kind.into()),
                source_text: Set(String::new()),
                normalized_text: Set(String::new()),
                source_doc_json: Set(String::new()),
                source_text_scalar_count: Set(0),
                summary: Set(None),
                translation_text: Set(String::new()),
                translation_doc_json: Set(String::new()),
                translation_status: Set(chapter_status::SKIPPED.into()),
            }
            .insert(&db)
            .await
            .unwrap();
        }

        let (llm, cfg) = dummy_llm_and_config();
        let node = BootStrapNode::new(db.clone(), llm, cfg, BootstrapQaParams::default().bootstrap_segment_size);
        let job = OrmTranslationJob::Entity::find_by_id(job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();

        node.do_bootstrap(&job, novel_id, CancellationToken::new())
            .await
            .expect("illustration-only bootstrap should succeed without LLM calls");

        for cid in ["ch_i0", "ch_m1"] {
            let ch = OrmChapter::Entity::find_by_id(cid)
                .one(&db)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(ch.translation_status, chapter_status::SKIPPED);
        }

        let updated_job = OrmTranslationJob::Entity::find_by_id(job_id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated_job.status, premium_job_status::TRANSLATING);
        let ck = parse_checkpoint_json_str(&updated_job.checkpoint_json)
            .expect("parse updated checkpoint");
        assert!(
            ck.bootstrap_completed,
            "illustration-only bootstrap should mark checkpoint.bootstrap_completed = true"
        );
    }
}
