//! 前端 API 契约守卫测试。
//!
//! 目标：保证重构/演进 `translate` 或 `common` 时，不会无意破坏与 `web/src/api/*` 约定的
//! HTTP 路径、方法、核心响应 DTO 字段与统一响应信封 `{ code, message, data }`。
//!
//! 前端操作流水线相关的契约（任务模式、流水线列表、术语表、章节概况）在子模块 `pipeline_ui` 里，
//! 账户管理（管理员建号 / 重置密码）在子模块 `account_admin` 里，共用本文件的测试服务器与登录夹具。

// `tests/` 下的顶层 .rs 都会被 Cargo 当成独立的集成测试；放进子目录并显式指定路径，
// 让它只作为本 crate 的子模块参与编译。
#[path = "contract/pipeline_ui.rs"]
mod pipeline_ui;
#[path = "contract/account_admin.rs"]
mod account_admin;

use std::sync::Arc;

use api::{ApiDoc, AppState, build_api_router};
use axum_test::TestServer;
use axum_test::http::header::COOKIE;
use axum_test::http::Method;
use common::config::{Config, LlmApiTypes, LlmProviderConfig};
use serde_json::Value;
use translate::llm_client::LlmClient;
use translate::provider_resolver::ProviderResolver;
use translate::worker::{CancelRegistry, JobQueue};
use utoipa::OpenApi;

fn test_config() -> Config {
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
        cache_l1_capacity: 100,
        cache_l1_ttl_seconds: 60,
        cache_l1_enabled: false,
        section_split_target_scalar_count: 1000,
        upload_max_mb: 50,
        rate_limit_login_per_min: 10,
        rate_limit_upload_per_min: 20,
        rate_limit_translate_per_min: 60,
        translation_target_language: "Chinese Simplified".into(),
        llm_api_types: LlmApiTypes::default(),
        app_cors_allow_any: true,
        premium_worker_count: 1,
        log_file: "test.log".into(),
    }
}

/// 契约测试不接真实 LLM：所有槽位共用一个指向空端点的 client（任务不会真的执行到调用）。
fn fixed_resolver() -> Arc<ProviderResolver> {
    Arc::new(ProviderResolver::fixed(Arc::new(
        LlmClient::with_provider_default_model(LlmProviderConfig {
            base_url: "http://127.0.0.1:9/v1".into(),
            api_key: "test-key".into(),
            default_model: "test-model".into(),
            timeout_seconds: 10,
            ..Default::default()
        }),
    )))
}

async fn get_json_auth(server: &TestServer, url: &str, cookie: &str) -> (u16, Value) {
    let resp = server.get(url).add_header(COOKIE, cookie).await;
    (resp.status_code().as_u16(), resp.json())
}

async fn send_json(
    server: &TestServer,
    method: Method,
    url: &str,
    cookie: &str,
    body: Value,
) -> (u16, Value) {
    let resp = server
        .method(method, url)
        .add_header(COOKIE, cookie)
        .json(&body)
        .await;
    (resp.status_code().as_u16(), resp.json())
}

async fn delete_json(server: &TestServer, url: &str, cookie: &str) -> (u16, Value) {
    let resp = server.delete(url).add_header(COOKIE, cookie).await;
    (resp.status_code().as_u16(), resp.json())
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
    let state = AppState::new(db, cfg, fixed_resolver(), queue, cancel_registry);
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
        ("/api/v1/admin/users", &["get", "post"]),
        ("/api/v1/admin/users/{id}/password", &["post"]),
        ("/api/v1/novels", &["get"]),
        ("/api/v1/novels/upload", &["post"]),
        ("/api/v1/novels/{novel_id}", &["get", "delete"]),
        ("/api/v1/novels/{novel_id}/cover", &["get"]),
        ("/api/v1/novels/{novel_id}/assets/{asset_name}", &["get"]),
        ("/api/v1/novels/{novel_id}/download", &["get"]),
        ("/api/v1/novels/{novel_id}/folder", &["patch"]),
        ("/api/v1/folders", &["get", "post"]),
        ("/api/v1/folders/{folder_id}", &["delete"]),
        ("/api/v1/novels/{novel_id}/toc", &["get"]),
        ("/api/v1/pipelines", &["get"]),
        ("/api/v1/novels/{novel_id}/pipelines/{pipeline_name}/glossary", &["get", "put"]),
        ("/api/v1/novels/{novel_id}/pipelines/{pipeline_name}/glossary/{term_id}", &["delete"]),
        ("/api/v1/llm/api-types", &["get"]),
        ("/api/v1/llm/providers", &["get", "post"]),
        ("/api/v1/llm/providers/{id}", &["put", "delete"]),
        ("/api/v1/llm/providers/{id}/test", &["post"]),
        ("/api/v1/llm/bindings", &["get"]),
        ("/api/v1/llm/bindings/{pipeline_name}", &["put"]),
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
        (
            "NovelListItem",
            &[
                "id",
                "title",
                "author",
                "cover_path",
                "folder_id",
                "chapter_total",
                "translations",
            ],
        ),
        ("NovelDetail", &["id", "title", "chapter_total", "translations"]),
        ("PipelineChapterSummary", &["pipeline_name", "chapter_total", "chapter_translated", "chapter_pending"]),
        ("PipelineListResponse", &["active", "items"]),
        (
            "PipelineItem",
            &["name", "description", "actions", "capabilities", "slots", "configured"],
        ),
        ("PipelineAction", &["key", "label", "description"]),
        ("PipelineCapabilities", &["glossary", "glossary_editable"]),
        (
            "GlossaryResponse",
            &["novel_id", "pipeline", "terms", "editable"],
        ),
        ("GlossaryTerm", &["id", "source", "target", "note", "origin"]),
        ("GlossaryTermInput", &["source", "target"]),
        ("TocResponse", &["pipeline", "items", "total"]),
        (
            "TocItem",
            &["id", "chapter_idx", "title", "translation_status"],
        ),
        (
            "ChapterResponse",
            &[
                "id",
                "chapter_idx",
                "title",
                "translation_text",
                "total_chapters",
                "translation_status",
                "pipeline_name",
                "chapter_kind",
                "doc",
            ],
        ),
        ("RenderDoc", &["schema_version", "kind", "title", "translated_title", "translated", "blocks", "footnotes"]),
        ("RenderBlock", &["idx", "type", "source_html", "translation_html", "absorbed"]),
        ("RenderFootnote", &["id", "source_html", "translation_html"]),
        (
            "ProgressResponse",
            &["novel_id", "section_idx", "scroll_y", "updated_at"],
        ),
        ("StartBody", &["novel_id", "pipeline_name", "mode"]),
        (
            "StartResponse",
            &["job_id", "status", "pipeline_name", "mode", "reused"],
        ),
        ("TaskProgress", &["unit", "done", "total"]),
        (
            "TaskDetail",
            &[
                "job_id",
                "status",
                "novel_id",
                "pipeline_name",
                "mode",
                "stage",
                "progress",
            ],
        ),
        (
            "TaskListItem",
            &[
                "job_id",
                "novel_id",
                "status",
                "pipeline_name",
                "mode",
                "stage",
                "progress",
            ],
        ),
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
    for protected in [
        "/api/v1/novels",
        "/api/v1/folders",
        "/api/v1/tasks/page",
        "/api/v1/llm/providers",
        "/api/v1/llm/bindings",
    ] {
        let r = server.get(protected).await;
        r.assert_status_unauthorized();
        let j: Value = r.json();
        assert_eq!(j["code"], 40100, "path {protected} should return code 40100");
        assert!(j["data"].is_null());
    }
}

