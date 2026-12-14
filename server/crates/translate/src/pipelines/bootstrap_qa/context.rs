use sea_orm::DatabaseConnection;
use common::error::AppResult;

/// 4 层上下文构建器
pub struct ContextBuilder {
    db: DatabaseConnection,
}

impl ContextBuilder {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// 层1：全书稳定前缀 —— glossary_entries
    ///
    /// 注意：原设计计划读 `novels.bootstrap_data_json`，但该列已被 migration
    /// `20260607000001_premium_resumable.sql` 删除；bootstrap 分析结果现在由
    /// `BootStrapAgent::finish_bootstrap` 转化后全部写入 `glossary_entries`
    /// （scope_type='novel', status='frozen', origin='bootstrap_agent'，关键
    /// 内容存于 `prompt_hint` 字段）。因此全书前缀只从 glossary_entries 渲染：
    /// 本流水线的 novel 范围 approved/frozen 行（排除用户手工维护的 origin），
    /// 加上共享加载器 [`crate::contract::load_user_glossary_rows`] 取回的用户术语
    /// （全局或本小说），合并后按 priority 降序注入。
    pub async fn build_book_prefix(&self, novel_id: &str) -> AppResult<String> {
        use common::constants::{glossary_origin, glossary_scope_type, glossary_status};
        use common::entities::glossary_entries;
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

        // 流水线自己的行：novel 范围 approved + frozen；排除 user / manual，
        // 它们由下面的共享加载器统一取回，避免本小说的用户行被注入两次
        let mut entries = glossary_entries::Entity::find()
            .filter(glossary_entries::Column::ScopeType.eq(glossary_scope_type::NOVEL))
            .filter(glossary_entries::Column::ScopeId.eq(novel_id))
            .filter(
                glossary_entries::Column::Status
                    .eq(glossary_status::APPROVED)
                    .or(glossary_entries::Column::Status.eq(glossary_status::FROZEN)),
            )
            .filter(
                glossary_entries::Column::Origin
                    .is_not_in([glossary_origin::USER, glossary_origin::MANUAL]),
            )
            .all(&self.db)
            .await?;
        // 用户行里既没有提示文本也没有原文的，注入进去只会渲染成「 → 译文」，跳过（与窗口直译一致）
        let non_blank =
            |value: &Option<String>| value.as_deref().is_some_and(|v| !v.trim().is_empty());
        entries.extend(
            crate::contract::load_user_glossary_rows(&self.db, novel_id)
                .await?
                .into_iter()
                .filter(|row| non_blank(&row.prompt_hint) || non_blank(&row.source_term)),
        );
        // priority 大的先注入（KV cache 友好）：两路来源合并后统一做稳定排序
        entries.sort_by(|a, b| b.priority.cmp(&a.priority));

        let lines = entries
            .iter()
            .map(|e| {
                // 优先用 prompt_hint（bootstrap agent 产出的完整提示文本），
                // 否则 fallback 到 source_term → target_term 的简单渲染。
                match e.prompt_hint.as_deref() {
                    Some(hint) if !hint.trim().is_empty() => hint.to_string(),
                    _ => {
                        let term = e.source_term.clone().unwrap_or_default();
                        let target = e.target_term.clone().unwrap_or_default();
                        format!("{} → {}", term, target)
                    }
                }
            })
            .collect::<Vec<_>>();

        if lines.is_empty() {
            Ok(String::new())
        } else {
            Ok(format!("Glossary:\n{}", lines.join("\n")))
        }
    }

    /// 层2：章节稳定前缀 —— chapters.summary（bootstrap 产出的章摘要，可空）
    pub async fn build_chapter_prefix(&self, chapter_id: &str) -> AppResult<String> {
        use common::entities::chapters;
        use sea_orm::EntityTrait;
        let chapter = chapters::Entity::find_by_id(chapter_id)
            .one(&self.db)
            .await?
            .ok_or_else(|| common::error::AppError::NotFound("chapter not found".into()))?;
        Ok(chapter.summary.unwrap_or_default())
    }

    /// 层3：section 动态上下文
    pub async fn build_section_context(
        &self,
        _section_ids: &[&str],
        _left_translated_count: usize,
        _right_original_count: usize,
    ) -> AppResult<String> {
        todo!("build_section_context: 动态拼装 section 级上下文")
    }

