use axum_test::TestServer;
use elab_server::app::build_router;
use elab_server::config::Config;
use elab_server::state::AppState;
use sea_orm::SqlxSqliteConnector;

async fn setup_test_server() -> TestServer {
    let pool = sqlx::SqlitePool::connect("sqlite::memory:")
        .await
        .expect("failed to connect to test db");

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("failed to run migrations");

    let db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool.clone());
    let config = Config::load().expect("failed to load backend-config.toml");

    let state = AppState::new(db, config);
    let router = build_router(state);

    TestServer::new(router)
}

#[tokio::test]
async fn test_health_check() {
    let server = setup_test_server().await;

    let response = server.get("/api/v1/health").await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["code"], 0);
    assert_eq!(body["message"], "ok");
    assert_eq!(body["data"]["status"], "ok");
}
