//! POST `/api/market-data/agent/correlation` — корреляция и лаг между рядами на общей сетке времени.

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::api::candles::execute_agent_candles_metrics_range;
use crate::error::{AppError, Result};
use crate::AppState;

use super::series::MAX_SERIES_RANGE_MS;

const MAX_CORR_TICKERS: usize = 8;
const MAX_CORR_POINTS: usize = 5000;
const DEFAULT_MAX_LAG_BUCKETS: i32 = 24;

pub(crate) const ALLOWED_FIELDS: &[&str] = &[
    "close",
    "open",
    "high",
    "low",
    "volume",
    "avg_spread_bps",
    "avg_imbalance",
    "avg_total_capacity_rub",
];

#[derive(Debug, Deserialize)]
pub struct CorrelationRequest {
    pub tickers: Vec<String>,
    pub interval_secs: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    /// Поле из `CandleRow` (например `close`, `avg_spread_bps`).
    #[serde(default = "default_field")]
    pub field: String,
    #[serde(default = "default_max_lag")]
    pub max_lag_buckets: i32,
}

fn default_field() -> String {
    "close".to_string()
}

fn default_max_lag() -> i32 {
    DEFAULT_MAX_LAG_BUCKETS
}

#[derive(Debug, Serialize)]
pub struct PairwiseLag {
    pub ticker_a: String,
    pub ticker_b: String,
    /// Сдвиг в бакетах: положительный — `a` ведёт `b` (сравниваем `a[t]` с `b[t+lag]`).
    pub best_lag_buckets: i64,
    pub correlation_at_best_lag: f64,
}

#[derive(Debug, Serialize)]
pub struct CorrelationResponse {
    pub timezone: &'static str,
    pub metrics_version: &'static str,
    pub warnings: Vec<String>,
    pub field: String,
    pub interval_secs: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    pub tickers: Vec<String>,
    pub n_points: usize,
    pub n_points_used: usize,
    /// Симметричная матрица `n×n`, на диагонали `1.0` при достаточной дисперсии.
    pub correlation_matrix: Vec<Vec<Option<f64>>>,
    pub pairwise: Vec<PairwiseLag>,
}

