//! 切块与重试规划：把全书待译条目按 token / 行数预算装进互不跨章的块，并规定失败后的收敛方式。
//!
//! 预算只约束「单次请求送进去的原文」，参考上下文不计入。各块彼此独立，可以并发。

use crate::pipelines::jsonl_window::params::{HALVING_ROUNDS, SINGLE_RETRY_LIMIT};
use crate::pipelines::jsonl_window::state::ChapterRun;
use crate::pipelines::jsonl_window::token_count::TokenCounter;

/// 一个待译条目的计量结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemMetric {
    pub chapter_index: usize,
    pub item_index: usize,
    pub tokens: usize,
    /// 原文里的非空行数
    pub lines: usize,
}

/// 一个请求单元：同一章内连续的若干待译条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chunk {
    pub chapter_index: usize,
    /// 章内条目下标，升序；条目在请求里的 id 就是它在这个向量里的位置。
    pub item_indexes: Vec<usize>,
    /// 参考前文 / 后文的章内条目下标，只取原文，不参与写回。
    pub precedings: Vec<usize>,
    pub followings: Vec<usize>,
    /// 已经对半切过的轮数。
    pub retry_count: u32,
}

/// 每块允许的非空行数上限，避免大量很短的条目把块撑得过大。
pub fn line_limit(input_token_limit: usize) -> usize {
    (input_token_limit / 16).max(8)
}

/// 原文里的非空行数；`\r\n` / `\r` 先归一成 `\n`。
pub fn count_non_empty_lines(text: &str) -> usize {
    let normalized = if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_owned()
    };
    normalized
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .count()
}

/// 为一章的待译条目计量，保持章内顺序。
pub fn measure_chapter(
    run: &ChapterRun,
    chapter_index: usize,
    counter: &dyn TokenCounter,
) -> Vec<ItemMetric> {
    run.pending_indexes()
        .into_iter()
        .filter_map(|item_index| {
            let src = run.items.get(item_index).map(|item| item.src.as_str())?;
            Some(ItemMetric {
                chapter_index,
                item_index,
                tokens: counter.count(src),
                lines: count_non_empty_lines(src),
            })
        })
        .collect()
}

/// 块首之前、同章内最近的 `limit` 条（任何状态都算）。
fn scan_preceding(first_item: usize, limit: usize) -> Vec<usize> {
    if limit == 0 {
        return Vec::new();
    }
    (first_item.saturating_sub(limit)..first_item).collect()
}

/// 块尾之后、同章内最近的 `limit` 条。
fn scan_following(item_count: usize, last_item: usize, limit: usize) -> Vec<usize> {
    if limit == 0 || last_item + 1 >= item_count {
        return Vec::new();
    }
    (last_item + 1..(last_item + 1 + limit).min(item_count)).collect()
}

/// 把各章的待译条目装块。
///
/// `item_counts` 是每章的条目总数（含已译的），只用来界定参考上下文的范围。
/// 加入某条会超出 token 预算、或让非空行数超过上限、或换章，就先封当前块；
/// 预算为 0 时一条一块。单条自身超过预算时独占一块，不拆分。
pub fn plan(
    metrics: &[ItemMetric],
    item_counts: &[usize],
    input_token_limit: usize,
    preceding_items: usize,
    following_items: usize,
) -> Vec<Chunk> {
    let line_cap = line_limit(input_token_limit);
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut current: Vec<ItemMetric> = Vec::new();
    let mut line_length = 0usize;
    let mut token_length = 0usize;

    let flush = |current: &mut Vec<ItemMetric>,
                 line_length: &mut usize,
                 token_length: &mut usize,
                 chunks: &mut Vec<Chunk>| {
        let Some(&first) = current.first() else {
            return;
        };
        let last = current[current.len() - 1];
        let item_count = item_counts.get(first.chapter_index).copied().unwrap_or(0);
        chunks.push(Chunk {
            chapter_index: first.chapter_index,
            item_indexes: current.iter().map(|metric| metric.item_index).collect(),
            precedings: scan_preceding(first.item_index, preceding_items),
            followings: scan_following(item_count, last.item_index, following_items),
            retry_count: 0,
        });
        current.clear();
        *line_length = 0;
        *token_length = 0;
    };

    for metric in metrics {
        let over_budget = input_token_limit == 0
            || line_length + metric.lines > line_cap
            || token_length + metric.tokens > input_token_limit;
        let chapter_changed = current
            .first()
            .is_some_and(|head| head.chapter_index != metric.chapter_index);
        if !current.is_empty() && (over_budget || chapter_changed) {
            flush(
                &mut current,
                &mut line_length,
                &mut token_length,
                &mut chunks,
            );
        }
        current.push(*metric);
        line_length += metric.lines;
        token_length += metric.tokens;
    }
    flush(
        &mut current,
        &mut line_length,
        &mut token_length,
        &mut chunks,
    );
    chunks
}

