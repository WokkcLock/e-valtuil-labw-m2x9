# EPUB 提纯中间格式（Canonical Block IR）与多流水线 I/O 协议设计

- 日期：2026-12-13
- 范围：后端核心底座（`server/crates/common` 含 `parser` / `doc_ir` / `db`、`server/crates/translate`、`server/crates/api` 上传与任务衔接、`server/crates/bench` 入库适配）
- 关联文档：`docs/database-design.md`（数据库多流水线解耦 Step 1）
- 前置背景：已完成 `TranslationPipeline` 注册表契约、`crates/bench` 评测基线（《小市民 05》Ch.0 `MQM=96.6 / Hard=89.4`）与 LinguaGacha 架构调研

---

## 1. 背景与痛点

当前 `elab-rs` 的 EPUB 解析与流水线输入/输出存在以下核心短板：

1. **粗暴纯文本拍扁丢失排版与多媒体**：`common::parser::epub_parser` 直接调用 `html2text::from_read(..., 80)` 将 XHTML 拍扁为 80 列折行纯文本：
   - 90% 日版轻小说使用的 `<svg><image xlink:href="..."/></svg>` 口绘彩插与章中单页插画全部丢失；
   - 字数阈值（`< 500` 或 `< 200`）直接把 0 文字的卷首口绘页误杀丢弃；
   - 日文 `<ruby>漢字<rt>かんじ</rt></ruby>` 的注音与正文粘连，污染喂给大模型的原文；
   - 空行转场、星号分节符、书信引用块（`<blockquote>`）、斜体强调（英文小说刚需）与脚注跳转全部被抹平。
2. **上传入库与特定流水线强耦合**：`api::novel::upload_novel` 在上传时直接调用 `split_by_sentences` 预切分 `chapter_sections`，且 `api::task_man` 硬编码统计 `chapter_sections` 行数计算进度，导致按自然段或按锚点区间工作的新流水线无法干净接入。
3. **不采用原书 DOM 原地回填路线**：`elab-rs` 是 B/S 架构（自带 Web 阅读器），原书 EPUB 往往包含老旧 EPUB 2 语法、Calibre 嵌套 `<div>`、私有 CSS 与强制竖排（`vertical-rl`）。原地回填历史包袱极重，不适合作为服务端标准产线。

---

## 2. 目标与非目标

### 2.1 目标
1. **脏 EPUB 提纯编译器**：无论输入 EPUB 语法多老旧或带何种出版社方言，入库时统一提纯为**一维扁平强类型块级 JSON（`ChapterDocument` v1）+ 4 种受控行内微标签**，并解包有效静态图片资源（含原图宽高元数据）。
2. **统一主干 + 自动语种方言钩子**：90% 提纯流程全书种共享；通过 OPF `<dc:language>` 与前 500 字字符集探测自动挂载 `JaProfile`（日轻 `<ruby>` 三路分流、外字 `gaiji` 处理、奥付识别）与 `EnProfile`（英文首字下沉 Drop-cap 合并、版权页识别），无需用户手动选择小说类型，且最终产出的 `ChapterDocument` Schema 100% 统一。
3. **锚点锁死的流水线统一 I/O 协议**：
   - 输入端：框架向流水线提供按结构锚点分好组的干净可翻译文本视图（`ChapterTranslationInput`），纯插画页与元信息页 0 Token 自动跳过；
   - 输出端：底层统一采用 `TranslationSpan { start_block, end_block, outputs }` 区间协议（一步到位支持未来无行号格式税的 `N:M` 文学润色/英文意译流水线），同时提供零负担的 `from_one_to_one` 构造函数供现阶段所有 `1:1` 流水线直接调用。
4. **无缝向后兼容**：框架校验并保存 `translation_doc_json` 时自动派生纯文本写入 `chapters.translation_text`，使现有 Vue 阅读器与 `crates/bench` 无需重构即可照常运行；同时打通 `docs/database-design.md` Step 1（`pipeline_states` + `translation_jobs` 通用进度）。

