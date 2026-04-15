//! GET `/api/market-data/agent/series` — свечи и метрики на сетке (тот же SQL, что `/candles` без L2).

use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde::Serialize;

use crate::api::candles::execute_agent_candles_metrics_range;
use crate::error::{AppError, Result};
use crate::AppState;

pub(crate) const MAX_SERIES_RANGE_MS: i64 = 365_i64 * 24 * 60 * 60 * 1000;

#[derive(Debug, Deserialize)]
pub struct SeriesQuery {
    pub ticker: String,
    pub interval_secs: u32,
    pub from_ms: i64,
    pub to_ms: i64,
}

#[derive(Debug, Serialize)]
pub struct AgentSeriesResponse {
    pub timezone: &'static str,
    pub interval_secs: u32,
    pub ticker: String,
    pub from_ms: i64,
    pub to_ms: i64,
    pub gaps: Vec<serde_json::Value>,
    pub rows: Vec<jitro_engine::CandleRow>,
    pub metrics_version: &'static str,
}

pub async fn get_agent_series(
    State(state): State<AppState>,
    Query(q): Query<SeriesQuery>,
) -> Result<Json<AgentSeriesResponse>> {
    let ticker = q.ticker.trim();
    if ticker.is_empty() || q.from_ms > q.to_ms {
        return Err(AppError::InvalidQuery("invalid range or ticker".into()));
    }
    if q.interval_secs == 0 {
        return Err(AppError::InvalidQuery("interval_secs must be > 0".into()));
    }
    if q.to_ms - q.from_ms > MAX_SERIES_RANGE_MS {
        return Err(AppError::InvalidQuery(format!(
            "range exceeds {} ms (~365d)",
            MAX_SERIES_RANGE_MS
        )));
    }

    let ticker_owned = ticker.to_string();

    let Some(config) = state.db.config().await else {
        return Ok(Json(AgentSeriesResponse {
            timezone: "UTC",
            interval_secs: q.interval_secs,
            ticker: ticker_owned,
            from_ms: q.from_ms,
            to_ms: q.to_ms,
            gaps: vec![],
            rows: vec![],
            metrics_version: "calculated_metrics_v1",
        }));
    };
    if config.archive_path.is_none() {
        return Ok(Json(AgentSeriesResponse {
            timezone: "UTC",
            interval_secs: q.interval_secs,
            ticker: ticker_owned,
            from_ms: q.from_ms,
            to_ms: q.to_ms,
            gaps: vec![],
            rows: vec![],
            metrics_version: "calculated_metrics_v1",
        }));
    }

    let from_ms = q.from_ms;
    let to_ms = q.to_ms;
    let interval_secs = q.interval_secs;
    let ticker_block = ticker_owned.clone();

    let conn = state.db.get_connection().await?;
    let rows = tokio::task::spawn_blocking(move || {
        execute_agent_candles_metrics_range(
            conn.connection(),
            &ticker_block,
            interval_secs,
            from_ms,
            to_ms,
        )
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    Ok(Json(AgentSeriesResponse {
        timezone: "UTC",
        interval_secs: q.interval_secs,
        ticker: ticker_owned,
        from_ms: q.from_ms,
        to_ms: q.to_ms,
        gaps: vec![],
        rows,
        metrics_version: "calculated_metrics_v1",
    }))
}
