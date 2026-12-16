//! 账户管理接口契约：管理员列出 / 新建账户、重置密码（改密后旧会话失效）；非管理员 403、未登录 401。
//!
//! 作为 `contract.rs` 的子模块共享那里的测试服务器与登录夹具。

use super::*;

/// 用邮箱密码登录，返回 (状态码, `elab_session=...` cookie)。
async fn login_cookie(server: &TestServer, email: &str, password: &str) -> (u16, String) {
    let resp = server
        .post("/api/v1/auth/login")
        .json(&serde_json::json!({ "email": email, "password": password }))
        .await;
    let status = resp.status_code().as_u16();
    let cookie = resp
        .headers()
        .get(axum_test::http::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or_default()
        .to_owned();
    (status, cookie)
}

#[tokio::test]
async fn account_management_requires_admin() {
    let harness = spawn_isolated_harness().await;
    let (_user_id, user_cookie) =
        create_authenticated_user(harness.db(), "plain@example.com").await;
    let server = harness.server();

    // 未登录 → 401
    let (status, body) = get_json_auth(server, "/api/v1/admin/users", "").await;
    assert_eq!(status, 401, "{body}");
    let resp = server
        .post("/api/v1/admin/users")
        .json(&serde_json::json!({ "email": "x@example.com", "password": "12345678" }))
        .await;
    assert_eq!(resp.status_code().as_u16(), 401);

    // 普通用户 → 403 admin_only
    let (status, body) = get_json_auth(server, "/api/v1/admin/users", &user_cookie).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(pipeline_ui::message_of(&body), "admin_only", "{body}");
    let (status, body) = send_json(
        server,
        Method::POST,
        "/api/v1/admin/users",
        &user_cookie,
        serde_json::json!({ "email": "x@example.com", "password": "12345678" }),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(pipeline_ui::message_of(&body), "admin_only", "{body}");
    let (status, body) = send_json(
        server,
        Method::POST,
        "/api/v1/admin/users/u_missing/password",
        &user_cookie,
        serde_json::json!({ "password": "12345678" }),
    )
    .await;
    assert_eq!(status, 403, "{body}");
}

#[tokio::test]
async fn admin_creates_lists_and_resets_accounts() {
    let harness = spawn_isolated_harness().await;
    let (admin_id, admin_cookie) =
        create_authenticated_admin(harness.db(), "admin@example.com").await;
    let server = harness.server();

    // session 带上 is_admin，前端据此决定是否显示「账户管理」
    let (status, body) = get_json_auth(server, "/api/v1/auth/session", &admin_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["user"]["is_admin"], true, "{body}");

    // 1. 列表：只有管理员自己
    let (status, body) = get_json_auth(server, "/api/v1/admin/users", &admin_cookie).await;
    assert_eq!(status, 200, "{body}");
    let items = body["data"]["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(items[0]["id"], admin_id.as_str(), "{body}");
    assert_eq!(items[0]["is_admin"], true, "{body}");

    // 2. 建号：邮箱规范化，非管理员，直接可登录
    let (status, body) = send_json(
        server,
        Method::POST,
        "/api/v1/admin/users",
        &admin_cookie,
        serde_json::json!({ "email": "  Bob@Example.com ", "password": "bobpass12" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["email"], "bob@example.com", "{body}");
    assert_eq!(body["data"]["is_admin"], false, "{body}");
    let bob_id = body["data"]["id"].as_str().expect("id").to_owned();

    // 邮箱重复 → 409；密码太短 → 400
    let (status, body) = send_json(
        server,
        Method::POST,
        "/api/v1/admin/users",
        &admin_cookie,
        serde_json::json!({ "email": "BOB@example.com", "password": "bobpass12" }),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(pipeline_ui::message_of(&body), "email_already_registered", "{body}");
    let (status, body) = send_json(
        server,
        Method::POST,
        "/api/v1/admin/users",
        &admin_cookie,
        serde_json::json!({ "email": "short@example.com", "password": "123" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");

    // 3. 新账户能登录，列表里有它
    let (status, bob_cookie) = login_cookie(server, "bob@example.com", "bobpass12").await;
    assert_eq!(status, 200);
    assert!(bob_cookie.starts_with("elab_session="), "{bob_cookie}");
    let (status, body) = get_json_auth(server, "/api/v1/auth/session", &bob_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["user"]["id"], bob_id.as_str(), "{body}");
    let (_, body) = get_json_auth(server, "/api/v1/admin/users", &admin_cookie).await;
    let items = body["data"]["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "{body}");
    assert_eq!(items[1]["email"], "bob@example.com", "按创建时间排序：{body}");

    // 4. 重置密码：旧会话失效，旧密码失效，新密码可登录
    let (status, body) = send_json(
        server,
        Method::POST,
        &format!("/api/v1/admin/users/{bob_id}/password"),
        &admin_cookie,
        serde_json::json!({ "password": "newpass123" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, _) = get_json_auth(server, "/api/v1/auth/session", &bob_cookie).await;
    assert_eq!(status, 401, "重置密码后旧会话应失效");
    let (status, _) = login_cookie(server, "bob@example.com", "bobpass12").await;
    assert_eq!(status, 401);
    let (status, _) = login_cookie(server, "bob@example.com", "newpass123").await;
    assert_eq!(status, 200);

    // 不存在的账户 → 404
    let (status, body) = send_json(
        server,
        Method::POST,
        "/api/v1/admin/users/u_missing/password",
        &admin_cookie,
        serde_json::json!({ "password": "newpass123" }),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(pipeline_ui::message_of(&body), "user_not_found", "{body}");

    // 审计日志
    use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};
    for action in ["admin_create_user", "admin_reset_password"] {
        let n = common::entities::audit_logs::Entity::find()
            .filter(common::entities::audit_logs::Column::Action.eq(action))
            .count(harness.db())
            .await
            .expect("count audit");
        assert_eq!(n, 1, "{action}");
    }
}
