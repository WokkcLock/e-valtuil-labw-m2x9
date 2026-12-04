#[cfg(feature = "http")]
use axum::http::StatusCode;
#[cfg(feature = "http")]
use axum::response::{IntoResponse, Response};
#[cfg(feature = "http")]
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("bad request: {0}")]
    BadRequest(String),

    #[error("unauthorized")]
    Unauthorized,

    #[error("forbidden: {0}")]
    Forbidden(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("conflict: {0}")]
    Conflict(String),

    #[error("internal server error")]
    Internal(#[from] anyhow::Error),

    #[error("database error")]
    Database(#[from] sea_orm::DbErr),

    #[error("io error")]
    Io(#[from] std::io::Error),
}

#[cfg(feature = "http")]
/// API 统一响应结构
pub struct ApiResponse<T: serde::Serialize> {
    pub code: i32,
    pub message: String,
    pub data: Option<T>,
}

#[cfg(feature = "http")]
impl<T: serde::Serialize> axum::response::IntoResponse for ApiResponse<T> {
    fn into_response(self) -> Response {
        let body = json!({
            "code": self.code,
            "message": self.message,
            "data": self.data,
        });
        (StatusCode::OK, axum::Json(body)).into_response()
    }
}

#[cfg(feature = "http")]
impl ApiResponse<()> {
    pub fn success() -> Response {
        Self {
            code: 0,
            message: "ok".into(),
            data: Some(()),
        }
        .into_response()
    }

    pub fn success_with<T: serde::Serialize>(data: T) -> Response {
        ApiResponse {
            code: 0,
            message: "ok".into(),
            data: Some(data),
        }
        .into_response()
    }
}

#[cfg(feature = "http")]
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, code, message) = match &self {
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, 40000, msg.clone()),
            AppError::Unauthorized => (StatusCode::UNAUTHORIZED, 40100, "unauthorized".into()),
            AppError::Forbidden(msg) => (StatusCode::FORBIDDEN, 40300, msg.clone()),
            AppError::NotFound(msg) => (StatusCode::NOT_FOUND, 40400, msg.clone()),
            AppError::Conflict(msg) => (StatusCode::CONFLICT, 40900, msg.clone()),
            AppError::Internal(e) => {
                tracing::error!("internal error: {:?}", e);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    50000,
                    "internal_server_error".into(),
                )
            }
            AppError::Database(e) => {
                tracing::error!("database error: {:?}", e);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    50001,
                    "database_error".into(),
                )
            }
            AppError::Io(e) => {
                tracing::error!("io error: {:?}", e);
                (StatusCode::INTERNAL_SERVER_ERROR, 50002, "io_error".into())
            }
        };

        let body = json!({
            "code": code,
            "message": message,
            "data": null,
        });

        (status, axum::Json(body)).into_response()
    }
}

pub type AppResult<T> = Result<T, AppError>;
