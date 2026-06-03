# Premium Translation 架构重设计

## 目标

在现有「边看边翻（fast mode）」基础上，引入「精翻（premium mode）」。两种模式共享底层 section 粒度的翻译结果，但有不同的编排策略。此次重构的核心交付是：

1. **库表改造** — 支撑后续精翻功能
2. **Glossary 重设计** — 表达能力从 source→target 升级为 prompt 素材
3. **精翻骨架代码** — Pipeline trait + Agent trait + 编排器主循环框架

---

## 库表改造

### 改造现有表

**`novels` 新增字段：**
- `premium_status TEXT` — 精翻状态（NULL 表示未启动精翻）
- `bootstrap_data_json TEXT` — bootstrap 产出的非结构化内容（character_bible / style_guide），整体读写

**`chapters` 新增字段：**
- `premium_status TEXT` — 章级精翻状态（NULL 表示未处理）
- `summary TEXT` — 章节摘要，bootstrap 产出

**`translation_jobs` 新增字段：**
- `mode TEXT NOT NULL DEFAULT 'fast'` — 翻译模式：`'fast'` | `'premium'`

### 废弃并替换

**废弃 `translation_glossary`** → 替换为 `glossary_entries`（见下文）

### 新建表

#### `glossary_entries`（替代 translation_glossary）

```sql
CREATE TABLE glossary_entries (
    id          TEXT PRIMARY KEY,
    user_id     TEXT NOT NULL,

    scope_type  TEXT NOT NULL DEFAULT 'novel', -- 'global' | 'novel' | 'chapter'
    scope_id    TEXT,                          -- novel_id 或 chapter_id，global 时为 NULL

    source_term TEXT,               -- 可为 NULL（风格规则类条目无 source_term）
    target_term TEXT,               -- 可为 NULL（纯描述性条目）
    term_type   TEXT NOT NULL DEFAULT 'term',  -- 'person'|'place'|'term'|'style'|'alias'

    prompt_hint TEXT,               -- 手写时 LLM 直接读此字段；NULL 则业务层自动渲染
    description TEXT,               -- 补充说明（角色背景、使用场合等），渲染进 prompt

    status      TEXT NOT NULL DEFAULT 'approved', -- 'approved'|'frozen'|'rejected'|'superseded'
    origin      TEXT NOT NULL DEFAULT 'user',     -- 'user'|'bootstrap_agent'|'review_agent'|'manual'
    priority    INTEGER NOT NULL DEFAULT 0,        -- 越大越优先进入 chunk 子集
    note        TEXT,               -- 内部备注，不进 prompt

    created_at  INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
```

所有 CHECK 约束（status / origin / term_type 合法值）在业务层实现，不放数据库。

#### `glossary_proposals`（agent 提案，裁决前暂存）

```sql
CREATE TABLE glossary_proposals (
    id              TEXT PRIMARY KEY,
    novel_id        TEXT NOT NULL,
    chapter_id      TEXT,
    source_term     TEXT NOT NULL,
    proposed_target TEXT NOT NULL,
    term_type       TEXT NOT NULL DEFAULT 'term',
    origin          TEXT NOT NULL,    -- 'translator_agent'|'bootstrap_agent' 等
    reason          TEXT,             -- agent 给的理由
    status          TEXT NOT NULL DEFAULT 'pending', -- 'pending'|'accepted'|'rejected'|'escalated'
    created_at      INTEGER NOT NULL DEFAULT (unixepoch())
);
```

---

## Glossary 使用规则

| 使用场景 | 读取范围 |
|---------|---------|
| Fast mode（边看边翻） | `glossary_entries` WHERE `origin='user'` AND `status IN ('approved','frozen')` |
| Premium mode（精翻） | `glossary_entries` WHERE `status IN ('approved','frozen')` |
| Chunk 子集注入 | 同上，`ORDER BY priority DESC LIMIT 30` |
| Agent 提词 | 写入 `glossary_proposals`，status='pending' |
| 章末 curator 裁决通过 | `glossary_proposals` → 复制到 `glossary_entries`（origin 保留） |
| 用户直接添加 | 直接写 `glossary_entries`（origin='user', status='approved'） |

### Prompt 渲染逻辑（业务层）

