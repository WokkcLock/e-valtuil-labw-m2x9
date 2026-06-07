# LLM Client 重构实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 引入 `LlmClient` 统一封装 LLM 调用的限流、重试、provider 管理，消除所有业务层的重复代码和显式限流传递。

**Architecture:** 新建 `LlmClient` 结构体（cheap Clone），内部持有 `Arc<dyn TranslateProvider>` + `SharedLlmRateLimiter` + model 配置。对外暴露 `complete(LlmRequest)` 方法，限流和重试完全透明。`LlmRequest` 使用 `Vec<LlmMessage>` 支持完整上下文工程。旧的 `ProviderRequest`/`TranslationService::call_with_retry`/`DefaultTranslationAgent::call_with_retry` 全部替换。

**Tech Stack:** Rust, Sea-ORM, reqwest, async_trait, tokio (Semaphore)

---

## File Structure

| Action | File | Responsibility |
|--------|------|---------------|
| **Create** | `server/src/modules/translation/llm_client.rs` | `LlmClient`, `LlmRequest`, `LlmMessage`, `MessageRole` |
| **Modify** | `server/src/modules/translation/mod.rs` | 注册 `llm_client` 模块 |
| **Modify** | `server/src/modules/translation/providers/mod.rs` | trait 签名改为接收 `LlmRequest`，返回 `String` |
| **Modify** | `server/src/modules/translation/providers/openai_chat.rs` | 适配新 trait |
| **Modify** | `server/src/modules/translation/providers/openai_responses.rs` | 适配新 trait |
| **Modify** | `server/src/modules/translation/models.rs` | 删除旧 `ProviderRequest` / `ProviderResponse` |
| **Modify** | `server/src/modules/translation/service.rs` | 用 `LlmClient` 替换 `call_with_retry` 和 `TranslationService` |
| **Modify** | `server/src/modules/translation/translate_impl/mod.rs` | `TranslatorConfig` 改为持有 `LlmClient` |
| **Modify** | `server/src/modules/translation/translate_impl/default.rs` | 用 `LlmClient.complete()` 替换 `call_with_retry` |
| **Modify** | `server/src/modules/translation/jobs.rs` | 用 `LlmClient` 替换显式 limiter acquire + build_provider |
| **Modify** | `server/src/modules/translation/handlers.rs` | detect_language 改用 `LlmClient` |
| **Modify** | `server/src/modules/novel/handlers.rs` | 上传后异步语言检测改用 `LlmClient` |
| **Modify** | `server/src/state.rs` | AppState 持有 `LlmClient` 而非只持有 limiter |

---

### Task 1: 定义 LlmClient 核心类型

**Files:**
- Create: `server/src/modules/translation/llm_client.rs`

- [ ] **Step 1: 创建 `llm_client.rs`**

