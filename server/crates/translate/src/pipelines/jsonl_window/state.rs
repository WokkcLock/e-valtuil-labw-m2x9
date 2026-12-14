//! `jsonl_window` 的私有状态：只写 `pipeline_states`，不触碰 `chapter_sections`。
//!
//! - 章节域 `items`：每章一条，记录块/脚注粒度的原文、译文与状态，是断点续跑的唯一依据。
//! - 全书域 `glossary`：见 [`crate::pipelines::jsonl_window::glossary`]。
//!
//! 章节全部译完并经后向契约落库后，`items` 行即被删除；原文改动通过指纹感知，
//! `(键, 原文)` 仍然相同的条目保留译文，其余重新排队。

use common::doc_ir::{ChapterDocument, is_safe_fn_id, strip_micro_markup};
use common::entities::chapters;
use common::error::AppResult;
use common::pipeline_state::PipelineStateStore;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::contract::{ChapterTranslationInput, has_visible_text, resolve_chapter_source_doc};

pub const PIPELINE_NAME: &str = "jsonl_window";

/// 章节域状态键：块/脚注粒度的翻译进度。
pub const STATE_KEY_ITEMS: &str = "items";

/// 全书域状态键：术语提取结果与种子账本。
pub const STATE_KEY_GLOSSARY: &str = "glossary";

const SCOPE_CHAPTER: &str = "chapter";
const SCOPE_NOVEL: &str = "novel";

/// 私有状态的结构版本；不一致时视为无状态并重建。
pub const STATE_VERSION: u32 = 1;

/// 条目键：正文块用块下标，脚注用脚注 id。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ItemKey {
    #[serde(rename = "b")]
    Block(u32),
    #[serde(rename = "f")]
    Footnote(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    /// 待译（含尚未轮到与因取消未执行的条目）。
    #[default]
    None,
    Translated,
    /// 本次运行内重试预算已用尽仍未得到有效译文。
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemState {
    pub k: ItemKey,
    #[serde(default)]
    pub src: String,
    #[serde(default)]
    pub dst: String,
    #[serde(default)]
    pub st: ItemStatus,
    /// 本次运行内已重试的次数，跨运行不累计。
    #[serde(default)]
    pub rc: u32,
}

impl ItemState {
    fn pending(key: ItemKey, src: impl Into<String>) -> Self {
        Self {
            k: key,
            src: src.into(),
            dst: String::new(),
            st: ItemStatus::None,
            rc: 0,
        }
    }
}

/// 章节域私有状态（`pipeline_states` 的一行 payload）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterItems {
    #[serde(default)]
    pub v: u32,
    /// 原文指纹；与当前章节不一致时按 `(键, 原文)` 逐条对齐而不是整章作废。
    #[serde(default)]
    pub src_fp: String,
    #[serde(default)]
    pub items: Vec<ItemState>,
}

/// 一章在本次运行中的内存态：前向投影 + 与私有状态对齐后的条目。
#[derive(Debug, Clone)]
pub struct ChapterRun {
    pub chapter: chapters::Model,
    pub doc: ChapterDocument,
    pub items: Vec<ItemState>,
    /// 与 `items` 一一对应的去标记纯文本，供术语匹配与术语取证使用。
    pub plain: Vec<String>,
    pub src_fp: String,
}