### 2.2 非目标（YAGNI，留待后续独立阶段）
- **本次不改造前端双栏翻页书本 UI**：前端 `ReaderPage.vue` 的 CSS Multi-column 翻页、点击段落弹原文气泡、脚注浮窗留到下一阶段实现（本次后端把图片尺寸、版式、段落锚点与脚注数据全部准备就绪）。
- **本次不实现全新 EPUB 3 打包导出接口**：干净 EPUB 3.2 模板导出器留待后续阶段基于 `ChapterDocument + ChapterTranslationOutput` 实现。
- **本次不编写 `N:M` 自由合段流水线**：协议层与存储层一步到位支持 `spans`，但现阶段流水线实现（`bootstrap_qa` 适配及后续第 2 条仿 LinguaGacha 流水线）均只走 `1:1` 模式。
- **不做漫画/插画内嵌文字 OCR 翻译**：插画作为静态图片资源原样保留与展示。

---

## 3. 整体数据流架构

```text
[原始 .epub]
    │  1. storage.rs 原文件落盘保留
    ▼
[EPUB Purifier (common::parser)]
    ├── OPF/TOC/Spine 联合切章 + 自动语种探测 (JaProfile / EnProfile / Generic)
    ├── 容错 HTML5 DOM 遍历 (scraper / html5ever) + 静态图片解包探测宽高 (image_dim)
    ▼
[Canonical Block IR: ChapterDocument JSON] ──(有效图片落盘)──▶ <upload_dir>/assets/<novel_id>/*
    │  写入 chapters.{chapter_kind, source_doc_json, source_text, normalized_text}
    ▼
[Pipeline Input Projection (translate::contract)]
    │  仅对 chapter_kind == "story" 投影出 ChapterTranslationInput (AnchorGroups + Footnotes)
    ▼
[TranslationPipeline::run]  ◀──(读写流水线私有中间态/断点/术语)──▶ [pipeline_states 表]
    │  提交 ChapterTranslationOutput (spans + translated_title + footnotes)
    ▼
[Framework Guard & Persister]
    ├── 1. 校验 span 不跨越非文本锚点、不重叠、覆盖完整
    ├── 2. 清洗译文微标签（仅允许闭合合法的 4 种白名单标签）
    └── 3. 事务落库 chapters.{translation_doc_json, translated_title, translation_text, translation_status}
```

---

## 4. 详细设计：EPUB 提纯管线与 Canonical Block IR

### 4.1 依赖选型（纯 Rust、零 C 绑定、离线缓存完备）
在 `server/crates/common/Cargo.toml` 引入：
- `scraper = "0.22"`（基于 `html5ever` 的容错 HTML5 DOM 解析器，免疫未闭合标签、老旧 HTML 实体及畸形 XHTML）
- `quick-xml = "0.41"`（极快且容错的 XML 事件解析器，用于精确解析 `META-INF/container.xml`、`content.opf` 与 `<guide>` / `<dc:language>`）
- 内置零外部依赖 `common::parser::image_dim::probe_image_dimensions`（仅读取 PNG / JPEG / GIF / WebP 文件头前几十字节获取 `width / height`，微秒级耗时，无需解码整张像素图）

