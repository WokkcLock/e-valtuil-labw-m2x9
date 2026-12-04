//! 前端 API 契约守卫测试。
//!
//! 目的：保证重构/演进 `translate` 或 `common` 时，不会无意破坏与 `web/src/api/*` 约定的
//! HTTP 路径、方法、核心响应 DTO 字段与统一响应信封 `{ code, message, data }`。

use std::collections::HashMap;
use std::sync::Arc;

use api::{ApiDoc, AppState, build_api_router};
use axum_test::TestServer;
use common::config::{Config, LlmProviderConfig, ProviderKind};
use serde_json::Value;
use translate::worker::{CancelRegistry, JobQueue};
use utoipa::OpenApi;

fn test_config() -> Config {
    let mut providers = HashMap::new();
    providers.insert(
        "test".to_string(),
        LlmProviderConfig {
            kind: ProviderKind::OpenaiChat,
            api_key: "test-key".into(),
            base_url: "http://127.0.0.1:9/v1".into(),
            timeout_seconds: 10,
            stream: false,
            default_model: "test-model".into(),
            default_temperature: 0.3,
            models: HashMap::new(),
            bootstrap_segment_size: 20000,
            translation_segment_size: 8000,
            rate_limit_per_min: None,
            max_concurrency: None,
        },
    );

    Config {
        log_level: "warn".into(),
        app_host: "127.0.0.1".into(),
        app_port: 0,
        app_base_url: "http://localhost:5173".into(),
        database_url: "sqlite::memory:".into(),
        upload_dir: std::env::temp_dir().join("elab-api-test-uploads").to_string_lossy().into(),
        cover_dir: std::env::temp_dir().join("elab-api-test-covers").to_string_lossy().into(),
        session_ttl_seconds: 3600,
        session_cookie_secure: false,
        auth_registration_enabled: false,
        auth_verify_code_ttl_seconds: 600,
        auth_verify_code_resend_cooldown_seconds: 60,
        auth_verify_code_max_attempts: 5,
        smtp_host: String::new(),
        smtp_port: 587,
        smtp_username: String::new(),
        smtp_password: String::new(),
        smtp_from: String::new(),
        smtp_use_starttls: true,
        llm_active_provider: "test".into(),
        llm_providers: providers,
        cache_l1_capacity: 100,
        cache_l1_ttl_seconds: 60,
        cache_l1_enabled: false,
        section_split_target_scalar_count: 1000,
        upload_max_mb: 50,
        rate_limit_login_per_min: 10,
        rate_limit_upload_per_min: 20,
        rate_limit_translate_per_min: 60,
        translation_target_language: "Chinese Simplified".into(),
        active_pipeline: "bootstrap_qa".into(),
        app_cors_allow_any: true,
        premium_worker_count: 1,
        log_file: "test.log".into(),
    }
}

async fn spawn_test_server() -> TestServer {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir().join(format!("elab_api_contract_{nanos}.db"));
    let db_url = format!("sqlite:{}?mode=rwc", db_path.display());
    let db = common::db::init_db(&db_url)
        .await
        .expect("init contract test db");
    let cfg = Arc::new(test_config());
    let queue = Arc::new(JobQueue::spawn(1, |_id| async {}));
    let cancel_registry: CancelRegistry = Arc::new(tokio::sync::RwLock::new(Default::default()));
    let state = AppState::new(db, cfg, queue, cancel_registry);
    let router = build_api_router(state);
    TestServer::new(router)
}

