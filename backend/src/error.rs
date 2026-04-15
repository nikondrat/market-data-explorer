use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("Database error: {0}")]
    Database(#[from] duckdb::Error),
    
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    
    #[error("Invalid query: {0}")]
    InvalidQuery(String),
    
    #[error("Query timeout")]
    Timeout,

    #[error("No data source configured. Set archive path via POST /api/market-data/data-source or MARKET_DATA_ARCHIVE_PATH.")]
    NoDataSourceConfigured,

    #[error("Internal error: {0}")]
    Internal(String),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error_message) = match self {
            AppError::Database(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            AppError::Io(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
            AppError::InvalidQuery(msg) => (StatusCode::BAD_REQUEST, msg),
            AppError::Timeout => (StatusCode::REQUEST_TIMEOUT, "Query timeout".to_string()),
            AppError::NoDataSourceConfigured => (StatusCode::SERVICE_UNAVAILABLE, "No data source configured. Set archive path via POST /api/market-data/data-source or MARKET_DATA_ARCHIVE_PATH.".to_string()),
            AppError::Internal(msg) => (StatusCode::INTERNAL_SERVER_ERROR, msg),
        };

        let body = Json(json!({
            "error": error_message
        }));

        (status, body).into_response()
    }
}

pub type Result<T> = std::result::Result<T, AppError>;
