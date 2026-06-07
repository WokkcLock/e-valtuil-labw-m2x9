pub mod agents;
pub mod context;
pub mod orchestrator;
pub mod bootstrap;

use sea_orm::DatabaseConnection;
use crate::{error::AppResult, modules::translation::premium::bootstrap::BootStrapNode};

/// 精翻 pipeline 入口
pub struct PremiumPipeline {
    db: DatabaseConnection,
}

impl PremiumPipeline {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    /// 启动精翻流程
    pub async fn run(&self, novel_id: &str) -> AppResult<()> {
        self.bootstrap(novel_id).await?;
        let _orchestrator = orchestrator::Orchestrator::new(self.db.clone());
        // orchestrator.run_chapter_loop(novel_id).await?;
        todo!("PremiumPipeline::run")
    }

    /// 全书 bootstrap
    async fn bootstrap(&self, _novel_id: &str) -> AppResult<()> {

        todo!("bootstrap: 全书分析")
    }
}
