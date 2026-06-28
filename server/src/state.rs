use crate::config::Config;
use crate::modules::translation::llm_client::LlmClient;
use crate::modules::translation::worker::{CancelRegistry, JobQueue};
use sea_orm::DatabaseConnection;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub llm: Arc<LlmClient>,
    pub cancel_token: tokio_util::sync::CancellationToken,
    /// premium job 队列：HTTP handler 入队、worker 消费
    pub job_queue: Arc<JobQueue>,
    /// per-job 取消令牌注册表：cancel 接口按 job_id 触发取消
    pub cancel_registry: CancelRegistry,
}

impl AppState {
    pub fn new(
        db: DatabaseConnection,
        config: Arc<Config>,
        job_queue: Arc<JobQueue>,
        cancel_registry: CancelRegistry,
    ) -> Self {
        let arc_config = config;
        let arc_config_clone = Arc::clone(&arc_config);
        let llm = Arc::new(LlmClient::with_provider_default_model(
            arc_config.active_provider(),
        ));

        Self {
            db,
            config: arc_config_clone,
            llm,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            job_queue,
            cancel_registry,
        }
    }
}
