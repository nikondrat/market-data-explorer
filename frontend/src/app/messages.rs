use crate::models::{Candle, MarketDataPoint, TickerMetadata};
use crate::project::{ProjectBlocks, ProjectMeta};
use std::collections::HashMap;
#[allow(unused_imports)]
use std::sync::Arc;

/// Reset so next frame we re-log the timeline UI mode (used after ClearData / ticker switch).
pub(crate) fn reset_timeline_ui_log_mode() {
    unsafe {
        TIMELINE_UI_LOG_MODE = 255;
    }
}

pub(crate) static mut TIMELINE_UI_LOG_MODE: u8 = 255;

/// Async message from background tasks to UI thread.
#[derive(Debug)]
#[allow(dead_code)] // DataLoaded used in future tasks
pub enum AppMessage {
    MetadataLoaded(HashMap<String, TickerMetadata>),
    DataLoaded(String, Vec<MarketDataPoint>),
    SetActiveTicker(String),
    /// Virtual timeline: overview loaded (ticker, overview_l1 points, total_raw_points).
    OverviewLoaded(String, Vec<MarketDataPoint>, usize),
    /// Virtual timeline: viewport window loaded (ticker, data, start_index, end_index).
    ViewportLoaded(String, Vec<MarketDataPoint>, usize, usize, Option<usize>),
    /// Virtual timeline: candles built from viewport (ticker, candles, start_index, end_index).
    ViewportCandlesReady(String, Vec<Candle>, usize, usize),
    /// Virtual timeline: viewport load failed (clears pending flags so we can retry).
    ViewportLoadFailed(String),
    /// Jump to timestamp: set timeline position to given time and load viewport.
    JumpToTime(chrono::DateTime<chrono::Utc>),
    /// Virtual timeline: preloaded next window (for seamless play at edge); stored in next_* until swap.
    ViewportPreloadLoaded(String, Vec<MarketDataPoint>, usize, usize),
    ReplayReady(
        String,
        bool,
        Vec<crate::client::backend::ReplayPositionSegment>,
    ),
    ReplayError(String),
    Error(String),
    /// Project loaded from disk (path, meta, blocks); UI should apply blocks and set_data_source.
    ProjectLoaded(std::path::PathBuf, ProjectMeta, ProjectBlocks),
    /// Server-side aggregated candles ready (from /api/market-data/candles).
    ServerCandlesLoaded {
        ticker: String,
        candles: Vec<crate::models::Candle>,
        interval_secs: u32,
        /// anchor_ms used for this request — for polling anchor refresh.
        anchor_ms: i64,
        /// Generation counter captured at request spawn; drop if mismatch.
        gen: u64,
    },
    /// Live mode blocked: archive too stale or no metrics for ticker (run `./jitro fetch`).
    LiveReadinessBlocked(String),
    /// Polling refresh: replace the last N server candles with freshly-fetched ones.
    RefreshRecentCandles {
        ticker: String,
        candles: Vec<crate::models::Candle>,
        interval_secs: u32,
    },
    /// Pattern scanner result: columns, data, execution_time_ms, optional generated_sql.
    ScannerResult(Vec<String>, Vec<serde_json::Value>, u64, Option<String>),
    /// Live WebSocket: one row from `/api/market-data/live/ws` (overlay on Explorer).
    LiveMarketPoint(crate::models::MarketDataPoint),
    /// Pattern scanner error (resets loading state and shows error in scanner panel).
    ScannerError(String),
    /// Scanner: Lua from POST /scanner/generate-lua (show in popup, not Explorer replay).
    ScannerLuaReady(String),
    /// Suggested scanner conditions generated from selected candle metrics.
    ScannerSuggestReady(Vec<crate::scanner_model::PatternCondition>),
    /// Suggested scanner sequence generated from selected candle metrics range.
    ScannerSequenceSuggestReady(crate::scanner_model::PatternSequence),
    /// Ops alert text from admin WebSocket (`/ws/alerts`).
    OpsAlert(String),
    /// Trade tape rows for Explorer (`gen` must match current fetch to apply).
    TapeTradesReady {
        gen: u64,
        trades: Vec<crate::client::backend::TapeTradeRow>,
        source_available: bool,
        error: Option<String>,
    },
    /// Снимок инструмента из GET /api/market-data/instruments/:ticker (`gen` должен совпадать).
    InstrumentSnapshotReady {
        gen: u64,
        ticker: String,
        row: Option<crate::client::backend::InstrumentSnapshotRow>,
    },
    /// Результат POST /agent/correlation/peers (`gen` должен совпадать с текущим запросом).
    CorrelationPeersReady {
        gen: u64,
        response: crate::client::backend::CorrelationPeersResponse,
    },
    CorrelationPeersFailed {
        gen: u64,
        message: String,
    },
    /// GET /api/market-data/metrics-baseline (архивный baseline для бакета свечи).
    MetricsBaselineReady {
        gen: u64,
        result: Result<crate::client::backend::MetricsBaselineResponse, String>,
    },
}