/// 规划一次失败后的重试：只带上仍未译出的条目，并且不再附带参考上下文。
///
/// 多条的块先对半切（向上取整）若干轮，之后逐条执行；由多条拆出的单条重新获得
/// 单条的完整重试预算。返回空表示重试预算用尽。
pub fn plan_retry(chunk: &Chunk, pending_positions: &[usize]) -> Vec<Chunk> {
    let single = chunk.item_indexes.len() == 1;
    if single && chunk.retry_count >= SINGLE_RETRY_LIMIT {
        return Vec::new();
    }
    let pending: Vec<usize> = pending_positions
        .iter()
        .filter_map(|position| chunk.item_indexes.get(*position).copied())
        .collect();
    if pending.is_empty() {
        return Vec::new();
    }
    let chunk_size = if chunk.retry_count < HALVING_ROUNDS {
        pending.len().div_ceil(2)
    } else {
        1
    };
    pending
        .chunks(chunk_size.max(1))
        .map(|group| Chunk {
            chapter_index: chunk.chapter_index,
            item_indexes: group.to_vec(),
            precedings: Vec::new(),
            followings: Vec::new(),
            retry_count: if !single && group.len() == 1 {
                0
            } else {
                chunk.retry_count + 1
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::jsonl_window::state::ItemStatus;
    use crate::pipelines::jsonl_window::state::test_support::chapter_run;

    /// 测试用计数器：每个字符 1 token，便于直接用文本长度表达预算。
    struct CharCounter;

    impl TokenCounter for CharCounter {
        fn name(&self) -> &'static str {
            "char"
        }

        fn count(&self, text: &str) -> usize {
            text.chars().count()
        }
    }

    /// 把每章的待译条目装块，返回每块的章内条目下标。
    fn plan_texts(texts_per_chapter: &[&[&str]], limit: usize) -> Vec<Vec<usize>> {
        let runs: Vec<ChapterRun> = texts_per_chapter
            .iter()
            .map(|texts| chapter_run(texts))
            .collect();
        let metrics: Vec<ItemMetric> = runs
            .iter()
            .enumerate()
            .flat_map(|(chapter_index, run)| measure_chapter(run, chapter_index, &CharCounter))
            .collect();
        let counts: Vec<usize> = runs.iter().map(|run| run.items.len()).collect();
        plan(&metrics, &counts, limit, 0, 0)
            .into_iter()
            .map(|chunk| chunk.item_indexes)
            .collect()
    }

    fn chunk_of(indexes: &[usize], retry_count: u32) -> Chunk {
        Chunk {
            chapter_index: 0,
            item_indexes: indexes.to_vec(),
            precedings: vec![99],
            followings: vec![100],
            retry_count,
        }
    }

    fn positions_of(chunk: &Chunk) -> Vec<usize> {
        (0..chunk.item_indexes.len()).collect()
    }

    #[test]
    fn count_non_empty_lines_normalizes_newlines_and_skips_blank() {
        assert_eq!(count_non_empty_lines(""), 0);
        assert_eq!(count_non_empty_lines("一行"), 1);
        assert_eq!(count_non_empty_lines("一\r\n二\r三"), 3);
        assert_eq!(count_non_empty_lines("一\n\n  \n二\n"), 2);
    }

    #[test]
    fn plan_packs_by_token_budget_and_never_crosses_chapters() {
        // 每章 3 条、每条 3 token；预算 7 → 每块 2 条，两章之间不合并
        let chunks = plan_texts(&[&["aaa", "bbb", "ccc"], &["xxx", "yyy", "zzz"]], 7);
        assert_eq!(chunks, vec![vec![0, 1], vec![2], vec![0, 1], vec![2]]);
    }

    #[test]
    fn plan_with_zero_budget_puts_one_item_per_chunk() {
        let chunks = plan_texts(&[&["a", "bb", "ccc"]], 0);
        assert_eq!(chunks, vec![vec![0], vec![1], vec![2]]);
    }

    #[test]
    fn plan_keeps_an_oversized_item_alone_without_splitting() {
        let chunks = plan_texts(&[&["a", "huge-item", "b", "c"]], 5);
        assert_eq!(chunks, vec![vec![0], vec![1], vec![2, 3]]);
    }

    #[test]
    fn plan_caps_non_empty_lines_even_when_tokens_fit() {
        // 预算 64 token → 行上限 8；每条 9 行但只有 9 个字符，token 远未用满
        let multiline = "1\n2\n3\n4\n5\n6\n7\n8\n9";
        let chunks = plan_texts(&[&[multiline, "a", "b"]], 64);
        assert_eq!(
            chunks,
            vec![vec![0], vec![1, 2]],
            "多行条目独占一块，短条目再合并"
        );
        assert_eq!(line_limit(64), 8);
    }

    #[test]
    fn measure_only_counts_items_that_are_not_translated() {
        let mut run = chapter_run(&["aa", "bb", "cc", "dd"]);
        run.items[1].st = ItemStatus::Translated;
        run.items[3].st = ItemStatus::Failed;
        let metrics = measure_chapter(&run, 4, &CharCounter);
        let seen: Vec<(usize, usize, usize)> = metrics
            .iter()
            .map(|metric| (metric.chapter_index, metric.item_index, metric.tokens))
            .collect();
        assert_eq!(
            seen,
            vec![(4, 0, 2), (4, 2, 2), (4, 3, 2)],
            "failed 仍待译，translated 不再送入模型"
        );
    }

    #[test]
    fn plan_attaches_same_chapter_context_around_each_chunk() {
        let mut head = chapter_run(&["a", "b", "c", "d", "e", "f"]);
        let tail = chapter_run(&["g"]);
        // 第 0 章只有下标 2 和 4 待译
        for (index, item) in head.items.iter_mut().enumerate() {
            if !matches!(index, 2 | 4) {
                item.st = ItemStatus::Translated;
            }
        }
        let runs = [head, tail];
        let metrics: Vec<ItemMetric> = runs
            .iter()
            .enumerate()
            .flat_map(|(chapter_index, run)| measure_chapter(run, chapter_index, &CharCounter))
            .collect();
        let counts: Vec<usize> = runs.iter().map(|run| run.items.len()).collect();

        // 预算 0 → 一条一块
        let chunks = plan(&metrics, &counts, 0, 2, 2);
        assert_eq!(chunks.len(), 3);
        assert_eq!(chunks[0].item_indexes, vec![2]);
        assert_eq!(
            chunks[0].precedings,
            vec![0, 1],
            "已译条目同样可以充当参考前文"
        );
        assert_eq!(chunks[0].followings, vec![3, 4]);
        assert_eq!(chunks[1].item_indexes, vec![4]);
        assert_eq!(chunks[1].precedings, vec![2, 3]);
        assert_eq!(chunks[1].followings, vec![5], "到章尾为止");
        assert_eq!(chunks[2].chapter_index, 1);
        assert!(chunks[2].precedings.is_empty(), "不跨章取上下文");
        assert!(chunks[2].followings.is_empty());

        // 预算 3 → 两条并成一块，上下文取整块两侧
        let chunks = plan(&metrics, &counts, 3, 2, 2);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].item_indexes, vec![2, 4]);
        assert_eq!(chunks[0].precedings, vec![0, 1]);
        assert_eq!(chunks[0].followings, vec![5]);
    }

    #[test]
    fn plan_returns_nothing_without_pending_items() {
        assert!(plan(&[], &[], 768, 2, 2).is_empty());
    }

    #[test]
    fn retry_halves_twice_then_goes_single_and_gives_singles_a_fresh_budget() {
        // 12 → 6×2 → 3×4 → 1×12 → 1×12（最后一次）→ 用尽
        let first = chunk_of(&(0..12).collect::<Vec<_>>(), 0);

        let round1 = plan_retry(&first, &positions_of(&first));
        assert_eq!(
            round1
                .iter()
                .map(|c| c.item_indexes.len())
                .collect::<Vec<_>>(),
            vec![6, 6]
        );
        assert!(round1.iter().all(|c| c.retry_count == 1));
        assert!(
            round1
                .iter()
                .all(|c| c.precedings.is_empty() && c.followings.is_empty()),
            "重试不再附带参考上下文"
        );

        let round2: Vec<Chunk> = round1
            .iter()
            .flat_map(|c| plan_retry(c, &positions_of(c)))
            .collect();
        assert_eq!(
            round2
                .iter()
                .map(|c| c.item_indexes.len())
                .collect::<Vec<_>>(),
            vec![3, 3, 3, 3]
        );
        assert!(round2.iter().all(|c| c.retry_count == 2));

        let round3: Vec<Chunk> = round2
            .iter()
            .flat_map(|c| plan_retry(c, &positions_of(c)))
            .collect();
        assert_eq!(round3.len(), 12);
        assert!(round3.iter().all(|c| c.item_indexes.len() == 1));
        assert_eq!(
            round3.iter().map(|c| c.retry_count).collect::<Vec<_>>(),
            vec![0; 12],
            "由多条拆出的单条重新获得完整预算"
        );
        let mut covered: Vec<usize> = round3.iter().flat_map(|c| c.item_indexes.clone()).collect();
        covered.sort_unstable();
        assert_eq!(covered, (0..12).collect::<Vec<_>>(), "每条都恰好出现一次");

        let round4: Vec<Chunk> = round3
            .iter()
            .flat_map(|c| plan_retry(c, &positions_of(c)))
            .collect();
        assert_eq!(round4.len(), 12);
        assert!(round4.iter().all(|c| c.retry_count == 1));

        let round5: Vec<Chunk> = round4
            .iter()
            .flat_map(|c| plan_retry(c, &positions_of(c)))
            .collect();
        assert!(round5.is_empty(), "单条用完额外的一次机会后不再重试");
    }

    #[test]
    fn retry_only_carries_pending_items_and_ignores_unknown_positions() {
        let chunk = chunk_of(&[2, 5, 8], 1);
        let retries = plan_retry(&chunk, &[0, 2, 7]);
        assert_eq!(
            retries
                .iter()
                .map(|c| c.item_indexes.clone())
                .collect::<Vec<_>>(),
            vec![vec![2], vec![8]],
            "只剩 2 条待译：切成两条单条，并重置重试预算"
        );
        assert!(plan_retry(&chunk, &[]).is_empty(), "没有待译条目就不重试");
    }
}
