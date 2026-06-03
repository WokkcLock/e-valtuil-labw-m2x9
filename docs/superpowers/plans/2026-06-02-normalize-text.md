# NormalizeText 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在小说导入流程中新增文本归一化步骤，翻译全部基于归一化后的文本。

**Architecture:** 在 parser 层新增 `normalize.rs` 模块，`parse_novel` 返回后调用归一化填充 `ParsedChapter.normalized_text`。`handlers.rs` 将 `normalized_text` 存入新列，`split_by_sentences` 改为从 `normalized_text` 切分。`chapter_sections.source_text` 自动获得归一化后的切片，翻译流程无需任何修改。

**Tech Stack:** Rust, Sea-ORM, sqlx migration

---

### Task 1: 创建归一化模块及测试

**Files:**
- Create: `server/src/modules/novel/parser/normalize.rs`
- Modify: `server/src/modules/novel/parser/mod.rs`

- [ ] **Step 1: 编写 normalize_text 函数和测试**

创建 `server/src/modules/novel/parser/normalize.rs`：

```rust
/// 文本归一化：统一换行符、压缩空白、规范化段落边界、统一引号。
/// 不改变语义，只做格式归一化。
pub fn normalize_text(raw: &str) -> String {
    let text = raw
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let lines: Vec<&str> = text.lines().map(|line| line.trim()).collect();
    let mut normalized_lines = Vec::new();
    let mut prev_blank = false;

    for line in &lines {
        // 压缩行内连续空白为单个空格
        let compressed: String = line
            .chars()
            .fold(Vec::new(), |mut acc, ch| {
                if ch == ' ' || ch == '\t' {
                    if let Some(&last) = acc.last() {
                        if last != ' ' && last != '\t' {
                            acc.push(' ');
                        }
                    }
                } else {
                    acc.push(ch);
                }
                acc
            })
            .into_iter()
            .collect();

        if compressed.is_empty() {
            if !prev_blank {
                normalized_lines.push(String::new());
            }
            prev_blank = true;
        } else {
            normalized_lines.push(unify_quotes(&compressed));
            prev_blank = false;
        }
    }

    // 去除首尾空行
    while normalized_lines.first().map_or(false, |l| l.is_empty()) {
        normalized_lines.remove(0);
    }
    while normalized_lines.last().map_or(false, |l| l.is_empty()) {
        normalized_lines.pop();
    }

    normalized_lines.join("\n")
}

/// 弯引号 → 直引号
fn unify_quotes(text: &str) -> String {
    text.replace('\u{201C}', "\"")
        .replace('\u{201D}', "\"")
        .replace('\u{2018}', "'")
        .replace('\u{2019}', "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crlf_to_lf() {
        let input = "line1\r\nline2\r\nline3";
        assert_eq!(normalize_text(input), "line1\nline2\nline3");
    }

    #[test]
    fn test_cr_to_lf() {
        let input = "line1\rline2";
        assert_eq!(normalize_text(input), "line1\nline2");
    }

    #[test]
    fn test_compress_spaces() {
        let input = "hello   world\t\txyz";
        assert_eq!(normalize_text(input), "hello world xyz");
    }

    #[test]
    fn test_collapse_blank_lines() {
        let input = "para1\n\n\n\npara2";
        assert_eq!(normalize_text(input), "para1\n\npara2");
    }

    #[test]
    fn test_trim_lines() {
        let input = "  hello  \n  world  ";
        assert_eq!(normalize_text(input), "hello\nworld");
    }

    #[test]
    fn test_strip_leading_trailing_blanks() {
        let input = "\n\nhello\n\n";
        assert_eq!(normalize_text(input), "hello");
    }

    #[test]
    fn test_curly_quotes() {
        let input = "\u{201C}hello\u{201D} said \u{2018}world\u{2019}";
        assert_eq!(normalize_text(input), "\"hello\" said 'world'");
    }

    #[test]
    fn test_no_change_on_clean_text() {
        let input = "第一行\n第二行";
        assert_eq!(normalize_text(input), input);
    }

    #[test]
    fn test_empty_input() {
        assert_eq!(normalize_text(""), "");
        assert_eq!(normalize_text("   "), "");
        assert_eq!(normalize_text("\n\n"), "");
    }

    #[test]
    fn test_combined() {
        let input = "  hello   world  \r\n\r\n\r\n  \u{201C}quoted\u{201D}  ";
        assert_eq!(normalize_text(input), "hello world\n\n\"quoted\"");
    }
}
```

