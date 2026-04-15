//! Compute metrics from raw market data (orderbook snapshots).
//! Used by the Lua data-layer pipeline so viewport/search can work without calculated_metrics.
//! Exposes the same column set as calculated_metrics schema v6; fields not computable from raw are None.

use crate::market_recorder::{
    load_market_data_from_archive, load_market_data_overview_from_archive, MarketRecorderError,
};
use chrono::{DateTime, Utc};
use jitro_math::orderbook;
use std::path::Path;

pub type Result<T> = std::result::Result<T, MarketRecorderError>;

/// One row of metrics at a snapshot time. Fields that require rolling/trades/L2 are Option.
///
/// Serializable via bincode (binary viewport protocol) and serde_json (legacy JSON API).
/// Top-20 L2 levels are embedded for bincode transport; frontend reconstructs OrderBookLevels from them.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct MetricsRow {
    pub time_ms: i64,
    pub ticker: String,
    pub spread_bps: f64,
    pub mid_price: f64,
    pub imbalance_top1: f64,
    pub best_bid: f64,
    pub best_ask: f64,
    pub top_bid_qty: f64,
    pub top_ask_qty: f64,
    pub bid_vol_02: f64,
    pub ask_vol_02: f64,
    pub buy_pressure: f64,
    pub symmetry_ratio: f64,
    pub sequence: Option<i64>,
    pub imbalance_top5: Option<f64>,
    pub pressure_score: Option<f64>,
    pub bid_capacity_rub: Option<f64>,
    pub ask_capacity_rub: Option<f64>,
    pub total_capacity_rub: Option<f64>,
    pub depth_50_bps: Option<f64>,
    pub expected_slippage_bps: Option<f64>,
    pub bid_capacity_share: Option<f64>,
    pub iceberg_bid: Option<f64>,
    pub iceberg_ask: Option<f64>,
    pub iceberg_bid_qty: Option<f64>,
    pub iceberg_ask_qty: Option<f64>,
    pub iceberg_bid_confidence: Option<f64>,
    pub iceberg_ask_confidence: Option<f64>,
    pub iceberg_refill_rate: Option<f64>,
    pub iceberg_consume_rate: Option<f64>,
    pub large_wall_bid: Option<f64>,
    pub large_wall_ask: Option<f64>,
    pub wall_bid_qty: Option<f64>,
    pub wall_ask_qty: Option<f64>,
    pub large_wall_bid_persistence: Option<f64>,
    pub large_wall_ask_persistence: Option<f64>,
    pub spoofed_bid: Option<bool>,
    pub spoofed_ask: Option<bool>,
    pub is_dirty_book: Option<bool>,
    pub avg_bid_size: Option<f64>,
    pub avg_ask_size: Option<f64>,
    pub bid_price_1: Option<f64>,
    pub bid_qty_1: Option<f64>,
    pub ask_price_1: Option<f64>,
    pub ask_qty_1: Option<f64>,
    pub bid_price_2: Option<f64>,
    pub bid_qty_2: Option<f64>,
    pub ask_price_2: Option<f64>,
    pub ask_qty_2: Option<f64>,
    pub bid_price_3: Option<f64>,
    pub bid_qty_3: Option<f64>,
    pub ask_price_3: Option<f64>,
    pub ask_qty_3: Option<f64>,
    pub bid_price_4: Option<f64>,
    pub bid_qty_4: Option<f64>,
    pub ask_price_4: Option<f64>,
    pub ask_qty_4: Option<f64>,
    pub bid_price_5: Option<f64>,
    pub bid_qty_5: Option<f64>,
    pub ask_price_5: Option<f64>,
    pub ask_qty_5: Option<f64>,
    pub bid_price_6: Option<f64>,
    pub bid_qty_6: Option<f64>,
    pub ask_price_6: Option<f64>,
    pub ask_qty_6: Option<f64>,
    pub bid_price_7: Option<f64>,
    pub bid_qty_7: Option<f64>,
    pub ask_price_7: Option<f64>,
    pub ask_qty_7: Option<f64>,
    pub bid_price_8: Option<f64>,
    pub bid_qty_8: Option<f64>,
    pub ask_price_8: Option<f64>,
    pub ask_qty_8: Option<f64>,
    pub bid_price_9: Option<f64>,
    pub bid_qty_9: Option<f64>,
    pub ask_price_9: Option<f64>,
    pub ask_qty_9: Option<f64>,
    pub bid_price_10: Option<f64>,
    pub bid_qty_10: Option<f64>,
    pub ask_price_10: Option<f64>,
    pub ask_qty_10: Option<f64>,
    pub bid_price_11: Option<f64>,
    pub bid_qty_11: Option<f64>,
    pub ask_price_11: Option<f64>,
    pub ask_qty_11: Option<f64>,
    pub bid_price_12: Option<f64>,
    pub bid_qty_12: Option<f64>,
    pub ask_price_12: Option<f64>,
    pub ask_qty_12: Option<f64>,
    pub bid_price_13: Option<f64>,
    pub bid_qty_13: Option<f64>,
    pub ask_price_13: Option<f64>,
    pub ask_qty_13: Option<f64>,
    pub bid_price_14: Option<f64>,
    pub bid_qty_14: Option<f64>,
    pub ask_price_14: Option<f64>,
    pub ask_qty_14: Option<f64>,
    pub bid_price_15: Option<f64>,
    pub bid_qty_15: Option<f64>,
    pub ask_price_15: Option<f64>,
    pub ask_qty_15: Option<f64>,
    pub bid_price_16: Option<f64>,
    pub bid_qty_16: Option<f64>,
    pub ask_price_16: Option<f64>,
    pub ask_qty_16: Option<f64>,
    pub bid_price_17: Option<f64>,
    pub bid_qty_17: Option<f64>,
    pub ask_price_17: Option<f64>,
    pub ask_qty_17: Option<f64>,
    pub bid_price_18: Option<f64>,
    pub bid_qty_18: Option<f64>,
    pub ask_price_18: Option<f64>,
    pub ask_qty_18: Option<f64>,
    pub bid_price_19: Option<f64>,
    pub bid_qty_19: Option<f64>,
    pub ask_price_19: Option<f64>,
    pub ask_qty_19: Option<f64>,
    pub bid_price_20: Option<f64>,
    pub bid_qty_20: Option<f64>,
    pub ask_price_20: Option<f64>,
    pub ask_qty_20: Option<f64>,
}

