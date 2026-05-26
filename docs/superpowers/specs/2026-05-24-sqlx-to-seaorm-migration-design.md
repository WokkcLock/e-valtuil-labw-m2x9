# SQLx → SeaORM 全量迁移设计

**日期**: 2026-05-24
**状态**: 待实施
**范围**: `server/` 后端全部 SQL 操作

## 背景与动机

当前后端使用 sqlx 手写 SQL 字符串（约 298 处查询，18 个文件），存在以下痛点：

- **类型安全弱**：字段名拼写错误只能在运行时发现，`.bind()` 参数顺序容易出错
- **样板代码多**：每个查询都需要手写 SQL + bind + FromRow，新增字段要同时改 SQL 字符串和结构体
- **数据库锁定**：sqlx 直接写 SQL 语法，未来切换数据库需要逐条改写

选定 **SeaORM** 的原因：异步原生（基于 sqlx 驱动）、与 Axum 生态契合、支持 SQLite/PostgreSQL/MySQL。

## 当前状态

- 约 298 处 sqlx 操作，分布在 18 个文件
- 10 个 `FromRow` 结构体：User, Session, Novel, Folder, ChapterOrPage, TranslationSegment, TranslationJob, GlossaryEntry, EmailVerificationCode, AuditLog（隐式）
- 95% 简单 CRUD，无 JOIN、无子查询、无聚合、无显式事务
- SQLite WAL 模式，运行时自动迁移（`sqlx::migrate!()`）

## 目标架构

```
AppState → DatabaseConnection (SeaORM) → Entity 模型（自动生成）
                                       → handler 使用 Entity API 查询
                                       → sea-orm-migration 管理迁移（或保留 sqlx migrate）
```

### 连接层变更（`db/mod.rs`）

```rust
// 之前
let pool = SqlitePoolOptions::new()
    .max_connections(5)
    .connect(&database_url).await?;

// 之后
let db = Database::connect(&database_url).await?;
// WAL, FK 等 pragma 通过 connect_options 或初始化 SQL 配置
```

### AppState 变更（`state.rs`）

```rust
// 之前
pub struct AppState { pub pool: SqlitePool, ... }

// 之后
pub struct AppState { pub db: DatabaseConnection, ... }
```

## 目录结构

```
server/src/
├── db/
│   ├── mod.rs              # DatabaseConnection 创建 + pragma
│   └── migrations/         # 迁移文件（保持现有）
├── entities/               # 新增：SeaORM Entity
│   ├── mod.rs
│   ├── prelude.rs
│   ├── users.rs
│   ├── sessions.rs
│   ├── novels.rs
│   ├── chapters_or_pages.rs
│   ├── reading_progress.rs
│   ├── translation_segments.rs
│   ├── translation_jobs.rs
│   ├── translation_glossary.rs
│   ├── folders.rs
│   ├── email_verification_codes.rs
│   └── audit_logs.rs
├── modules/                # 现有模块，查询替换为 SeaORM API
│   ├── auth/
│   ├── novel/
│   ├── reader/
│   └── translation/
```

## 模型层处理

### FromRow 结构体 → API DTO

现有 `FromRow` 结构体保留作为 API 响应 DTO，但：

1. **删除 `sqlx::FromRow` derive**
2. **新增 `From<entities::xxx::Model>` 实现**，从 ORM 模型转换为 DTO
3. SeaORM 生成的 `Model` struct 负责数据库映射，DTO 负责序列化给前端

```rust
// entities/users.rs (自动生成)
// → Model { id: i64, email: String, password_hash: String, ... }

// modules/auth/models.rs (DTO)
#[derive(Serialize)]
pub struct User {
    pub id: i64,
    pub email: String,
    // 不暴露 password_hash
}

impl From<entities::users::Model> for User {
    fn from(m: entities::users::Model) -> Self {
        Self { id: m.id, email: m.email }
    }
}
```

### 关系定义

SeaORM 需要在 Entity 中定义 `Relation`：

