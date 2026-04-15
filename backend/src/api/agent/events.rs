//! GET `/api/market-data/agent/events` — таймлайн событий для агента / data-analyzer.

use axum::extract::{Query, State};
use axum::Json;
use serde::Deserialize;
use serde_json::json;

use crate::error::{AppError, Result};
use crate::events::detectors::detect_spread_regime_breaks;
use crate::AppState;

/// Порог для `spread_regime_break` на агрегированном ряду (см. `event-dictionary-v1.md`).
const SPREAD_REGIME_K_SIGMA: f64 = 3.0;

/// Максимальный диапазон запроса событий (30 суток UTC).
const MAX_EVENTS_RANGE_MS: i64 = 30_i64 * 24 * 60 * 60 * 1000;

#[derive(Debug, Deserialize)]
pub struct EventsQuery {
    pub ticker: String,
    pub from_ms: i64,
    pub to_ms: i64,
    #[serde(default)]
    pub types: Option<String>,
    #[serde(default = "default_interval_secs")]
    pub interval_secs: u32,
}

fn default_interval_secs() -> u32 {
    60
}

pub async fn get_agent_events(
    State(state): State<AppState>,
    Query(q): Query<EventsQuery>,
) -> Result<Json<serde_json::Value>> {
    let ticker = q.ticker.trim();
    if ticker.is_empty() || q.from_ms > q.to_ms {
        return Err(AppError::InvalidQuery("invalid range or ticker".into()));
    }
    if q.to_ms - q.from_ms > MAX_EVENTS_RANGE_MS {
        return Err(AppError::InvalidQuery(format!(
            "range exceeds {} ms (~30d)",
            MAX_EVENTS_RANGE_MS
        )));
    }
    if q.interval_secs == 0 || q.interval_secs > 86_400 {
        return Err(AppError::InvalidQuery(
            "interval_secs must be 1..=86400".into(),
        ));
    }

    let ticker_owned = ticker.to_string();

    let Some(config) = state.db.config().await else {
        return Ok(Json(json!({
            "event_schema_version": 1,
            "events": [],
            "ticker": ticker_owned,
            "from_ms": q.from_ms,
            "to_ms": q.to_ms,
            "metrics_version": "calculated_metrics_v1",
        })));
    };
    let Some(archive_path) = config.archive_path else {
        return Ok(Json(json!({
            "event_schema_version": 1,
            "events": [],
            "ticker": ticker_owned,
            "from_ms": q.from_ms,
            "to_ms": q.to_ms,
            "metrics_version": "calculated_metrics_v1",
        })));
    };

    let parquet_dir = archive_path.join(format!("calculated_metrics/ticker={}", ticker));
    let parquet_glob = parquet_dir.join("*.parquet").display().to_string();
    if !parquet_dir.exists() {
        return Err(AppError::InvalidQuery(format!(
            "No calculated metrics for ticker {}",
            ticker
        )));
    }

    let interval_label = format!("{} seconds", q.interval_secs);
    let from_ms = q.from_ms;
    let to_ms = q.to_ms;

    let conn = state.db.get_connection().await?;

    let (time_ms, spreads) = tokio::task::spawn_blocking(move || {
        load_spread_bucket_series(
            conn.connection(),
            &parquet_glob,
            &interval_label,
            from_ms,
            to_ms,
        )
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    let mut records = detect_spread_regime_breaks(
        &ticker_owned,
        &spreads,
        &time_ms,
        SPREAD_REGIME_K_SIGMA,
    );

    if let Some(filter) = &q.types {
        let allowed: std::collections::HashSet<&str> =
            filter.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        if !allowed.is_empty() {
            records.retain(|e| allowed.contains(e.event_type.as_str()));
        }
    }

    let events: Vec<serde_json::Value> = records
        .into_iter()
        .map(|r| serde_json::to_value(r).unwrap_or(json!({})))
        .collect();

    Ok(Json(json!({
        "event_schema_version": 1,
        "events": events,
        "ticker": ticker_owned,
        "from_ms": q.from_ms,
        "to_ms": q.to_ms,
        "metrics_version": "calculated_metrics_v1",
    })))
}

fn load_spread_bucket_series(
    conn: &duckdb::Connection,
    parquet_glob: &str,
    interval_label: &str,
    from_ms: i64,
    to_ms: i64,
) -> Result<(Vec<i64>, Vec<f64>)> {
    let sql = format!(
        r#"
        WITH b AS (
            SELECT
                time_bucket(INTERVAL '{interval}', time) AS bucket,
                spread_bps AS spread_bps
            FROM read_parquet('{glob}', union_by_name=true)
            WHERE epoch_ms(time) >= {from_ms} AND epoch_ms(time) <= {to_ms}
        )
        SELECT
            CAST(epoch_ms(bucket) AS BIGINT) AS time_ms,
            CAST(AVG(spread_bps) AS DOUBLE) AS spread_bps
        FROM b
        GROUP BY bucket
        ORDER BY bucket
        "#,
        interval = interval_label.replace('\'', "''"),
        glob = parquet_glob.replace('\'', "''"),
        from_ms = from_ms,
        to_ms = to_ms,
    );

    let mut stmt = conn
        .prepare(&sql)
        .map_err(AppError::Database)?;
    let mut rows = stmt.query([]).map_err(AppError::Database)?;
    let mut time_ms = Vec::new();
    let mut spreads = Vec::new();
    while let Some(row) = rows.next().map_err(AppError::Database)? {
        let t: i64 = row.get(0).map_err(AppError::Database)?;
        let s: f64 = row.get(1).unwrap_or(0.0);
        time_ms.push(t);
        spreads.push(s);
    }
    Ok((time_ms, spreads))
}