### 4.2 章节切分与 `ChapterKind` 分类规则
沿用并改进 `TOC + Spine` 区间合并逻辑，**废除“字数 < 500 直接丢弃章节”的破坏性过滤**，改为对切出的每一章判定 `ChapterKind`：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChapterKind {
    /// 零正文（或仅含极短图注 <= 30 字）但至少包含 1 张 Illustration 块（如卷首口绘、人物彩页）
    Illustration,
    /// 非正文元信息页（OPF guide type="text" 之前的封面/目录页，或命中版权奥付特征的短页）
    Meta,
    /// 正文故事章节（含序章、正篇、幕间、后记）
    Story,
}
```

**判定优先级**：
1. 若章节内包含至少 1 个 `Block::Illustration`，且所有文本块总字符数 `<= 30` → `ChapterKind::Illustration`。
2. 若存在 OPF `<guide><reference type="text" .../></guide>` 正文起点，且该章起始 Spine 索引位于正文起点之前（且未命中第 1 条纯插画页）→ `ChapterKind::Meta`。
3. 若该章位于全书末尾 2 个 Spine 段内、总字符数 `< 800`，且文本命中版权页特征词（日文：`発行所` / `発行者` / `印刷所` / `奥付` / `ISBN`；英文：`All rights reserved` / `Published by` / `ISBN` / `Copyright ©`）→ `ChapterKind::Meta`。
4. 若整章既无插画、总有效字符数又为 `0`（纯空白占位 XHTML）→ 直接丢弃不入库。
5. 其余章节一律归为 `ChapterKind::Story`。

### 4.3 自动语种探测与方言钩子（`NormalizerProfile`）
解析开始时确定整书 `NormalizerProfile`（`Ja` / `En` / `Generic`）：
1. 优先读 OPF `<dc:language>`（`ja*` → `Ja`，`en*` → `En`）；
2. 若缺失或标注错误（偶见盗版/自制书标成 `und` 或 `zh`），抽样前 3 个文本非空 Spine 页的前 500 个非空白字符：平假名/片假名占比 `>= 5%` → `Ja`；ASCII 拉丁字母占比 `>= 60%` → `En`；否则 `Generic`。

各钩子职责边界：
- **通用主干（所有 Profile 生效）**：
  - 忽略 `<head>`、`<script>`、`<style>`、`<nav epub:type="toc">` 与 `display: none` 节点；
  - **野生 `<br>` 伪分段归一**：当块级容器（`<div>` / `<body>` / `<p>`）内出现连续 2 个及以上 `<br>` 时，在单个 `<br>` 处拆分为独立 `Paragraph`，在连续 `>= 2` 个 `<br>` 处插入 `Block::SceneBreak { style: Blank }`；
  - 识别居中装饰行（整段去除空白后仅由 `*`、`＊`、`◇`、`◆`、`•`、`—`、`―`、`~`、`～`、`·` 等符号重复组成且长度 `<= 16`）以及 `<hr>`，统一提纯为 `Block::SceneBreak { style: Ornament }`；
  - `<blockquote>` 容器内的每个段落生成 `Block::Paragraph`，并分配同一个单调递增的 `quote_group: Some(u32)`；退出 `<blockquote>` 后重置为 `None`；
  - 脚注提取：识别 `<a epub:type="noteref" href="...">` 或 `class` 含 `noteref / footnote-ref` 的上标链接，将其在段落内归一化为 `<sup data-fn="fn1">[1]</sup>`，并将目标 `<aside epub:type="footnote">`（或对应 `id` 的脚注节点）正文提取进章级 `footnotes` 字典（同时从正文流中移除该 `<aside>` 避免重复变成普通段落）。
- **`JaProfile` 特化规则**：
  - 段首排版缩进清洗：剥离普通段落开头的单个硬编码全角空格 `\u{3000}`（统一交由前端阅读器 CSS 控制首行缩进）；
  - **`<ruby>` 三路智能分流**：
    1. **傍点着重**：若 `<rt>` 去空白后仅由着重号字符（`・`、`﹅`、`﹆`、`◦`、`•`、`●`）组成 → 转为 `<em>{base}</em>`；
    2. **常规假名注音**：若 `{base}` 含至少 1 个 CJK 汉字，且 `<rt>` 全部由平假名（或平假名 + 长音符 `ー`）组成 → 剥离 `<rt>` 与 `<rp>`，仅输出纯文本 `{base}`；
    3. **特殊双关注音（写作 A 读作 B）**：其余情况（如 `<rt>` 含片假名外来语 `<ruby>超電磁砲<rt>レールガン</rt></ruby>`、含拉丁字母、或 `{base}` 与 `<rt>` 均含汉字 `<ruby>宿敵<rt>とも</rt></ruby>`）→ 保留标准微标签 `<ruby>{base}<rt>{rt}</rt></ruby>`（自动丢弃 `<rp>` 括号标签）。
  - **外字（Gaiji）行内小图处理**：对嵌在行内文本流中的 `<img>`，若 `class` 含 `gaiji` 或通过 `probe_image_dimensions` 测得宽高均 `<= 64px`，不生成 `Illustration` 块：若存在非空 `alt` 则直接内联替换为 `alt` 文本，否则替换为 `□`（`U+25A1`）并记 `debug` 日志。
- **`EnProfile` 特化规则**：
  - **首字下沉（Drop-cap）缝合**：若段落首个子节点为 `<span class="dropcap...">W</span>` 后紧跟无空格文本 `HEN...`，无缝拼接为 `"WHEN..."`；若首子节点为带单字母 `alt="W"` 的装饰首字小图（宽高 `<= 128px` 或 `class*="dropcap"`）后紧跟大写/正文词尾，替换为 `alt` 字母并与后词无缝拼接；
  - 保留 `<i>` / `<em>` 为 `<em>...</em>`，保留 `<b>` / `<strong>` 为 `<strong>...</strong>`。

### 4.4 插画提取与版式判定
1. 同时识别 `<img src="...">` 与 `<svg ...><image xlink:href="..."/></svg>`（兼容 `href` 与 `xlink:href`）。
2. 将相对路径基于当前 Spine XHTML 所在目录规范化为 EPUB ZIP 内部路径，从 ZIP 读取字节并调用 `probe_image_dimensions` 获取 `(width, height)`。
3. **版式分类（`IllustrationLayout`）**：
   - `FullPage`：来自 `<svg><image>` 包裹、父容器含 `svg / fullpage / illustration / kuchie / cover` 语义类名、或该 Spine 页内无正文段落；
   - `Block`：其余独立成块的插图。
4. **纯函数返回与落盘解耦**：
   - `parse_epub(path: &Path) -> AppResult<ParseResult>` **本身不写磁盘**，而是在 `ParseResult.assets` 中返回去重后的 `Vec<ExtractedAsset>`（含规范化文件名如 `asset_0001.jpg`、MIME、宽高、原始字节）；
   - `api::novel::upload_novel` 将 `assets` 写入 `<upload_dir>/assets/<novel_id>/<asset_filename>`（删书时级联清理该目录）；
   - `crates/bench` 评测只关心文本，直接忽略 `ParseResult.assets`，不产生任何磁盘图片垃圾。

### 4.5 `ChapterDocument` 强类型 Schema（`common::doc_ir`）

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterDocument {
    pub schema_version: u32, // 固定为 1
    pub kind: ChapterKind,
    pub blocks: Vec<DocBlock>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub footnotes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DocBlock {
    Heading {
        idx: u32,
        level: u8,     // 1..=6
        text: String,  // 受控微标记字符串
    },
    Paragraph {
        idx: u32,
        text: String,  // 受控微标记字符串
        #[serde(default, skip_serializing_if = "Option::is_none")]
        quote_group: Option<u32>,
    },
    SceneBreak {
        idx: u32,
        style: SceneBreakStyle, // Blank | Ornament
    },
    Illustration {
        idx: u32,
        asset: String,          // 如 "asset_0001.jpg"
        width: Option<u32>,
        height: Option<u32>,
        layout: IllustrationLayout, // FullPage | Block
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
}
```