```rust
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::providers::TranslateProvider;
use super::rate_limiter::SharedLlmRateLimiter;
use crate::config::LlmProviderConfig;

// --- Message types ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MessageRole {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmMessage {
    pub role: MessageRole,
    pub content: String,
}

impl LlmMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self { role: MessageRole::System, content: content.into() }
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self { role: MessageRole::User, content: content.into() }
    }
    pub fn assistant(content: impl Into<String>) -> Self {
        Self { role: MessageRole::Assistant, content: content.into() }
    }
}

// --- Request ---

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub messages: Vec<LlmMessage>,
    pub extra_params: serde_json::Value,
}

impl LlmRequest {
    pub fn new(messages: Vec<LlmMessage>) -> Self {
        Self { messages, extra_params: serde_json::json!({}) }
    }
}

// --- LlmClient ---

#[derive(Clone)]
pub struct LlmClient {
    provider: Arc<dyn TranslateProvider>,
    model: Arc<str>,
    limiter: SharedLlmRateLimiter,
    max_retries: u32,
}

impl LlmClient {
    pub fn from_provider_config(
        cfg: &LlmProviderConfig,
        limiter: SharedLlmRateLimiter,
    ) -> Self {
        Self {
            provider: Arc::from(super::providers::build_provider(cfg)),
            model: cfg.default_model.clone().into(),
            limiter,
            max_retries: 3,
        }
    }

    pub fn with_provider(&self, cfg: &LlmProviderConfig) -> Self {
        Self {
            provider: Arc::from(super::providers::build_provider(cfg)),
            model: cfg.default_model.clone().into(),
            limiter: self.limiter.clone(),
            max_retries: self.max_retries,
        }
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn provider_name(&self) -> &str {
        self.provider.name()
    }

    pub async fn complete(&self, request: LlmRequest) -> Result<String> {
        self.call_with_retry(request).await
    }

    async fn call_with_retry(&self, request: LlmRequest) -> Result<String> {
        let mut attempts = 0u32;
        let mut delay = std::time::Duration::from_secs(1);

        loop {
            let _permit = self.limiter.acquire().await;
            match self.provider.complete(request.clone(), &self.model).await {
                Ok(text) => return Ok(text),
                Err(e) => {
                    attempts += 1;
                    if attempts >= self.max_retries {
                        return Err(e);
                    }
                    tracing::warn!(
                        attempt = attempts,
                        error = %e,
                        delay_ms = delay.as_millis(),
                        "LLM request failed, retrying"
                    );
                    tokio::time::sleep(delay).await;
                    delay *= 2;
                }
            }
        }
    }
}
```

- [ ] **Step 2: 在 `mod.rs` 注册模块**

在 `server/src/modules/translation/mod.rs` 顶部添加：

```rust
pub mod llm_client;
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build 2>&1 | grep "^error"`
Expected: 编译错误，因为 `TranslateProvider` trait 还没有 `complete` 方法。这是预期的——Task 2 会修复。

---

### Task 2: 修改 TranslateProvider trait

**Files:**
- Modify: `server/src/modules/translation/providers/mod.rs`
- Modify: `server/src/modules/translation/providers/openai_chat.rs`
- Modify: `server/src/modules/translation/providers/openai_responses.rs`

- [ ] **Step 1: 修改 trait 定义**

替换 `server/src/modules/translation/providers/mod.rs` 全部内容：

```rust
pub mod openai_chat;
pub mod openai_responses;

use crate::config::{LlmProviderConfig, ProviderKind};
use crate::modules::translation::llm_client::LlmRequest;
use anyhow::Result;
use async_trait::async_trait;

#[async_trait]
pub trait TranslateProvider: Send + Sync {
    async fn complete(&self, request: LlmRequest, model: &str) -> Result<String>;
    fn name(&self) -> &str;
}

pub fn build_provider(cfg: &LlmProviderConfig) -> Box<dyn TranslateProvider> {
    match cfg.kind {
        ProviderKind::OpenaiChat => Box::new(openai_chat::OpenAIChatProvider::new(
            &cfg.api_key,
            &cfg.base_url,
            cfg.timeout_seconds,
        )),
        ProviderKind::OpenaiResponses => Box::new(openai_responses::OpenAIResponsesProvider::new(
            &cfg.api_key,
            &cfg.base_url,
            cfg.timeout_seconds,
        )),
    }
}
```

- [ ] **Step 2: 修改 openai_chat.rs**

替换 `server/src/modules/translation/providers/openai_chat.rs` 全部内容：