/// One aggregated OHLCV candle from server-side time_bucket aggregation.
/// L2 orderbook is optional: populated only by the lazy /candles/l2 endpoint.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CandleRow {
    pub time_ms: i64,
    pub ticker: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    #[serde(default)]
    pub avg_total_capacity_rub: f64,
    #[serde(default)]
    pub avg_spread_bps: f64,
    #[serde(default)]
    pub avg_imbalance: f64,
    #[serde(default)]
    pub avg_bid_capacity_rub: Option<f64>,
    #[serde(default)]
    pub avg_ask_capacity_rub: Option<f64>,
    #[serde(default)]
    pub avg_pressure_score: Option<f64>,
    #[serde(default)]
    pub avg_depth_50_bps: Option<f64>,
    #[serde(default)]
    pub avg_top_bid_qty: Option<f64>,
    #[serde(default)]
    pub avg_top_ask_qty: Option<f64>,
    #[serde(default)]
    pub avg_symmetry_ratio: Option<f64>,
    #[serde(default)]
    pub avg_bid_size: Option<f64>,
    #[serde(default)]
    pub avg_ask_size: Option<f64>,
    #[serde(default)]
    pub avg_iceberg_refill_rate: Option<f64>,
    #[serde(default)]
    pub avg_expected_slippage_bps: Option<f64>,
    #[serde(default)]
    pub peak_iceberg_bid: Option<f64>,
    #[serde(default)]
    pub peak_iceberg_ask: Option<f64>,
    #[serde(default)]
    pub last_large_wall_bid: Option<f64>,
    #[serde(default)]
    pub last_large_wall_ask: Option<f64>,
    #[serde(default)]
    pub any_spoofed_bid: Option<bool>,
    #[serde(default)]
    pub any_spoofed_ask: Option<bool>,
    #[serde(default)]
    pub any_dirty_book: Option<bool>,
    #[serde(default)]
    pub bids: Option<[(f64, f64); 20]>,
    #[serde(default)]
    pub asks: Option<[(f64, f64); 20]>,
}