```rust
fn render_prompt_hint(entry: &GlossaryEntry) -> String {
    if let Some(hint) = &entry.prompt_hint {
        return hint.clone(); // 手写 hint 直接用
    }
    // 自动渲染
    let base = match (&entry.source_term, &entry.target_term) {
        (Some(s), Some(t)) => format!("{} → {}", s, t),
        (Some(s), None)    => s.clone(),
        (None, Some(t))    => t.clone(),
        (None, None)       => return String::new(),
    };
    match &entry.description {
        Some(desc) => format!("{} ({})", base, desc),
        None       => base,
    }
}
```

---

## 精翻骨架代码结构

```
server/src/modules/translation/
├── premium/
│   ├── mod.rs           # PremiumPipeline 结构体 + run() 入口
│   ├── agents.rs        # TranslationAgent trait + 空壳实现
│   ├── context.rs       # ContextBuilder 骨架（4层分层）
│   └── orchestrator.rs  # 逐章编排器主循环
└── ... (现有文件全部保持不变)
```

### Pipeline Trait 骨架

```rust
// premium/mod.rs
pub struct PremiumPipeline { /* db, config, event_bus 等 */ }

impl PremiumPipeline {
    pub async fn run(&self, novel_id: &str) -> AppResult<()> {
        self.bootstrap(novel_id).await?;
        self.orchestrator.run_chapter_loop(novel_id).await?;
        Ok(())
    }
    async fn bootstrap(&self, novel_id: &str) -> AppResult<()> { todo!() }
}
```

### Agent Trait 骨架

```rust
// premium/agents.rs
#[async_trait]
pub trait TranslationAgent: Send + Sync {
    async fn run(&self, ctx: &AgentContext) -> AppResult<AgentOutput>;
    fn role(&self) -> &str;
}

pub struct TranslatorAgent;     // chunk 翻译
pub struct QaAgent;             // QA 检查（程序优先）
pub struct RepairAgent;         // QA 失败时修复
pub struct ReviewerAgent;       // 章级审校
pub struct GlossaryCuratorAgent; // 术语裁决
pub struct BootstrapAgent;      // 全书 bootstrap
```

### 编排器主循环骨架

```rust
// premium/orchestrator.rs
pub struct Orchestrator { /* agents, db */ }

impl Orchestrator {
    pub async fn run_chapter_loop(&self, novel_id: &str) -> AppResult<()> {
        let chapters = /* 按 idx 顺序加载 */;
        for chapter in chapters {
            self.process_chapter(&chapter).await?;
        }
        Ok(())
    }

    async fn process_chapter(&self, chapter: &Chapter) -> AppResult<()> {
        // 1. build_chapter_context
        // 2. for each chunk (2-4 sections，运行时分组，不持久化):
        //    a. translate_chunk (TranslatorAgent)
        //    b. qa_check (QaAgent)
        //    c. if failed: repair (RepairAgent)
        //    d. commit section drafts
        // 3. chapter_review (ReviewerAgent)
        // 4. glossary_merge (GlossaryCuratorAgent)
        // 5. commit_chapter → premium_status = 'approved'
        todo!()
    }
}
```

### Context 骨架（4层）

```rust
// premium/context.rs
pub struct ContextBuilder { /* db */ }

impl ContextBuilder {
    // 层1：全书稳定前缀（system instructions + style_guide + frozen glossary）
    pub async fn build_book_prefix(&self, novel_id: &str) -> AppResult<String> { todo!() }

    // 层2：章节稳定前缀（summary + POV + 章节 glossary 子集）
    pub async fn build_chapter_prefix(&self, chapter_id: &str) -> AppResult<String> { todo!() }

    // 层3：chunk 动态上下文（左2段已译 + 当前原文 + 右1段原文）
    pub async fn build_chunk_context(&self, section_ids: &[&str]) -> AppResult<String> { todo!() }

    // 层4：修正信息（QA 失败原因，仅 repair 时附加）
    pub fn build_repair_context(&self, qa_failure: &str) -> String { todo!() }
}
```

---

## 不在此次范围内

- 各 Agent 的具体实现逻辑（内部细节由开发者填充）
- Book Sweep Agent
- `translation_attempts` 审计表（延后）
- Premium 模式的前端接口
