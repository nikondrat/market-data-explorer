use crate::models::{QueryRequest, QueryResponse, TickerMetadata};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
pub struct MetadataResponse {
    pub tickers: Vec<TickerMetadata>,
}

#[derive(Debug, Clone)]
pub struct BackendClient {
    base_url: String,
    client: reqwest::Client,
}

#[derive(Debug, Deserialize)]
struct HealthResponse {
    status: String,
    #[allow(dead_code)]
    service: String,
    #[allow(dead_code)]
    version: String,
}

#[derive(Debug, Deserialize)]
pub struct CoverageResponse {
    pub dates: Vec<String>,
    pub source: String,
}

/// GET /api/market-data/live-readiness — archive freshness vs UTC for Live overlay.
#[derive(Debug, Deserialize)]
pub struct LiveReadinessResponse {
    pub ready: bool,
    pub latest_ts_ms: Option<i64>,
    pub lag_seconds: Option<i64>,
    pub reason: String,
}

/// POST /api/market-data/sync-archive — runs `./jitro fetch` when backend has MARKET_DATA_JITRO_ROOT.
#[derive(Debug, Deserialize)]
pub struct SyncArchiveResponse {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub log_tail: String,
}

/// Response from GET /api/market-data/overview (downsampled timeline).
#[derive(Debug, Deserialize)]
pub struct OverviewResponse {
    #[allow(dead_code)]
    pub level: String,
    pub total_raw_points: usize,
    pub data: Vec<serde_json::Value>,
    pub downsampled: bool,
    pub execution_time_ms: u64,
}

/// Response from GET /api/market-data/window (raw window by index).
#[derive(Debug, Deserialize)]
pub struct WindowResponse {
    pub data: Vec<serde_json::Value>,
    pub start_index: usize,
    pub end_index: usize,
    pub execution_time_ms: u64,
}

/// Response from GET /api/market-data/window-bin (bincode-encoded typed rows).
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct WindowBinResponse {
    pub rows: Vec<jitro_engine::MetricsRow>,
    pub start_index: usize,
    pub end_index: usize,
    pub execution_time_ms: u64,
}

/// Response from GET /api/market-data/candles/segment (bincode-encoded aligned segment).
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct CandleSegmentResponse {
    pub segment_idx: i64,
    pub segment_size: u32,
    pub candles: Vec<jitro_engine::CandleRow>,
}

/// Response from GET /api/market-data/candles (bincode-encoded OHLCV candles).
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct CandlesResponse {
    pub candles: Vec<jitro_engine::CandleRow>,
    pub interval_secs: u32,
    pub execution_time_ms: u64,
}

/// Response from GET /api/market-data/depth-tile (heatmap глубины, пилот).
#[derive(Debug, Deserialize)]
pub struct DepthTileResponse {
    pub tile_schema_version: u32,
    pub pipeline_id: String,
    pub ticker: String,
    pub t0_ms: i64,
    pub t1_ms: i64,
    pub time_ms: Vec<i64>,
    pub price_lo: f64,
    pub price_hi: f64,
    pub price_bins: u32,
    pub channel: String,
    pub scale: String,
    pub intensity: Vec<Vec<f64>>,
    #[serde(default)]
    pub intensity_normalized: Option<Vec<Vec<f64>>>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub execution_time_ms: u64,
}