```rust
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use super::TranslateProvider;
use crate::modules::translation::llm_client::{LlmMessage, LlmRequest};

#[derive(Debug, Clone)]
pub struct OpenAIChatProvider {
    client: Client,
    api_key: String,
    base_url: String,
}

impl OpenAIChatProvider {
    pub fn new(api_key: &str, base_url: &str, timeout_secs: u64) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to create HTTP client");
        Self {
            client,
            api_key: api_key.to_string(),
            base_url: base_url.to_string(),
        }
    }
}

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    #[serde(flatten)]
    extra: serde_json::Value,
}

#[derive(Serialize, Deserialize)]
struct ChatMessage {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessage,
}

fn role_name(msg: &LlmMessage) -> &str {
    use crate::modules::translation::llm_client::MessageRole;
    match msg.role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
    }
}

#[async_trait]
impl TranslateProvider for OpenAIChatProvider {
    async fn complete(&self, request: LlmRequest, model: &str) -> Result<String> {
        let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));

        let messages: Vec<ChatMessage> = request
            .messages
            .iter()
            .map(|m| ChatMessage {
                role: role_name(m).to_string(),
                content: m.content.clone(),
            })
            .collect();

        let chat_req = ChatRequest {
            model: model.to_string(),
            messages,
            extra: request.extra_params,
        };

        let req_body = serde_json::to_string(&chat_req).unwrap_or_default();
        tracing::debug!(model = %model, url = %url, body_len = req_body.len(), "LLM request");

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .body(req_body)
            .send()
            .await
            .map_err(|e| anyhow!("OpenAI request failed: {}", e))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("OpenAI API error {}: {}", status, body));
        }

        let resp_body = resp.text().await
            .map_err(|e| anyhow!("failed to read OpenAI response: {}", e))?;

        let chat_resp: ChatResponse = serde_json::from_str(&resp_body)
            .map_err(|e| anyhow!("failed to parse OpenAI response: {} | body: {}",
                e,
                &resp_body[..resp_body.floor_char_boundary(resp_body.len().min(500))]
            ))?;

        let text = chat_resp
            .choices
            .first()
            .map(|c| c.message.content.clone())
            .unwrap_or_default();

        tracing::debug!(result_chars = text.chars().count(), "LLM response");
        Ok(text)
    }

    fn name(&self) -> &str {
        "openai_chat"
    }
}
```

- [ ] **Step 3: 修改 openai_responses.rs**

替换 `server/src/modules/translation/providers/openai_responses.rs` 全部内容：

```rust
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

use super::TranslateProvider;
use crate::modules::translation::llm_client::{LlmMessage, LlmRequest};

#[derive(Debug, Clone)]
pub struct OpenAIResponsesProvider {
    client: Client,
    api_key: String,
    base_url: String,
}

impl OpenAIResponsesProvider {
    pub fn new(api_key: &str, base_url: &str, timeout_secs: u64) -> Self {
        let client = Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .expect("failed to create HTTP client");
        Self {
            client,
            api_key: api_key.to_string(),
            base_url: base_url.to_string(),
        }
    }
}

#[derive(Serialize)]
struct ResponsesRequest {
    model: String,
    input: String,
    instructions: String,
    #[serde(flatten)]
    extra: serde_json::Value,
}

#[derive(Deserialize)]
struct ResponsesApiResponse {
    output: Vec<OutputItem>,
}

#[derive(Deserialize)]
struct OutputItem {
    #[serde(rename = "type")]
    item_type: String,
    content: Option<Vec<ContentItem>>,
}

#[derive(Deserialize)]
struct ContentItem {
    text: Option<String>,
}

#[async_trait]
impl TranslateProvider for OpenAIResponsesProvider {
    async fn complete(&self, request: LlmRequest, model: &str) -> Result<String> {
        // Split messages into instructions (system) and input (non-system)
        let mut instructions_parts = Vec::new();
        let mut input_parts = Vec::new();

        for msg in &request.messages {
            match msg.role {
                crate::modules::translation::llm_client::MessageRole::System => {
                    instructions_parts.push(msg.content.clone());
                }
                _ => {
                    input_parts.push(msg.content.clone());
                }
            }
        }

        let instructions = instructions_parts.join("\n\n");
        let input = input_parts.join("\n\n");

        let url = format!("{}/responses", self.base_url.trim_end_matches('/'));

        let resp = self
            .client
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.api_key))
            .json(&ResponsesRequest {
                model: model.to_string(),
                input,
                instructions,
                extra: request.extra_params,
            })
            .send()
            .await
            .map_err(|e| anyhow!("OpenAI Responses request failed: {}", e))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("OpenAI Responses API error {}: {}", status, body));
        }

        let api_resp: ResponsesApiResponse = resp
            .json()
            .await
            .map_err(|e| anyhow!("failed to parse response: {}", e))?;

        let text = api_resp
            .output
            .iter()
            .find(|item| item.item_type == "message")
            .and_then(|item| item.content.as_ref())
            .and_then(|content| content.first())
            .and_then(|c| c.text.clone())
            .unwrap_or_default();

        Ok(text)
    }

    fn name(&self) -> &str {
        "openai_responses"
    }
}
```

