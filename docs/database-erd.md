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
       │               │ format       │  │
       │               │ storage_path │  │
       │               │ cover_path   │  │
       │               │ filesize_bytes│ │
       │               └──────┬───────┘  │
       │                      │          │
       │                      │ 1:N      │
       │                      ▼          │
       │               ┌──────────────────────┐
       │               │  chapters_or_pages   │
       │               │──────────────────────│
       │               │ id (PK)              │
       │               │ novel_id (FK)        │
       │               │ idx                  │
       │               │ title                │
       │               │ source_text          │
       │               │ source_text_hash     │
       │               │ char_count           │
       │               └──────────────────────┘
       │
       │               ┌──────────────────────┐        ┌──────────────────────┐
       ├──────1:N──────│  reading_progress    │        │ translation_glossary │
       │               │──────────────────────│        │──────────────────────│
       │               │ id (PK)              │        │ id (PK)              │
       │               │ user_id (FK)         │        │ user_id (FK)         │
       │               │ novel_id (FK)        │        │ novel_id (FK, NULL)  │──┐
       │               │ chapter_or_page_idx  │        │ source_term          │  │
       │               │ offset_in_segment    │        │ target_term          │  │
       │               │ updated_at           │        │ term_type            │  │
       │               │ UNIQUE(user,novel)   │        │ note                 │  │
       │               └──────────────────────┘        │ version              │  │
       │                                               │ updated_at           │  │
       │                                               └──────────────────────┘  │
       │                                                                         │
       │               ┌──────────────────────┐        ┌──────────────────────┐  │
       ├──────1:N──────│ translation_segments │        │  translation_jobs    │  │
       │               │──────────────────────│        │──────────────────────│  │
       │               │ id (PK)              │        │ id (PK)              │  │
       │               │ user_id              │        │ user_id              │  │
       │               │ novel_id             │        │ novel_id             │──┘
       │               │ chapter_or_page_id   │        │ start_idx            │
       │               │ range_start/end      │        │ end_idx              │
       │               │ direction            │        │ batch_chars          │
       │               │ model_provider/name  │        │ concurrency          │
       │               │ prompt_version       │        │ status               │
       │               │ glossary_version     │        │ progress             │
       │               │ source_text_hash     │        │ error_message        │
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
| novels → chapters_or_pages | 1:N | `chapters_or_pages.novel_id → novels.id` | DELETE CASCADE |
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
| format | TEXT | NOT NULL CHECK(epub,pdf) | 文件格式 |
| source_filename | TEXT | NOT NULL | 原始文件名 |
| storage_path | TEXT | NOT NULL | 服务器存储路径 |
| cover_path | TEXT | | 封面图路径 |
| filesize_bytes | INTEGER | NOT NULL | 文件大小 |
| created_at | INTEGER | NOT NULL DEFAULT | |
| updated_at | INTEGER | NOT NULL DEFAULT | |

**索引：** `idx_novels_user_created (user_id, created_at DESC)`

### chapters_or_pages
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7 |
| novel_id | TEXT | FK → novels(id) NOT NULL | 所属小说 |
| idx | INTEGER | NOT NULL | 章节序号（0-based） |
| title | TEXT | | 章节标题 |
| source_text | TEXT | NOT NULL | 原文内容 |
| source_text_hash | TEXT | NOT NULL | SHA256 哈希 |
| char_count | INTEGER | NOT NULL | 字符数 |

**索引：** `idx_chapters_novel_idx (novel_id, idx)`

### reading_progress
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7 |
| user_id | TEXT | FK → users(id) NOT NULL | 用户 |
| novel_id | TEXT | FK → novels(id) NOT NULL | 小说 |
| chapter_or_page_idx | INTEGER | NOT NULL DEFAULT 0 | 当前章节序号 |
| offset_in_segment | INTEGER | NOT NULL DEFAULT 0 | 段内滚动偏移(px) |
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

### translation_segments
| 列 | 类型 | 约束 | 说明 |
|---|---|---|---|
| id | TEXT | PK | UUID v7，前缀 `ts_` |
| user_id | TEXT | NOT NULL | 触发翻译的用户 |
| novel_id | TEXT | NOT NULL | 小说 ID |
| chapter_or_page_id | TEXT | NOT NULL | 章节 ID |
| range_start | INTEGER | NOT NULL | 段落起始字符位置 |
| range_end | INTEGER | NOT NULL | 段落结束字符位置 |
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
| start_idx | INTEGER | NOT NULL | 起始章节序号 |
| end_idx | INTEGER | NOT NULL | 结束章节序号 (-1=全部) |
| batch_chars | INTEGER | NOT NULL DEFAULT 1200 | 每批字符数 |
| concurrency | INTEGER | NOT NULL DEFAULT 2 | 并发数 |
| status | TEXT | NOT NULL DEFAULT 'queued' CHECK | queued/running/done/failed/cancelled |
| progress | REAL | NOT NULL DEFAULT 0.0 | 完成进度 0.0~1.0 |
| error_message | TEXT | | 失败原因 |
| created_at | INTEGER | NOT NULL DEFAULT | |
| updated_at | INTEGER | NOT NULL DEFAULT | |

**索引：** `idx_jobs_user_status (user_id, status, created_at DESC)`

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

**逻辑关联（无 FK）：** `translation_segments` 和 `translation_jobs` 的 `user_id/novel_id/chapter_or_page_id` 列不设外键约束，因为它们主要作为缓存/任务记录，生命周期独立于源数据。

**翻译缓存键：** `translation_segments.cache_key` 是 `SHA256(novel_id/chapter_id/range_start/range_end/source_hash/provider/model/prompt_version/glossary_version/direction)` 的哈希值，任意维度变化都会产生新键。
