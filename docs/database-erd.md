# 数据库实体关系

## ER 图

```
┌──────────────┐       ┌──────────────────────────┐       ┌──────────────┐
│    users     │──1:N──│  email_verification_codes │       │   sessions   │
│──────────────│       └──────────────────────────┘       │──────────────│
│ id (PK)      │                                          │ id (PK)      │
│ email (UQ)   │──1:N─────────────────────────────────────│ user_id (FK) │
│ password_hash│       ┌──────────────┐                   │ created_at   │
│ email_verified│      │   folders    │                   │ expires_at   │
│ created_at   │──1:N──│──────────────│                   └──────────────┘
│ updated_at   │       │ id (PK)      │
└──────┬───────┘       │ user_id (FK) │
       │               │ name         │                   ┌──────────────┐
       │               │ created_at   │                   │  audit_logs  │
       │               └──────┬───────┘                   │──────────────│
       │                      │                           │ id (PK, AI)  │
       │                      │ N:1                       │ user_id      │
       │                      ▼                           │ action       │
       │               ┌──────────────┐                   │ resource_id  │
       ├──────1:N──────│    novels    │                   │ ip           │
       │               │──────────────│                   │ user_agent   │
       │               │ id (PK)      │──┐                │ result       │
       │               │ user_id (FK) │  │                │ created_at   │
       │               │ folder_id(FK)│  │                └──────────────┘
       │               │ title        │  │
       │               │ author       │  │
       │               │ format(epub) │  │
       │               │ storage_path │  │
       │               │ cover_path   │  │
       │               │ filesize_bytes│ │
       │               │ source_language││
       │               └──────┬───────┘  │
       │                      │          │
       │                      │ 1:N      │
       │                      ▼          │
       │               ┌──────────────────────┐
       │               │      chapters        │
       │               │──────────────────────│
       │               │ id (PK)              │
       │               │ novel_id (FK)        │
       │               │ novel_index          │
       │               │ title                │
       │               │ source_text          │
       │               │ source_text_hash     │
       │               │ source_text_scalar_count │
       │               └──────────────────────┘
       │
       │               ┌──────────────────────┐
       ├──────1:N──────│   chapter_sections   │
       │               │──────────────────────│
       │               │ id (PK)              │
       │               │ chapter_id           │
       │               │ novel_id             │
       │               │ chapter_index        │
       │               │ source_text_scalar_start │
       │               │ source_text_scalar_end   │
       │               │ source_text          │
       │               │ source_text_scalar_count │
       │               │ status               │
       │               └──────────────────────┘
       │
       │               ┌──────────────────────┐        ┌──────────────────────┐
       ├──────1:N──────│  reading_progress    │        │ translation_glossary │
       │               │──────────────────────│        │──────────────────────│
       │               │ id (PK)              │        │ id (PK)              │
       │               │ user_id (FK)         │        │ user_id (FK)         │
       │               │ novel_id (FK)        │        │ novel_id (FK, NULL)  │──┐
       │               │ chapter_idx          │        │ source_term          │  │
       │               │ scroll_y             │        │ target_term          │  │
       │               │ updated_at           │        │ term_type            │  │
       │               │ UNIQUE(user,novel)   │        │ note                 │  │
       │               └──────────────────────┘        │ version              │  │
       │                                               │ updated_at           │  │
       │                                               └──────────────────────┘  │
       │                                                                         │
       │               ┌──────────────────────┐        ┌──────────────────────┐  │
       ├──────1:N──────│ translation_results  │        │  translation_jobs    │  │
       │               │──────────────────────│        │──────────────────────│  │
       │               │ id (PK)              │        │ id (PK)              │  │
       │               │ user_id              │        │ user_id              │  │
       │               │ novel_id             │        │ novel_id             │──┘
       │               │ section_id           │        │ job_kind             │
       │               │ direction            │        │ workset_json         │
       │               │ model_provider/name  │        │ attempt_total/done   │
       │               │ prompt_version       │        │ status               │
       │               │ glossary_version     │        │ last_error_message   │
       │               │ source_text_hash     │        │ last_error_code      │
       │               │ translated_text      │        │ created_at           │
       │               │ cache_key (UQ)       │        │ updated_at           │
       │               │ status               │        └──────────────────────┘
       │               │ created_at           │
       │               └──────────────────────┘
       │
       └──────1:N──────(audit_logs.user_id)
```