impl ChapterRun {
    /// 前向投影：把章节行经契约转成块/脚注粒度的条目，全部为待译状态。
    pub fn project(chapter: &chapters::Model) -> AppResult<Self> {
        let doc = resolve_chapter_source_doc(chapter)?;
        let chapter_idx = usize::try_from(chapter.chapter_idx).unwrap_or(0);
        let input = ChapterTranslationInput::from_doc(
            &chapter.id,
            chapter_idx,
            chapter.title.clone(),
            &doc,
        );

        let mut hasher = Sha256::new();
        let mut items = Vec::new();
        let mut plain = Vec::new();

        for block in input.iter_blocks() {
            hasher.update(b"b");
            hasher.update(block.block_idx.to_le_bytes());
            hasher.update(b"\0");
            hasher.update(block.text.as_bytes());
            hasher.update(b"\0");
            items.push(ItemState::pending(
                ItemKey::Block(block.block_idx),
                block.text.clone(),
            ));
            plain.push(strip_micro_markup(&block.text));
        }
        for (fn_id, text) in &input.footnotes {
            // 不安全的脚注 id 无法通过后向契约的校验，不值得送入模型
            if !is_safe_fn_id(fn_id) {
                continue;
            }
            hasher.update(b"f");
            hasher.update(fn_id.as_bytes());
            hasher.update(b"\0");
            hasher.update(text.as_bytes());
            hasher.update(b"\0");
            items.push(ItemState::pending(
                ItemKey::Footnote(fn_id.clone()),
                text.clone(),
            ));
            plain.push(strip_micro_markup(text));
        }

        Ok(Self {
            chapter: chapter.clone(),
            doc,
            items,
            plain,
            src_fp: hex::encode(hasher.finalize()),
        })
    }

    /// 用已存状态恢复进度：`(键, 原文)` 都相同的条目保留译文，其余重新排队。
    ///
    /// `failed` 的条目同样重新排队且重试计数清零——重试预算不跨运行累计。
    pub fn reconcile(&mut self, stored: &ChapterItems) {
        for item in &mut self.items {
            item.dst.clear();
            item.st = ItemStatus::None;
            item.rc = 0;
            if let Some(prev) = stored
                .items
                .iter()
                .find(|prev| prev.k == item.k && prev.src == item.src)
                && prev.st == ItemStatus::Translated
                && has_visible_text(&prev.dst)
            {
                item.dst.clone_from(&prev.dst);
                item.st = ItemStatus::Translated;
            }
        }
    }

    pub fn to_state(&self) -> ChapterItems {
        ChapterItems {
            v: STATE_VERSION,
            src_fp: self.src_fp.clone(),
            items: self.items.clone(),
        }
    }

    pub fn translated_count(&self) -> usize {
        self.items
            .iter()
            .filter(|item| item.st == ItemStatus::Translated)
            .count()
    }

    /// 全部条目都已译出（没有条目的章节也算完成，落空译文即可）。
    pub fn is_complete(&self) -> bool {
        self.items
            .iter()
            .all(|item| item.st == ItemStatus::Translated)
    }

    pub fn pending_indexes(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.st != ItemStatus::Translated)
            .map(|(index, _)| index)
            .collect()
    }
}

/// 读取章节域状态。缺失、损坏或版本不符都返回 `None`，由调用方重新投影。
pub async fn load_chapter_items(
    db: &DatabaseConnection,
    novel_id: &str,
    chapter_id: &str,
) -> Option<ChapterItems> {
    let loaded = PipelineStateStore::get_json::<ChapterItems>(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_CHAPTER,
        chapter_id,
        STATE_KEY_ITEMS,
    )
    .await;
    match loaded {
        Ok(Some(state)) if state.v == STATE_VERSION => Some(state),
        Ok(Some(state)) => {
            tracing::warn!(
                chapter_id,
                found = state.v,
                expected = STATE_VERSION,
                "jsonl_window: chapter state version mismatch, rebuilding"
            );
            None
        }
        Ok(None) => None,
        Err(err) => {
            tracing::warn!(chapter_id, error = %err, "jsonl_window: chapter state unreadable, rebuilding");
            None
        }
    }
}

pub async fn save_chapter_items(
    db: &DatabaseConnection,
    novel_id: &str,
    chapter_id: &str,
    state: &ChapterItems,
) -> AppResult<()> {
    PipelineStateStore::put_json(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_CHAPTER,
        chapter_id,
        STATE_KEY_ITEMS,
        state,
    )
    .await
}

pub async fn delete_chapter_items(
    db: &DatabaseConnection,
    novel_id: &str,
    chapter_id: &str,
) -> AppResult<()> {
    PipelineStateStore::delete_scopes(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_CHAPTER,
        STATE_KEY_ITEMS,
        &[chapter_id.to_owned()],
    )
    .await
    .map(|_| ())
}

