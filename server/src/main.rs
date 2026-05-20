pub mod app;
pub mod config;
pub mod db;
pub mod error;
pub mod state;

use state::AppState;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    // Init tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "elab_server=debug,tower_http=debug".into()),
        )
        .init();

    // Load config
    let cfg = config::Config::from_env();
    tracing::info!("config loaded");

    // Ensure data directories exist
    std::fs::create_dir_all(&cfg.upload_dir).expect("failed to create upload dir");
    std::fs::create_dir_all(&cfg.cover_dir).expect("failed to create cover dir");

    // Init database
    let pool = db::init_pool(&cfg.database_url)
        .await
        .expect("failed to initialize database");

    let state = AppState::new(pool, cfg.clone());

    // Build router
    let router = app::build_router(state);

    // Start server
    let addr = format!("{}:{}", cfg.app_host, cfg.app_port);
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
    tracing::info!("server listening on {}", addr);

    axum::serve(listener, router).await.unwrap();
}
