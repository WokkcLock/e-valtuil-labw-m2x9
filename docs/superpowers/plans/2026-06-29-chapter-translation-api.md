# 章节译文接口 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 改造 reader 的 `get_chapter` / `get_toc` 两个接口，让前端能拉取章节译文并在 TOC 判断章节可点性。

**Architecture:** 纯 DTO 字段调整 + handler 选不同列。premium pipeline 已把整章拼接译文维护进 `chapters.translation_text`、状态维护进 `chapters.translation_status`，API 层零拼接、零新逻辑，直接透传。OpenAPI schema 由 `#[derive(ToSchema)]` 自动跟随 models，`openapi.rs` 无需改动。

**Tech Stack:** Rust, Axum 0.8, Sea-ORM, utoipa 5。

**测试策略说明：** 本项目 handler 层无测试基础设施（现有测试集中在 splitter/worker/premium 等纯逻辑模块，见 `cargo test`）。本次为 DTO 字段搬运，无分支逻辑，按项目现有模式用 **`cargo build` 编译 + `cargo test` 确保不破坏现有测试 + 手动 curl 冒烟** 验证，不为单个字段调整引入 handler 集成测试设施（YAGNI）。

**状态常量（已查证 `src/contants/mod.rs`）：** `chapter_status::TRANSLATED = "translated"`、`TRANSLATING = "translating"`、`NO_TRANSLATE = "no_translate"`。前端可点判断：`translation_status == "translated"`。

---

## File Structure

| 文件 | 责任 | 本次改动 |
|------|------|---------|
| `server/src/modules/reader/models.rs` | reader 模块 DTO 定义 | `ChapterResponse` 去 source_text/scalar_count、加 translation_text；`TocItem` 加 translation_status |
| `server/src/modules/reader/handlers.rs` | get_chapter / get_toc handler | get_chapter 选 translation_text；get_toc 带出 translation_status |

`openapi.rs` **不改**：schemas 引用 `reader::models::{ChapterResponse, TocItem}`，`ToSchema` 自动随字段更新。

---

## Task 1: ChapterResponse 改造（返回译文）

**Files:**
- Modify: `server/src/modules/reader/models.rs:17-25`（ChapterResponse）
- Modify: `server/src/modules/reader/handlers.rs:64-95`（get_chapter）

- [ ] **Step 1: 改 ChapterResponse 字段**

`server/src/modules/reader/models.rs`，把 ChapterResponse 替换为：

```rust
#[derive(Debug, Serialize, ToSchema)]
pub struct ChapterResponse {
    pub id: String,
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub translation_text: String,
    pub total_chapters: i64,
}
```

（移除 `source_text`、`source_text_scalar_count`，新增 `translation_text`）

- [ ] **Step 2: 改 get_chapter handler 选译文**

`server/src/modules/reader/handlers.rs` 的 `get_chapter`，删除这一行（不再使用）：

```rust
    let chapter_scalar_count = chapter.source_text_scalar_count;
```

把构造 ChapterResponse 的返回块：

```rust
    Ok(ApiResponse::success_with(ChapterResponse {
        id: chapter.id,
        chapter_idx: chapter.chapter_idx,
        title: chapter.title,
        source_text: chapter.source_text,
        source_text_scalar_count: chapter_scalar_count,
        total_chapters: total,
    }))
```

替换为：

```rust
    Ok(ApiResponse::success_with(ChapterResponse {
        id: chapter.id,
        chapter_idx: chapter.chapter_idx,
        title: chapter.title,
        translation_text: chapter.translation_text,
        total_chapters: total,
    }))
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功（可能有预先存在的 dead-code warning，忽略）

- [ ] **Step 4: 确保现有测试不破坏**

Run: `cd server && cargo test`
Expected: 全部测试通过（与改动前一致）

- [ ] **Step 5: Commit**

```bash
cd server && git add src/modules/reader/models.rs src/modules/reader/handlers.rs
git commit -m "feat(reader): get_chapter 返回整章译文 translation_text 替换 source_text"
```

---

## Task 2: TocItem 改造（加翻译状态）

**Files:**
- Modify: `server/src/modules/reader/models.rs:4-9`（TocItem）
- Modify: `server/src/modules/reader/handlers.rs:25-50`（get_toc）

- [ ] **Step 1: 改 TocItem 加字段**

`server/src/modules/reader/models.rs`，把 TocItem 替换为：

```rust
#[derive(Debug, Serialize, ToSchema)]
pub struct TocItem {
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub source_text_scalar_count: i64,
    pub translation_status: String,
}
```

- [ ] **Step 2: 改 get_toc handler 带出状态**

`server/src/modules/reader/handlers.rs` 的 `get_toc`，把构造 items 的闭包：

```rust
    let items: Vec<TocItem> = chapters
        .into_iter()
        .map(|c| TocItem {
            chapter_idx: c.chapter_idx,
            title: c.title,
            source_text_scalar_count: c.source_text_scalar_count,
        })
        .collect();
```

替换为：

```rust
    let items: Vec<TocItem> = chapters
        .into_iter()
        .map(|c| TocItem {
            chapter_idx: c.chapter_idx,
            title: c.title,
            source_text_scalar_count: c.source_text_scalar_count,
            translation_status: c.translation_status,
        })
        .collect();
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 4: 确保现有测试不破坏**

Run: `cd server && cargo test`
Expected: 全部测试通过

- [ ] **Step 5: Commit**

```bash
cd server && git add src/modules/reader/models.rs src/modules/reader/handlers.rs
git commit -m "feat(reader): get_toc 返回 translation_status 供前端判断章节可点性"
```

---

## Task 3: 端到端冒烟验证

**Files:** 无（仅运行验证）

- [ ] **Step 1: 启动服务**

Run: `cd server && cargo run`
Expected: 服务监听 8080，无启动错误（需要 `backend-config.toml`）

- [ ] **Step 2: OpenAPI schema 检查**

访问 `http://localhost:8080/api-docs/openapi.json`，确认：
- `ChapterResponse` 含 `translation_text`，**不含** `source_text` / `source_text_scalar_count`
- `TocItem` 含 `translation_status`

（也可在 `http://localhost:8080/api-docs` Scalar UI「阅读」分组点开两个接口看 schema）

- [ ] **Step 3: toc 接口冒烟**

带登录 cookie 调用：
```bash
curl -b cookie.txt http://localhost:8080/api/v1/novels/{novel_id}/toc
```
Expected: `items[].translation_status` 存在，值为 `"translated"` / `"translating"` / `"no_translate"` 之一

- [ ] **Step 4: chapter 接口冒烟**

```bash
curl -b cookie.txt "http://localhost:8080/api/v1/novels/{novel_id}/chapters?chapter_idx=0"
```
Expected: 返回 `translation_text` 字段（已翻译章节有内容，未翻译为空串），**无** `source_text` 字段

---

## Self-Review

**Spec 覆盖：**
- ✅ get_chapter 返回 translation_text（Task 1）
- ✅ get_chapter 移除 source_text/scalar_count（Task 1）
- ✅ get_chapter 无 translation_status / translated_title（Task 1 字段定义符合）
- ✅ TocItem 加 translation_status（Task 2）
- ✅ toc 保留 title 原文显示（Task 2 未动 title）
- ✅ openapi 自动同步（无需 task，ToSchema derive）

**类型一致：** ChapterResponse / TocItem 在 Task 1/2 models 定义与 handler 构造点字段完全一致（id/chapter_idx/title/translation_text/total_chapters；chapter_idx/title/source_text_scalar_count/translation_status）。

**无占位符：** 所有 step 含完整代码块。
