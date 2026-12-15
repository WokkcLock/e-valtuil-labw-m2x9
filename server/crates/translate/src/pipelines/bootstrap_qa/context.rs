use common::error::AppResult;
use sea_orm::DatabaseConnection;

/// 4 层上下文构建器
pub struct ContextBuilder {
    db: DatabaseConnection,
}

impl ContextBuilder {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// 层1：全书稳定前缀 —— 本流水线的预分析产物
    ///
    /// 由 [`product::load_product`](super::product::load_product) 读 `pipeline_states` 里的预分析产物
    /// （文风 / 角色 / 术语，是资产：重译、换流水线都保留）并渲染成提示词，文案与旧 glossary 行一致。
    /// 没跑过预分析时返回空串。
    pub async fn build_book_prefix(&self, novel_id: &str) -> AppResult<String> {
        let Some(product) = super::product::load_product(&self.db, novel_id).await? else {
            return Ok(String::new());
        };
        let mut lines = vec![product.style_line()];
        if let Some(characters) = product.character_text() {
            lines.push(characters);
        }
        for term in &product.terminology {
            lines.push(format!("{} → {}", term.term, term.target_term));
        }
        Ok(format!("Glossary:\n{}", lines.join("\n")))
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
    use crate::pipelines::bootstrap_qa::bootstrap::{CharacterEntry, TerminologyEntry};
    use crate::pipelines::bootstrap_qa::product::{save_product, BootstrapProduct};
    use crate::test_support::{insert_novel, setup_test_db, uid};

    #[tokio::test]
    async fn book_prefix_is_empty_without_a_product() {
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        insert_novel(&db, &novel_id).await;
        let prefix = ContextBuilder::new(db)
            .build_book_prefix(&novel_id)
            .await
            .expect("build prefix");
        assert_eq!(prefix, "");
    }

    #[tokio::test]
    async fn book_prefix_renders_style_characters_and_terms_per_novel() {
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        let other = uid("novel");
        insert_novel(&db, &novel_id).await;
        insert_novel(&db, &other).await;
        save_product(
            &db,
            &novel_id,
            &BootstrapProduct {
                source_language: "english".into(),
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
                    description: String::new(),
                }],
            },
        )
        .await
        .unwrap();

        let ctx = ContextBuilder::new(db);
        let prefix = ctx.build_book_prefix(&novel_id).await.expect("build prefix");
        assert!(prefix.contains("[已知角色信息]\n角色1\n名字: Alice"), "{prefix}");
        assert!(prefix.starts_with("Glossary:\n原始语言: english, 文风翻译提示: dry wit\n"), "{prefix}");
        assert!(prefix.contains("名字: Alice"), "{prefix}");
        assert!(prefix.ends_with("Hogwarts → 霍格沃茨"), "{prefix}");

        // 产物按书隔离
        assert_eq!(ctx.build_book_prefix(&other).await.unwrap(), "");
    }
}
