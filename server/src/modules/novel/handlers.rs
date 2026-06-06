use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter,
    QueryOrder, QuerySelect,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::audit::{AuditEntry, log_audit};
use crate::entities;
use crate::error::{ApiResponse, AppError, AppResult};
use crate::modules::auth::middleware::AuthUser;
use crate::modules::translation::splitter::split_by_sentences;
use crate::state::AppState;
use crate::storage;

use super::models::*;
use super::parser;

#[derive(Debug, Deserialize)]
pub struct ListNovelsQuery {
    pub folder_id: Option<String>,
    pub page: Option<i64>,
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

    // 将原始文件保存到磁盘
    storage::ensure_user_dir(&state.config.upload_dir, &auth_user.user.id)?;
    let storage_path =
        storage::generate_storage_path(&state.config.upload_dir, &auth_user.user.id, &extension);

    std::fs::write(&storage_path, &file_data)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to write file: {}", e)))?;

    // 解析小说内容（标题、作者、章节、封面）
    let parse_result = parser::parse_novel(&storage_path, &extension).await?;

    let novel_id = format!("n_{}", Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();
    let safe_filename = storage::sanitize_filename(&filename);

    // 提取并保存封面图片
    let cover_path = if let Some(cover_data) = &parse_result.cover_data {
        let path = storage::generate_cover_path(&state.config.cover_dir, &novel_id);
        std::fs::create_dir_all(&state.config.cover_dir).ok();
        std::fs::write(&path, cover_data).ok();
        Some(path.to_string_lossy().to_string())
    } else {
        None
    };

    // 写入 novels 表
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
        source_language: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        all_prefetched: Set(false),
        series_id: Set(None),
        premium_status: Set(None),
        bootstrap_data_json: Set(None),
    };
    novel_model.insert(&state.db).await?;

    // 逐章写入 chapters 表，同时计算原文哈希用于变更检测
    let mut chapter_ids: Vec<String> = Vec::new();
    for (i, chapter) in parse_result.chapters.iter().enumerate() {
        let chapter_id = format!("ch_{}", Uuid::now_v7());
        chapter_ids.push(chapter_id.clone());
        let source_text_hash = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(chapter.source_text.as_bytes());
            hex::encode(hasher.finalize())
        };

        let normalized_scalar_count = chapter.normalized_text.chars().count() as i64;