- [ ] **Step 2: 运行测试验证通过**

Run: `cd server && cargo test normalize --lib -- --nocapture`
Expected: 所有测试通过

- [ ] **Step 3: 在 parser/mod.rs 中注册模块**

修改 `server/src/modules/novel/parser/mod.rs`，添加 `pub mod normalize;`：

```rust
pub mod epub_parser;
pub mod normalize;

use super::models::ParseResult;
use std::path::Path;

pub async fn parse_novel(file_path: &Path, format: &str) -> crate::error::AppResult<ParseResult> {
    match format {
        "epub" => epub_parser::parse_epub(file_path).await,
        _ => Err(crate::error::AppError::BadRequest(format!(
            "unsupported format: {}",
            format
        ))),
    }
}
```

- [ ] **Step 4: 运行测试确认编译通过**

Run: `cd server && cargo test normalize --lib`
Expected: PASS

---

### Task 2: 修改 ParsedChapter 数据模型

**Files:**
- Modify: `server/src/modules/novel/models.rs:151-155`

- [ ] **Step 1: 添加 normalized_text 字段到 ParsedChapter**

修改 `server/src/modules/novel/models.rs` 中的 `ParsedChapter`：

```rust
#[derive(Debug, Clone)]
pub struct ParsedChapter {
    pub title: Option<String>,
    pub source_text: String,
    pub normalized_text: String,
}
```

- [ ] **Step 2: 更新 epub_parser 所有构造 ParsedChapter 的位置**

修改 `server/src/modules/novel/parser/epub_parser.rs`，所有创建 `ParsedChapter` 的地方添加 `normalized_text`。

在文件顶部添加 use 语句（如果还没有）：
```rust
use super::super::parser::normalize::normalize_text;
```

**位置1: 第133-136行** (extract_toc_chapters, 单条目无 fragment 分支)：
```rust
chapters.push(ParsedChapter {
    title: Some(group_entries[0].title.clone()),
    source_text: trimmed.to_string(),
    normalized_text: normalize_text(trimmed),
});
```

**位置2: 第152-155行** (extract_toc_chapters, fragment/多条目分支)：
```rust
chapters.push(ParsedChapter {
    title: Some(entry.title.clone()),
    source_text: trimmed.to_string(),
    normalized_text: normalize_text(trimmed),
});
```

**位置3: 第240-243行** (extract_spine_chapters)：
```rust
chapters.push(ParsedChapter {
    title: Some(chapter_title),
    source_text: trimmed.to_string(),
    normalized_text: normalize_text(trimmed),
});
```

**位置4: 第248-251行** (extract_spine_chapters, fallback)：
```rust
chapters.push(ParsedChapter {
    title: Some("Unknown".to_string()),
    source_text: "No text content could be extracted.".into(),
    normalized_text: "No text content could be extracted.".into(),
});
```

- [ ] **Step 3: 编译确认**

Run: `cd server && cargo build`
Expected: 编译成功

---

### Task 3: 数据库 migration — 添加 normalized_text 列

**Files:**
- Create: `server/migrations/<timestamp>_add_chapters_normalized_text.sql`
- Modify: `server/src/entities/chapters.rs`

- [ ] **Step 1: 创建 migration 文件**

注意：此项目使用 sqlx::migrate!，migration 文件名需要时间戳前缀。查看现有 migration 确认命名格式后创建新文件。

migration 内容：
```sql
ALTER TABLE chapters ADD COLUMN normalized_text TEXT NOT NULL DEFAULT '';
```