/// One row from GET /api/market-data/search (time, ticker, metric value).
#[derive(Debug, Clone, Deserialize)]
pub struct SearchResultRow {
    pub time: Option<String>,
    pub ticker: Option<String>,
    #[serde(flatten)]
    pub metric_value: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct SearchResponse {
    pub results: Vec<SearchResultRow>,
}

#[derive(Debug, Deserialize)]
pub struct ScannerResponse {
    pub columns: Vec<String>,
    pub data: Vec<serde_json::Value>,
    pub execution_time_ms: u64,
    #[serde(default)]
    pub generated_sql: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct MetricSnapshot {
    pub time_ms: i64,
    pub spread_bps: f64,
    pub avg_spread_1m: f64,
    pub ticker_avg: f64,
    pub ofi: f64,
    pub pressure_score: f64,
    pub toxicity_instant: f64,
    pub imbalance_top5: f64,
    pub vpin: f64,
    pub mid_zscore: f64,
    pub obi_velocity: f64,
    pub depth_velocity: f64,
    pub rsi_14: f64,
    pub macd_histogram: f64,
    pub vol_range_pct: f64,
    pub expected_slippage_bps: f64,
    pub bid_capacity_share: f64,
    pub symmetry_ratio: f64,
    pub mid_price: f64,
}

#[derive(Debug, Deserialize)]
pub struct CandleMetricsResponse {
    pub ticker: String,
    pub snapshots: Vec<MetricSnapshot>,
}

#[derive(Debug, Serialize)]
pub struct ReplayExecuteRequest {
    pub lua_script: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ticker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_date: Option<String>,
}

/// Сегмент позиции из реплея (вход→выход, снимки стратегии).
#[derive(Debug, Clone, Deserialize)]
pub struct ReplayPositionSegment {
    #[serde(default)]
    pub context_start_ms: Option<u64>,
    pub entry_time_ms: u64,
    pub exit_time_ms: u64,
    pub side: i8,
    pub entry_snapshot: serde_json::Value,
    pub exit_snapshot: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct ReplayExecuteResponse {
    pub stdout: String,
    pub success: bool,
    #[serde(default)]
    pub position_segments: Vec<ReplayPositionSegment>,
}

/// One tick trade from GET /api/market-data/trades.
#[derive(Debug, Deserialize, Clone)]
pub struct TapeTradeRow {
    pub time_ms: i64,
    pub time: String,
    pub price: f64,
    pub side: i8,
    pub qty: f64,
}

#[derive(Debug, Deserialize)]
pub struct TradesTapeResponse {
    pub trades: Vec<TapeTradeRow>,
    pub source_available: bool,
    pub error: Option<String>,
}

/// GET /api/market-data/instruments/:ticker — узкий снимок из Parquet (lot_size, min_step, …).
#[derive(Debug, Deserialize, Clone)]
pub struct InstrumentSnapshotRow {
    pub ticker: String,
    #[serde(default)]
    pub instrument_type: Option<String>,
    #[serde(default)]
    pub currency: Option<String>,
    pub lot_size: f64,
    pub min_step: f64,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DataSourceResponse {
    pub archive_path: Option<PathBuf>,
    pub use_rust_pipeline: Option<bool>,
}

/// POST /api/market-data/agent/correlation/peers — строка пира в ответе.
#[derive(Debug, Clone, Deserialize)]
pub struct CorrelationPeersPeerRow {
    pub ticker: String,
    pub correlation: f64,
    pub best_lag_buckets: i64,
    pub correlation_at_best_lag: f64,
    pub n_points: usize,
    pub avg_total_capacity_rub: f64,
}

/// GET /api/market-data/metrics-baseline — z-score текущего бакета к историческому baseline.
#[derive(Debug, Clone, Deserialize)]
pub struct MetricsBaselineEntry {
    pub baseline_mean: f64,
    pub baseline_stddev: f64,
    pub bucket_value: f64,
    pub zscore: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MetricsBaselineResponse {
    pub ticker: String,
    pub baseline_from_ms: i64,
    pub baseline_to_ms: i64,
    pub bucket_start_ms: i64,
    pub bucket_end_ms: i64,
    pub interval_secs: u32,
    pub baseline_row_count: i64,
    pub bucket_row_count: i64,
    #[serde(default)]
    pub metrics: std::collections::HashMap<String, MetricsBaselineEntry>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// POST /api/market-data/agent/correlation/peers.
#[derive(Debug, Clone, Deserialize)]
pub struct CorrelationPeersResponse {
    #[serde(default)]
    pub warnings: Vec<String>,
    pub anchor_ticker: String,
    pub field: String,
    pub interval_secs: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    #[serde(default)]
    pub positive: Vec<CorrelationPeersPeerRow>,
    #[serde(default)]
    pub negative: Vec<CorrelationPeersPeerRow>,
}

impl BackendClient {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url,
            client: reqwest::Client::new(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub async fn health_check(&self) -> Result<bool> {
        let url = format!("{}/api/health", self.base_url);
        let response = self.client.get(&url).send().await?;

        if response.status().is_success() {
            let health: HealthResponse = response.json().await?;
            Ok(health.status == "online")
        } else {
            Ok(false)
        }
    }

    pub async fn query_market_data(&self, request: QueryRequest) -> Result<QueryResponse> {
        let url = format!("{}/api/market-data/query", self.base_url);

        // CRITICAL: Add include_orderbook query param for Viewport mode
        let mut req = self.client.post(&url).json(&request);

        if request.mode.to_lowercase() == "viewport" && request.ticker.is_some() {
            // Force orderbook inclusion for viewport queries
            let url_with_param = format!("{}?include_orderbook=true", url);
            req = self.client.post(&url_with_param).json(&request);
        }

        let response = req.send().await?;

        if response.status().is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            let status = response.status();
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            let msg = serde_json::from_str::<serde_json::Value>(&err_body)
                .ok()
                .and_then(|j| j.get("error").and_then(|v| v.as_str()).map(String::from))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Query failed with status: {}", status));
            anyhow::bail!("{}", msg)
        }
    }

    pub async fn get_tickers_metadata(&self) -> Result<MetadataResponse> {
        let url = format!("{}/api/market-data/tickers/metadata", self.base_url);
        let response = self.client.get(&url).send().await?;

        if response.status().is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            anyhow::bail!("Metadata fetch failed: {}", response.status())
        }
    }

    pub async fn get_coverage(&self) -> Result<CoverageResponse> {
        let url = format!("{}/api/market-data/coverage", self.base_url);
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            anyhow::bail!("Coverage fetch failed: {}", response.status())
        }
    }

