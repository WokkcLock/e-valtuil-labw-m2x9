# Translation Section Redesign

日期: 2026-05-25

## 目标

重构翻译系统，引入 section（小节）作为章节与翻译之间的中间实体，实现：

1. 后端掌控翻译粒度，前端无需传递字符偏移量
2. 用户可灵活选择重翻译粒度（整本 / 章节 / 小节 / 选区）
3. Glossary 更新不自动触发重翻译，由用户决定
4. L1 内存缓存可配置开关，适配低内存服务器

## 1. 数据模型

### 1.1 新增 `sections` 表

```
sections
├── id              TEXT PK        (s_{uuid})
├── chapter_id      TEXT FK→chapters_or_pages.id
├── novel_id        TEXT FK→novels.id
├── idx             INTEGER        章节内排序，0-based
├── source_start    INTEGER        章节 source_text 中的起始偏移（UTF-8 字节偏移）
├── source_end      INTEGER        章节 source_text 中的结束偏移（UTF-8 字节偏移）
├── source_text     TEXT           该小节的源文本
├── char_count      INTEGER
├── parent_id       TEXT nullable  空=原始小节，非空=由分裂产生
├── status          TEXT           "active" | "replaced"
├── created_at      INTEGER
```

索引：`(chapter_id, idx)`、`(novel_id)`、`(parent_id)`

### 1.2 改造 `translation_segments` 表

删除字段：`chapter_or_page_id`、`range_start`、`range_end`

新增字段：`section_id TEXT FK→sections.id`

### 1.3 cache_key 计算

参与 cache_key hash 的维度（决定是否需要重翻译）：

- section_id
- source_text_hash
- prompt_version
- direction

仅作为元数据存储（记录翻译时使用的参数）：

- model_provider
- model_name
- glossary_version

设计约束：

- glossary 更新不触发全量缓存失效，不触发自动重翻译
- model/provider 变更不触发缓存失效（优先命中率与资源稳定）
- `retranslate` 请求必须**强制绕过缓存读取**（不执行 `cache.get`），直接调用模型后覆盖写回，确保手动重翻译一定使用当下 glossary

### 1.4 Section 分裂规则

当用户通过选区触发重翻译时，与选区重叠的 active section 会被分裂。

**单节分裂**（选区在 section M 内部）：

```
M → 标记 replaced
M_left:   idx 不变，source_start ~ selection_start    → 重新翻译
M_mid:    idx+1，selection_start ~ selection_end       → 重新翻译
M_right:  idx+2，selection_end ~ source_end            → 重新翻译
后续 section 的 idx 顺延
```

**跨节分裂**（选区跨越 section M1 和 M2）：

```
M1 → replaced, M2 → replaced
M1_left:  M1.source_start ~ selection_start            → 重新翻译
M_mid:    selection_start ~ selection_end               → 重新翻译（一次 API 调用）
M2_right: selection_end ~ M2.source_end                → 重新翻译
M1 和 M2 之间完整的 section 也全部重新翻译
```

**跨章节分裂**：逻辑相同，后端找到所有受影响的章节和 section，统一处理。

所有分裂产生的碎片全部重新翻译，不继承旧译文（翻译文本无法按字符位置切片）。

### 1.5 分裂事务与并发规则

- 一次 `retranslate`（无论 section_id 还是选区模式）在**单个数据库事务**内完成：
  1. 锁定受影响章节的 active sections（按 chapter_id + idx 有序读取）
  2. 标记旧 section 为 `replaced`
  3. 插入新 section（含顺序 idx）
  4. 提交事务后再进入异步翻译阶段
- 同一章节同一时间只允许一个“分裂写入”事务；并发请求返回 `409 section_split_conflict`
- 任务幂等键：`(novel_id, section_id)` 或 `(novel_id, chapter_id, selection_start, selection_end)`，queued/running 去重

## 2. 翻译流程

### 2.1 新小说导入

```
用户上传 EPUB
  → 解析为章节（现有逻辑不变）
  → 每个章节按句子边界拆成若干 section（可配置大小，不截断句子）
  → sections 入库
  → 自动创建翻译任务：仅第 1 章
  → 停止，不继续往后翻译
```

### 2.2 用户打开小说阅读

