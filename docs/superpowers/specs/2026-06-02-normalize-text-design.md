# NormalizeText 设计文档

## 目标

在小说导入流程中新增文本归一化步骤，统一换行符、空白、段落边界、标点引号。归一化结果存入 `normalized_text` 字段，翻译流程全部基于此字段。原始 `source_text` 保留作为记录。

## 归一化规则

按顺序执行，每步输出作为下步输入：

1. **统一换行**：`\r\n` → `\n`，`\r` → `\n`
2. **压缩行内空白**：每行内连续空格/制表符压缩为单个空格
3. **段落边界规范化**：连续 2+ 个空行压缩为单个 `\n\n`；去除每行首尾空白
4. **标点/引号统一**：弯引号 → 直引号（`\u{201C}` / `\u{201D}` → `"`，`\u{2018}` / `\u{2019}` → `'`）

**约束**：不改变语义，只做格式归一化。

## 数据模型变更

### ParsedChapter

```rust
pub struct ParsedChapter {
    pub title: Option<String>,
    pub source_text: String,        // 保留，原始文本
    pub normalized_text: String,    // 新增，归一化后文本
}
```

### chapters 表

新增列：
- `normalized_text TEXT NOT NULL`

`source_text_scalar_count` 改为基于 `normalized_text` 计算（翻译分段基于 normalized）。

## 数据流

```
epub_parser → ParsedChapter { source_text, normalized_text }
                       ↓
           handler 写入 chapters 表（两字段都存）
                       ↓
           splitter 读 normalized_text 分段
                       ↓
           翻译服务读 normalized_text
```

## 影响范围

- `parser/normalize.rs`：新增归一化模块
- `parser/mod.rs`：调用 normalize 填充 ParsedChapter
- `novel/models.rs`：ParsedChapter 新增字段
- `novel/handlers.rs`：写入双字段，scalar_count 基于 normalized
- `chapters` 表 migration
- `splitter.rs`：输入源改为 normalized_text
- 翻译服务：所有读 source_text 的地方改为 normalized_text
