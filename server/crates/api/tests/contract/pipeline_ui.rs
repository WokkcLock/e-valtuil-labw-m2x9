//! 前端操作流水线所需的接口契约：任务模式（翻译 / 流水线动作 / 重译）、任务列表与详情、
//! 流水线列表与自声明的能力、术语表、书架每条流水线的译文概况、按流水线阅读章节。
//!
//! 作为 `contract.rs` 的子模块共享那里的测试服务器与登录夹具。

use super::*;

use axum::http::header::COOKIE;

/// 给用户插一本最小的小说行，返回 novel_id。
pub(super) async fn insert_owned_novel(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    title: &str,
) -> String {
    use common::entities::novels;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    let novel_id = common::utils::uuid::new_novel_id();
    let now = chrono::Utc::now().timestamp();
    novels::ActiveModel {
        id: Set(novel_id.clone()),
        user_id: Set(user_id.to_owned()),
        folder_id: Set(None),
        title: Set(title.to_owned()),
        author: Set(None),
        format: Set("epub".into()),
        source_filename: Set("t.epub".into()),
        storage_path: Set("t".into()),
        cover_path: Set(None),
        filesize_bytes: Set(0),
        source_language: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        series_id: Set(None),
    }
    .insert(db)
    .await
    .expect("insert novel");
    novel_id
}

/// 插一条任务行；`progress` 为 (done, total, unit)。
#[allow(clippy::too_many_arguments)]
async fn insert_job_row(
    db: &sea_orm::DatabaseConnection,
    job_id: &str,
    user_id: &str,
    novel_id: &str,
    pipeline_name: &str,
    mode: &str,
    status: &str,
    stage: &str,
    created_at: i64,
    progress: (i64, i64, &str),
) {
    use common::entities::translation_jobs as J;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    J::ActiveModel {
        id: Set(job_id.to_owned()),
        user_id: Set(user_id.to_owned()),
        novel_id: Set(novel_id.to_owned()),
        status: Set(status.to_owned()),
        created_at: Set(created_at),
        updated_at: Set(created_at),
        job_kind: Set("premium".into()),
        checkpoint_json: Set(String::new()),
        pipeline_name: Set(pipeline_name.to_owned()),
        mode: Set(mode.to_owned()),
        stage: Set(stage.to_owned()),
        progress_done: Set(progress.0),
        progress_total: Set(progress.1),
        progress_unit: Set(progress.2.to_owned()),
    }
    .insert(db)
    .await
    .expect("insert job");
}

/// 插一条章节行，返回章节 id。
async fn insert_chapter_row(
    db: &sea_orm::DatabaseConnection,
    novel_id: &str,
    idx: i64,
    kind: &str,
) -> String {
    use common::entities::chapters;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    let chapter_id = common::utils::uuid::new_chapter_id();
    chapters::ActiveModel {
        id: Set(chapter_id.clone()),
        novel_id: Set(novel_id.to_owned()),
        chapter_idx: Set(idx),
        title: Set(Some(format!("第 {idx} 章"))),
        chapter_kind: Set(kind.to_owned()),
        source_text: Set("原文".into()),
        normalized_text: Set("原文".into()),
        source_doc_json: Set(String::new()),
        source_text_scalar_count: Set(2),
        summary: Set(None),
    }
    .insert(db)
    .await
    .expect("insert chapter");
    chapter_id
}

/// 插一条 (章节, 流水线) 译文行，`updated_at` 取当前时间。
async fn insert_translation_row(
    db: &sea_orm::DatabaseConnection,
    chapter_id: &str,
    pipeline: &str,
    text: &str,
    status: &str,
) {
    insert_translation_row_at(db, chapter_id, pipeline, text, status, chrono::Utc::now().timestamp()).await;
}

