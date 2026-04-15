//! GET /api/market-data/depth-tile — пилотный тайл heatmap глубины (price × time) из embedded L2 в `market_data_metrics`.
//!
//! Нормализация для реплея: по умолчанию каузальный глобальный running-max (`jitro_math::depth_heatmap_scale`).

use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{AppError, Result};
use crate::handlers::orderbook::query_with_orderbook;
use crate::AppState;

/// Версия контракта ответа (для кэша UI и воспроизводимости).
pub const DEPTH_TILE_SCHEMA_VERSION: u32 = 1;
pub const DEPTH_TILE_PIPELINE_ID: &str = "market_data_metrics_embedded_l2_v1";

#[derive(Debug, Deserialize)]
pub struct DepthTileQuery {
    pub ticker: String,
    /// UTC, Unix ms.
    pub t0_ms: i64,
    pub t1_ms: i64,
    /// Нижняя граница цены для бинов; если оба не заданы — по данным снимков.
    #[serde(default)]
    pub price_lo: Option<f64>,
    #[serde(default)]
    pub price_hi: Option<f64>,
    #[serde(default = "default_max_rows")]
    pub max_rows: u32,
    #[serde(default = "default_price_bins")]
    pub price_bins: u32,
    /// `bid` | `ask` | `sum`
    #[serde(default = "default_channel")]
    pub channel: String,
    /// `causal_global` | `causal_column` | `raw`
    #[serde(default = "default_scale")]
    pub scale: String,
}

fn default_max_rows() -> u32 {
    500
}
fn default_price_bins() -> u32 {
    48
}
fn default_channel() -> String {
    "sum".to_string()
}
fn default_scale() -> String {
    "causal_global".to_string()
}

#[derive(Debug, Serialize)]
pub struct DepthTileResponse {
    pub tile_schema_version: u32,
    pub pipeline_id: &'static str,
    pub ticker: String,
    pub t0_ms: i64,
    pub t1_ms: i64,
    pub time_ms: Vec<i64>,
    pub price_lo: f64,
    pub price_hi: f64,
    pub price_bins: u32,
    pub channel: String,
    pub scale: String,
    /// Сырая плотность: строка = снимок по времени, столбец = ценовой бин.
    pub intensity: Vec<Vec<f64>>,
    /// После каузальной нормализации (если `scale` не `raw`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub intensity_normalized: Option<Vec<Vec<f64>>>,
    pub warnings: Vec<String>,
    pub execution_time_ms: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Channel {
    Bid,
    Ask,
    Sum,
}

fn parse_channel(s: &str) -> Result<Channel> {
    match s.to_ascii_lowercase().as_str() {
        "bid" => Ok(Channel::Bid),
        "ask" => Ok(Channel::Ask),
        "sum" | "both" => Ok(Channel::Sum),
        _ => Err(AppError::InvalidQuery(
            "channel must be bid, ask, or sum".to_string(),
        )),
    }
}

fn parse_scale(s: &str) -> Result<ScaleMode> {
    match s.to_ascii_lowercase().as_str() {
        "causal_global" => Ok(ScaleMode::CausalGlobal),
        "causal_column" => Ok(ScaleMode::CausalColumn),
        "raw" => Ok(ScaleMode::Raw),
        _ => Err(AppError::InvalidQuery(
            "scale must be causal_global, causal_column, or raw".to_string(),
        )),
    }
}

#[derive(Clone, Copy)]
enum ScaleMode {
    CausalGlobal,
    CausalColumn,
    Raw,
}

fn parse_time_ms_from_row(map: &serde_json::Map<String, Value>) -> Option<i64> {
    let v = map.get("time")?;
    if let Some(s) = v.as_str() {
        if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
            return Some(dt.with_timezone(&Utc).timestamp_millis());
        }
        if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
            return Some(Utc.from_utc_datetime(&naive).timestamp_millis());
        }
    }
    None
}