文件名格式参考现有：`20260531000001_init.sql`。新建文件命名为类似 `20260602000001_add_chapters_normalized_text.sql`。

- [ ] **Step 2: 更新 Sea-ORM entity**

修改 `server/src/entities/chapters.rs`，在 `source_text_hash` 之后添加：

```rust
use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "chapters")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub novel_id: String,
    #[sea_orm(column_name = "idx")]
    pub chapter_idx: i64,
    pub title: Option<String>,
    pub source_text: String,
    pub source_text_hash: String,
    pub normalized_text: String,
    pub source_text_scalar_count: i64,
    pub is_prefetch: bool,
    pub translated_title: Option<String>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::novels::Entity",
        from = "Column::NovelId",
        to = "super::novels::Column::Id"
    )]
    Novel,
}

impl Related<super::novels::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Novel.def()
    }
}

impl ActiveModelBehavior for ActiveModel {}
```

- [ ] **Step 3: 编译确认**

Run: `cd server && cargo build`
Expected: 编译失败，因为 handlers.rs 中构造 chapters::ActiveModel 的地方缺少 normalized_text 字段。这是预期的，在 Task 4 中修复。

---

### Task 4: 更新 handlers.rs — 存储双字段，基于 normalized_text 分段

**Files:**
- Modify: `server/src/modules/novel/handlers.rs:124-171`

- [ ] **Step 1: 更新 chapters 写入逻辑**

修改 `upload_novel` 函数中的章节写入循环（第125-147行）。将 `source_text_scalar_count` 改为基于 `normalized_text`，并添加 `normalized_text` 字段：

```rust
    let mut chapter_ids: Vec<String> = Vec::new();
    for (i, chapter) in parse_result.chapters.iter().enumerate() {
        let chapter_id = format!("ch_{}", Uuid::now_v7());
        chapter_ids.push(chapter_id.clone());
        let source_text_hash = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(chapter.source_text.as_bytes());
            hex::encode(hasher.finalize())
        };

        let normalized_scalar_count = chapter.normalized_text.chars().count() as i64;

        let ch = entities::chapters::ActiveModel {
            id: Set(chapter_id),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(i as i64),
            title: Set(chapter.title.clone()),
            source_text: Set(chapter.source_text.clone()),
            source_text_hash: Set(source_text_hash),
            normalized_text: Set(chapter.normalized_text.clone()),
            source_text_scalar_count: Set(normalized_scalar_count),
            is_prefetch: Set(false),
            translated_title: Set(None),
        };
        ch.insert(&state.db).await?;
    }
```

- [ ] **Step 2: 更新 split_by_sentences 调用 — 使用 normalized_text**

修改第151-153行，从 `normalized_text` 切分而非 `source_text`：

```rust
    let section_target_scalar_count = state.config.section_split_target_scalar_count as usize;
    for (i, chapter) in parse_result.chapters.iter().enumerate() {
        let chapter_id = &chapter_ids[i];
        let splits = split_by_sentences(&chapter.normalized_text, section_target_scalar_count);
```

- [ ] **Step 3: 编译确认**

Run: `cd server && cargo build`
Expected: 编译成功

- [ ] **Step 4: 运行全部测试**

Run: `cd server && cargo test`
Expected: 所有测试通过

---

### Task 5: 自验 — 完整流程验证

**Files:** 无修改

- [ ] **Step 1: 运行全部测试**

Run: `cd server && cargo test`
Expected: 全部通过

- [ ] **Step 2: 检查 reader 模块确认无需修改**

Reader 模块 (`reader/handlers.rs`) 返回 `chapter.source_text` 给前端作为原始文本展示，这是正确行为——阅读原文应该看到未归一化的原始文本。无需修改。

- [ ] **Step 3: 确认翻译流程无断裂**

翻译流程读取 `chapter_sections.source_text`，这些 section 由 `split_by_sentences(&chapter.normalized_text, ...)` 生成。因此 section 的 source_text 已经是归一化后的文本切片。`translation/jobs.rs`、`translation/service.rs`、`translation/providers/` 无需任何修改。
