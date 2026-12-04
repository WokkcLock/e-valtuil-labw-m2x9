use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use common::config::Config;
use common::constants::{chapter_section_status, chapter_status};
use common::entities::chapters as OrmChapter;
use common::error::AppResult;
use crate::llm_client::LlmClient;
use crate::pipelines::bootstrap_qa::agents::{QaAgent, RepairAgent, TranslatorAgent};
use crate::pipelines::bootstrap_qa::context::ContextBuilder;
use crate::pipelines::bootstrap_qa::segment::split_into_segments;
use crate::pipelines::bootstrap_qa::types::TranslationOutput;
use sea_orm::ActiveModelTrait;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder, Set};

const MAX_REPAIR_ROUNDS: usize = 2;

/// 判断 glossary 条目是否适合 QA 的 `contains(source)` 检查。
///
/// 当 target 含 source 子串（含 source==target 的情况）时返回 false：
/// 此时译文正确使用 target 也会命中 source 子串，QA 无法区分"用了译名"和"残留原文"，
/// 会误报 TermMissing。这类条目（典型如中文专名 source==target 不译）必须跳过。
pub fn is_qa_checkable_term(source: &str, target: &str) -> bool {
    !target.contains(source)
}

/// 把一段的译文逐 section 落库：translation_text + status=translated
///
/// 抽成接 `db` 的自由函数，便于在 Orchestrator 之外独立测试
/// （Orchestrator 字段私有，构造需 Arc<LlmClient>/Arc<Config>，测试不友好）。
pub async fn persist_segment(db: &DatabaseConnection, out: &TranslationOutput) -> AppResult<()> {
    use common::entities::chapter_sections;
    for s in &out.sections {
        chapter_sections::Entity::update_many()
            .col_expr(
                chapter_sections::Column::TranslationText,
                Expr::value(s.translation.clone()),
            )
            .col_expr(
                chapter_sections::Column::TranslationStatus,
                Expr::value(chapter_section_status::TRANSLATED),
            )
            .filter(chapter_sections::Column::Id.eq(&s.id))
            .exec(db)
            .await?;
    }
    Ok(())
}

/// 段失败：标该段 sections=failed（不阻塞后续段）
pub async fn mark_segment_failed(db: &DatabaseConnection, section_ids: &[String]) -> AppResult<()> {
    use common::entities::chapter_sections;
    chapter_sections::Entity::update_many()
        .col_expr(
            chapter_sections::Column::TranslationStatus,
            Expr::value(chapter_section_status::FAILED),
        )
        .filter(chapter_sections::Column::Id.is_in(section_ids.to_vec()))
        .exec(db)
        .await?;
    Ok(())
}

/// 加载章内待翻译 sections（status IN no_translate/translating），按 section_idx 序。
/// translating 视为待翻译（段内未完成，重翻）。
/// 抽成接 `db` 的自由函数便于独立测试。
pub async fn load_pending_sections(
    db: &DatabaseConnection,
    chapter_id: &str,
) -> AppResult<Vec<common::entities::chapter_sections::Model>> {
    use common::entities::chapter_sections;
    let pending = chapter_sections::Entity::find()
        .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
        .filter(
            chapter_sections::Column::TranslationStatus
                .eq(chapter_section_status::NO_TRANSLATE)
                .or(chapter_sections::Column::TranslationStatus.eq(chapter_section_status::TRANSLATING)),
        )
        .order_by_asc(chapter_sections::Column::SectionIdx)
        .all(db)
        .await?;
    Ok(pending)
}

