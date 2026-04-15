//! POST `/api/market-data/agent/correlation/peers` — пиры по корреляции с якорным тикером в окне.

use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::api::candles::execute_agent_candles_metrics_range;
use crate::error::{AppError, Result};
use crate::AppState;

use super::correlation::{best_lag_correlation, candle_numeric_field, pearson_correlation};
use super::series::MAX_SERIES_RANGE_MS;

const DEFAULT_CANDIDATE_TOP_K: usize = 50;
const DEFAULT_MIN_COMMON_BUCKETS: usize = 5;
const DEFAULT_MAX_LAG_BUCKETS: i32 = 24;
const MAX_CANDIDATE_TOP_K: usize = 200;
const MAX_PEERS_LIST: usize = 25;
const MAX_CORR_POINTS_PEER: usize = 5000;

#[derive(Debug, Deserialize)]
pub struct CorrelationPeersRequest {
    pub anchor_ticker: String,
    pub interval_secs: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    #[serde(default = "default_field")]
    pub field: String,
    #[serde(default = "default_max_lag")]
    pub max_lag_buckets: i32,
    /// Топ-K тикеров по среднему `total_capacity_rub` в окне (кандидаты к оценке).
    #[serde(default = "default_candidate_top_k")]
    pub candidate_top_k: usize,
    /// Минимум общих бакетов (после выравнивания по времени) с якорем.
    #[serde(default = "default_min_common")]
    pub min_common_buckets: usize,
    /// Макс. строк в списке «сонаправленные» / «противофаза».
    #[serde(default = "default_list_limit")]
    pub list_limit: usize,
}

fn default_field() -> String {
    "close".to_string()
}

fn default_max_lag() -> i32 {
    DEFAULT_MAX_LAG_BUCKETS
}

fn default_candidate_top_k() -> usize {
    DEFAULT_CANDIDATE_TOP_K
}

fn default_min_common() -> usize {
    DEFAULT_MIN_COMMON_BUCKETS
}

fn default_list_limit() -> usize {
    MAX_PEERS_LIST
}

#[derive(Debug, Clone, Serialize)]
pub struct PeerCorrelationRow {
    pub ticker: String,
    /// Корреляция Пирсона на общих бакетах без сдвига.
    pub correlation: f64,
    pub best_lag_buckets: i64,
    pub correlation_at_best_lag: f64,
    pub n_points: usize,
    /// Средняя `total_capacity_rub` по сырым строкам `market_data_metrics` в окне (ранжирование кандидатов).
    pub avg_total_capacity_rub: f64,
}

#[derive(Debug, Serialize)]
pub struct CorrelationPeersResponse {
    pub timezone: &'static str,
    pub metrics_version: &'static str,
    pub warnings: Vec<String>,
    pub anchor_ticker: String,
    pub field: String,
    pub interval_secs: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    pub candidate_top_k: usize,
    pub min_common_buckets: usize,
    pub positive: Vec<PeerCorrelationRow>,
    pub negative: Vec<PeerCorrelationRow>,
}

fn top_tickers_by_avg_capacity(
    conn: &duckdb::Connection,
    from_ms: i64,
    to_ms: i64,
    exclude: &str,
    limit: usize,
) -> Result<Vec<(String, f64)>> {
    let exclude_esc = exclude.replace('\'', "''");
    let sql = format!(
        "SELECT ticker, AVG(COALESCE(total_capacity_rub, 0.0)) AS avg_cap \
         FROM market_data_metrics \
         WHERE CAST(EPOCH_MS(time) AS BIGINT) >= {from_ms} \
           AND CAST(EPOCH_MS(time) AS BIGINT) <= {to_ms} \
           AND ticker <> '{exclude_esc}' \
         GROUP BY ticker \
         ORDER BY avg_cap DESC NULLS LAST \
         LIMIT {limit}"
    );
    let mut stmt = conn.prepare(&sql).map_err(crate::error::AppError::Database)?;
    let mapped = stmt
        .query_map([], |row| {
            let t: String = row.get(0)?;
            let c: f64 = row.get::<_, Option<f64>>(1)?.unwrap_or(0.0);
            Ok((t, c))
        })
        .map_err(crate::error::AppError::Database)?;
    let mut out = Vec::new();
    for r in mapped {
        out.push(r.map_err(crate::error::AppError::Database)?);
    }
    Ok(out)
}

fn aligned_anchor_peer_series(
    anchor_map: &BTreeMap<i64, f64>,
    peer_rows: &[jitro_engine::CandleRow],
    field: &str,
) -> (Vec<f64>, Vec<f64>) {
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for r in peer_rows {
        if let (Some(xv), Some(yv)) = (
            anchor_map.get(&r.time_ms),
            candle_numeric_field(r, field),
        ) {
            xs.push(*xv);
            ys.push(yv);
        }
    }
    (xs, ys)
}

fn maybe_downsample_pairs(
    xs: &mut Vec<f64>,
    ys: &mut Vec<f64>,
    max_points: usize,
    warnings: &mut Vec<String>,
) {
    let old_len = xs.len();
    if old_len <= max_points {
        return;
    }
    let stride = (old_len + max_points - 1) / max_points;
    *xs = xs.iter().step_by(stride).copied().collect();
    *ys = ys.iter().step_by(stride).copied().collect();
    warnings.push(format!(
        "peers_downsampled_stride_{}_from_{}_points",
        stride, old_len
    ));
}

