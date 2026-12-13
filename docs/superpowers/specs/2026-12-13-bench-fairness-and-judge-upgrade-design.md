# `crates/bench` 公平性修复、机械规则强化与裁判提速设计

- 日期：2026-12-13
- 范围：仅 `server/crates/bench/`（不改动 `common`、`translate`、`api`、`app` 或前端）
- 定位：将 `bench` 打磨为克制、公平、快速的多流水线工程辅助仪表盘（0-Token 底线拦截 + 异构 LLM 错题定位 + A/B 位置互换盲测 + 离线人眼精读）

---

## 1. 背景与待修痛点

随着 EPUB Canonical Block IR 与多流水线底座落地，现有 `crates/bench` 存在 4 处会在多流水线横向对比中产生明显偏差或拖慢迭代的问题：

1. **`Hard Score` 按 `total_sections` 归一化极不公平**：`bootstrap_qa` 按句群切一章约 130 段，新自然段流水线约 540 块，整章直翻仅 1 块。按 `10.0 / total_sections` 归一化会导致同样 1 次假名残留在不同粒度流水线上扣分相差数十倍。
2. **术语扣分绑定数据库 `glossary_entries`，破坏流水线自治**：不写 `glossary_entries` 的新流水线在术语项上永远 0 扣分白捡高分，而自建术语表的流水线反而被扣分。
3. **硬规则覆盖窄且裁判提示词硬编码日文**：引号只查 `「」`、缺少原文照抄与大模型死循环复读检测；裁判 Prompt 写死“日文原文 / 中日文学”，未融入反翻译腔细则，且 Pairwise 盲测未做推理先行，也不支持直接与人工参照译本 PK 算“逼近人工率”。
4. **Judge 串行慢且无断点缓存**：6 个小节串行高思考评测耗时约 10 分钟；单小节偶发超时重跑需重花全部 6 节 Token。

---

## 2. 目标与非目标

### 目标
1. `Hard Score` 改为**按每千字原文（`total_source_chars / 1000`）+ 漏翻原文字符占比**归一化，跨任意切块粒度完全公平。
2. 新增 2 条 0-Token 高价值硬规则（全标点成对校验、原文照抄/异常复读检测），并按源语种控制日文专属规则开关。
3. 在 `BenchCase`（`cases/*.toml`）引入中立考词表 `golden_terms`（支持多可接受译名 `acceptable_targets`）与 `source_language`；数据库 `glossary_entries` 退居 `report.html` 只读展示，**彻底退出横向扣分与裁判输入**。
4. 升级裁判至 `mqm_lit_v2`（多语种动态模板 + 反翻译腔细则 + Pairwise 先简评再判胜负 + 可选 `pairwise_vs_reference` 测“逼近人工率”）。
5. 为 Judge 增加并发信号量（默认 `concurrency = 3`）与 SHA-256 单元级磁盘缓存（默认 `cache_enabled = true`），并在排行榜/终端直亮 `Pen/1k`、`C/M/m` 与双盲测胜率。

### 非目标（YAGNI）
- 不引入 Python / PyTorch / XCOMET 等重型神经网络依赖。
- 不实现跨批次全局 Bradley-Terry / Elo 矩阵求解器（现阶段 2–4 条流水线直接用 `vs 基线` / `vs 人工` 胜率已足够清晰）。
- 不修改现有 `summary.json` 历史对比向后兼容性（新增字段全部带 `#[serde(default)]`）。

---

## 3. 详细设计

### 3.1 案例级中立考词表与语种（`case.rs` & `cases/*.toml`）

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GoldenTerm {
    /// 原文专名（至少 2 字符）
    pub source: String,
    /// 可接受的合理目标译名列表（兼容合理同义词与地域译法）
    #[serde(default)]
    pub acceptable_targets: Vec<String>,
    #[serde(default)]
    pub note: String,
}
```

- `BenchCase` 新增：
  - `#[serde(default = "default_source_language")] pub source_language: String`（默认 `"Japanese"`）
  - `#[serde(default)] pub golden_terms: Vec<GoldenTerm>`
