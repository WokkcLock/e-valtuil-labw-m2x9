use axum::extract::{Multipart, Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use serde::Deserialize;
use uuid::Uuid;

use crate::audit::{log_audit, AuditEntry};
use crate::error::{AppError, AppResult, ApiResponse};
use crate::modules::auth::middleware::AuthUser;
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

pub async fn upload_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> AppResult<Response> {
    let mut uploaded_file: Option<(String, String, Vec<u8>)> = None;

    while let Some(field) = multipart.next_field().await.map_err(|e| {
        AppError::BadRequest(format!("multipart error: {}", e))
    })? {
        let name = field.name().unwrap_or("").to_string();
        if name == "file" {
            let filename = field.file_name().unwrap_or("unknown").to_string();

            if !storage::is_allowed_extension(&filename) {
                return Err(AppError::BadRequest("only epub and pdf files are allowed".into()));
            }

            let data = field.bytes().await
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

    storage::ensure_user_dir(&state.config.upload_dir, &auth_user.user.id)?;
    let storage_path = storage::generate_storage_path(
        &state.config.upload_dir,
        &auth_user.user.id,
        &extension,
    );

    std::fs::write(&storage_path, &file_data)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to write file: {}", e)))?;

    let parse_result = parser::parse_novel(&storage_path, &extension).await?;

    let novel_id = format!("n_{}", Uuid::now_v7());
    let now = chrono::Utc::now().timestamp();
    let safe_filename = storage::sanitize_filename(&filename);

    let cover_path = if let Some(cover_data) = &parse_result.cover_data {
        let path = storage::generate_cover_path(&state.config.cover_dir, &novel_id);
        std::fs::create_dir_all(&state.config.cover_dir).ok();
        std::fs::write(&path, cover_data).ok();
        Some(path.to_string_lossy().to_string())
    } else {
        None
    };

    sqlx::query(
        "INSERT INTO novels (id, user_id, title, author, format, source_filename, storage_path, cover_path, filesize_bytes, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&novel_id)
    .bind(&auth_user.user.id)
    .bind(&parse_result.title)
    .bind(&parse_result.author)
    .bind(&extension)
    .bind(&safe_filename)
    .bind(storage_path.to_string_lossy().to_string())
    .bind(&cover_path)
    .bind(file_data.len() as i64)
    .bind(now)
    .bind(now)
    .execute(&state.pool)
    .await?;

    for (i, chapter) in parse_result.chapters.iter().enumerate() {
        let chapter_id = format!("cp_{}", Uuid::now_v7());
        let source_text_hash = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(chapter.source_text.as_bytes());
            hex::encode(hasher.finalize())
        };

        sqlx::query(
            "INSERT INTO chapters_or_pages (id, novel_id, idx, title, source_text, source_text_hash, char_count)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&chapter_id)
        .bind(&novel_id)
        .bind(i as i64)
        .bind(&chapter.title)
        .bind(&chapter.source_text)
        .bind(&source_text_hash)
        .bind(chapter.source_text.len() as i64)
        .execute(&state.pool)
        .await?;
    }

    log_audit(
        &state.pool,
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
        "title": parse_result.title,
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

    let novels: Vec<Novel> = if let Some(folder_id) = &query.folder_id {
        sqlx::query_as::<_, Novel>(
            "SELECT * FROM novels WHERE user_id = ? AND folder_id = ?
             ORDER BY created_at DESC LIMIT ? OFFSET ?",
        )
        .bind(&auth_user.user.id)
        .bind(folder_id)
        .bind(per_page)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query_as::<_, Novel>(
            "SELECT * FROM novels WHERE user_id = ?
             ORDER BY created_at DESC LIMIT ? OFFSET ?",
        )
        .bind(&auth_user.user.id)
        .bind(per_page)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?
    };

    let total: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM novels WHERE user_id = ?")
        .bind(&auth_user.user.id)
        .fetch_one(&state.pool)
        .await?;

    Ok(ApiResponse::success_with(NovelListResponse {
        novels: novels.into_iter().map(NovelListItem::from).collect(),
        total: total.0,
    }))
}

pub async fn get_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;
    Ok(ApiResponse::success_with(NovelDetail::from(novel)))
}

pub async fn delete_novel(
    State(state): State<AppState>,
    auth_user: AuthUser,
    headers: HeaderMap,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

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

    sqlx::query("DELETE FROM novels WHERE id = ?")
        .bind(&novel_id)
        .execute(&state.pool)
        .await?;

    log_audit(
        &state.pool,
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
    let novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let data = std::fs::read(&novel.storage_path)
        .map_err(|e| AppError::Internal(anyhow::anyhow!("failed to read file: {}", e)))?;

    let content_type = match novel.format.as_str() {
        "epub" => "application/epub+zip",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    };

    let body = axum::body::Body::from(data);
    let response = axum::response::Response::builder()
        .status(200)
        .header("Content-Type", content_type)
        .header("Content-Disposition", format!("attachment; filename=\"{}\"", novel.source_filename))
        .body(body)
        .unwrap();

    Ok(response)
}

pub async fn get_cover(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(novel_id): AxumPath<String>,
) -> AppResult<Response> {
    let novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    let cover_path = novel.cover_path.ok_or_else(|| AppError::NotFound("no_cover".into()))?;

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
    let _novel = fetch_user_novel(&state.pool, &auth_user.user.id, &novel_id).await?;

    if let Some(folder_id) = &req.folder_id {
        let _folder = sqlx::query_as::<_, Folder>(
            "SELECT * FROM folders WHERE id = ? AND user_id = ?",
        )
        .bind(folder_id)
        .bind(&auth_user.user.id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("folder_not_found".into()))?;
    }

    let now = chrono::Utc::now().timestamp();
    sqlx::query("UPDATE novels SET folder_id = ?, updated_at = ? WHERE id = ?")
        .bind(&req.folder_id)
        .bind(now)
        .bind(&novel_id)
        .execute(&state.pool)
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

    sqlx::query("INSERT INTO folders (id, user_id, name, created_at) VALUES (?, ?, ?, ?)")
        .bind(&id)
        .bind(&auth_user.user.id)
        .bind(&name)
        .bind(now)
        .execute(&state.pool)
        .await?;

    Ok(ApiResponse::success_with(serde_json::json!({
        "folder_id": id,
        "name": name,
    })))
}

pub async fn list_folders(
    State(state): State<AppState>,
    auth_user: AuthUser,
) -> AppResult<Response> {
    let folders: Vec<Folder> =
        sqlx::query_as("SELECT * FROM folders WHERE user_id = ? ORDER BY name")
            .bind(&auth_user.user.id)
            .fetch_all(&state.pool)
            .await?;

    Ok(ApiResponse::success_with(&folders))
}

pub async fn delete_folder(
    State(state): State<AppState>,
    auth_user: AuthUser,
    AxumPath(folder_id): AxumPath<String>,
) -> AppResult<Response> {
    let _folder = sqlx::query_as::<_, Folder>(
        "SELECT * FROM folders WHERE id = ? AND user_id = ?",
    )
    .bind(&folder_id)
    .bind(&auth_user.user.id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::NotFound("folder_not_found".into()))?;

    sqlx::query("DELETE FROM folders WHERE id = ?")
        .bind(&folder_id)
        .execute(&state.pool)
        .await?;

    Ok(ApiResponse::success())
}

async fn fetch_user_novel(
    pool: &sqlx::SqlitePool,
    user_id: &str,
    novel_id: &str,
) -> AppResult<Novel> {
    sqlx::query_as::<_, Novel>("SELECT * FROM novels WHERE id = ? AND user_id = ?")
        .bind(novel_id)
        .bind(user_id)
        .fetch_optional(pool)
        .await?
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
