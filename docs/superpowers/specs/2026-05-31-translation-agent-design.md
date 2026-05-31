# Translation Agent 重构设计

> 分支: `feat/agent-refactor`
> 目标: 将 Worker 路径的 LLM 翻译调用从函数式架构重构为 Agent 架构，定义清晰的输入输出接口，便于自定义 Agent 内部实现。

## 背景与动机

当前翻译路径 1（Worker 异步翻译）通过 `TranslationService::translate_section()` 和 `translate_title()` 函数完成。这些函数内部耦合了上下文构建、术语表查询、LLM 调用等逻辑。

重构目标：将翻译能力抽象为 Agent，由调用方 (jobs.rs) 只负责调度和副作用（缓存、事件），Agent 负责翻译的核心逻辑（上下文构建 + LLM 调用）。这样可以在不修改调度层的前提下，自由定制 Agent 内部行为。

## 接口设计

### AgentKind Enum

```rust
pub enum AgentKind {
    Default(DefaultTranslationAgent),
    // 在此添加自定义变体（如 ReactTranslator）
}

impl AgentKind {
    pub async fn translate(
        &self,
        inputs: HashMap<String, String>,  // id -> source_text
        source_lang: &str,
        target_lang: &str,
    ) -> AppResult<HashMap<String, String>> {
        match self {
            AgentKind::Default(a) => a.translate(inputs, source_lang, target_lang).await,
            // AgentKind::ReactTranslator(a) => a.translate(inputs, source_lang, target_lang).await,
        }
    }
}
```

**输入**：`HashMap<String, String>` — key 是 section_id 或 chapter_id（两者前缀不同，不冲突），value 是原文。

**输出**：`AppResult<HashMap<String, String>>` — 成功时 key 与输入一一对应，value 是译文。失败时整体 Err。

### AgentConfig（工厂参数）

```rust
pub struct AgentConfig {
    pub db: DatabaseConnection,
    pub user_id: String,
    pub novel_id: String,
    pub provider: Box<dyn TranslateProvider>,
    pub model: String,
    pub temperature: f32,
    pub extra_params: serde_json::Value,
}
```

### 工厂函数

```rust
pub fn create_default_agent(config: AgentConfig) -> AgentKind {
    AgentKind::Default(DefaultTranslationAgent::new(config))
}
```

## 职责划分

| 职责 | 归属 | 说明 |
|------|------|------|
| 上下文构建 | Agent | Agent 内部查询 DB 获取前一 section 末尾文本等 |
| 术语表查询 | Agent | Agent 内部查询 glossary 构建 prompt |
| LLM 调用 | Agent | Agent 内部调用 provider.translate() |
| 重试逻辑 | Agent | Agent 内部决定是否重试、如何重试 |
| 缓存检查 | 调用方 | 调用 agent 前过滤已缓存项 |
| 缓存写入 | 调用方 | agent 返回后写入缓存 |
| 限流 | 调用方 | 调用 agent 前获取 permit |
| 事件发布 | 调用方 | agent 返回后批量发布 SSE 事件 |
| 进度追踪 | 调用方 | 每批 agent 调用完成后更新 job 进度 |
| DB 写入 (translated_title) | 调用方 | agent 返回后更新 chapters 表 |
| failed_ids 标记 | 调用方 | agent 返回 Err 时整批标记 |

## 调用方集成流程 (jobs.rs 改造)

```
execute_prefetch_chapters(chapter_ids, ...):
  for each chapter:
    1. 加载 chapter + sections
    2. 缓存检查 → 过滤已缓存 sections
    3. inputs = { chapter_id: title? } ∪ { section_id: source_text }
    4. 若 inputs 非空:
       agent = create_default_agent(config)
       result = agent.translate(inputs, source_lang, target_lang)
    5. 成功 → 写缓存 + 更新 translated_title + 批量发布事件
    6. 失败 → 整批 chapter_id 标记 failed_ids
    7. 更新 job 进度

execute_retranslate_sections(section_ids, ...):
  1. 加载 sections + 对应 chapter titles
  2. 缓存跳过（retranslate 强制刷新，不检查缓存）
  3. inputs = { chapter_id: title } ∪ { section_id: source_text }
  4. agent.translate(inputs, ...)
  5. 成功 → 写缓存 + 更新 translated_title + 批量发布事件
  6. 失败 → 整批 section_ids 标记 failed_ids
```

## DefaultTranslationAgent 默认实现

封装当前 `TranslationService` 的核心逻辑：

```
DefaultTranslationAgent.translate(inputs, source_lang, target_lang):
  1. 将 inputs 分为 titles (chapter_id) 和 sections (section_id)
  2. 查询术语表 → build_glossary_text()
  3. 对每个 section:
     - 查询上下文 (前一 section 末尾 500 字符)
     - 构建 system_prompt + glossary + context
     - 调用 provider.translate()（内含重试逻辑）
  4. 对每个 title:
     - 构建 title 专用 prompt
     - 调用 provider.translate()
  5. 合并结果为 HashMap<String, String> 返回
```

## 文件变更清单

| 文件 | 操作 | 说明 |
|------|------|------|
| `src/modules/translation/agent.rs` | 新增 | AgentKind enum + AgentConfig + DefaultTranslationAgent + 工厂函数 |
| `src/modules/translation/mod.rs` | 修改 | 添加 `pub mod agent;` |
| `src/modules/translation/jobs.rs` | 修改 | 两个 execute 函数改用 agent |
| `src/modules/translation/service.rs` | 修改 | translate_section/translate_title 供 DefaultTranslationAgent 内部调用 |

**不涉及**：handlers.rs、cache.rs、providers/、前端代码。

## 不在范围内

- 路径 2（语言检测 `detect_novel_language`）不纳入本次重构
- 缓存层（cache.rs）接口不变
- Provider 层（TranslateProvider trait）不变
- 前端代码不变