- **不变量 1（连续单调索引）**：`blocks` 数组中第 `k` 个元素的 `idx` 恒等于 `k as u32`（`0..blocks.len()`）。
- **不变量 2（受控行内微标记白名单）**：所有 `text` / `caption` / `footnotes` 值在入库时已将普通文本中的裸 `<`、`>`、`&` 转义（或仅保留合法闭合的 4 类白名单微标签）：
  1. `<em>...</em>`
  2. `<strong>...</strong>`
  3. `<ruby>...<rt>...</rt></ruby>`
  4. `<sup data-fn="<id>">...</sup>`
- **不变量 3（纯文本派生一致）**：`ChapterDocument::to_plain_text()` 按序提取 `Heading.text`、`Paragraph.text`、`Illustration.caption`（剥离微标签，其中 `<ruby>B<rt>R</rt></ruby>` 统一取基字 `B`，注音保留在 JSON IR 中），以 `\n` 连接写入 `chapters.source_text` 与 `normalized_text`。

---

## 5. 详细设计：多流水线输入/输出协议与数据库对接

### 5.1 数据库 Schema 变更（整合 `docs/database-design.md` Step 1）

通过 SQLite 启动幂等迁移（`server/crates/common/src/db`）完成以下无损增量变更：

1. **`chapters` 表新增 4 列**：
   ```sql
   ALTER TABLE chapters ADD COLUMN chapter_kind TEXT NOT NULL DEFAULT 'story';
   ALTER TABLE chapters ADD COLUMN translated_title TEXT;
   ALTER TABLE chapters ADD COLUMN source_doc_json TEXT NOT NULL DEFAULT '';
   ALTER TABLE chapters ADD COLUMN translation_doc_json TEXT NOT NULL DEFAULT '';
   ```
   - 上传入库时：
     - `chapter_kind == "story"` → `translation_status = "no_translate"`；
     - `chapter_kind == "illustration"` 或 `"meta"` → `translation_status = "skipped"`（不进入默认翻译队列）。
   - 存量旧库兜底：当读取老数据发现 `source_doc_json == ""` 时，调用 `ChapterDocument::from_legacy_plain_text(title, &normalized_text)` 按换行即时构造内存 `ChapterDocument`，保证老数据库（包括 `bench` 的 `from_db` 快照）100% 兼容。