impl Default for CandleRow {
    fn default() -> Self {
        Self {
            time_ms: 0,
            ticker: String::new(),
            open: 0.0,
            high: 0.0,
            low: 0.0,
            close: 0.0,
            volume: 0.0,
            avg_total_capacity_rub: 0.0,
            avg_spread_bps: 0.0,
            avg_imbalance: 0.0,
            avg_bid_capacity_rub: None,
            avg_ask_capacity_rub: None,
            avg_pressure_score: None,
            avg_depth_50_bps: None,
            avg_top_bid_qty: None,
            avg_top_ask_qty: None,
            avg_symmetry_ratio: None,
            avg_bid_size: None,
            avg_ask_size: None,
            avg_iceberg_refill_rate: None,
            avg_expected_slippage_bps: None,
            peak_iceberg_bid: None,
            peak_iceberg_ask: None,
            last_large_wall_bid: None,
            last_large_wall_ask: None,
            any_spoofed_bid: None,
            any_spoofed_ask: None,
            any_dirty_book: None,
            bids: None,
            asks: None,
        }
    }
}

/// Column names in MetricsRow (matches schema v6).
pub const METRICS_ROW_COLUMNS: &[&str] = &[
    "time_ms",
    "ticker",
    "spread_bps",
    "mid_price",
    "best_bid",
    "best_ask",
    "top_bid_qty",
    "top_ask_qty",
    "bid_vol_02",
    "ask_vol_02",
    "buy_pressure",
    "symmetry_ratio",
    "sequence",
    "imbalance_top5",
    "pressure_score",
    "bid_capacity_rub",
    "ask_capacity_rub",
    "total_capacity_rub",
    "depth_50_bps",
    "expected_slippage_bps",
    "bid_capacity_share",
    "iceberg_bid",
    "iceberg_ask",
    "iceberg_bid_qty",
    "iceberg_ask_qty",
    "iceberg_bid_confidence",
    "iceberg_ask_confidence",
    "iceberg_refill_rate",
    "iceberg_consume_rate",
    "large_wall_bid",
    "large_wall_ask",
    "wall_bid_qty",
    "wall_ask_qty",
    "large_wall_bid_persistence",
    "large_wall_ask_persistence",
    "spoofed_bid",
    "spoofed_ask",
    "is_dirty_book",
    "avg_bid_size",
    "avg_ask_size",
    "bid_price_1",
    "bid_qty_1",
    "ask_price_1",
    "ask_qty_1",
    "bid_price_2",
    "bid_qty_2",
    "ask_price_2",
    "ask_qty_2",
    "bid_price_3",
    "bid_qty_3",
    "ask_price_3",
    "ask_qty_3",
    "bid_price_4",
    "bid_qty_4",
    "ask_price_4",
    "ask_qty_4",
    "bid_price_5",
    "bid_qty_5",
    "ask_price_5",
    "ask_qty_5",
    "bid_price_6",
    "bid_qty_6",
    "ask_price_6",
    "ask_qty_6",
    "bid_price_7",
    "bid_qty_7",
    "ask_price_7",
    "ask_qty_7",
    "bid_price_8",
    "bid_qty_8",
    "ask_price_8",
    "ask_qty_8",
    "bid_price_9",
    "bid_qty_9",
    "ask_price_9",
    "ask_qty_9",
    "bid_price_10",
    "bid_qty_10",
    "ask_price_10",
    "ask_qty_10",
    "bid_price_11",
    "bid_qty_11",
    "ask_price_11",
    "ask_qty_11",
    "bid_price_12",
    "bid_qty_12",
    "ask_price_12",
    "ask_qty_12",
    "bid_price_13",
    "bid_qty_13",
    "ask_price_13",
    "ask_qty_13",
    "bid_price_14",
    "bid_qty_14",
    "ask_price_14",
    "ask_qty_14",
    "bid_price_15",
    "bid_qty_15",
    "ask_price_15",
    "ask_qty_15",
    "bid_price_16",
    "bid_qty_16",
    "ask_price_16",
    "ask_qty_16",
    "bid_price_17",
    "bid_qty_17",
    "ask_price_17",
    "ask_qty_17",
    "bid_price_18",
    "bid_qty_18",
    "ask_price_18",
    "ask_qty_18",
    "bid_price_19",
    "bid_qty_19",
    "ask_price_19",
    "ask_qty_19",
    "bid_price_20",
    "bid_qty_20",
    "ask_price_20",
    "ask_qty_20",
];

/// Returns true if column name exists in schema v6.
pub fn is_valid_metric_column(name: &str) -> bool {
    METRICS_ROW_COLUMNS.contains(&name)
}