    /// GET /api/market-data/metrics-baseline
    pub async fn get_metrics_baseline(
        &self,
        ticker: &str,
        bucket_start_ms: i64,
        interval_secs: u32,
        baseline_days: u32,
    ) -> Result<MetricsBaselineResponse> {
        let url = format!(
            "{}/api/market-data/metrics-baseline?ticker={}&bucket_start_ms={}&interval_secs={}&baseline_days={}",
            self.base_url,
            urlencoding::encode(ticker),
            bucket_start_ms,
            interval_secs,
            baseline_days
        );
        let response = self.client.get(&url).send().await?;
        let status = response.status();
        if status.is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            let err_body = response.text().await.unwrap_or_default();
            anyhow::bail!("metrics-baseline: {} {}", status, err_body)
        }
    }

    /// POST /api/market-data/sync-archive
    pub async fn post_sync_archive(&self) -> Result<SyncArchiveResponse> {
        let url = format!("{}/api/market-data/sync-archive", self.base_url);
        let response = self.client.post(&url).send().await?;
        let status = response.status();
        if status.is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            let err_body = response.text().await.unwrap_or_else(|_| "".to_string());
            anyhow::bail!("sync-archive: {} {}", status, err_body)
        }
    }

    /// GET /api/market-data/live-readiness?ticker=...
    pub async fn get_live_readiness(&self, ticker: &str) -> Result<LiveReadinessResponse> {
        let url = format!(
            "{}/api/market-data/live-readiness?ticker={}",
            self.base_url,
            urlencoding::encode(ticker)
        );
        let response = self.client.get(&url).send().await?;
        let status = response.status();
        if status.is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            let err_body = response.text().await.unwrap_or_else(|_| "".to_string());
            anyhow::bail!("live-readiness failed: {} {}", status, err_body)
        }
    }

    /// GET /api/market-data/data-source — current archive path or None.
    pub async fn get_data_source(&self) -> Result<Option<PathBuf>> {
        let url = format!("{}/api/market-data/data-source", self.base_url);
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let data: DataSourceResponse = response.json().await?;
            Ok(data.archive_path)
        } else {
            anyhow::bail!("Data source fetch failed: {}", response.status())
        }
    }

    /// POST /api/market-data/data-source — set archive path (parquet directory).
    pub async fn set_data_source(&self, archive_path: PathBuf) -> Result<()> {
        let url = format!("{}/api/market-data/data-source", self.base_url);
        let body = serde_json::json!({ "archive_path": archive_path.to_string_lossy() });
        let response = self.client.post(&url).json(&body).send().await?;
        if response.status().is_success() {
            Ok(())
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Set data source failed: {}", err_body)
        }
    }

