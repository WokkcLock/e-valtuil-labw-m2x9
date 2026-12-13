# `crates/bench` 公平性修复、机械规则强化与裁判提速 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 修复 `crates/bench` 的跨流水线硬规则不公平性与 `glossary_entries` 耦合，补齐全标点配对和照抄/复读硬规则，升级多语种反翻译腔裁判（`mqm_lit_v2`）与推理先行盲测（支持 `vs 人工参照`），并实现 Judge 并发信号量与 SHA-256 单元缓存。

**Architecture:** 全部改动收敛在 `server/crates/bench/` 内部，零改动 `common`/`translate`/`api`。`case.rs` 提供中立 `GoldenTerm` 与 `source_language`；`metrics.rs` 改为每千字原文与漏翻字符占比归一化；`judge.rs` 封装多语种 Prompt、推理先行 Pairwise 与原子落盘 `JudgeCache`；`main.rs` 用 `tokio::sync::Semaphore` 并发执行并按原序聚合，`report.rs` 展示 `Pen/1k`、`C/M/m` 与双盲测胜率。

**Tech Stack:** Rust (Edition 2024), Tokio (`Semaphore`, `Mutex`), `sha2`, `hex`, `serde`, `serde_json`, `schemars`, `toml`.

**Spec:** `docs/superpowers/specs/2026-12-13-bench-fairness-and-judge-upgrade-design.md`

---

## 约定

- **TDD 铁律**：每个 Task 先写失败单测 → 运行确认失败 → 实现最小完整代码 → 运行确认全绿。
- **不自动 `git commit`**（遵循项目与用户约束）。
- **离线验证**：所有命令统一在 `server/` 目录带 `--offline` 运行（`sha2` 与 `hex` 已在 `server/Cargo.toml` workspace 依赖中）。
- **严禁触碰 `notes/`、`server/notes/`、`server/crates/bench/llm.toml`**。

---

## 文件结构总览

| 文件路径 | 动作 | 单一职责 |
|---|---|---|
| `server/crates/bench/Cargo.toml` | Modify | 引入 workspace 已有依赖 `sha2` 与 `hex` |
| `server/crates/bench/src/case.rs` | Modify | 新增 `GoldenTerm` 结构体，`BenchCase` 新增 `source_language` 与 `golden_terms` |
| `server/crates/bench/cases/shoshimin.toml` | Modify | 配置 `source_language = "Japanese"` 与首批中立 `[[golden_terms]]` |
| `server/crates/bench/cases/instant-death.toml` | Modify | 显式声明 `source_language = "Japanese"` |
| `server/crates/bench/src/config.rs` | Modify | `JudgeConfig` 新增 `concurrency`、`cache_enabled`、`pairwise_vs_reference` |
| `server/crates/bench/bench.toml` | Modify | 同步默认 `judge_version = "mqm_lit_v2"` 与新配置项注释 |
| `server/crates/bench/src/metrics.rs` | Modify | 千字归一化 + 漏翻字符占比扣分、全标点配对、照抄/复读检测、语种门控、`GoldenTerm` 检查 |
| `server/crates/bench/src/judge.rs` | Modify | `mqm_lit_v2` 多语种+反翻译腔 Prompt、推理先行 Pairwise + `pairwise_vs_ref`、`penalty_per_1k`、`JudgeCache` |
| `server/crates/bench/src/report.rs` | Modify | 排行榜与详情报告展示 `Pen/1k`、`C/M/m`、`vs 基线`、`vs 人工` 与新硬规则诊断 |
| `server/crates/bench/src/main.rs` | Modify | `Semaphore` 并发 Judge 调度 + `JudgeCache` 接入、用 `case.golden_terms` 替代 DB `glossary_entries` 参与评分、终端汇总更新 |

---

### Task 1: 中立 `GoldenTerm` 案例配置与 `JudgeConfig` 并发/缓存/人工盲测开关

**Files:**
- Modify: `server/crates/bench/Cargo.toml`
- Modify: `server/crates/bench/src/case.rs`
- Modify: `server/crates/bench/cases/shoshimin.toml`
- Modify: `server/crates/bench/cases/instant-death.toml`
- Modify: `server/crates/bench/src/config.rs`
- Modify: `server/crates/bench/bench.toml`

- [ ] **Step 1: 在 `bench/Cargo.toml` 引入 `sha2` 与 `hex` 并编写失败测试**

在 `server/crates/bench/Cargo.toml` `[dependencies]` 追加：
```toml
hex.workspace = true
sha2.workspace = true
```

