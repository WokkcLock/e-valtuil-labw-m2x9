# Translation Agent 重构实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 将 Worker 路径的 LLM 翻译调用从函数式架构重构为 Agent 架构，定义清晰的输入输出接口。

**Architecture:** 新增 `agent.rs` 模块，定义 `AgentKind` enum 作为翻译入口。调用方 (jobs.rs) 负责缓存/事件/进度，Agent 负责上下文构建和 LLM 调用。默认实现复用现有 service.rs 逻辑。

**Tech Stack:** Rust, async-trait, Sea-ORM, 现有 TranslateProvider trait

---

## File Structure

| 文件 | 操作 | 职责 |
|------|------|------|
| `src/modules/translation/agent.rs` | 新增 | AgentKind enum, AgentConfig, DefaultTranslationAgent |
| `src/modules/translation/mod.rs` | 修改 | 添加 `pub mod agent;` |
| `src/modules/translation/service.rs` | 修改 | 将工具函数提取为 `pub`，提取 `build_glossary_text` 为自由函数 |
| `src/modules/translation/jobs.rs` | 修改 | 两个 execute 函数改用 agent |

---

### Task 1: 提取 service.rs 中的工具函数为公开可用

**Files:**
- Modify: `src/modules/translation/service.rs`

当前 `build_system_prompt`、`compute_source_hash`、`compute_glossary_version`、`PROMPT_VERSION` 是模块私有的。`build_glossary_text` 是 `TranslationService` 的方法。需要将它们提取为 pub 自由函数，以便 `DefaultTranslationAgent` 和 `jobs.rs`（缓存操作）使用。

- [ ] **Step 1: 将 `PROMPT_VERSION` 改为 `pub const`**

在 `service.rs:13`:
```rust
// Before:
const PROMPT_VERSION: i64 = 2;
// After:
pub const PROMPT_VERSION: i64 = 2;
```

- [ ] **Step 2: 将 `build_system_prompt` 改为 `pub fn`**

在 `service.rs:15`:
```rust
// Before:
fn build_system_prompt(source_lang: &str, target_lang: &str) -> String {
// After:
pub fn build_system_prompt(source_lang: &str, target_lang: &str) -> String {
```

- [ ] **Step 3: 将 `compute_source_hash` 改为 `pub fn`**

在 `service.rs:335`:
```rust
// Before:
fn compute_source_hash(text: &str) -> String {
// After:
pub fn compute_source_hash(text: &str) -> String {
```

- [ ] **Step 4: 将 `compute_glossary_version` 改为 `pub async fn`**

在 `service.rs` 中找到 `compute_glossary_version` 函数，将 `async fn` 改为 `pub async fn`。

- [ ] **Step 5: 提取 `build_glossary_text` 为 pub 自由函数**

当前是 `TranslationService` 的方法（`service.rs:309-332`）。提取为独立 pub 函数，原方法改为调用新函数：

```rust
/// Build glossary text from DB (extracted as free function for agent reuse)
pub async fn build_glossary_text(
    db: &DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> AppResult<String> {
    use sea_orm::Condition;
    let entries = entities::translation_glossary::Entity::find()
        .filter(entities::translation_glossary::Column::UserId.eq(user_id))
        .filter(
            Condition::any()
                .add(entities::translation_glossary::Column::NovelId.eq(novel_id))
                .add(entities::translation_glossary::Column::NovelId.is_null()),
        )
        .order_by_desc(entities::translation_glossary::Column::NovelId)
        .all(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    if entries.is_empty() {
        return Ok(String::new());
    }

    let lines: Vec<String> = entries
        .into_iter()
        .map(|e| format!("- {} ({}) → {}", e.source_term, e.term_type, e.target_term))
        .collect();

    Ok(lines.join("\n"))
}
```

原方法改为委托调用：
```rust
async fn build_glossary_text(&self, user_id: &str, novel_id: &str) -> AppResult<String> {
    build_glossary_text(self.db, user_id, novel_id).await
}
```

- [ ] **Step 6: 提取 `build_context_before_for_section` 为 pub 自由函数**

当前是 `TranslationService` 的方法（`service.rs:200-271`）。提取为：
```rust
pub async fn build_context_before_for_section(
    db: &DatabaseConnection,
    section: &entities::chapter_sections::Model,
) -> AppResult<String> {
```

