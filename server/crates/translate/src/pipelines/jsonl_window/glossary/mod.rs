//! 术语：条目结构、字面匹配的编译与按块激活，以及与用户术语的合并。
//!
//! 一条术语是「原文里的连续字面量 → 固定译文 + 说明」。某个块的去标记原文里字面命中了 `src`，
//! 这条术语才会进入该块的提示词，所以术语表可以很大而不撑爆每次请求。
//!
//! - [`evidence`]：术语取证用的字面命中统计与条目关系
//! - [`extract`]：固定轮次的术语提取循环

pub mod evidence;
pub mod extract;
pub mod prompts;

use std::collections::BTreeMap;

use aho_corasick::AhoCorasick;
use common::error::AppResult;
use sea_orm::DatabaseConnection;
use serde::{Deserialize, Serialize};

use super::state::STATE_KEY_GLOSSARY_USER;
use crate::pipeline::GlossaryTerm;
use unicode_normalization::UnicodeNormalization;

/// 全书域术语状态的结构版本；不一致的状态视为缺失并重新提取。
pub const STATE_VERSION: u32 = 1;

/// 术语条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlossaryEntry {
    /// 原文中的精确连续字面量。
    pub src: String,
    /// 固定译文；为空的条目不会进入提示词。
    pub dst: String,
    /// 影响译法、身份或消歧的必要说明。
    pub info: String,
    /// 原文为拉丁字母等有大小写区别的写法时，用来区分人名与普通词。
    pub case_sensitive: bool,
}

impl GlossaryEntry {
    pub fn new(src: impl Into<String>, dst: impl Into<String>, info: impl Into<String>) -> Self {
        Self {
            src: src.into(),
            dst: dst.into(),
            info: info.into(),
            case_sensitive: false,
        }
    }

    /// 用于判重的键：大小写不敏感地比较归一化后的原文。
    pub fn match_key(&self) -> String {
        normalize_literal(self.src.trim(), self.case_sensitive)
    }
}

impl Default for GlossaryEntry {
    fn default() -> Self {
        Self::new("", "", "")
    }
}

/// 字面匹配的归一化：先做 NFKC 兼容归一（全角半角等写法差异），大小写不敏感时再统一成小写。
pub fn normalize_literal(text: &str, case_sensitive: bool) -> String {
    let normalized: String = text.nfkc().collect();
    if case_sensitive {
        normalized
    } else {
        normalized.to_lowercase()
    }
}

/// 种子：提取循环里一条待调查的线索。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seed {
    /// 线索的自然语言描述。
    pub pattern: String,
    /// 用来做字面取证的具体检索词。
    pub literals: Vec<String>,
    pub consumed: bool,
}

impl Seed {
    pub fn new(pattern: impl Into<String>, literals: Vec<String>) -> Self {
        Self {
            pattern: pattern.into(),
            literals,
            consumed: false,
        }
    }
}

impl Default for Seed {
    fn default() -> Self {
        Self::new("", Vec::new())
    }
}

/// 全书域术语状态（`pipeline_states` 的 `glossary` 行）：种子账本 + 提取结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlossaryState {
    pub v: u32,
    /// 提取时所依据的原文指纹；原文变化后重新提取。
    pub source_fp: String,
    /// 已完成的循环轮次（含入口轮）。
    pub completed_rounds: u32,
    /// 种子账本：发现轮次 → 该轮提炼的种子。
    pub seeds: BTreeMap<u32, Vec<Seed>>,
    pub entries: Vec<GlossaryEntry>,
}

impl Default for GlossaryState {
    fn default() -> Self {
        Self {
            v: STATE_VERSION,
            source_fp: String::new(),
            completed_rounds: 0,
            seeds: BTreeMap::new(),
            entries: Vec::new(),
        }
    }
}

impl GlossaryState {
    pub fn has_unconsumed_seeds(&self) -> bool {
        self.seeds.values().flatten().any(|seed| !seed.consumed)
    }

