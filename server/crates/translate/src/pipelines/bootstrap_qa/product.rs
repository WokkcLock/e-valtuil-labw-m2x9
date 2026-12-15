//! `bootstrap_qa` 的预分析产物：全书级的源语言、文风、角色与术语。
//!
//! 存放在 `pipeline_states` 的 novel 域、键 [`STATE_KEY_BOOTSTRAP`]，是「资产」而不是「进度」：
//! 重译、换流水线都保留，只有重新跑预分析才会整体覆盖。翻译时由 `context.rs` 渲染成全书前缀，
//! 术语部分同时作为本流水线的只读术语表（[`crate::pipeline::GlossaryEditor`]）。
//!
//! bootstrap 的断点（`CheckpointState`）仍留在 `translation_jobs.checkpoint_json`，不在这里。

use serde::{Deserialize, Serialize};

use common::error::AppResult;
use common::pipeline_state::PipelineStateStore;
use sea_orm::DatabaseConnection;

use super::bootstrap::{CharacterEntry, TerminologyEntry};

/// novel 域状态键。
pub const STATE_KEY_BOOTSTRAP: &str = "bootstrap";

const SCOPE_NOVEL: &str = "novel";

/// 一本书的预分析产物。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootstrapProduct {
    /// 源语言的库内表示（`novels.source_language`，见 [`SourceLanguage::as_db_str`]）。
    #[serde(default)]
    pub source_language: String,
    /// 文风翻译提示。
    #[serde(default)]
    pub style_notes: String,
    #[serde(default)]
    pub characters: Vec<CharacterEntry>,
    #[serde(default)]
    pub terminology: Vec<TerminologyEntry>,
}

impl BootstrapProduct {
    /// 从 bootstrap 的分析状态取产物部分。
    pub fn from_analysis(analysis: &super::bootstrap::BootstrapState) -> Self {
        Self {
            source_language: analysis.source_language.as_db_str().to_owned(),
            style_notes: analysis.style_notes.clone(),
            characters: analysis.characters.clone(),
            terminology: analysis.terminology.clone(),
        }
    }

    /// 全书前缀第一行：原始语言 + 文风翻译提示（与旧 glossary 的 STYLE 行文案一致）。
    pub fn style_line(&self) -> String {
        format!(
            "原始语言: {}, 文风翻译提示: {}",
            self.source_language, self.style_notes
        )
    }

    /// 已知角色信息块（与旧 glossary 的 PERSON 行文案一致）；没有角色时返回 `None`。
    pub fn character_text(&self) -> Option<String> {
        if self.characters.is_empty() {
            return None;
        }
        let mut text = String::from("[已知角色信息]\n");
        for (idx, entry) in self.characters.iter().enumerate() {
            let mut entry_text = format!(
                "角色{}\n名字: {}\n角色画像: {}\n角色特点: {}\n语气: {}",
                idx + 1,
                entry.name,
                entry.role,
                entry.traits,
                entry.voice
            );
            if !entry.aliases.is_empty() {
                entry_text.push_str(&format!(
                    "\n与名字等效的称呼:{}",
                    entry.aliases.join(", ")
                ));
            }
            entry_text.push_str("\n\n");
            text.push_str(&entry_text);
        }
        Some(text)
    }
}

/// 读某本书的预分析产物；没跑过预分析时为 `None`。
pub async fn load_product(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<Option<BootstrapProduct>> {
    PipelineStateStore::get_json::<BootstrapProduct>(
        db,
        novel_id,
        super::PIPELINE_NAME,
        SCOPE_NOVEL,
        novel_id,
        STATE_KEY_BOOTSTRAP,
    )
    .await
}

/// 整体覆盖某本书的预分析产物。
pub async fn save_product(
    db: &DatabaseConnection,
    novel_id: &str,
    product: &BootstrapProduct,
) -> AppResult<()> {
    PipelineStateStore::put_json(
        db,
        novel_id,
        super::PIPELINE_NAME,
        SCOPE_NOVEL,
        novel_id,
        STATE_KEY_BOOTSTRAP,
        product,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{insert_novel, setup_test_db};

    #[tokio::test]
    async fn product_round_trips_per_novel() {
        let db = setup_test_db().await;
        insert_novel(&db, "n_a").await;
        insert_novel(&db, "n_b").await;
        assert!(load_product(&db, "n_a").await.unwrap().is_none());

        let product = BootstrapProduct {
            source_language: "english".into(),
            style_notes: "dry wit".into(),
            characters: vec![CharacterEntry {
                name: "Alice".into(),
                role: "lead".into(),
                traits: "brave".into(),
                aliases: vec!["Al".into()],
                voice: "calm".into(),
            }],
            terminology: vec![],
        };
        save_product(&db, "n_a", &product).await.unwrap();

        assert_eq!(load_product(&db, "n_a").await.unwrap(), Some(product.clone()));
        assert!(load_product(&db, "n_b").await.unwrap().is_none(), "产物按书隔离");

        // 再存一次是整体覆盖，不是追加
        save_product(&db, "n_a", &BootstrapProduct::default()).await.unwrap();
        assert_eq!(load_product(&db, "n_a").await.unwrap(), Some(BootstrapProduct::default()));
    }

    #[test]
    fn renders_style_and_character_text_like_the_legacy_glossary() {
        let product = BootstrapProduct {
            source_language: "english".into(),
            style_notes: "dry wit".into(),
            characters: vec![CharacterEntry {
                name: "Alice".into(),
                role: "lead".into(),
                traits: "brave".into(),
                aliases: vec!["Al".into(), "Ali".into()],
                voice: "calm".into(),
            }],
            terminology: vec![],
        };
        assert_eq!(product.style_line(), "原始语言: english, 文风翻译提示: dry wit");
        assert_eq!(
            product.character_text().unwrap(),
            "[已知角色信息]\n角色1\n名字: Alice\n角色画像: lead\n角色特点: brave\n语气: calm\n与名字等效的称呼:Al, Ali\n\n"
        );
        assert!(BootstrapProduct::default().character_text().is_none());
    }
}