/// 同上，但显式指定 `updated_at`（主流水线按它裁决并列）。
async fn insert_translation_row_at(
    db: &sea_orm::DatabaseConnection,
    chapter_id: &str,
    pipeline: &str,
    text: &str,
    status: &str,
    updated_at: i64,
) {
    use common::entities::chapter_translations;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    chapter_translations::ActiveModel {
        chapter_id: Set(chapter_id.to_owned()),
        pipeline_name: Set(pipeline.to_owned()),
        translation_text: Set(text.to_owned()),
        translation_doc_json: Set(String::new()),
        translation_status: Set(status.to_owned()),
        translated_title: Set(None),
        updated_at: Set(updated_at),
    }
    .insert(db)
    .await
    .expect("insert chapter translation");
}

pub(super) async fn start_task(server: &TestServer, cookie: &str, body: Value) -> (u16, Value) {
    let resp = server
        .post("/api/v1/tasks")
        .add_header(COOKIE, cookie)
        .json(&body)
        .await;
    (resp.status_code().as_u16(), resp.json())
}

async fn cancel_task(server: &TestServer, cookie: &str, job_id: &str) {
    let resp = server
        .post(&format!("/api/v1/tasks/{job_id}/cancel"))
        .add_header(COOKIE, cookie)
        .await;
    resp.assert_status_ok();
}

async fn get_json(server: &TestServer, url: &str, cookie: &str) -> (u16, Value) {
    let resp = server.get(url).add_header(COOKIE, cookie).await;
    (resp.status_code().as_u16(), resp.json())
}

async fn put_json(server: &TestServer, url: &str, cookie: &str, body: Value) -> (u16, Value) {
    send_json(server, Method::PUT, url, cookie, body).await
}

async fn delete_term(server: &TestServer, url: &str, cookie: &str) -> (u16, Value) {
    delete_json(server, url, cookie).await
}

pub(super) fn message_of(body: &Value) -> String {
    body["message"].as_str().unwrap_or_default().to_string()
}

