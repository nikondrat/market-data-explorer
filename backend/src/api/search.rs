//! Search API: find rows by metric thresholds (e.g. imbalance_top1 > 0.8).

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use tracing::info;
use duckdb::types::FromSql;

use crate::error::{AppError, Result};
use crate::AppState;
use crate::data::{get_metrics_rows, metrics_row_to_json};
use chrono::{NaiveDateTime, TimeZone, Utc};

const MAX_SEARCH_LIMIT: usize = 500;

/// Allowed metrics for search (whitelist to avoid SQL injection and invalid columns).
const ALLOWED_METRICS: &[&str] = &[
    "mid_price",
    "spread_bps",
    "bid_capacity_rub",
    "ask_capacity_rub",
    "total_capacity_rub",
    "imbalance_top1",
    "imbalance_top5",
    "pressure_score",
    "volatility_rel",
    "momentum_pct",
    "toxicity_proxy",
    "ofi",
    "rsi_14",
    "vol_range_pct",
    "mid_zscore",
    "volume_1m",
    "buy_vol_1m",
    "sell_vol_1m",
    "vpin",
    "best_bid",
    "best_ask",
    "depth_50_bps",
];

#[derive(Debug, Deserialize)]
pub struct SearchRequest {
    pub ticker: String,
    pub metric: String,
    pub op: String,
    pub value: f64,
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// Optional comma-separated columns to return (e.g. time,ticker,spread_bps,mid_price,imbalance_top1). Pipeline only.
    #[serde(default)]
    pub columns: Option<String>,
}

fn default_limit() -> usize {
    100
}

pub fn value_to_json(vref: duckdb::types::ValueRef<'_>) -> Result<serde_json::Value> {
    use duckdb::types::ValueRef;
    let v = match vref {
        ValueRef::Null => serde_json::Value::Null,
        ValueRef::Float(f) => serde_json::json!(f),
        ValueRef::Double(f) => serde_json::json!(f),
        ValueRef::Int(i) => serde_json::json!(i),
        ValueRef::BigInt(i) => serde_json::json!(i),
        ValueRef::Text(s) => serde_json::Value::String(String::from_utf8_lossy(s).to_string()),
        ValueRef::Timestamp(..) => NaiveDateTime::column_result(vref)
            .ok()
            .map(|dt: NaiveDateTime| serde_json::Value::String(dt.format("%Y-%m-%d %H:%M:%S").to_string()))
            .unwrap_or(serde_json::Value::Null),
        _ => serde_json::Value::Null,
    };
    Ok(v)
}

#[derive(Debug, Serialize)]
pub struct SearchResultRow {
    pub time: Option<String>,
    pub ticker: Option<String>,
    #[serde(flatten)]
    pub metric_value: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Serialize)]
pub struct SearchResponse {
    pub results: Vec<SearchResultRow>,
}

fn allowed_op(op: &str) -> bool {
    matches!(op, ">" | ">=" | "<" | "<=" | "=" | "==")
}

