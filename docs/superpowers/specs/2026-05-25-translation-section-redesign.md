# Translation Section Redesign

日期: 2026-05-25

## 目标

本轮重构将翻译系统稳定在 `chapter -> section -> translation_segment` 这一层次上，并明确以下约束：

1. 后端掌控翻译粒度，运行时翻译只面向 `section` 或整章内的全部 `section`
2. 前端不再把原文字符偏移传给后端；重翻译接口只接受 `section_ids` 或 `chapter_id`
3. 用户仍可在译文区域框选，但前端需要先把选区扩展为覆盖到的 `section_id` 列表，再调用后端
4. glossary 更新不自动影响已有译文；未翻译 section 和手动重翻译 section 使用当下最新 glossary
5. L1 内存缓存可开关，早期部署可以直接关闭

这意味着：本轮不再支持“后端根据原文/译文字符坐标动态切分 section”的方案，section 边界在一次导入后保持稳定。

## 1. 数据模型

### 1.1 `chapter_sections` 表

```text
chapter_sections
├── id              TEXT PK        (s_{uuid})
├── chapter_id      TEXT FK→chapters_or_pages.id
├── novel_id        TEXT FK→novels.id
├── idx             INTEGER        章节内排序，0-based
├── source_text_scalar_start    INTEGER        章节 source_text 中的起始 Unicode scalar 偏移
├── source_text_scalar_end      INTEGER        章节 source_text 中的结束 Unicode scalar 偏移
├── source_text     TEXT           该 section 的源文本
├── source_text_scalar_count     INTEGER        source_text 的 Unicode scalar 数
├── status          TEXT           "active" | "replaced"
├── created_at      INTEGER
```

约束：

- `source_text_scalar_start` / `source_text_scalar_end` / `source_text_scalar_count` 统一使用 Rust `char` 语义，也就是 Unicode scalar value 计数
- 不再保留 `parent_id`
- 本轮不依赖 section 分裂链路，因此 active section 集合就是当前唯一有效的翻译边界

索引：

- `(chapter_id, idx)`
- `(novel_id)`

### 1.2 `translation_segments` 表

删除字段：

- `chapter_or_page_id`
- `range_start`
- `range_end`

保留/新增字段：

- `section_id TEXT FK→chapter_sections.id`

### 1.3 `translation_jobs` 表

任务只保留真正仍有语义的字段：

- `start_idx`
- `end_idx`
- `status`
- `progress`
- `retry_count`
- `max_retries`
- `error_message`

不再保留：

- `batch_chars`
- `concurrency`

### 1.4 cache_key 计算

参与 cache key 的维度：

- `section_id`
- `source_text_hash`
- `prompt_version`
- `direction`

仅作为元数据记录：

- `model_provider`
- `model_name`
- `glossary_version`

设计约束：

- glossary 更新不触发全量缓存失效
- model/provider 变更不主动触发全量缓存失效
- `retranslate` 必须强制绕过缓存读取，直接请求模型并覆盖写回

## 2. 翻译粒度与交互

### 2.1 初始 section 切分

小说导入后，每个章节按句子边界切成多个 section。

规则：

1. 以配置的 `section_split_target_scalar_count` 作为目标大小
2. 仅在句末标点处切分，避免截断句子
3. 所有偏移量与计数都按 Rust `char` 计算
4. 前后端展示 section 内容时，都按同一字符单位切片

### 2.2 手动重翻译

手动重翻译只允许两种目标：

1. 若干 `section_ids`
2. 某一 `chapter_id` 下的全部 active sections

不再支持：

- `section_id + selection_start + selection_end`
- 原文坐标驱动的后端 section 分裂
- 跨章节字符范围重翻译

### 2.3 前端译文框选

前端仍然允许用户在译文区域框选文本，但这只是一个交互入口，不再是后端协议的一部分。

流程：

1. 用户在译文区框选
2. 前端找到与该 DOM Range 相交的 `.section-block[data-section-id]`
3. 前端按页面顺序收集 `section_id` 列表
4. 前端调用 `POST /translation/retranslate`，请求体只发送 `section_ids`
5. 后端校验这些 section 是否属于该小说且仍是 active
6. 后端失效这些 section 的缓存并创建异步重翻译任务

这样做的效果是：

- 用户依然感知为“框选一段译文然后重翻”
- 后端始终只处理稳定的 section 集合
- 不存在“重翻后 section 再次变小”的隐式行为

### 2.4 关于影响范围

当前设计下，用户框选译文并重翻时，实际影响范围始终是“被框选命中的整个 section 集合”。

这有两个直接结果：

1. 不会出现字符级下标漂移问题，因为后端不再持久化字符级选区
2. 重翻影响范围由 section 大小决定，而不是由框选文本长度决定

如果后续要进一步减小影响范围，应通过以下方式处理，而不是在重翻时动态切分：

1. 调整导入时的 `section_split_target_scalar_count`
2. 单独设计“section 细化 / 重新切分”流程