/// 章末汇总：全 translated→translated；含 failed→qa_failed；否则 translating。
/// 并从 sections 拼接 chapters.translation_text（按 section_idx 序，跳过空译文）。
pub async fn finalize_chapter_status(db: &DatabaseConnection, chapter_id: &str) -> AppResult<()> {
    use common::entities::{chapter_sections, chapters};
    let sections = chapter_sections::Entity::find()
        .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
        .order_by_asc(chapter_sections::Column::SectionIdx)
        .all(db)
        .await?;

    let all_translated = sections
        .iter()
        .all(|s| s.translation_status == chapter_section_status::TRANSLATED);
    let has_failed = sections
        .iter()
        .any(|s| s.translation_status == chapter_section_status::FAILED);
    let status = if all_translated {
        chapter_status::TRANSLATED
    } else if has_failed {
        chapter_status::QA_FAILED
    } else {
        chapter_status::TRANSLATING
    };

    // 按 idx 序拼接非空译文
    let text = sections
        .iter()
        .map(|s| s.translation_text.as_str())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");

    let model = chapters::Entity::find_by_id(chapter_id)
        .one(db)
        .await?
        .ok_or_else(|| common::error::AppError::NotFound("chapter".into()))?;
    let mut am: chapters::ActiveModel = model.into();
    am.translation_text = Set(text);
    am.translation_status = Set(status.to_string());
    am.update(db).await?;
    Ok(())
}

/// 逐章编排器
pub struct Orchestrator {
    db: DatabaseConnection,
    translator: Arc<TranslatorAgent>,
    qa: QaAgent,
    repair: Arc<RepairAgent>,
    context: ContextBuilder,
    translation_segment_size: usize,
}

impl Orchestrator {
    pub fn new(db: DatabaseConnection, llm_client: Arc<LlmClient>, config: Arc<Config>) -> Self {
        let translator = Arc::new(TranslatorAgent::new(Arc::clone(&llm_client), Arc::clone(&config)));
        let repair = Arc::new(RepairAgent::new(Arc::clone(&translator)));
        // 翻译段大小：从 LlmClient 读 effective 值（model 级 → provider 级 → 默认 10000）
        let translation_segment_size = llm_client.translation_segment_size;
        Self {
            db: db.clone(),
            translator,
            qa: QaAgent,
            repair,
            context: ContextBuilder::new(db),
            translation_segment_size,
        }
    }

    /// 逐章翻译循环（断点续跑）：跳过已 translated 的章。
    /// `cancel`：每章开始前检查，已取消则提前退出。
    pub async fn resume_chapter_loop(
        &self,
        novel_id: &str,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        self.resume_selected_chapters(novel_id, None, cancel).await
    }

    /// 逐章翻译循环（支持 `target_chapters` 切片过滤，供 `bench` 只翻指定章节）。
    pub async fn resume_selected_chapters(
        &self,
        novel_id: &str,
        target_chapters: Option<&[usize]>,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        let chapters = self.load_chapters_in_order(novel_id).await?;
        for chapter in chapters {
            // 章间检查点：已取消则提前退出
            if cancel.is_cancelled() {
                tracing::info!("resume_chapter_loop cancelled, exit");
                return Ok(());
            }
            if let Some(allowed) = target_chapters {
                let idx = chapter.chapter_idx as usize;
                if !allowed.contains(&idx) {
                    continue;
                }
            }
            // 跳过已完成章（断点续跑关键）
            if chapter.translation_status == chapter_status::TRANSLATED {
                continue;
            }
            if let Err(e) = self.translate_chapter(&chapter.id, cancel.clone()).await {
                tracing::warn!(chapter_id = %chapter.id, error = %e, "translate_chapter failed, skipping");
            }
        }
        Ok(())
    }

    /// 翻译一章（断点续跑）：只翻 pending sections；left_context 从 DB 已落库译文取；
    /// 章末由 finalize_chapter_status 从 sections 汇总状态 + 拼接译文。
    /// `cancel`：每段开始前检查，已取消则提前退出（已落库的段保留，下次 resume 续跑）。
    pub async fn translate_chapter(
        &self,
        chapter_id: &str,
        cancel: CancellationToken,
    ) -> AppResult<()> {
        use common::entities::chapter_sections;

        // 查 chapter 拿 novel_id（build_book_prefix 需要 novel_id）
        let chapter = OrmChapter::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| common::error::AppError::NotFound("chapter".into()))?;
        let novel_id = chapter.novel_id.clone();

