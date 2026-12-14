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
use common::constants::{glossary_origin, glossary_scope_type, glossary_status};
use common::entities::glossary_entries;
use common::error::AppResult;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter, QueryOrder};
use serde::{Deserialize, Serialize};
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

/// 读取 `glossary_entries` 里用户手工维护的约束：来源为 `user` / `manual`、未被驳回或取代，
/// 作用域为全局或本小说。原文为空的行忽略。
pub async fn load_user_entries(
    db: &DatabaseConnection,
    novel_id: &str,
) -> AppResult<Vec<GlossaryEntry>> {
    let rows = glossary_entries::Entity::find()
        .filter(
            glossary_entries::Column::Origin
                .is_in([glossary_origin::USER, glossary_origin::MANUAL]),
        )
        .filter(
            glossary_entries::Column::Status
                .is_not_in([glossary_status::REJECTED, glossary_status::SUPERSEDED]),
        )
        .filter(
            glossary_entries::Column::ScopeType
                .eq(glossary_scope_type::GLOBAL)
                .or(glossary_entries::Column::ScopeType
                    .eq(glossary_scope_type::NOVEL)
                    .and(glossary_entries::Column::ScopeId.eq(novel_id))),
        )
        .order_by_desc(glossary_entries::Column::Priority)
        .all(db)
        .await?;

    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let src = row.source_term?.trim().to_owned();
            if src.is_empty() {
                return None;
            }
            Some(GlossaryEntry {
                src,
                dst: row.target_term.unwrap_or_default().trim().to_owned(),
                info: row
                    .prompt_hint
                    .or(row.description)
                    .unwrap_or_default()
                    .trim()
                    .to_owned(),
                case_sensitive: false,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set, DatabaseConnection};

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

    #[allow(clippy::too_many_arguments)]
    async fn insert_glossary_row(
        db: &DatabaseConnection,
        id: &str,
        scope_type: &str,
        scope_id: Option<&str>,
        status: &str,
        origin: &str,
        priority: i64,
        source_term: Option<&str>,
    ) {
        glossary_entries::ActiveModel {
            id: Set(id.into()),
            scope_type: Set(scope_type.into()),
            scope_id: Set(scope_id.map(str::to_owned)),
            source_term: Set(source_term.map(str::to_owned)),
            target_term: Set(Some("译文".into())),
            term_type: Set("term".into()),
            prompt_hint: Set(Some("提示".into())),
            description: Set(Some("描述".into())),
            status: Set(status.into()),
            origin: Set(origin.into()),
            priority: Set(priority),
            note: Set(None),
            created_at: Set(0),
            updated_at: Set(0),
        }
        .insert(db)
        .await
        .expect("insert glossary row");
    }

    #[tokio::test]
    async fn load_user_entries_filters_by_origin_status_and_scope() {
        let db = crate::test_support::setup_test_db().await;
        insert_glossary_row(
            &db,
            "g_user_global",
            "global",
            None,
            "approved",
            "user",
            999999,
            Some("セラ"),
        )
        .await;
        insert_glossary_row(
            &db,
            "g_manual_novel",
            "novel",
            Some("n1"),
            "approved",
            "manual",
            9999,
            Some("王都"),
        )
        .await;
        insert_glossary_row(
            &db,
            "g_user_other_novel",
            "novel",
            Some("n2"),
            "approved",
            "user",
            999999,
            Some("別の街"),
        )
        .await;
        insert_glossary_row(
            &db,
            "g_rejected",
            "global",
            None,
            "rejected",
            "user",
            999999,
            Some("驳回的"),
        )
        .await;
        insert_glossary_row(
            &db,
            "g_superseded",
            "global",
            None,
            "superseded",
            "manual",
            9999,
            Some("取代的"),
        )
        .await;
        insert_glossary_row(
            &db,
            "g_agent",
            "novel",
            Some("n1"),
            "approved",
            "bootstrap_agent",
            5599,
            Some("提取的"),
        )
        .await;
        // 原文只有空白的行：即使其他条件都满足也不该出现
        insert_glossary_row(
            &db,
            "g_blank",
            "global",
            None,
            "approved",
            "user",
            999999,
            Some("  "),
        )
        .await;

        let loaded = load_user_entries(&db, "n1")
            .await
            .expect("load user entries");
        assert_eq!(
            loaded,
            vec![
                GlossaryEntry {
                    src: "セラ".into(),
                    dst: "译文".into(),
                    info: "提示".into(),
                    case_sensitive: false,
                },
                GlossaryEntry {
                    src: "王都".into(),
                    dst: "译文".into(),
                    info: "提示".into(),
                    case_sensitive: false,
                },
            ],
            "只取 user / manual、未驳回或取代、全局或本小说的条目；优先级高的在前"
        );
        assert!(
            load_user_entries(&db, "n_unknown").await.unwrap().len() == 1,
            "换个小说只剩全局的那条"
        );
    }
}