## 关系明细

| 关系 | 类型 | 外键 | 级联规则 |
|---|---|---|---|
| users → sessions | 1:N | `sessions.user_id → users.id` | DELETE CASCADE |
| users → email_verification_codes | 1:N | 无 FK 约束（通过 email 关联） | — |
| users → folders | 1:N | `folders.user_id → users.id` | DELETE CASCADE |
| users → novels | 1:N | `novels.user_id → users.id` | DELETE CASCADE |
| users → reading_progress | 1:N | `reading_progress.user_id → users.id` | DELETE CASCADE |
| users → audit_logs | 1:N | 无 FK 约束（逻辑关联） | — |
| folders → novels | 1:N | `novels.folder_id → folders.id` | DELETE SET NULL |
| novels → chapters | 1:N | `chapters.novel_id → novels.id` | DELETE CASCADE |
| novels → chapter_sections | 1:N | 无 FK 约束（逻辑关联） | — |
| chapter_sections → translation_results | 1:N | 无 FK 约束（`translation_results.section_id`） | — |
| novels → reading_progress | 1:N | `reading_progress.novel_id → novels.id` | DELETE CASCADE |
| novels → translation_glossary | 1:N | `translation_glossary.novel_id → novels.id` | DELETE CASCADE |
| novels → translation_jobs | 1:N | 无 FK 约束（逻辑关联） | — |

## 表结构详情

### users
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `u_` |
| email | TEXT | UNIQUE NOT NULL | 用户邮箱 |
| password_hash | TEXT | NOT NULL | Argon2 哈希 |
| email_verified_at | INTEGER | | 验证时间戳，NULL=未验证 |
| created_at | INTEGER | NOT NULL DEFAULT | Unix 时间戳 |
| updated_at | INTEGER | NOT NULL DEFAULT | Unix 时间戳 |

### email_verification_codes
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `evc_` |
| email | TEXT | NOT NULL | 目标邮箱（无 FK，通过 email 匹配） |
| code_hash | TEXT | NOT NULL | Argon2 哈希后的验证码 |
| purpose | TEXT | NOT NULL DEFAULT 'register' | 用途：register |
| expires_at | INTEGER | NOT NULL | 过期时间戳 |
| used_at | INTEGER | | 使用时间戳，NULL=未使用 |
| attempt_count | INTEGER | NOT NULL DEFAULT 0 | 验证尝试次数 |
| created_at | INTEGER | NOT NULL DEFAULT | |

**索引：** `idx_ev_codes_email_purpose (email, purpose, created_at DESC)`

### sessions
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `sess_` |
| user_id | TEXT | FK → users(id) NOT NULL | 所属用户 |
| created_at | INTEGER | NOT NULL | 创建时间 |
| expires_at | INTEGER | NOT NULL | 过期时间 |

**索引：** `idx_sessions_expires (expires_at)`

### folders
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7 |
| user_id | TEXT | FK → users(id) NOT NULL | 所属用户 |
| name | TEXT | NOT NULL | 文件夹名 |
| created_at | INTEGER | NOT NULL DEFAULT | |

**索引：** `idx_folders_user_id (user_id)`

### novels
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7 |
| user_id | TEXT | FK → users(id) NOT NULL | 所属用户 |
| folder_id | TEXT | FK → folders(id) NULL | 所属文件夹 |
| title | TEXT | NOT NULL | 书名 |
| author | TEXT | | 作者 |
| format | TEXT | NOT NULL CHECK(epub) | 文件格式（仅 EPUB） |
| source_filename | TEXT | NOT NULL | 原始文件名 |
| storage_path | TEXT | NOT NULL | 服务器存储路径 |
| cover_path | TEXT | | 封面图路径 |
| filesize_bytes | INTEGER | NOT NULL | 文件大小 |
| source_language | TEXT | | 检测到的源语言 |
| created_at | INTEGER | NOT NULL DEFAULT | |
| updated_at | INTEGER | NOT NULL DEFAULT | |

