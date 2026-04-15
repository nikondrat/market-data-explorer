//! Rust pipeline: raw parquet → metrics rows (replaces SQL over calculated_metrics when enabled).

use chrono::{DateTime, Utc};
use jitro_engine::{filter_rows, load_metrics, MetricsRow};
use std::path::Path;

use crate::error::{AppError, Result};

/// Convert a metrics row to JSON object. Includes only requested columns that we know; unknown names are skipped.
/// If `columns` is None or empty, default set is used. "time" yields formatted datetime string.
/// For known columns not computable from raw, we output null when requested.
pub fn metrics_row_to_json(row: &MetricsRow, columns: Option<&[String]>) -> serde_json::Value {
    use chrono::TimeZone;
    let time_str = Utc
        .timestamp_millis_opt(row.time_ms)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| row.time_ms.to_string());
    let keys: Vec<&str> = match columns {
        Some(c) if !c.is_empty() => c.iter().map(String::as_str).collect(),
        _ => vec![
            "time",
            "ticker",
            "spread_bps",
            "mid_price",
            "imbalance_top1",
        ],
    };
    let mut map = serde_json::Map::new();

    let opt_f64 = |v: Option<f64>| {
        v.map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null)
    };
    let opt_bool = |v: Option<bool>| {
        v.map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null)
    };
    let opt_i64 = |v: Option<i64>| {
        v.map(serde_json::Value::from)
            .unwrap_or(serde_json::Value::Null)
    };

    for key in keys {
        match key {
            "time_ms" => map.insert("time_ms".to_string(), serde_json::json!(row.time_ms)),
            "time" => map.insert(
                "time".to_string(),
                serde_json::Value::String(time_str.clone()),
            ),
            "ticker" => map.insert(
                "ticker".to_string(),
                serde_json::Value::String(row.ticker.clone()),
            ),
            "sequence" => map.insert("sequence".to_string(), opt_i64(row.sequence)),
            "spread_bps" => map.insert("spread_bps".to_string(), serde_json::json!(row.spread_bps)),
            "mid_price" => map.insert("mid_price".to_string(), serde_json::json!(row.mid_price)),
            "best_bid" => map.insert("best_bid".to_string(), serde_json::json!(row.best_bid)),
            "best_ask" => map.insert("best_ask".to_string(), serde_json::json!(row.best_ask)),
            "top_bid_qty" => map.insert(
                "top_bid_qty".to_string(),
                serde_json::json!(row.top_bid_qty),
            ),
            "top_ask_qty" => map.insert(
                "top_ask_qty".to_string(),
                serde_json::json!(row.top_ask_qty),
            ),
            "bid_vol_02" => map.insert("bid_vol_02".to_string(), serde_json::json!(row.bid_vol_02)),
            "ask_vol_02" => map.insert("ask_vol_02".to_string(), serde_json::json!(row.ask_vol_02)),
            "buy_pressure" => map.insert(
                "buy_pressure".to_string(),
                serde_json::json!(row.buy_pressure),
            ),
            "symmetry_ratio" => map.insert(
                "symmetry_ratio".to_string(),
                serde_json::json!(row.symmetry_ratio),
            ),
            "bid_capacity_rub" => map.insert(
                "bid_capacity_rub".to_string(),
                opt_f64(row.bid_capacity_rub),
            ),
            "ask_capacity_rub" => map.insert(
                "ask_capacity_rub".to_string(),
                opt_f64(row.ask_capacity_rub),
            ),
            "total_capacity_rub" => map.insert(
                "total_capacity_rub".to_string(),
                opt_f64(row.total_capacity_rub),
            ),
            "imbalance_top1" => map.insert(
                "imbalance_top1".to_string(),
                serde_json::json!(row.imbalance_top1),
            ),
            "imbalance_top5" => {
                map.insert("imbalance_top5".to_string(), opt_f64(row.imbalance_top5))
            }
            "pressure_score" => {
                map.insert("pressure_score".to_string(), opt_f64(row.pressure_score))
            }
            "depth_50_bps" => map.insert("depth_50_bps".to_string(), opt_f64(row.depth_50_bps)),
            "expected_slippage_bps" => map.insert(
                "expected_slippage_bps".to_string(),
                opt_f64(row.expected_slippage_bps),
            ),
            "bid_capacity_share" => map.insert(
                "bid_capacity_share".to_string(),
                opt_f64(row.bid_capacity_share),
            ),
            "iceberg_bid" => map.insert("iceberg_bid".to_string(), opt_f64(row.iceberg_bid)),
            "iceberg_ask" => map.insert("iceberg_ask".to_string(), opt_f64(row.iceberg_ask)),
            "large_wall_bid" => {
                map.insert("large_wall_bid".to_string(), opt_f64(row.large_wall_bid))
            }
            "large_wall_ask" => {
                map.insert("large_wall_ask".to_string(), opt_f64(row.large_wall_ask))
            }
            "iceberg_refill_rate" => map.insert(
                "iceberg_refill_rate".to_string(),
                opt_f64(row.iceberg_refill_rate),
            ),
            "avg_bid_size" => map.insert("avg_bid_size".to_string(), opt_f64(row.avg_bid_size)),
            "avg_ask_size" => map.insert("avg_ask_size".to_string(), opt_f64(row.avg_ask_size)),
            "spoofed_bid" => map.insert("spoofed_bid".to_string(), opt_bool(row.spoofed_bid)),
            "spoofed_ask" => map.insert("spoofed_ask".to_string(), opt_bool(row.spoofed_ask)),
            "is_dirty_book" => map.insert("is_dirty_book".to_string(), opt_bool(row.is_dirty_book)),
            _ => None,
        };
    }
    serde_json::Value::Object(map)
}

/// Load metrics rows for ticker in range from raw archive; optionally filter by (metric, op, value).
pub fn get_metrics_rows(
    archive_path: &Path,
    ticker: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    filter: Option<(&str, &str, f64)>,
) -> Result<Vec<MetricsRow>> {
    let rows = load_metrics(archive_path, ticker, start, end)
        .map_err(|e| AppError::Internal(format!("load_metrics: {}", e)))?;
    let out = match filter {
        Some((metric, op, value)) => filter_rows(&rows, metric, op, value),
        None => rows,
    };
    Ok(out)
}