    /// 取出最多 `limit` 条未消耗的种子（按发现轮次与提出顺序）。
    pub fn unconsumed_seeds(&self, limit: usize) -> Vec<Seed> {
        self.seeds
            .values()
            .flatten()
            .filter(|seed| !seed.consumed)
            .take(limit)
            .cloned()
            .collect()
    }

    /// 把这批种子标为已消耗（按描述匹配，账本里描述唯一）。
    pub fn mark_consumed(&mut self, patterns: &[String]) {
        for seed in self.seeds.values_mut().flatten() {
            if patterns.iter().any(|pattern| pattern == &seed.pattern) {
                seed.consumed = true;
            }
        }
    }

    /// 把新种子记到指定轮次；描述为空或与已有种子（含同批）相同的不再重复记。
    pub fn push_seeds(&mut self, round: u32, seeds: impl IntoIterator<Item = Seed>) -> usize {
        let mut added = 0;
        let mut known: Vec<String> = self
            .seeds
            .values()
            .flatten()
            .map(|seed| seed.pattern.clone())
            .collect();
        let bucket = self.seeds.entry(round).or_default();
        for seed in seeds {
            if seed.pattern.trim().is_empty() || known.contains(&seed.pattern) {
                continue;
            }
            known.push(seed.pattern.clone());
            bucket.push(seed);
            added += 1;
        }
        added
    }
}

/// 编译后的术语表：按大小写策略分成两桶各建一个多模式匹配器。
#[derive(Debug, Clone)]
pub struct CompiledGlossary {
    entries: Vec<GlossaryEntry>,
    sensitive: Option<Bucket>,
    insensitive: Option<Bucket>,
}

#[derive(Debug, Clone)]
struct Bucket {
    matcher: AhoCorasick,
    /// 匹配器的 pattern 下标 → 使用方的下标（术语表条目或检索词）
    entry_indexes: Vec<usize>,
}

impl CompiledGlossary {
    /// `src` 去掉首尾空白后为空的条目无法匹配，直接忽略。
    pub fn compile(entries: &[GlossaryEntry]) -> Self {
        let mut sensitive = Vec::new();
        let mut insensitive = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            if entry.src.trim().is_empty() {
                continue;
            }
            let pattern = normalize_literal(entry.src.trim(), entry.case_sensitive);
            if entry.case_sensitive {
                sensitive.push((pattern, index));
            } else {
                insensitive.push((pattern, index));
            }
        }
        Self {
            entries: entries.to_vec(),
            sensitive: build_bucket(sensitive),
            insensitive: build_bucket(insensitive),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.sensitive.is_none() && self.insensitive.is_none()
    }

    pub fn entries(&self) -> &[GlossaryEntry] {
        &self.entries
    }

    /// 返回在这些文本里字面命中的条目，保持术语表顺序；译文为空的条目不返回。
    pub fn activate(&self, texts: &[&str]) -> Vec<GlossaryEntry> {
        if self.is_empty() || texts.is_empty() {
            return Vec::new();
        }
        let mut hit = vec![false; self.entries.len()];
        if let Some(bucket) = &self.sensitive {
            for text in texts {
                for found in bucket.matcher.find_overlapping_iter(text) {
                    mark_hit(&mut hit, bucket, found.pattern().as_usize());
                }
            }
        }
        if let Some(bucket) = &self.insensitive {
            for text in texts {
                let normalized = normalize_literal(text, false);
                for found in bucket.matcher.find_overlapping_iter(&normalized) {
                    mark_hit(&mut hit, bucket, found.pattern().as_usize());
                }
            }
        }
        self.entries
            .iter()
            .zip(hit)
            .filter(|(entry, hit)| *hit && !entry.dst.trim().is_empty())
            .map(|(entry, _)| entry.clone())
            .collect()
    }
}