**索引：** `idx_novels_user_created (user_id, created_at DESC)`

### chapters
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7 |
| novel_id | TEXT | FK → novels(id) NOT NULL | 所属小说 |
| novel_index | INTEGER | NOT NULL | 章节在小说中的序号（0-based） |
| title | TEXT | | 章节标题 |
| source_text | TEXT | NOT NULL | 原文内容 |
| source_text_hash | TEXT | NOT NULL | SHA256 哈希 |
| source_text_scalar_count | INTEGER | NOT NULL | `source_text` 的 Unicode scalar 数量 |

**索引：** `idx_chapters_novel_idx (novel_id, novel_index)`

### chapter_sections
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `s_` |
| chapter_id | TEXT | NOT NULL | 所属章节 |
| novel_id | TEXT | NOT NULL | 所属小说 |
| chapter_index | INTEGER | NOT NULL | section 在 chapter 内的序号（0-based） |
| source_text_scalar_start | INTEGER | NOT NULL | 在章节 `source_text` 中的起始 Unicode scalar 偏移 |
| source_text_scalar_end | INTEGER | NOT NULL | 在章节 `source_text` 中的结束 Unicode scalar 偏移（exclusive） |
| source_text | TEXT | NOT NULL | section 原文 |
| source_text_scalar_count | INTEGER | NOT NULL | `source_text` 的 Unicode scalar 数量 |
| status | TEXT | NOT NULL DEFAULT 'active' | active / replaced |
| created_at | INTEGER | NOT NULL | 创建时间 |

**索引：** `idx_chapter_sections_chapter_idx (chapter_id, chapter_index)`、`idx_chapter_sections_novel (novel_id)`

### reading_progress
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7 |
| user_id | TEXT | FK → users(id) NOT NULL | 用户 |
| novel_id | TEXT | FK → novels(id) NOT NULL | 小说 |
| chapter_idx | INTEGER | NOT NULL DEFAULT 0 | 当前章节序号 |
| scroll_y | INTEGER | NOT NULL DEFAULT 0 | 页面滚动偏移(px) |
| updated_at | INTEGER | NOT NULL DEFAULT | |

**唯一约束：** `UNIQUE(user_id, novel_id)` — 每用户每小说仅一条记录

### translation_glossary
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `tg_` |
| user_id | TEXT | FK → users(id) NOT NULL | 所属用户 |
| novel_id | TEXT | FK → novels(id) NULL | NULL=全局术语 |
| source_term | TEXT | NOT NULL | 原文术语 |
| target_term | TEXT | NOT NULL | 译文术语 |
| term_type | TEXT | NOT NULL DEFAULT 'term' CHECK | person/place/term/alias |
| note | TEXT | | 备注 |
| version | INTEGER | NOT NULL DEFAULT 1 | 术语版本号（变更自增） |
| updated_at | INTEGER | NOT NULL DEFAULT | |

### translation_results

一个 `chapter_section` 可以对应多条 `translation_result`（1:N）。每次翻译产生一条记录，维度不同（翻译方向、prompt 版本、术语表版本、模型）则产生新行。查询时按 `section_id + status=ready` 取最新匹配结果。旧记录不删除，通过 `cache_key`（UNIQUE）保证同维度只保留最新。

| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `ts_` |
| user_id | TEXT | NOT NULL | 触发翻译的用户 |
| section_id | TEXT | NOT NULL | 关联的 `chapter_sections.id` |
| novel_id | TEXT | NOT NULL | 小说 ID |
| direction | TEXT | NOT NULL DEFAULT 'src->dst' | 翻译方向 |
| model_provider | TEXT | NOT NULL | 翻译提供商 (openai_chat/openai_responses) |
| model_name | TEXT | NOT NULL | 模型名 (gpt-4.1-mini 等) |
| prompt_version | INTEGER | NOT NULL DEFAULT 1 | Prompt 模板版本 |
| glossary_version | INTEGER | NOT NULL DEFAULT 1 | 术语表版本哈希 |
| source_text_hash | TEXT | NOT NULL | 原文 SHA256 |
| translated_text | TEXT | NOT NULL | 译文 |
| cache_key | TEXT | UNIQUE NOT NULL | 缓存键（所有维度 SHA256） |
| status | TEXT | NOT NULL DEFAULT 'ready' CHECK | ready / invalidated |
| created_at | INTEGER | NOT NULL DEFAULT | |