逻辑完全相同，只是 `self.db` 改为 `db` 参数。原方法改为委托调用。

- [ ] **Step 7: `cargo build` 验证编译通过**

Run: `cd server && cargo build 2>&1 | tail -5`
Expected: `Finished ...` 无错误

---

### Task 2: 创建 agent.rs 模块骨架

**Files:**
- Create: `src/modules/translation/agent.rs`
- Modify: `src/modules/translation/mod.rs`

- [ ] **Step 1: 在 `mod.rs` 添加 agent 模块**

在 `src/modules/translation/mod.rs` 的模块声明列表中添加：
```rust
pub mod agent;
```

- [ ] **Step 2: 创建 `agent.rs` 基础结构**

```rust
use std::collections::HashMap;
use sea_orm::DatabaseConnection;
use crate::error::{AppError, AppResult};
use super::providers::TranslateProvider;

/// Agent 工厂配置
pub struct AgentConfig {
    pub db: DatabaseConnection,
    pub user_id: String,
    pub novel_id: String,
    pub provider: Box<dyn TranslateProvider>,
    pub model: String,
    pub temperature: f32,
    pub extra_params: serde_json::Value,
}

/// 翻译 Agent 枚举
pub enum AgentKind {
    Default(DefaultTranslationAgent),
    // 在此添加自定义变体（如 ReactTranslator）
}

impl AgentKind {
    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        match self {
            AgentKind::Default(agent) => {
                agent.translate(inputs, source_lang, target_lang).await
            }
        }
    }
}

/// 创建默认 agent
pub fn create_default_agent(config: AgentConfig) -> AgentKind {
    AgentKind::Default(DefaultTranslationAgent::new(config))
}

/// 默认翻译 Agent —— 封装现有 TranslationService 逻辑
pub struct DefaultTranslationAgent {
    db: DatabaseConnection,
    user_id: String,
    novel_id: String,
    provider: Box<dyn TranslateProvider>,
    model: String,
    temperature: f32,
    extra_params: serde_json::Value,
}

impl DefaultTranslationAgent {
    pub fn new(config: AgentConfig) -> Self {
        Self {
            db: config.db,
            user_id: config.user_id,
            novel_id: config.novel_id,
            provider: config.provider,
            model: config.model,
            temperature: config.temperature,
            extra_params: config.extra_params,
        }
    }

    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        let mut results = HashMap::new();

        // 按 ID 前缀区分 section (s_) 和 title (其他)
        let mut section_inputs: Vec<(String, String)> = Vec::new();
        let mut title_inputs: Vec<(String, String)> = Vec::new();

        for (id, text) in inputs {
            if id.starts_with("s_") {
                section_inputs.push((id, text));
            } else {
                title_inputs.push((id, text));
            }
        }

        // 翻译标题
        for (chapter_id, title) in &title_inputs {
            match self.translate_title(title, source_lang, target_lang).await {
                Ok(translated) => {
                    results.insert(chapter_id.clone(), translated);
                }
                Err(e) => {
                    tracing::warn!("agent title translation error for {}: {:?}", chapter_id, e);
                    return Err(e);
                }
            }
        }

        // 翻译 sections
        for (section_id, source_text) in &section_inputs {
            match self
                .translate_section_text(section_id, source_text, source_lang, target_lang)
                .await
            {
                Ok(translated) => {
                    results.insert(section_id.clone(), translated);
                }
                Err(e) => {
                    tracing::warn!("agent section translation error for {}: {:?}", section_id, e);
                    return Err(e);
                }
            }
        }

        Ok(results)
    }

    async fn translate_title(
        &self,
        title: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<String> {
        let system_prompt = format!(
            "You are a professional translator. Translate the following chapter title from {} into {}. Output ONLY the translated title, nothing else.",
            source_lang, target_lang,
        );

        let request = super::models::ProviderRequest {
            source_text: title.to_string(),
            direction: format!("{} -> {}", source_lang, target_lang),
            model: self.model.clone(),
            temperature: self.temperature,
            system_prompt,
            glossary_text: String::new(),
            context_before: String::new(),
            extra_params: self.extra_params.clone(),
        };

        let response = self.call_with_retry(request).await?;
        Ok(response.translated_text.trim().to_string())
    }

    async fn translate_section_text(
        &self,
        section_id: &str,
        source_text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<String> {
        // 构建 glossary
        let glossary_text =
            super::service::build_glossary_text(&self.db, &self.user_id, &self.novel_id).await?;

        // 查询 section 元数据以构建上下文
        let context_before = self.build_context_for_section(section_id).await?;

        // 构建 prompt
        let system_prompt = super::service::build_system_prompt(source_lang, target_lang);

        let request = super::models::ProviderRequest {
            source_text: source_text.to_string(),
            direction: format!("{} -> {}", source_lang, target_lang),
            model: self.model.clone(),
            temperature: self.temperature,
            system_prompt,
            glossary_text,
            context_before,
            extra_params: self.extra_params.clone(),
        };

        let response = self.call_with_retry(request).await?;
        Ok(response.translated_text)
    }

    async fn call_with_retry(
        &self,
        request: super::models::ProviderRequest,
    ) -> AppResult<super::models::ProviderResponse> {
        let mut attempts = 0;
        let max_attempts = 3;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            let resp = self.provider.translate(request.clone()).await;
            match resp {
                Ok(resp) => return Ok(resp),
                Err(e) => {
                    attempts += 1;
                    if attempts >= max_attempts {
                        return Err(e);
                    }
                    tracing::warn!(
                        "agent translation attempt {} failed: {}, retrying in {:?}",
                        attempts,
                        e,
                        delay
                    );
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
            }
        }
    }

    async fn build_context_for_section(&self, section_id: &str) -> AppResult<String> {
        // 查询 section 元数据
        let section = entities::chapter_sections::Entity::find_by_id(section_id)
            .one(&self.db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .ok_or_else(|| AppError::NotFound(format!("section {} not found", section_id)))?;

        // 复用 service 层的上下文构建逻辑
        super::service::build_context_before_for_section(&self.db, &section).await
    }
}
```

