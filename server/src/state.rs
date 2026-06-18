use crate::config::Config;
use crate::modules::translation::events::EventBus;
use crate::modules::translation::llm_client::LlmClient;
use sea_orm::DatabaseConnection;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub config: Arc<Config>,
    pub llm: Arc<LlmClient>,
    pub cancel_token: tokio_util::sync::CancellationToken,
    pub event_bus: EventBus,
}

impl AppState {
    pub fn new(db: DatabaseConnection, config: Arc<Config>) -> Self {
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
            event_bus: EventBus::new(256),
        }
    }
}
