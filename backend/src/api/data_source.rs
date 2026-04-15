use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::AppState;
use crate::error::{AppError, Result};

#[derive(Debug, Deserialize)]
pub struct SetDataSourceRequest {
    pub archive_path: String,
}

#[derive(Debug, Serialize)]
pub struct DataSourceResponse {
    pub archive_path: Option<PathBuf>,
    /// When true, viewport/search/LLM use Rust+Lua pipeline; Prompt Lab uses Lua Data instead of SQL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_rust_pipeline: Option<bool>,
}

pub async fn get_data_source(
    State(state): State<AppState>,
) -> Json<DataSourceResponse> {
    let config = state.db.config().await;
    let (archive_path, use_rust_pipeline) = config
        .map(|c| (c.archive_path, Some(c.use_rust_pipeline)))
        .unwrap_or((None, None));
    Json(DataSourceResponse {
        archive_path,
        use_rust_pipeline,
    })
}

pub async fn set_data_source(
    State(state): State<AppState>,
    Json(req): Json<SetDataSourceRequest>,
) -> Result<Json<DataSourceResponse>> {
    let path = PathBuf::from(&req.archive_path);
    if !path.exists() {
        return Err(AppError::InvalidQuery(format!(
            "Path does not exist: {}",
            path.display()
        )));
    }
    if !path.is_dir() {
        return Err(AppError::InvalidQuery(format!(
            "Not a directory: {}",
            path.display()
        )));
    }
    let has_raw = path.join("raw").exists() && path.join("raw").is_dir();
    let has_calculated = path.join("calculated_metrics").exists();
    if !has_raw && !has_calculated {
        return Err(AppError::InvalidQuery(format!(
            "Archive must contain raw/ or calculated_metrics/ (missing in {})",
            path.display()
        )));
    }
    state.db.set_archive_path(path.clone()).await?;
    let config = state.db.config().await;
    let use_rust_pipeline = config.map(|c| c.use_rust_pipeline);
    Ok(Json(DataSourceResponse {
        archive_path: Some(path),
        use_rust_pipeline,
    }))
}
