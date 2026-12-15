use common::config::Config;
use translate::provider_resolver::ProviderResolver;
use translate::worker::{CancelRegistry, JobQueue};
use sea_orm::DatabaseConnection;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    /// 按用户的「流水线装载」为各槽位组装 LlmClient；任务开始校验与 worker 执行共用（含 client 缓存）
    pub resolver: Arc<ProviderResolver>,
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
        resolver: Arc<ProviderResolver>,
        job_queue: Arc<JobQueue>,
        cancel_registry: CancelRegistry,
    ) -> Self {
        Self {
            db,
            config,
            resolver,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            job_queue,
            cancel_registry,
        }
    }
}