- 在 `cases/shoshimin.toml` 配置首批中立必考词（如 `小佐内`、`小鳩`、`オルカ -> ["ORCA", "Orca"]`、`シャルロット -> ["夏洛特", "夏绿蒂"]`、`巴里マカロン -> ["巴黎马卡龙", "巴里马卡龙"]`、`フレーズ -> ["草莓", "法式草莓"]` 等核心不争议实体）。
- **公平规则**：`analyze_section` 与 `JudgeEngine` 均只接收 `case.golden_terms`；数据库查出的 `glossary_entries` 仍保留在 `BenchRunReport.glossary` 供人工在 `report.html` 查看，但**不再进入 `analyze_section` 扣分或裁判 Prompt**。

### 3.2 千字归一化 `Hard Score` 与 2 条新硬规则（`metrics.rs`）

1. **`SectionDiagnostics` 新增字段**（均带 `#[serde(default)]`）：
   - `unbalanced_punctuation: Vec<String>`：检测 6 组开闭配对符号的计数不匹配：`「」`、`『』`、`“”`、`（）`、`()`、`【】`；原有 `unbalanced_quotes` 保留为 `「」` 或 `“”` 不配对的兼容布尔值。
   - `copy_suspect: bool`：原文照抄检测（仅当原文非空白字符数 `>= 20` 时触发）：计算译文与原文非空白字符的双向 Jaccard / 重合率（或逐字符匹配比例）；当重合率 `>= 0.85`，且（若为日文源语种）原文含平假名/片假名或重合长度 `>= 30` 时判定为原文照抄（避免纯汉字短句误报）。
   - `repeat_suspect: bool`：大模型异常复读检测：去除空白后滑动检测长度 `8` 字符以上的子串连续紧邻重复 `>= 4` 次（`S + S + S + S`），0 成本秒抓生成死循环。
2. **语种门控**：
   - 传入 `source_language: &str`（ASCII 小写 `ja*` / `japanese` 视为日文源语种）：
   - `romaji_honorifics`、连续 $\ge 2$ 个假名 `kana_leaks`、`colloquial_hints` 仅在日文源语种时触发；英文小说不误报假名或 `-san`。
   - 对每个 `GoldenTerm`：
     - 若原文包含 `term.source`，但译文未包含 `acceptable_targets` 中任意一项 → `glossary_target_misses` +1；
     - 若所有 `acceptable_targets` 均不包含 `term.source`（即并非原样保留词），且译文仍残留 `term.source` → `glossary_source_leaks` +1。
3. **跨粒度公平的 `RunMetrics::compute_hard_score`**：
   - `RunMetrics` 新增 `total_source_chars: usize`、`missing_source_chars: usize`、`unbalanced_punct_hits: usize`、`copy_suspect_sections: usize`、`repeat_suspect_sections: usize`。
   - 归一化公式：
     - `per_1k = (self.total_source_chars as f64 / 1000.0).max(1.0)`
     - **漏翻/失败扣分（按原文字符占比，与切块数彻底无关）**：`missing_pct = (self.missing_source_chars as f64 / self.total_source_chars.max(1) as f64) * 100.0`，扣分 `missing_pct * 1.5`（漏翻 10% 原文扣 15 分，与切成 1 块还是 500 块完全无关！若老数据 `missing_source_chars == 0` 但 `failed_sections > 0`，兜底按 `(failed_sections / total_sections) * 100.0 * 1.5`）。
     - **每千字质量扣分**：
       `(romaji_honorific_hits * 3.0 + kana_leak_hits * 2.5 + glossary_source_leak_hits * 3.0 + glossary_target_miss_hits * 1.2 + unbalanced_punct_hits * 1.5 + copy_suspect_sections * 4.0 + repeat_suspect_sections * 5.0 + colloquial_hint_hits * 0.4) / per_1k`
     - `hard_score = (100.0 - missing_penalty - defect_penalty_per_1k).clamp(0.0, 100.0)`。

### 3.3 多语种 `mqm_lit_v2` 裁判、推理先行盲测与人工天花板盲测（`judge.rs` & `config.rs`）