fn build_bucket(patterns: Vec<(String, usize)>) -> Option<Bucket> {
    if patterns.is_empty() {
        return None;
    }
    let entry_indexes: Vec<usize> = patterns.iter().map(|(_, index)| *index).collect();
    match AhoCorasick::new(patterns.iter().map(|(pattern, _)| pattern.as_str())) {
        Ok(matcher) => Some(Bucket {
            matcher,
            entry_indexes,
        }),
        Err(err) => {
            tracing::warn!(error = %err, "jsonl_window: glossary matcher build failed, ignoring bucket");
            None
        }
    }
}

fn mark_hit(hit: &mut [bool], bucket: &Bucket, pattern_index: usize) {
    if let Some(&entry_index) = bucket.entry_indexes.get(pattern_index)
        && let Some(slot) = hit.get_mut(entry_index)
    {
        *slot = true;
    }
}

/// 提示词里的一行术语：`原文 -> 译文`，有说明时追加 ` #说明`。
pub fn format_entry(entry: &GlossaryEntry) -> String {
    let info = entry.info.trim();
    if info.is_empty() {
        format!("{} -> {}", entry.src.trim(), entry.dst.trim())
    } else {
        format!("{} -> {} #{}", entry.src.trim(), entry.dst.trim(), info)
    }
}

pub fn format_entries(entries: &[GlossaryEntry]) -> Vec<String> {
    entries.iter().map(format_entry).collect()
}

/// 合并运行时术语：用户约束在前；与用户术语原文相同的提取条目丢弃（用户约束优先）。
pub fn merge_runtime(user: Vec<GlossaryEntry>, extracted: &[GlossaryEntry]) -> Vec<GlossaryEntry> {
    let user_keys: Vec<String> = user.iter().map(GlossaryEntry::match_key).collect();
    let mut merged = user;
    merged.extend(
        extracted
            .iter()
            .filter(|entry| !user_keys.contains(&entry.match_key()))
            .cloned(),
    );
    merged
}

/// 用户手工维护的术语行（novel 域状态键 [`STATE_KEY_GLOSSARY_USER`]）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserGlossaryEntry {
    /// 稳定 id，删除与编辑时定位。
    pub id: String,
    pub src: String,
    pub dst: String,
    pub info: String,
}

/// 读取本小说的用户术语并映射成运行时条目。原文为空的行忽略。
pub async fn load_user_entries(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<Vec<GlossaryEntry>> {
    let rows = load_user_rows(db, novel_id).await;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let src = row.src.trim().to_owned();
            if src.is_empty() {
                return None;
            }
            Some(GlossaryEntry {
                src,
                dst: row.dst.trim().to_owned(),
                info: row.info.trim().to_owned(),
                case_sensitive: false,
            })
        })
        .collect())
}

async fn load_user_rows(db: &DatabaseConnection, novel_id: &str) -> Vec<UserGlossaryEntry> {
    super::state::load_novel_state::<Vec<UserGlossaryEntry>>(db, novel_id, STATE_KEY_GLOSSARY_USER)
        .await
        .unwrap_or_default()
}

async fn save_user_rows(
    db: &DatabaseConnection,
    novel_id: &str,
    rows: &[UserGlossaryEntry],
) -> AppResult<()> {
    super::state::save_novel_state(db, novel_id, STATE_KEY_GLOSSARY_USER, &rows).await
}

/// `jsonl_window` 的术语表能力：用户术语可增删改，提取到的术语只读。
///
/// 用户术语存在 novel 域状态 `glossary_user`，提取结果留在 `glossary` 状态；合并时用户术语优先
/// （[`merge_runtime`]）。
pub struct JsonlWindowGlossary;

#[async_trait::async_trait]
impl crate::pipeline::GlossaryEditor for JsonlWindowGlossary {
    fn editable(&self) -> bool {
        true
    }