- [ ] **Step 4: 编译验证**

Run: `cd server && cargo build 2>&1 | grep "^error"`
Expected: 编译错误，因为旧的 `ProviderRequest` / `ProviderResponse` 还在被引用。Task 3 会清理。

---

### Task 3: 清理旧类型和 TranslationService

**Files:**
- Modify: `server/src/modules/translation/models.rs`
- Modify: `server/src/modules/translation/service.rs`

- [ ] **Step 1: 从 models.rs 删除 `ProviderRequest` 和 `ProviderResponse`**

在 `server/src/modules/translation/models.rs` 中，删除以下两个 struct：

```rust
// 删除这两个 struct:
#[derive(Debug, Clone)]
pub struct ProviderRequest { ... }

#[derive(Debug, Clone)]
pub struct ProviderResponse { ... }
```

保留其他所有类型（TranslationSegment, GlossaryEntry, CacheKey, PrefetchRequest 等）。

- [ ] **Step 2: 重写 service.rs 的 TranslationService**

替换 `server/src/modules/translation/service.rs` 中 `TranslationService` struct 和 impl 块（大约第 161-383 行），改为使用 `LlmClient`：

```rust
pub struct TranslationService<'a> {
    db: &'a DatabaseConnection,
    cache: &'a TranslationCache,
    llm: &'a super::llm_client::LlmClient,
}

impl<'a> TranslationService<'a> {
    pub fn new(
        db: &'a DatabaseConnection,
        cache: &'a TranslationCache,
        llm: &'a super::llm_client::LlmClient,
    ) -> Self {
        Self { db, cache, llm }
    }

    pub async fn translate_section(
        &self,
        section: &entities::chapter_sections::Model,
        user_id: &str,
        force_refresh: bool,
        source_lang: &str,
        target_lang: &str,
        extra_params: &serde_json::Value,
    ) -> AppResult<TranslationResponse> {
        let source_hash = compute_source_hash(&section.source_text);
        let direction = format!("{} -> {}", source_lang, target_lang);
        let provider_name = self.llm.provider_name();
        let model = self.llm.model();

        let cache_key = CacheKey {
            section_id: section.id.clone(),
            source_text_hash: source_hash,
            prompt_version: PROMPT_VERSION,
            direction: direction.to_string(),
        };

        if !force_refresh {
            if let Some(cached) = self.cache.get(&cache_key).await {
                tracing::debug!(section = %section.id, "cache hit, skipping translation");
                return Ok(TranslationResponse {
                    translated_text: cached,
                    cache_hit: true,
                    provider: provider_name.to_string(),
                    model: model.to_string(),
                });
            }
        }

        tracing::info!(
            section = %section.id,
            chapter = %section.chapter_id,
            section_idx = section.section_idx,
            source_scalar_count = section.source_text.chars().count(),
            force_refresh,
            "translating section",
        );

        let glossary_version = compute_glossary_version(self.db, user_id, &section.novel_id).await;
        let glossary_text = build_glossary_text(self.db, user_id, &section.novel_id, false).await?;
        let context_before = build_context_before_for_section(self.db, section).await?;

        tracing::debug!(
            section = %section.id,
            glossary_version,
            glossary_entries = !glossary_text.is_empty(),
            context_scalar_count = context_before.chars().count(),
            "translation context prepared",
        );

        let mut messages = vec![
            LlmMessage::system(build_system_prompt(source_lang, target_lang)),
        ];
        if !glossary_text.is_empty() {
            messages.push(LlmMessage::system(format!("Glossary:\n{}", glossary_text)));
        }
        if !context_before.is_empty() {
            messages.push(LlmMessage::assistant(format!("Previous context:\n{}", context_before)));
        }
        messages.push(LlmMessage::user(format!(
            "Translate the following text (direction: {}):\n\n{}",
            direction, section.source_text
        )));

        let llm_request = LlmRequest {
            messages,
            extra_params: extra_params.clone(),
        };

        let translated_text = self.llm.complete(llm_request).await
            .map_err(|e| AppError::Internal(e))?;

        tracing::info!(
            section = %section.id,
            result_scalar_count = translated_text.chars().count(),
            "translation completed",
        );

        self.cache
            .put(
                &cache_key,
                user_id,
                &section.novel_id,
                provider_name,
                model,
                glossary_version,
                translated_text.clone(),
            )
            .await
            .map_err(|e| AppError::Internal(e.into()))?;

        Ok(TranslationResponse {
            translated_text,
            cache_hit: false,
            provider: provider_name.to_string(),
            model: model.to_string(),
        })
    }

    pub async fn translate_title(
        &self,
        title: &str,
        source_lang: &str,
        target_lang: &str,
        extra_params: &serde_json::Value,
    ) -> AppResult<String> {
        let system_prompt = format!(
            "You are a professional translator. Translate the following chapter title from {} into {}. Output ONLY the translated title, nothing else.",
            source_lang, target_lang,
        );

        let llm_request = LlmRequest {
            messages: vec![
                LlmMessage::system(system_prompt),
                LlmMessage::user(title.to_string()),
            ],
            extra_params: extra_params.clone(),
        };

        let result = self.llm.complete(llm_request).await
            .map_err(|e| AppError::Internal(e))?;
        Ok(result.trim().to_string())
    }
}
```