/// Parse orderbook payload: "ticker:bid_side|...:ask_side|...". Returns (best_bid, best_ask, top_bid_qty, top_ask_qty, bid_vol_02, ask_vol_02, avg_bid_size, avg_ask_size).
fn parse_orderbook_payload(payload: &str) -> Option<(f64, f64, f64, f64, f64, f64, f64, f64)> {
    let parts: Vec<&str> = payload.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let bid_pairs: Vec<&str> = parts[1].split('|').collect();
    let ask_pairs: Vec<&str> = parts[2].split('|').collect();
    let best_bid = bid_pairs
        .first()
        .and_then(|p| p.split(',').next()?.parse::<f64>().ok())?;
    let best_ask = ask_pairs
        .first()
        .and_then(|p| p.split(',').next()?.parse::<f64>().ok())?;
    let top_bid_qty = bid_pairs
        .first()
        .and_then(|p| p.split(',').nth(1)?.parse::<f64>().ok())
        .unwrap_or(0.0);
    let top_ask_qty = ask_pairs
        .first()
        .and_then(|p| p.split(',').nth(1)?.parse::<f64>().ok())
        .unwrap_or(0.0);
    let bid_vol_02: f64 = bid_pairs
        .iter()
        .take(2)
        .filter_map(|p| p.split(',').nth(1)?.parse::<f64>().ok())
        .sum();
    let ask_vol_02: f64 = ask_pairs
        .iter()
        .take(2)
        .filter_map(|p| p.split(',').nth(1)?.parse::<f64>().ok())
        .sum();
    let bid_qtys: Vec<f64> = bid_pairs
        .iter()
        .filter_map(|p| p.split(',').nth(1)?.parse::<f64>().ok())
        .collect();
    let ask_qtys: Vec<f64> = ask_pairs
        .iter()
        .filter_map(|p| p.split(',').nth(1)?.parse::<f64>().ok())
        .collect();
    let avg_bid_size = if !bid_qtys.is_empty() {
        bid_qtys.iter().sum::<f64>() / bid_qtys.len() as f64
    } else {
        0.0
    };
    let avg_ask_size = if !ask_qtys.is_empty() {
        ask_qtys.iter().sum::<f64>() / ask_qtys.len() as f64
    } else {
        0.0
    };
    Some((
        best_bid,
        best_ask,
        top_bid_qty,
        top_ask_qty,
        bid_vol_02,
        ask_vol_02,
        avg_bid_size,
        avg_ask_size,
    ))
}

/// Load raw market data for ticker in range, then compute metrics from orderbook ('O') snapshots.
/// Returns rows in time order. Optional fields left None when not computable from raw.
pub fn load_metrics(
    archive_dir: &Path,
    ticker: &str,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
) -> Result<Vec<MetricsRow>> {
    let rows = load_market_data_from_archive(archive_dir, ticker, start_time, end_time)?;
    let mut out = Vec::new();
    for row in rows {
        if row.msg_type != "O" {
            continue;
        }
        let (
            best_bid,
            best_ask,
            top_bid_qty,
            top_ask_qty,
            bid_vol_02,
            ask_vol_02,
            avg_bid_size,
            avg_ask_size,
        ) = match parse_orderbook_payload(&row.payload) {
            Some(t) => t,
            None => continue,
        };
        if best_bid <= 0.0 {
            continue;
        }
        let spread_bps = orderbook::spread_bps(best_bid, best_ask);
        let mid_price = (best_bid + best_ask) / 2.0;
        let total = top_bid_qty + top_ask_qty;
        let imbalance_top1 = if total > 0.0 {
            (top_bid_qty - top_ask_qty) / total
        } else {
            0.0
        };
        let buy_pressure = orderbook::buy_pressure(bid_vol_02, ask_vol_02);
        let symmetry_ratio = orderbook::symmetry_ratio(bid_vol_02, ask_vol_02);
        out.push(MetricsRow {
            time_ms: row.time.timestamp_millis(),
            ticker: row.ticker.clone(),
            spread_bps,
            mid_price,
            imbalance_top1,
            best_bid,
            best_ask,
            top_bid_qty,
            top_ask_qty,
            bid_vol_02,
            ask_vol_02,
            buy_pressure,
            symmetry_ratio,
            avg_bid_size: Some(avg_bid_size),
            avg_ask_size: Some(avg_ask_size),
            ..Default::default()
        });
    }
    Ok(out)
}