    async fn list(&self, db: &DatabaseConnection, novel_id: &str) -> AppResult<Vec<GlossaryTerm>> {
        use crate::pipeline::{GLOSSARY_ORIGIN_PIPELINE, GLOSSARY_ORIGIN_USER};
        let user = load_user_rows(db, novel_id).await;
        let user_keys: Vec<String> = user
            .iter()
            .filter_map(|row| {
                let entry = GlossaryEntry::new(row.src.trim(), row.dst.trim(), row.info.trim());
                (!entry.src.is_empty()).then(|| entry.match_key())
            })
            .collect();
        let mut terms: Vec<GlossaryTerm> = user
            .iter()
            .filter(|row| !row.src.trim().is_empty())
            .map(|row| GlossaryTerm {
                id: row.id.clone(),
                source: row.src.trim().to_owned(),
                target: row.dst.trim().to_owned(),
                note: (!row.info.trim().is_empty()).then(|| row.info.trim().to_owned()),
                origin: GLOSSARY_ORIGIN_USER.to_string(),
            })
            .collect();
        if let Some(state) = super::state::load_glossary_state(db, novel_id).await {
            terms.extend(state.entries.iter().filter_map(|entry| {
                let key = entry.match_key();
                if key.is_empty() || user_keys.contains(&key) {
                    return None;
                }
                Some(GlossaryTerm {
                    id: String::new(),
                    source: entry.src.clone(),
                    target: entry.dst.clone(),
                    note: (!entry.info.is_empty()).then(|| entry.info.clone()),
                    origin: GLOSSARY_ORIGIN_PIPELINE.to_string(),
                })
            }));
        }
        Ok(terms)
    }