同时在文件顶部 import 替换：

```rust
use super::llm_client::{LlmClient, LlmMessage, LlmRequest};
```

删除旧的 `use super::providers::TranslateProvider;` 和 `use super::models::*;` 中对 ProviderRequest/ProviderResponse 的依赖。

- [ ] **Step 3: 重写 detect_novel_language 函数**

在 `service.rs` 中替换 `detect_novel_language` 函数签名和实现（约第 446-535 行）：

```rust
pub async fn detect_novel_language(
    db: &DatabaseConnection,
    novel_id: &str,
    llm: &LlmClient,
) -> AppResult<String> {
    let total = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .count(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    if total == 0 {
        return Ok("Unknown".to_string());
    }

    let mid = (total / 2) as u64;
    let offset = mid.saturating_sub(2);

    let sections = entities::chapter_sections::Entity::find()
        .filter(entities::chapter_sections::Column::NovelId.eq(novel_id))
        .filter(entities::chapter_sections::Column::Status.eq("active"))
        .order_by_asc(entities::chapter_sections::Column::SectionIdx)
        .offset(Some(offset))
        .limit(Some(5))
        .all(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    let mut sample = String::new();
    for sec in &sections {
        if sample.chars().count() >= 500 {
            break;
        }
        sample.push_str(&sec.source_text);
    }
    let sample: String = sample.chars().take(500).collect();

    if sample.trim().is_empty() {
        return Ok("Unknown".to_string());
    }

    tracing::info!(
        novel = %novel_id,
        sample_scalar_count = sample.chars().count(),
        "detecting source language"
    );

    let llm_request = LlmRequest {
        messages: vec![
            LlmMessage::system("You are a language detection assistant. Identify the language of the given text. Reply with ONLY the English name of the language (e.g. Japanese, Korean, Chinese, English, French). Do not add any explanation.".to_string()),
            LlmMessage::user(sample),
        ],
        extra_params: serde_json::json!({}),
    };

    let detected = llm.complete(llm_request).await
        .map_err(|e| AppError::Internal(e))?;
    let detected = detected.trim().to_string();

    tracing::info!(novel = %novel_id, detected = %detected, "source language detected");

    let now = chrono::Utc::now().timestamp();
    entities::novels::Entity::update_many()
        .col_expr(
            entities::novels::Column::SourceLanguage,
            Expr::value(detected.clone()),
        )
        .col_expr(entities::novels::Column::UpdatedAt, Expr::value(now))
        .filter(entities::novels::Column::Id.eq(novel_id))
        .exec(db)
        .await
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(detected)
}
```