fn collect_levels(
    map: &serde_json::Map<String, Value>,
    ch: Channel,
    out: &mut Vec<(f64, f64)>,
) {
    fn push_arr(arr: Option<&Value>, out: &mut Vec<(f64, f64)>) {
        let Some(Value::Array(a)) = arr else { return };
        for item in a {
            let p = item.get("price").and_then(|x| x.as_f64());
            let q = item.get("qty").and_then(|x| x.as_f64());
            if let (Some(p), Some(q)) = (p, q) {
                if p.is_finite() && q.is_finite() && p > 0.0 && q > 0.0 {
                    out.push((p, q));
                }
            }
        }
    }
    match ch {
        Channel::Bid => push_arr(map.get("orderbook_bids"), out),
        Channel::Ask => push_arr(map.get("orderbook_asks"), out),
        Channel::Sum => {
            push_arr(map.get("orderbook_bids"), out);
            push_arr(map.get("orderbook_asks"), out);
        }
    }
}

fn price_range_from_rows(rows: &[Value], ch: Channel) -> Option<(f64, f64)> {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    let mut buf = Vec::new();
    for row in rows {
        let Value::Object(map) = row else { continue };
        buf.clear();
        collect_levels(map, ch, &mut buf);
        for &(p, _) in &buf {
            lo = lo.min(p);
            hi = hi.max(p);
        }
    }
    if lo.is_finite() && hi.is_finite() && lo < hi {
        Some((lo, hi))
    } else {
        None
    }
}

fn add_qty_to_bins(p_lo: f64, p_hi: f64, bins: usize, price: f64, qty: f64, acc: &mut [f64]) {
    if bins == 0 || !price.is_finite() || !qty.is_finite() || qty <= 0.0 {
        return;
    }
    let w = (p_hi - p_lo) / bins as f64;
    if w <= 0.0 {
        return;
    }
    if price < p_lo || price > p_hi {
        return;
    }
    let clamped = if price >= p_hi {
        p_hi - w * 1e-9
    } else {
        price
    };
    let mut j = ((clamped - p_lo) / w).floor() as usize;
    if j >= bins {
        j = bins - 1;
    }
    acc[j] += qty;
}

fn build_intensity_matrix(
    rows: &[Value],
    ch: Channel,
    p_lo: f64,
    p_hi: f64,
    bins: usize,
    warnings: &mut Vec<String>,
) -> (Vec<i64>, Vec<Vec<f64>>) {
    let mut time_ms = Vec::with_capacity(rows.len());
    let mut matrix = Vec::with_capacity(rows.len());
    let mut buf = Vec::new();

    for row in rows {
        let Value::Object(map) = row else { continue };
        let Some(ts) = parse_time_ms_from_row(map) else {
            warnings.push("row_skipped_bad_time".to_string());
            continue;
        };
        buf.clear();
        collect_levels(map, ch, &mut buf);
        let mut acc = vec![0.0_f64; bins];
        for &(p, q) in &buf {
            add_qty_to_bins(p_lo, p_hi, bins, p, q, &mut acc);
        }
        time_ms.push(ts);
        matrix.push(acc);
    }

    (time_ms, matrix)
}

