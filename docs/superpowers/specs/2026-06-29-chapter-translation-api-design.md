# 章节译文接口设计

> 日期：2026-06-29
> 状态：待实现

## Context（背景与动机）

`feat/premium-only` 分支服务化改造后，后端只剩任务管理接口（task_man：start/detail/list/cancel/delete），**没有任何接口供前端获取译文**。前端 `web/src/api/translation.ts` 调用的旧接口（`/translation/chapter/{id}`、`/translation/sections/status` 等）已从后端移除，译文彻底断粮。

premium pipeline 实际上已把整章译文维护进 `chapters.translation_text`（章末由 `orchestrator.rs::finalize_chapter_status` 拼接 sections 译文 + 汇总状态），但 API 层没有暴露。需要改造现有 reader 接口把译文给前端。

**目标**：让前端能拉取章节译文、并在 TOC 判断哪些章节已翻译可点。

## 数据现状（已查证）

`chapters` 表字段：`id, novel_id, chapter_idx, title, source_text, normalized_text, source_text_scalar_count, summary, translation_text, translation_status, created_at`。

- **无 `translated_title` 字段**（premium 不翻标题，migration `20260627000001` 已 DROP）
- `translation_text`：整章拼接译文（premium pipeline 维护）
- `translation_status`：章级翻译状态字符串（如 `chapter_status::TRANSLATED`）

## 设计

### 改造一：`GET /api/v1/novels/{novel_id}/chapters`

**语义变更**：返回**译文**而非原文。

`ChapterResponse`（最小字段）：
```rust
pub struct ChapterResponse {
    pub id: String,
    pub chapter_idx: i64,
    pub title: Option<String>,        // 原文标题（premium 不翻标题）
    pub translation_text: String,     // 整章拼接译文（替换原 source_text）
    pub total_chapters: i64,
}
```

**移除**：`source_text`、`source_text_scalar_count`。
**不返回**：`translated_title`（无此字段）、`translation_status`（前端进章节前已从 TOC 知道可点性，章内不需要状态，保持最小）。

未翻译完成的章节：直接透传当前 `translation_text`（可能为空或部分），前端由 TOC 的状态决定是否进入；章内不额外标记状态。

### 改造二：`GET /api/v1/novels/{novel_id}/toc`

`TocItem` 新增 `translation_status`：
```rust
pub struct TocItem {
    pub chapter_idx: i64,
    pub title: Option<String>,                  // 原文标题（暂时显示原文）
    pub source_text_scalar_count: i64,
    pub translation_status: String,             // 新增：前端判断该章是否可点
}
```

前端逻辑：`translation_status == "translated"` 的章节才可点击进入译文。

## 影响文件

| 文件 | 改动 |
|------|------|
| `server/src/modules/reader/handlers.rs` | `get_chapter` 选 `translation_text` 而非 `source_text`；`get_toc` 带出 `translation_status` |
| `server/src/modules/reader/models.rs` | `ChapterResponse` 字段调整（去 source_text/scalar_count，加 translation_text）；`TocItem` 加 `translation_status` |
| `server/src/openapi.rs` | 同步 `ChapterResponse` / `TocItem` 两个 schema（无需新增 path） |

注：`get_chapter` / `get_toc` 的 `#[utoipa::path]` 注解 path 不变，tag 仍为「阅读」。

## 验证

1. `cd server && cargo build` 零错误
2. 启动服务，访问 `/api-docs` 确认「阅读」分组下两个接口 schema 更新
3. 接口冒烟（需登录 cookie）：
   - `GET /api/v1/novels/{id}/toc` → items 含 `translation_status`
   - `GET /api/v1/novels/{id}/chapters?chapter_idx=0` → 返回 `translation_text`（无 `source_text`）

## 不做（YAGNI）

- 不新增独立译文接口（改造现有 get_chapter 即可）
- 不返回 section 级译文明细（后续 section 级需求出现时再加新接口）
- 不重新搭建 SSE 推送基础设施（已被 premium-only 移除；当前用 task_man `detail` 轮询进度即可）
- 不翻译章节标题（premium 不翻标题，TOC 显示原文 title）