pub async fn post_agent_correlation(
    State(state): State<AppState>,
    Json(body): Json<CorrelationRequest>,
) -> Result<Json<CorrelationResponse>> {
    let mut tickers: Vec<String> = body
        .tickers
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    tickers.sort();
    tickers.dedup();

    if tickers.len() < 2 {
        return Err(AppError::InvalidQuery(
            "need at least 2 distinct tickers".into(),
        ));
    }
    if tickers.len() > MAX_CORR_TICKERS {
        return Err(AppError::InvalidQuery(format!(
            "at most {} tickers",
            MAX_CORR_TICKERS
        )));
    }
    if body.from_ms > body.to_ms {
        return Err(AppError::InvalidQuery("invalid range".into()));
    }
    if body.interval_secs == 0 {
        return Err(AppError::InvalidQuery("interval_secs must be > 0".into()));
    }
    if body.to_ms - body.from_ms > MAX_SERIES_RANGE_MS {
        return Err(AppError::InvalidQuery(format!(
            "range exceeds {} ms (~365d)",
            MAX_SERIES_RANGE_MS
        )));
    }
    let max_lag = body.max_lag_buckets.max(0).min(512);

    let field = body.field.trim();
    if field.is_empty() {
        return Err(AppError::InvalidQuery("field must be non-empty".into()));
    }
    if !ALLOWED_FIELDS.contains(&field) {
        return Err(AppError::InvalidQuery(format!(
            "unknown field '{}'; allowed: {}",
            field,
            ALLOWED_FIELDS.join(", ")
        )));
    }

    let mut warnings = Vec::new();

    let no_archive = match state.db.config().await {
        None => true,
        Some(c) => c.archive_path.is_none(),
    };

    if no_archive {
        warnings.push("no_data_source".to_string());
        let n = tickers.len();
        let empty_matrix = vec![vec![None; n]; n];
        return Ok(Json(CorrelationResponse {
            timezone: "UTC",
            metrics_version: "calculated_metrics_v1",
            warnings,
            field: field.to_string(),
            interval_secs: body.interval_secs,
            from_ms: body.from_ms,
            to_ms: body.to_ms,
            tickers: tickers.clone(),
            n_points: 0,
            n_points_used: 0,
            correlation_matrix: empty_matrix,
            pairwise: vec![],
        }));
    }

    let from_ms = body.from_ms;
    let to_ms = body.to_ms;
    let interval_secs = body.interval_secs;
    let tickers_for_blocking = tickers.clone();
    let field_owned = field.to_string();

    let conn = state.db.get_connection().await?;
    let per_ticker: Vec<(String, Vec<jitro_engine::CandleRow>)> =
        tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            let mut out = Vec::with_capacity(tickers_for_blocking.len());
            for t in &tickers_for_blocking {
                let rows = execute_agent_candles_metrics_range(
                    conn_ref,
                    t,
                    interval_secs,
                    from_ms,
                    to_ms,
                )?;
                out.push((t.clone(), rows));
            }
            Ok::<_, AppError>(out)
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;

    let map: BTreeMap<String, Vec<jitro_engine::CandleRow>> =
        per_ticker.into_iter().collect();

    let (time_ms, values, used_warnings) =
        build_aligned_panel(&map, &tickers, &field_owned, MAX_CORR_POINTS);
    warnings.extend(used_warnings);

    let n = tickers.len();
    let mut matrix = vec![vec![None; n]; n];
    let mut pairwise = Vec::new();

    if time_ms.is_empty() {
        return Ok(Json(CorrelationResponse {
            timezone: "UTC",
            metrics_version: "calculated_metrics_v1",
            warnings,
            field: field_owned,
            interval_secs,
            from_ms,
            to_ms,
            tickers,
            n_points: 0,
            n_points_used: 0,
            correlation_matrix: matrix,
            pairwise,
        }));
    }

    let n_points = time_ms.len();

    for i in 0..n {
        matrix[i][i] = Some(1.0);
        for j in (i + 1)..n {
            let a = &values[i];
            let b = &values[j];
            let c0 = pearson_correlation(a, b);
            matrix[i][j] = c0;
            matrix[j][i] = c0;

            if let Some((lag, corr)) = best_lag_correlation(a, b, max_lag) {
                pairwise.push(PairwiseLag {
                    ticker_a: tickers[i].clone(),
                    ticker_b: tickers[j].clone(),
                    best_lag_buckets: lag,
                    correlation_at_best_lag: corr,
                });
            }
        }
    }

    Ok(Json(CorrelationResponse {
        timezone: "UTC",
        metrics_version: "calculated_metrics_v1",
        warnings,
        field: field_owned,
        interval_secs,
        from_ms,
        to_ms,
        tickers: tickers.clone(),
        n_points,
        n_points_used: n_points,
        correlation_matrix: matrix,
        pairwise,
    }))
}

pub(crate) fn candle_numeric_field(row: &jitro_engine::CandleRow, field: &str) -> Option<f64> {
    match field {
        "close" => Some(row.close),
        "open" => Some(row.open),
        "high" => Some(row.high),
        "low" => Some(row.low),
        "volume" => Some(row.volume),
        "avg_spread_bps" => Some(row.avg_spread_bps),
        "avg_imbalance" => Some(row.avg_imbalance),
        "avg_total_capacity_rub" => Some(row.avg_total_capacity_rub),
        _ => None,
    }
}

