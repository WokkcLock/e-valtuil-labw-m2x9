use std::collections::HashMap;

use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect, TransactionTrait,
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use common::audit::{AuditEntry, log_audit};
use common::constants::chapter_status;
use common::doc_ir::ChapterKind;
use common::entities;
use common::error::{ApiResponse, AppError, AppResult};
use common::pipeline_state::PipelineStateStore;
use crate::auth::middleware::AuthUser;
use crate::state::AppState;
use common::storage;

use super::models::*;
use common::parser;

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListNovelsQuery {
    /// 按文件夹 ID 过滤（可选，不传则返回所有）
    pub folder_id: Option<String>,
    /// 页码（从 1 开始，默认 1）
    pub page: Option<i64>,
    /// 每页条数（默认 20，上限 100）
    pub per_page: Option<i64>,
}

/// 上传小说文件（EPUB）并解析入库。
///
/// 处理流程：
/// 1. 从 multipart 表单中提取 `file` 字段，校验扩展名和文件大小
/// 2. 将原始文件持久化到用户专属目录
/// 3. 调用解析器提取标题、作者、封面和章节内容
/// 4. 写入 `novels` 表及对应的 `chapters` 记录
/// 5. 记录审计日志
#[utoipa::path(
    post,
    summary = "上传小说（EPUB）并解析入库",
    path = "/api/v1/novels/upload",
    request_body(content_type = "multipart/form-data", content = serde_json::Value, description = "multipart 表单，字段名 `file`，仅允许 EPUB，大小上限由服务端配置（默认 100MB）"),
    responses((status = 200, description = "上传并解析成功，返回 novel_id / title / chapters_count", body = serde_json::Value)),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn upload_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> AppResult<Response> {
    // 从 multipart 中提取 file 字段
    let mut uploaded_file: Option<(String, String, Vec<u8>)> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::BadRequest(format!("multipart error: {}", e)))?
    {
        // multipart key
        let name = field.name().unwrap_or("").to_string();
        if name == "file" {
            let filename = field.file_name().unwrap_or("unknown").to_string();

            if !storage::is_allowed_extension(&filename) {
                return Err(AppError::BadRequest("only epub files are allowed".into()));
            }

            let data = field
                .bytes()
                .await
                .map_err(|e| AppError::BadRequest(format!("failed to read file: {}", e)))?;

            let max_bytes = state.config.upload_max_mb * 1024 * 1024;
            if data.len() as u64 > max_bytes {
                return Err(AppError::BadRequest("file too large".into()));
            }

            let ext = storage::get_extension(&filename);
            uploaded_file = Some((filename, ext, data.to_vec()));
            break;
        }
    }

    let (filename, extension, file_data) =
        uploaded_file.ok_or_else(|| AppError::BadRequest("no file provided".into()))?;

    // 将原始文件保存到磁盘，使用 RAII guard 确保任意后续失败（含解析/序列化/写资产/事务失败）均清理全部落盘文件
    let mut cleanup = UploadCleanupGuard::new();
    storage::ensure_user_dir(&state.config.upload_dir, &auth_user.user.id)?;
    let storage_path =
        storage::generate_storage_path(&state.config.upload_dir, &auth_user.user.id, &extension);

    std::fs::write(&storage_path, &file_data)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to write file: {}", e)))?;
    cleanup.storage_path = Some(storage_path.clone());

    // 解析小说内容（标题、作者、章节、封面）
    let parse_result = parser::parse_novel(&storage_path, &extension).await?;

    let novel_id = common::utils::uuid::new_novel_id();
    let now = chrono::Utc::now().timestamp();
    let safe_filename = storage::sanitize_filename(&filename);

    // 提取并保存封面图片（仅在真正写盘成功时记录 cover_path，避免落库悬空路径）
    let cover_path = if let Some(cover_data) = &parse_result.cover_data {
        let path = storage::generate_cover_path(&state.config.cover_dir, &novel_id);
        match std::fs::create_dir_all(&state.config.cover_dir)
            .and_then(|()| std::fs::write(&path, cover_data))
        {
            Ok(()) => {
                cleanup.cover_path = Some(path.clone());
                Some(path.to_string_lossy().to_string())
            }
            Err(e) => {
                tracing::warn!(
                    novel_id = %novel_id,
                    path = %path.display(),
                    error = %e,
                    "failed to write cover image; continuing without cover"
                );
                None
            }
        }
    } else {
        None
    };

    // 预序列化每章的 Doc IR 与初始翻译状态（在写磁盘资源与入库前校验）
    let chapter_payloads: Vec<(String, String)> = parse_result
        .chapters
        .iter()
        .map(|chapter| {
            let source_doc_json = serde_json::to_string(&chapter.doc)
                .map_err(|e| AppError::Internal(anyhow::anyhow!("serialize doc_ir: {}", e)))?;
            let translation_status = if chapter.doc.kind == ChapterKind::Story {
                chapter_status::NO_TRANSLATE
            } else {
                chapter_status::SKIPPED
            };
            Ok((source_doc_json, translation_status.to_string()))
        })
        .collect::<AppResult<Vec<_>>>()?;

    // 持久化提取出的插图资源
    if !parse_result.assets.is_empty() {
        let assets_dir = storage::novel_assets_dir(&state.config.upload_dir, &novel_id);
        std::fs::create_dir_all(&assets_dir).map_err(|e| {
            AppError::Internal(anyhow::anyhow!("failed to create assets dir: {}", e))
        })?;
        cleanup.assets_dir = Some(assets_dir.clone());
        for asset in &parse_result.assets {
            if !storage::is_safe_asset_name(&asset.asset_name) {
                return Err(AppError::Internal(anyhow::anyhow!(
                    "unsafe extracted asset name: {}",
                    asset.asset_name
                )));
            }
            let asset_path = assets_dir.join(&asset.asset_name);
            std::fs::write(&asset_path, &asset.data).map_err(|e| {
                AppError::Internal(anyhow::anyhow!(
                    "failed to write asset {}: {}",
                    asset.asset_name,
                    e
                ))
            })?;
        }
    }

    // 事务内原子写入 novels 表及 chapters 表（与具体流水线彻底解耦，不再预切 chapter_sections）
    let novel_model = entities::novels::ActiveModel {
        id: Set(novel_id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        folder_id: Set(None),
        title: Set(parse_result.title.clone()),
        author: Set(parse_result.author.clone()),
        format: Set(extension),
        source_filename: Set(safe_filename),
        storage_path: Set(storage_path.to_string_lossy().to_string()),
        cover_path: Set(cover_path),
        filesize_bytes: Set(file_data.len() as i64),
        source_language: Set(parse_result.detected_language.clone()),
        created_at: Set(now),
        updated_at: Set(now),
        series_id: Set(None),
    };

    let txn = state.db.begin().await?;
    novel_model.insert(&txn).await?;

    for (i, (chapter, (source_doc_json, translation_status))) in parse_result
        .chapters
        .iter()
        .zip(chapter_payloads)
        .enumerate()
    {
        let chapter_id = common::utils::uuid::new_chapter_id();
        let normalized_scalar_count = chapter.normalized_text.chars().count() as i64;

        let ch = entities::chapters::ActiveModel {
            id: Set(chapter_id),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(i as i64),
            title: Set(chapter.title.clone()),
            translated_title: Set(None),
            chapter_kind: Set(chapter.doc.kind.as_str().to_string()),
            source_text: Set(chapter.source_text.clone()),
            normalized_text: Set(chapter.normalized_text.clone()),
            source_doc_json: Set(source_doc_json),
            source_text_scalar_count: Set(normalized_scalar_count),
            summary: Set(None),
            translation_text: Set(String::new()),
            translation_doc_json: Set(String::new()),
            translation_status: Set(translation_status),
        };
        ch.insert(&txn).await?;
    }

    txn.commit().await?;
    cleanup.disarm();

    // 审计日志（失败不影响主流程）
    log_audit(
        &state.db,
        AuditEntry {
            user_id: Some(auth_user.user.id.clone()),
            action: "upload".into(),
            resource_id: Some(novel_id.clone()),
            ip: extract_ip(&headers),
            user_agent: extract_user_agent(&headers),
            result: "success".into(),
        },
    )
    .await
    .ok();

    Ok(ApiResponse::success_with(serde_json::json!({
        "novel_id": novel_id,
        "title": parse_result.title.clone(),
        "chapters_count": parse_result.chapters.len(),
    })))
}

