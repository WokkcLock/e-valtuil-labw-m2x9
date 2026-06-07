use crate::config::Config;
use crate::middleware::rate_limit::RateLimiter;
use crate::modules::translation::cache::TranslationCache;
use crate::modules::translation::events::EventBus;
use crate::modules::translation::llm_client::LlmClient;
use crate::modules::translation::rate_limiter::{LlmRateLimiter, SharedLlmRateLimiter};
use sea_orm::DatabaseConnection;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub translation_cache: Arc<TranslationCache>,
    pub rate_limiter: Arc<RateLimiter>,
    pub llm_rate_limiter: SharedLlmRateLimiter,
    pub llm: Arc<LlmClient>,
    pub cancel_token: tokio_util::sync::CancellationToken,
    pub event_bus: EventBus,
}

impl AppState {
    pub fn new(db: DatabaseConnection, config: Config) -> Self {
        let translation_cache = Arc::new(TranslationCache::new(
            db.clone(),
            config.cache_l1_enabled,
            config.cache_l1_capacity,
            config.cache_l1_ttl_seconds,
        ));

        let rate_limiter = Arc::new(RateLimiter::new(
            config.rate_limit_login_per_min,
            config.rate_limit_upload_per_min,
            config.rate_limit_translate_per_min,
        ));

        let llm_rate_limiter = Arc::new(LlmRateLimiter::new(
            config.llm_rate_limit_burst,
            config.llm_rate_limit_per_min,
            config.llm_max_concurrency as usize,
        ));

        let llm = Arc::new(LlmClient::from_provider_config(
            config.active_provider(),
            llm_rate_limiter.clone(),
        ));

        Self {
            db,
            config: Arc::new(config),
            translation_cache,
            rate_limiter,
            llm_rate_limiter,
            llm,
            cancel_token: tokio_util::sync::CancellationToken::new(),
            event_bus: EventBus::new(256),
        }
    }
}