- `reading_progress` → `users` (BelongsTo)
- `reading_progress` → `novels` (BelongsTo)
- `chapters_or_pages` → `novels` (BelongsTo)
- `translation_segments` → `novels` (BelongsTo)
- `translation_jobs` → `novels` (BelongsTo)
- `sessions` → `users` (BelongsTo)

## 查询迁移模式

### 基本 CRUD

| sqlx | SeaORM |
|------|--------|
| `query("SELECT ... WHERE id=?").bind(id).fetch_optional(&pool)` | `Entity::find_by_id(id).one(&db).await` |
| `query("SELECT ... WHERE user_id=?").bind(uid).fetch_all(&pool)` | `Entity::find().filter(Column::UserId.eq(uid)).all(&db).await` |
| `query("INSERT INTO ... VALUES(?,?)").bind(a).bind(b).execute(&pool)` | `ActiveModel { field: Set(val), .. }.insert(&db).await` |
| `query("UPDATE ... SET x=? WHERE id=?").bind(x).bind(id).execute(&pool)` | `Entity::update(ActiveModel { id: Set(id), x: Set(val), .. }).exec(&db).await` |
| `query("DELETE FROM ... WHERE id=?").bind(id).execute(&pool)` | `Entity::delete_by_id(id).exec(&db).await` |

### ON CONFLICT (Upsert)

```rust
ActiveModel { novel_id: Set(nid), chapter_index: Set(ci), .. }
    .on_conflict(
        OnConflict::columns([Column::NovelId, Column::ChapterIndex, Column::SegmentIndex])
            .update_column(Column::TranslatedText)
            .to_owned()
    )
    .insert(&db).await?;
```

### 条件查询

```rust
Entity::find()
    .filter(
        Condition::all()
            .add(Column::NovelId.eq(novel_id))
            .add(Condition::any()
                .add(Column::NovelId.eq(some_id))
                .add(Column::NovelId.is_null())
            )
    )
    .all(&db).await?;
```

### 分页

```rust
Entity::find()
    .order_by_desc(Column::CreatedAt)
    .limit(limit)
    .offset(offset)
    .all(&db).await?;
```

### 批量删除

```rust
Entity::delete_many()
    .filter(Column::NovelId.eq(novel_id))
    .exec(&db).await?;
```

## 执行阶段

### 阶段 0：准备
- 安装 `sea-orm-cli`
- `Cargo.toml` 添加 `sea-orm` 依赖（features: `sqlx-sqlite, runtime-tokio-rustls, macros`）
- 创建测试数据库，验证 entity 自动生成

### 阶段 1：基础设施层
- 替换 `db/mod.rs`：`SqlitePool` → `DatabaseConnection`（含 WAL/FK pragma 配置）
- 替换 `state.rs`：`pool: SqlitePool` → `db: DatabaseConnection`
- 生成所有 Entity 文件到 `entities/` 目录
- 确保编译通过（暂不替换查询）

### 阶段 2：替换所有查询
按文件顺序替换，每文件独立提交：

1. `auth/handlers.rs`（32 queries）— 最简单
2. `reader/handlers.rs`（20 queries）
3. `novel/handlers.rs`（55 queries）
4. `translation/cache.rs`（27 queries）
5. `translation/jobs.rs`（25 queries）
6. `translation/handlers.rs`（50 queries）
7. 其他文件（auth/middleware.rs 等）

### 阶段 3：清理收尾
- 移除 `sqlx` 直接依赖（`sqlx-sqlite` 保留作为 SeaORM 驱动）
- 删除所有 `FromRow` derive 和手写 SQL
- 评估迁移系统是否切换到 `sea-orm-migration`

## 风险控制

- 每阶段 `cargo build` + `cargo test` 验证
- 每模块替换后手动冒烟测试基本 CRUD
- API 响应格式 `ApiResponse<T>` 保持不变，前端零改动
- 数据库 schema 零改动

## 不变更范围

- 前端代码
- 数据库 schema 和现有迁移文件
- API 路由和响应格式
- 业务逻辑