pub async fn post_agent_correlation_peers(
    State(state): State<AppState>,
    Json(body): Json<CorrelationPeersRequest>,
) -> Result<Json<CorrelationPeersResponse>> {
    let anchor = body.anchor_ticker.trim().to_string();
    if anchor.is_empty() {
        return Err(AppError::InvalidQuery("anchor_ticker must be non-empty".into()));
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

    let field = body.field.trim();
    if field.is_empty() {
        return Err(AppError::InvalidQuery("field must be non-empty".into()));
    }
    if !super::correlation::ALLOWED_FIELDS.contains(&field) {
        return Err(AppError::InvalidQuery(format!(
            "unknown field '{}'; allowed: {}",
            field,
            super::correlation::ALLOWED_FIELDS.join(", ")
        )));
    }

    let max_lag = body.max_lag_buckets.max(0).min(512);
    let candidate_top_k = body
        .candidate_top_k
        .clamp(1, MAX_CANDIDATE_TOP_K);
    let min_common = body.min_common_buckets.max(2);
    let list_limit = body.list_limit.clamp(1, MAX_PEERS_LIST);

    let mut warnings = Vec::new();

    let no_archive = match state.db.config().await {
        None => true,
        Some(c) => c.archive_path.is_none(),
    };

    if no_archive {
        warnings.push("no_data_source".to_string());
        return Ok(Json(CorrelationPeersResponse {
            timezone: "UTC",
            metrics_version: "calculated_metrics_v1",
            warnings,
            anchor_ticker: anchor,
            field: field.to_string(),
            interval_secs: body.interval_secs,
            from_ms: body.from_ms,
            to_ms: body.to_ms,
            candidate_top_k,
            min_common_buckets: min_common,
            positive: vec![],
            negative: vec![],
        }));
    }

    let from_ms = body.from_ms;
    let to_ms = body.to_ms;
    let interval_secs = body.interval_secs;
    let anchor_for_blocking = anchor.clone();
    let field_owned = field.to_string();
    let field_for_blocking = field_owned.clone();

    let conn = state.db.get_connection().await?;
    let min_common_u = min_common;
    let max_lag_i = max_lag;
    let (scored, block_warnings) = tokio::task::spawn_blocking(move || {
        let mut block_warnings = Vec::new();
        let conn_ref = conn.connection();

        let candidates =
            top_tickers_by_avg_capacity(conn_ref, from_ms, to_ms, &anchor_for_blocking, candidate_top_k)?;

        let anchor_rows = execute_agent_candles_metrics_range(
            conn_ref,
            &anchor_for_blocking,
            interval_secs,
            from_ms,
            to_ms,
        )?;

        let anchor_map: BTreeMap<i64, f64> = anchor_rows
            .iter()
            .filter_map(|r| candle_numeric_field(r, &field_for_blocking).map(|v| (r.time_ms, v)))
            .collect();

        if anchor_map.is_empty() {
            block_warnings.push("anchor_no_field_values_in_range".to_string());
            return Ok::<_, AppError>((Vec::<PeerCorrelationRow>::new(), block_warnings));
        }

        let mut scored: Vec<PeerCorrelationRow> = Vec::new();

        for (peer_ticker, avg_cap) in candidates {
            if peer_ticker == anchor_for_blocking {
                continue;
            }
            let peer_rows = execute_agent_candles_metrics_range(
                conn_ref,
                &peer_ticker,
                interval_secs,
                from_ms,
                to_ms,
            )?;
            let (mut xs, mut ys) =
                aligned_anchor_peer_series(&anchor_map, &peer_rows, &field_for_blocking);
            if xs.len() < min_common_u {
                continue;
            }
            maybe_downsample_pairs(
                &mut xs,
                &mut ys,
                MAX_CORR_POINTS_PEER,
                &mut block_warnings,
            );

            let rho0 = pearson_correlation(&xs, &ys);
            let Some(r0) = rho0 else {
                continue;
            };
            let (best_lag, rho_lag) =
                best_lag_correlation(&xs, &ys, max_lag_i).unwrap_or((0, r0));

            scored.push(PeerCorrelationRow {
                ticker: peer_ticker,
                correlation: r0,
                best_lag_buckets: best_lag,
                correlation_at_best_lag: rho_lag,
                n_points: xs.len(),
                avg_total_capacity_rub: avg_cap,
            });
        }

        Ok::<_, AppError>((scored, block_warnings))
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    warnings.extend(block_warnings);

    let mut positive: Vec<PeerCorrelationRow> = scored
        .iter()
        .filter(|r| r.correlation > 0.0)
        .cloned()
        .collect();
    positive.sort_by(|a, b| {
        b.correlation
            .partial_cmp(&a.correlation)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    positive.truncate(list_limit);

    let mut negative: Vec<PeerCorrelationRow> = scored
        .iter()
        .filter(|r| r.correlation < 0.0)
        .cloned()
        .collect();
    negative.sort_by(|a, b| {
        a.correlation
            .partial_cmp(&b.correlation)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    negative.truncate(list_limit);

    Ok(Json(CorrelationPeersResponse {
        timezone: "UTC",
        metrics_version: "calculated_metrics_v1",
        warnings,
        anchor_ticker: anchor,
        field: field_owned,
        interval_secs,
        from_ms,
        to_ms,
        candidate_top_k,
        min_common_buckets: min_common,
        positive,
        negative,
    }))
}