本轮不实现“重翻后自动把 section 变小”。

## 3. 翻译流程

### 3.1 新小说导入

```text
用户上传 EPUB
  → 解析为章节
  → 每章按句子边界切成多个 section
  → chapter_sections 入库
  → 自动创建预翻译任务：仅第 1 章
```

### 3.2 用户打开小说阅读

```text
用户打开第 K 章
  → 前端请求 GET /novels/{novel_id}/chapters/{chapter_id}/sections
  → 返回所有 section 及翻译状态
  → ready section 直接显示译文
  → translating / none section 显示占位状态
  → 前端轮询 POST /translation/sections/status
  → 全部 ready 后停止轮询
```

### 3.3 Glossary 更新

```text
用户修改 glossary
  → 后端只更新 glossary 数据
  → 不自动失效现有缓存
  → 不自动触发重翻译

用户后续主动重翻译 section/chapter
  → 强制绕过缓存读取
  → 使用最新 glossary 重新生成译文

尚未翻译过的 section
  → 首次翻译时自然使用最新 glossary
```

### 3.4 重翻译任务执行

```text
前端发起重翻译
  → 请求体为 { novel_id, section_ids } 或 { novel_id, chapter_id }
  → 后端解析受影响的 active section 集合
  → 对这些 section 做缓存失效
  → 创建异步翻译任务
  → worker 只翻译这批 section，不扫描无关 section
  → 前端轮询 section 状态并更新译文
```

## 4. API 设计

### 4.1 `GET /api/v1/novels/{novel_id}/chapters/{chapter_id}/sections`

返回章节下所有 section 及翻译状态。

```json
{
  "code": 0,
  "data": {
    "chapter_id": "cp_xxx",
    "sections": [
      { "id": "s_001", "idx": 0, "source_text_scalar_count": 380, "translation_status": "ready" },
      { "id": "s_002", "idx": 1, "source_text_scalar_count": 420, "translation_status": "translating" },
      { "id": "s_003", "idx": 2, "source_text_scalar_count": 350, "translation_status": "none" }
    ]
  }
}
```

### 4.2 `POST /api/v1/translation/sections/status`

批量查询 section 翻译状态。

```json
{ "section_ids": ["s_001", "s_002", "s_003"] }
```

### 4.3 `GET /api/v1/translation/stale-sections?novel_id=xxx`

返回 glossary 版本落后的 section 列表，供用户决定是否手动重翻译。

### 4.4 `POST /api/v1/translation/retranslate`

统一入口，只保留两种模式：

```json
// 模式 A：按 section 列表重翻
{
  "novel_id": "n_xxx",
  "section_ids": ["s_002", "s_003"]
}

// 模式 B：按整章重翻
{
  "novel_id": "n_xxx",
  "chapter_id": "cp_xxx"
}

// Response
{
  "code": 0,
  "data": {
    "affected_section_ids": ["s_002", "s_003"],
    "job_id": "tj_xxx"
  }
}
```

服务端约束：

- `section_ids` 与 `chapter_id` 二选一
- `section_ids` 需要去重、去空白，并校验都属于该小说的 active sections
- `chapter_id` 模式下，服务端会展开为该章节全部 active sections
- 重翻译永远强制刷新，不读取已有缓存
- 仅影响请求命中的 section

### 4.5 删除的旧语义

以下语义已经废弃：

- `selection_start`
- `selection_end`
- 基于原文字符坐标的 `retranslate`
- `POST /api/v1/translation/instant`

## 5. 缓存可配置化

当前后端通过 `backend-config.toml` 控制 L1 缓存：

```toml
cache_l1_enabled = true
cache_l1_capacity = 2000
cache_l1_ttl_seconds = 86400
```

行为：

- `cache_l1_enabled = false`：跳过内存缓存，仅依赖数据库缓存层
- `cache_l1_enabled = true`：启用 L1 + 持久层缓存

这满足早期部署时“可直接关闭缓存”的要求。

## 6. 落地与迁移

### 6.1 数据迁移

本轮需要的数据库迁移：

1. `chapter_sections` 表建表
2. `translation_segments` 切换到 `section_id`
3. 删除 `chapter_sections.parent_id`
4. 删除 `translation_jobs.batch_chars`
5. 删除 `translation_jobs.concurrency`

### 6.2 直接切换

本项目直接重构切换，不做灰度兼容。

上线顺序：

1. migration + entities
2. 后端 section/chapter 重翻语义
3. worker 仅执行目标 section 集合
4. 前端框选改为 section 列表扩展
5. 删除旧的坐标式重翻逻辑

## 7. 非目标

本轮明确不做：

1. 重翻译时动态切分 section
2. 基于原文坐标的跨章节选区重翻
3. glossary 更新后的自动重翻
4. section 自动细化或自动收缩

如果后续确实需要更细粒度的局部重翻，应单独设计“section refine”能力，而不是重新引入字符坐标式协议。