**索引：** `idx_translation_cache_key (cache_key) UNIQUE`

### translation_jobs
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `tj_` |
| user_id | TEXT | NOT NULL | 发起用户 |
| novel_id | TEXT | NOT NULL | 目标小说 |
| status | TEXT | NOT NULL DEFAULT 'queued' | queued/running/retrying/done/failed/cancelled |
| retry_count | INTEGER | NOT NULL DEFAULT 0 | 已重试次数 |
| max_retries | INTEGER | NOT NULL DEFAULT 3 | 最大重试次数 |
| last_error_message | TEXT | | 人可读错误信息 |
| created_at | INTEGER | NOT NULL DEFAULT | |
| updated_at | INTEGER | NOT NULL DEFAULT | |
| job_kind | TEXT | NOT NULL DEFAULT 'prefetch_chapters' | 任务类型 |
| workset_json | TEXT | NOT NULL DEFAULT '[]' | 当前 attempt 待处理目标集（JSON 字符串数组） |
| attempt_total | INTEGER | NOT NULL DEFAULT 0 | 当前 attempt 目标总数 |
| attempt_done | INTEGER | NOT NULL DEFAULT 0 | 当前 attempt 已完成数 |
| last_error_code | TEXT | | 结构化错误码 |

**索引：** `idx_jobs_user_status (user_id, status, created_at DESC)`

**job_kind 语义：**
- `prefetch_chapters`：`workset_json` 存储 chapter_id 列表，Worker 按章节展开为 section 翻译
- `retranslate_sections`：`workset_json` 存储 section_id 列表，Worker 直接翻译指定 section

**进度计算：** 对外进度比例 = `attempt_done / attempt_total`（每轮 attempt 从 0 开始，应用层计算）

**Retry 收敛：** attempt 结束后，`workset_json` 原地替换为失败 ID 子集，`attempt_total` 同步更新，实现成本收敛

### audit_logs
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | INTEGER | PK AUTOINCREMENT | 自增主键 |
| user_id | TEXT | | 操作用户（NULL=匿名） |
| action | TEXT | NOT NULL | 动作名 (login/register/send_code...) |
| resource_id | TEXT | | 操作资源 ID |
| ip | TEXT | | 客户端 IP |
| user_agent | TEXT | | 浏览器 UA |
| result | TEXT | NOT NULL CHECK | success / fail |
| created_at | INTEGER | NOT NULL DEFAULT | |

**索引：** `idx_audit_user_action (user_id, action, created_at DESC)`

## 设计说明

**主键策略：** 除 `audit_logs` 使用自增整数外，所有表使用 UUID v7（按时间排序）作为 TEXT 主键，带前缀标识类型。

**时间戳：** 所有时间字段使用 Unix 时间戳（秒），SQLite `unixepoch()` 生成。

**级联删除：** 用户删除时级联清理所有关联数据（sessions/folders/novels/progress/glossary）。文件夹删除时其中的小说 `folder_id` 被置 NULL。小说删除时级联删除章节和术语。

**逻辑关联（无 FK）：** `translation_results` 和 `translation_jobs` 的 `user_id/novel_id/section_id` 列不设外键约束，因为它们主要作为缓存/任务记录，生命周期独立于源数据。

**翻译缓存键：** `translation_results.cache_key` 是 `SHA256(section_id/source_hash/prompt_version/direction)` 的哈希值，任意维度变化都会产生新键。

**chapter_sections ↔ translation_results 关系：** 1:N。一个 section 是原文的一段，可以被多次翻译（不同方向、不同 prompt 版本、不同术语表版本、不同模型），每次翻译产生一条 translation_result。查询时按 `section_id + status=ready` 过滤。术语表更新不会主动失效旧记录，而是通过 `glossary_version` 变化使旧 cache_key 不再命中，自然产生新的翻译结果。