/// 回收不再待译的章节遗留的章节域状态（已被结算、跳过或删除的章节）。
///
/// `keep_chapter_ids` 是当前仍可能续跑的章节；切片运行时应传入全部待译章节而不只是本次选中的，
/// 否则会把切片之外章节的进度一并删掉。
pub async fn prune_stale_chapter_states(
    db: &DatabaseConnection,
    novel_id: &str,
    keep_chapter_ids: &[String],
) -> AppResult<u64> {
    let stored = PipelineStateStore::list_scope_ids(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_CHAPTER,
        STATE_KEY_ITEMS,
    )
    .await?;
    let stale: Vec<String> = stored
        .into_iter()
        .filter(|chapter_id| !keep_chapter_ids.contains(chapter_id))
        .collect();
    if stale.is_empty() {
        return Ok(0);
    }
    let removed = PipelineStateStore::delete_scopes(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_CHAPTER,
        STATE_KEY_ITEMS,
        &stale,
    )
    .await?;
    tracing::info!(
        removed,
        "jsonl_window: pruned chapter states of settled chapters"
    );
    Ok(removed)
}

/// 清掉某本书全部章节域状态（整本重译前调用）。全书域的术语不受影响。
pub async fn clear_chapter_states(db: &DatabaseConnection, novel_id: &str) -> AppResult<u64> {
    let stored = PipelineStateStore::list_scope_ids(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_CHAPTER,
        STATE_KEY_ITEMS,
    )
    .await?;
    PipelineStateStore::delete_scopes(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_CHAPTER,
        STATE_KEY_ITEMS,
        &stored,
    )
    .await
}

/// 读全书域状态；损坏时返回 `None` 并告警。
pub async fn load_novel_state<T: serde::de::DeserializeOwned>(
    db: &DatabaseConnection,
    novel_id: &str,
    state_key: &str,
) -> Option<T> {
    match PipelineStateStore::get_json::<T>(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_NOVEL,
        novel_id,
        state_key,
    )
    .await
    {
        Ok(value) => value,
        Err(err) => {
            tracing::warn!(novel_id, state_key, error = %err, "jsonl_window: novel state unreadable");
            None
        }
    }
}

pub async fn save_novel_state<T: serde::Serialize>(
    db: &DatabaseConnection,
    novel_id: &str,
    state_key: &str,
    value: &T,
) -> AppResult<()> {
    PipelineStateStore::put_json(
        db,
        novel_id,
        PIPELINE_NAME,
        SCOPE_NOVEL,
        novel_id,
        state_key,
        value,
    )
    .await
}

