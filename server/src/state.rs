use crate::config::Config;
use crate::middleware::rate_limit::RateLimiter;
use crate::modules::translation::cache::TranslationCache;
use sea_orm::DatabaseConnection;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub translation_cache: Arc<TranslationCache>,
    pub rate_limiter: Arc<RateLimiter>,
    pub cancel_token: tokio_util::sync::CancellationToken,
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

        Self {
            db,
            config: Arc::new(config),
            translation_cache,
            rate_limiter,
            cancel_token: tokio_util::sync::CancellationToken::new(),
        }
    }
}
