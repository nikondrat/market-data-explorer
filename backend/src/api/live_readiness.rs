//! Live mode: archive freshness vs wall clock (no second cache — uses same metrics table as `latest-time`).

use axum::extract::{Query, State};
use axum::Json;
use serde::Serialize;
use std::collections::HashMap;

use crate::api::candles::latest_time_sql;
use crate::error::{AppError, Result};
use crate::AppState;

/// Max lag between last row in `market_data_metrics` and UTC now to consider archive "ready" for Live.
/// Default: 120 minutes. Set to `0` to require data in the same minute (often too strict).
fn max_lag_minutes() -> i64 {
    std::env::var("MARKET_DATA_LIVE_MAX_LAG_MINUTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120)
}

fn is_ts_ready_for_live(latest_ts_ms: i64, now_ms: i64, max_lag_minutes: i64) -> bool {
    let max_lag_ms = max_lag_minutes.max(0) * 60_000;
    now_ms.saturating_sub(latest_ts_ms) <= max_lag_ms
}

#[derive(Debug, Serialize)]
pub struct LiveReadinessResponse {
    /// When true, last tick in archive is within [max_lag_minutes] of now (and ticker has data).
    pub ready: bool,
    /// Max(timestamp) in metrics for this ticker, ms since epoch UTC, if any row exists.
    pub latest_ts_ms: Option<i64>,
    /// Seconds between `Utc::now` and `latest_ts_ms` when both defined; null if unknown.
    pub lag_seconds: Option<i64>,
    /// Human-readable explanation (English for logs; UI may localize).
    pub reason: String,
}

pub async fn get_live_readiness(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<LiveReadinessResponse>> {
    let ticker = params.get("ticker").cloned().unwrap_or_default();
    if ticker.is_empty() {
        return Err(AppError::InvalidQuery(
            "missing required query parameter: ticker".to_string(),
        ));
    }

    if !state.live_feed_enabled {
        return Ok(Json(LiveReadinessResponse {
            ready: false,
            latest_ts_ms: None,
            lag_seconds: None,
            reason: "live feed disabled (set MARKET_DATA_LIVE_ENABLED=1 on server)".to_string(),
        }));
    }

    let conn = state.db.get_connection().await?;
    let ticker_c = ticker.clone();
    let sql = latest_time_sql(&ticker_c);

    let ts_ms = tokio::task::spawn_blocking(move || {
        use duckdb::types::ValueRef;
        let mut stmt = conn.connection().prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let result: Option<i64> = if let Some(row) = rows.next()? {
            match row.get_ref(0)? {
                ValueRef::BigInt(n) => Some(n),
                ValueRef::Int(n) => Some(n as i64),
                ValueRef::HugeInt(n) => Some(n as i64),
                ValueRef::Null => None,
                _ => None,
            }
        } else {
            None
        };
        Ok::<Option<i64>, crate::error::AppError>(result)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    let now_ms = chrono::Utc::now().timestamp_millis();

    let (ready, lag_seconds, reason) = match ts_ms {
        None => (
            false,
            None,
            "no metrics rows for ticker (run ./jitro fetch && ./jitro prepare)".to_string(),
        ),
        Some(ts) => {
            let lag_ms = now_ms.saturating_sub(ts);
            let lag_s = lag_ms / 1000;
            let ok = is_ts_ready_for_live(ts, now_ms, max_lag_minutes());
            let r = if ok {
                "archive fresh enough for live overlay".to_string()
            } else {
                format!(
                    "stale archive: last metrics ts is {}s behind UTC now (max {} min). Run: ./jitro fetch",
                    lag_s,
                    max_lag_minutes()
                )
            };
            (ok, Some(lag_s), r)
        }
    };

    Ok(Json(LiveReadinessResponse {
        ready,
        latest_ts_ms: ts_ms,
        lag_seconds,
        reason,
    }))
}