    /// GET /api/market-data/overview — downsampled timeline (e.g. level=overview1000x).
    pub async fn get_overview(&self, ticker: &str, level: &str) -> Result<OverviewResponse> {
        let url = format!(
            "{}/api/market-data/overview?ticker={}&level={}",
            self.base_url,
            urlencoding::encode(ticker),
            urlencoding::encode(level)
        );
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Overview fetch failed: {}", err_body)
        }
    }

    /// GET /api/market-data/trades — trades in `[t_from_ms, t_to_ms)` from raw `market_data`.
    pub async fn get_trades(
        &self,
        ticker: &str,
        t_from_ms: i64,
        t_to_ms: i64,
        limit: usize,
    ) -> Result<TradesTapeResponse> {
        let url = format!(
            "{}/api/market-data/trades?ticker={}&t_from_ms={}&t_to_ms={}&limit={}",
            self.base_url,
            urlencoding::encode(ticker),
            t_from_ms,
            t_to_ms,
            limit
        );
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            Ok(response.json().await?)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Trades fetch failed: {}", err_body)
        }
    }

    /// GET /api/market-data/instruments/:ticker — при отсутствии снимка или тикера возвращает `None`.
    pub async fn get_instrument_snapshot(
        &self,
        ticker: &str,
    ) -> Result<Option<InstrumentSnapshotRow>> {
        let url = format!(
            "{}/api/market-data/instruments/{}",
            self.base_url,
            urlencoding::encode(ticker)
        );
        let response = self.client.get(&url).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if response.status().is_success() {
            Ok(Some(response.json().await?))
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Instrument snapshot failed: {}", err_body)
        }
    }

    /// GET /api/market-data/window — raw rows in [start_index, end_index). Optional anchor_time for keyset (faster for deep scroll).
    pub async fn get_window(
        &self,
        ticker: &str,
        start_index: usize,
        end_index: usize,
        anchor_time: Option<&str>,
    ) -> Result<WindowResponse> {
        let mut url = format!(
            "{}/api/market-data/window?ticker={}&start_index={}&end_index={}",
            self.base_url,
            urlencoding::encode(ticker),
            start_index,
            end_index
        );
        if let Some(anchor) = anchor_time {
            url.push_str("&anchor_time=");
            url.push_str(&urlencoding::encode(anchor));
        }
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Window fetch failed: {}", err_body)
        }
    }

    /// GET /api/market-data/window-bin — bincode-encoded typed window (faster than JSON).
    ///
    /// Falls back gracefully: callers should use `get_window` if this fails.
    pub async fn get_window_bin(
        &self,
        ticker: &str,
        start_index: usize,
        end_index: usize,
        anchor_time: Option<&str>,
    ) -> Result<WindowBinResponse> {
        let mut url = format!(
            "{}/api/market-data/window-bin?ticker={}&start_index={}&end_index={}",
            self.base_url,
            urlencoding::encode(ticker),
            start_index,
            end_index
        );
        if let Some(anchor) = anchor_time {
            url.push_str("&anchor_time=");
            url.push_str(&urlencoding::encode(anchor));
        }
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let bytes = response.bytes().await?;
            let (decoded, _) = bincode::serde::decode_from_slice::<WindowBinResponse, _>(
                &bytes,
                bincode::config::standard(),
            )?;
            Ok(decoded)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Window-bin fetch failed: {}", err_body)
        }
    }

    /// GET /api/market-data/candles — server-aggregated OHLCV candles (bincode).
    ///
    /// `anchor_ms`: Unix milliseconds for center point.
    /// `before` / `after`: candle counts before and after anchor.
    pub async fn get_candles_bin(
        &self,
        ticker: &str,
        interval_secs: u32,
        anchor_ms: i64,
        before: u32,
        after: u32,
    ) -> Result<CandlesResponse> {
        let url = format!(
            "{}/api/market-data/candles?ticker={}&interval_secs={}&anchor_ms={}&before={}&after={}&include_l2=true",
            self.base_url,
            urlencoding::encode(ticker),
            interval_secs,
            anchor_ms,
            before,
            after,
        );
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let bytes = response.bytes().await?;
            let (decoded, _) = bincode::serde::decode_from_slice::<CandlesResponse, _>(
                &bytes,
                bincode::config::standard(),
            )?;
            Ok(decoded)
        } else {
            let err = response.text().await.unwrap_or_else(|_| "err".into());
            anyhow::bail!("candles fetch failed: {}", err)
        }
    }

    /// GET /api/market-data/candles/segment — bincode-encoded aligned segment of 500 candles.
    ///
    /// segment_idx: globally aligned index = timestamp_ms / (interval_secs * 1000 * 500).
    /// Empty candles in response means no data for that time range.
    pub async fn get_candles_segment(
        &self,
        ticker: &str,
        interval_secs: u32,
        segment_idx: i64,
    ) -> anyhow::Result<CandleSegmentResponse> {
        let url = format!(
            "{}/api/market-data/candles/segment?ticker={}&interval_secs={}&segment_idx={}&include_l2=true",
            self.base_url,
            urlencoding::encode(ticker),
            interval_secs,
            segment_idx,
        );
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let bytes = response.bytes().await?;
            let (decoded, _) = bincode::serde::decode_from_slice::<CandleSegmentResponse, _>(
                &bytes,
                bincode::config::standard(),
            )?;
            Ok(decoded)
        } else {
            let err = response.text().await.unwrap_or_else(|_| "err".into());
            anyhow::bail!("candles/segment fetch failed: {}", err)
        }
    }

    /// GET /api/market-data/depth-tile — пилотный тайл heatmap глубины (JSON).
    pub async fn get_depth_tile(
        &self,
        ticker: &str,
        t0_ms: i64,
        t1_ms: i64,
        price_lo: Option<f64>,
        price_hi: Option<f64>,
        max_rows: Option<u32>,
        price_bins: Option<u32>,
        channel: Option<&str>,
        scale: Option<&str>,
    ) -> Result<DepthTileResponse> {
        let mut url = format!(
            "{}/api/market-data/depth-tile?ticker={}&t0_ms={}&t1_ms={}",
            self.base_url,
            urlencoding::encode(ticker),
            t0_ms,
            t1_ms,
        );
        if let Some(lo) = price_lo {
            url.push_str(&format!("&price_lo={}", lo));
        }
        if let Some(hi) = price_hi {
            url.push_str(&format!("&price_hi={}", hi));
        }
        if let Some(m) = max_rows {
            url.push_str(&format!("&max_rows={}", m));
        }
        if let Some(b) = price_bins {
            url.push_str(&format!("&price_bins={}", b));
        }
        if let Some(c) = channel {
            url.push_str(&format!("&channel={}", urlencoding::encode(c)));
        }
        if let Some(s) = scale {
            url.push_str(&format!("&scale={}", urlencoding::encode(s)));
        }
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            Ok(response.json().await?)
        } else {
            let err = response.text().await.unwrap_or_else(|_| "err".into());
            anyhow::bail!("depth-tile fetch failed: {}", err)
        }
    }

    /// GET /api/market-data/latest-time — most recent timestamp in the archive for a ticker.
    ///
    /// Returns `None` if no data is available for the ticker.
    /// Used to set `anchor_ms` on chart initialization instead of `Utc::now()`.
    pub async fn get_latest_time(&self, ticker: &str) -> Result<Option<i64>> {
        #[derive(serde::Deserialize)]
        struct Resp {
            ts_ms: Option<i64>,
        }

        let url = format!(
            "{}/api/market-data/latest-time?ticker={}",
            self.base_url,
            urlencoding::encode(ticker),
        );
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let bytes = response.bytes().await?;
            let (decoded, _) =
                bincode::serde::decode_from_slice::<Resp, _>(&bytes, bincode::config::standard())?;
            Ok(decoded.ts_ms)
        } else {
            anyhow::bail!(
                "latest-time failed: {}",
                response.text().await.unwrap_or_default()
            )
        }
    }

    /// GET /api/market-data/search — find rows by metric threshold.
    /// Tries bincode first, falls back to JSON on error. Returns parsed `MarketDataPoint` vec.
    pub async fn get_window_auto(
        &self,
        ticker: &str,
        start_index: usize,
        end_index: usize,
        anchor_time: Option<&str>,
    ) -> Result<(Vec<crate::models::MarketDataPoint>, usize, usize)> {
        match self
            .get_window_bin(ticker, start_index, end_index, anchor_time)
            .await
        {
            Ok(resp) => {
                let points = resp
                    .rows
                    .iter()
                    .map(crate::models::market_point_from_metrics_row)
                    .collect();
                Ok((points, resp.start_index, resp.end_index))
            }
            Err(e) => {
                tracing::warn!("[window-bin] bincode failed ({}), falling back to JSON", e);
                let resp = self
                    .get_window(ticker, start_index, end_index, anchor_time)
                    .await?;
                let points = crate::models::parse_data_as_market_points(&resp.data);
                Ok((points, resp.start_index, resp.end_index))
            }
        }
    }

    /// GET /api/market-data/search — find rows by metric threshold.
    pub async fn search(
        &self,
        ticker: &str,
        metric: &str,
        op: &str,
        value: f64,
        limit: usize,
    ) -> Result<SearchResponse> {
        let url = format!(
            "{}/api/market-data/search?ticker={}&metric={}&op={}&value={}&limit={}",
            self.base_url,
            urlencoding::encode(ticker),
            urlencoding::encode(metric),
            urlencoding::encode(op),
            value,
            limit
        );
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Search failed: {}", err_body)
        }
    }

    /// GET /api/market-data/scanner — Universal Pattern Scanner.
    pub async fn get_scanner(
        &self,
        tickers: Option<String>,
        where_clause: &str,
        horizon_min: u32,
        min_liquidity: f64,
        mfe_anchor: &crate::scanner_model::MfeAnchorMode,
    ) -> Result<ScannerResponse> {
        let anchor_q = match mfe_anchor {
            crate::scanner_model::MfeAnchorMode::Mid => "mid",
            crate::scanner_model::MfeAnchorMode::SyntheticBid => "synthetic_bid",
            crate::scanner_model::MfeAnchorMode::SyntheticAsk => "synthetic_ask",
        };
        let mut url = format!(
            "{}/api/market-data/scanner?horizon_min={}&min_liquidity={}&mfe_anchor={}&where_clause={}",
            self.base_url,
            horizon_min,
            min_liquidity,
            anchor_q,
            urlencoding::encode(where_clause),
        );
        if let Some(t) = tickers {
            url.push_str("&tickers=");
            url.push_str(&urlencoding::encode(&t));
        }
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            Ok(response.json().await?)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Scanner failed: {}", err_body)
        }
    }

    /// Fetch calculated_metrics at specific candle timestamps for scanner condition suggestion.
    pub async fn get_candle_metrics(
        &self,
        ticker: &str,
        times_ms: &[i64],
        interval_secs: Option<u32>,
    ) -> Result<CandleMetricsResponse> {
        let times_str = times_ms
            .iter()
            .map(|t| t.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let mut url = format!(
            "{}/api/market-data/candle-metrics?ticker={}&times_ms={}",
            self.base_url,
            urlencoding::encode(ticker),
            urlencoding::encode(&times_str),
        );
        if let Some(secs) = interval_secs {
            url.push_str(&format!("&interval_secs={}", secs));
        }
        let response = self.client.get(&url).send().await?;
        if response.status().is_success() {
            Ok(response.json().await?)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("CandleMetrics failed: {}", err_body)
        }
    }

    /// POST /api/market-data/scanner/sequence — Multi-stage Sequence Scanner.
    pub async fn get_sequence_scanner(
        &self,
        sequence: &crate::scanner_model::PatternSequence,
        tickers: Option<String>,
        horizon_min: u32,
        min_liquidity: f64,
        mfe_anchor: &crate::scanner_model::MfeAnchorMode,
    ) -> Result<ScannerResponse> {
        let url = format!("{}/api/market-data/scanner/sequence", self.base_url);
        let mut seq = sequence.clone();
        crate::scanner_model::scrub_removed_scanner_metrics(&mut seq);
        let body = serde_json::json!({
            "sequence": seq,
            "tickers": tickers,
            "horizon_min": horizon_min,
            "min_liquidity": min_liquidity,
            "mfe_anchor": mfe_anchor,
        });
        let response = self
            .client
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(300))
            .send()
            .await?;
        if response.status().is_success() {
            Ok(response.json().await?)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Sequence Scanner failed: {}", err_body)
        }
    }

    /// POST /api/market-data/scanner/extract-pattern — Extract relative pattern from time range(s).
    pub async fn extract_pattern(
        &self,
        ticker: &str,
        entry_start_ms: i64,
        entry_end_ms: i64,
        exit_start_ms: Option<i64>,
        exit_end_ms: Option<i64>,
    ) -> Result<crate::scanner_model::PatternSequence> {
        let url = format!("{}/api/market-data/scanner/extract-pattern", self.base_url);
        let body = serde_json::json!({
            "ticker": ticker,
            "entry_start_ms": entry_start_ms,
            "entry_end_ms": entry_end_ms,
            "exit_start_ms": exit_start_ms,
            "exit_end_ms": exit_end_ms,
        });
        let response = self
            .client
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(60))
            .send()
            .await?;
        if response.status().is_success() {
            let mut sequence: crate::scanner_model::PatternSequence = response.json().await?;
            crate::scanner_model::scrub_removed_scanner_metrics(&mut sequence);
            Ok(sequence)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Extract pattern failed: {}", err_body)
        }
    }

    /// POST /api/market-data/scanner/generate-lua — Generate Lua strategy from pattern sequence via template.
    pub async fn generate_lua(
        &self,
        sequence: &crate::scanner_model::PatternSequence,
        tickers: Option<&str>,
    ) -> Result<String> {
        let url = format!("{}/api/market-data/scanner/generate-lua", self.base_url);
        let mut seq = sequence.clone();
        crate::scanner_model::scrub_removed_scanner_metrics(&mut seq);
        let body = serde_json::json!({
            "sequence": seq,
            "tickers": tickers,
        });
        let response = self
            .client
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await?;
        if response.status().is_success() {
            let res: serde_json::Value = response.json().await?;
            Ok(res["lua"].as_str().unwrap_or_default().to_string())
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Generate Lua failed: {}", err_body)
        }
    }

    /// Execute Replay (radar_replay subprocess). Returns stdout and success flag.
    pub async fn execute_replay(
        &self,
        lua_script: String,
        ticker: Option<String>,
        start_date: Option<String>,
        end_date: Option<String>,
    ) -> Result<ReplayExecuteResponse> {
        let url = format!("{}/api/market-data/replay/execute", self.base_url);
        let body = ReplayExecuteRequest {
            lua_script,
            ticker,
            start_date,
            end_date,
        };
        let response = self
            .client
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(320))
            .send()
            .await?;
        if response.status().is_success() {
            let data = response.json().await?;
            Ok(data)
        } else {
            let err_body = response
                .text()
                .await
                .unwrap_or_else(|_| "Unknown error".to_string());
            anyhow::bail!("Replay failed: {}", err_body)
        }
    }

    pub async fn get_tickers(&self) -> Result<Vec<String>> {
        let url = format!("{}/api/market-data/query", self.base_url);

        let request = QueryRequest {
            mode: "raw_sql".to_string(),
            ticker: None,
            limit: Some(1000),
            sql: Some(
                "SELECT DISTINCT ticker FROM market_data_metrics ORDER BY ticker".to_string(),
            ),
        };

        let response: QueryResponse = self
            .client
            .post(&url)
            .json(&request)
            .send()
            .await?
            .json()
            .await?;

        let tickers: Vec<String> = response
            .data
            .iter()
            .filter_map(|v| v.get("ticker").and_then(|t| t.as_str()).map(String::from))
            .collect();

        Ok(tickers)
    }

    /// POST /api/market-data/agent/correlation/peers
    pub async fn post_correlation_peers(
        &self,
        anchor_ticker: &str,
        interval_secs: u32,
        from_ms: i64,
        to_ms: i64,
        field: &str,
    ) -> anyhow::Result<CorrelationPeersResponse> {
        let url = format!("{}/api/market-data/agent/correlation/peers", self.base_url);
        let body = serde_json::json!({
            "anchor_ticker": anchor_ticker,
            "interval_secs": interval_secs,
            "from_ms": from_ms,
            "to_ms": to_ms,
            "field": field,
            "max_lag_buckets": 24,
            "candidate_top_k": 50,
            "min_common_buckets": 5,
            "list_limit": 20,
        });
        let response = self
            .client
            .post(&url)
            .json(&body)
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await?;
        let status = response.status();
        if status.is_success() {
            Ok(response.json().await?)
        } else {
            let err_body = response.text().await.unwrap_or_default();
            anyhow::bail!("correlation/peers {}: {}", status, err_body)
        }
    }
}