    async fn upsert(
        &self,
        db: &DatabaseConnection,
        novel_id: &str,
        input: crate::pipeline::GlossaryTermInput,
    ) -> AppResult<GlossaryTerm> {
        use crate::pipeline::{GLOSSARY_ORIGIN_USER, GlossaryTerm};
        let source = input.source.trim().to_owned();
        let target = input.target.trim().to_owned();
        let note = input.note.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty());
        if source.is_empty() || target.is_empty() {
            return Err(common::error::AppError::BadRequest(
                "glossary_term_requires_source_and_target".into(),
            ));
        }
        let mut rows = load_user_rows(db, novel_id).await;
        let probe = GlossaryEntry::new(source.clone(), target.clone(), "");
        let key = probe.match_key();
        // 带 id：改那条用户术语；不带或 id 不存在：原文相同的用户术语被替换（保留 id），否则追加
        let index = match input.id.as_deref().filter(|id| !id.is_empty()) {
            Some(id) => rows.iter().position(|row| row.id == id),
            None => None,
        }
        .or_else(|| {
            rows.iter().position(|row| {
                GlossaryEntry::new(row.src.trim(), "", "").match_key() == key
            })
        });
        let id = match index {
            Some(index) => {
                let row = &mut rows[index];
                row.src = source.clone();
                row.dst = target.clone();
                row.info = note.clone().unwrap_or_default();
                row.id.clone()
            }
            None => {
                let id = format!("gt_{}", uuid::Uuid::now_v7());
                rows.push(UserGlossaryEntry {
                    id: id.clone(),
                    src: source.clone(),
                    dst: target.clone(),
                    info: note.clone().unwrap_or_default(),
                });
                id
            }
        };
        save_user_rows(db, novel_id, &rows).await?;
        Ok(GlossaryTerm {
            id,
            source,
            target,
            note,
            origin: GLOSSARY_ORIGIN_USER.to_string(),
        })
    }

    async fn delete(&self, db: &DatabaseConnection, novel_id: &str, term_id: &str) -> AppResult<()> {
        let mut rows = load_user_rows(db, novel_id).await;
        let before = rows.len();
        rows.retain(|row| row.id != term_id);
        if rows.len() == before {
            return Err(common::error::AppError::NotFound(format!(
                "glossary_term_not_found: {term_id}"
            )));
        }
        save_user_rows(db, novel_id, &rows).await
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn entry(src: &str, dst: &str, info: &str) -> GlossaryEntry {
        GlossaryEntry::new(src, dst, info)
    }

    #[test]
    fn normalize_literal_applies_nfkc_and_optional_lowercasing() {
        assert_eq!(
            normalize_literal("ＡＢＣ　ｶﾞ", true),
            "ABC ｶﾞ".nfkc().collect::<String>()
        );
        assert_eq!(normalize_literal("Ｓｅｒａ", false), "sera");
        assert_eq!(normalize_literal("Ｓｅｒａ", true), "Sera");
        assert_eq!(normalize_literal("セラ王女", false), "セラ王女");
    }

    #[test]
    fn compile_ignores_blank_sources_and_reports_emptiness() {
        assert!(CompiledGlossary::compile(&[]).is_empty());
        assert!(
            CompiledGlossary::compile(&[entry("   ", "x", "")]).is_empty(),
            "原文为空的条目不参与匹配"
        );
        assert!(!CompiledGlossary::compile(&[entry("セラ", "", "")]).is_empty());
    }

    #[test]
    fn activate_returns_matching_entries_in_glossary_order() {
        let glossary = CompiledGlossary::compile(&[
            entry("セラ", "赛拉", "女性角色"),
            entry("ヴァレン", "瓦伦", ""),
            entry("王都", "", "译文为空，不该出现"),
            entry("セラ王女", "赛拉公主", ""),
        ]);
        let hit = glossary.activate(&["「セラ王女、おはよう」", "ヴァレン家の長男"]);
        assert_eq!(
            hit,
            vec![
                entry("セラ", "赛拉", "女性角色"),
                entry("ヴァレン", "瓦伦", ""),
                entry("セラ王女", "赛拉公主", ""),
            ],
            "长词命中时短词同样算命中（重叠匹配）；保持术语表顺序；空译文不返回"
        );
        assert!(glossary.activate(&["无关的句子"]).is_empty());
        assert!(glossary.activate(&[]).is_empty());
    }

    #[test]
    fn activate_honors_case_sensitivity_and_nfkc_width() {
        let mut may = entry("May", "梅", "人名");
        may.case_sensitive = true;
        let glossary = CompiledGlossary::compile(&[may, entry("luna", "露娜", "")]);
        assert_eq!(
            glossary.activate(&["May is here. The may blooms."]),
            vec![GlossaryEntry {
                case_sensitive: true,
                ..entry("May", "梅", "人名")
            }],
            "大小写敏感时普通词 may 不命中"
        );
        assert_eq!(
            glossary.activate(&["LUNA!"]).len(),
            1,
            "大小写不敏感时 LUNA 命中 luna"
        );
        assert_eq!(
            glossary.activate(&["ＬＵＮＡ"]).len(),
            1,
            "全角写法经 NFKC 归一后同样命中"
        );
    }

    #[test]
    fn format_entry_appends_info_only_when_present() {
        assert_eq!(format_entry(&entry(" セラ ", " 赛拉 ", "")), "セラ -> 赛拉");
        assert_eq!(
            format_entry(&entry("セラ", "赛拉", " 女性角色，王女 ")),
            "セラ -> 赛拉 #女性角色，王女"
        );
        assert_eq!(
            format_entries(&[entry("a", "b", "c")]),
            vec!["a -> b #c".to_owned()]
        );
    }

    #[test]
    fn merge_runtime_puts_user_entries_first_and_drops_shadowed_extractions() {
        let user = vec![entry("セラ", "塞拉", "用户指定的译名")];
        let extracted = vec![
            entry("セラ", "赛拉", "提取结果，应被丢弃"),
            entry("王都", "王都", ""),
        ];
        assert_eq!(
            merge_runtime(user, &extracted),
            vec![
                entry("セラ", "塞拉", "用户指定的译名"),
                entry("王都", "王都", "")
            ]
        );
        assert!(merge_runtime(Vec::new(), &[]).is_empty());
    }

    #[test]
    fn glossary_state_tracks_the_seed_ledger() {
        let mut state = GlossaryState::default();
        assert_eq!(state.v, 1);
        assert!(!state.has_unconsumed_seeds());
        assert!(state.unconsumed_seeds(4).is_empty());

        let added = state.push_seeds(
            1,
            vec![
                Seed::new("追查ヴァレン家族", vec!["ヴァレン".into()]),
                Seed::new("追查ヴァレン家族", vec!["重复".into()]),
                Seed::new("   ", vec![]),
            ],
        );
        assert_eq!(added, 1, "描述为空或与已有种子重复的不记");
        state.push_seeds(2, vec![Seed::new("检查セラ的边界", vec!["セラ".into()])]);

        assert!(state.has_unconsumed_seeds());
        assert_eq!(
            state.unconsumed_seeds(1)[0].pattern,
            "追查ヴァレン家族",
            "按发现轮次取"
        );
        assert_eq!(state.unconsumed_seeds(10).len(), 2);

        state.mark_consumed(&["追查ヴァレン家族".to_owned()]);
        assert!(state.has_unconsumed_seeds());
        state.mark_consumed(&["检查セラ的边界".to_owned()]);
        assert!(!state.has_unconsumed_seeds());
        assert!(state.seeds[&1][0].consumed);
    }

    #[test]
    fn glossary_state_round_trips_and_defaults_missing_fields() {
        let mut state = GlossaryState {
            completed_rounds: 2,
            ..GlossaryState::default()
        };
        state.entries.push(entry("セラ", "赛拉", "女性角色"));
        let json = serde_json::to_string(&state).expect("serialize");
        let back: GlossaryState = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, state);

        let legacy: GlossaryState = serde_json::from_str(r#"{"entries":[{"src":"a","dst":"b"}]}"#)
            .expect("缺字段的旧数据也能读");
        assert_eq!(legacy.v, 1);
        assert_eq!(legacy.completed_rounds, 0);
        assert!(legacy.seeds.is_empty());
        assert_eq!(legacy.entries, vec![entry("a", "b", "")]);
    }
    #[tokio::test]
    async fn user_glossary_upsert_delete_roundtrip() {
        use crate::pipeline::{GlossaryEditor, GlossaryTermInput, GLOSSARY_ORIGIN_USER};
        use crate::test_support::{insert_novel, setup_test_db, uid};
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        let other = uid("novel");
        insert_novel(&db, &novel_id).await;
        insert_novel(&db, &other).await;
        let editor = JsonlWindowGlossary;
        assert!(editor.editable());
        assert!(editor.list(&db, &novel_id).await.unwrap().is_empty());

        let added = editor
            .upsert(
                &db,
                &novel_id,
                GlossaryTermInput {
                    id: None,
                    source: "  セラ ".into(),
                    target: " 赛拉 ".into(),
                    note: Some(" 人名 ".into()),
                },
            )
            .await
            .unwrap();
        assert!(added.id.starts_with("gt_"), "{}", added.id);
        assert_eq!(added.source, "セラ");
        assert_eq!(added.target, "赛拉");
        assert_eq!(added.note.as_deref(), Some("人名"));
        assert_eq!(added.origin, GLOSSARY_ORIGIN_USER);

        // 原文或译文为空 → 400
        for (source, target) in [("", "x"), ("x", ""), ("  ", "x")] {
            let err = editor
                .upsert(
                    &db,
                    &novel_id,
                    GlossaryTermInput { id: None, source: source.into(), target: target.into(), note: None },
                )
                .await
                .unwrap_err();
            assert!(matches!(err, common::error::AppError::BadRequest(ref m) if m == "glossary_term_requires_source_and_target"), "{err:?}");
        }

        // 用户术语进入运行时条目，且按书隔离
        let runtime = load_user_entries(&db, &novel_id).await.unwrap();
        assert_eq!(runtime, vec![GlossaryEntry::new("セラ", "赛拉", "人名")]);
        assert!(load_user_entries(&db, &other).await.unwrap().is_empty());

        // 删除不存在的 id → 404；删除后列表与状态都清空
        let err = editor.delete(&db, &novel_id, "nope").await.unwrap_err();
        assert!(matches!(err, common::error::AppError::NotFound(ref m) if m == "glossary_term_not_found: nope"), "{err:?}");
        editor.delete(&db, &novel_id, &added.id).await.unwrap();
        assert!(editor.list(&db, &novel_id).await.unwrap().is_empty());
        assert!(load_user_entries(&db, &novel_id).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn upsert_replaces_same_source_entry_keeping_id() {
        use crate::pipeline::{GlossaryEditor, GlossaryTermInput, GLOSSARY_ORIGIN_PIPELINE, GLOSSARY_ORIGIN_USER};
        use crate::test_support::{insert_novel, setup_test_db, uid};
        let db = setup_test_db().await;
        let novel_id = uid("novel");
        insert_novel(&db, &novel_id).await;
        let editor = JsonlWindowGlossary;
        let input = |id: Option<&str>, source: &str, target: &str| GlossaryTermInput {
            id: id.map(str::to_owned),
            source: source.into(),
            target: target.into(),
            note: None,
        };
        let first = editor.upsert(&db, &novel_id, input(None, "王都", "王城")).await.unwrap();
        // 不带 id、原文相同（大小写不敏感）→ 替换而不是追加，id 不变
        let second = editor.upsert(&db, &novel_id, input(None, "王都", "首都")).await.unwrap();
        assert_eq!(second.id, first.id);
        assert_eq!(second.target, "首都");
        // 带 id → 改那条
        let third = editor.upsert(&db, &novel_id, input(Some(&first.id), "王都", "都城")).await.unwrap();
        assert_eq!(third.id, first.id);
        // 原文不同 → 追加
        let other = editor.upsert(&db, &novel_id, input(None, "セラ", "赛拉")).await.unwrap();
        assert_ne!(other.id, first.id);

        // 提取到的术语出现在列表里、来源为流水线、不可编辑（没有 id）；被用户覆盖的提取条目不重复列出
        let state = GlossaryState {
            v: STATE_VERSION,
            source_fp: "fp".into(),
            completed_rounds: 1,
            entries: vec![GlossaryEntry::new("王都", "旧译", ""), GlossaryEntry::new("魔法", "魔力", "")],
            seeds: BTreeMap::new(),
        };
        super::super::state::save_novel_state(&db, &novel_id, crate::pipelines::jsonl_window::state::STATE_KEY_GLOSSARY, &state)
            .await
            .unwrap();
        let terms = editor.list(&db, &novel_id).await.unwrap();
        let rendered: Vec<(&str, &str, &str, &str)> = terms
            .iter()
            .map(|t| (t.id.as_str(), t.source.as_str(), t.target.as_str(), t.origin.as_str()))
            .collect();
        assert_eq!(
            rendered,
            vec![
                (first.id.as_str(), "王都", "都城", GLOSSARY_ORIGIN_USER),
                (other.id.as_str(), "セラ", "赛拉", GLOSSARY_ORIGIN_USER),
                ("", "魔法", "魔力", GLOSSARY_ORIGIN_PIPELINE),
            ]
        );

        // 用户术语删除后，同原文的提取条目重新可见；merge_runtime 仍是用户优先
        editor.delete(&db, &novel_id, &first.id).await.unwrap();
        let terms = editor.list(&db, &novel_id).await.unwrap();
        assert!(terms.iter().any(|t| t.source == "王都" && t.origin == GLOSSARY_ORIGIN_PIPELINE));
        let merged = merge_runtime(
            vec![GlossaryEntry::new("セラ", "赛拉", "")],
            &[GlossaryEntry::new("セラ", "Sera", ""), GlossaryEntry::new("魔法", "魔力", "")],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].dst, "赛拉");
    }
}