在 `server/crates/bench/src/case.rs` 的 `mod tests` 增加测试：
```rust
    #[test]
    fn loads_source_language_and_golden_terms_from_shoshimin() {
        let root = bench_root();
        let case = load_case(&root, "shoshimin").expect("load shoshimin");
        assert_eq!(case.source_language, "Japanese");
        assert!(
            case.golden_terms.len() >= 4,
            "shoshimin should define neutral golden_terms"
        );
        assert!(case.golden_terms.iter().any(|t| t.source == "オルカ" && t.acceptable_targets.iter().any(|a| a == "ORCA")));
    }
```

在 `server/crates/bench/src/config.rs` 的 `mod tests` 增加测试：
```rust
    #[test]
    fn judge_config_defaults_concurrency_cache_and_ref_pairwise() {
        let cfg = JudgeConfig::default();
        assert_eq!(cfg.concurrency, 3);
        assert!(cfg.cache_enabled);
        assert!(!cfg.pairwise_vs_reference);
    }
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p bench`
Expected: FAIL（`source_language` / `golden_terms` / `concurrency` / `cache_enabled` / `pairwise_vs_reference` 字段不存在）。

- [ ] **Step 3: 实现 `GoldenTerm`、`BenchCase` 扩展、`JudgeConfig` 扩展与 TOML 更新**

1. 在 `server/crates/bench/src/case.rs` 定义 `GoldenTerm` 并扩展 `BenchCase`：
```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoldenTerm {
    pub source: String,
    #[serde(default)]
    pub acceptable_targets: Vec<String>,
    #[serde(default)]
    pub note: String,
}

fn default_source_language() -> String {
    "Japanese".to_string()
}
```
在 `BenchCase` 新增：
```rust
    #[serde(default = "default_source_language")]
    pub source_language: String,
    #[serde(default)]
    pub golden_terms: Vec<GoldenTerm>,
```

2. 在 `server/crates/bench/cases/shoshimin.toml` 追加 `source_language = "Japanese"` 与首批无争议中立 `[[golden_terms]]`（`小佐内`、`小鳩`、`オルカ`、`シャルロット`、`巴里マカロン`、`健吾`）；在 `cases/instant-death.toml` 追加 `source_language = "Japanese"`。

3. 在 `server/crates/bench/src/config.rs` 为 `JudgeConfig` 新增：
```rust
    #[serde(default = "default_judge_concurrency")]
    pub concurrency: usize,
    #[serde(default = "default_cache_enabled")]
    pub cache_enabled: bool,
    #[serde(default)]
    pub pairwise_vs_reference: bool,
```
（其中 `default_judge_concurrency() -> 3`、`default_cache_enabled() -> true`，并同步 `JudgeConfig::default()`）。更新 `bench.toml` 中的 `judge_version = "mqm_lit_v2"` 及新增项说明注释。

- [ ] **Step 4: 运行测试确认通过**

Run: `cd server && cargo test --offline -p bench`
Expected: PASS（0 warnings）。

---

### Task 2: 千字归一化 `Hard Score`、全标点配对、照抄/复读检测与中立 `GoldenTerm` 检查（`metrics.rs`）

**Files:**
- Modify: `server/crates/bench/src/metrics.rs`

- [ ] **Step 1: 编写失败单测覆盖新硬规则与跨粒度公平性**

在 `server/crates/bench/src/metrics.rs` 的 `mod tests` 添加：
1. `hard_score_is_invariant_across_section_granularity`：相同 10,000 原文字数、同样 2 个假名残留和 1 个标点错误，分别打包在 `total_sections = 100` 和 `total_sections = 500` 中，`hard_score` 必须严格相等！
2. `missing_source_chars_penalizes_by_char_ratio_not_section_count`：同样漏翻 1,000 / 10,000 字（10%），1 个失败整节 vs 20 个失败短段扣分完全一致（均为 `-15.0`）。
3. `detects_all_paired_punctuation_copy_and_degenerate_repetition`：验证 `“”` / `（）` / `【】` 不配对、`>= 20` 字日文原文原样照抄命中 `copy_suspect`、短纯汉字标题不误报 `copy_suspect`、连续重复 4 次 $\ge 8$ 字子串命中 `repeat_suspect`。
4. `english_source_language_disables_japanese_only_rules_and_uses_golden_terms`：验证英文书不触发 `kana_leaks`/`romaji_honorifics`/`colloquial_hints`，且 `GoldenTerm` 的 `acceptable_targets` 任一命中即不报漏词。

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p bench metrics`
Expected: FAIL（新字段与 `analyze_section` 新签名未实现）。

- [ ] **Step 3: 实现升级版 `metrics.rs`**

- `SectionDiagnostics` 新增 `#[serde(default)] pub unbalanced_punctuation: Vec<String>`、`#[serde(default)] pub copy_suspect: bool`、`#[serde(default)] pub repeat_suspect: bool`（保留 `unbalanced_quotes` 为 `「」` 或 `“”` 不配对兼容字段）。
- `RunMetrics` 新增 `#[serde(default)] pub total_source_chars: usize`、`#[serde(default)] pub missing_source_chars: usize`、`#[serde(default)] pub unbalanced_punct_hits: usize`、`#[serde(default)] pub copy_suspect_sections: usize`、`#[serde(default)] pub repeat_suspect_sections: usize`。
- `compute_hard_score(&mut self)` 按 Spec §3.2 改为漏翻原文占比 `missing_pct * 1.5`（旧库 `total_source_chars == 0` 时安全兜底）+ 每千字原文质量扣分 `defect_penalty / (total_source_chars / 1000.0).max(1.0)`。
- `analyze_section(source_text: &str, translation_text: &str, golden_terms: &[GoldenTerm], source_language: &str) -> SectionDiagnostics`：
  - 6 组配对标点校验（`('「','」')`, `('『','』')`, `('“','”')`, `('（','）')`, `('(',')')`, `('【','】')`）；
  - `is_japanese_source(source_language)` 门控假名残留、罗马音敬称与北方方言词；
  - `detect_copy_suspect(source_text, translation_text, is_ja)`：非空白长度 `>= 20`、标准化字符多重集重合率 `>= 0.85` 且（日文下原文含假名或重合长度 `>= 30`）；
  - `detect_degenerate_repetition(translation_text)`：去除空白后检测长度 `8..=32` 字符块连续重复 `>= 4` 次（线性/有界扫描，无回溯爆炸）；
  - `golden_terms` 逐条检查 `acceptable_targets`（多可接受译名任一命中即通过）与原文残留（排除原样保留词）。
