use crate::config::Config;
use crate::middleware::rate_limit::RateLimiter;
use crate::modules::translation::cache::TranslationCache;
use sqlx::SqlitePool;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: Arc<Config>,
    pub translation_cache: Arc<TranslationCache>,
    pub rate_limiter: Arc<RateLimiter>,
    pub cancel_token: tokio_util::sync::CancellationToken,
}

impl AppState {
    pub fn new(pool: SqlitePool, config: Config) -> Self {
        let translation_cache = Arc::new(TranslationCache::new(
            pool.clone(),
            config.cache_l1_capacity,
            config.cache_l1_ttl_seconds,
        ));

        let rate_limiter = Arc::new(RateLimiter::new(
            config.rate_limit_login_per_min,
            config.rate_limit_upload_per_min,
            config.rate_limit_translate_per_min,
        ));

        Self {
            pool,
            config: Arc::new(config),
            translation_cache,
            rate_limiter,
            cancel_token: tokio_util::sync::CancellationToken::new(),
        }
    }
}