        // 读 novel.source_language（bootstrap 落库），供 translator 拼 source 特定规则段
        let source_lang = {
            use crate::pipelines::bootstrap_qa::bootstrap::SourceLanguage;
            use common::entities::novels;
            novels::Entity::find_by_id(&novel_id)
                .one(&self.db)
                .await?
                .and_then(|n| n.source_language)
                .and_then(|s| serde_json::from_str::<SourceLanguage>(&format!("\"{s}\"")).ok())
                .unwrap_or(SourceLanguage::Other)
        };

        // 加载本 novel 的 glossary 原文 term 列表（QA 用：拦截译文残留原文术语）
        // 仅 NOVEL scope，与 ContextBuilder::build_book_prefix 的查询范围对齐；
        // 未来若引入 global/series/user scope 术语，两处需同步。
        let glossary_terms: Vec<String> = {
            use common::constants::{glossary_scope_type, glossary_status};
            use common::entities::glossary_entries;
            glossary_entries::Entity::find()
                .filter(glossary_entries::Column::ScopeType.eq(glossary_scope_type::NOVEL))
                .filter(glossary_entries::Column::ScopeId.eq(&novel_id))
                .filter(
                    glossary_entries::Column::Status
                        .eq(glossary_status::APPROVED)
                        .or(glossary_entries::Column::Status.eq(glossary_status::FROZEN)),
                )
                .all(&self.db)
                .await?
                .into_iter()
                .filter_map(|e| {
                    let src = e.source_term.as_deref()?;
                    let tgt = e.target_term.as_deref().unwrap_or("");
                    // 跳过 target 含 source 的条目（含 source==target 的不译专名，如「木良市」）：
                    // 否则译文正确用 target 也会命中 source → TermMissing 误报
                    if is_qa_checkable_term(src, tgt) {
                        Some(src.to_string())
                    } else {
                        None
                    }
                })
                .collect()
        };

        // 加载 character 原文 name 列表（QA 用：拦截人物未译）。
        // 从该 novel 的 premium job.checkpoint_json 反序列化 CheckpointState，取 analysis.characters[].name。
        // 取不到（无 job / checkpoint 损坏 / bootstrap 未产角色）→ 空列表，QA 人物检查为 no-op。
        let character_names: Vec<String> = {
            use common::entities::translation_jobs as J;
            use crate::pipelines::bootstrap_qa::bootstrap::CheckpointState;
            J::Entity::find()
                .filter(J::Column::NovelId.eq(&novel_id))
                .filter(J::Column::JobKind.eq("premium"))
                // 同 novel 可能有多条 premium job（取消重发/recover 残留）：取最新一条，
                // 避免取到旧的不完整 checkpoint 导致 character_names 静默为空
                .order_by_desc(J::Column::CreatedAt)
                .one(&self.db)
                .await?
                .and_then(|j| serde_json::from_str::<CheckpointState>(&j.checkpoint_json).ok())
                .map(|ck| ck.analysis.characters.into_iter().map(|c| c.name).collect())
                .unwrap_or_default()
        };

        // 标记 translating
        self.set_chapter_status(chapter_id, chapter_status::TRANSLATING).await?;

        let book_prefix = self.context.build_book_prefix(&novel_id).await?;
        let chapter_prefix = self.context.build_chapter_prefix(chapter_id).await?;

        // 加载全部 sections（按 idx 序）—— 用于 left_context 衔接 + finalize 汇总
        let all: Vec<chapter_sections::Model> = chapter_sections::Entity::find()
            .filter(chapter_sections::Column::ChapterId.eq(chapter_id))
            .order_by_asc(chapter_sections::Column::SectionIdx)
            .all(&self.db)
            .await?;

        // 只翻 pending（status IN no_translate/translating）
        let pending = load_pending_sections(&self.db, chapter_id).await?;