注意：`ProviderRequest` 需要实现 `Clone`。当前定义是 `#[derive(Debug, Clone)]`，已满足。

- [ ] **Step 3: `cargo build` 验证编译通过**

Run: `cd server && cargo build 2>&1 | tail -5`
Expected: `Finished ...` 无错误

---

### Task 3: 重构 jobs.rs — execute_prefetch_chapters

**Files:**
- Modify: `src/modules/translation/jobs.rs`

核心变化：
- 调用方在调用 agent 前做缓存检查，过滤已缓存 section
- 调用 agent.translate() 一次性传入所有待翻译项
- agent 返回后，调用方写缓存、更新 DB、发布事件

- [ ] **Step 1: 添加 agent 相关 import**

在 `jobs.rs` 顶部添加：
```rust
use std::collections::HashMap;
use super::agent::{AgentConfig, AgentKind, create_default_agent};
use super::service::{compute_source_hash, PROMPT_VERSION};
use super::models::CacheKey;
```

- [ ] **Step 2: 重写 `execute_prefetch_chapters` 函数**

替换整个函数体（`jobs.rs:282-454`）。新逻辑：

```rust
async fn execute_prefetch_chapters(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    llm_limiter: &SharedLlmRateLimiter,
    job: &entities::translation_jobs::Model,
    chapter_ids: &[String],
    source_lang: &str,
    target_lang: &str,
    model: &str,
    temperature: f32,
    extra_params: &serde_json::Value,
    provider_cfg: &crate::config::LlmProviderConfig,
    max_concurrent: usize,
    event_bus: &EventBus,
) -> Result<(), sea_orm::DbErr> {
    let total = chapter_ids.len() as i64;
    let mut attempt_done: i64 = 0;
    let mut failed_ids: Vec<String> = Vec::new();
    let mut last_error: Option<String> = None;
    let direction = format!("{} -> {}", source_lang, target_lang);
    let provider_name = {
        let p = build_provider(provider_cfg);
        p.name().to_string()
    };

    for chapter_id in chapter_ids {
        // 加载章节和 sections
        let chapter = entities::chapters::Entity::find_by_id(chapter_id)
            .one(db)
            .await?;

        let sections = entities::chapter_sections::Entity::find()
            .filter(entities::chapter_sections::Column::ChapterId.eq(chapter_id))
            .filter(entities::chapter_sections::Column::Status.eq("active"))
            .order_by_asc(entities::chapter_sections::Column::SectionIdx)
            .all(db)
            .await?;

        // 缓存检查 —— 过滤已缓存的 section
        let mut inputs: HashMap<String, String> = HashMap::new();
        let mut cached_section_ids: Vec<String> = Vec::new();
        let mut uncached_sections: Vec<entities::chapter_sections::Model> = Vec::new();

        for sec in &sections {
            let source_hash = compute_source_hash(&sec.source_text);
            let cache_key = CacheKey {
                section_id: sec.id.clone(),
                source_text_hash: source_hash,
                prompt_version: PROMPT_VERSION,
                direction: direction.clone(),
            };
            if let Some(_cached) = cache.get(&cache_key).await {
                cached_section_ids.push(sec.id.clone());
            } else {
                inputs.insert(sec.id.clone(), sec.source_text.clone());
                uncached_sections.push(sec.clone());
            }
        }

        // 添加标题到 inputs（如果有）
        if let Some(ref ch) = chapter {
            if let Some(ref title) = ch.title {
                inputs.insert(chapter_id.clone(), title.clone());
            }
        }

        // 发布已缓存 section 的事件
        for sec_id in &cached_section_ids {
            event_bus.publish(TranslationEvent {
                novel_id: job.novel_id.clone(),
                kind: TranslationEventKind::SectionCompleted {
                    section_id: sec_id.clone(),
                    chapter_id: chapter_id.clone(),
                },
            });
        }

        // 如果有未缓存项，调用 agent
        if !inputs.is_empty() {
            // 获取限流 permit
            let _permit = llm_limiter.acquire().await;

            let agent_config = AgentConfig {
                db: db.clone(),
                user_id: job.user_id.clone(),
                novel_id: job.novel_id.clone(),
                provider: build_provider(provider_cfg),
                model: model.to_string(),
                temperature,
                extra_params: extra_params.clone(),
            };
            let agent = create_default_agent(agent_config);

            match agent.translate(inputs, source_lang, target_lang).await {
                Ok(results) => {
                    // 写缓存 + 更新标题 + 发布事件
                    let glossary_version =
                        super::service::compute_glossary_version(db, &job.user_id, &job.novel_id)
                            .await;

                    for sec in &uncached_sections {
                        if let Some(translated) = results.get(&sec.id) {
                            let source_hash = compute_source_hash(&sec.source_text);
                            let cache_key = CacheKey {
                                section_id: sec.id.clone(),
                                source_text_hash: source_hash,
                                prompt_version: PROMPT_VERSION,
                                direction: direction.clone(),
                            };
                            cache
                                .put(
                                    &cache_key,
                                    &job.user_id,
                                    &job.novel_id,
                                    &provider_name,
                                    model,
                                    glossary_version,
                                    translated.clone(),
                                )
                                .await?;

                            event_bus.publish(TranslationEvent {
                                novel_id: job.novel_id.clone(),
                                kind: TranslationEventKind::SectionCompleted {
                                    section_id: sec.id.clone(),
                                    chapter_id: chapter_id.clone(),
                                },
                            });
                        }
                    }

                    // 更新章节标题
                    if let Some(translated_title) = results.get(chapter_id) {
                        entities::chapters::Entity::update_many()
                            .col_expr(
                                entities::chapters::Column::TranslatedTitle,
                                sea_orm::sea_query::Expr::value(translated_title.clone()),
                            )
                            .filter(entities::chapters::Column::Id.eq(chapter_id))
                            .exec(db)
                            .await?;
                        event_bus.publish(TranslationEvent {
                            novel_id: job.novel_id.clone(),
                            kind: TranslationEventKind::TitleCompleted {
                                chapter_id: chapter_id.clone(),
                            },
                        });
                    }
                }
                Err(e) => {
                    chapter_failed = true;
                    last_error = Some(format!("{:?}", e));
                }
            }
        }

        if chapter_failed {
            failed_ids.push(chapter_id.clone());
        }

        attempt_done += 1;
        update_progress(db, &job.id, attempt_done).await?;
        event_bus.publish(TranslationEvent {
            novel_id: job.novel_id.clone(),
            kind: TranslationEventKind::JobProgress {
                job_id: job.id.clone(),
                done: attempt_done,
                total,
            },
        });

        tracing::debug!(
            job = %job.id,
            attempt_done,
            total,
            progress = format!("{:.0}%", attempt_done as f64 / total as f64 * 100.0),
            "chapter done",
        );
    }

    finalize_job(db, job, attempt_done, total, &failed_ids, last_error, event_bus).await
}
```