#[utoipa::path(
    get,
    summary = "小说列表（分页）",
    path = "/api/v1/novels",
    params(ListNovelsQuery),
    responses((status = 200, description = "当前用户小说分页列表", body = NovelListResponse)),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn list_novels(
    State(state): State<AppState>,
    auth_user: AuthUser,
    Query(query): Query<ListNovelsQuery>,
) -> AppResult<Response> {
    let page = query.page.unwrap_or(1).max(1);
    let per_page = query.per_page.unwrap_or(20).min(100);
    let offset = (page - 1) * per_page;

    let mut q = entities::novels::Entity::find()
        .filter(entities::novels::Column::UserId.eq(&auth_user.user.id));

    if let Some(folder_id) = &query.folder_id {
        q = q.filter(entities::novels::Column::FolderId.eq(folder_id));
    }

    let total = q.clone().count(&state.db).await? as i64;

    let novels: Vec<Novel> = q
        .order_by_desc(entities::novels::Column::CreatedAt)
        .limit(Some(per_page as u64))
        .offset(Some(offset as u64))
        .all(&state.db)
        .await?
        .into_iter()
        .map(Novel::from)
        .collect();

    // 书卡要显示「译了几章 / 共几章」：一次分组查询取回这一页所有书的章节统计
    let summaries = chapter_summaries(
        &state.db,
        &novels
            .iter()
            .map(|novel| novel.id.clone())
            .collect::<Vec<_>>(),
    )
    .await?;

    Ok(ApiResponse::success_with(NovelListResponse {
        novels: novels
            .into_iter()
            .map(|novel| {
                let summary = summaries.get(&novel.id).copied().unwrap_or_default();
                NovelListItem::from(novel).with_summary(summary)
            })
            .collect(),
        total,
    }))
}