        // 章已无待翻译：直接 finalize（仍需汇总状态/拼接译文）
        if pending.is_empty() {
            finalize_chapter_status(&self.db, chapter_id).await?;
            return Ok(());
        }

        // left_context 初始值：取 all 里最后一个 translated section 的译文（段间衔接）
        let mut left_context: Option<String> = all
            .iter()
            .rev()
            .find(|s| s.translation_status == chapter_section_status::TRANSLATED)
            .map(|s| s.translation_text.clone());

        let seg_input: Vec<(usize, String, String)> = pending
            .iter()
            .map(|s| (s.section_idx as usize, s.id.clone(), s.source_text.clone()))
            .collect();
        let segments = split_into_segments(&seg_input, self.translation_segment_size);

        for segment in &segments {
            // 段间检查点：已取消则提前退出（已落库的段保留，下次 resume 续跑）
            if cancel.is_cancelled() {
                tracing::info!(chapter_id, "translate_chapter cancelled mid-chapter, exit");
                return Ok(());
            }
            let mut out = match self
                .translator
                .translate(segment, &book_prefix, &chapter_prefix, source_lang, left_context.as_deref(), None)
                .await
            {
                Ok(o) => o,
                Err(e) => {
                    // 段翻译失败：标该段 sections=failed，**不 break**，继续下一段
                    tracing::warn!(error = %e, "translate segment failed");
                    let failed_ids = segment
                        .sections
                        .iter()
                        .map(|(_, id, _)| id.clone())
                        .collect::<Vec<_>>();
                    if let Err(pe) = mark_segment_failed(&self.db, &failed_ids).await {
                        tracing::warn!(error = %pe, "mark_segment_failed failed");
                    }
                    continue;
                }
            };

            // QA + Repair 循环
            for _round in 0..MAX_REPAIR_ROUNDS {
                let report = self.qa.check(segment, &out, &glossary_terms, &character_names);
                if report.passed {
                    break;
                }
                tracing::warn!(issues = ?report.issues, "QA failed, repairing");
                out = match self
                    .repair
                    .repair(segment, &book_prefix, &chapter_prefix, source_lang, left_context.as_deref(), &report)
                    .await
                {
                    Ok(o) => o,
                    Err(e) => {
                        tracing::warn!(error = %e, "repair failed");
                        break;
                    }
                };
            }

            // 段级落库：每段翻译完成后立即把译文写入 chapter_sections（断点重启安全）
            if let Err(pe) = persist_segment(&self.db, &out).await {
                tracing::warn!(error = %pe, "persist_segment failed");
            }

            // 更新左邻（最后一个 section 译文）
            left_context = out.sections.last().map(|s| s.translation.clone());
        }

        // 章末：从 sections 汇总状态 + 拼接译文（不再用 in-memory collected）
        finalize_chapter_status(&self.db, chapter_id).await?;
        Ok(())
    }

    async fn set_chapter_status(&self, chapter_id: &str, status: &str) -> AppResult<()> {
        let model = OrmChapter::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| common::error::AppError::NotFound("chapter".into()))?;
        let mut am: OrmChapter::ActiveModel = model.into();
        am.translation_status = Set(status.to_string());
        am.update(&self.db).await?;
        Ok(())
    }

    async fn load_chapters_in_order(&self, novel_id: &str) -> AppResult<Vec<OrmChapter::Model>> {
        let chapters = OrmChapter::Entity::find()
            .filter(OrmChapter::Column::NovelId.eq(novel_id))
            .order_by_asc(OrmChapter::Column::ChapterIdx)
            .all(&self.db)
            .await?;
        Ok(chapters)
    }
}