pub async fn get_depth_tile(
    State(state): State<AppState>,
    Query(q): Query<DepthTileQuery>,
) -> Result<Json<DepthTileResponse>> {
    if q.t0_ms >= q.t1_ms {
        return Err(AppError::InvalidQuery(
            "t0_ms must be < t1_ms".to_string(),
        ));
    }
    let channel = parse_channel(&q.channel)?;
    let scale = parse_scale(&q.scale)?;

    let mut warnings = Vec::new();
    let max_rows = q.max_rows.clamp(1, 5000);
    if max_rows != q.max_rows {
        warnings.push(format!(
            "clamped max_rows from {} to {}",
            q.max_rows, max_rows
        ));
    }
    let price_bins = q.price_bins.clamp(4, 128) as usize;
    if price_bins as u32 != q.price_bins {
        warnings.push(format!(
            "clamped price_bins from {} to {}",
            q.price_bins, price_bins
        ));
    }

    let t0 = DateTime::from_timestamp_millis(q.t0_ms)
        .ok_or_else(|| AppError::InvalidQuery("t0_ms out of range".to_string()))?;
    let t1 = DateTime::from_timestamp_millis(q.t1_ms)
        .ok_or_else(|| AppError::InvalidQuery("t1_ms out of range".to_string()))?;

    let started = std::time::Instant::now();
    let conn = state.db.get_connection().await?;
    let ticker = q.ticker.clone();
    let time_range = (t0, t1);

    let rows = tokio::task::spawn_blocking(move || {
        query_with_orderbook(conn.connection(), &ticker, Some(max_rows as usize), Some(time_range))
    })
    .await
    .map_err(|e| AppError::Internal(format!("depth_tile task: {}", e)))??;

    let (p_lo, p_hi) = match (q.price_lo, q.price_hi) {
        (Some(lo), Some(hi)) if lo.is_finite() && hi.is_finite() && lo < hi => (lo, hi),
        (None, None) => match price_range_from_rows(&rows, channel) {
            Some(pair) => pair,
            None => {
                warnings.push("no_l2_in_range".to_string());
                let elapsed = started.elapsed().as_millis() as u64;
                return Ok(Json(DepthTileResponse {
                    tile_schema_version: DEPTH_TILE_SCHEMA_VERSION,
                    pipeline_id: DEPTH_TILE_PIPELINE_ID,
                    ticker: q.ticker,
                    t0_ms: q.t0_ms,
                    t1_ms: q.t1_ms,
                    time_ms: vec![],
                    price_lo: 0.0,
                    price_hi: 0.0,
                    price_bins: price_bins as u32,
                    channel: q.channel,
                    scale: q.scale,
                    intensity: vec![],
                    intensity_normalized: None,
                    warnings,
                    execution_time_ms: elapsed,
                }));
            }
        },
        _ => {
            return Err(AppError::InvalidQuery(
                "set both price_lo and price_hi with lo < hi, or omit both for auto range"
                    .to_string(),
            ));
        }
    };

    let (time_ms, intensity) =
        build_intensity_matrix(&rows, channel, p_lo, p_hi, price_bins, &mut warnings);

    let intensity_normalized = match scale {
        ScaleMode::Raw => None,
        ScaleMode::CausalGlobal => Some(jitro_math::normalize_by_global_running_max(&intensity)),
        ScaleMode::CausalColumn => Some(jitro_math::normalize_by_column_running_max(&intensity)),
    };

    let elapsed = started.elapsed().as_millis() as u64;

    Ok(Json(DepthTileResponse {
        tile_schema_version: DEPTH_TILE_SCHEMA_VERSION,
        pipeline_id: DEPTH_TILE_PIPELINE_ID,
        ticker: q.ticker,
        t0_ms: q.t0_ms,
        t1_ms: q.t1_ms,
        time_ms,
        price_lo: p_lo,
        price_hi: p_hi,
        price_bins: price_bins as u32,
        channel: q.channel,
        scale: q.scale,
        intensity,
        intensity_normalized,
        warnings,
        execution_time_ms: elapsed,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_qty_to_bins_clamps_last_bin() {
        let mut acc = vec![0.0; 3];
        add_qty_to_bins(100.0, 103.0, 3, 102.99, 1.0, &mut acc);
        assert!((acc[2] - 1.0).abs() < 1e-9);
    }

    #[test]
    fn build_matrix_respects_channel() {
        let row = serde_json::json!({
            "time": "2026-01-01 12:00:00",
            "orderbook_bids": [{"price": 100.0, "qty": 2.0}],
            "orderbook_asks": [{"price": 101.0, "qty": 5.0}],
        });
        let rows = vec![row];
        let mut w = vec![];
        let (_t, m_sum) = build_intensity_matrix(
            &rows,
            Channel::Sum,
            99.5,
            101.5,
            4,
            &mut w,
        );
        assert_eq!(m_sum.len(), 1);
        let s: f64 = m_sum[0].iter().sum();
        assert!((s - 7.0).abs() < 1e-9);

        let (_t, m_bid) = build_intensity_matrix(
            &rows,
            Channel::Bid,
            99.5,
            101.5,
            4,
            &mut w,
        );
        assert!((m_bid[0].iter().sum::<f64>() - 2.0).abs() < 1e-9);
    }
}