/// Load downsampled metrics for overview (step = 1000 or 100). Returns (metrics_rows, total_raw_points).
/// Does not load full ticker into memory.
pub fn load_metrics_overview(
    archive_dir: &Path,
    ticker: &str,
    start_time: DateTime<Utc>,
    end_time: DateTime<Utc>,
    step: u32,
) -> Result<(Vec<MetricsRow>, usize)> {
    let (rows, total) =
        load_market_data_overview_from_archive(archive_dir, ticker, start_time, end_time, step)?;
    let mut out = Vec::new();
    for row in rows {
        if row.msg_type != "O" {
            continue;
        }
        let (
            best_bid,
            best_ask,
            top_bid_qty,
            top_ask_qty,
            bid_vol_02,
            ask_vol_02,
            avg_bid_size,
            avg_ask_size,
        ) = match parse_orderbook_payload(&row.payload) {
            Some(t) => t,
            None => continue,
        };
        if best_bid <= 0.0 {
            continue;
        }
        let spread_bps = orderbook::spread_bps(best_bid, best_ask);
        let mid_price = (best_bid + best_ask) / 2.0;
        let total_q = top_bid_qty + top_ask_qty;
        let imbalance_top1 = if total_q > 0.0 {
            (top_bid_qty - top_ask_qty) / total_q
        } else {
            0.0
        };
        let buy_pressure = orderbook::buy_pressure(bid_vol_02, ask_vol_02);
        let symmetry_ratio = orderbook::symmetry_ratio(bid_vol_02, ask_vol_02);
        out.push(MetricsRow {
            time_ms: row.time.timestamp_millis(),
            ticker: row.ticker.clone(),
            spread_bps,
            mid_price,
            imbalance_top1,
            best_bid,
            best_ask,
            top_bid_qty,
            top_ask_qty,
            bid_vol_02,
            ask_vol_02,
            buy_pressure,
            symmetry_ratio,
            avg_bid_size: Some(avg_bid_size),
            avg_ask_size: Some(avg_ask_size),
            ..Default::default()
        });
    }
    Ok((out, total))
}

/// Filter rows by metric name, operator, and value. Supported: imbalance_top1, spread_bps, mid_price, best_bid, best_ask, buy_pressure.
pub fn filter_rows(rows: &[MetricsRow], metric: &str, op: &str, value: f64) -> Vec<MetricsRow> {
    rows.iter()
        .filter(|r| {
            let v = match metric {
                "imbalance_top1" => r.imbalance_top1,
                "spread_bps" => r.spread_bps,
                "mid_price" => r.mid_price,
                "best_bid" => r.best_bid,
                "best_ask" => r.best_ask,
                "buy_pressure" => r.buy_pressure,
                _ => return false,
            };
            match op {
                ">" => v > value,
                ">=" => v >= value,
                "<" => v < value,
                "<=" => v <= value,
                "=" | "==" => (v - value).abs() < 1e-9,
                _ => false,
            }
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_orderbook_payload_extracts_bid_ask() {
        let p = "SBER:250.5,100|250.4,200:250.6,50|250.7,80";
        let (bid, ask, bq, aq, b02, a02, avg_bid_sz, avg_ask_sz) =
            parse_orderbook_payload(p).unwrap();
        assert!((bid - 250.5).abs() < 1e-6);
        assert!((ask - 250.6).abs() < 1e-6);
        assert!((bq - 100.0).abs() < 1e-6);
        assert!((aq - 50.0).abs() < 1e-6);
        assert!((b02 - 300.0).abs() < 1e-6);
        assert!((a02 - 130.0).abs() < 1e-6);
        assert!(avg_bid_sz > 0.0 && avg_ask_sz > 0.0);
    }

    #[test]
    fn filter_rows_keeps_only_matching() {
        let rows = vec![
            MetricsRow {
                time_ms: 1,
                ticker: "SBER".into(),
                imbalance_top1: 0.9,
                ..Default::default()
            },
            MetricsRow {
                time_ms: 2,
                ticker: "SBER".into(),
                imbalance_top1: 0.1,
                ..Default::default()
            },
        ];
        let out = filter_rows(&rows, "imbalance_top1", ">=", 0.8);
        assert_eq!(out.len(), 1);
        assert!(out[0].imbalance_top1 >= 0.8);
    }

    #[test]
    fn is_valid_metric_column_works() {
        assert!(is_valid_metric_column("mid_price"));
        assert!(is_valid_metric_column("spread_bps"));
        assert!(is_valid_metric_column("iceberg_bid"));
        assert!(!is_valid_metric_column("volume_1m"));
        assert!(!is_valid_metric_column("vpin"));
        assert!(!is_valid_metric_column("rsi_14"));
    }
}
