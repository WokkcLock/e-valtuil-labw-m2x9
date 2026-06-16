use crate::config::Config;
use crate::middleware::rate_limit::RateLimiter;
use crate::modules::translation::events::EventBus;
use crate::modules::translation::llm_client::LlmClient;
use sea_orm::DatabaseConnection;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub rate_limiter: Arc<RateLimiter>,
    pub llm: Arc<LlmClient>,
    pub cancel_token: tokio_util::sync::CancellationToken,
    pub event_bus: EventBus,
}

impl AppState {
    pub fn new(db: DatabaseConnection, config: Config) -> Self {
        let rate_limiter = Arc::new(RateLimiter::new(
            config.rate_limit_login_per_min,
            config.rate_limit_upload_per_min,
            config.rate_limit_translate_per_min,
        ));

        let llm = Arc::new(LlmClient::from_provider_config(config.active_provider()));

        Self {
            db,
            config: Arc::new(config),
            rate_limiter,
            llm,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            event_bus: EventBus::new(256),
        }
    }
}