- [ ] **Step 4: 编译验证**

Run: `cd server && cargo build 2>&1 | grep "^error"`
Expected: 还有错误在 default.rs 和 jobs.rs，Task 4 修复。

---

### Task 4: 重写 DefaultTranslationAgent

**Files:**
- Modify: `server/src/modules/translation/translate_impl/mod.rs`
- Modify: `server/src/modules/translation/translate_impl/default.rs`

- [ ] **Step 1: 重写 TranslatorConfig**

替换 `server/src/modules/translation/translate_impl/mod.rs`：

```rust
pub mod default;

use std::collections::HashMap;
use sea_orm::DatabaseConnection;
use crate::error::AppResult;
use crate::modules::translation::llm_client::LlmClient;
pub use default::DefaultTranslationAgent;

pub struct TranslatorConfig {
    pub db: DatabaseConnection,
    pub user_id: String,
    pub novel_id: String,
    pub llm: LlmClient,
}

pub enum TranslatorEnum {
    Default(DefaultTranslationAgent),
}

impl TranslatorEnum {
    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        match self {
            TranslatorEnum::Default(agent) => {
                agent.translate(inputs, source_lang, target_lang).await
            }
        }
    }
}

pub fn create_default_translator(config: TranslatorConfig) -> TranslatorEnum {
    TranslatorEnum::Default(DefaultTranslationAgent::new(config))
}
```

- [ ] **Step 2: 重写 DefaultTranslationAgent**

替换 `server/src/modules/translation/translate_impl/default.rs` 全部内容：

```rust
use std::collections::HashMap;
use sea_orm::EntityTrait;
use anyhow::anyhow;
use crate::error::{AppError, AppResult};
use crate::modules::translation::llm_client::{LlmClient, LlmMessage, LlmRequest};
use super::TranslatorConfig;

pub struct DefaultTranslationAgent {
    db: sea_orm::DatabaseConnection,
    user_id: String,
    novel_id: String,
    llm: LlmClient,
    extra_params: serde_json::Value,
}

impl DefaultTranslationAgent {
    pub fn new(config: TranslatorConfig) -> Self {
        Self {
            db: config.db,
            user_id: config.user_id,
            novel_id: config.novel_id,
            extra_params: serde_json::json!({}),
            llm: config.llm,
        }
    }

    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        let mut results = HashMap::new();

        let mut section_inputs: Vec<(String, String)> = Vec::new();
        let mut title_inputs: Vec<(String, String)> = Vec::new();

        for (id, text) in inputs {
            if id.starts_with("s_") {
                section_inputs.push((id, text));
            } else {
                title_inputs.push((id, text));
            }
        }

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

        let request = LlmRequest {
            messages: vec![
                LlmMessage::system(system_prompt),
                LlmMessage::user(title.to_string()),
            ],
            extra_params: self.extra_params.clone(),
        };

        let result = self.llm.complete(request).await
            .map_err(|e| AppError::Internal(e))?;
        Ok(result.trim().to_string())
    }

    async fn translate_section_text(
        &self,
        section_id: &str,
        source_text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<String> {
        let glossary_text =
            crate::modules::translation::service::build_glossary_text(&self.db, &self.user_id, &self.novel_id, false).await?;
        let context_before = self.build_context_for_section(section_id).await?;
        let system_prompt = crate::modules::translation::service::build_system_prompt(source_lang, target_lang);

        let direction = format!("{} -> {}", source_lang, target_lang);
        let mut messages = vec![LlmMessage::system(system_prompt)];
        if !glossary_text.is_empty() {
            messages.push(LlmMessage::system(format!("Glossary:\n{}", glossary_text)));
        }
        if !context_before.is_empty() {
            messages.push(LlmMessage::assistant(format!("Previous context:\n{}", context_before)));
        }
        messages.push(LlmMessage::user(format!(
            "Translate the following text (direction: {}):\n\n{}",
            direction, source_text
        )));

        let request = LlmRequest {
            messages,
            extra_params: self.extra_params.clone(),
        };

        let result = self.llm.complete(request).await
            .map_err(|e| AppError::Internal(e))?;
        Ok(result)
    }

    async fn build_context_for_section(&self, section_id: &str) -> AppResult<String> {
        let section = crate::entities::chapter_sections::Entity::find_by_id(section_id)
            .one(&self.db)
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .ok_or_else(|| AppError::NotFound(format!("section {} not found", section_id)))?;

        crate::modules::translation::service::build_context_before_for_section(&self.db, &section).await
    }
}
```

