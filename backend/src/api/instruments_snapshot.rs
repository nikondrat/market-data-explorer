//! GET снимка полей инструмента из Parquet (`instruments_snapshot`).

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde_json::json;

use crate::instruments_snapshot::InstrumentSnapshotRow;
use crate::AppState;

pub async fn get_instrument_row(
    State(state): State<AppState>,
    Path(ticker): Path<String>,
) -> Result<Json<InstrumentSnapshotRow>, (StatusCode, Json<serde_json::Value>)> {
    let t = ticker.trim();
    if t.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "empty ticker" })),
        ));
    }

    match state.instruments_snapshot.get(t) {
        Some(row) => Ok(Json(row.clone())),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "ticker not in instruments snapshot",
                "ticker": t
            })),
        )),
    }
}
