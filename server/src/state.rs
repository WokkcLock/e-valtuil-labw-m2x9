use crate::config::Config;
use crate::modules::translation::cache::TranslationCache;
use sqlx::SqlitePool;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    pub config: Arc<Config>,
    pub translation_cache: Arc<TranslationCache>,
}

impl AppState {
    pub fn new(pool: SqlitePool, config: Config) -> Self {
        let translation_cache = Arc::new(TranslationCache::new(
            pool.clone(),
            config.cache_l1_capacity,
            config.cache_l1_ttl_seconds,
        ));

        Self {
            pool,
            config: Arc::new(config),
            translation_cache,
        }
    }
}
