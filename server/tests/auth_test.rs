use axum_test::TestServer;
use elab_server::app::build_router;
use elab_server::config::Config;
use elab_server::state::AppState;
use sea_orm::SqlxSqliteConnector;
use serde_json::json;

async fn setup() -> TestServer {
    let pool = sqlx::SqlitePool::connect("sqlite::memory:").await.unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    let db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool.clone());
    let config = Config::load().expect("failed to load backend-config.toml");
    let state = AppState::new(db, config);
    TestServer::new(build_router(state))
}

#[tokio::test]
async fn test_health_still_works() {
    let server = setup().await;
    let resp = server.get("/api/v1/health").await;
    resp.assert_status_ok();
    let body: serde_json::Value = resp.json();
    assert_eq!(body["code"], 0);
}

#[tokio::test]
async fn test_register_disabled_by_default() {
    let server = setup().await;
    let resp = server
        .post("/api/v1/auth/register/send-code")
        .json(&json!({"email": "test@example.com"}))
        .await;
    resp.assert_status_forbidden();
    let body: serde_json::Value = resp.json();
    assert_eq!(body["code"], 40300);
}

#[tokio::test]
async fn test_login_unknown_user() {
    let server = setup().await;
    let resp = server
        .post("/api/v1/auth/login")
        .json(&json!({"email": "nobody@example.com", "password": "password123"}))
        .await;
    resp.assert_status_unauthorized();
}

#[tokio::test]
async fn test_logout_without_session() {
    let server = setup().await;
    let resp = server.post("/api/v1/auth/logout").await;
    resp.assert_status_ok();
}

#[tokio::test]
async fn test_session_without_cookie() {
    let server = setup().await;
    let resp = server.get("/api/v1/auth/session").await;
    resp.assert_status_unauthorized();
}