/// 每本书 story 章节的翻译概况，按小说 id 索引。只读状态列，不碰译文正文。
///
/// `translated` 是已有译文、可以阅读的章节（`translated` / `qa_failed`）；`pending` 是还没译的，
/// 跳过的章节两边都不算。
async fn chapter_summaries(
    db: &sea_orm::DatabaseConnection,
    novel_ids: &[String],
) -> AppResult<HashMap<String, ChapterSummary>> {
    let mut summaries: HashMap<String, ChapterSummary> = HashMap::new();
    if novel_ids.is_empty() {
        return Ok(summaries);
    }
    let rows: Vec<(String, String)> = entities::chapters::Entity::find()
        .select_only()
        .column(entities::chapters::Column::NovelId)
        .column(entities::chapters::Column::TranslationStatus)
        .filter(entities::chapters::Column::NovelId.is_in(novel_ids.to_vec()))
        .filter(entities::chapters::Column::ChapterKind.eq(common::constants::chapter_kind::STORY))
        .into_tuple::<(String, String)>()
        .all(db)
        .await?;
    for (novel_id, status) in rows {
        let summary = summaries.entry(novel_id).or_default();
        summary.total += 1;
        match status.as_str() {
            chapter_status::TRANSLATED | chapter_status::QA_FAILED => summary.translated += 1,
            chapter_status::SKIPPED => {}
            _ => summary.pending += 1,
        }
    }
    Ok(summaries)
}

#[utoipa::path(
    get,
    summary = "小说详情",
    path = "/api/v1/novels/{novel_id}",
    params(("novel_id" = String, Path, description = "小说 ID")),
    responses((status = 200, description = "小说详情", body = NovelDetail)),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn get_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;
    Ok(ApiResponse::success_with(NovelDetail::from(novel)))
}