#[cfg(test)]
mod tests {
    use super::{finalize_chapter_status, load_pending_sections, mark_segment_failed, persist_segment};
    use common::constants::{chapter_section_status, chapter_status};
    use common::entities::{chapter_sections, chapters, novels};
    use crate::pipelines::bootstrap_qa::test_support::setup_test_db;
    use crate::pipelines::bootstrap_qa::types::{TranslationOutput, TranslatedSection};
    use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, ActiveValue::Set};

    /// 构造测试用 chapter + N 个 section（translation_status=no_translate）
    async fn seed_chapter_with_sections(
        db: &sea_orm::DatabaseConnection,
        chapter_id: &str,
        section_ids: &[&str],
    ) {
        let now = chrono::Utc::now().timestamp();
        // novel 外键（FK 启用）
        novels::ActiveModel {
            id: Set("n_test".into()),
            user_id: Set("u".into()),
            folder_id: Set(None),
            title: Set("t".into()),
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
        }
        .insert(db)
        .await
        .expect("insert novel");

        chapters::ActiveModel {
            id: Set(chapter_id.to_string()),
            novel_id: Set("n_test".into()),
            chapter_idx: Set(0),
            title: Set(None),
            source_text: Set("".into()),
            normalized_text: Set("".into()),
            source_text_scalar_count: Set(0),
            summary: Set(None),
            translation_text: Set("".into()),
            translation_status: Set(chapter_section_status::NO_TRANSLATE.into()),
        }
        .insert(db)
        .await
        .expect("insert chapter");

        for (i, sid) in section_ids.iter().enumerate() {
            chapter_sections::ActiveModel {
                id: Set((*sid).to_string()),
                chapter_id: Set(chapter_id.to_string()),
                novel_id: Set("n_test".into()),
                section_idx: Set(i as i64),
                source_text_scalar_start: Set(0),
                source_text_scalar_end: Set(0),
                source_text: Set(format!("原文{i}")),
                source_text_scalar_count: Set(0),
                status: Set(chapter_section_status::NO_TRANSLATE.into()),
                translation_text: Set("".into()),
                translation_status: Set(chapter_section_status::NO_TRANSLATE.into()),
                created_at: Set(now),
            }
            .insert(db)
            .await
            .expect("insert section");
        }
    }

    async fn load_section_status_text(
        db: &sea_orm::DatabaseConnection,
        sid: &str,
    ) -> (String, String) {
        let m = chapter_sections::Entity::find_by_id(sid)
            .one(db)
            .await
            .expect("query section")
            .expect("section missing");
        (m.translation_status, m.translation_text)
    }

    /// 设置某 section 的 translation_status + translation_text（用 update_many）
    async fn set_section_state(
        db: &sea_orm::DatabaseConnection,
        sid: &str,
        status: &str,
        text: &str,
    ) {
        use sea_orm::sea_query::Expr;
        chapter_sections::Entity::update_many()
            .col_expr(
                chapter_sections::Column::TranslationStatus,
                Expr::value(status),
            )
            .col_expr(
                chapter_sections::Column::TranslationText,
                Expr::value(text),
            )
            .filter(chapter_sections::Column::Id.eq(sid))
            .exec(db)
            .await
            .expect("set_section_state");
    }

    async fn load_chapter_status_text(
        db: &sea_orm::DatabaseConnection,
        chapter_id: &str,
    ) -> (String, String) {
        let m = chapters::Entity::find_by_id(chapter_id)
            .one(db)
            .await
            .expect("query chapter")
            .expect("chapter missing");
        (m.translation_status, m.translation_text)
    }

    #[tokio::test]
    async fn persist_segment_writes_translated() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s1", "s2"]).await;

        let out = TranslationOutput {
            sections: vec![
                TranslatedSection { id: "s1".into(), translation: "译1".into() },
                TranslatedSection { id: "s2".into(), translation: "译2".into() },
            ],
        };
        persist_segment(&db, &out).await.expect("persist_segment");

        let (st1, tx1) = load_section_status_text(&db, "s1").await;
        let (st2, tx2) = load_section_status_text(&db, "s2").await;
        assert_eq!(st1, chapter_section_status::TRANSLATED);
        assert_eq!(tx1, "译1");
        assert_eq!(st2, chapter_section_status::TRANSLATED);
        assert_eq!(tx2, "译2");
    }

    #[tokio::test]
    async fn mark_segment_failed_sets_failed() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s1", "s2"]).await;

        // 仅标 s1=failed，s2 应保持不变
        mark_segment_failed(&db, &["s1".to_string()])
            .await
            .expect("mark_segment_failed");

        let (st1, _) = load_section_status_text(&db, "s1").await;
        let (st2, _) = load_section_status_text(&db, "s2").await;
        assert_eq!(st1, chapter_section_status::FAILED);
        assert_eq!(
            st2, chapter_section_status::NO_TRANSLATE,
            "未传入的 section 状态不应被改动"
        );
    }

    #[tokio::test]
    async fn load_pending_sections_filters_translated() {
        let db = setup_test_db().await;
        // 1 章 4 section：s0/s1=translated，s2=no_translate，s3=translating
        seed_chapter_with_sections(&db, "c1", &["s0", "s1", "s2", "s3"]).await;
        set_section_state(&db, "s0", chapter_section_status::TRANSLATED, "译0").await;
        set_section_state(&db, "s1", chapter_section_status::TRANSLATED, "译1").await;
        // s2 默认 no_translate；s3 设为 translating
        set_section_state(&db, "s3", chapter_section_status::TRANSLATING, "").await;

        let pending = load_pending_sections(&db, "c1").await.expect("load_pending_sections");
        let ids: Vec<&str> = pending.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["s2", "s3"], "translating 应被纳入待翻译，translated 应过滤");
    }

    #[tokio::test]
    async fn finalize_all_translated() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s0", "s1"]).await;
        set_section_state(&db, "s0", chapter_section_status::TRANSLATED, "译0").await;
        set_section_state(&db, "s1", chapter_section_status::TRANSLATED, "译1").await;

        finalize_chapter_status(&db, "c1").await.expect("finalize");

        let (st, text) = load_chapter_status_text(&db, "c1").await;
        assert_eq!(st, chapter_status::TRANSLATED);
        assert_eq!(text, "译0\n\n译1", "translation_text 应按 idx 拼接全部译文");
    }

    #[tokio::test]
    async fn finalize_with_failed() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s0", "s1", "s2"]).await;
        set_section_state(&db, "s0", chapter_section_status::TRANSLATED, "译0").await;
        set_section_state(&db, "s1", chapter_section_status::FAILED, "").await;
        set_section_state(&db, "s2", chapter_section_status::TRANSLATED, "译2").await;

        finalize_chapter_status(&db, "c1").await.expect("finalize");

        let (st, _) = load_chapter_status_text(&db, "c1").await;
        assert_eq!(st, chapter_status::QA_FAILED, "含 failed → qa_failed");
    }

    #[tokio::test]
    async fn finalize_with_pending() {
        let db = setup_test_db().await;
        seed_chapter_with_sections(&db, "c1", &["s0", "s1"]).await;
        set_section_state(&db, "s0", chapter_section_status::TRANSLATED, "译0").await;
        // s1 保持 no_translate
        finalize_chapter_status(&db, "c1").await.expect("finalize");

        let (st, _) = load_chapter_status_text(&db, "c1").await;
        assert_eq!(st, chapter_status::TRANSLATING, "含 no_translate → translating");
    }

    #[test]
    fn is_qa_checkable_term_skips_when_target_contains_source() {
        use super::is_qa_checkable_term;
        // source==target（中文专名不译）：译文正确用 target 也会命中 source → 不可检查
        assert!(!is_qa_checkable_term("木良市", "木良市"));
        // target 含 source 子串：同样无法区分"用译名"与"残留原文"
        assert!(!is_qa_checkable_term("コギ", "店舗コギ"));
    }

    #[test]
    fn is_qa_checkable_term_keeps_translated_pairs() {
        use super::is_qa_checkable_term;
        // 正常译名（target 不含 source）：可检查
        assert!(is_qa_checkable_term("タバスコ", "塔巴斯科"));
        assert!(is_qa_checkable_term("パティスリー・コギ", "科吉甜点店"));
    }
}