- 同步 `main.rs` 内 `analyze_section` 调用点编译通过（Task 4 将进一步接入 `total_source_chars` / `missing_source_chars` 与并发 Judge）。

- [ ] **Step 4: 运行测试确认通过**

Run: `cd server && cargo test --offline -p bench`
Expected: PASS（0 warnings）。

---

### Task 3: 多语种 `mqm_lit_v2` 裁判、推理先行 Pairwise + `vs 人工` 与 `JudgeCache`（`judge.rs`）

**Files:**
- Modify: `server/crates/bench/src/judge.rs`

- [ ] **Step 1: 编写失败单测覆盖 `mqm_lit_v2`、推理先行 Pairwise、`penalty_per_1k` 与 `JudgeCache`**

在 `server/crates/bench/src/judge.rs` 的 `mod tests` 添加：
1. `mqm_system_prompt_adapts_to_japanese_and_english_with_anti_translationese`：验证日文模板含敬称/台陆豁免/反翻译腔，英文模板含斜体心理描写/英文长从句且不含“日文原文”。
2. `judge_summary_computes_penalty_per_1k_and_pairwise_vs_ref`：验证 `aggregate()` 准确产出 `penalty_per_1k`、`pairwise` 与 `pairwise_vs_ref` 各自独立的胜率汇总。
3. `judge_cache_key_changes_on_inputs_and_persists_atomically`：验证 `JudgeCache` 保存/加载往返一致、相同输入命中、改动 `judge_version`/`translation_text`/`golden_terms`/`run_pairwise_ref` 任一项均生成不同 SHA-256 Key，且写盘采用临时文件 + `rename` 无残留 `.tmp`。
4. `pairwise_output_parses_reasoning_first_json_and_legacy_json`：验证 `PairwiseJudgeOutput` 既能解析带 `analysis_a`/`analysis_b` 的新格式，也兼容省略这两字段的 JSON。

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p bench judge`
Expected: FAIL（`JudgeCache`、`pairwise_vs_ref`、`penalty_per_1k`、多语种签名未实现）。

- [ ] **Step 3: 实现升级版 `judge.rs`**

- 将 `DEFAULT_JUDGE_VERSION` 更新为 `"mqm_lit_v2"`。
- `UnitJudgeResult` 新增 `#[serde(default)] pub pairwise_vs_ref: Option<PairwiseUnitOutcome>`；`JudgeSummary` 新增 `#[serde(default)] pub penalty_per_1k: f64` 与 `#[serde(default)] pub pairwise_vs_ref: Option<PairwiseSummary>`。
- `PairwiseJudgeOutput` 增加 `analysis_a: String` 与 `analysis_b: String`（均 `#[serde(default)]`），并在 Pairwise Prompt 中要求先用 1~2 句分别客观分析译文 A 与 B 的优缺点再判 `winner`。
- `JudgeEngine::evaluate_unit` 接收 `source_language: &str`、`golden_terms: &[GoldenTerm]`、`run_pairwise_base: bool`、`run_pairwise_ref: bool`：
  - `score_mqm` 按 `source_language` 动态构造系统 Prompt 与标签（`【日文原文】` / `【英文原文】`），加入反翻译腔与保留功能性粗糙感准则，只传 `golden_terms`；
  - `run_pairwise_base` 时与 `unit.baseline_text` 做位置互换盲测；
  - `run_pairwise_ref` 时与 `unit.reference_text` 做位置互换盲测（匿名标为译文 A / B，且此时 **不提供**“人工参照译文”段以免剧透谁是人工译本！）。