- [ ] **Step 3: 编译验证**

Run: `cd server && cargo build 2>&1 | grep "^error"`
Expected: 错误在 jobs.rs 和 handlers，Task 5 修复。

---

### Task 5: 重写 jobs.rs 调用方式

**Files:**
- Modify: `server/src/modules/translation/jobs.rs`

- [ ] **Step 1: 修改 jobs.rs 的 import 和函数签名**

在 `jobs.rs` 顶部，替换旧的 import：

```rust
// 删除:
use crate::modules::translation::translate_impl::{TranslatorConfig, create_default_translator};
use crate::modules::translation::providers::build_provider;
use crate::modules::translation::rate_limiter::SharedLlmRateLimiter;

// 改为:
use crate::modules::translation::llm_client::LlmClient;
use crate::modules::translation::translate_impl::{TranslatorConfig, create_default_translator};
```

- [ ] **Step 2: 修改 translate_worker 和相关函数签名**

`translate_worker` 函数（约第 120-160 行）把 `llm_limiter: SharedLlmRateLimiter` 参数改为 `llm: LlmClient`：

```rust
// 旧:
llm_limiter: SharedLlmRateLimiter,
// 新:
llm: LlmClient,
```

同样修改 `poll_and_execute` 和两个 `execute_*` 函数的签名：把 `llm_limiter: &SharedLlmRateLimiter, provider_cfg: &LlmProviderConfig` 改为 `llm: &LlmClient`。

- [ ] **Step 3: 修改 execute_prefetch_chapters 内部（约第 377-391 行）**

替换旧的 provider 构建 + limiter acquire 逻辑：

```rust
// 旧:
let _permit = llm_limiter.acquire().await;
let translator_config = TranslatorConfig {
    db: db.clone(),
    user_id: job.user_id.clone(),
    novel_id: job.novel_id.clone(),
    provider: build_provider(provider_cfg),
    model: model.to_string(),
    temperature,
    extra_params: extra_params.clone(),
};
let translator = create_default_translator(translator_config);

// 新:
let translator_config = TranslatorConfig {
    db: db.clone(),
    user_id: job.user_id.clone(),
    novel_id: job.novel_id.clone(),
    llm: llm.clone(),
};
let translator = create_default_translator(translator_config);
```

注意：`model`、`temperature`、`provider_name` 变量的获取改为从 `llm.model()` 和 `llm.provider_name()` 读取。删除 `let model_cfg = config.resolve_model_config(None);` 相关变量。

- [ ] **Step 4: 修改 execute_retranslate_sections（约第 573-584 行）**

同 Step 3 的改法，替换 translator 构建逻辑。

- [ ] **Step 5: 修改 translate_worker 启动处的 LlmClient 创建**

在 `translate_worker` 函数中（约第 128-135 行），把 `let llm_limiter = ...` 改为创建 `LlmClient`：