```
用户打开第 K 章
  → 前端请求 GET /chapters/{id}/sections
  → 返回所有 section 及翻译状态（ready / translating / none）
  → ready 的 section 前端直接显示译文
  → translating / none 的 section 显示翻译中的视觉效果
  → 前端轮询 POST /translation/sections/status 获取最新状态和译文
  → 全部就绪后停止轮询

后端检测用户阅读第 K 章
  → 触发点：PUT /novels/{novel_id}/progress 写入成功后异步触发
  → 创建预翻译任务：第 K+1 到 K+N 章（固定窗口，N 可配置）
  → 已有翻译的章节跳过
  → 已有 queued/running job 不重复创建
  → 用户翻到 K+1 章时窗口滑动到 K+2 ~ K+N+1
```

### 2.3 Glossary 更新

```
用户修改/新增 glossary 条目
  → 后端只更新 glossary 数据，不触发任何重翻译
  → 不做缓存失效（glossary_version 不参与 cache_key 计算）
  → 已有译文保持原样，不自动改写

用户在界面看到提示："术语表已更新"
  → 可通过 stale-sections 接口查看哪些 section 使用旧术语表翻译
  → 用户自选粒度重翻译：整本 / 若干章节 / 若干小节
  → 重翻译时强制绕过缓存读取，自动使用最新 glossary
  → 尚未翻译过的 section 在首次翻译时自然使用最新 glossary
```

### 2.4 选区重翻译

```
用户在阅读界面选中文字，点"重新翻译"
  → 前端发送：{ novel_id, chapter_id, selection_start, selection_end }
  → 后端计算受影响的 active sections
  → 后端返回：{ affected_section_ids: [...], job_id: "..." }
  → 前端对 affected sections 显示"重新翻译中"效果
  → 后端异步执行：分裂 + 翻译所有碎片（强制绕过缓存读取）
  → 前端轮询 section 状态，逐步更新译文

跨 section / 跨章节选区：
  → 不限制选区范围，后端正常处理
  → 前端显示软提示："选区跨越了 N 个小节，相关内容将一起重新翻译"
  → 提示可关闭，关闭后本次会话内不再重复

快捷操作（无选区）：
  → 每个 section 旁提供"重新翻译"按钮
  → 前端发送 { section_id }
  → 后端直接重翻译该 section，不分裂（强制绕过缓存读取）
```

## 3. API 设计

### 3.1 新增接口

**GET /api/v1/novels/{novel_id}/chapters/{chapter_id}/sections**

返回章节下所有 section 及翻译状态。

```json
{
  "code": 0,
  "data": {
    "chapter_id": "cp_xxx",
    "sections": [
      { "id": "s_001", "idx": 0, "char_count": 380, "translation_status": "ready" },
      { "id": "s_002", "idx": 1, "char_count": 420, "translation_status": "translating" },
      { "id": "s_003", "idx": 2, "char_count": 350, "translation_status": "none" }
    ]
  }
}
```

**POST /api/v1/translation/sections/status**

批量查询 section 翻译状态，已就绪的一并返回译文。前端轮询用。

```json
// Request
{ "section_ids": ["s_001", "s_002", "s_003"] }

// Response
{
  "code": 0,
  "data": {
    "sections": [
      { "id": "s_001", "status": "ready", "translated_text": "译文..." },
      { "id": "s_002", "status": "translating" },
      { "id": "s_003", "status": "none" }
    ]
  }
}
```

**GET /api/v1/translation/chapter/{chapter_id}**

整章译文。所有 section 均 ready 时使用。任一 section 未 ready 返回错误码，前端切到小节模式。

```json
{
  "code": 0,
  "data": {
    "translated_text": "完整译文...",
    "sections": [
      { "id": "s_001", "translated_text": "第一段..." },
      { "id": "s_002", "translated_text": "第二段..." }
    ]
  }
}
```

**GET /api/v1/translation/stale-sections?novel_id=xxx**

返回 glossary_version 低于当前版本的 section 列表，供用户决定是否重翻译。

```json
{
  "code": 0,
  "data": {
    "current_glossary_version": 7,
    "stale_sections": [
      { "section_id": "s_001", "chapter_idx": 0, "glossary_version": 5 },
      { "section_id": "s_004", "chapter_idx": 1, "glossary_version": 5 }
    ]
  }
}
```

