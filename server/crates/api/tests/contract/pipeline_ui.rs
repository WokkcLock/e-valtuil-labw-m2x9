//! 前端操作流水线所需的接口契约：任务模式（翻译 / 训练 / 重译）、任务列表与详情、
//! 流水线列表、术语表、书架章节概况、章节的译文来源。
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
        progress_done: Set(progress.0),
        progress_total: Set(progress.1),
        progress_unit: Set(progress.2.to_owned()),
    }
    .insert(db)
    .await
    .expect("insert job");
}

/// 插一条章节行，返回章节 id。
#[allow(clippy::too_many_arguments)]
async fn insert_chapter_row(
    db: &sea_orm::DatabaseConnection,
    novel_id: &str,
    idx: i64,
    kind: &str,
    status: &str,
    translation_text: &str,
    translation_doc_json: &str,
) -> String {
    use common::entities::chapters;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    let chapter_id = common::utils::uuid::new_chapter_id();
    chapters::ActiveModel {
        id: Set(chapter_id.clone()),
        novel_id: Set(novel_id.to_owned()),
        chapter_idx: Set(idx),
        title: Set(Some(format!("第 {idx} 章"))),
        translated_title: Set(None),
        chapter_kind: Set(kind.to_owned()),
        source_text: Set("原文".into()),
        normalized_text: Set("原文".into()),
        source_doc_json: Set(String::new()),
        source_text_scalar_count: Set(2),
        summary: Set(None),
        translation_text: Set(translation_text.to_owned()),
        translation_doc_json: Set(translation_doc_json.to_owned()),
        translation_status: Set(status.to_owned()),
    }
    .insert(db)
    .await
    .expect("insert chapter");
    chapter_id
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

pub(super) fn message_of(body: &Value) -> String {
    body["message"].as_str().unwrap_or_default().to_string()
}

/// 模式：不传就是普通翻译；`analyze` 只做预分析，`retranslate` 整本重译。
///
/// 与同流水线正在跑的任务模式不兼容时不复用，而是让请求失败——否则「开始翻译」会搭上一个不会翻译的训练任务。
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

    // 2. 同流水线正在翻译：再点一次「翻译」复用；「训练」与「重译」和它不兼容 → 400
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
    for mode in ["analyze", "retranslate"] {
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

    // 3. 未知模式 → 400，不建任务
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "bootstrap_qa", "mode": "fast" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(message_of(&body).contains("unknown_mode"), "{body}");
    assert_eq!(
        J::Entity::find()
            .filter(J::Column::NovelId.eq(&novel_id))
            .count(harness.db())
            .await
            .expect("count jobs"),
        1,
        "被拒绝的请求不建任务"
    );

    // 4. 旧任务取消后可以建训练任务；模式原样落库
    cancel_task(server, &owner_cookie, &translate_job).await;
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({
            "novel_id": novel_id, "pipeline_name": "jsonl_window", "mode": "analyze"
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["mode"], "analyze");
    assert_eq!(body["data"]["pipeline_name"], "jsonl_window");
    let analyze_job = body["data"]["job_id"].as_str().expect("job id").to_owned();
    let row = J::Entity::find_by_id(&analyze_job)
        .one(harness.db())
        .await
        .expect("query job")
        .expect("job exists");
    assert_eq!(row.mode, "analyze");
    assert_eq!(row.status, premium_job_status::QUEUED);

    // 5. 训练进行中：同流水线的「翻译」不能复用它（它不会翻译）→ 400；再点「训练」则复用
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({ "novel_id": novel_id, "pipeline_name": "jsonl_window" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    let message = message_of(&body);
    assert!(
        message.contains("novel_busy") && message.contains("analyze"),
        "{message}"
    );
    let (status, body) = start_task(
        server,
        &owner_cookie,
        serde_json::json!({
            "novel_id": novel_id, "pipeline_name": "jsonl_window", "mode": "analyze"
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["job_id"], analyze_job);
    assert_eq!(body["data"]["reused"], true);

    // 6. 训练结束后可以整本重译；模式名称首尾空白会被裁掉
    cancel_task(server, &owner_cookie, &analyze_job).await;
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

/// 列表与详情把模式、流水线、进度和小说标题一起交给前端；只看得到自己的任务。
#[tokio::test]
async fn task_list_and_detail_expose_mode_pipeline_and_reported_progress() {
    use common::constants::premium_job_status;

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "owner-list@example.com").await;
    let novel_id = insert_owned_novel(harness.db(), &owner_id, "进度之书").await;
    insert_job_row(
        harness.db(),
        "job_analyze",
        &owner_id,
        &novel_id,
        "jsonl_window",
        "analyze",
        premium_job_status::DONE,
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
        300,
        (0, 0, "block"),
    )
    .await;
    // 没登记流水线名称的老任务：展示时按配置的 active_pipeline 解析；写坏的模式按普通翻译展示
    insert_job_row(
        harness.db(),
        "job_legacy",
        &owner_id,
        &novel_id,
        "",
        "weird-mode",
        premium_job_status::DONE,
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
        ["job_retranslate", "job_translate", "job_analyze"],
        "最新的在前"
    );
    let retranslate = &items[0];
    assert_eq!(retranslate["novel_id"], novel_id);
    assert_eq!(retranslate["novel_title"], "进度之书");
    assert_eq!(retranslate["status"], "failed");
    assert_eq!(retranslate["pipeline_name"], "jsonl_window");
    assert_eq!(retranslate["mode"], "retranslate");
    assert_eq!(retranslate["created_at"], 300);
    assert_eq!(
        retranslate["progress"],
        serde_json::json!({ "unit": "block", "done": 0, "total": 0 })
    );
    assert_eq!(items[1]["pipeline_name"], "bootstrap_qa");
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
    assert_eq!(items[0]["mode"], "translate");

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

/// 流水线列表说明有哪些流水线、哪条是默认、能否单独训练；术语表交出预分析结果与用户术语。
#[tokio::test]
async fn pipelines_are_listed_and_the_glossary_returns_pipeline_and_user_terms() {
    use common::constants::{
        glossary_origin, glossary_scope_type, glossary_status, glossary_term_type,
    };
    use common::entities::glossary_entries;
    use common::pipeline_state::PipelineStateStore;
    use sea_orm::{ActiveModelTrait, ActiveValue::Set};

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "glossary@example.com").await;
    let novel_id = insert_owned_novel(harness.db(), &owner_id, "术语之书").await;
    let server = harness.server();
    let glossary_url = format!("/api/v1/novels/{novel_id}/glossary");

    // 未登录 → 401
    server
        .get("/api/v1/pipelines")
        .await
        .assert_status_unauthorized();
    server.get(&glossary_url).await.assert_status_unauthorized();

    // 流水线列表
    let (status, listed) = get_json(server, "/api/v1/pipelines", &owner_cookie).await;
    assert_eq!(status, 200, "{listed}");
    assert_eq!(listed["data"]["active"], "bootstrap_qa");
    let items = listed["data"]["items"].as_array().expect("items array");
    let names: Vec<&str> = items
        .iter()
        .map(|item| item["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bootstrap_qa", "jsonl_window"], "按名称排序");
    for item in items {
        assert_eq!(item["supports_analysis"], true, "{item}");
        assert!(!item["description"].as_str().unwrap().is_empty());
    }

    // 术语：jsonl_window 的私有术语状态 + 一条用户术语 + 几条不该出现的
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
    let now = chrono::Utc::now().timestamp();
    for (id, scope, scope_id, status, src) in [
        (
            "ge_user",
            glossary_scope_type::NOVEL,
            Some(novel_id.clone()),
            glossary_status::APPROVED,
            "王都",
        ),
        (
            "ge_rejected",
            glossary_scope_type::NOVEL,
            Some(novel_id.clone()),
            glossary_status::REJECTED,
            "驳回的",
        ),
        (
            "ge_foreign",
            glossary_scope_type::NOVEL,
            Some("别人的书".into()),
            glossary_status::APPROVED,
            "别书的",
        ),
        (
            "ge_chapter",
            glossary_scope_type::CHAPTER,
            Some("ch_x".into()),
            glossary_status::APPROVED,
            "章内的",
        ),
    ] {
        glossary_entries::ActiveModel {
            id: Set(id.to_owned()),
            scope_type: Set(scope.to_owned()),
            scope_id: Set(scope_id),
            source_term: Set(Some(src.to_owned())),
            target_term: Set(Some("译名".into())),
            term_type: Set(glossary_term_type::TERM.to_owned()),
            prompt_hint: Set(None),
            description: Set(Some("用户备注".into())),
            status: Set(status.to_owned()),
            origin: Set(glossary_origin::USER.to_owned()),
            priority: Set(0),
            note: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
        }
        .insert(harness.db())
        .await
        .expect("insert glossary entry");
    }

    let (status, body) = get_json(
        server,
        &format!("{glossary_url}?pipeline=jsonl_window"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let data = &body["data"];
    assert_eq!(data["novel_id"], novel_id);
    assert_eq!(data["pipeline"], "jsonl_window");
    let terms = data["terms"].as_array().expect("terms");
    assert_eq!(terms.len(), 2);
    assert_eq!(
        terms[0],
        serde_json::json!({
            "source": "セラ", "target": "赛拉", "note": "女性角色",
            "origin": "pipeline", "term_type": null
        })
    );
    let user_terms = data["user_terms"].as_array().expect("user_terms");
    assert_eq!(
        user_terms.len(),
        1,
        "驳回的、别本书的、章内的都不算：{user_terms:?}"
    );
    assert_eq!(
        user_terms[0],
        serde_json::json!({
            "source": "王都", "target": "译名", "note": "用户备注",
            "origin": "user", "term_type": "term"
        })
    );

    // bootstrap_qa 没在这本书上跑过预分析：没有流水线术语，用户术语照旧
    let (status, body) = get_json(
        server,
        &format!("{glossary_url}?pipeline=bootstrap_qa"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["pipeline"], "bootstrap_qa");
    assert!(body["data"]["terms"].as_array().expect("terms").is_empty());
    assert_eq!(
        body["data"]["user_terms"]
            .as_array()
            .expect("user terms")
            .len(),
        1
    );

    // 不传 pipeline 用默认流水线
    let (status, body) = get_json(server, &glossary_url, &owner_cookie).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["data"]["pipeline"], "bootstrap_qa");

    // 未注册的名称 → 400；别人的书 → 404
    let (status, body) = get_json(
        server,
        &format!("{glossary_url}?pipeline=nope"),
        &owner_cookie,
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(message_of(&body).contains("unknown_pipeline"), "{body}");
    let (_other_id, other_cookie) =
        create_authenticated_user(harness.db(), "other-glossary@example.com").await;
    let (status, body) = get_json(server, &glossary_url, &other_cookie).await;
    assert_eq!(status, 404, "{body}");
}

/// 书架列表带每本书的章节翻译概况；章节接口说明状态和产出译文的流水线。
#[tokio::test]
async fn novel_list_reports_chapter_progress_and_chapters_expose_status_and_pipeline() {
    use common::constants::{chapter_kind, chapter_status};

    let harness = spawn_isolated_harness().await;
    let (owner_id, owner_cookie) =
        create_authenticated_user(harness.db(), "shelf@example.com").await;
    let with_chapters = insert_owned_novel(harness.db(), &owner_id, "有章节的书").await;
    let empty = insert_owned_novel(harness.db(), &owner_id, "还没章节的书").await;

    let window_doc = serde_json::to_string(
        &translate::contract::ChapterTranslationOutput::from_one_to_one(
            "jsonl_window",
            None,
            Default::default(),
            Default::default(),
        ),
    )
    .unwrap();
    let translated = insert_chapter_row(
        harness.db(),
        &with_chapters,
        0,
        chapter_kind::STORY,
        chapter_status::TRANSLATED,
        "赛拉笑了。",
        &window_doc,
    )
    .await;
    insert_chapter_row(
        harness.db(),
        &with_chapters,
        1,
        chapter_kind::STORY,
        chapter_status::QA_FAILED,
        "修不好的译文。",
        &window_doc,
    )
    .await;
    insert_chapter_row(
        harness.db(),
        &with_chapters,
        2,
        chapter_kind::STORY,
        chapter_status::NO_TRANSLATE,
        "",
        "",
    )
    .await;
    insert_chapter_row(
        harness.db(),
        &with_chapters,
        3,
        chapter_kind::STORY,
        chapter_status::SKIPPED,
        "",
        "",
    )
    .await;
    insert_chapter_row(
        harness.db(),
        &with_chapters,
        4,
        chapter_kind::ILLUSTRATION,
        chapter_status::SKIPPED,
        "",
        "",
    )
    .await;
    // 译文 IR 还没落库的老数据：状态已是 translated，但没有流水线可报
    let legacy = insert_chapter_row(
        harness.db(),
        &with_chapters,
        5,
        chapter_kind::STORY,
        chapter_status::TRANSLATED,
        "旧译文。",
        "",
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
    assert_eq!(row["chapter_total"], 5, "插画章不算正文");
    assert_eq!(
        row["chapter_translated"], 3,
        "translated / qa_failed 都已有译文"
    );
    assert_eq!(row["chapter_pending"], 1, "跳过的不算待翻译");
    let row = novel_of(&empty);
    assert_eq!(row["chapter_total"], 0);
    assert_eq!(row["chapter_translated"], 0);
    assert_eq!(row["chapter_pending"], 0);

    for (chapter_id, pipeline, text) in [
        (&translated, "jsonl_window", "赛拉笑了。"),
        (&legacy, "", "旧译文。"),
    ] {
        let url = format!("/api/v1/translation/chapter/{chapter_id}");
        let (status, body) = get_json(harness.server(), &url, &owner_cookie).await;
        assert_eq!(status, 200, "{body}");
        let data = &body["data"];
        assert_eq!(data["translation_status"], "translated");
        assert_eq!(
            data["pipeline_name"],
            if pipeline.is_empty() {
                Value::Null
            } else {
                Value::String(pipeline.to_owned())
            }
        );
        assert_eq!(data["translation_text"], text);
        assert_eq!(data["total_chapters"], 6, "正文与插画章都算进总章数");
    }
}