注意：需要添加 `let mut chapter_failed = false;` 在 for 循环内部、调用 agent 之前。

- [ ] **Step 3: `cargo build` 修复编译错误**

Run: `cd server && cargo build 2>&1 | head -30`
逐个修复编译错误。常见问题：
- `chapter_failed` 未声明 → 在 for 循环开头添加 `let mut chapter_failed = false;`
- import 冲突 → 检查 `use` 语句
- 类型不匹配 → 检查 `HashMap` vs `Vec` 等

Expected: `Finished ...` 无错误

---

### Task 4: 重构 jobs.rs — execute_retranslate_sections

**Files:**
- Modify: `src/modules/translation/jobs.rs`

- [ ] **Step 1: 重写 `execute_retranslate_sections` 函数**

替换整个函数体（当前 `jobs.rs:456-623`）。与 Task 3 类似的模式，但 retranslate 场景不检查缓存（强制刷新）：

```rust
async fn execute_retranslate_sections(
    db: &DatabaseConnection,
    cache: &TranslationCache,
    llm_limiter: &SharedLlmRateLimiter,
    job: &entities::translation_jobs::Model,
    section_ids: &[String],
    source_lang: &str,
    target_lang: &str,
    model: &str,
    temperature: f32,
    extra_params: &serde_json::Value,
    provider_cfg: &crate::config::LlmProviderConfig,
    _max_concurrent: usize,
    event_bus: &EventBus,
) -> Result<(), sea_orm::DbErr> {
    let total = section_ids.len() as i64;
    let direction = format!("{} -> {}", source_lang, target_lang);
    let provider_name = {
        let p = build_provider(provider_cfg);
        p.name().to_string()
    };

    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(&job.novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .filter(entities::chapter_sections::Column::Id.is_in(section_ids.iter().cloned()))
        .order_by_asc(entities::chapter_sections::Column::SectionIdx)
        .all(db)
        .await?;

    let requested: std::collections::HashSet<String> = section_ids.iter().cloned().collect();
    let found: std::collections::HashSet<String> = sections.iter().map(|s| s.id.clone()).collect();
    let chapter_ids: std::collections::HashSet<String> =
        sections.iter().map(|s| s.chapter_id.clone()).collect();

    let mut failed_ids: Vec<String> = section_ids
        .iter()
        .filter(|id| !found.contains(*id))
        .cloned()
        .collect();
    let mut last_error: Option<String> = None;

    if !failed_ids.is_empty() {
        tracing::warn!(
            job = %job.id,
            missing_count = failed_ids.len(),
            "retranslate targets missing or inactive"
        );
        last_error = Some(format!(
            "missing_or_inactive_sections: {}",
            failed_ids.join(",")
        ));
    }

    // 构建 inputs（retranslate 不检查缓存）
    let mut inputs: HashMap<String, String> = HashMap::new();
    for sec in &sections {
        inputs.insert(sec.id.clone(), sec.source_text.clone());
    }

    // 添加标题
    for ch_id in &chapter_ids {
        if let Some(chapter) = entities::chapters::Entity::find_by_id(ch_id).one(db).await? {
            if let Some(ref title) = chapter.title {
                inputs.insert(ch_id.clone(), title.clone());
            }
        }
    }

    let mut attempt_done: i64 = 0;
    let section_chapter_map: HashMap<String, String> =
        sections.iter().map(|s| (s.id.clone(), s.chapter_id.clone())).collect();

    if !inputs.is_empty() {
        let _permit = llm_limiter.acquire().await;

        let agent_config = AgentConfig {
            db: db.clone(),
            user_id: job.user_id.clone(),
            novel_id: job.novel_id.clone(),
            provider: build_provider(provider_cfg),
            model: model.to_string(),
            temperature,
            extra_params: extra_params.clone(),
        };
        let agent = create_default_agent(agent_config);

        match agent.translate(inputs, source_lang, target_lang).await {
            Ok(results) => {
                let glossary_version =
                    super::service::compute_glossary_version(db, &job.user_id, &job.novel_id)
                        .await;

                for sec in &sections {
                    if let Some(translated) = results.get(&sec.id) {
                        let source_hash = compute_source_hash(&sec.source_text);
                        let cache_key = CacheKey {
                            section_id: sec.id.clone(),
                            source_text_hash: source_hash,
                            prompt_version: PROMPT_VERSION,
                            direction: direction.clone(),
                        };
                        cache
                            .put(
                                &cache_key,
                                &job.user_id,
                                &job.novel_id,
                                &provider_name,
                                model,
                                glossary_version,
                                translated.clone(),
                            )
                            .await?;

                        event_bus.publish(TranslationEvent {
                            novel_id: job.novel_id.clone(),
                            kind: TranslationEventKind::SectionCompleted {
                                section_id: sec.id.clone(),
                                chapter_id: section_chapter_map
                                    .get(&sec.id)
                                    .cloned()
                                    .unwrap_or_default(),
                            },
                        });
                    }
                    attempt_done += 1;
                    update_progress(db, &job.id, attempt_done).await?;
                    event_bus.publish(TranslationEvent {
                        novel_id: job.novel_id.clone(),
                        kind: TranslationEventKind::JobProgress {
                            job_id: job.id.clone(),
                            done: attempt_done,
                            total,
                        },
                    });
                }

                // 更新标题
                for ch_id in &chapter_ids {
                    if let Some(translated_title) = results.get(ch_id) {
                        entities::chapters::Entity::update_many()
                            .col_expr(
                                entities::chapters::Column::TranslatedTitle,
                                sea_orm::sea_query::Expr::value(translated_title.clone()),
                            )
                            .filter(entities::chapters::Column::Id.eq(ch_id))
                            .exec(db)
                            .await?;
                        event_bus.publish(TranslationEvent {
                            novel_id: job.novel_id.clone(),
                            kind: TranslationEventKind::TitleCompleted {
                                chapter_id: ch_id.clone(),
                            },
                        });
                    }
                }
            }
            Err(e) => {
                failed_ids = section_ids.to_vec();
                last_error = Some(format!("{:?}", e));
            }
        }
    }

    finalize_job(db, job, attempt_done, total, &failed_ids, last_error, event_bus).await
}
```