```rust
// 旧:
let llm_limiter = Arc::new(LlmRateLimiter::new(...));

// 新: 从 config 创建 LlmClient
let llm_limiter_for_init = Arc::new(LlmRateLimiter::new(
    config.llm_rate_limit_burst,
    config.llm_rate_limit_per_min,
    config.llm_max_concurrency as usize,
));
let llm = LlmClient::from_provider_config(config.active_provider(), llm_limiter_for_init);
```

- [ ] **Step 6: 编译验证**

Run: `cd server && cargo build 2>&1 | grep "^error"`
Expected: 还有 handlers 中的调用点未修复。

---

### Task 6: 修改 handlers 调用点

**Files:**
- Modify: `server/src/modules/translation/handlers.rs`
- Modify: `server/src/modules/novel/handlers.rs`
- Modify: `server/src/state.rs`

- [ ] **Step 1: 在 AppState 中添加 LlmClient**

在 `server/src/state.rs` 中给 `AppState` 添加字段：

```rust
pub llm: crate::modules::translation::llm_client::LlmClient,
```

在 `AppState::new()` 中初始化：

```rust
let llm_rate_limiter = Arc::new(LlmRateLimiter::new(
    config.llm_rate_limit_burst,
    config.llm_rate_limit_per_min,
    config.llm_max_concurrency as usize,
));
let llm = crate::modules::translation::llm_client::LlmClient::from_provider_config(
    config.active_provider(),
    llm_rate_limiter.clone(),
);

// 保留 llm_rate_limiter 字段给 translate_worker 用（或也让 worker 从 llm.clone() 获取）
```

- [ ] **Step 2: 修改 handlers.rs 中的 detect_novel_language 调用**

在 `server/src/modules/translation/handlers.rs` 第 706-739 行的 `detect_novel_language` handler：

```rust
// 旧:
let provider_cfg = state.config.active_provider().clone();
let provider = super::providers::build_provider(&provider_cfg);
let detected = super::service::detect_novel_language(
    &state.db,
    &novel_id,
    provider.as_ref(),
    &model_cfg.model,
    model_cfg.temperature,
    &model_cfg.extra_params,
    Some(&state.llm_rate_limiter),
).await?;

// 新:
let detected = super::service::detect_novel_language(
    &state.db,
    &novel_id,
    &state.llm,
).await?;
```

- [ ] **Step 3: 修改 novel/handlers.rs 中的异步语言检测**

在 `server/src/modules/novel/handlers.rs` 约第 216-243 行的 tokio::spawn 块：

```rust
// 旧:
let provider_cfg = state.config.active_provider().clone();
let limiter = state.llm_rate_limiter.clone();
let provider = build_provider(&provider_cfg);
match detect_novel_language(&db, &novel_id, provider.as_ref(), &model_cfg.model, ...).await {

// 新:
let llm = state.llm.clone();
tokio::spawn(async move {
    match detect_novel_language(&db, &novel_id, &llm).await {
```

- [ ] **Step 4: 修改 jobs.rs 中 translate_worker 获取 LlmClient 的方式**

改为从 AppState 接收 `LlmClient`（或保留自行创建的方式）。根据 main.rs 中 translate_worker 的调用方式调整。

- [ ] **Step 5: 全量编译**

Run: `cd server && cargo build 2>&1 | grep "^error"`
Expected: 无编译错误。

- [ ] **Step 6: 运行测试**

Run: `cd server && cargo test 2>&1 | tail -10`
Expected: 所有测试通过。

---

### Task 7: 更新 example 并验证

**Files:**
- Modify: `server/examples/premium.rs`

- [ ] **Step 1: 确认 example 编译通过**

Run: `cd server && cargo build --example premium 2>&1 | grep "^error"`
Expected: 无错误。如果 example 中引用了旧类型，按新 API 修改。

- [ ] **Step 2: 最终全量验证**

Run: `cd server && cargo test 2>&1 | tail -15`
Expected: 所有测试通过。

- [ ] **Step 3: 提交**

```bash
git add -A
git commit -m "refactor: introduce LlmClient to unify LLM calls with transparent rate-limiting and retry"
```