        let ch = entities::chapters::ActiveModel {
            id: Set(chapter_id),
            novel_id: Set(novel_id.clone()),
            chapter_idx: Set(i as i64),
            title: Set(chapter.title.clone()),
            source_text: Set(chapter.source_text.clone()),
            source_text_hash: Set(source_text_hash),
            normalized_text: Set(chapter.normalized_text.clone()),
            source_text_scalar_count: Set(normalized_scalar_count),
            is_prefetch: Set(false),
            translated_title: Set(None),
            premium_status: Set(None),
            summary: Set(None),
        };
        ch.insert(&state.db).await?;
    }

    // Create chapter sections for each chapter
    let section_target_scalar_count = state.config.section_split_target_scalar_count as usize;
    for (i, chapter) in parse_result.chapters.iter().enumerate() {
        let chapter_id = &chapter_ids[i];
        let splits = split_by_sentences(&chapter.normalized_text, section_target_scalar_count);

        for (j, split) in splits.into_iter().enumerate() {
            let split_scalar_count = split.source_text.chars().count() as i64;
            let section = entities::chapter_sections::ActiveModel {
                id: Set(format!("s_{}", Uuid::now_v7())),
                chapter_id: Set(chapter_id.clone()),
                novel_id: Set(novel_id.clone()),
                section_idx: Set(j as i64),
                source_text_scalar_start: Set(split.source_text_scalar_start as i64),
                source_text_scalar_end: Set(split.source_text_scalar_end as i64),
                source_text: Set(split.source_text),
                source_text_scalar_count: Set(split_scalar_count),
                status: Set("active".to_string()),
                created_at: Set(now),
            };
            section.insert(&state.db).await?;
        }
    }

    // Auto-queue translation for chapter 1
    if !chapter_ids.is_empty() {
        let first_chapter_id = chapter_ids[0].clone();
        let target_ids = vec![first_chapter_id.clone()];
        let job_id = format!("tj_{}", Uuid::now_v7());
        let job = entities::translation_jobs::ActiveModel {
            id: Set(job_id),
            user_id: Set(auth_user.user.id.clone()),
            novel_id: Set(novel_id.clone()),
            status: Set("queued".to_string()),
            retry_count: Set(0),
            max_retries: Set(3),
            last_error_message: Set(None),
            created_at: Set(now),
            updated_at: Set(now),
            job_kind: Set("prefetch_chapters".to_string()),
            workset_json: Set(serde_json::to_string(&target_ids).unwrap()),
            attempt_total: Set(1),
            attempt_done: Set(0),
            last_error_code: Set(None),
            mode: Set("fast".to_string()),
        };
        job.insert(&state.db).await?;

        // Mark chapter 1 as prefetched
        entities::chapters::Entity::update_many()
            .col_expr(
                entities::chapters::Column::IsPrefetch,
                sea_orm::sea_query::Expr::value(true),
            )
            .filter(entities::chapters::Column::Id.eq(&first_chapter_id))
            .exec(&state.db)
            .await?;
    }

    // Async: detect source language
    {
        let db = state.db.clone();
        let novel_id = novel_id.clone();
        let provider_cfg = state.config.active_provider().clone();
        let model_cfg = state.config.resolve_model_config(None);
        let limiter = state.llm_rate_limiter.clone();
        tokio::spawn(async move {
            let provider = crate::modules::translation::providers::build_provider(&provider_cfg);
            match crate::modules::translation::service::detect_novel_language(
                &db,
                &novel_id,
                provider.as_ref(),
                &model_cfg.model,
                model_cfg.temperature,
                &model_cfg.extra_params,
                Some(&limiter),
            )
            .await
            {
                Ok(lang) => {
                    tracing::info!(novel = %novel_id, source_language = %lang, "language detection completed")
                }
                Err(e) => {
                    tracing::warn!(novel = %novel_id, error = ?e, "language detection failed")
                }
            }
        });
    }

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

    Ok(ApiResponse::success_with(NovelListResponse {
        novels: novels.into_iter().map(NovelListItem::from).collect(),
        total,
    }))
}

pub async fn get_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;
    Ok(ApiResponse::success_with(NovelDetail::from(novel)))
}

pub async fn delete_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.db, &auth_user.user.id, &novel_id).await?;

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

    // Business-layer cascade: delete all dependent records before the novel itself.

    // Delete translation_results by novel_id
    entities::translation_results::Entity::delete_many()
        .filter(entities::translation_results::Column::NovelId.eq(&novel_id))
        .exec(&state.db)
        .await?;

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

    // Delete glossary_proposals for this novel
    entities::glossary_proposals::Entity::delete_many()
        .filter(entities::glossary_proposals::Column::NovelId.eq(&novel_id))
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

    // Invalidate translation cache for this novel
    state
        .translation_cache
        .invalidate_by_novel(&novel_id)
        .await?;

    entities::novels::Entity::delete_by_id(&novel_id)
        .exec(&state.db)
        .await?;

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
    let response = axum::response::Response::builder()
        .status(200)
        .header("Content-Type", content_type)
        .header(
            "Content-Disposition",
            format!("attachment; filename=\"{}\"", novel.source_filename),
        )
        .body(body)
        .unwrap();

    Ok(response)
}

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
        .unwrap();

    Ok(response)
}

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

#[derive(Debug, Deserialize)]
pub struct CreateFolderRequest {
    pub name: String,
}

pub async fn create_folder(
    State(state): State<AppState>,
    auth_user: AuthUser,
    axum::Json(req): axum::Json<CreateFolderRequest>,
) -> AppResult<Response> {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.len() > 100 {
        return Err(AppError::BadRequest("invalid folder name".into()));
    }

    let id = format!("f_{}", Uuid::now_v7());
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
