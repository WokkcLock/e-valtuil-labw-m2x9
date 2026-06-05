use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use crate::error::AppResult;

/// Agent 上下文：每次 agent 调用接收的输入
#[derive(Debug, Clone)]
pub struct AgentContext {
    pub prompt: String,
    pub metadata: serde_json::Value,
}

/// Agent 输出：每次 agent 调用产生的结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentOutput {
    pub content: String,
    pub metadata: serde_json::Value,
}

/// 固定职责 agent trait。所有精翻 agent 实现此 trait。
#[async_trait]
pub trait TranslationAgent: Send + Sync {
    async fn run(&self, ctx: &AgentContext) -> AppResult<AgentOutput>;
    fn role(&self) -> &str;
}

/// section 翻译 agent（骨架）
pub struct TranslatorAgent;

#[async_trait]
impl TranslationAgent for TranslatorAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("TranslatorAgent: 调用 LLM 翻译 section")
    }
    fn role(&self) -> &str { "translator" }
}

/// QA 检查 agent（骨架，程序优先）
pub struct QaAgent;

#[async_trait]
impl TranslationAgent for QaAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("QaAgent: 检查段落数/schema/术语/引号/长度/漏译")
    }
    fn role(&self) -> &str { "qa" }
}

/// 修复 agent（骨架）
pub struct RepairAgent;

#[async_trait]
impl TranslationAgent for RepairAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("RepairAgent: QA 失败时定向修复")
    }
    fn role(&self) -> &str { "repair" }
}

/// 章级审校 agent（骨架）
pub struct ReviewerAgent;

#[async_trait]
impl TranslationAgent for ReviewerAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("ReviewerAgent: 整章人称/称谓/口吻/专名一致性审校")
    }
    fn role(&self) -> &str { "reviewer" }
}

/// 术语裁决 agent（骨架）
pub struct GlossaryCuratorAgent;

#[async_trait]
impl TranslationAgent for GlossaryCuratorAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("GlossaryCuratorAgent: 章内术语提案裁决")
    }
    fn role(&self) -> &str { "glossary_curator" }
}

/// 全书 bootstrap agent（骨架）
pub struct BootstrapAgent;

#[async_trait]
impl TranslationAgent for BootstrapAgent {
    async fn run(&self, _ctx: &AgentContext) -> AppResult<AgentOutput> {
        todo!("BootstrapAgent: 扫全书抽人物表/专名表/文风/摘要")
    }
    fn role(&self) -> &str { "bootstrap" }
}