2. **`translation_jobs` 表新增 4 列（解耦 `chapter_sections` 进度统计）**：
   ```sql
   ALTER TABLE translation_jobs ADD COLUMN pipeline_name TEXT NOT NULL DEFAULT 'bootstrap_qa';
   ALTER TABLE translation_jobs ADD COLUMN progress_total INTEGER NOT NULL DEFAULT 0;
   ALTER TABLE translation_jobs ADD COLUMN progress_done INTEGER NOT NULL DEFAULT 0;
   ALTER TABLE translation_jobs ADD COLUMN progress_unit TEXT NOT NULL DEFAULT 'block';
   ```
   - `api::task_man` 查询进度时：若 `progress_total > 0`，直接使用 `(progress_done, progress_total)`；若为存量老任务（`progress_total == 0`），回退查询 `chapter_sections`。

3. **新建 `pipeline_states` 表（隔离各流水线私有中间态）**：
   ```sql
   CREATE TABLE IF NOT EXISTS pipeline_states (
       id            INTEGER PRIMARY KEY AUTOINCREMENT,
       novel_id      TEXT    NOT NULL,
       pipeline_name TEXT    NOT NULL,
       scope_type    TEXT    NOT NULL, -- 'novel' | 'chapter' | 'job'
       scope_id      TEXT    NOT NULL,
       state_key     TEXT    NOT NULL,
       payload_json  TEXT    NOT NULL,
       updated_at    INTEGER NOT NULL DEFAULT (unixepoch()),
       UNIQUE (novel_id, pipeline_name, scope_type, scope_id, state_key)
   );
   CREATE INDEX IF NOT EXISTS idx_pipeline_states_novel
       ON pipeline_states(novel_id, pipeline_name, scope_type);
   ```
   - 在 `common` 提供 `PipelineStateStore`（`get_json<T>` / `put_json<T>` / `delete_by_novel`）；`api::novel::delete_novel` 同步清理 `pipeline_states` 与 `assets/<novel_id>/` 目录。
   - **上传解耦**：`api::novel::upload_novel` 上传时**不再预写 `chapter_sections`**，只写 `novels` + `chapters` + 解包图片。`bootstrap_qa` 所需的 `chapter_sections` 移至 `BootstrapQaPipeline::run` 入口处按需幂等初始化（若该章尚无 `chapter_sections`，直接从 `ChapterTranslationInput` 的可翻译块生成）。

### 5.2 流水线输入端协议：`ChapterTranslationInput`

框架在 `crates/translate/src/contract.rs`（或 `pipeline.rs` 子模块）提供标准投影函数 `ChapterTranslationInput::from_doc(chapter_id, chapter_idx, title, &ChapterDocument)`：

```rust
#[derive(Debug, Clone)]
pub struct ChapterTranslationInput {
    pub chapter_id: String,
    pub chapter_idx: usize,
    pub title: Option<String>,
    /// 按不可跨越的排版锚点切分好的连续文本块组
    pub anchor_groups: Vec<AnchorGroup>,
    /// 章内待翻译脚注 (fn_id -> source_text)
    pub footnotes: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct AnchorGroup {
    pub group_idx: u32,
    pub quote_group: Option<u32>,
    /// 组内块的 block_idx 严格连续递增，且同属一个逻辑容器
    pub blocks: Vec<TranslatableBlock>,
}

#[derive(Debug, Clone)]
pub struct TranslatableBlock {
    pub block_idx: u32,
    pub role: TranslatableRole, // Heading(u8) | Paragraph | IllustrationCaption
    pub text: String,           // 提纯后的微标记文本
}
```