    /// 层4：修正信息（仅 repair 时附加）
    pub fn build_repair_context(&self, qa_failure: &str) -> String {
        format!("Previous translation failed QA:\n{}", qa_failure)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{insert_novel, setup_test_db, uid};
    use common::constants::{
        glossary_default_priority, glossary_origin, glossary_scope_type, glossary_status,
        glossary_term_type,
    };
    use common::entities::glossary_entries as OrmGlossaryEntry;
    use common::utils::uuid::new_glossary_entry_id;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    async fn seed_term(
        db: &sea_orm::DatabaseConnection,
        novel_id: &str,
        source: &str,
        target: &str,
    ) {
        let now = chrono::Utc::now().timestamp();
        OrmGlossaryEntry::ActiveModel {
            id: Set(new_glossary_entry_id()),
            scope_type: Set(glossary_scope_type::NOVEL.into()),
            scope_id: Set(Some(novel_id.into())),
            source_term: Set(Some(source.into())),
            target_term: Set(Some(target.into())),
            term_type: Set(glossary_term_type::TERM.into()),
            prompt_hint: sea_orm::ActiveValue::NotSet,
            description: sea_orm::ActiveValue::NotSet,
            status: Set(glossary_status::FROZEN.into()),
            origin: Set(glossary_origin::BOOTSTRAP_AGENT.into()),
            priority: Set(glossary_default_priority::BOOTSTRAP_AGENT),
            note: sea_orm::ActiveValue::NotSet,
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(db)
        .await
        .expect("seed term");
    }

    #[tokio::test]
    async fn book_prefix_renders_term_kv_pair() {
        let db = setup_test_db().await;
        seed_term(&db, "n_ctx", "タバスコ", "塔巴斯科").await;

        let ctx = ContextBuilder::new(db);
        let prefix = ctx.build_book_prefix("n_ctx").await.expect("build prefix");

        assert!(
            prefix.contains("タバスコ → 塔巴斯科"),
            "应渲染原文→译名 KV，实际: {prefix}"
        );
    }

    /// 插一条可配置 scope / status / origin / priority 的术语行（渲染走 KV 兜底）。
    #[allow(clippy::too_many_arguments)]
    async fn seed_entry(
        db: &sea_orm::DatabaseConnection,
        scope_type: &str,
        scope_id: Option<&str>,
        status: &str,
        origin: &str,
        priority: i64,
        source: &str,
        target: &str,
    ) {
        let now = chrono::Utc::now().timestamp();
        OrmGlossaryEntry::ActiveModel {
            id: Set(new_glossary_entry_id()),
            scope_type: Set(scope_type.into()),
            scope_id: Set(scope_id.map(str::to_owned)),
            source_term: Set(Some(source.into())),
            target_term: Set(Some(target.into())),
            term_type: Set(glossary_term_type::TERM.into()),
            prompt_hint: sea_orm::ActiveValue::NotSet,
            description: sea_orm::ActiveValue::NotSet,
            status: Set(status.into()),
            origin: Set(origin.into()),
            priority: Set(priority),
            note: sea_orm::ActiveValue::NotSet,
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(db)
        .await
        .expect("seed entry");
    }

    #[tokio::test]
    async fn book_prefix_injects_user_terms_and_orders_by_priority_desc() {
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        insert_novel(&db, &novel_id).await;

        // 全局用户术语：各流水线都要注入，优先级最高
        seed_entry(
            &db,
            glossary_scope_type::GLOBAL,
            None,
            glossary_status::APPROVED,
            glossary_origin::USER,
            glossary_default_priority::USER,
            "セラ",
            "赛拉",
        )
        .await;
        // 本小说的用户术语：优先级最低，验证跨来源的降序
        seed_entry(
            &db,
            glossary_scope_type::NOVEL,
            Some(&novel_id),
            glossary_status::APPROVED,
            glossary_origin::USER,
            300,
            "王都",
            "王城",
        )
        .await;
        // 被驳回的用户术语：任何情况下都不注入
        seed_entry(
            &db,
            glossary_scope_type::GLOBAL,
            None,
            glossary_status::REJECTED,
            glossary_origin::USER,
            glossary_default_priority::USER,
            "驳回词",
            "不该出现",
        )
        .await;
        // 既没有原文也没有提示文本的用户行：没有可注入的内容，跳过
        seed_entry(
            &db,
            glossary_scope_type::NOVEL,
            Some(&novel_id),
            glossary_status::APPROVED,
            glossary_origin::USER,
            999999,
            "",
            "",
        )
        .await;
        // 本流水线自己的 agent 行：仍然注入
        seed_term(&db, &novel_id, "タバスコ", "塔巴斯科").await;

        let ctx = ContextBuilder::new(db);
        let prefix = ctx
            .build_book_prefix(&novel_id)
            .await
            .expect("build prefix");

        for fragment in ["セラ → 赛拉", "タバスコ → 塔巴斯科", "王都 → 王城"]
        {
            assert!(
                prefix.contains(fragment),
                "应包含 {fragment}，实际: {prefix}"
            );
        }
        assert!(
            !prefix.contains("驳回词"),
            "被驳回的行不注入，实际: {prefix}"
        );

        // priority 大的先注入：全局用户(999999) → agent(5599) → 本小说用户(300)
        let (global, agent, novel_user) = (
            prefix.find("セラ → 赛拉").expect("global user line"),
            prefix.find("タバスコ → 塔巴斯科").expect("agent line"),
            prefix.find("王都 → 王城").expect("novel user line"),
        );
        assert!(
            global < agent && agent < novel_user,
            "行应按 priority 降序排列，实际: {prefix}"
        );
        assert_eq!(
            prefix.lines().count(),
            4,
            "只有标题和 3 条有效术语，空的用户行被跳过，实际: {prefix}"
        );
    }
}
