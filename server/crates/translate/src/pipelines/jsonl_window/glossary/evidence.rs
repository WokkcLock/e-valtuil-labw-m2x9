//! 术语取证：对全书语料做字面命中统计、取邻近语境、枚举公共词根、分析条目关系。
//!
//! 全部是确定性的机械计算，不调用模型。它们给提取循环提供「可核对的证据」：
//! 挡住模型凭空编造的术语，也提示可能的合并与冲突。

use std::collections::{BTreeMap, BTreeSet};

use aho_corasick::AhoCorasick;

use super::{GlossaryEntry, normalize_literal};
use crate::pipelines::jsonl_window::state::ChapterRun;

/// 语料里的一个条目定位：第几章、章内第几条。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ItemRef {
    pub chapter_index: usize,
    pub item_index: usize,
}

/// 全书语料：按章节分组的去标记纯文本。术语统计面向整本书，所以已译章节也在内。
#[derive(Debug, Clone, Default)]
pub struct Corpus<'a> {
    chapters: Vec<Vec<&'a str>>,
}

impl<'a> Corpus<'a> {
    pub fn from_runs(runs: &'a [ChapterRun]) -> Self {
        Self {
            chapters: runs
                .iter()
                .map(|run| run.plain.iter().map(String::as_str).collect())
                .collect(),
        }
    }

    /// 测试或裁剪时直接由文本构造。
    pub fn from_texts(chapters: Vec<Vec<&'a str>>) -> Self {
        Self { chapters }
    }

    pub fn chapter_count(&self) -> usize {
        self.chapters.len()
    }

    pub fn item_count(&self) -> usize {
        self.chapters.iter().map(Vec::len).sum()
    }

    pub fn text(&self, item: ItemRef) -> Option<&'a str> {
        self.chapters
            .get(item.chapter_index)?
            .get(item.item_index)
            .copied()
    }

    /// 按章节与章内顺序展平。
    pub fn iter(&self) -> impl Iterator<Item = (ItemRef, &'a str)> + '_ {
        self.chapters
            .iter()
            .enumerate()
            .flat_map(|(chapter_index, items)| {
                items.iter().enumerate().map(move |(item_index, text)| {
                    (
                        ItemRef {
                            chapter_index,
                            item_index,
                        },
                        *text,
                    )
                })
            })
    }
}

/// 一个待取证的检索词。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiteralPattern {
    pub key: String,
    pub text: String,
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternEvidence {
    pub key: String,
    /// 命中该检索词的条目数。
    pub matched_item_count: usize,
    /// 命中总次数，同一条目内出现多次各计一次。
    pub occurrence_count: usize,
    /// 保存的样例是否完整；`false` 表示被 `max_samples` 截断，但计数仍然完整。
    pub samples_complete: bool,
    /// 样例条目，按语料顺序。
    pub samples: Vec<ItemRef>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiteralEvidence {
    /// 扫描过的条目总数。
    pub scanned_item_count: usize,
    /// 至少命中一个检索词的条目数。
    pub matched_item_count: usize,
    /// 与输入的检索词一一对应、顺序一致。
    pub patterns: Vec<PatternEvidence>,
}

/// 单次扫描全书，统计每个检索词的命中条目数、总次数，并保存至多 `max_samples` 条样例。
///
/// 原文为空的检索词计数恒为 0。结果按输入顺序返回。
pub fn match_literals(
    corpus: &Corpus<'_>,
    patterns: &[LiteralPattern],
    max_samples: usize,
) -> LiteralEvidence {
    let mut evidence = LiteralEvidence {
        scanned_item_count: 0,
        matched_item_count: 0,
        patterns: patterns
            .iter()
            .map(|pattern| PatternEvidence {
                key: pattern.key.clone(),
                matched_item_count: 0,
                occurrence_count: 0,
                samples_complete: true,
                samples: Vec::new(),
            })
            .collect(),
    };

    let mut sensitive = Vec::new();
    let mut insensitive = Vec::new();
    for (index, pattern) in patterns.iter().enumerate() {
        let text = pattern.text.trim();
        if text.is_empty() {
            continue;
        }
        let normalized = normalize_literal(text, pattern.case_sensitive);
        if pattern.case_sensitive {
            sensitive.push((normalized, index));
        } else {
            insensitive.push((normalized, index));
        }
    }
    let buckets = [
        build_bucket(sensitive, true),
        build_bucket(insensitive, false),
    ];

    let mut seen = vec![false; patterns.len()];
    for (item, text) in corpus.iter() {
        evidence.scanned_item_count += 1;
        seen.fill(false);
        for bucket in buckets.iter().flatten() {
            let haystack: std::borrow::Cow<'_, str> = if bucket.case_sensitive {
                std::borrow::Cow::Borrowed(text)
            } else {
                std::borrow::Cow::Owned(normalize_literal(text, false))
            };
            for found in bucket.matcher.find_overlapping_iter(haystack.as_ref()) {
                let Some(&index) = bucket.pattern_indexes.get(found.pattern().as_usize()) else {
                    continue;
                };
                let stats = &mut evidence.patterns[index];
                stats.occurrence_count += 1;
                if seen[index] {
                    continue;
                }
                seen[index] = true;
                stats.matched_item_count += 1;
                if stats.samples.len() < max_samples {
                    stats.samples.push(item);
                } else {
                    stats.samples_complete = false;
                }
            }
        }
        if seen.iter().any(|&hit| hit) {
            evidence.matched_item_count += 1;
        }
    }
    evidence
}

