pub mod agents;
pub mod context;
pub mod orchestrator;
pub mod bootstrap;
pub mod segment;
pub mod types;

use std::sync::Arc;

use sea_orm::DatabaseConnection;

use crate::config::Config;
use crate::error::AppResult;
use crate::modules::translation::llm_client::LlmClient;
use crate::modules::translation::premium::bootstrap::BootStrapNode;

/// 精翻 pipeline 入口
pub struct PremiumPipeline {
    db: DatabaseConnection,
    llm_client: Arc<LlmClient>,
    config: Arc<Config>,
}

impl PremiumPipeline {
    pub fn new (db: DatabaseConnection, config: Arc<Config>, llm_client: Arc<LlmClient>) -> Self {
        PremiumPipeline {db, config, llm_client}
    }
    /// 从 backend-config.toml 初始化：读取配置 → 连接 DB → 创建 LlmClient
    pub async fn run(&self, novel_id: &str) -> AppResult<()> {
        self.bootstrap(novel_id).await?;
        let orch = orchestrator::Orchestrator::new(
            self.db.clone(),
            Arc::clone(&self.llm_client),
            Arc::clone(&self.config),
        );
        orch.run_chapter_loop(novel_id).await?;
        Ok(())
    }

    /// 全书 bootstrap
    pub async fn bootstrap(&self, novel_id: &str) -> AppResult<()> {
        let node = BootStrapNode::new(
            self.db.clone(),
            Arc::clone(&self.llm_client),
            Arc::clone(&self.config),
        );
        // TODO: 当前直接以 novel_id 创建临时 job 行运行，接入主流程后改为从 translation_jobs 读取
        node.do_bootstrap(novel_id).await?;
        Ok(())
    }
}