#[utoipa::path(
    delete,
    summary = "删除小说",
    path = "/api/v1/novels/{novel_id}",
    params(("novel_id" = String, Path, description = "小说 ID")),
    responses((status = 200, description = "小说已删除（含级联章节/section/进度）", body = serde_json::Value)),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn delete_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    // Business-layer cascade: delete all DB records first so a DB failure never leaves
    // rows pointing to already-deleted disk files.

    // Delete pipeline_states for this novel
    PipelineStateStore::delete_by_novel(&state.db, &novel_id).await?;

    // Delete translation_jobs by novel_id
    entities::translation_jobs::Entity::delete_many()
        .filter(entities::translation_jobs::Column::NovelId.eq(&novel_id))
        .exec(&state.db)
        .await?;

    // Delete glossary_entries for this novel
    entities::glossary_entries::Entity::delete_many()
        .filter(entities::glossary_entries::Column::ScopeType.eq("novel"))
        .filter(entities::glossary_entries::Column::ScopeId.eq(&novel_id))
        .exec(&state.db)
        .await?;

    // Get chapter IDs, then delete sections by chapter_id
    let chapter_ids: Vec<String> = entities::chapters::Entity::find()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .all(&state.db)
        .await?
        .iter()
        .map(|c| c.id.clone())
        .collect();

    if !chapter_ids.is_empty() {
        entities::chapter_sections::Entity::delete_many()
            .filter(entities::chapter_sections::Column::ChapterId.is_in(chapter_ids))
            .exec(&state.db)
            .await?;
    }

    // Delete chapters by novel_id
    entities::chapters::Entity::delete_many()
        .filter(entities::chapters::Column::NovelId.eq(&novel_id))
        .exec(&state.db)
        .await?;

    // Delete reading_progress by novel_id
    entities::reading_progress::Entity::delete_many()
        .filter(entities::reading_progress::Column::NovelId.eq(&novel_id))
        .exec(&state.db)
        .await?;

    entities::novels::Entity::delete_by_id(&novel_id)
        .exec(&state.db)
        .await?;

    // Remove disk artifacts after DB cascade succeeds
    let path = std::path::Path::new(&novel.storage_path);
    if path.exists() {
        std::fs::remove_file(path).ok();
    }
    if let Some(cover) = &novel.cover_path {
        let cover_path = std::path::Path::new(cover);
        if cover_path.exists() {
            std::fs::remove_file(cover_path).ok();
        }
    }
    let assets_dir = storage::novel_assets_dir(&state.config.upload_dir, &novel_id);
    if assets_dir.exists() {
        std::fs::remove_dir_all(&assets_dir).ok();
    }

    log_audit(
        &state.db,
        AuditEntry {
            user_id: Some(auth_user.user.id.clone()),
            action: "delete".into(),
            resource_id: Some(novel_id),
            ip: extract_ip(&headers),
            user_agent: extract_user_agent(&headers),
            result: "success".into(),
        },
    )
    .await
    .ok();

    Ok(ApiResponse::success())
}

#[utoipa::path(
    get,
    summary = "下载小说原文件",
    path = "/api/v1/novels/{novel_id}/download",
    params(("novel_id" = String, Path, description = "小说 ID")),
    responses((status = 200, description = "原始文件流（epub=application/epub+zip），Content-Disposition: attachment", content_type = "application/octet-stream")),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn download_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let data = std::fs::read(&novel.storage_path)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to read file: {}", e)))?;

    let content_type = match novel.format.as_str() {
        "epub" => "application/epub+zip",
        _ => "application/octet-stream",
    };

    let body = axum::body::Body::from(data);
    let disposition = format_attachment_content_disposition(&novel.source_filename);
    let response = axum::response::Response::builder()
        .status(200)
        .header("Content-Type", content_type)
        .header("Content-Disposition", disposition)
        .body(body)
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(response)
}

#[utoipa::path(
    get,
    summary = "获取小说封面",
    path = "/api/v1/novels/{novel_id}/cover",
    params(("novel_id" = String, Path, description = "小说 ID")),
    responses((status = 200, description = "封面图片（image/jpeg）", content_type = "image/jpeg")),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn get_cover(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let cover_path = novel
        .cover_path
        .ok_or_else(|| AppError::NotFound("no_cover".into()))?;

    let data = std::fs::read(&cover_path)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to read cover: {}", e)))?;

    let body = axum::body::Body::from(data);
    let response = axum::response::Response::builder()
        .status(200)
        .header("Content-Type", "image/jpeg")
        .body(body)
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(response)
}