struct Bucket {
    matcher: AhoCorasick,
    pattern_indexes: Vec<usize>,
    case_sensitive: bool,
}

fn build_bucket(patterns: Vec<(String, usize)>, case_sensitive: bool) -> Option<Bucket> {
    if patterns.is_empty() {
        return None;
    }
    let pattern_indexes = patterns.iter().map(|(_, index)| *index).collect();
    match AhoCorasick::new(patterns.iter().map(|(pattern, _)| pattern.as_str())) {
        Ok(matcher) => Some(Bucket {
            matcher,
            pattern_indexes,
            case_sensitive,
        }),
        Err(err) => {
            tracing::warn!(error = %err, "jsonl_window: literal matcher build failed");
            None
        }
    }
}

/// 每个目标条目的语境：同章内前后各至多 `neighbors` 条（连自己在内）。
///
/// 返回目标 → 语境条目列表（含自身，按原文顺序）；越界的目标被忽略。
pub fn item_contexts(
    corpus: &Corpus<'_>,
    targets: &[ItemRef],
    neighbors: usize,
) -> BTreeMap<ItemRef, Vec<ItemRef>> {
    let mut contexts = BTreeMap::new();
    for target in targets {
        let Some(count) = corpus.chapters.get(target.chapter_index).map(Vec::len) else {
            continue;
        };
        if target.item_index >= count {
            continue;
        }
        let start = target.item_index.saturating_sub(neighbors);
        let end = (target.item_index + neighbors + 1).min(count);
        contexts.insert(
            *target,
            (start..end)
                .map(|item_index| ItemRef {
                    chapter_index: target.chapter_index,
                    item_index,
                })
                .collect(),
        );
    }
    contexts
}

/// 公共词根候选：保留首个词形的原始写法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootCandidate {
    pub root: String,
    pub char_len: usize,
}

/// 枚举若干相关词形的公共连续片段，按可见长度升序，等长时保持发现顺序。
///
/// 归一化后不足两种不同写法时没有「公共」可言，返回空。
pub fn derive_common_literal_roots(forms: &[String]) -> Vec<RootCandidate> {
    let normalized: Vec<String> = forms
        .iter()
        .map(|form| normalize_literal(form.trim(), false))
        .collect();
    let distinct: BTreeSet<&str> = normalized.iter().map(String::as_str).collect();
    if distinct.len() < 2 {
        return Vec::new();
    }

    let base: Vec<char> = forms[0].trim().chars().collect();
    let others: Vec<Vec<char>> = normalized[1..]
        .iter()
        .map(|form| form.chars().collect())
        .collect();
    let mut candidates: Vec<RootCandidate> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for start in 0..base.len() {
        for end in start + 1..=base.len() {
            let root: String = base[start..end].iter().collect();
            let key = normalize_literal(&root, false);
            if key.trim().is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            let key_chars: Vec<char> = key.chars().collect();
            if others
                .iter()
                .all(|form| contains_sequence(form, &key_chars))
            {
                candidates.push(RootCandidate {
                    root,
                    char_len: end - start,
                });
            }
        }
    }
    // 稳定排序：等长候选保持发现顺序
    candidates.sort_by_key(|candidate| candidate.char_len);
    candidates
}