- [ ] **Step 2: `cargo build` 修复编译错误**

Run: `cd server && cargo build 2>&1 | head -30`
逐个修复编译错误。

Expected: `Finished ...` 无错误

---

### Task 5: 清理 service.rs

**Files:**
- Modify: `src/modules/translation/service.rs`

当前 `TranslationService::translate_section` 和 `translate_title` 不再被 jobs.rs 直接调用（改用 agent）。但 `translate_section` 可能仍被其他地方使用。

- [ ] **Step 1: 检查 translate_section 和 translate_title 的外部引用**

Run: `cd server && grep -rn "translate_section\|translate_title" src/ --include="*.rs" | grep -v "service.rs" | grep -v "agent.rs"`

如果只有 `agent.rs`（通过间接调用）和 `jobs.rs`（已改为 agent）引用，则这些方法可以标记为 `pub(crate)` 或保留供 DefaultTranslationAgent 内部复用。

- [ ] **Step 2: 确认 translate_section 不被直接调用后，可将其缓存逻辑移除**

当前 `translate_section` 仍包含缓存读写逻辑。如果 jobs.rs 已改为通过 agent + 调用方缓存处理，则 `translate_section` 方法可以简化为不包含缓存的版本，或者保留原样作为备用入口。

**建议**：保留原 `translate_section` 方法不变（向后兼容），但将其标记为 `#[deprecated]` 或添加注释说明推荐使用 agent。

- [ ] **Step 3: `cargo build` 最终验证**

Run: `cd server && cargo build 2>&1 | tail -5`
Expected: `Finished ...` 无错误

---

### Task 6: 最终验证

- [ ] **Step 1: `cargo build` 全量编译**

Run: `cd server && cargo build 2>&1 | tail -10`
Expected: 无 warning（与 agent 重构相关的）和错误

- [ ] **Step 2: `cargo test` 运行测试**

Run: `cd server && cargo test 2>&1 | tail -15`
Expected: 所有测试通过

- [ ] **Step 3: `cargo clippy` 检查代码质量**

Run: `cd server && cargo clippy 2>&1 | grep -i "warning\|error" | head -10`
Expected: 无 agent 相关的新 warning