struct TestAppHarness {
    server: Option<TestServer>,
    db: Option<sea_orm::DatabaseConnection>,
    root: std::path::PathBuf,
    upload_dir: std::path::PathBuf,
}

impl TestAppHarness {
    fn server(&self) -> &TestServer {
        self.server.as_ref().expect("test server active")
    }

    fn db(&self) -> &sea_orm::DatabaseConnection {
        self.db.as_ref().expect("test db active")
    }
}

impl Drop for TestAppHarness {
    fn drop(&mut self) {
        drop(self.server.take());
        drop(self.db.take());
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

async fn spawn_isolated_harness() -> TestAppHarness {
    spawn_isolated_harness_with(fixed_resolver(), LlmApiTypes::default()).await
}

/// `api_types` 同时决定 provider 开关在接口层（`state.config.llm_api_types`）和装载层（resolver）的行为。
async fn spawn_isolated_harness_with(
    resolver: Arc<ProviderResolver>,
    api_types: LlmApiTypes,
) -> TestAppHarness {
    let id = uuid::Uuid::now_v7();
    let root = std::env::temp_dir().join(format!("elab_api_e2e_{id}"));
    let upload_dir = root.join("uploads");
    let cover_dir = root.join("covers");
    let db_path = root.join("test.db");
    std::fs::create_dir_all(&upload_dir).expect("create upload_dir");
    std::fs::create_dir_all(&cover_dir).expect("create cover_dir");

    let db_url = format!("sqlite:{}?mode=rwc", db_path.display());
    let db = common::db::init_db(&db_url)
        .await
        .expect("init isolated test db");

    let mut cfg = test_config();
    cfg.upload_dir = upload_dir.to_string_lossy().into();
    cfg.cover_dir = cover_dir.to_string_lossy().into();
    cfg.llm_api_types = api_types;

    let queue = Arc::new(JobQueue::spawn(1, |_id| async {}));
    let cancel_registry: CancelRegistry = Arc::new(tokio::sync::RwLock::new(Default::default()));
    let state = AppState::new(db.clone(), Arc::new(cfg), resolver, queue, cancel_registry);
    let router = build_api_router(state);
    TestAppHarness {
        server: Some(TestServer::new(router)),
        db: Some(db),
        root,
        upload_dir,
    }
}

async fn create_authenticated_user(
    db: &sea_orm::DatabaseConnection,
    email: &str,
) -> (String, String) {
    create_authenticated_user_with(db, email, false).await
}

/// 建一个带会话的管理员夹具，返回 (user_id, cookie)。
async fn create_authenticated_admin(
    db: &sea_orm::DatabaseConnection,
    email: &str,
) -> (String, String) {
    create_authenticated_user_with(db, email, true).await
}

async fn create_authenticated_user_with(
    db: &sea_orm::DatabaseConnection,
    email: &str,
    is_admin: bool,
) -> (String, String) {
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    let user_id = common::utils::uuid::new_user_id();
    let session_id = common::utils::uuid::new_session_id();
    let now = chrono::Utc::now().timestamp();

    common::entities::users::ActiveModel {
        id: Set(user_id.clone()),
        email: Set(email.to_string()),
        password_hash: Set("test-hash".to_string()),
        email_verified_at: Set(Some(now)),
        is_admin: Set(is_admin),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(db)
    .await
    .expect("insert test user");

    common::entities::sessions::ActiveModel {
        id: Set(session_id.clone()),
        user_id: Set(user_id.clone()),
        created_at: Set(now),
        expires_at: Set(now + 3600),
    }
    .insert(db)
    .await
    .expect("insert test session");

    (user_id, format!("elab_session={session_id}"))
}

fn make_test_png(width: u32, height: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity(24);
    buf.extend_from_slice(b"\x89PNG\r\n\x1A\n");
    buf.extend_from_slice(&13u32.to_be_bytes());
    buf.extend_from_slice(b"IHDR");
    buf.extend_from_slice(&width.to_be_bytes());
    buf.extend_from_slice(&height.to_be_bytes());
    buf
}

fn build_synthetic_epub_bytes(kuchie_png: &[u8], extra_svg: &[u8]) -> Vec<u8> {
    use std::io::{Cursor, Write};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let container_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

    let opf = r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>テスト小説</dc:title>
    <dc:creator>著者太郎</dc:creator>
    <dc:language>ja</dc:language>
    <dc:identifier id="uid">urn:uuid:11111111-1111-1111-1111-111111111111</dc:identifier>
  </metadata>
  <manifest>
    <item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
    <item id="kuchie" href="text/kuchie.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="colophon" href="text/colophon.xhtml" media-type="application/xhtml+xml"/>
    <item id="img_k01" href="image/k01.png" media-type="image/png"/>
    <item id="img_svg" href="image/ornament.svg" media-type="image/svg+xml"/>
  </manifest>
  <spine toc="ncx">
    <itemref idref="kuchie"/>
    <itemref idref="ch1"/>
    <itemref idref="colophon"/>
  </spine>
  <guide>
    <reference type="text" title="本文" href="text/ch1.xhtml#start"/>
  </guide>
</package>"#;

    let ncx = r#"<?xml version="1.0" encoding="UTF-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head><meta name="dtb:uid" content="urn:uuid:11111111-1111-1111-1111-111111111111"/></head>
  <docTitle><text>テスト小説</text></docTitle>
  <navMap>
    <navPoint id="p1" playOrder="1"><navLabel><text>口絵</text></navLabel><content src="text/kuchie.xhtml"/></navPoint>
    <navPoint id="p2" playOrder="2"><navLabel><text>第一章</text></navLabel><content src="text/ch1.xhtml#start"/></navPoint>
    <navPoint id="p3" playOrder="3"><navLabel><text>奥付</text></navLabel><content src="text/colophon.xhtml"/></navPoint>
  </navMap>
</ncx>"#;

    let kuchie = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body>
    <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 800 1200">
      <image width="800" height="1200" xlink:href="../image/k01.png"/>
    </svg>
  </body>
</html>"#;

    let ch1 = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body>
    <h1 id="start">第一章</h1>
    <p>　<ruby>小鳩<rt>こばと</rt></ruby>は放課後の帰り道に小佐内さんと一緒に洋菓子店へ立ち寄り、四つのマカロンを一つずつ味わって食べた。</p>
    <p><img src="../image/ornament.svg" alt="飾り"/></p>
  </body>
</html>"#;

    let colophon = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body>
    <p>テスト小説</p>
    <p>発行所　株式会社サンプル出版</p>
    <p>ISBN 978-4-00-000000-0</p>
  </body>
</html>"#;

    let files: &[(&str, &[u8])] = &[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", container_xml.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/toc.ncx", ncx.as_bytes()),
        ("OEBPS/text/kuchie.xhtml", kuchie.as_bytes()),
        ("OEBPS/text/ch1.xhtml", ch1.as_bytes()),
        ("OEBPS/text/colophon.xhtml", colophon.as_bytes()),
        ("OEBPS/image/k01.png", kuchie_png),
        ("OEBPS/image/ornament.svg", extra_svg),
    ];

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (name, bytes) in files {
            writer.start_file(*name, opts).expect("start zip entry");
            writer.write_all(bytes).expect("write zip entry");
        }
        writer.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn build_multipart_upload(filename: &str, data: &[u8]) -> (String, Vec<u8>) {
    let boundary = "----ElabContractTestBoundary7MA4YWxkTrZu0gW";
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n\
             Content-Type: application/epub+zip\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(data);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

#[tokio::test]
async fn upload_epub_extracts_doc_ir_assets_skips_sections_and_cleans_on_delete() {
    use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, COOKIE};
    use common::constants::{chapter_kind, chapter_section_status};
    use common::doc_ir::ChapterDocument;
    use common::entities::{chapter_sections, chapter_translations, chapters, novels, translation_jobs};
    use common::pipeline_state::PipelineStateStore;
    use sea_orm::{
        ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
        QueryOrder,
    };

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "owner@example.com").await;
    let (_other_id, other_cookie) =
        create_authenticated_user(harness.db(), "other@example.com").await;

    // 0. Corrupt EPUB upload fails cleanly and cleans up the written raw upload file
    let (bad_ct, bad_body) = build_multipart_upload("corrupt.epub", b"not a valid zip epub");
    let bad_upload = harness
        .server()
        .post("/api/v1/novels/upload")
        .add_header(COOKIE, owner_cookie.as_str())
        .content_type(&bad_ct)
        .bytes(bad_body.into())
        .await;
    assert_ne!(bad_upload.status_code(), 200);
    let user_upload_dir = harness.upload_dir.join(&owner_id);
    if user_upload_dir.is_dir() {
        let leftover: Vec<_> = std::fs::read_dir(&user_upload_dir)
            .expect("read user upload dir")
            .collect();
        assert!(
            leftover.is_empty(),
            "failed upload must clean up raw storage_path, found {leftover:?}"
        );
    }

    let kuchie_png = make_test_png(800, 1200);
    let ornament_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40"/></svg>"#;
    let epub_bytes = build_synthetic_epub_bytes(&kuchie_png, ornament_svg);
    let (content_type, body) = build_multipart_upload("小市民.epub", &epub_bytes);

    // 1. Upload synthetic EPUB with Unicode filename
    let upload_resp = harness
        .server()
        .post("/api/v1/novels/upload")
        .add_header(COOKIE, owner_cookie.as_str())
        .content_type(&content_type)
        .bytes(body.into())
        .await;
    upload_resp.assert_status_ok();
    let upload_json: Value = upload_resp.json();
    assert_eq!(upload_json["code"], 0);
    let novel_id = upload_json["data"]["novel_id"]
        .as_str()
        .expect("novel_id in upload response")
        .to_string();

    // Verify Unicode filename download succeeds cleanly with RFC 5987 Content-Disposition
    let dl_resp = harness
        .server()
        .get(&format!("/api/v1/novels/{novel_id}/download"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    dl_resp.assert_status_ok();
    let dl_ct_header = dl_resp.header(CONTENT_TYPE);
    assert_eq!(
        dl_ct_header.to_str().expect("download content-type"),
        "application/epub+zip"
    );
    let dl_disp_header = dl_resp.header(CONTENT_DISPOSITION);
    let dl_disp = dl_disp_header
        .to_str()
        .expect("download content-disposition");
    assert!(
        dl_disp.contains("attachment;")
            && dl_disp.contains("filename=\"___.epub\"")
            && dl_disp.contains("filename*=UTF-8''%E5%B0%8F%E5%B8%82%E6%B0%91.epub"),
        "unexpected Content-Disposition for Unicode filename: {dl_disp}"
    );
    assert_eq!(dl_resp.as_bytes().as_ref(), epub_bytes.as_slice());

    // Verify novels.source_language populated
    let novel_row = novels::Entity::find_by_id(&novel_id)
        .one(harness.db())
        .await
        .expect("query novel")
        .expect("novel exists");
    assert_eq!(novel_row.source_language.as_deref(), Some("Japanese"));

    // Verify chapters persisted with exact chapter_kind, non-empty valid source_doc_json, and skipped vs no_translate
    let ch_rows = chapters::Entity::find()
        .filter(chapters::Column::NovelId.eq(&novel_id))
        .order_by_asc(chapters::Column::ChapterIdx)
        .all(harness.db())
        .await
        .expect("query chapters");
    assert_eq!(ch_rows.len(), 3, "expected kuchie + ch1 + colophon");

    assert_eq!(ch_rows[0].chapter_kind, chapter_kind::ILLUSTRATION);
    assert_eq!(ch_rows[1].chapter_kind, chapter_kind::STORY);
    assert_eq!(ch_rows[2].chapter_kind, chapter_kind::META);
    // 上传只解析入库：任何流水线都还没有译文行
    let translation_rows = chapter_translations::Entity::find()
        .filter(chapter_translations::Column::ChapterId.is_in(
            ch_rows.iter().map(|ch| ch.id.clone()),
        ))
        .all(harness.db())
        .await
        .expect("query chapter translations");
    assert!(translation_rows.is_empty(), "{translation_rows:?}");

    for ch in &ch_rows {
        assert!(!ch.source_doc_json.trim().is_empty());
        let doc: ChapterDocument =
            serde_json::from_str(&ch.source_doc_json).expect("valid source_doc_json");
        doc.validate_invariants().expect("doc invariants valid");
        assert_eq!(doc.kind.as_str(), ch.chapter_kind);
    }

    // Verify chapter_sections count == 0 (upload decoupled from bootstrap_qa)
    let sec_count = chapter_sections::Entity::find()
        .filter(chapter_sections::Column::NovelId.eq(&novel_id))
        .count(harness.db())
        .await
        .expect("count chapter_sections");
    assert_eq!(sec_count, 0, "upload must not eagerly create chapter_sections");

    // 2. Verify extracted asset serving (PNG)
    let asset_resp = harness
        .server()
        .get(&format!("/api/v1/novels/{novel_id}/assets/asset_0001.png"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    asset_resp.assert_status_ok();
    assert_eq!(
        asset_resp
            .header(CONTENT_TYPE)
            .to_str()
            .expect("content-type header"),
        "image/png"
    );
    let cache_ctrl_header = asset_resp.header(CACHE_CONTROL);
    let cache_ctrl = cache_ctrl_header
        .to_str()
        .expect("cache-control header");
    assert!(
        cache_ctrl.contains("private") && cache_ctrl.contains("immutable"),
        "unexpected Cache-Control: {cache_ctrl}"
    );
    assert_eq!(
        asset_resp
            .header("x-content-type-options")
            .to_str()
            .expect("nosniff header"),
        "nosniff"
    );
    assert_eq!(asset_resp.as_bytes().as_ref(), kuchie_png.as_slice());

    // Verify SVG asset receives Content-Security-Policy: sandbox
    let svg_resp = harness
        .server()
        .get(&format!("/api/v1/novels/{novel_id}/assets/asset_0002.svg"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    svg_resp.assert_status_ok();
    assert_eq!(
        svg_resp
            .header(CONTENT_TYPE)
            .to_str()
            .expect("svg content-type"),
        "image/svg+xml"
    );
    assert_eq!(
        svg_resp
            .header("content-security-policy")
            .to_str()
            .expect("csp sandbox header"),
        "sandbox"
    );
    assert_eq!(svg_resp.as_bytes().as_ref(), ornament_svg.as_slice());

    // Verify ownership, auth guard & invalid asset paths rejected
    let unauth_resp = harness
        .server()
        .get(&format!("/api/v1/novels/{novel_id}/assets/asset_0001.png"))
        .await;
    unauth_resp.assert_status_unauthorized();

    let other_resp = harness
        .server()
        .get(&format!("/api/v1/novels/{novel_id}/assets/asset_0001.png"))
        .add_header(COOKIE, other_cookie.as_str())
        .await;
    assert_eq!(other_resp.status_code(), 404);

    let missing_resp = harness
        .server()
        .get(&format!("/api/v1/novels/{novel_id}/assets/asset_9999.png"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    assert_eq!(missing_resp.status_code(), 404);

    // Single-segment invalid asset names must specifically return 400 Bad Request
    for bad_single_seg in [
        format!("/api/v1/novels/{novel_id}/assets/..%2Fsecret"),
        format!("/api/v1/novels/{novel_id}/assets/.hidden"),
        format!("/api/v1/novels/{novel_id}/assets/bad%5Cname.png"),
    ] {
        let bad_resp = harness
            .server()
            .get(&bad_single_seg)
            .add_header(COOKIE, owner_cookie.as_str())
            .await;
        assert_eq!(
            bad_resp.status_code().as_u16(),
            400,
            "single-segment bad asset path {bad_single_seg} must return 400"
        );
    }

    // Multi-segment asset path doesn't match route and must return 404
    let multi_seg_resp = harness
        .server()
        .get(&format!("/api/v1/novels/{novel_id}/assets/bad/name"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    assert_eq!(multi_seg_resp.status_code().as_u16(), 404);

    // 3. Task creation uses configured active_pipeline; task detail prefers progress_total/done and falls back to chapter_sections
    let start_resp = harness
        .server()
        .post("/api/v1/tasks")
        .add_header(COOKIE, owner_cookie.as_str())
        .json(&serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa" }))
        .await;
    start_resp.assert_status_ok();
    let start_json: Value = start_resp.json();
    let job_id = start_json["data"]["job_id"]
        .as_str()
        .expect("job_id in start response")
        .to_string();
    assert_eq!(start_json["data"]["mode"], "translate");
    assert_eq!(start_json["data"]["pipeline_name"], "bootstrap_qa");
    assert_eq!(start_json["data"]["reused"], false);

    // Seed 2 chapter_sections (1 translated, 1 untranslated). 只有没登记流水线名称的老任务才会去数它们。
    let now = chrono::Utc::now().timestamp();
    for (s_idx, st) in [
        (0i64, chapter_section_status::TRANSLATED),
        (1i64, chapter_section_status::NO_TRANSLATE),
    ] {
        chapter_sections::ActiveModel {
            id: Set(common::utils::uuid::new_section_id()),
            chapter_id: Set(ch_rows[1].id.clone()),
            novel_id: Set(novel_id.clone()),
            section_idx: Set(s_idx),
            source_text_scalar_start: Set(0),
            source_text_scalar_end: Set(5),
            source_text: Set("hello".into()),
            source_text_scalar_count: Set(5),
            status: Set("active".into()),
            translation_text: Set(String::new()),
            translation_status: Set(st.into()),
            created_at: Set(now),
        }
        .insert(harness.db())
        .await
        .expect("insert test section");
    }

    // 登记了流水线名称的新任务：还没上报进度就是 0 / 0，不去读别的流水线留下的 chapter_sections
    let detail_named = harness
        .server()
        .get(&format!("/api/v1/tasks/{job_id}"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    detail_named.assert_status_ok();
    let dn_json: Value = detail_named.json();
    assert_eq!(dn_json["data"]["pipeline_name"], "bootstrap_qa");
    assert_eq!(dn_json["data"]["mode"], "translate");
    assert_eq!(
        dn_json["data"]["progress"],
        serde_json::json!({ "unit": "block", "done": 0, "total": 0 })
    );

    // 没登记流水线名称的老任务（progress_total == 0）→ 回退数 chapter_sections（total=2, translated=1）
    translation_jobs::Entity::update_many()
        .col_expr(
            translation_jobs::Column::PipelineName,
            sea_orm::sea_query::Expr::value(""),
        )
        .filter(translation_jobs::Column::Id.eq(&job_id))
        .exec(harness.db())
        .await
        .expect("blank the pipeline name");
    let detail_fallback = harness
        .server()
        .get(&format!("/api/v1/tasks/{job_id}"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    detail_fallback.assert_status_ok();
    let df_json: Value = detail_fallback.json();
    assert_eq!(
        df_json["data"]["pipeline_name"], "bootstrap_qa",
        "展示时空名称退默认流水线"
    );
    assert_eq!(df_json["data"]["progress"]["unit"], "block");
    assert_eq!(df_json["data"]["progress"]["total"], 2);
    assert_eq!(df_json["data"]["progress"]["done"], 1);

    // 流水线上报过进度（progress_total > 0）→ 以上报的为准
    let job_model = translation_jobs::Entity::find_by_id(&job_id)
        .one(harness.db())
        .await
        .expect("query job")
        .expect("job exists");
    let mut job_active: translation_jobs::ActiveModel = job_model.into();
    job_active.progress_total = Set(10);
    job_active.progress_done = Set(7);
    job_active.progress_unit = Set("chapter".into());
    job_active
        .update(harness.db())
        .await
        .expect("update job progress");

    let detail_direct = harness
        .server()
        .get(&format!("/api/v1/tasks/{job_id}"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    detail_direct.assert_status_ok();
    let dd_json: Value = detail_direct.json();
    assert_eq!(dd_json["data"]["pipeline_name"], "bootstrap_qa");
    assert_eq!(
        dd_json["data"]["progress"],
        serde_json::json!({ "unit": "chapter", "done": 7, "total": 10 })
    );

    // 4. Seed pipeline_states and verify DELETE /api/v1/novels/{id} removes pipeline_states and assets dir
    PipelineStateStore::put_json(
        harness.db(),
        &novel_id,
        "custom_pipe_v2",
        "novel",
        &novel_id,
        "glossary_draft",
        &serde_json::json!({ "ok": true }),
    )
    .await
    .expect("put pipeline_state");

    let assets_dir =
        common::storage::novel_assets_dir(&harness.upload_dir.to_string_lossy(), &novel_id);
    assert!(assets_dir.is_dir(), "assets dir should exist before delete");

    let del_resp = harness
        .server()
        .delete(&format!("/api/v1/novels/{novel_id}"))
        .add_header(COOKIE, owner_cookie.as_str())
        .await;
    del_resp.assert_status_ok();

    let remaining_state: Option<Value> = PipelineStateStore::get_json(
        harness.db(),
        &novel_id,
        "custom_pipe_v2",
        "novel",
        &novel_id,
        "glossary_draft",
    )
    .await
    .expect("query pipeline_state after delete");
    assert_eq!(
        remaining_state, None,
        "delete_novel must remove pipeline_states rows"
    );
    assert!(
        !assets_dir.exists(),
        "delete_novel must remove <upload_dir>/assets/<novel_id> from disk"
    );
}

/// `pipeline_name` 可选但必须是已注册的名称；去重按流水线区分。
/// 设置页契约：provider CRUD、流水线装载、以及「未装载就不能开任务」。
#[tokio::test]
async fn llm_settings_providers_bindings_and_pipeline_configuration() {
    let harness = spawn_isolated_harness_with(
        Arc::new(ProviderResolver::new(LlmApiTypes::default())),
        LlmApiTypes::default(),
    )
        .await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "llm@example.com").await;
    let (_other_id, other_cookie) =
        create_authenticated_user(harness.db(), "other@example.com").await;
    let novel_id = pipeline_ui::insert_owned_novel(harness.db(), &owner_id, "llm").await;
    let server = harness.server();
    let pipelines_url = "/api/v1/pipelines";
    let providers_url = "/api/v1/llm/providers";
    let bindings_url = "/api/v1/llm/bindings/bootstrap_qa";
    let provider_url = format!("/api/v1/llm/providers/{{id}}");
    let p1 = serde_json::json!({
        "name": "p1",
        "base_url": "http://127.0.0.1:9/v1",
        "api_key": "sk-test-1234",
        "default_model": "m1",
        "models": { "m1": { "extra_params": { "temperature": 0.1 } } },
    });

    async fn configured_of(server: &TestServer, cookie: &str, pipeline: &str) -> bool {
        let (status, listed) = get_json_auth(server, "/api/v1/pipelines", cookie).await;
        assert_eq!(status, 200, "{listed}");
        listed["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == pipeline)
            .unwrap()["configured"]
            .as_bool()
            .unwrap()
    }

    // 1. 流水线列表暴露槽位；没装载 → configured=false
    let (status, listed) = get_json_auth(server, pipelines_url, &owner_cookie).await;
    assert_eq!(status, 200, "{listed}");
    let item = |name: &str| {
        listed["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == name)
            .cloned()
            .unwrap()
    };
    let slot_keys = |item: &Value| -> Vec<String> {
        item["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["key"].as_str().unwrap().to_owned())
            .collect()
    };
    let bootstrap_qa = item("bootstrap_qa");
    assert_eq!(slot_keys(&bootstrap_qa), ["bootstrap", "translate"]);
    assert_eq!(slot_keys(&item("jsonl_window")), ["translate", "glossary"]);
    assert!(!bootstrap_qa["slots"][0]["label"].as_str().unwrap().is_empty());
    assert_eq!(bootstrap_qa["configured"], false);

    // 2. 未装载 → 不能开任务，错误要点名缺的槽位
    let (status, body) = pipeline_ui::start_task(
        server,
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    let msg = pipeline_ui::message_of(&body);
    assert!(msg.contains("pipeline_not_configured"), "{msg}");
    assert!(msg.contains("bootstrap"), "{msg}");

    // 3. provider CRUD
    let (status, body) = get_json_auth(server, providers_url, &owner_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["items"].as_array().unwrap().len(), 0);

    let (status, body) = send_json(
        server,
        Method::POST,
        providers_url,
        &owner_cookie,
        serde_json::json!({ "name": "bad", "base_url": "nope", "api_key": "k", "default_model": "m" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = send_json(
        server,
        Method::POST,
        providers_url,
        &owner_cookie,
        serde_json::json!({ "name": "p1", "base_url": "http://127.0.0.1:9/v1", "default_model": "m1" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("api_key"), "{body}");

    let (status, body) = send_json(server, Method::POST, providers_url, &owner_cookie, p1.clone()).await;
    assert_eq!(status, 200, "{body}");
    let provider_id = body["data"]["id"].as_str().unwrap().to_string();
    assert!(body["data"]["api_key_masked"].as_str().unwrap().ends_with("1234"));
    assert!(!body.to_string().contains("sk-test-1234"), "api_key 不得明文回传: {body}");
    assert_eq!(body["data"]["model_options"], serde_json::json!(["m1"]));
    assert_eq!(body["data"]["models"]["m1"]["extra_params"]["temperature"], 0.1);

    let (status, body) = send_json(server, Method::POST, providers_url, &owner_cookie, p1.clone()).await;
    assert_eq!(status, 409, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("provider_name_taken"), "{body}");

    // 有 provider 但没装载 → 仍未就绪
    assert!(!configured_of(server, &owner_cookie, "bootstrap_qa").await);

    // 4. 装载：只装 translate 不够
    let (status, body) = send_json(
        server,
        Method::PUT,
        bindings_url,
        &owner_cookie,
        serde_json::json!({ "items": [{ "slot": "translate", "provider_id": provider_id }] }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["items"].as_array().unwrap().len(), 1);
    assert!(body["data"]["items"][0]["model"].is_null(), "留空 = provider 默认 model");
    assert!(!configured_of(server, &owner_cookie, "bootstrap_qa").await);

    let (_, listed) = get_json_auth(server, providers_url, &owner_cookie).await;
    assert_eq!(
        listed["data"]["items"][0]["bindings"],
        serde_json::json!([{ "pipeline_name": "bootstrap_qa", "slot": "translate" }]),
        "{listed}"
    );

    // 错误的装载请求
    let put = |items: Value| serde_json::json!({ "items": items });
    let (status, body) = send_json(server, Method::PUT, bindings_url, &owner_cookie, put(serde_json::json!([{ "slot": "glossary", "provider_id": provider_id }]))).await;
    assert_eq!(status, 400, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("unknown_slot"), "{body}");
    let (status, body) = send_json(server, Method::PUT, "/api/v1/llm/bindings/nope", &owner_cookie, put(serde_json::json!([]))).await;
    assert_eq!(status, 400, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("unknown_pipeline"), "{body}");
    let (status, body) = send_json(server, Method::PUT, bindings_url, &owner_cookie, put(serde_json::json!([{ "slot": "translate", "provider_id": "lp_nope" }]))).await;
    assert_eq!(status, 404, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("provider_not_found"), "{body}");
    let (status, body) = send_json(server, Method::PUT, bindings_url, &owner_cookie, put(serde_json::json!([{ "slot": "translate", "provider_id": provider_id }, { "slot": "translate", "provider_id": provider_id }]))).await;
    assert_eq!(status, 400, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("duplicate_slot"), "{body}");
    // 上面这些失败都不能破坏已有装载
    let (_, body) = get_json_auth(server, "/api/v1/llm/bindings", &owner_cookie).await;
    assert_eq!(body["data"]["items"].as_array().unwrap().len(), 1, "{body}");

    // 装满 → 就绪
    let (status, body) = send_json(
        server,
        Method::PUT,
        bindings_url,
        &owner_cookie,
        put(serde_json::json!([
            { "slot": "bootstrap", "provider_id": provider_id, "model": "m1" },
            { "slot": "translate", "provider_id": provider_id },
        ])),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let items = body["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["slot"], "bootstrap");
    assert_eq!(items[0]["model"], "m1");
    assert!(configured_of(server, &owner_cookie, "bootstrap_qa").await);

    // 5. 别的用户看不到、也用不了
    let (status, body) = get_json_auth(server, providers_url, &other_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["items"].as_array().unwrap().len(), 0);
    let (status, body) = send_json(server, Method::PUT, bindings_url, &other_cookie, put(serde_json::json!([{ "slot": "translate", "provider_id": provider_id }]))).await;
    assert_eq!(status, 404, "{body}");
    let (status, _) = delete_json(server, &provider_url.replace("{id}", &provider_id), &other_cookie).await;
    assert_eq!(status, 404);

    // 6. 装载中的 provider 不能删
    let (status, body) = delete_json(server, &provider_url.replace("{id}", &provider_id), &owner_cookie).await;
    assert_eq!(status, 409, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("provider_in_use"), "{body}");

    // 7. 更新：api_key 留空沿用，其余字段全量替换
    let (status, body) = send_json(
        server,
        Method::PUT,
        &provider_url.replace("{id}", &provider_id),
        &owner_cookie,
        serde_json::json!({ "name": "p1", "base_url": "http://127.0.0.1:9/v1", "api_key": "", "default_model": "m2" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["id"], provider_id);
    assert_eq!(body["data"]["default_model"], "m2");
    assert!(body["data"]["api_key_masked"].as_str().unwrap().ends_with("1234"));
    assert_eq!(body["data"]["bindings"].as_array().unwrap().len(), 2);
    assert_eq!(body["data"]["model_options"], serde_json::json!(["m2"]));
    assert!(configured_of(server, &owner_cookie, "bootstrap_qa").await);

    // 8. 连通性测试：连不上的端点 → ok=false + error（HTTP 仍是 200）
    let test_url = format!("{}/test", provider_url.replace("{id}", &provider_id));
    let (status, body) = send_json(server, Method::POST, &test_url, &owner_cookie, serde_json::json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["ok"], false, "{body}");
    assert_eq!(body["data"]["model"], "m2");
    assert!(body["data"]["error"].as_str().is_some_and(|e| !e.is_empty()), "{body}");

    // 9. 清空装载后就能删
    let (status, body) = send_json(server, Method::PUT, bindings_url, &owner_cookie, put(serde_json::json!([]))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["items"].as_array().unwrap().len(), 0);
    assert!(!configured_of(server, &owner_cookie, "bootstrap_qa").await);
    let (status, body) = delete_json(server, &provider_url.replace("{id}", &provider_id), &owner_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["items"].as_array().unwrap().len(), 0);
}

/// 任务必须显式登记已注册的流水线；去重按流水线区分；不同流水线不能在同一本书上并行。
#[tokio::test]
async fn task_start_accepts_a_registered_pipeline_and_dedupes_per_pipeline() {
    use common::constants::premium_job_status;
    use common::entities::translation_jobs as J;
    use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "owner@example.com").await;
    let novel_id = pipeline_ui::insert_owned_novel(harness.db(), &owner_id, "t").await;

    // 1. 不指定：沿用配置的 active_pipeline，照原样登记
    let (status, body) = pipeline_ui::start_task(
        harness.server(),
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        pipeline_ui::message_of(&body).contains("pipeline_name is required"),
        "{}",
        pipeline_ui::message_of(&body)
    );

    // 1b. 显式指定已注册的流水线：照原样登记
    let (status, body) = pipeline_ui::start_task(
        harness.server(),
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let first = body["data"]["job_id"].as_str().expect("job_id").to_string();
    assert_eq!(body["data"]["pipeline_name"], "bootstrap_qa");
    // 2. 同一流水线已有活跃任务 → 复用
    let (status, body) = pipeline_ui::start_task(
        harness.server(),
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["job_id"], first, "同一流水线复用已有任务");

    // 3. 别的流水线正在翻译这本小说 → 400
    let (status, body) = pipeline_ui::start_task(
        harness.server(),
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "jsonl_window" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["code"], 40000);
    assert!(
        pipeline_ui::message_of(&body).contains("novel_busy"),
        "{}",
        pipeline_ui::message_of(&body)
    );

    // 4. 未注册的名称 → 400
    let (status, body) = pipeline_ui::start_task(
        harness.server(),
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "nope" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        pipeline_ui::message_of(&body).contains("unknown_pipeline"),
        "{}",
        pipeline_ui::message_of(&body)
    );

    let job_count = J::Entity::find()
        .filter(J::Column::NovelId.eq(&novel_id))
        .count(harness.db())
        .await
        .expect("count jobs");
    assert_eq!(job_count, 1, "被拒绝的请求不建任务");

    // 5. 旧任务结束后可以指定另一条流水线；名称首尾空白会被裁掉
    J::Entity::update_many()
        .col_expr(
            J::Column::Status,
            sea_orm::sea_query::Expr::value(premium_job_status::CANCELLED),
        )
        .filter(J::Column::Id.eq(&first))
        .exec(harness.db())
        .await
        .expect("cancel first job");
    let (status, body) = pipeline_ui::start_task(
        harness.server(),
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": " jsonl_window " }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let second = body["data"]["job_id"].as_str().expect("job_id").to_string();
    assert_ne!(second, first);
    let created = J::Entity::find_by_id(&second)
        .one(harness.db())
        .await
        .expect("query job")
        .expect("job exists");
    assert_eq!(created.pipeline_name, "jsonl_window");
    assert_eq!(created.status, premium_job_status::QUEUED);

    // 6. 留空等价于不指定：此时默认流水线与正在跑的 jsonl_window 不是同一条
    let (status, body) = pipeline_ui::start_task(
        harness.server(),
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = pipeline_ui::start_task(
        harness.server(),
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "jsonl_window" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["job_id"], second);
}

/// `[llm.api_types]` 开关：GET /llm/api-types 列出全部类型及其开关；关闭的类型不能新建 / 装载 provider，
/// 测试接口返回明确的错误（而不是 panic）；存量 provider 行保留并带 enabled=false。
#[tokio::test]
async fn api_types_switch_gates_provider_kinds() {
    use common::entities::user_llm_providers as P;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    let anthropic_on = LlmApiTypes { openai_chat: true, openai_responses: false, anthropic: true };
    let default_harness =
        spawn_isolated_harness_with(Arc::new(ProviderResolver::new(LlmApiTypes::default())), LlmApiTypes::default()).await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(default_harness.db(), "types@example.com").await;
    let server = default_harness.server();
    let providers_url = "/api/v1/llm/providers";
    let bindings_url = "/api/v1/llm/bindings/bootstrap_qa";
    let anthropic = serde_json::json!({
        "name": "claude",
        "kind": "anthropic",
        "base_url": "http://127.0.0.1:9/v1",
        "api_key": "sk-anthropic-1234",
        "default_model": "claude-x",
    });

    // 1. 默认开关：只有 openai_chat 开
    let (status, body) = get_json_auth(server, "/api/v1/llm/api-types", &owner_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["data"]["items"],
        serde_json::json!([
            { "kind": "openai_chat", "enabled": true },
            { "kind": "openai_responses", "enabled": false },
            { "kind": "anthropic", "enabled": false },
        ])
    );

    // 2. 关闭的类型 → 400，不落库
    let (status, body) = send_json(server, Method::POST, providers_url, &owner_cookie, anthropic.clone()).await;
    assert_eq!(status, 400, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("api_type_disabled"), "{body}");
    let (_, listed) = get_json_auth(server, providers_url, &owner_cookie).await;
    assert_eq!(listed["data"]["items"].as_array().unwrap().len(), 0, "{listed}");

    // 3. 存量行（开关关闭前建的）直接插库：列表保留并标 enabled=false；不能装载，测试给出明确错误
    let now = chrono::Utc::now().timestamp();
    P::ActiveModel {
        id: Set("lp_legacy_anthropic".into()),
        user_id: Set(owner_id.clone()),
        name: Set("legacy-claude".into()),
        kind: Set("anthropic".into()),
        base_url: Set("http://127.0.0.1:9/v1".into()),
        api_key: Set("sk-anthropic-1234".into()),
        chat_path: Set("/v1/messages".into()),
        headers_json: Set("{}".into()),
        timeout_seconds: Set(20),
        stream: Set(false),
        default_model: Set("claude-x".into()),
        models_json: Set("{}".into()),
        rate_limit_per_min: Set(None),
        max_concurrency: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(default_harness.db())
    .await
    .expect("insert legacy anthropic provider");
    let (_, listed) = get_json_auth(server, providers_url, &owner_cookie).await;
    let legacy = &listed["data"]["items"][0];
    assert_eq!(legacy["id"], "lp_legacy_anthropic");
    assert_eq!(legacy["kind"], "anthropic");
    assert_eq!(legacy["enabled"], false, "{listed}");
    assert!(legacy.get("bootstrap_segment_size").is_none(), "分段长度不再属于 provider: {listed}");

    let (status, body) = send_json(
        server,
        Method::PUT,
        bindings_url,
        &owner_cookie,
        serde_json::json!({ "items": [{ "slot": "translate", "provider_id": "lp_legacy_anthropic" }] }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(pipeline_ui::message_of(&body).contains("api_type_disabled"), "{body}");
    let (status, body) = send_json(
        server,
        Method::POST,
        "/api/v1/llm/providers/lp_legacy_anthropic/test",
        &owner_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["ok"], false, "{body}");
    assert!(body["data"]["error"].as_str().unwrap().contains("api_type_disabled"), "{body}");

    // 4. 开关打开的服务：可以新建，enabled=true；测试接口返回「未实现」而不是 panic
    let open_harness =
        spawn_isolated_harness_with(Arc::new(ProviderResolver::new(anthropic_on)), anthropic_on).await;
    let (_open_id, open_cookie) =
        create_authenticated_user(open_harness.db(), "open@example.com").await;
    let open_server = open_harness.server();
    let (status, body) = get_json_auth(open_server, "/api/v1/llm/api-types", &open_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["items"][2], serde_json::json!({ "kind": "anthropic", "enabled": true }));
    let (status, body) = send_json(open_server, Method::POST, providers_url, &open_cookie, anthropic).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["enabled"], true, "{body}");
    assert!(body["data"].get("bootstrap_segment_size").is_none(), "分段长度不再属于 provider: {body}");
    let open_id = body["data"]["id"].as_str().unwrap().to_string();
    let (status, body) = send_json(
        open_server,
        Method::POST,
        &format!("/api/v1/llm/providers/{open_id}/test"),
        &open_cookie,
        serde_json::json!({}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["ok"], false, "{body}");
    assert_eq!(body["data"]["model"], "claude-x");
    assert!(
        body["data"]["error"].as_str().unwrap().contains("not implemented"),
        "{}",
        body["data"]["error"]
    );
}


/// 阅读器结构保持：章节接口随章节下发逐块对照的 `doc`——插画、装饰等不可翻译块回到原位，
/// 可翻译块带原文；这条流水线没有译文时整章都是原文，有译文时逐块带 `translation_html`。
#[tokio::test]
async fn chapter_endpoint_returns_render_doc_with_blocks_assets_and_translation() {
    use axum::http::header::COOKIE;
    use common::constants::{chapter_kind, chapter_status};
    use common::doc_ir::ChapterDocument;
    use common::entities::chapters;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder};
    use std::collections::BTreeMap;

    let harness = spawn_isolated_harness().await;
    let (_owner_id, cookie) =
        create_authenticated_user(harness.db(), "reader@example.com").await;
    let kuchie_png = make_test_png(800, 1200);
    let ornament_svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40"/></svg>"#;
    let epub_bytes = build_synthetic_epub_bytes(&kuchie_png, ornament_svg);
    let (content_type, body) = build_multipart_upload("doc.epub", &epub_bytes);
    let upload: Value = harness
        .server()
        .post("/api/v1/novels/upload")
        .add_header(COOKIE, cookie.as_str())
        .content_type(&content_type)
        .bytes(body.into())
        .await
        .json();
    let novel_id = upload["data"]["novel_id"]
        .as_str()
        .expect("novel_id in upload response")
        .to_string();
    let ch_rows = chapters::Entity::find()
        .filter(chapters::Column::NovelId.eq(&novel_id))
        .order_by_asc(chapters::Column::ChapterIdx)
        .all(harness.db())
        .await
        .expect("query chapters");
    assert_eq!(ch_rows.len(), 3, "kuchie + ch1 + colophon");
    let (ill, story) = (&ch_rows[0], &ch_rows[1]);
    assert_eq!(ill.chapter_kind, chapter_kind::ILLUSTRATION);
    assert_eq!(story.chapter_kind, chapter_kind::STORY);

    // 1. 没有译文：结构原样下发，全部是原文
    let (status, json) = get_json_auth(
        harness.server(),
        &format!("/api/v1/translation/chapter/{}", story.id),
        &cookie,
    )
    .await;
    assert_eq!(status, 200);
    let data = &json["data"];
    assert_eq!(data["translation_status"], chapter_status::NO_TRANSLATE);
    assert_eq!(data["translation_text"], "");
    let doc = &data["doc"];
    assert_eq!(doc["translated"], false);
    assert_eq!(doc["kind"], "story");
    assert_eq!(doc["title"], data["title"], "doc.title mirrors chapter title");
    assert!(doc["footnotes"].is_array());
    let blocks = doc["blocks"].as_array().expect("blocks array");
    assert!(blocks.len() >= 3, "{blocks:?}");
    assert_eq!(blocks[0]["type"], "heading");
    assert_eq!(blocks[0]["level"], 1);
    assert_eq!(blocks[0]["idx"], 0);
    assert!(blocks[0]["source_html"].as_str().unwrap().contains("第一章"));
    // 正文块原样下发（解析器上传时已把 ruby 归一成基字，这里只要求文本原样、首尾干净）
    assert!(
        blocks[1]["source_html"]
            .as_str()
            .unwrap()
            .contains("小鳩は放課後の帰り道"),
        "{blocks:?}"
    );
    // 装饰图（不可翻译块）按原位出现，且没有任何译文
    assert!(
        blocks.iter().any(|b| b["type"] != "paragraph" && b["type"] != "heading"),
        "{blocks:?}"
    );
    assert!(
        blocks.iter().all(|b| b["translation_html"].is_null() && b["absorbed"] == false),
        "{blocks:?}"
    );

    // 插画章节：资源名、尺寸、布局都在块上
    let (status, json) = get_json_auth(
        harness.server(),
        &format!("/api/v1/translation/chapter/{}", ill.id),
        &cookie,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(json["data"]["translation_status"], chapter_status::NO_TRANSLATE);
    let doc = &json["data"]["doc"];
    assert_eq!(doc["kind"], "illustration");
    let b = &doc["blocks"][0];
    assert_eq!(b["type"], "illustration");
    assert_eq!(b["asset"], "asset_0001.png");
    assert_eq!((b["width"].as_u64(), b["height"].as_u64()), (Some(800), Some(1200)));
    assert_eq!(b["layout"], "full_page");

    // 2. 写入本流水线译文：可翻译块逐块带译文，不可翻译块仍为 null
    let source_doc: ChapterDocument = serde_json::from_str(&story.source_doc_json).expect("source doc");
    let input = translate::contract::ChapterTranslationInput::from_doc(
        &story.id,
        1,
        story.title.clone(),
        &source_doc,
    );
    let by_block: BTreeMap<u32, String> = input
        .iter_blocks()
        .map(|b| (b.block_idx, format!("译{}", b.block_idx)))
        .collect();
    assert!(by_block.len() >= 2, "{by_block:?}");
    let output = translate::contract::ChapterTranslationOutput::from_one_to_one(
        "bootstrap_qa",
        Some("第一章 译".into()),
        by_block,
        BTreeMap::new(),
    );
    translate::contract::persist_chapter_translation(
        harness.db(),
        &story.id,
        &source_doc,
        output,
        chapter_status::TRANSLATED,
    )
    .await
    .expect("persist translation");

    let (status, json) = get_json_auth(
        harness.server(),
        &format!("/api/v1/translation/chapter/{}?pipeline=bootstrap_qa", story.id),
        &cookie,
    )
    .await;
    assert_eq!(status, 200);
    let data = &json["data"];
    assert_eq!(data["translation_status"], "translated");
    assert_eq!(data["pipeline_name"], "bootstrap_qa");
    let doc = &data["doc"];
    assert_eq!(doc["translated"], true);
    assert_eq!(doc["translated_title"], "第一章 译");
    let blocks = doc["blocks"].as_array().expect("blocks array");
    let mut translated_blocks = 0;
    let mut untouched_blocks = 0;
    for b in blocks {
        let idx = b["idx"].as_u64().expect("idx");
        assert_eq!(b["absorbed"], false, "{b:?}");
        match b["translation_html"].as_str() {
            Some(t) => {
                assert_eq!(t, format!("译{idx}"), "{b:?}");
                translated_blocks += 1;
            }
            None => {
                assert!(
                    b["type"] != "paragraph" && b["type"] != "heading" || b["source_html"].is_null(),
                    "translatable block lost its translation: {b:?}"
                );
                untouched_blocks += 1;
            }
        }
    }
    assert!(translated_blocks >= 2, "{translated_blocks}");
    assert!(untouched_blocks >= 1, "illustration / scene break stays untranslated: {blocks:?}");

    // 其他流水线看这章仍是原文
    let (status, json) = get_json_auth(
        harness.server(),
        &format!("/api/v1/translation/chapter/{}?pipeline=jsonl_window", story.id),
        &cookie,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(json["data"]["doc"]["translated"], false);
}