/// 模式：不传就是普通翻译；`retranslate` 整本重译；其余名字必须是该流水线自声明的动作键。
///
/// 与同流水线正在跑的任务模式不兼容时不复用，而是让请求失败——否则「开始翻译」会搭上一个不会翻译的动作任务。
#[tokio::test]
async fn task_modes_are_validated_and_only_compatible_active_jobs_are_reused() {
    use common::constants::premium_job_status;
    use common::entities::translation_jobs as J;
    use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "modes@example.com").await;
    let novel_id = insert_owned_novel(harness.db(), &owner_id, "modes").await;
    let server = harness.server();

    // 1. 不传模式 = 普通翻译
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["mode"], "translate");
    assert_eq!(body["data"]["pipeline_name"], "bootstrap_qa");
    assert_eq!(body["data"]["status"], "queued");
    assert_eq!(body["data"]["reused"], false);
    let translate_job = body["data"]["job_id"].as_str().expect("job_id").to_owned();

    // 2. 同流水线正在翻译：再点一次「翻译」复用；它的动作「预分析」与「重译」和它不兼容 → 400
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({
            "novel_id": novel_id, "pipeline_name": "bootstrap_qa", "mode": "translate"
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["job_id"], translate_job);
    assert_eq!(body["data"]["reused"], true);
    for mode in ["bootstrap", "retranslate"] {
        let (status, body) = start_task(
            server,
            &owner_cookie,
            serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa", "mode": mode }),
        )
        .await;
        assert_eq!(status, 400, "{mode}: {body}");
        let message = message_of(&body);
        assert!(message.contains("novel_busy"), "{message}");
    }

    // 3. 不是该流水线声明的动作 → 400 unknown_mode，不建任务
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa", "mode": "fast" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(message_of(&body), "unknown_mode: fast", "{body}");
    assert_eq!(
        J::Entity::find()
            .filter(J::Column::NovelId.eq(&novel_id))
            .count(harness.db())
            .await
            .expect("count jobs"),
        1,
        "被拒绝的请求不建任务"
    );

    // 4. 旧任务取消后可以建 jsonl_window 的「提取术语」任务；动作键原样落库
    cancel_task(server, &owner_cookie, &translate_job).await;
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({
            "novel_id": novel_id, "pipeline_name": "jsonl_window", "mode": "glossary"
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["mode"], "glossary");
    assert_eq!(body["data"]["pipeline_name"], "jsonl_window");
    let glossary_job = body["data"]["job_id"].as_str().expect("job id").to_owned();
    let row = J::Entity::find_by_id(&glossary_job)
        .one(harness.db())
        .await
        .expect("query job")
        .expect("job exists");
    assert_eq!(row.mode, "glossary");
    assert_eq!(row.status, premium_job_status::QUEUED);

    // 5. 动作进行中：同流水线的「翻译」不能复用它（它不会翻译）→ 400；再点同一动作则复用
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "jsonl_window" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    let message = message_of(&body);
    assert!(
        message.contains("novel_busy") && message.contains("glossary"),
        "{message}"
    );
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({
            "novel_id": novel_id, "pipeline_name": "jsonl_window", "mode": "glossary"
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["job_id"], glossary_job);
    assert_eq!(body["data"]["reused"], true);

    // 6. 动作结束后可以整本重译；模式名称首尾空白会被裁掉
    cancel_task(server, &owner_cookie, &glossary_job).await;
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({
            "novel_id": novel_id, "pipeline_name": "jsonl_window", "mode": " retranslate "
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["mode"], "retranslate");
}

/// 模式名只能是所选流水线自己声明的动作键；动作任务入库时 stage 为空串。
#[tokio::test]
async fn task_action_mode_is_validated_against_pipeline_actions() {
    use common::entities::translation_jobs as J;
    use sea_orm::EntityTrait;

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "actions@example.com").await;
    let novel_id = insert_owned_novel(harness.db(), &owner_id, "actions").await;
    let server = harness.server();

    for (pipeline, mode) in [("bootstrap_qa", "glossary"), ("jsonl_window", "bootstrap")] {
        let (status, body) = start_task(
            server,
            &owner_cookie,
            serde_json::json!({ "novel_id": novel_id, "pipeline_name": pipeline, "mode": mode }),
        )
        .await;
        assert_eq!(status, 400, "{pipeline}/{mode}: {body}");
        assert_eq!(message_of(&body), format!("unknown_mode: {mode}"), "{body}");
    }

    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa", "mode": "bootstrap" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let job_id = body["data"]["job_id"].as_str().expect("job_id");
    let row = J::Entity::find_by_id(job_id)
        .one(harness.db())
        .await
        .expect("query job")
        .expect("job exists");
    assert_eq!(row.mode, "bootstrap");
    assert_eq!(row.stage, "");
}

/// 列表与详情把模式、阶段、流水线、进度和小说标题一起交给前端；只看得到自己的任务。
#[tokio::test]
async fn task_list_and_detail_expose_mode_pipeline_and_reported_progress() {
    use common::constants::premium_job_status;

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "owner-list@example.com").await;
    let novel_id = insert_owned_novel(harness.db(), &owner_id, "进度之书").await;
    insert_job_row(
        harness.db(),
        "job_glossary",
        &owner_id,
        &novel_id,
        "jsonl_window",
        "glossary",
        premium_job_status::DONE,
        "extract",
        100,
        (2, 4, "round"),
    )
    .await;
    insert_job_row(
        harness.db(),
        "job_translate",
        &owner_id,
        &novel_id,
        "bootstrap_qa",
        "translate",
        premium_job_status::DONE,
        "finalize",
        200,
        (7, 10, "chapter"),
    )
    .await;
    insert_job_row(
        harness.db(),
        "job_retranslate",
        &owner_id,
        &novel_id,
        "jsonl_window",
        "retranslate",
        premium_job_status::FAILED,
        "",
        300,
        (0, 0, "block"),
    )
    .await;
    // 没登记流水线名称的老任务：展示时按默认流水线解析；写坏的模式按普通翻译展示
    insert_job_row(
        harness.db(),
        "job_legacy",
        &owner_id,
        &novel_id,
        "",
        "weird-mode",
        premium_job_status::DONE,
        "",
        50,
        (3, 3, "block"),
    )
    .await;

    let (status, page) = get_json(
        harness.server(),
        "/api/v1/tasks/page?per_page=3",
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["data"]["page"], 1);
    assert_eq!(page["data"]["per_page"], 3);
    assert_eq!(page["data"]["total"], 4);
    let items = page["data"]["items"].as_array().expect("items array");
    let ids: Vec<&str> = items
        .iter()
        .map(|item| item["job_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        ["job_retranslate", "job_translate", "job_glossary"],
        "最新的在前"
    );
    let retranslate = &items[0];
    assert_eq!(retranslate["novel_id"], novel_id);
    assert_eq!(retranslate["novel_title"], "进度之书");
    assert_eq!(retranslate["status"], "failed");
    assert_eq!(retranslate["pipeline_name"], "jsonl_window");
    assert_eq!(retranslate["mode"], "retranslate");
    assert_eq!(retranslate["stage"], "");
    assert_eq!(retranslate["created_at"], 300);
    assert_eq!(
        retranslate["progress"],
        serde_json::json!({ "unit": "block", "done": 0, "total": 0 })
    );
    assert_eq!(items[1]["pipeline_name"], "bootstrap_qa");
    assert_eq!(items[1]["stage"], "finalize");
    assert_eq!(items[2]["mode"], "glossary");
    assert_eq!(
        items[1]["progress"],
        serde_json::json!({ "unit": "chapter", "done": 7, "total": 10 })
    );

    // 第二页是那条老任务
    let (status, second) = get_json(
        harness.server(),
        "/api/v1/tasks/page?per_page=3&page=2",
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{second}");
    let items = second["data"]["items"].as_array().expect("items array");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["job_id"], "job_legacy");
    assert_eq!(
        items[0]["pipeline_name"], "bootstrap_qa",
        "空名称退默认流水线"
    );
    // 历史行里存的原始 mode 原样回显
    assert_eq!(items[0]["mode"], "weird-mode");

    // 按小说过滤
    let (status, filtered) = get_json(
        harness.server(),
        &format!("/api/v1/tasks/page?novel_id={novel_id}"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{filtered}");
    assert_eq!(filtered["data"]["total"], 4);

    // 详情
    let (status, detail) = get_json(
        harness.server(),
        "/api/v1/tasks/job_translate",
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{detail}");
    let data = &detail["data"];
    assert_eq!(data["job_id"], "job_translate");
    assert_eq!(data["novel_id"], novel_id);
    assert_eq!(data["status"], "done");
    assert_eq!(data["pipeline_name"], "bootstrap_qa");
    assert_eq!(data["mode"], "translate");
    assert_eq!(data["stage"], "finalize");
    assert_eq!(data["created_at"], 200);
    assert_eq!(
        data["progress"],
        serde_json::json!({ "unit": "chapter", "done": 7, "total": 10 })
    );

    // 别的用户看不到这本小说的任务，也读不到详情
    let (_other_id, other_cookie) =
        create_authenticated_user(harness.db(), "other-list@example.com").await;
    let (status, foreign) = get_json(harness.server(), "/api/v1/tasks/page", &other_cookie).await;
    assert_eq!(status, 200, "{foreign}");
    assert_eq!(foreign["data"]["total"], 0);
    let (status, foreign_detail) = get_json(
        harness.server(),
        "/api/v1/tasks/job_translate",
        &other_cookie,
    )
    .await;
    assert_eq!(status, 403, "{foreign_detail}");
}

/// 流水线列表说明有哪些流水线、哪条是默认、各自声明了哪些动作与术语表能力；
/// 术语表按 (书, 流水线) 取，交出用户术语与流水线自己产出的术语。
#[tokio::test]
async fn pipelines_are_listed_and_the_glossary_returns_pipeline_and_user_terms() {
    use common::pipeline_state::PipelineStateStore;

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "glossary@example.com").await;
    let novel_id = insert_owned_novel(harness.db(), &owner_id, "术语之书").await;
    let server = harness.server();
    let glossary_url = format!("/api/v1/novels/{novel_id}/pipelines/jsonl_window/glossary");

    // 未登录 → 401
    server
        .get("/api/v1/pipelines")
        .await
        .assert_status_unauthorized();
    server.get(&glossary_url).await.assert_status_unauthorized();

    // 流水线列表：动作与术语表能力由流水线自己声明
    let (status, listed) = get_json(server, "/api/v1/pipelines", &owner_cookie).await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed["data"]["active"], "bootstrap_qa");
    let items = listed["data"]["items"].as_array().expect("items array");
    let names: Vec<&str> = items
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bootstrap_qa", "jsonl_window"], "按名称排序");
    let item = |name: &str| {
        items
            .iter()
            .find(|item| item["name"] == name)
            .unwrap_or_else(|| panic!("pipeline {name}"))
    };
    assert_eq!(item("bootstrap_qa")["actions"][0]["key"], "bootstrap");
    assert_eq!(item("bootstrap_qa")["actions"].as_array().unwrap().len(), 1);
    assert_eq!(
        item("bootstrap_qa")["capabilities"],
        serde_json::json!({ "glossary": true, "glossary_editable": false })
    );
    assert_eq!(item("jsonl_window")["actions"][0]["key"], "glossary");
    assert_eq!(
        item("jsonl_window")["capabilities"],
        serde_json::json!({ "glossary": true, "glossary_editable": true })
    );
    for item in items {
        assert!(item.get("supports_analysis").is_none(), "{item}");
        assert!(!item["description"].as_str().unwrap().is_empty());
        assert!(!item["actions"][0]["label"].as_str().unwrap().is_empty());
    }

    // 术语：jsonl_window 的私有术语状态 + 一条用户术语
    PipelineStateStore::put_json(
        harness.db(),
        &novel_id,
        "jsonl_window",
        "novel",
        &novel_id,
        "glossary",
        &serde_json::json!({ "v": 1, "entries": [
            { "src": "セラ", "dst": "赛拉", "info": "女性角色" },
            { "src": "ヴァレン", "dst": "瓦伦", "info": "" }
        ]}),
    )
    .await
    .expect("seed pipeline glossary");
    let (status, body) = put_json(
        server,
        &glossary_url,
        &owner_cookie,
        serde_json::json!({ "source": "王都", "target": "王城", "note": "用户备注" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let user_id_term = body["data"]["id"].as_str().unwrap().to_owned();

    let (status, body) = get_json(server, &glossary_url, &owner_cookie).await;
    assert_eq!(status, 200, "{body}");
    let data = &body["data"];
    assert_eq!(data["novel_id"], novel_id);
    assert_eq!(data["pipeline"], "jsonl_window");
    assert_eq!(data["editable"], true);
    let terms = data["terms"].as_array().expect("terms");
    assert_eq!(terms.len(), 3, "{terms:?}");
    assert_eq!(
        terms[0],
        serde_json::json!({
            "id": user_id_term,
            "source": "王都", "target": "王城", "note": "用户备注", "origin": "user"
        })
    );
    let pipeline_terms = &terms[1..];
    assert_eq!(
        pipeline_terms[0],
        serde_json::json!({
            "id": "", "source": "セラ", "target": "赛拉", "note": "女性角色", "origin": "pipeline"
        })
    );
    assert_eq!(pipeline_terms[1]["source"], "ヴァレン");
    assert_eq!(pipeline_terms[1]["note"], Value::Null);

    // bootstrap_qa 没在这本书上跑过预分析：没有术语，且只读
    let (status, body) = get_json(
        server,
        &format!("/api/v1/novels/{novel_id}/pipelines/bootstrap_qa/glossary"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["pipeline"], "bootstrap_qa");
    assert_eq!(body["data"]["editable"], false);
    assert!(body["data"]["terms"].as_array().expect("terms").is_empty());

    // 未注册的名称 → 404；别人的书 → 404
    let (status, body) = get_json(
        server,
        &format!("/api/v1/novels/{novel_id}/pipelines/nope/glossary"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(message_of(&body), "unknown_pipeline: nope", "{body}");
    let (_other_id, other_cookie) =
        create_authenticated_user(harness.db(), "other-glossary@example.com").await;
    let (status, body) = get_json(server, &glossary_url, &other_cookie).await;
    assert_eq!(status, 404, "{body}");
}

/// 术语表写入边界：只读流水线 PUT/DELETE → 400；DELETE 不存在的 id → 404；PUT 空原文 → 400 且不写库。
#[tokio::test]
async fn glossary_write_boundaries() {
    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "boundaries@example.com").await;
    let novel_id = insert_owned_novel(harness.db(), &owner_id, "边界之书").await;
    let server = harness.server();
    let base = format!("/api/v1/novels/{novel_id}/pipelines");
    let window = format!("{base}/jsonl_window/glossary");
    let bootstrap = format!("{base}/bootstrap_qa/glossary");

    let terms_of = |body: &Value| body["data"]["terms"].as_array().cloned().unwrap_or_default();

    // PUT 空原文 → 400，术语表不变
    let (status, before) = get_json(server, &window, &owner_cookie).await;
    assert_eq!(status, 200, "{before}");
    let (status, body) = put_json(
        server,
        &window,
        &owner_cookie,
        serde_json::json!({ "source": "  ", "target": "爱丽丝" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(
        message_of(&body),
        "glossary_term_requires_source_and_target",
        "{body}"
    );
    let (status, after) = get_json(server, &window, &owner_cookie).await;
    assert_eq!(status, 200, "{after}");
    assert_eq!(terms_of(&after), terms_of(&before));

    // PUT 合法术语 → 200，带 id，来源 user
    let (status, body) = put_json(
        server,
        &window,
        &owner_cookie,
        serde_json::json!({ "source": "アリス", "target": "爱丽丝" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let data = &body["data"];
    assert!(!data["id"].as_str().unwrap().is_empty(), "{body}");
    assert_eq!(data["source"], "アリス");
    assert_eq!(data["target"], "爱丽丝");
    assert_eq!(data["note"], Value::Null);
    assert_eq!(data["origin"], "user");
    let term_id = data["id"].as_str().unwrap().to_owned();

    // DELETE 不存在的 id → 404；DELETE 该 id → ok
    let (status, body) = delete_term(server, &format!("{window}/nope"), &owner_cookie).await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(message_of(&body), "glossary_term_not_found: nope", "{body}");
    let (status, body) = delete_term(server, &format!("{window}/{term_id}"), &owner_cookie).await;
    assert_eq!(status, 200, "{body}");
    let (_, body) = get_json(server, &window, &owner_cookie).await;
    assert_eq!(terms_of(&body).len(), 0, "{body}");

    // bootstrap_qa 的术语表只读
    let (status, body) = get_json(server, &bootstrap, &owner_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["editable"], false);
    let (status, body) = put_json(
        server,
        &bootstrap,
        &owner_cookie,
        serde_json::json!({ "source": "アリス", "target": "爱丽丝" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(message_of(&body), "glossary_read_only: bootstrap_qa", "{body}");
    let (status, body) = delete_term(server, &format!("{bootstrap}/x"), &owner_cookie).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(message_of(&body), "glossary_read_only: bootstrap_qa", "{body}");

    // 未知流水线 → 404
    let (status, body) = put_json(
        server,
        &format!("{base}/nope/glossary"),
        &owner_cookie,
        serde_json::json!({ "source": "アリス", "target": "爱丽丝" }),
    )
    .await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(message_of(&body), "unknown_pipeline: nope", "{body}");
}

/// 一本书两条流水线各有一份译文：目录状态与正文都随 `pipeline` 参数切换；不传时用主流水线。
#[tokio::test]
async fn translations_coexist_per_pipeline_and_reading_selects_pipeline() {
    use common::constants::{chapter_kind, chapter_status};

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "reader@example.com").await;
    let novel_id = insert_owned_novel(harness.db(), &owner_id, "双译之书").await;
    let chapter = insert_chapter_row(harness.db(), &novel_id, 0, chapter_kind::STORY).await;
    let _illustration = insert_chapter_row(harness.db(), &novel_id, 1, chapter_kind::ILLUSTRATION).await;
    let base = chrono::Utc::now().timestamp();
    insert_translation_row_at(
        harness.db(),
        &chapter,
        "bootstrap_qa",
        "A",
        chapter_status::TRANSLATED,
        base,
    )
    .await;
    insert_translation_row_at(
        harness.db(),
        &chapter,
        "jsonl_window",
        "B",
        chapter_status::TRANSLATED,
        base + 5,
    )
    .await;
    let server = harness.server();

    let (status, toc) = get_json(
        server,
        &format!("/api/v1/novels/{novel_id}/toc?pipeline=bootstrap_qa"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{toc}");
    assert_eq!(toc["data"]["pipeline"], "bootstrap_qa");
    assert_eq!(toc["data"]["total"], 2);
    assert_eq!(toc["data"]["items"][0]["translation_status"], "translated");
    // 章节类型随目录一起下发：正文章节是 story
    assert_eq!(toc["data"]["items"][0]["chapter_kind"], "story");
    // 插画章节没有 chapter_translations 行：状态 no_translate、类型 illustration，客户端据此显示「不需要翻译」
    assert_eq!(toc["data"]["items"][1]["translation_status"], "no_translate");
    assert_eq!(toc["data"]["items"][1]["chapter_kind"], "illustration");

    let (status, body) = get_json(
        server,
        &format!("/api/v1/translation/chapter/{chapter}?pipeline=jsonl_window"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["translation_text"], "B");
    assert_eq!(body["data"]["pipeline_name"], "jsonl_window");
    assert_eq!(body["data"]["translation_status"], "translated");
    assert_eq!(body["data"]["chapter_kind"], "story");

    // pipeline 名两端的空白会被忽略（校验和查找都用去掉空白后的名字）
    let (status, padded) = get_json(
        server,
        &format!("/api/v1/novels/{novel_id}/toc?pipeline=%20bootstrap_qa%20"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{padded}");
    assert_eq!(padded["data"]["pipeline"], "bootstrap_qa");

    // 不带 pipeline：两条并列，按 updated_at 最新的 jsonl_window 为主流水线
    let (status, toc) = get_json(server, &format!("/api/v1/novels/{novel_id}/toc"), &owner_cookie).await;
    assert_eq!(status, 200, "{toc}");
    assert_eq!(toc["data"]["pipeline"], "jsonl_window");
    let (_, body) = get_json(
        server,
        &format!("/api/v1/translation/chapter/{chapter}"),
        &owner_cookie,
    )
    .await;
    assert_eq!(body["data"]["translation_text"], "B");
    assert_eq!(body["data"]["pipeline_name"], "jsonl_window");

    // 没有这条流水线译文的章节：状态 no_translate、正文为空，而不是别人的译文
    let other = insert_chapter_row(harness.db(), &novel_id, 2, chapter_kind::STORY).await;
    let (status, body) = get_json(
        server,
        &format!("/api/v1/translation/chapter/{other}?pipeline=bootstrap_qa"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["translation_text"], "");
    assert_eq!(body["data"]["translation_status"], "no_translate");
    assert_eq!(body["data"]["pipeline_name"], "bootstrap_qa");

    // 未注册的流水线 → 400
    let (status, body) = get_json(
        server,
        &format!("/api/v1/novels/{novel_id}/toc?pipeline=nope"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(message_of(&body), "unknown_pipeline: nope", "{body}");
}

/// 书架列表按流水线分别报告译文概况；章节接口按所选流水线给出状态与正文。
#[tokio::test]
async fn novel_list_reports_per_pipeline_translations_and_chapters_expose_pipeline() {
    use common::constants::{chapter_kind, chapter_status};

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "shelf@example.com").await;
    let with_chapters = insert_owned_novel(harness.db(), &owner_id, "有章节的书").await;
    let empty = insert_owned_novel(harness.db(), &owner_id, "还没译文的书").await;

    let translated = insert_chapter_row(harness.db(), &with_chapters, 0, chapter_kind::STORY).await;
    insert_chapter_row(harness.db(), &with_chapters, 1, chapter_kind::STORY).await;
    insert_chapter_row(harness.db(), &with_chapters, 2, chapter_kind::ILLUSTRATION).await;
    let translated_window = insert_chapter_row(harness.db(), &with_chapters, 3, chapter_kind::STORY).await;
    insert_translation_row(
        harness.db(),
        &translated,
        "bootstrap_qa",
        "赛拉笑了。",
        chapter_status::TRANSLATED,
    )
    .await;
    insert_translation_row(
        harness.db(),
        &translated_window,
        "jsonl_window",
        "窗口译文。",
        chapter_status::TRANSLATED,
    )
    .await;
    insert_translation_row(
        harness.db(),
        &translated_window,
        "bootstrap_qa",
        "",
        chapter_status::QA_FAILED,
    )
    .await;

    let (status, listed) = get_json(harness.server(), "/api/v1/novels", &owner_cookie).await;
    assert_eq!(status, 200, "{listed}");
    let novel_of = |id: &str| {
        listed["data"]["novels"]
            .as_array()
            .expect("novels")
            .iter()
            .find(|novel| novel["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("novel {id} listed"))
    };
    let row = novel_of(&with_chapters);
    assert_eq!(row["chapter_total"], 3, "插画章不算正文");
    assert!(row.get("chapter_translated").is_none(), "{row}");
    assert!(row.get("chapter_pending").is_none(), "{row}");
    assert_eq!(
        row["translations"],
        serde_json::json!([
            { "pipeline_name": "bootstrap_qa", "chapter_total": 3, "chapter_translated": 2, "chapter_pending": 1 },
            { "pipeline_name": "jsonl_window", "chapter_total": 3, "chapter_translated": 1, "chapter_pending": 2 }
        ]),
        "按流水线名排序；待翻译只数没有译文的正文章"
    );
    let with_chapters_row = row.clone();
    let row = novel_of(&empty);
    assert_eq!(row["chapter_total"], 0);
    assert_eq!(row["translations"], serde_json::json!([]));

    // 详情也带同样的概况
    let (status, detail) = get_json(
        harness.server(),
        &format!("/api/v1/novels/{with_chapters}"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["data"]["chapter_total"], 3);
    assert_eq!(detail["data"]["translations"], with_chapters_row["translations"]);

    for (chapter_id, pipeline, text, expected_status) in [
        (&translated, "bootstrap_qa", "赛拉笑了。", "translated"),
        (&translated, "jsonl_window", "", "no_translate"),
        (&translated_window, "jsonl_window", "窗口译文。", "translated"),
        (&translated_window, "bootstrap_qa", "", "qa_failed"),
    ] {
        let url = format!("/api/v1/translation/chapter/{chapter_id}?pipeline={pipeline}");
        let (status, body) = get_json(harness.server(), &url, &owner_cookie).await;
        assert_eq!(status, 200, "{body}");
        let data = &body["data"];
        assert_eq!(data["pipeline_name"], pipeline);
        assert_eq!(data["translation_status"], expected_status);
        assert_eq!(data["translation_text"], text);
        assert_eq!(data["total_chapters"], 4, "正文与插画章都算进总章数");
    }
}