#[test]
fn openapi_contract_contains_all_frontend_endpoints() {
    let doc: Value = serde_json::to_value(ApiDoc::openapi()).expect("serialize openapi");
    let paths = doc["paths"].as_object().expect("openapi paths object");

    // 对齐 web/src/api/{auth,novels,reader,tasks}.ts 依赖的全部路径与方法
    let required: &[(&str, &[&str])] = &[
        ("/api/v1/auth/register/send-code", &["post"]),
        ("/api/v1/auth/register", &["post"]),
        ("/api/v1/auth/login", &["post"]),
        ("/api/v1/auth/logout", &["post"]),
        ("/api/v1/auth/session", &["get"]),
        ("/api/v1/auth/public-config", &["get"]),
        ("/api/v1/novels", &["get"]),
        ("/api/v1/novels/upload", &["post"]),
        ("/api/v1/novels/{novel_id}", &["get", "delete"]),
        ("/api/v1/novels/{novel_id}/cover", &["get"]),
        ("/api/v1/novels/{novel_id}/download", &["get"]),
        ("/api/v1/novels/{novel_id}/folder", &["patch"]),
        ("/api/v1/folders", &["get", "post"]),
        ("/api/v1/folders/{folder_id}", &["delete"]),
        ("/api/v1/novels/{novel_id}/toc", &["get"]),
        ("/api/v1/translation/chapter/{chapter_id}", &["get"]),
        ("/api/v1/novels/{novel_id}/progress", &["get", "put"]),
        ("/api/v1/tasks", &["post"]),
        ("/api/v1/tasks/page", &["get"]),
        ("/api/v1/tasks/{id}", &["get", "delete"]),
        ("/api/v1/tasks/{id}/cancel", &["post"]),
    ];

    for (path, methods) in required {
        let item = paths
            .get(*path)
            .unwrap_or_else(|| panic!("missing contract path: {path}"));
        let obj = item.as_object().expect("path item object");
        for m in *methods {
            assert!(
                obj.contains_key(*m),
                "missing HTTP method {m} on contract path {path}"
            );
        }
    }

    // 校验前端强依赖的核心响应 DTO 字段
    let schemas = doc["components"]["schemas"]
        .as_object()
        .expect("components.schemas object");

    let required_fields: &[(&str, &[&str])] = &[
        ("NovelListItem", &["id", "title", "author", "cover_path", "folder_id"]),
        ("TocItem", &["id", "chapter_idx", "title", "translation_status"]),
        ("ChapterResponse", &["id", "chapter_idx", "title", "translation_text", "total_chapters"]),
        ("ProgressResponse", &["novel_id", "section_idx", "scroll_y", "updated_at"]),
        ("StartBody", &["novel_id"]),
    ];

    for (schema_name, fields) in required_fields {
        let props = schemas
            .get(*schema_name)
            .unwrap_or_else(|| panic!("missing schema {schema_name}"))["properties"]
            .as_object()
            .unwrap_or_else(|| panic!("schema {schema_name} missing properties"));
        for field in *fields {
            assert!(
                props.contains_key(*field),
                "schema {schema_name} missing required frontend field `{field}`"
            );
        }
    }
}

#[tokio::test]
async fn http_contract_health_openapi_and_auth_guards() {
    let server = spawn_test_server().await;

    // 1. Health check 统一信封
    let resp = server.get("/api/v1/health").await;
    resp.assert_status_ok();
    let body: Value = resp.json();
    assert_eq!(body["code"], 0);
    assert_eq!(body["message"], "ok");
    assert_eq!(body["data"]["status"], "ok");

    // 2. OpenAPI JSON 可访问
    let spec_resp = server.get("/api-docs/openapi.json").await;
    spec_resp.assert_status_ok();
    let spec: Value = spec_resp.json();
    assert!(spec["paths"].as_object().unwrap().contains_key("/api/v1/tasks"));

    // 3. 公开配置接口无需登录
    let pub_resp = server.get("/api/v1/auth/public-config").await;
    pub_resp.assert_status_ok();
    let pub_body: Value = pub_resp.json();
    assert_eq!(pub_body["code"], 0);
    assert_eq!(pub_body["data"]["registration_enabled"], false);

    // 4. 受保护接口未登录返回 401 + 统一错误码 40100
    for protected in ["/api/v1/novels", "/api/v1/folders", "/api/v1/tasks/page"] {
        let r = server.get(protected).await;
        r.assert_status_unauthorized();
        let j: Value = r.json();
        assert_eq!(j["code"], 40100, "path {protected} should return code 40100");
        assert!(j["data"].is_null());
    }
}
