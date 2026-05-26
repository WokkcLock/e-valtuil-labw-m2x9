use axum_test::TestServer;
use elab_server::admin::admin_create_user;
use elab_server::app::build_router;
use elab_server::config::Config;
use elab_server::state::AppState;
use sea_orm::SqlxSqliteConnector;
use serde_json::json;
use std::env;

async fn setup_test_server() -> TestServer {
    // Ensure SESSION_SECRET is set for Config::from_env
    if env::var("SESSION_SECRET").is_err() {
        // SAFETY: test-only, single-threaded setup
        unsafe {
            env::set_var("SESSION_SECRET", "e2e-test-secret");
        }
    }

    let pool = sqlx::SqlitePool::connect("sqlite::memory:")
        .await
        .expect("failed to connect to in-memory db");

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("failed to run migrations");

    let db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool.clone());
    let config = Config::from_env();
    let state = AppState::new(db, config);
    let router = build_router(state);

    TestServer::new(router)
}

// ── Test 1: Health check ─────────────────────────────────────────────

#[tokio::test]
async fn e2e_health_check() {
    let server = setup_test_server().await;

    let response = server.get("/api/v1/health").await;

    response.assert_status_ok();
    let body: serde_json::Value = response.json();
    assert_eq!(body["code"], 0);
    assert_eq!(body["data"]["status"], "ok");
}

// ── Test 2: Admin create user + login ────────────────────────────────

#[tokio::test]
async fn e2e_admin_create_and_login() {
    if env::var("SESSION_SECRET").is_err() {
        // SAFETY: test-only, single-threaded setup
        unsafe {
            env::set_var("SESSION_SECRET", "e2e-test-secret");
        }
    }

    let pool = sqlx::SqlitePool::connect("sqlite::memory:")
        .await
        .expect("failed to connect to in-memory db");

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .expect("failed to run migrations");

    // Create user directly via admin function
    let test_email = "e2e-user@example.com";
    let test_password = "test-password-123";
    let db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool.clone());
    admin_create_user(&db, test_email, test_password)
        .await
        .expect("failed to create test user");

    let config = Config::from_env();
    let state = AppState::new(db, config);
    let server = TestServer::new(build_router(state));

    // Login with the created user
    let response = server
        .post("/api/v1/auth/login")
        .json(&json!({
            "email": test_email,
            "password": test_password,
        }))
        .await;

    response.assert_status_ok();

    let body: serde_json::Value = response.json();
    assert_eq!(body["code"], 0, "login should succeed with code 0");
    assert_eq!(
        body["data"]["user"]["email"], test_email,
        "response email should match"
    );

    // Verify set-cookie header contains elab_session=
    let set_cookie_header = response
        .headers()
        .get("set-cookie")
        .expect("set-cookie header should be present");
    let set_cookie = set_cookie_header
        .to_str()
        .expect("set-cookie should be valid utf-8");
    assert!(
        set_cookie.contains("elab_session="),
        "set-cookie should contain 'elab_session=', got: {}",
        set_cookie
    );
}

// ── Test 3: Novel list requires auth ─────────────────────────────────

#[tokio::test]
async fn e2e_novel_list_requires_auth() {
    let server = setup_test_server().await;

    let response = server.get("/api/v1/novels").await;

    response.assert_status_unauthorized();
    let body: serde_json::Value = response.json();
    assert_eq!(body["code"], 40100);
}

// ── Test 4: Reader endpoints require auth ─────────────────────────────

#[tokio::test]
async fn e2e_reader_endpoints_require_auth() {
    let server = setup_test_server().await;

    // GET /api/v1/novels/{id}/toc without auth
    let response = server.get("/api/v1/novels/fake-id/toc").await;
    response.assert_status_unauthorized();
    let body: serde_json::Value = response.json();
    assert_eq!(body["code"], 40100);

    // GET /api/v1/novels/{id}/progress without auth
    let response = server.get("/api/v1/novels/fake-id/progress").await;
    response.assert_status_unauthorized();
    let body: serde_json::Value = response.json();
    assert_eq!(body["code"], 40100);
}