fn contains_sequence(form: &[char], part: &[char]) -> bool {
    !part.is_empty() && form.windows(part.len()).any(|window| window == part)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelationKind {
    /// 两个条目归一化后的原文完全相同。
    Equivalent,
    /// 前者的原文包含后者的原文。
    Contains,
    /// 若干条目共享一个覆盖各自至少一半长度的片段。
    SharedRoot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub kind: RelationKind,
    /// 相关条目在输入里的下标。
    pub entry_indexes: Vec<usize>,
    /// 仅 `SharedRoot` 有：公共片段。
    pub root: Option<String>,
}

/// 公共片段的最短长度：单字符重合的噪声太大。
const MIN_ROOT_LENGTH: usize = 2;

/// 参与关系分析的原文长度上限，控制最坏情况下的计算量。
const MAX_RELATION_TERM_CHARS: usize = 32;

/// 分析一组术语条目之间的字符关系。
///
/// 关系只是线索：是否真的属于同一实体、能否合并，仍要结合语境判断。
/// 结果按「等价 → 包含 → 公共词根」排列，下标保持输入顺序。
pub fn analyze_relations(entries: &[GlossaryEntry]) -> Vec<Relation> {
    let normalized: Vec<String> = entries
        .iter()
        .map(|entry| normalize_literal(entry.src.trim(), false))
        .collect();

    // 等价关系之外的线索只在互不相同的写法之间找：等价的条目之间再报「包含」「公共片段」只是噪声
    let mut first_of_form: BTreeMap<&str, usize> = BTreeMap::new();
    let mut distinct: Vec<usize> = Vec::new();
    for (index, form) in normalized.iter().enumerate() {
        if form.is_empty() || first_of_form.contains_key(form.as_str()) {
            continue;
        }
        first_of_form.insert(form.as_str(), index);
        distinct.push(index);
    }

    let mut relations = Vec::new();
    for a in 0..entries.len() {
        if normalized[a].is_empty() {
            continue;
        }
        for b in a + 1..entries.len() {
            if normalized[a] == normalized[b] {
                relations.push(Relation {
                    kind: RelationKind::Equivalent,
                    entry_indexes: vec![a, b],
                    root: None,
                });
            }
        }
    }
    for &a in &distinct {
        for &b in &distinct {
            if a != b && normalized[a].contains(&normalized[b]) {
                relations.push(Relation {
                    kind: RelationKind::Contains,
                    entry_indexes: vec![a, b],
                    root: None,
                });
            }
        }
    }

    relations.extend(analyze_shared_roots(&normalized, &distinct));
    relations
}

/// 片段 → 成员集合；同一成员集合只保留最长的片段，等长时保留先发现的。
fn analyze_shared_roots(normalized: &[String], distinct: &[usize]) -> Vec<Relation> {
    let mut by_members: BTreeMap<Vec<usize>, (String, usize)> = BTreeMap::new();
    for &owner in distinct {
        let chars: Vec<char> = normalized[owner].chars().collect();
        let length = chars.len();
        if length > MAX_RELATION_TERM_CHARS {
            continue;
        }
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for start in 0..length {
            for end in start + MIN_ROOT_LENGTH..=length {
                let root_len = end - start;
                // 覆盖不足自身一半的片段不可能满足「覆盖每个成员的一半」
                if root_len * 2 < length {
                    break;
                }
                let root: String = chars[start..end].iter().collect();
                if root.trim().is_empty() || !seen.insert(root.clone()) {
                    continue;
                }
                let members: Vec<usize> = distinct
                    .iter()
                    .copied()
                    .filter(|&other| {
                        normalized[other].contains(root.as_str())
                            && root_len * 2 >= normalized[other].chars().count()
                    })
                    .collect();
                if members.len() < 2 {
                    continue;
                }
                match by_members.get_mut(&members) {
                    Some(best) if root_len > best.1 => *best = (root, root_len),
                    Some(_) => {}
                    None => {
                        by_members.insert(members, (root, root_len));
                    }
                }
            }
        }
    }
    by_members
        .into_iter()
        .map(|(entry_indexes, (root, _))| Relation {
            kind: RelationKind::SharedRoot,
            entry_indexes,
            root: Some(root),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn corpus() -> Corpus<'static> {
        Corpus::from_texts(vec![
            vec![
                "「セラ、おはよう」",
                "セラは笑った。セラの姉も笑った。",
                "関係のない文。",
            ],
            vec!["Sera came back.", "ヴァレン家の長男。"],
        ])
    }

    fn pattern(key: &str, text: &str, case_sensitive: bool) -> LiteralPattern {
        LiteralPattern {
            key: key.into(),
            text: text.into(),
            case_sensitive,
        }
    }

    fn refs(pairs: &[(usize, usize)]) -> Vec<ItemRef> {
        pairs
            .iter()
            .map(|&(chapter_index, item_index)| ItemRef {
                chapter_index,
                item_index,
            })
            .collect()
    }

    #[test]
    fn corpus_flattens_chapters_in_order() {
        let corpus = corpus();
        assert_eq!(corpus.chapter_count(), 2);
        assert_eq!(corpus.item_count(), 5);
        assert_eq!(
            corpus.iter().map(|(item, _)| item).collect::<Vec<_>>(),
            refs(&[(0, 0), (0, 1), (0, 2), (1, 0), (1, 1)])
        );
        assert_eq!(
            corpus.text(ItemRef {
                chapter_index: 1,
                item_index: 0
            }),
            Some("Sera came back.")
        );
        assert_eq!(
            corpus.text(ItemRef {
                chapter_index: 9,
                item_index: 0
            }),
            None
        );
    }

    #[test]
    fn match_literals_counts_items_and_occurrences_separately() {
        let evidence = match_literals(
            &corpus(),
            &[
                pattern("sera", "セラ", false),
                pattern("none", "出てこない", false),
                pattern("blank", "  ", false),
            ],
            10,
        );
        assert_eq!(evidence.scanned_item_count, 5);
        assert_eq!(evidence.matched_item_count, 2, "两条不同的条目命中");

        let sera = &evidence.patterns[0];
        assert_eq!(sera.key, "sera");
        assert_eq!(sera.matched_item_count, 2);
        assert_eq!(sera.occurrence_count, 3, "同一条目里出现两次各计一次");
        assert_eq!(sera.samples, refs(&[(0, 0), (0, 1)]));
        assert!(sera.samples_complete);

        let none = &evidence.patterns[1];
        assert_eq!((none.matched_item_count, none.occurrence_count), (0, 0));
        assert_eq!(
            evidence.patterns[2].key, "blank",
            "空检索词也占一个位置，保持输入顺序"
        );
        assert_eq!(evidence.patterns[2].matched_item_count, 0);
    }

    #[test]
    fn match_literals_truncates_samples_but_keeps_counts_complete() {
        let texts: Vec<String> = (0..7).map(|n| format!("セラ{n}")).collect();
        let corpus = Corpus::from_texts(vec![texts.iter().map(String::as_str).collect()]);
        let evidence = match_literals(&corpus, &[pattern("sera", "セラ", false)], 3);
        let sera = &evidence.patterns[0];
        assert_eq!(sera.matched_item_count, 7, "计数始终完整");
        assert_eq!(sera.occurrence_count, 7);
        assert_eq!(sera.samples.len(), 3, "样例封顶");
        assert!(!sera.samples_complete);
        assert_eq!(
            sera.samples[0],
            ItemRef {
                chapter_index: 0,
                item_index: 0
            }
        );
    }

    #[test]
    fn match_literals_honors_case_sensitivity_and_width() {
        let evidence = match_literals(
            &corpus(),
            &[
                pattern("strict", "sera", true),
                pattern("loose", "sera", false),
                pattern("wide", "ヴァレﾝ", false),
            ],
            10,
        );
        assert_eq!(
            evidence.patterns[0].matched_item_count, 0,
            "大小写敏感：Sera ≠ sera"
        );
        assert_eq!(
            evidence.patterns[1].matched_item_count, 1,
            "大小写不敏感：Sera 命中 sera"
        );
        assert_eq!(
            evidence.patterns[2].matched_item_count, 1,
            "半角片假名经 NFKC 归一后同样命中"
        );
        assert!(match_literals(&corpus(), &[], 4).patterns.is_empty());
    }

    #[test]
    fn item_contexts_clips_windows_at_chapter_bounds_and_skips_unknown_targets() {
        let contexts = item_contexts(
            &corpus(),
            &refs(&[(0, 0), (0, 1), (1, 1), (5, 0), (0, 9)]),
            2,
        );
        assert_eq!(contexts.len(), 3, "越界的目标被忽略");
        assert_eq!(
            contexts[&ItemRef {
                chapter_index: 0,
                item_index: 0
            }],
            refs(&[(0, 0), (0, 1), (0, 2)])
        );
        assert_eq!(
            contexts[&ItemRef {
                chapter_index: 0,
                item_index: 1
            }],
            refs(&[(0, 0), (0, 1), (0, 2)]),
            "窗口不会伸到别的章"
        );
        assert_eq!(
            contexts[&ItemRef {
                chapter_index: 1,
                item_index: 1
            }],
            refs(&[(1, 0), (1, 1)])
        );
        assert!(
            item_contexts(&corpus(), &refs(&[(0, 1)]), 0).contains_key(&ItemRef {
                chapter_index: 0,
                item_index: 1
            })
        );
    }

    fn forms(list: &[&str]) -> Vec<String> {
        list.iter().map(|form| form.to_string()).collect()
    }

    #[test]
    fn common_roots_are_shortest_first_and_keep_the_first_forms_spelling() {
        let roots = derive_common_literal_roots(&forms(&["ドトール家", "ドトール領"]));
        assert_eq!(
            roots
                .iter()
                .map(|root| root.root.as_str())
                .collect::<Vec<_>>(),
            vec![
                "ド",
                "ト",
                "ー",
                "ル",
                "ドト",
                "トー",
                "ール",
                "ドトー",
                "トール",
                "ドトール"
            ],
            "不包含只属于某一个词形的「家」「領」"
        );
        assert!(
            roots
                .iter()
                .all(|root| root.char_len == root.root.chars().count())
        );
    }

    #[test]
    fn common_roots_compare_case_insensitively_and_need_two_distinct_forms() {
        let roots = derive_common_literal_roots(&forms(&["Sera", "sera"]));
        assert!(roots.is_empty(), "归一化后只有一种写法");

        let roots = derive_common_literal_roots(&forms(&["Arc Knight", "arc"]));
        assert_eq!(
            roots
                .iter()
                .map(|root| root.root.as_str())
                .collect::<Vec<_>>(),
            vec!["A", "r", "c", "Ar", "rc", "Arc"],
            "按首个词形的原始大小写返回"
        );
        assert!(derive_common_literal_roots(&forms(&["唯一"])).is_empty());
        assert!(derive_common_literal_roots(&[]).is_empty());
    }

    #[test]
    fn relations_find_equivalence_containment_and_shared_roots() {
        let entries = vec![
            GlossaryEntry::new("セラ", "赛拉", ""),
            GlossaryEntry::new("セラ王女", "赛拉公主", ""),
            GlossaryEntry::new("セラ教団", "赛拉教团", ""),
            GlossaryEntry::new("白騎士", "白骑士", ""),
            GlossaryEntry::new("黒騎士", "黑骑士", ""),
            GlossaryEntry::new("Ｍａｙ", "梅", ""),
            GlossaryEntry::new("may", "五月", ""),
        ];
        let relations = analyze_relations(&entries);

        assert_eq!(
            relations
                .iter()
                .filter(|r| r.kind == RelationKind::Equivalent)
                .collect::<Vec<_>>(),
            vec![&Relation {
                kind: RelationKind::Equivalent,
                entry_indexes: vec![5, 6],
                root: None,
            }],
            "全角与半角、大小写不同的相同写法算等价"
        );

        let contains: Vec<(usize, usize)> = relations
            .iter()
            .filter(|r| r.kind == RelationKind::Contains)
            .map(|r| (r.entry_indexes[0], r.entry_indexes[1]))
            .collect();
        assert_eq!(contains, vec![(1, 0), (2, 0)], "包含者 → 被包含者");

        let shared: Vec<(&str, Vec<usize>)> = relations
            .iter()
            .filter(|r| r.kind == RelationKind::SharedRoot)
            .map(|r| {
                (
                    r.root.as_deref().unwrap_or_default(),
                    r.entry_indexes.clone(),
                )
            })
            .collect();
        assert_eq!(
            shared,
            vec![("セラ", vec![0, 1, 2]), ("騎士", vec![3, 4])],
            "单字符片段不算；公共片段要覆盖每个成员的一半"
        );
    }

    #[test]
    fn relations_keep_the_longest_root_for_the_same_member_set() {
        let entries = vec![
            GlossaryEntry::new("紅蓮の印", "红莲之印", ""),
            GlossaryEntry::new("蒼炎の印", "苍炎之印", ""),
            GlossaryEntry::new("銀氷の印", "银冰之印", ""),
        ];
        let shared: Vec<(String, Vec<usize>)> = analyze_relations(&entries)
            .into_iter()
            .filter(|r| r.kind == RelationKind::SharedRoot)
            .map(|r| (r.root.unwrap_or_default(), r.entry_indexes))
            .collect();
        assert_eq!(
            shared,
            vec![("の印".to_owned(), vec![0, 1, 2])],
            "同一组只留最长的「の印」而不是「印」"
        );
    }

    #[test]
    fn relations_ignore_blank_entries_and_handle_empty_input() {
        assert!(analyze_relations(&[]).is_empty());
        let entries = vec![
            GlossaryEntry::new("  ", "", ""),
            GlossaryEntry::new("孤立马", "x", ""),
        ];
        let relations = analyze_relations(&entries);
        assert!(relations.iter().all(|r| !r.entry_indexes.contains(&0)));
    }
}