1. **`DEFAULT_JUDGE_VERSION` 升级为 `"mqm_lit_v2"`**（避免新旧 Prompt 缓存混用）。
2. **多语种 Prompt + 反翻译腔细则**：
   - `JudgeEngine` 接收 `source_language: &str`，动态切换提示词里的源语种称呼与审校重点：
     - 日文：敬称还原、省略主语、人物语域、台/陆用词豁免；
     - 英文：斜体心理描写/重音、英文长从句自然断句、文化习语归化、避免直译介词结构；
   - 在 `style` 维度明确补充反翻译腔探针：僵硬的“的”字堆砌、机械“进行/做出/显得”、过多不自然的主语代词（“他/她/它”）重复；同时明确**“保留原文有意为之的功能性粗糙感与口语停顿，不要把符合角色设定的不完美表达误判为语病”**。
3. **推理先行 Pairwise 盲测 + `pairwise_vs_reference`**：
   - `PairwiseJudgeOutput` 升级为：
     ```rust
     struct PairwiseJudgeOutput {
         #[serde(default)]
         analysis_a: String,
         #[serde(default)]
         analysis_b: String,
         /// "A" | "B" | "tie"
         winner: String,
         rationale: String,
     }
     ```
     要求模型先用 1~2 句分别指出译文 A 与译文 B 的优缺点，再给出 `winner`，消除直觉偏置，仍严格执行正向 `(Cand=A, Ref/Base=B)` + 反向 `(Ref/Base=A, Cand=B)` 位置互换。
   - `JudgeConfig` 新增：
     - `#[serde(default)] pub pairwise_vs_reference: bool`（默认 `false`）：为 `true` 且 `unit.reference_text` 非空时，将待测译文与人工参照译本做匿名位置互换盲测，写入 `UnitJudgeResult.pairwise_vs_ref` 与 `JudgeSummary.pairwise_vs_ref`（`baseline_tag = "reference"`）。
   - `JudgeSummary` 新增 `#[serde(default)] pub penalty_per_1k: f64`（`total_pen / (total_chars / 1000.0)`）与 `#[serde(default)] pub pairwise_vs_ref: Option<PairwiseSummary>`。

### 3.4 Judge 并发提速与 SHA-256 单元缓存（`config.rs`, `judge.rs`, `main.rs`）

1. `JudgeConfig` 新增：
   - `#[serde(default = "default_judge_concurrency")] pub concurrency: usize`（默认 `3`，运行时 `.max(1)`）；
   - `#[serde(default = "default_cache_enabled")] pub cache_enabled: bool`（默认 `true`）。
2. **单元级持久化缓存（`JudgeCache`）**：
   - 存放路径：`crates/bench/runs/.judge_cache.json`（位于已 `.gitignore` 的 `runs/` 目录内）；
   - Cache Key = `SHA-256` hex of canonical JSON `(judge_version, judge_provider, judge_model, temperature_bits, source_language, unit.source_text, unit.reference_text, unit.translation_text, golden_terms, run_pairwise_base ? unit.baseline_text : None, run_pairwise_ref)`；
   - 并发访问使用 `Arc<tokio::sync::Mutex<JudgeCache>>`：命中直接返回并记录 `INFO` 日志（0 Token），未命中则在释放锁后执行 LLM 调用，成功后回写内存并原子落盘（写 `.tmp` 再 `rename` 防并发撕裂）。
3. **并发评测保序执行（`main.rs`）**：
   - 将所有待评 `AlignedUnit`（遵守 `max_units` 上限）用 `Arc<tokio::sync::Semaphore>::new(judge_cfg.concurrency.max(1))` 并发执行，按原始 `(chapter_idx, unit_idx)` 精确回填 `AlignedUnitReport.judge`，保持报告与 `summary.json` 顺序 100% 确定。
4. **排行榜与终端摘要展示（`report.rs` & `main.rs`）**：
   - 排行榜表格与终端汇总行增加展示：`Pen/1k`、`C/M/m`、`vs 基线`、`vs 人工`、以及硬规则明细（失败/标点/假名/漏词/照抄复读）。