### 3.2 改造接口

**POST /api/v1/translation/prefetch**

```json
// Request（改为基于当前阅读位置）
{ "novel_id": "n_xxx", "current_chapter_idx": 3 }
```

**POST /api/v1/translation/retranslate**

统一入口，支持两种模式：

```json
// 模式 A：小节快捷按钮
{ "novel_id": "n_xxx", "section_id": "s_002" }

// 模式 B：文本选区
{
  "novel_id": "n_xxx",
  "chapter_id": "cp_xxx",
  "selection_start": 600,
  "selection_end": 850
}

// Response（统一）
{
  "code": 0,
  "data": {
    "affected_section_ids": ["s_002", "s_003"],
    "job_id": "tj_xxx"
  }
}
```

行为约束（服务端）：

- `retranslate` 永远强制刷新：跳过缓存读取，直接调用模型，写回最新结果
- 仅影响请求涉及的 section；不做 novel/chapter 级连带失效

**Glossary CRUD**（POST/PUT/DELETE /api/v1/translation/glossary）

去掉自动缓存失效逻辑。glossary 操作只更新数据，不影响已有翻译。

### 3.3 删除接口

**POST /api/v1/translation/instant** — 被 section 机制替代，前端不再直接传 source_text。

### 3.4 保留接口

| 接口 | 说明 |
|------|------|
| GET /api/v1/translation/jobs/{id} | Job 状态查询，不变 |
| GET /api/v1/translation/glossary | 列出术语表，不变 |

## 4. 缓存可配置化

### 4.1 环境变量

```env
# L1 内存缓存开关（默认 true）
TRANSLATION_CACHE_ENABLED=true

# 缓存容量，条目数（默认 2000）
TRANSLATION_CACHE_CAPACITY=2000

# 缓存 TTL，秒（默认 86400）
TRANSLATION_CACHE_TTL=86400
```

### 4.2 实现方式

TranslationCache 结构体：

```rust
pub struct TranslationCache {
    l1: Option<Cache<String, String>>,  // None = 禁用内存缓存
    db: DatabaseConnection,
}
```

- `cache_enabled = false`：get() 跳过 L1 只查数据库，put() 只写数据库
- `cache_enabled = true`：正常 L1 + L2 两级缓存

## 5. Section 拆分算法

### 5.1 初始拆分（导入时）

按配置的目标大小（如 1200 字符）在句子边界处切割：

1. 按句子结束符（。！？!?.）分割文本为句子列表
2. 逐句累加字符数，接近目标大小时在该句后切割
3. 最后一个句子无论如何都归入当前 section
4. 每个生成的 section 记录 source_start、source_end、source_text

### 5.2 最小粒度

用户选区重翻译的最小粒度为**一个完整句子**，且至少 **20 字符**（可配置）。不满足最小粒度的选区前端提示用户扩大选择范围。

### 5.3 偏移合法性校验

- `selection_start/end` 使用 UTF-8 字节偏移
- 后端校验必须落在合法 UTF-8 边界上；不合法返回 `400 invalid_selection_boundary`
- `0 <= selection_start < selection_end <= chapter.source_text.len_bytes`

## 6. 落地与迁移（直接切换）

### 6.1 需要新增的 migration

- `sections` 表建表
- `translation_segments` 表：移除 chapter_or_page_id / range_start / range_end，新增 section_id 列
- `translation_segments` 表 cache_key 列数据需要根据新规则重新计算

SQLite 落地方式（避免直接 DROP COLUMN）：

1. 创建 `translation_segments_v2`
2. 从旧表回填可迁移数据（按 section 映射）
3. 校验行数与关键字段
4. 原子重命名：旧表改名 `_bak`，`_v2` 改名正式表
5. 创建新索引并清理 `_bak`

### 6.2 不受影响模块

- EPUB 解析器：只负责提取章节，拆 section 是后续步骤
- Auth 模块：完全无关
- Reader 进度追踪：不变
- Storage 文件管理：不变

### 6.3 实施策略

- 本项目采用**直接重构切换**，不做灰度兼容
- 上线顺序：
  1. DB migration + entities
  2. section API + retranslate 新语义
  3. reader/translation 前端改造
  4. 删除 `POST /translation/instant` 与旧 segment 路径代码