#[utoipa::path(
    get,
    summary = "获取小说插图资源",
    path = "/api/v1/novels/{novel_id}/assets/{asset_name}",
    params(
        ("novel_id" = String, Path, description = "小说 ID"),
        ("asset_name" = String, Path, description = "插图资源文件名（如 asset_0001.png）"),
    ),
    responses((status = 200, description = "插图静态资源（带强缓存与 nosniff；SVG 附带 CSP sandbox）", content_type = "application/octet-stream")),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn get_novel_asset(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath((novel_id, asset_name)): AxumPath<(String, String)>,
) -> AppResult<Response> {
    if !storage::is_safe_asset_name(&asset_name) {
        return Err(AppError::BadRequest("invalid_asset_name".into()));
    }

    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    let asset_path =
        storage::novel_assets_dir(&state.config.upload_dir, &novel_id).join(&asset_name);
    let data = match std::fs::read(&asset_path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(AppError::NotFound("asset_not_found".into()));
        }
        Err(e) => {
            return Err(AppError::Internal(anyhow::anyhow!(
                "failed to read asset: {}",
                e
            )));
        }
    };
    let mime = parser::image_dim::detect_image_mime(&asset_name, &data);

    let mut builder = axum::response::Response::builder()
        .status(200)
        .header("Content-Type", mime)
        .header("Cache-Control", "private, max-age=31536000, immutable")
        .header("X-Content-Type-Options", "nosniff");
    if mime == "image/svg+xml" {
        builder = builder.header("Content-Security-Policy", "sandbox");
    }

    let response = builder
        .body(axum::body::Body::from(data))
        .map_err(|e| AppError::Internal(e.into()))?;

    Ok(response)
}

#[utoipa::path(
    patch,
    summary = "移动小说到文件夹",
    path = "/api/v1/novels/{novel_id}/folder",
    params(("novel_id" = String, Path, description = "小说 ID")),
    request_body = MoveToFolderRequest,
    responses((status = 200, description = "小说已移动到指定文件夹（folder_id 为 null 表示移出文件夹）", body = serde_json::Value)),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn move_to_folder(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
    axum::Json(req): axum::Json<MoveToFolderRequest>,
) -> AppResult<Response> {
    let _novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

    if let Some(folder_id) = &req.folder_id {
        let _folder = entities::folders::Entity::find()
            .filter(entities::folders::Column::Id.eq(folder_id))
            .filter(entities::folders::Column::UserId.eq(&auth_user.user.id))
            .one(&state.db)
            .await?
            .ok_or_else(|| AppError::NotFound("folder_not_found".into()))?;
    }

    let now = chrono::Utc::now().timestamp();
    entities::novels::Entity::update_many()
        .col_expr(
            entities::novels::Column::FolderId,
            sea_orm::sea_query::Expr::value(req.folder_id.clone()),
        )
        .col_expr(
            entities::novels::Column::UpdatedAt,
            sea_orm::sea_query::Expr::value(now),
        )
        .filter(entities::novels::Column::Id.eq(&novel_id))
        .exec(&state.db)
        .await?;

    Ok(ApiResponse::success())
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateFolderRequest {
    /// 文件夹名称（1-100 字符）
    pub name: String,
}

#[utoipa::path(
    post,
    summary = "创建文件夹",
    path = "/api/v1/folders",
    request_body = CreateFolderRequest,
    responses((status = 200, description = "文件夹已创建，返回 folder_id / name", body = serde_json::Value)),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn create_folder(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<CreateFolderRequest>,
) -> AppResult<Response> {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.len() > 100 {
        return Err(AppError::BadRequest("invalid folder name".into()));
    }

    let id = common::utils::uuid::new_folder_id();
    let now = chrono::Utc::now().timestamp();

    let folder = entities::folders::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(auth_user.user.id.clone()),
        name: Set(name.clone()),
        created_at: Set(now),
    };
    folder.insert(&state.db).await?;

    Ok(ApiResponse::success_with(serde_json::json!({
        "folder_id": id,
        "name": name,
    })))
}