/// Пересечение временных меток по всем тикерам; только бакеты, где у всех есть значение `field`.
fn build_aligned_panel(
    map: &BTreeMap<String, Vec<jitro_engine::CandleRow>>,
    tickers: &[String],
    field: &str,
    max_points: usize,
) -> (Vec<i64>, Vec<Vec<f64>>, Vec<String>) {
    let mut warnings = Vec::new();
    let sets: Vec<BTreeSet<i64>> = tickers
        .iter()
        .map(|t| {
            map.get(t)
                .map(|rows| rows.iter().map(|r| r.time_ms).collect())
                .unwrap_or_default()
        })
        .collect();

    if sets.is_empty() {
        return (vec![], vec![], warnings);
    }

    let raw_common: Vec<i64> = sets[0]
        .iter()
        .copied()
        .filter(|ts| sets.iter().all(|s| s.contains(ts)))
        .collect();

    if raw_common.is_empty() {
        warnings.push("different_time_grids_or_sessions".to_string());
        return (vec![], vec![], warnings);
    }

    let aligned: Vec<i64> = raw_common
        .into_iter()
        .filter(|&ms| {
            tickers.iter().all(|t| {
                map.get(t)
                    .into_iter()
                    .flat_map(|rows| rows.iter())
                    .find(|r| r.time_ms == ms)
                    .and_then(|r| candle_numeric_field(r, field))
                    .is_some()
            })
        })
        .collect();

    if aligned.is_empty() {
        warnings.push("missing_field_values_at_common_buckets".to_string());
        return (vec![], vec![], warnings);
    }

    let (time_ms, stride_note) = if aligned.len() > max_points {
        let stride = (aligned.len() + max_points - 1) / max_points;
        let sampled: Vec<i64> = aligned.iter().step_by(stride).copied().collect();
        let note = format!(
            "downsampled_uniform_stride_{}_from_{}_points",
            stride,
            aligned.len()
        );
        (sampled, Some(note))
    } else {
        (aligned, None)
    };

    if let Some(note) = stride_note {
        warnings.push(note);
    }

    let mut values: Vec<Vec<f64>> = Vec::with_capacity(tickers.len());
    for t in tickers {
        let rows = map.get(t).map(|v| v.as_slice()).unwrap_or(&[]);
        let by_time: BTreeMap<i64, f64> = rows
            .iter()
            .filter_map(|r| candle_numeric_field(r, field).map(|v| (r.time_ms, v)))
            .collect();
        let col: Vec<f64> = time_ms.iter().map(|ms| by_time[ms]).collect();
        values.push(col);
    }

    (time_ms, values, warnings)
}

fn mean(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    xs.iter().sum::<f64>() / xs.len() as f64
}

/// Коэффициент Пирсона; `None` при константе или длине &lt; 2.
pub(crate) fn pearson_correlation(x: &[f64], y: &[f64]) -> Option<f64> {
    if x.len() != y.len() || x.len() < 2 {
        return None;
    }
    let mx = mean(x);
    let my = mean(y);
    let mut num = 0.0;
    let mut dx = 0.0;
    let mut dy = 0.0;
    for i in 0..x.len() {
        let a = x[i] - mx;
        let b = y[i] - my;
        num += a * b;
        dx += a * a;
        dy += b * b;
    }
    let den = (dx * dy).sqrt();
    if den < 1e-18 {
        return None;
    }
    Some(num / den)
}

/// Сравнение `x` и `y` со сдвигом `lag` (бакеты): при `lag > 0` берём `x[0..n-lag]` и `y[lag..]`.
pub(crate) fn pearson_with_lag(x: &[f64], y: &[f64], lag: i64) -> Option<f64> {
    if lag >= 0 {
        let l = lag as usize;
        if x.len() <= l {
            return None;
        }
        let xs = &x[..x.len() - l];
        let ys = &y[l..];
        pearson_correlation(xs, ys)
    } else {
        let l = (-lag) as usize;
        if y.len() <= l {
            return None;
        }
        let xs = &x[l..];
        let ys = &y[..y.len() - l];
        pearson_correlation(xs, ys)
    }
}

/// Лаг с максимальным |corr| среди `[-max_lag, max_lag]`.
pub(crate) fn best_lag_correlation(x: &[f64], y: &[f64], max_lag: i32) -> Option<(i64, f64)> {
    let mut best_l: i64 = 0;
    let mut best_c: f64 = f64::NAN;
    let mut any = false;
    for lag in -max_lag as i64..=max_lag as i64 {
        if let Some(c) = pearson_with_lag(x, y, lag) {
            if !any || c.abs() > best_c.abs() {
                best_c = c;
                best_l = lag;
                any = true;
            }
        }
    }
    any.then_some((best_l, best_c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pearson_perfect_positive() {
        let x = [0.0, 1.0, 2.0, 3.0];
        let y = [0.0, 1.0, 2.0, 3.0];
        let c = pearson_correlation(&x, &y).unwrap();
        assert!((c - 1.0).abs() < 1e-9);
    }

    #[test]
    fn best_lag_finds_shifted_copy() {
        // y — сдвиг x на один шаг вправо с нулём в начале
        let x = [0.0, 1.0, 2.0, 3.0];
        let y = [0.0, 0.0, 1.0, 2.0];
        let (lag, c) = best_lag_correlation(&x, &y, 3).unwrap();
        assert_eq!(lag, 1);
        assert!((c - 1.0).abs() < 1e-9);
    }
}
