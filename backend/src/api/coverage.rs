use axum::extract::State;
use axum::Json;
use serde::Serialize;
use crate::db::get_coverage_parquet;
use crate::error::Result;
use crate::AppState;

#[derive(Debug, Serialize)]
pub struct CoverageResponse {
    pub dates: Vec<String>,
    pub source: String,
}

pub async fn get_coverage(State(state): State<AppState>) -> Result<Json<CoverageResponse>> {
    let config = state.db.config().await
        .ok_or(crate::error::AppError::NoDataSourceConfigured)?;
    let (dates, source) = if let Some(ref archive_path) = config.archive_path {
        let dates = tokio::task::spawn_blocking({
            let path = archive_path.clone();
            move || get_coverage_parquet(&path)
        })
        .await
        .map_err(|e| crate::error::AppError::Internal(e.to_string()))??;
        (dates, "parquet".to_string())
    } else {
        (Vec::new(), "file".to_string())
    };
    Ok(Json(CoverageResponse { dates, source }))
}