**`AnchorGroup` 自动切分边界规则**：
- 遇到 `SceneBreak` 或无 `caption` 的 `Illustration`：结束当前 `AnchorGroup`（非文本块本身不进入 `blocks`）；
- 遇到 `Heading` 或带非空 `caption` 的 `Illustration`：**单独各自成 1 个只含自身的 `AnchorGroup`**（防止 `N:M` 流水线把标题或图注与正文段落合并！）；
- 遇到 `Paragraph`：若其 `quote_group` 与当前打开的 `Paragraph` 组一致，则追加进当前组；一旦 `quote_group` 变化（如从正文进入书信引用块，或从书信回到正文），立即新开一个 `AnchorGroup`。
- `1:1` 流水线可直接调用 `input.iter_blocks()` 扁平遍历全部 `TranslatableBlock`；未来的 `N:M` 流水线按 `input.anchor_groups` 逐组处理即可。

### 5.3 流水线输出端协议：`ChapterTranslationOutput`

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterTranslationOutput {
    pub schema_version: u32, // 固定为 1
    pub pipeline_name: String,
    pub translated_title: Option<String>,
    pub spans: Vec<TranslationSpan>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub footnotes: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationSpan {
    pub start_block: u32,
    pub end_block: u32,
    /// 该区间对应的 1..=M 段译文（受控微标记字符串）
    pub outputs: Vec<String>,
}
```

**`1:1` 快捷构造器**：
```rust
impl ChapterTranslationOutput {
    pub fn from_one_to_one(
        pipeline_name: impl Into<String>,
        translated_title: Option<String>,
        block_translations: BTreeMap<u32, String>,
        footnotes: BTreeMap<String, String>,
    ) -> Self {
        let spans = block_translations
            .into_iter()
            .map(|(idx, text)| TranslationSpan {
                start_block: idx,
                end_block: idx,
                outputs: vec![text],
            })
            .collect();
        Self {
            schema_version: 1,
            pipeline_name: pipeline_name.into(),
            translated_title,
            spans,
            footnotes,
        }
    }
}
```

### 5.4 框架守门校验与统一落库器：`persist_chapter_translation`

框架提供统一落库函数 `persist_chapter_translation(db, chapter_id, &source_doc, output, status)`，任何流水线通过它写回章节最终结果时自动执行：

1. **区间合法性硬校验**：
   - 每个 `span` 满足 `start_block <= end_block < source_doc.blocks.len()`；
   - `spans` 按 `start_block` 严格升序且互不重叠；
   - **禁止跨锚点校验**：每个 `span` 的 `start_block..=end_block` 必须完全落在同一个 `AnchorGroup` 的 `block_idx` 范围内（从根源杜绝跨插画、跨分节符、或把标题并入正文）。
2. **微标签白名单安全清洗（`sanitize_micro_markup`）**：
   - 解析每段译文中的标签：仅保留闭合合法的 `<em>`、`<strong>`、`<ruby><rt>`、`<sup data-fn="...">`；
   - 若大模型幻觉输出了未知标签（如 `<span>`、`<div>`）则剥离标签保留内部文字；若出现未闭合的裸 `<` 或残缺标签则自动转义为 `&lt;`，确保前端或未来 EPUB XML 渲染永不崩溃。
3. **纯文本同步派生与状态写入**：
   - 将 `source_doc` 与清洗后的 `output` 依序拼合，提取所有已译文本段落（剥离微标签，其中 `<ruby>B<rt>R</rt></ruby>` 统一取基字 `B` 以避免干扰 `bench` 字数比，同时在 `translation_doc_json` 完整保留 `<ruby>`）以 `\n\n` 连接写入 `chapters.translation_text`；
   - 若 `output.translated_title` 为 `None` 且首块为 `Heading { level: 1 | 2 }` 并已有对应译文，自动回填 `translated_title`；
   - 单事务更新 `chapters.{translation_doc_json, translated_title, translation_text, translation_status}`。

---

## 6. 存量模块衔接与 `crates/bench` 适配

1. **`bootstrap_qa` 无损接入新协议**：
   - 在 `BootstrapQaPipeline::run` 中，若目标章尚无 `chapter_sections`，从 `ChapterTranslationInput::iter_blocks()` 按 `1 个 TranslatableBlock = 1 条 chapter_section` 惰性初始化（原有的 `group_by_scalar(..., 1000)` 会自动把连续多个自然段打包成一个 ~1,000 字的 `Segment` 请求 LLM，无需改动 Agent Prompt 协议）；
   - 单章全部 section 完成后，除了原有的状态更新，统一组装 `ChapterTranslationOutput::from_one_to_one` 调用 `persist_chapter_translation` 落库（脚注如有则附带翻译或透传）。
2. **`crates/bench` 章节索引稳定性保护**：
   - 由于新解析器不再丢弃卷首 0 字口绘彩插章（`ChapterKind::Illustration`）与版权页（`ChapterKind::Meta`），`crates/bench` 的 `import_epub` 与 `load_reference_chapters` 在导入评测书籍时**显式过滤 `filter(|c| c.doc.kind == ChapterKind::Story)`**；
   - 这样 `cases/shoshimin.toml` 中的 `default_chapters = [0]` 与 `reference_chapter_offset` 仍精确指向第 1 个正文章节，不会因保留了口绘彩插页而发生章节偏移错位。
3. **静态图片读取路由预留（轻量后端支持）**：
   - 在 `api::novel` 新增只读静态资源接口 `GET /api/v1/novels/{novel_id}/assets/{asset_name}`（校验小说归属、校验 `asset_name` 无路径穿越 `..`、返回对应图片流与 `Cache-Control: private, max-age=31536000, immutable`），供后续前端阅读器随时接入插画展示。

---

## 7. 错误处理与测试策略

### 7.1 容错降级策略
- **单资源故障隔离**：EPUB 内某张图片缺失或文件头损坏无法读取宽高时，记 `tracing::warn!`，`width / height` 置为 `None`（若字节完全不可读则跳过该 `Illustration` 块），绝不阻塞整书上传。
- **断链脚注兜底**：正文出现了 `<a epub:type="noteref" href="#missing">`，但找不到目标脚注正文时，退化保留其纯文本（如 `[1]`），不生成悬空的 `<sup data-fn>`。
- **极端畸形 XHTML 兜底**：若某个非空 Spine 文件经 DOM 遍历提取出 `0` 个块但原始纯文本剥离标签后仍有 `> 20` 个可见字符，自动按换行兜底拆分为普通 `Paragraph` 块并记 `warn` 日志，确保永不漏字。

### 7.2 验证测试矩阵
1. **方言提纯单元测试（`common::parser`）**：
   - 日轻 `<svg><image>` 整页口绘 + 0 字章节判定为 `ChapterKind::Illustration`；
   - `<ruby>` 三路分流单测（平假名剥离、`・・` 转 `<em>`、片假名/汉字双关保留 `<ruby>`）；
   - 行内 `gaiji` 小图替换 `alt` 不拆断句子；
   - 英文 `<span class="dropcap">W</span>HEN` 首字下沉无缝拼接与 `<i>` 斜体保留；
   - 野生 `<div>` 内连续 `<br><br>` 自动拆段与生成 `SceneBreak`；
   - `<blockquote>` 多段合并 `quote_group` 及 `<aside epub:type="footnote">` 抽取。
2. **协议守门与微标签清洗单测（`translate::contract`）**：
   - `AnchorGroup` 在标题、插画、分节符、`quote_group` 切换处的边界切分；
   - 跨插画/跨锚点的非法 `TranslationSpan` 被 `persist_chapter_translation` 拦截报错；
   - `sanitize_micro_markup` 对未闭合标签、非法 HTML 标签的安全剥离与转义。
3. **真实书籍与 Bench 回归验证**：
   - 使用 `crates/bench/datasets/shoshimin-src.epub` 跑真实解析断言（章节数、正文首章对齐不变、无 `<rt>` 假名残留污染）；
   - `cd server && cargo test --offline --workspace` 全量单测通过且零编译告警。