- 实现 `JudgeCache`（`load(path)`、`get(&key)`、`insert_and_save(key, result)` 原子写 `.tmp` + `rename`）与 `compute_unit_cache_key(...) -> String`（SHA-256 hex）。

- [ ] **Step 4: 运行测试确认通过**

Run: `cd server && cargo test --offline -p bench`
Expected: PASS（0 warnings）。

---

### Task 4: 并发 Judge 调度 + 缓存接线 + `report.rs` 指标直亮与全仓验证

**Files:**
- Modify: `server/crates/bench/src/main.rs`
- Modify: `server/crates/bench/src/report.rs`

- [ ] **Step 1: 编写失败单测验证并发保序聚合、`JudgeCache` 命中、千字 `Hard Score` 接线与排行榜渲染**

1. 在 `server/crates/bench/src/main.rs` 的 `mod tests` 添加：
   - 验证 `build_report` 正确累计 `metrics.total_source_chars`、`missing_source_chars`、`unbalanced_punct_hits`、`copy_suspect_sections`、`repeat_suspect_sections`；
   - 验证 `build_report` 仅使用 `case.golden_terms` 计算硬规则扣分，DB 中的 `glossary_entries` 仅透传到 `report.glossary` 而**不影响 `metrics.glossary_target_miss_hits` / `hard_score`**！
   - 验证当 `JudgeCache` 预置了某单元的缓存结果时，并发调度逻辑直接命中缓存并按 `(chapter_idx, unit_idx)` 原序准确回填，0 LLM 调用。
2. 在 `server/crates/bench/src/report.rs` 添加单元测试验证 `write_leaderboard_artifacts` 与 `render_report_html` 输出合法 HTML，包含 `Pen/1k`、`C/M/m`、`vs 人工` 列与字段且不 panic。

- [ ] **Step 2: 运行测试确认失败**

Run: `cd server && cargo test --offline -p bench`
Expected: FAIL（`main.rs` 未接线新字段与并发缓存，`report.rs` 未新增列）。

- [ ] **Step 3: 实现 `main.rs` 并发 Judge 调度 + 缓存接入与 `report.rs` 展示升级**

1. 在 `server/crates/bench/src/main.rs`：
   - 在 `main()` 初始化共享 `Option<Arc<tokio::sync::Mutex<JudgeCache>>>`（当 `master.judge.enabled && master.judge.cache_enabled` 时加载 `runs/.judge_cache.json`）并传入 `run_profile` -> `build_report`；
   - `build_report` 中先完成全部章节的对齐与硬规则统计（使用 `case.golden_terms` 与 `case.source_language`，准确累加 `total_source_chars` 与 `missing_source_chars`；DB `glossary_entries` 仅放进 `report.glossary` 展示）；
   - 收集所有待送评的 `(ch_pos, unit_pos, AlignedUnit)`（受 `judge_cfg.max_units` 截断），使用 `Arc::new(tokio::sync::Semaphore::new(judge_cfg.concurrency.max(1)))` + `tokio::task::JoinSet` 并发执行：
     - 先查缓存（命中直接返回并记 `INFO` 日志）；
     - 未命中则在信号量许可下调用 `engine.evaluate_unit(...)`，成功后回写缓存；
     - 按原始 `(ch_pos, unit_pos)` 精确回填 `chapter_reports[ch_pos].aligned_units[unit_pos].judge` 并按确定性顺序聚合 `JudgeSummary`；
   - 终端 Batch Summary 打印 `MQM=xx.x (Pen/1k=x.x C/M/m=0/13/41) | Hard=xx.x | vsRef=xx%`。
2. 在 `server/crates/bench/src/report.rs`：
   - 排行榜表格增加 `Pen/1k`、`C/M/m`、`vs 人工` 列，硬规则汇总列同步展示照抄/复读与标点；
   - 单次 `report.html` 顶部概览 Pill 与单元详情同步展示 `Pen/1k`、`C/M/m`、`vs 人工` 盲测理由与 `copy/repeat` 警告标签（同时对老 `summary.json` 缺省字段 100% 兼容）。

- [ ] **Step 4: 全仓离线测试与 Clippy 最终验证**

Run: `cd server && cargo test --offline --workspace && cargo clippy --offline -p bench --all-targets`
Expected: PASS（全仓所有测试 100% 通过，`bench` 0 warnings）。