/// GET /api/market-data/search?ticker=X&metric=imbalance_top1&op=>=&value=0.8&limit=100
pub async fn get_search(
    State(state): State<AppState>,
    Query(params): Query<SearchRequest>,
) -> Result<axum::Json<SearchResponse>> {
    let ticker = params.ticker.trim();
    let metric = params.metric.trim();
    let op = params.op.trim();
    let limit = params.limit.min(MAX_SEARCH_LIMIT);

    if ticker.is_empty() {
        return Err(AppError::InvalidQuery("ticker is required".to_string()));
    }
    if !ALLOWED_METRICS.contains(&metric) {
        return Err(AppError::InvalidQuery(format!(
            "metric must be one of: {}",
            ALLOWED_METRICS.join(", ")
        )));
    }
    if !allowed_op(op) {
        return Err(AppError::InvalidQuery(
            "op must be one of: >, >=, <, <=, =".to_string(),
        ));
    }

    let sql_op = match op {
        "==" => "=",
        o => o,
    };

    let escaped_ticker = ticker.replace('\\', "\\\\").replace('\'', "''");
    let escaped_metric = metric.replace('\\', "\\\\").replace('\'', "''");
    let sql = format!(
        "SELECT time, ticker, {} AS metric_val FROM market_data_metrics WHERE ticker = '{}' AND {} {} {} AND {} IS NOT NULL ORDER BY time LIMIT {}",
        escaped_metric,
        escaped_ticker,
        escaped_metric,
        sql_op,
        params.value,
        escaped_metric,
        limit
    );

    info!("[Search] ticker={} metric={} {} {} limit={}", ticker, metric, sql_op, params.value, limit);

    let config = state.db.config().await;
    let rows = if config.as_ref().map_or(false, |c| c.use_rust_pipeline) && config.as_ref().and_then(|c| c.archive_path.clone()).is_some() {
        const PIPELINE_METRICS: &[&str] = &["imbalance_top1", "spread_bps", "mid_price", "best_bid", "best_ask", "buy_pressure"];
        if !PIPELINE_METRICS.contains(&metric) {
            return Err(AppError::InvalidQuery(format!(
                "when using Rust pipeline, metric must be one of: {}",
                PIPELINE_METRICS.join(", ")
            )));
        }
        let columns_vec: Option<Vec<String>> = params.columns.as_ref().map(|s| {
            s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
        }).filter(|v: &Vec<String>| !v.is_empty());
        let archive_path = config.as_ref().and_then(|c| c.archive_path.clone()).unwrap();
        let start_time = Utc.with_ymd_and_hms(2000, 1, 1, 0, 0, 0).single().unwrap_or_else(|| Utc::now());
        let end_time = Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).single().unwrap_or_else(|| Utc::now());
        let metric_owned = metric.to_string();
        let ticker_owned = ticker.to_string();
        let op_owned = sql_op.to_string();
        let value = params.value;
        let metrics_rows = tokio::task::spawn_blocking(move || {
            get_metrics_rows(&archive_path, &ticker_owned, start_time, end_time, Some((&metric_owned, &op_owned, value)))
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;
        metrics_rows
            .into_iter()
            .take(limit)
            .map(|r| {
                let obj = metrics_row_to_json(&r, columns_vec.as_deref());
                let map = obj.as_object().cloned().unwrap_or_default();
                let time = map.get("time").or(map.get("time_ms")).cloned();
                let ticker = map.get("ticker").and_then(|v| v.as_str().map(String::from));
                let mut metric_value = serde_json::Map::new();
                for (k, v) in map {
                    if k != "time" && k != "time_ms" && k != "ticker" {
                        metric_value.insert(k, v);
                    }
                }
                SearchResultRow {
                    time: time.and_then(|v| v.as_str().map(String::from)),
                    ticker: ticker.or(Some(r.ticker)),
                    metric_value,
                }
            })
            .collect()
    } else {
        let conn = state.db.get_connection().await?;
        let ticker_owned = ticker.to_string();
        let metric_owned = metric.to_string();
        tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            let mut stmt = conn_ref.prepare(&sql)?;
            let mut rows = stmt.query([])?;
            let mut results = Vec::new();
            while let Some(row) = rows.next()? {
                let time_str: Option<String> = row
                    .get_ref(0)
                    .ok()
                    .and_then(|vref| {
                        NaiveDateTime::column_result(vref)
                            .ok()
                            .map(|dt: NaiveDateTime| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                    });
                let ticker_str: Option<String> = row
                    .get_ref(1)
                    .ok()
                    .and_then(|vref| value_to_json(vref).ok())
                    .and_then(|v| v.as_str().map(String::from));
                let mut metric_value = serde_json::Map::new();
                if let Ok(vref) = row.get_ref(2) {
                    if let Ok(v) = value_to_json(vref) {
                        metric_value.insert(metric_owned.clone(), v);
                    }
                }
                results.push(SearchResultRow {
                    time: time_str,
                    ticker: ticker_str.or(Some(ticker_owned.clone())),
                    metric_value,
                });
            }
            Ok::<_, AppError>(results)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??
    };

    Ok(axum::Json(SearchResponse { results: rows }))
}