#[utoipa::path(
    get,
    summary = "文件夹列表",
    path = "/api/v1/folders",
    responses((status = 200, description = "当前用户所有文件夹", body = serde_json::Value)),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn list_folders(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> AppResult<Response> {
    let folders: Vec<Folder> = entities::folders::Entity::find()
        .filter(entities::folders::Column::UserId.eq(&auth_user.user.id))
        .order_by_asc(entities::folders::Column::Name)
        .all(&state.db)
        .await?
        .into_iter()
        .map(Folder::from)
        .collect();

    Ok(ApiResponse::success_with(&folders))
}

#[utoipa::path(
    delete,
    summary = "删除文件夹",
    path = "/api/v1/folders/{folder_id}",
    params(("folder_id" = String, Path, description = "文件夹 ID")),
    responses((status = 200, description = "文件夹已删除，其下小说 folder_id 置空", body = serde_json::Value)),
    tag = "小说管理",
    security(("session" = [])),
)]
pub async fn delete_folder(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(folder_id): AxumPath<String>,
) -> AppResult<Response> {
    let _folder = entities::folders::Entity::find()
        .filter(entities::folders::Column::Id.eq(&folder_id))
        .filter(entities::folders::Column::UserId.eq(&auth_user.user.id))
        .one(&state.db)
        .await?
        .ok_or_else(|| AppError::NotFound("folder_not_found".into()))?;

    // Business-layer cascade: set novels.folder_id = NULL for novels in this folder
    let now = chrono::Utc::now().timestamp();
    entities::novels::Entity::update_many()
        .col_expr(
            entities::novels::Column::FolderId,
            sea_orm::sea_query::Expr::value(None::<String>),
        )
        .col_expr(
            entities::novels::Column::UpdatedAt,
            sea_orm::sea_query::Expr::value(now),
        )
        .filter(entities::novels::Column::FolderId.eq(&folder_id))
        .exec(&state.db)
        .await?;

    entities::folders::Entity::delete_by_id(&folder_id)
        .exec(&state.db)
        .await?;

    Ok(ApiResponse::success())
}

async fn fetch_user_novel(
    db: &sea_orm::DatabaseConnection,
    user_id: &str,
    novel_id: &str,
) -> AppResult<Novel> {
    entities::novels::Entity::find()
        .filter(entities::novels::Column::Id.eq(novel_id))
        .filter(entities::novels::Column::UserId.eq(user_id))
        .one(db)
        .await?
        .map(Novel::from)
        .ok_or_else(|| AppError::NotFound("novel_not_found".into()))
}

fn extract_ip(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-forwarded-for")
        .or_else(|| headers.get("x-real-ip"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or(s).trim().to_string())
}

fn extract_user_agent(headers: &HeaderMap) -> Option<String> {
    headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

struct UploadCleanupGuard {
    storage_path: Option<std::path::PathBuf>,
    cover_path: Option<std::path::PathBuf>,
    assets_dir: Option<std::path::PathBuf>,
    disarmed: bool,
}

impl UploadCleanupGuard {
    fn new() -> Self {
        Self {
            storage_path: None,
            cover_path: None,
            assets_dir: None,
            disarmed: false,
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for UploadCleanupGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        if let Some(ref p) = self.storage_path {
            let _ = std::fs::remove_file(p);
        }
        if let Some(ref p) = self.cover_path {
            let _ = std::fs::remove_file(p);
        }
        if let Some(ref dir) = self.assets_dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// 构造 RFC 6266 / RFC 5987 兼容的 `Content-Disposition` 响应头值，保证非 ASCII 文件名
/// （如 `"你好.epub"`）既不会破坏 HTTP 头部合法性，又能在现代浏览器中保留原始 UTF-8 文件名。
fn format_attachment_content_disposition(filename: &str) -> String {
    let ascii_fallback: String = filename
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let ascii_fallback = if ascii_fallback.is_empty() {
        "download".to_string()
    } else {
        ascii_fallback
    };

    let mut encoded = String::with_capacity(filename.len() * 3);
    for &b in filename.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~') {
            encoded.push(b as char);
        } else {
            encoded.push_str(&format!("%{:02X}", b));
        }
    }
    format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{}",
        ascii_fallback, encoded
    )
}
