//! POST `/api/market-data/agent/series/batch` — несколько тикеров, общая сетка и `aligned_gaps`.

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::api::candles::execute_agent_candles_metrics_range;
use crate::error::{AppError, Result};
use crate::AppState;

use super::series::MAX_SERIES_RANGE_MS;

/// Согласовано с лимитом корреляций (Task 8).
const MAX_BATCH_TICKERS: usize = 8;

#[derive(Debug, Deserialize)]
pub struct AgentSeriesBatchRequest {
    pub tickers: Vec<String>,
    pub interval_secs: u32,
    pub from_ms: i64,
    pub to_ms: i64,
}

#[derive(Debug, Serialize)]
pub struct AlignedGap {
    /// Начало бакета UTC ms (как `CandleRow.time_ms`).
    pub bucket_ms: i64,
    pub missing_tickers: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct AgentSeriesBatchItem {
    pub timezone: &'static str,
    pub interval_secs: u32,
    pub ticker: String,
    pub from_ms: i64,
    pub to_ms: i64,
    pub gaps: Vec<serde_json::Value>,
    pub rows: Vec<jitro_engine::CandleRow>,
    /// Бакеты из объединённой сетки, где у этого тикера нет строки.
    pub missing_at_ms: Vec<i64>,
    pub metrics_version: &'static str,
}

#[derive(Debug, Serialize)]
pub struct AgentSeriesBatchResponse {
    pub timezone: &'static str,
    pub interval_secs: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    pub metrics_version: &'static str,
    pub series: Vec<AgentSeriesBatchItem>,
    /// По каждому бакету объединения: кто не имеет данных (хотя бы один тикер с пропуском).
    pub aligned_gaps: Vec<AlignedGap>,
}

pub async fn post_agent_series_batch(
    State(state): State<AppState>,
    Json(body): Json<AgentSeriesBatchRequest>,
) -> Result<Json<AgentSeriesBatchResponse>> {
    let mut tickers: Vec<String> = body
        .tickers
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    // Стабильный порядок + уникальность
    tickers.sort();
    tickers.dedup();

    if tickers.is_empty() {
        return Err(AppError::InvalidQuery("tickers must be non-empty".into()));
    }
    if tickers.len() > MAX_BATCH_TICKERS {
        return Err(AppError::InvalidQuery(format!(
            "at most {} tickers per batch",
            MAX_BATCH_TICKERS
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

    let from_ms = body.from_ms;
    let to_ms = body.to_ms;
    let interval_secs = body.interval_secs;

    let no_archive = match state.db.config().await {
        None => true,
        Some(c) => c.archive_path.is_none(),
    };

    if no_archive {
        let series = tickers
            .iter()
            .map(|t| AgentSeriesBatchItem {
                timezone: "UTC",
                interval_secs,
                ticker: t.clone(),
                from_ms,
                to_ms,
                gaps: vec![],
                rows: vec![],
                missing_at_ms: vec![],
                metrics_version: "calculated_metrics_v1",
            })
            .collect();
        return Ok(Json(AgentSeriesBatchResponse {
            timezone: "UTC",
            interval_secs,
            from_ms,
            to_ms,
            metrics_version: "calculated_metrics_v1",
            series,
            aligned_gaps: vec![],
        }));
    }

    let tickers_clone = tickers.clone();
    let conn = state.db.get_connection().await?;
    let per_ticker: Vec<(String, Vec<jitro_engine::CandleRow>)> =
        tokio::task::spawn_blocking(move || {
            let conn_ref = conn.connection();
            let mut out = Vec::with_capacity(tickers_clone.len());
            for t in &tickers_clone {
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

    let (series, aligned_gaps) = build_batch_view(per_ticker, interval_secs, from_ms, to_ms);

    Ok(Json(AgentSeriesBatchResponse {
        timezone: "UTC",
        interval_secs,
        from_ms,
        to_ms,
        metrics_version: "calculated_metrics_v1",
        series,
        aligned_gaps,
    }))
}

fn build_batch_view(
    per_ticker: Vec<(String, Vec<jitro_engine::CandleRow>)>,
    interval_secs: u32,
    from_ms: i64,
    to_ms: i64,
) -> (Vec<AgentSeriesBatchItem>, Vec<AlignedGap>) {
    let mut union_times: BTreeSet<i64> = BTreeSet::new();
    let mut by_ticker: BTreeMap<String, Vec<jitro_engine::CandleRow>> = BTreeMap::new();
    for (t, rows) in per_ticker {
        for r in &rows {
            union_times.insert(r.time_ms);
        }
        by_ticker.insert(t, rows);
    }

    let timeline: Vec<i64> = union_times.into_iter().collect();
    let ticker_names: Vec<String> = by_ticker.keys().cloned().collect();

    let mut series = Vec::with_capacity(by_ticker.len());
    for t in &ticker_names {
        let rows = by_ticker.get(t).cloned().unwrap_or_default();
        let times: BTreeSet<i64> = rows.iter().map(|r| r.time_ms).collect();
        let missing_at_ms: Vec<i64> = timeline
            .iter()
            .copied()
            .filter(|ms| !times.contains(ms))
            .collect();

        series.push(AgentSeriesBatchItem {
            timezone: "UTC",
            interval_secs,
            ticker: t.clone(),
            from_ms,
            to_ms,
            gaps: vec![],
            rows,
            missing_at_ms,
            metrics_version: "calculated_metrics_v1",
        });
    }

    let mut aligned_gaps: Vec<AlignedGap> = Vec::new();
    for &bucket_ms in &timeline {
        let mut missing_tickers: Vec<String> = Vec::new();
        for t in &ticker_names {
            let rows = by_ticker.get(t).map(|v| v.as_slice()).unwrap_or(&[]);
            if !rows.iter().any(|r| r.time_ms == bucket_ms) {
                missing_tickers.push(t.clone());
            }
        }
        if !missing_tickers.is_empty() {
            aligned_gaps.push(AlignedGap {
                bucket_ms,
                missing_tickers,
            });
        }
    }

    // На объединённой сетке не должно быть бакета, где «пропали все» — такой бакет не попал бы в timeline.
    debug_assert!(aligned_gaps.iter().all(|g| g.missing_tickers.len() < ticker_names.len()));

    (series, aligned_gaps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jitro_engine::CandleRow;

    fn row(ticker: &str, time_ms: i64, close: f64) -> CandleRow {
        CandleRow {
            time_ms,
            ticker: ticker.to_string(),
            close,
            open: close,
            high: close,
            low: close,
            volume: 0.0,
            ..Default::default()
        }
    }

    #[test]
    fn alignment_marks_missing_per_ticker() {
        let per_ticker = vec![
            (
                "SBER".into(),
                vec![row("SBER", 1000, 1.0), row("SBER", 2000, 2.0)],
            ),
            ("GAZP".into(), vec![row("GAZP", 1000, 3.0)]),
        ];
        let (series, gaps) = build_batch_view(per_ticker, 60, 0, 10_000);
        assert_eq!(series.len(), 2);
        let sber = series.iter().find(|s| s.ticker == "SBER").unwrap();
        let gazp = series.iter().find(|s| s.ticker == "GAZP").unwrap();
        assert!(sber.missing_at_ms.is_empty());
        assert_eq!(gazp.missing_at_ms, vec![2000]);
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].bucket_ms, 2000);
        assert_eq!(gaps[0].missing_tickers, vec!["GAZP"]);
    }

    #[test]
    fn disjoint_timelines_both_have_missing() {
        let per_ticker = vec![
            ("SBER".into(), vec![row("SBER", 1000, 1.0)]),
            ("GAZP".into(), vec![row("GAZP", 2000, 2.0)]),
        ];
        let (series, gaps) = build_batch_view(per_ticker, 60, 0, 10_000);
        let sber = series.iter().find(|s| s.ticker == "SBER").unwrap();
        let gazp = series.iter().find(|s| s.ticker == "GAZP").unwrap();
        assert_eq!(sber.missing_at_ms, vec![2000]);
        assert_eq!(gazp.missing_at_ms, vec![1000]);
        assert_eq!(gaps.len(), 2);
    }
}
