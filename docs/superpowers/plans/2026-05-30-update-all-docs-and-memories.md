# 全面更新文档和记忆文件 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 项目经历了表重命名（chapters_or_pages→chapters, sections→chapter_sections）、字段重命名（char_count→source_text_scalar_count, source_start/end→source_text_scalar_start/end, chapter_or_page_idx→chapter_idx, offset_in_segment→scroll_y）、novels.format 收窄为 epub-only 等重构，需要全面更新 CLAUDE.md、docs/、memory 中的过时引用。

**Architecture:** 逐一比对每个文件中对旧表名/字段名的引用，根据当前实体代码（entities/*.rs）和最新 migration 确认正确值后更新。

**Tech Stack:** Markdown 文件编辑，无需编译。

---

## 变更清单

以下是需要修正的具体差异（来自 entities/*.rs 对比现有文档）：

| 旧值 | 新值 | 来源 |
|------|------|------|
| `chapters_or_pages` (表名/实体名) | `chapters` | entities/chapters.rs + migration 30000002 |
| `sections` (表名/实体名) | `chapter_sections` | entities/chapter_sections.rs + migration 30000001 |
| `char_count` (字段) | `source_text_scalar_count` | entities/chapters.rs + entities/chapter_sections.rs |
| `source_start` / `source_end` | `source_text_scalar_start` / `source_text_scalar_end` | entities/chapter_sections.rs |
| `chapter_or_page_idx` | `chapter_idx` | entities/reading_progress.rs |
| `offset_in_segment` | `scroll_y` | entities/reading_progress.rs |
| `format CHECK(epub,pdf)` | `format CHECK(epub)` | migration 30000002 收窄 |
| 20 个 migration | 22 个 migration | 新增 30000001, 30000002 |

---

### Task 1: 更新 CLAUDE.md

**Files:**
- Modify: `CLAUDE.md`

**变更点：**

1. **Backend 目录树**（约 L50）：`chapters_or_pages` 不再出现，实体目录现在是 `chapters.rs`, `chapter_sections.rs`
2. **Database 段**（约 L78）：
   - 核心表列表中 `chapters_or_pages` → `chapters`，`sections` → `chapter_sections`
   - migration 数量 20 → 22
3. **Translation Job 状态机段**（约 L90）：确认 `batch_chars` 和 `concurrency` 移除说明仍然准确（无需改）

- [ ] **Step 1: 修改 CLAUDE.md 中所有过时引用**

在 `CLAUDE.md` 中执行以下替换：

a) Database 段的核心表列表：
```
核心表：users, novels, chapters_or_pages, sections, reading_progress, ...
```
→
```
核心表：users, novels, chapters, chapter_sections, reading_progress, ...
```

b) Database 段的 migration 数量：
```
20 个 migration 文件
```
→
```
22 个 migration 文件
```

c) 确认 Backend 目录树中 `entities/` 行仍然描述为"Sea-ORM 生成的实体（对应数据库表）"即可，无需列出具体文件名。

---

### Task 2: 更新 docs/database-erd.md

**Files:**
- Modify: `docs/database-erd.md`

**变更点（最多，因为 ER 图和表结构都涉及）：**

1. **ER 图**：
   - `chapters_or_pages` 方框 → `chapters`
   - `chapters_or_pages.novel_id` 关系 → `chapters.novel_id`
   - `reading_progress.chapter_or_page_idx` → `reading_progress.chapter_idx`
   - `reading_progress.offset_in_segment` → `reading_progress.scroll_y`
   - `novels.format CHECK(epub,pdf)` → `novels.format CHECK(epub)`

2. **关系明细表**：
   - `novels → chapters_or_pages` → `novels → chapters`
   - `chapters_or_pages.novel_id` → `chapters.novel_id`

3. **表结构详情**：
   - `### chapters_or_pages` → `### chapters`，表名说明更新
   - `### chapter_sections` 段中 `source_start` / `source_end` → `source_text_scalar_start` / `source_text_scalar_end`（如果文档中仍用旧名）
   - `### reading_progress` 段：`chapter_or_page_idx` → `chapter_idx`，`offset_in_segment` → `scroll_y`
   - `### novels` 段：format CHECK 改为 `epub`，新增 `source_language` 列

4. **设计说明**：确认"小说删除时级联删除章节"中的表名引用正确

- [ ] **Step 1: 替换 ER 图中的旧表名和字段名**

在 ER 图代码块中：
- `chapters_or_pages` → `chapters`（所有出现处）
- `chapter_or_page_idx` → `chapter_idx`
- `offset_in_segment` → `scroll_y`
- `novels` 方框增加 `source_language` 行
- `novels.format` 的 CHECK 改为仅 `epub`

- [ ] **Step 2: 替换关系明细表**

| 旧行 | 新行 |
|------|------|
| novels → chapters_or_pages, 1:N, chapters_or_pages.novel_id | novels → chapters, 1:N, chapters.novel_id |

- [ ] **Step 3: 替换表结构详情**

- `### chapters_or_pages` → `### chapters`
- `reading_progress` 表结构中 `chapter_or_page_idx` → `chapter_idx`，`offset_in_segment` → `scroll_y`
- `novels` 表结构中 format CHECK 改为 `epub`，新增 `source_language` 行

---

### Task 3: 更新 docs/translation-dispatch-guide.md

**Files:**
- Modify: `docs/translation-dispatch-guide.md`

**变更点：**

1. 场景 3 中 `update_progress` 请求参数 `chapter_or_page_idx, offset_in_segment` → `chapter_idx, scroll_y`

- [ ] **Step 1: 替换场景 3 中的旧字段名**

```
update_progress(request { chapter_or_page_idx, offset_in_segment })
```
→
```
update_progress(request { chapter_idx, scroll_y })
```

---

### Task 4: 更新 Memory 文件

**Files:**
- Modify: `~/.claude/projects/.../memory/project-architecture.md`

**变更点：**

1. `sections` 表引用 → `chapter_sections`
2. 移除的字段说明（`parent_id` 等）中的表名更新
3. 新增迁移说明：migration 30000001（重命名）和 30000002（epub-only + reading_progress 重构）

- [ ] **Step 1: 更新 project-architecture.md**

更新内容：
- `sections` → `chapter_sections`（所有出现处）
- `chapters_or_pages` → `chapters`（如有出现）
- 新增一个段落记录 migration 30000001/30000002 的重构内容
- 更新 memory header 的 description 为更准确的描述

---

### Task 5: 审查 CLAUDE.md 中 Handler 行号引用

**Files:**
- Modify: `CLAUDE.md`（如果确认需要改）

**说明：** CLAUDE.md 本身没有引用行号，但 `docs/translation-dispatch-guide.md` 引用了具体行号（如 `handlers.rs:25`, `handlers.rs:140` 等）。这些行号在重构后可能已偏移。

- [ ] **Step 1: 验证并修正 translation-dispatch-guide.md 中的行号引用**

用 Serena 的 `find_symbol` 确认各 handler 的实际行号：
- `upload_novel` 实际行号
- `prefetch_translate` 实际行号
- `update_progress` 实际行号
- `retranslate` 实际行号
- `get_sections` 实际行号
- `get_chapter_translation` 实际行号
- `detect_novel_language` 实际行号

然后逐一更新文档中的行号。

---

## 自审检查

1. **Spec coverage**: 所有涉及旧表名/字段名的文件都已覆盖（CLAUDE.md, database-erd.md, translation-dispatch-guide.md, memory）
2. **Placeholder scan**: 无 TODO/TBD，每个 step 都有具体替换内容
3. **Type consistency**: 所有新名称来源于当前 entities/*.rs 实体代码，一致