/// 读全书域术语状态；没提取过、损坏或结构版本对不上时返回 `None`，由调用方从零开始。
pub async fn load_glossary_state(
    db: &DatabaseConnection,
    novel_id: &str,
) -> Option<crate::pipelines::jsonl_window::glossary::GlossaryState> {
    use crate::pipelines::jsonl_window::glossary::{GlossaryState, STATE_VERSION};

    load_novel_state::<GlossaryState>(db, novel_id, STATE_KEY_GLOSSARY)
        .await
        .filter(|state| state.v == STATE_VERSION)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::collections::BTreeMap;

    use super::*;
    use common::constants::chapter_status;
    use common::doc_ir::{ChapterKind, DOC_IR_SCHEMA_VERSION, DocBlock, IllustrationLayout};

    /// 由文档构造一个带 `source_doc_json` 的 story 章节行。
    pub(crate) fn chapter_with_doc(id: &str, doc: &ChapterDocument) -> chapters::Model {
        chapters::Model {
            id: id.into(),
            novel_id: "n_1".into(),
            chapter_idx: 0,
            title: Some("标题".into()),
            translated_title: None,
            chapter_kind: "story".into(),
            source_text: String::new(),
            normalized_text: String::new(),
            source_doc_json: serde_json::to_string(doc).expect("serialize doc"),
            source_text_scalar_count: 0,
            summary: None,
            translation_text: String::new(),
            translation_doc_json: String::new(),
            translation_status: chapter_status::NO_TRANSLATE.into(),
        }
    }

    /// 标题、带强调的段落、带图注的插画，外加一条脚注。
    pub(crate) fn sample_doc() -> ChapterDocument {
        ChapterDocument {
            schema_version: DOC_IR_SCHEMA_VERSION,
            kind: ChapterKind::Story,
            blocks: vec![
                DocBlock::Heading {
                    idx: 0,
                    level: 1,
                    text: "第一章".into(),
                },
                DocBlock::Paragraph {
                    idx: 1,
                    text: "段落<em>一</em>。".into(),
                    quote_group: None,
                },
                DocBlock::Illustration {
                    idx: 2,
                    asset: "a.jpg".into(),
                    width: Some(100),
                    height: Some(100),
                    layout: IllustrationLayout::Block,
                    caption: Some("图注".into()),
                },
            ],
            footnotes: BTreeMap::from([("fn1".to_owned(), "脚注原文".to_owned())]),
        }
    }

    /// 只含若干段落的文档，块下标从 0 连续编号。
    pub(crate) fn paragraphs_doc(texts: &[&str]) -> ChapterDocument {
        ChapterDocument {
            schema_version: DOC_IR_SCHEMA_VERSION,
            kind: ChapterKind::Story,
            blocks: texts
                .iter()
                .enumerate()
                .map(|(position, text)| DocBlock::Paragraph {
                    idx: u32::try_from(position).expect("test block index fits u32"),
                    text: (*text).to_owned(),
                    quote_group: None,
                })
                .collect(),
            footnotes: BTreeMap::new(),
        }
    }

    /// 投影一个只含这些段落的章节。
    pub(crate) fn chapter_run(texts: &[&str]) -> ChapterRun {
        ChapterRun::project(&chapter_with_doc("c1", &paragraphs_doc(texts)))
            .expect("project chapter")
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{chapter_with_doc, sample_doc};
    use super::*;
    use common::doc_ir::DocBlock;

    #[test]
    fn project_builds_items_for_blocks_and_footnotes_with_plain_text() {
        let run = ChapterRun::project(&chapter_with_doc("c1", &sample_doc())).expect("project");

        let keys: Vec<ItemKey> = run.items.iter().map(|item| item.k.clone()).collect();
        assert_eq!(
            keys,
            vec![
                ItemKey::Block(0),
                ItemKey::Block(1),
                ItemKey::Block(2),
                ItemKey::Footnote("fn1".into()),
            ]
        );
        assert_eq!(run.items[1].src, "段落<em>一</em>。");
        assert_eq!(run.plain[1], "段落一。");
        assert!(run.items.iter().all(|item| item.st == ItemStatus::None));
        assert_eq!(run.src_fp.len(), 64);
        assert!(run.pending_indexes().iter().copied().eq(0..4));
    }

    #[test]
    fn fingerprint_tracks_source_text() {
        let base = ChapterRun::project(&chapter_with_doc("c1", &sample_doc())).expect("project");
        let same =
            ChapterRun::project(&chapter_with_doc("other_id", &sample_doc())).expect("project");
        assert_eq!(
            base.src_fp, same.src_fp,
            "指纹只取决于条目内容，与章节 id 无关"
        );

        let mut changed = sample_doc();
        changed.blocks[1] = DocBlock::Paragraph {
            idx: 1,
            text: "改动后的段落。".into(),
            quote_group: None,
        };
        let changed = ChapterRun::project(&chapter_with_doc("c1", &changed)).expect("project");
        assert_ne!(base.src_fp, changed.src_fp);
    }

    #[test]
    fn reconcile_keeps_unchanged_translations_and_requeues_the_rest() {
        let mut run = ChapterRun::project(&chapter_with_doc("c1", &sample_doc())).expect("project");
        let stored = ChapterItems {
            v: STATE_VERSION,
            src_fp: "stale".into(),
            items: vec![
                ItemState {
                    k: ItemKey::Block(0),
                    src: "第一章".into(),
                    dst: "第一章译文".into(),
                    st: ItemStatus::Translated,
                    rc: 3,
                },
                // 原文变了的条目：即使标了 translated 也不采信
                ItemState {
                    k: ItemKey::Block(1),
                    src: "旧原文".into(),
                    dst: "旧译文".into(),
                    st: ItemStatus::Translated,
                    rc: 0,
                },
                // 上次失败的条目：重新排队且重试计数清零
                ItemState {
                    k: ItemKey::Block(2),
                    src: "图注".into(),
                    dst: String::new(),
                    st: ItemStatus::Failed,
                    rc: 2,
                },
                // 译文只剩标记：不采信
                ItemState {
                    k: ItemKey::Footnote("fn1".into()),
                    src: "脚注原文".into(),
                    dst: "  ".into(),
                    st: ItemStatus::Translated,
                    rc: 0,
                },
            ],
        };

        run.reconcile(&stored);

        assert_eq!(run.items[0].dst, "第一章译文");
        assert_eq!(run.items[0].st, ItemStatus::Translated);
        assert_eq!(run.items[1].st, ItemStatus::None);
        assert_eq!(run.items[1].dst, "");
        assert_eq!(run.items[2].st, ItemStatus::None);
        assert_eq!(run.items[2].rc, 0);
        assert_eq!(run.items[3].st, ItemStatus::None);
        assert_eq!(run.translated_count(), 1);
        assert_eq!(run.pending_indexes(), vec![1, 2, 3]);
        assert!(!run.is_complete());
    }

    #[test]
    fn state_round_trips_through_json_and_marks_completion() {
        let mut run = ChapterRun::project(&chapter_with_doc("c1", &sample_doc())).expect("project");
        for item in &mut run.items {
            item.st = ItemStatus::Translated;
            item.dst = "译文".into();
        }
        run.items[3].st = ItemStatus::Failed;

        let state = run.to_state();
        let json = serde_json::to_string(&state).expect("serialize state");
        let back: ChapterItems = serde_json::from_str(&json).expect("deserialize state");
        assert_eq!(back, state);
        assert!(json.contains(r#"{"b":0}"#), "块键序列化为紧凑形式: {json}");
        assert!(json.contains(r#"{"f":"fn1"}"#));

        assert!(!run.is_complete());
        run.items[3].st = ItemStatus::Translated;
        assert!(run.is_complete());
        assert!(run.pending_indexes().is_empty());
    }

    #[tokio::test]
    async fn chapter_state_save_load_and_delete_round_trip() {
        let db = crate::test_support::setup_test_db().await;
        let state = ChapterItems {
            v: STATE_VERSION,
            src_fp: "fp".into(),
            items: vec![ItemState::pending(ItemKey::Block(7), "原文")],
        };

        assert!(
            load_chapter_items(&db, "n1", "c1").await.is_none(),
            "未写入时没有状态"
        );
        save_chapter_items(&db, "n1", "c1", &state)
            .await
            .expect("save");
        assert_eq!(
            load_chapter_items(&db, "n1", "c1").await,
            Some(state.clone())
        );
        assert!(
            load_chapter_items(&db, "n1", "c2").await.is_none(),
            "状态按章节隔离"
        );
        assert!(
            load_chapter_items(&db, "n2", "c1").await.is_none(),
            "状态按小说隔离"
        );

        delete_chapter_items(&db, "n1", "c1").await.expect("delete");
        assert!(load_chapter_items(&db, "n1", "c1").await.is_none());
    }

    #[tokio::test]
    async fn corrupt_or_foreign_version_state_is_treated_as_missing() {
        let db = crate::test_support::setup_test_db().await;
        let old = ChapterItems {
            v: STATE_VERSION + 1,
            src_fp: "fp".into(),
            items: Vec::new(),
        };
        save_chapter_items(&db, "n1", "c1", &old)
            .await
            .expect("save");
        assert!(
            load_chapter_items(&db, "n1", "c1").await.is_none(),
            "版本不符时重建"
        );

        common::pipeline_state::PipelineStateStore::put_json(
            &db,
            "n1",
            PIPELINE_NAME,
            "chapter",
            "c2",
            STATE_KEY_ITEMS,
            &serde_json::json!({ "v": 1, "items": "not-an-array" }),
        )
        .await
        .expect("write corrupt payload");
        assert!(
            load_chapter_items(&db, "n1", "c2").await.is_none(),
            "损坏的 payload 重建而不是让运行失败"
        );
    }
}
