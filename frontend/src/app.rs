use crate::animation::AnimationState;
use crate::client::BackendClient;
use crate::config::AppConfig;
use crate::config::{load_config, push_recent_project, save_config};
use crate::models::{Candle, MarketDataPoint};
use crate::notifications::try_send_ops_notification;
use crate::project::{ProjectBlocks, ProjectMeta};
use crate::quant_metrics::MetricsCache;
use crate::timeline_state::TimelineState;
use crate::ui::{
    OrderBookDepthPanel, OrderBookWidget, SqlResultsTable, TickerPanel, TimelineScrubber,
};
use eframe::egui;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};

mod corr_peers_panel;
mod explorer;
mod helpers;
mod memory_limits;
mod messages;
mod scanner;
mod top_bar;
mod types;
pub use messages::AppMessage;
pub use types::AppScreen;

pub use crate::models::TickerMetadata;

/// UTC-окно последнего успешного запроса пиров (якорный тикер в ответе API).
#[derive(Clone)]
pub(crate) struct CorrPeersWindowContext {
    pub anchor_ticker: String,
    pub from_ms: i64,
    pub to_ms: i64,
}

#[derive(Clone)]
pub(crate) struct PeerNavFrame {
    pub ticker: String,
    pub jump_center_ms: i64,
}

pub struct MarketDataExplorer {
    #[allow(dead_code)]
    config: AppConfig,
    /// Current project directory (None = no project).
    current_project_path: Option<PathBuf>,
    /// Meta of current project (name, data_source_path) for status and Save.
    project_meta: Option<ProjectMeta>,
    status: Arc<RwLock<String>>,
    backend_client: Arc<BackendClient>,
    runtime: Arc<tokio::runtime::Runtime>,

    // Data - now supports multiple tickers
    ticker_data: Arc<RwLock<std::collections::HashMap<String, Vec<MarketDataPoint>>>>,
    available_tickers: Arc<RwLock<Vec<String>>>,
    ticker_metadata: Arc<RwLock<HashMap<String, TickerMetadata>>>,
    pending_metadata: Option<HashMap<String, TickerMetadata>>,
    /// Dates with data (from GET /api/market-data/coverage) for timeline label and gap awareness
    coverage_dates: Arc<RwLock<Option<Vec<String>>>>,

    /// Virtual timeline: overview + viewport window (when set, timeline uses total_raw_points and loads window on demand).
    timeline_state: Option<TimelineState>,
    /// When switching to another loaded ticker (Explorer), we load overview+window for it; this prevents duplicate in-flight requests.
    loading_ticker_for_timeline: Option<String>,
    /// True while a viewport load is scheduled (debounce) or in flight; prevents duplicate requests.
    viewport_request_pending: bool,
    /// True while a preload (next window) request is in flight.
    preload_request_pending: bool,

    /// When Scanner or other flows set a target time; after OverviewLoaded we send JumpToTime.
    pending_jump_time: Option<chrono::DateTime<chrono::Utc>>,

    message_tx: mpsc::UnboundedSender<AppMessage>,
    message_rx: mpsc::UnboundedReceiver<AppMessage>,

    // UI Components
    timeline: TimelineScrubber,
    ticker_panel: TickerPanel,
    show_ticker_panel: bool, // NEW: Toggle ticker panel visibility
    /// Показывать левую колонку [ORDERBOOK DEPTH] рядом с графиком.
    pub show_orderbook_depth_panel: bool,
    /// Колонка ленты сделок между стаканом и графиком.
    pub show_trades_panel: bool,
    /// Колонка пиров по корреляции между лентой и графиком (по умолчанию скрыта).
    pub show_correlation_peers_panel: bool,
    /// Последний успешный ответ POST /agent/correlation/peers (сохраняется при скрытии панели).
    pub corr_peers_last: Option<crate::client::backend::CorrelationPeersResponse>,
    pub(crate) corr_peers_context: Option<CorrPeersWindowContext>,
    pub(crate) corr_peers_pending_request: Option<CorrPeersWindowContext>,
    /// Окно UTC из последнего ответа (для стека навигации и jump).
    pub corr_peers_utc_window: Option<(i64, i64)>,
    pub corr_peers_fetch_gen: u64,
    pub corr_peers_loading: bool,
    pub corr_peers_error: Option<String>,
    pub(crate) peer_nav_stack: Vec<PeerNavFrame>,
    /// Кадр с графика: свечи и видимый диапазон для вычисления UTC-окна (Shift+drag).
    pub explorer_peers_last_candles: Vec<Candle>,
    pub explorer_peers_last_visible: std::ops::Range<usize>,
    pub explorer_peers_last_interval_secs: u32,
    /// Monotonic id for trade tape HTTP fetches (ignore stale responses).
    pub tape_fetch_gen: u64,
    pub tape_trades: Vec<crate::client::backend::TapeTradeRow>,
    pub tape_source_available: bool,
    pub tape_error: Option<String>,
    pub tape_selected_time_ms: Option<i64>,
    pub tape_highlight_price: Option<f64>,
    /// Цена сделки под курсором в ленте (без клика) — линия на стакане и оверлее графика.
    pub tape_hover_price: Option<f64>,
    /// Last requested trade window for deduplicating fetches `(ticker, t_from_ms, t_to_ms)`.
    pub tape_desired_key: Option<(String, i64, i64)>,
    /// HTTP fetch in flight for trade tape (until matching `TapeTradesReady`).
    pub tape_loading: bool,
    /// Снимок инструмента (lot_size из Parquet API); `applies_to` — для какого тикера ответ актуален.
    pub instrument_snapshot_applies_to: Option<String>,
    pub instrument_snapshot_row: Option<crate::client::backend::InstrumentSnapshotRow>,
    instrument_snapshot_gen: u64,
    instrument_snapshot_task: Option<tokio::task::JoinHandle<()>>,
    instrument_snapshot_inflight_for: Option<String>,
    /// Последний успешный ответ GET /metrics-baseline для шапки Explorer.
    pub metrics_baseline: Option<crate::client::backend::MetricsBaselineResponse>,
    metrics_baseline_gen: u64,
    metrics_baseline_task: Option<tokio::task::JoinHandle<()>>,
    /// Ключ запроса (ticker, bucket_start_ms, interval_secs) пока ждём ответ.
    metrics_baseline_inflight: Option<(String, i64, u32)>,
    /// In-flight `get_trades` task; aborted when the window/ticker changes or TF leaves microstructure range.
    tape_fetch_task: Option<tokio::task::JoinHandle<()>>,
    /// Последний кадр: пользователь пан/зумил график — ленту не дёргать до остановки (+ debounce).
    pub chart_tape_viewport_busy: bool,
    /// Ключ окна ленты, по которому отсчитываем «тишину» перед fetch.
    tape_quiet_key: Option<(String, i64, i64)>,
    tape_quiet_since: Option<std::time::Instant>,
    /// After a tape-row click: align candle chart pan to this trade time (ms UTC).
    pub(crate) pending_chart_seek_trade_ms: Option<i64>,
    depth_orderbook_cache: Option<(usize, Vec<egui::Shape>)>,
    metrics_cache: MetricsCache,
    /// Ruler state for Shift+drag measurement overlay on candle chart.
    pub ruler_state: Option<crate::ui::candle_chart::RulerState>,
    /// Candle timeframe interval in seconds (default 900 = 15m). Kept in sync with candle_ctrl.interval_secs.
    pub candle_interval_secs: u32,
    /// Standalone candle controller — owns all candle fetching and drill state.
    /// `None` until a ticker is first loaded.
    pub candle_ctrl: Option<crate::candle_controller::CandleChartController>,
    /// LOD streaming candle controller — replaces candle_ctrl after migration stabilises.
    /// `None` until a ticker is first loaded.
    pub candle_ctrl_lod: Option<crate::lod_stream_controller::LodStreamController>,

    // OrderBook Animation
    orderbook_animation: Option<AnimationState>,
    /// Last valid orderbook snapshot — persists across animation state resets so Risk Calculator always has data.
    pub last_known_orderbook: Option<std::rc::Rc<crate::models::OrderBookLevels>>,
    _orderbook_widget: OrderBookWidget,
    orderbook_depth_panel: OrderBookDepthPanel,

    // Performance profiling (frame time stats when playing)
    frame_time_samples: Vec<std::time::Duration>,
    frame_time_log_interval: u32,
    frame_times: std::collections::VecDeque<std::time::Duration>,
    last_frame_start: std::time::Instant,

    current_screen: AppScreen,
    /// Last loaded/saved project blocks (ideas, quant, summaries from disk); UI overrides query_sql/strategy on save.
    project_blocks_snapshot: ProjectBlocks,
    replay_stdout: Option<String>,
    replay_loading: bool,
    replay_error: Option<String>,
    /// Lua для реплея в Explorer (редактируется без перезапуска приложения).
    pub explorer_replay_lua: String,
    /// Окно редактора Lua (Explorer).
    pub explorer_replay_editor_open: bool,
    /// Окно с текстовым отчётом реплея после «Запуск» в Explorer.
    pub explorer_replay_result_open: bool,
    /// Реплей запущен из Explorer (не из SQL Builder) — показать окно по завершении.
    pub(crate) replay_started_from_explorer: bool,
    /// Флаг `success` из последнего ответа `/replay/execute`.
    replay_last_success: bool,
    /// Сегменты позиций последнего реплея Explorer.
    pub replay_position_segments: Vec<crate::client::backend::ReplayPositionSegment>,
    /// Previous timeline index — used to detect when current_point changed for orderbook update.
    prev_timeline_idx: usize,
    /// Last viewport size; when it changes we request repaint so layout respects new bounds.
    last_viewport_size: Option<(f32, f32)>,
    /// Timestamp of last polling refresh for recent candles (60s interval).
    last_candle_poll: Option<std::time::Instant>,

    // Pattern Scanner state
    /// Sequence of stages for the pattern builder.
    pub scanner_sequence: crate::scanner_model::PatternSequence,
    /// Visual condition blocks for the pattern builder (Legacy - kept for compatibility until migration complete).
    pub scanner_conditions: Vec<crate::scanner_model::PatternCondition>,
    /// Raw SQL WHERE clause (used when scanner_sql_mode_raw = true).
    pub scanner_raw_where: String,
    /// If true, show raw SQL editor instead of condition blocks.
    pub scanner_sql_mode_raw: bool,
    /// Help popup visible.
    pub scanner_show_help: bool,
    pub scanner_tickers: String,
    pub scanner_horizon_min: String,
    pub scanner_min_liquidity: String,
    /// Якорная цена для MFE/MAE (см. backend `MfeAnchorMode`).
    pub scanner_mfe_anchor: crate::scanner_model::MfeAnchorMode,
    pub scanner_results_table: Option<(SqlResultsTable, u64)>,
    pub scanner_generated_sql: Option<String>,
    /// Editable SQL preview (Blocks mode); synced from blocks or last run unless `scanner_sql_user_edited`.
    pub scanner_sql_buffer: String,
    /// User changed SQL text manually — stop auto-sync from blocks / last generated SQL.
    pub scanner_sql_user_edited: bool,
    pub scanner_loading: bool,
    pub scanner_error: Option<String>,
    /// Popup buffer after «Generate Lua Strategy» in Scanner (Tera template, not Explorer replay).
    pub scanner_lua_popup: Option<String>,
    /// Time of the center-most visible candle — displayed as "Now:" in timeline.
    pub current_chart_center_time: Option<String>,
    /// Rightmost visible candle time from chart (last frame); trade tape anchor — do not use center time.
    pub tape_anchor_candle_time: Option<String>,
    /// Index into viewport data for the rightmost visible candle — drives inspect state for header/depth panel.
    pub inspect_data_index: Option<usize>,
    /// depth_snapshot of the rightmost visible candle from the chart (1-frame lag).
    /// Takes priority over inspect_data_index lookup for downstream panels.
    pub inspect_candle_snapshot: Option<crate::models::MarketDataPoint>,
    /// True when the chart is panned into history (pan_offset_candles > 0), updated each frame.
    pub chart_is_panned: bool,

    /// Multi-step pattern extraction: (start_ms, end_ms) for Entry zone.
    pub pattern_extraction_entry: Option<(i64, i64)>,
    /// Multi-step pattern extraction: (start_ms, end_ms) for Exit zone.
    pub pattern_extraction_exit: Option<(i64, i64)>,
    /// Status text for pattern extraction steps.
    pub pattern_extraction_status: Option<String>,

    /// Explorer: live stream from `/api/market-data/live/ws`.
    pub live_mode: bool,
    pub live_overlay: Option<crate::models::MarketDataPoint>,
    /// Накопление OHLC текущего бакета только из WS (см. `realtime_candle` module).
    pub realtime_candle: Option<crate::realtime_candle::RealtimeCandleBuilder>,
    live_ws_task: Option<tokio::task::JoinHandle<()>>,

    /// Background ops-alerts WebSocket (admin `/ws/alerts`).
    ops_alerts_run: Arc<AtomicBool>,
    ops_alerts_task: Option<tokio::task::JoinHandle<()>>,
    ops_alerts_active_url: Option<String>,

    /// Область (экранные points) для обрезки после `Event::Screenshot`.
    viewport_screenshot_crop_rect: Option<egui::Rect>,
    viewport_screenshot_toast_until: Option<f64>,
    viewport_screenshot_toast_message: Option<String>,
}

impl Default for MarketDataExplorer {
    fn default() -> Self {
        let config = load_config();
        let backend_client = Arc::new(BackendClient::new(config.backend_url.clone()));
        let runtime = Arc::new(tokio::runtime::Runtime::new().expect("Unable to create Runtime"));
        let (message_tx, message_rx) = mpsc::unbounded_channel();

        let app = Self {
            config,
            current_project_path: None,
            project_meta: None,
            status: Arc::new(RwLock::new("Initializing...".to_string())),
            backend_client: backend_client.clone(),
            runtime: runtime.clone(),
            ticker_data: Arc::new(RwLock::new(std::collections::HashMap::new())),
            available_tickers: Arc::new(RwLock::new(vec![])),
            ticker_metadata: Arc::new(RwLock::new(HashMap::new())),
            pending_metadata: None,
            coverage_dates: Arc::new(RwLock::new(None)),
            timeline_state: None,
            loading_ticker_for_timeline: None,
            viewport_request_pending: false,
            preload_request_pending: false,
            pending_jump_time: None,
            message_tx: message_tx.clone(),
            message_rx,
            timeline: TimelineScrubber::new(),
            ticker_panel: TickerPanel::new(),
            show_ticker_panel: true, // Show by default
            show_orderbook_depth_panel: true,
            show_trades_panel: true,
            show_correlation_peers_panel: false,
            corr_peers_last: None,
            corr_peers_context: None,
            corr_peers_pending_request: None,
            corr_peers_utc_window: None,
            corr_peers_fetch_gen: 0,
            corr_peers_loading: false,
            corr_peers_error: None,
            peer_nav_stack: Vec::new(),
            explorer_peers_last_candles: Vec::new(),
            explorer_peers_last_visible: 0..0,
            explorer_peers_last_interval_secs: 900,
            tape_fetch_gen: 0,
            tape_trades: Vec::new(),
            tape_source_available: false,
            tape_error: None,
            tape_selected_time_ms: None,
            tape_highlight_price: None,
            tape_hover_price: None,
            tape_desired_key: None,
            tape_loading: false,
            instrument_snapshot_applies_to: None,
            instrument_snapshot_row: None,
            instrument_snapshot_gen: 0,
            instrument_snapshot_task: None,
            instrument_snapshot_inflight_for: None,
            metrics_baseline: None,
            metrics_baseline_gen: 0,
            metrics_baseline_task: None,
            metrics_baseline_inflight: None,
            tape_fetch_task: None,
            chart_tape_viewport_busy: false,
            tape_quiet_key: None,
            tape_quiet_since: None,
            pending_chart_seek_trade_ms: None,
            depth_orderbook_cache: None,
            metrics_cache: MetricsCache::new(),
            ruler_state: None,
            candle_interval_secs: 900,
            candle_ctrl: None,
            candle_ctrl_lod: None,
            orderbook_animation: None,
            last_known_orderbook: None,
            _orderbook_widget: OrderBookWidget::new(),
            orderbook_depth_panel: OrderBookDepthPanel::new(),
            frame_time_samples: Vec::with_capacity(120),
            frame_time_log_interval: 0,
            frame_times: std::collections::VecDeque::with_capacity(60),
            last_frame_start: std::time::Instant::now(),
            current_screen: AppScreen::Explorer,
            project_blocks_snapshot: ProjectBlocks::default(),
            replay_stdout: None,
            replay_loading: false,
            prev_timeline_idx: usize::MAX,
            replay_error: None,
            explorer_replay_lua: String::new(),
            explorer_replay_editor_open: false,
            explorer_replay_result_open: false,
            replay_started_from_explorer: false,
            replay_last_success: false,
            replay_position_segments: Vec::new(),
            last_viewport_size: None,
            last_candle_poll: None,

            // Pattern Scanner defaults
            scanner_sequence: crate::scanner_model::PatternSequence {
                stages: vec![crate::scanner_model::PatternStage {
                    label: "Stage 1".to_string(),
                    conditions: vec![crate::scanner_model::PatternCondition {
                        metric: crate::scanner_model::ConditionMetric::SpreadBps,
                        op: crate::scanner_model::ConditionOp::Lt,
                        rhs: crate::scanner_model::ConditionRhs::Scaled {
                            factor: 0.4,
                            metric: crate::scanner_model::ConditionMetric::AvgSpread1m,
                        },
                        logic: crate::scanner_model::ConditionLogic::And,
                    }],
                    max_wait_min: 5,
                }],
            },
            scanner_conditions: Vec::new(),
            scanner_raw_where:
                "spread_bps < 0.4 * avg_spread_1m AND avg_spread_1m > 1.3 * ticker_avg".to_string(),
            scanner_sql_mode_raw: false,
            scanner_show_help: false,
            scanner_tickers: String::new(),
            scanner_horizon_min: "10".to_string(),
            scanner_min_liquidity: "1000000".to_string(),
            scanner_mfe_anchor: crate::scanner_model::MfeAnchorMode::Mid,
            scanner_results_table: None,
            scanner_generated_sql: None,
            scanner_sql_buffer: String::new(),
            scanner_sql_user_edited: false,
            scanner_loading: false,
            scanner_error: None,
            scanner_lua_popup: None,
            current_chart_center_time: None,
            tape_anchor_candle_time: None,
            inspect_data_index: None,
            inspect_candle_snapshot: None,
            chart_is_panned: false,
            pattern_extraction_entry: None,
            pattern_extraction_exit: None,
            pattern_extraction_status: None,
            live_mode: false,
            live_overlay: None,
            realtime_candle: None,
            live_ws_task: None,
            ops_alerts_run: Arc::new(AtomicBool::new(false)),
            ops_alerts_task: None,
            ops_alerts_active_url: None,

            viewport_screenshot_crop_rect: None,
            viewport_screenshot_toast_until: None,
            viewport_screenshot_toast_message: None,
        };

        // Spawn metadata fetch task (non-blocking)
        let tx = app.message_tx.clone();
        let client = app.backend_client.clone();
        let tickers_clone = app.available_tickers.clone(); // Also populate available_tickers from metadata
        runtime.spawn(async move {
            eprintln!("[MarketDataExplorer] Starting metadata fetch...");
            match client.get_tickers_metadata().await {
                Ok(metadata) => {
                    eprintln!(
                        "[MarketDataExplorer] Metadata received: {} tickers",
                        metadata.tickers.len()
                    );
                    // Extract ticker list for available_tickers
                    let ticker_list: Vec<String> =
                        metadata.tickers.iter().map(|m| m.ticker.clone()).collect();
                    *tickers_clone.write().await = ticker_list;

                    let map: HashMap<_, _> = metadata
                        .tickers
                        .into_iter()
                        .map(|m| (m.ticker.clone(), m))
                        .collect();
                    let _ = tx.send(AppMessage::MetadataLoaded(map));
                }
                Err(e) => {
                    eprintln!("[MarketDataExplorer] Metadata fetch FAILED: {}", e);
                    let _ = tx.send(AppMessage::Error(format!("Metadata fetch failed: {}", e)));
                }
            }
        });

        app
    }
}

impl MarketDataExplorer {
    /// Размер лота для UI ленты: из API-снимка, если он загружен для `ticker`, иначе `lot_size_for_ticker`.
    pub fn effective_lot_size_for_ticker(&self, ticker: &str) -> f64 {
        if self.instrument_snapshot_applies_to.as_deref() == Some(ticker) {
            self.instrument_snapshot_row
                .as_ref()
                .map(|r| r.lot_size)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or_else(|| crate::models::lot_size_for_ticker(ticker) as f64)
        } else {
            crate::models::lot_size_for_ticker(ticker) as f64
        }
    }

    pub(crate) fn clear_corr_peers_session(&mut self) {
        self.corr_peers_last = None;
        self.corr_peers_context = None;
        self.corr_peers_pending_request = None;
        self.corr_peers_utc_window = None;
        self.corr_peers_error = None;
        self.peer_nav_stack.clear();
        self.corr_peers_loading = false;
    }

    pub(crate) fn clear_metrics_baseline_session(&mut self) {
        if let Some(h) = self.metrics_baseline_task.take() {
            h.abort();
        }
        self.metrics_baseline = None;
        self.metrics_baseline_inflight = None;
    }

    fn explorer_reset_candles_and_live_on_ticker_change(&mut self) {
        self.stop_live_feed();
        self.depth_orderbook_cache = None;
        self.orderbook_animation = None;
        self.metrics_cache.shadow_tracker.reset();
        self.candle_ctrl = None;
        self.candle_ctrl_lod = None;
        self.ruler_state = None;
        if let Some(h) = self.instrument_snapshot_task.take() {
            h.abort();
        }
        self.instrument_snapshot_applies_to = None;
        self.instrument_snapshot_row = None;
        self.instrument_snapshot_inflight_for = None;
        self.clear_metrics_baseline_session();
    }

    /// Переход на тикер-пира с тем же UTC-центром; при `push_stack` — сохранить текущий тикер в стеке «назад».
    pub(crate) fn navigate_explorer_to_peer(
        &mut self,
        peer_ticker: String,
        jump_center_ms: i64,
        push_stack: Option<(String, i64, i64)>,
    ) {
        if let Some((t, from_ms, to_ms)) = push_stack {
            self.peer_nav_stack.push(PeerNavFrame {
                ticker: t,
                jump_center_ms: (from_ms + to_ms) / 2,
            });
        }
        if let Some(ms) = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(jump_center_ms) {
            self.pending_jump_time = Some(ms);
        }
        self.ticker_panel.activate_peer_ticker(peer_ticker);
        self.explorer_reset_candles_and_live_on_ticker_change();
    }

    pub(crate) fn navigate_back_from_peer(&mut self) {
        let Some(prev) = self.peer_nav_stack.pop() else {
            return;
        };
        if let Some(ms) =
            chrono::DateTime::<chrono::Utc>::from_timestamp_millis(prev.jump_center_ms)
        {
            self.pending_jump_time = Some(ms);
        }
        self.ticker_panel.activate_peer_ticker(prev.ticker);
        self.explorer_reset_candles_and_live_on_ticker_change();
    }

    /// Move timeline to the viewport row closest to `trade_time_ms`; set tape selection and orderbook price highlight.
    pub(crate) fn seek_timeline_for_trade_time(
        &mut self,
        data: &[crate::models::MarketDataPoint],
        trade_time_ms: i64,
        trade_price: f64,
    ) {
        self.tape_selected_time_ms = Some(trade_time_ms);
        self.tape_highlight_price = Some(trade_price);
        self.pending_chart_seek_trade_ms = Some(trade_time_ms);
        let Some(local) = crate::tape_window::nearest_data_index_for_time_ms(data, trade_time_ms)
        else {
            return;
        };
        if let Some(ref mut ts) = self.timeline_state {
            let g = ts
                .viewport_start_index
                .saturating_add(local)
                .min(ts.total_raw_points.saturating_sub(1));
            ts.current_index_global = g;
            self.timeline.set_current_index(g);
        } else {
            let idx = local.min(data.len().saturating_sub(1));
            self.timeline.set_current_index(idx);
        }
    }

    pub fn queue_viewport_screenshot(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        self.viewport_screenshot_crop_rect = Some(rect);
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
    }

    fn process_viewport_screenshots(&mut self, ctx: &egui::Context) {
        let mut screenshot: Option<std::sync::Arc<egui::ColorImage>> = None;
        ctx.input(|i| {
            for e in &i.events {
                if let egui::Event::Screenshot { image, .. } = e {
                    screenshot = Some(image.clone());
                    break;
                }
            }
        });
        if let Some(image) = screenshot {
            if let Some(rect) = self.viewport_screenshot_crop_rect.take() {
                let ppp = ctx.pixels_per_point();
                match crate::ui::viewport_screenshot::crop_and_copy_clipboard(&image, rect, ppp) {
                    Ok(()) => self.set_viewport_screenshot_toast(ctx, "Скопировано в буфер обмена"),
                    Err(e) => self.set_viewport_screenshot_toast(ctx, format!("Скриншот: {}", e)),
                }
            }
        }
        let now = ctx.input(|i| i.time);
        if let Some(until) = self.viewport_screenshot_toast_until {
            if now > until {
                self.viewport_screenshot_toast_until = None;
                self.viewport_screenshot_toast_message = None;
            }
        }
    }

    fn set_viewport_screenshot_toast(&mut self, ctx: &egui::Context, msg: impl Into<String>) {
        let until = ctx.input(|i| i.time) + 3.0;
        self.viewport_screenshot_toast_until = Some(until);
        self.viewport_screenshot_toast_message = Some(msg.into());
    }

    fn sync_ops_alerts_task(&mut self) {
        let target: Option<String> = if self.config.ops_alerts_enabled {
            Some(crate::config::resolve_ops_alerts_ws_url(
                self.config.ops_alerts_ws_url.as_deref(),
            ))
        } else {
            None
        };

        if target != self.ops_alerts_active_url {
            if let Some(h) = self.ops_alerts_task.take() {
                self.ops_alerts_run.store(false, Ordering::SeqCst);
                h.abort();
            }
            self.ops_alerts_active_url = target.clone();

            if let Some(u) = target {
                self.ops_alerts_run.store(true, Ordering::SeqCst);
                let tx = self.message_tx.clone();
                let run = self.ops_alerts_run.clone();
                let rt = self.runtime.clone();
                self.ops_alerts_task = Some(rt.spawn(async move {
                    crate::ops_alerts::run_loop(u, tx, run).await;
                }));
            }
        }
    }

    pub fn stop_live_feed(&mut self) {
        if let Some(h) = self.live_ws_task.take() {
            h.abort();
        }
        self.live_overlay = None;
        self.realtime_candle = None;
        self.live_mode = false;
    }

    fn live_ws_url(base: &str, ticker: &str) -> String {
        let ws_origin = if base.starts_with("https://") {
            base.replacen("https://", "wss://", 1)
        } else {
            base.replacen("http://", "ws://", 1)
        };
        let enc = urlencoding::encode(ticker);
        format!(
            "{}/api/market-data/live/ws?ticker={}",
            ws_origin.trim_end_matches('/'),
            enc
        )
    }

    /// WebSocket to backend `/api/market-data/live/ws` for `ticker` (requires live ingest on server).
    /// Runs [BackendClient::get_live_readiness] first so stale local archives do not mislead next to Live.
    pub fn start_live_feed(&mut self, ticker: String, ctx: &egui::Context) {
        self.stop_live_feed();
        self.live_mode = true;
        let base = self.backend_client.base_url().to_string();
        let client = self.backend_client.clone();
        let tx = self.message_tx.clone();
        let handle = self.runtime.spawn(async move {
            let mut r = match client.get_live_readiness(&ticker).await {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(AppMessage::LiveReadinessBlocked(format!(
                        "live-readiness failed: {}",
                        e
                    )));
                    return;
                }
            };
            if !r.ready {
                match client.post_sync_archive().await {
                    Ok(sync) if sync.success => {
                        r = match client.get_live_readiness(&ticker).await {
                            Ok(x) => x,
                            Err(e) => {
                                let _ = tx.send(AppMessage::LiveReadinessBlocked(format!(
                                    "after sync, readiness failed: {}",
                                    e
                                )));
                                return;
                            }
                        };
                    }
                    Ok(sync) => {
                        let _ = tx.send(AppMessage::LiveReadinessBlocked(format!(
                            "./jitro fetch failed (exit {:?}): {}",
                            sync.exit_code, sync.log_tail
                        )));
                        return;
                    }
                    Err(e) => {
                        let _ = tx.send(AppMessage::LiveReadinessBlocked(format!(
                            "{} — auto-fetch unavailable (set MARKET_DATA_JITRO_ROOT on backend, or run: ./jitro fetch). {}",
                            r.reason, e
                        )));
                        return;
                    }
                }
            }
            if !r.ready {
                let _ = tx.send(AppMessage::LiveReadinessBlocked(r.reason));
                return;
            }
            use futures_util::StreamExt;
            use tokio_tungstenite::tungstenite::Message;
            let url = MarketDataExplorer::live_ws_url(&base, &ticker);
            let mut backoff = 1u64;
            loop {
                match tokio_tungstenite::connect_async(&url).await {
                    Ok((mut ws, _)) => {
                        backoff = 1;
                        while let Some(msg) = ws.next().await {
                            match msg {
                                Ok(Message::Text(t)) => {
                                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) {
                                        if let Some(pt) =
                                            crate::models::market_point_from_live_json(&v)
                                        {
                                            let _ = tx.send(AppMessage::LiveMarketPoint(pt));
                                        }
                                    }
                                }
                                Ok(Message::Close(_)) => break,
                                Ok(_) => {}
                                Err(_) => break,
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("[Live] ws connect: {}", e);
                    }
                }
                tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
                backoff = (backoff * 2).min(60);
            }
        });
        self.live_ws_task = Some(handle);
        ctx.request_repaint();
    }

    /// Returns a mutable reference to the candle controller, creating it if ticker or interval changed.
    pub(crate) fn ensure_candle_ctrl(
        &mut self,
        ticker: &str,
        interval_secs: u32,
    ) -> &mut crate::candle_controller::CandleChartController {
        if self
            .candle_ctrl
            .as_ref()
            .map(|c| c.ticker != ticker || c.interval_secs != interval_secs)
            .unwrap_or(true)
        {
            self.candle_ctrl = Some(crate::candle_controller::CandleChartController::new(
                ticker.to_string(),
                interval_secs,
                self.backend_client.clone(),
                self.runtime.clone(),
            ));
        }
        self.candle_ctrl.as_mut().unwrap()
    }

    /// Returns a mutable reference to the LOD controller, creating it if ticker or base_tf changed.
    pub(crate) fn ensure_candle_ctrl_lod(
        &mut self,
        ticker: &str,
        base_tf: u32,
    ) -> &mut crate::lod_stream_controller::LodStreamController {
        let needs_create = self
            .candle_ctrl_lod
            .as_ref()
            .map(|c| c.ticker() != ticker)
            .unwrap_or(true);
        if needs_create {
            self.realtime_candle = None;
            self.candle_ctrl_lod = Some(crate::lod_stream_controller::LodStreamController::new(
                ticker.to_string(),
                base_tf,
                self.backend_client.clone(),
                self.runtime.clone(),
            ));
        }
        // base_tf is NOT updated here — TF changes are driven exclusively via set_base_tf()
        // from TF button handlers. DrillDown changes active_tf independently.
        self.candle_ctrl_lod.as_mut().unwrap()
    }

    /// Find data point index for given time string (candle time).
    /// Returns first index where point.time >= target_time.
    pub(crate) fn find_data_index_for_time(
        data: &[MarketDataPoint],
        target_time_str: &str,
    ) -> Option<usize> {
        let target_time = helpers::parse_time_to_utc(target_time_str)?;
        for (idx, point) in data.iter().enumerate() {
            if let Some(ref t) = point.time {
                if let Some(pt) = helpers::parse_time_to_utc(t) {
                    if pt >= target_time {
                        return Some(idx);
                    }
                }
            }
        }
        None
    }

    /// Returns (range_start, range_end, current_time). When index is outside viewport, current_time from overview so "Now" reflects slider position.
    pub(crate) fn timeline_time_display(
        data: &[MarketDataPoint],
        time_index: usize,
        virtual_mode_empty: bool,
        use_overview_for_current: bool,
        timeline_state: Option<&TimelineState>,
    ) -> (Option<String>, Option<String>, Option<String>) {
        let from_data = (
            data.first().and_then(|p| p.time.clone()),
            data.last().and_then(|p| p.time.clone()),
            data.get(time_index).and_then(|p| p.time.clone()),
        );
        if virtual_mode_empty {
            if let Some(ts) = timeline_state {
                let start = ts.overview_l1.first().and_then(|p| p.time.clone());
                let end = ts.overview_l1.last().and_then(|p| p.time.clone());
                let overview_idx = if ts.total_raw_points > 0 {
                    (ts.current_index_global * ts.overview_l1.len()) / ts.total_raw_points
                } else {
                    0
                };
                let cur = ts
                    .overview_l1
                    .get(overview_idx.min(ts.overview_l1.len().saturating_sub(1)))
                    .and_then(|p| p.time.clone());
                (start, end, cur)
            } else {
                from_data
            }
        } else if use_overview_for_current {
            if let Some(ts) = timeline_state {
                let overview_idx = if ts.total_raw_points > 0 {
                    (ts.current_index_global * ts.overview_l1.len()) / ts.total_raw_points
                } else {
                    0
                };
                let cur = ts
                    .overview_l1
                    .get(overview_idx.min(ts.overview_l1.len().saturating_sub(1)))
                    .and_then(|p| p.time.clone());
                (from_data.0, from_data.1, cur)
            } else {
                from_data
            }
        } else {
            from_data
        }
    }
}

impl eframe::App for MarketDataExplorer {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Track frame start for performance monitoring
        let frame_start = std::time::Instant::now();
        let delta_time = frame_start
            .duration_since(self.last_frame_start)
            .as_secs_f32();
        let delta_time_ms = delta_time * 1000.0; // Convert seconds to milliseconds for animation
        self.last_frame_start = frame_start;

        self.sync_ops_alerts_task();
        self.process_viewport_screenshots(ctx);

        // Request repaint when viewport size changes so layout respects window resize
        let viewport_size = ctx.input(|i| {
            i.viewport()
                .inner_rect
                .map(|r| r.size())
                .unwrap_or(egui::vec2(0.0, 0.0))
        });
        let current = (viewport_size.x, viewport_size.y);
        if self
            .last_viewport_size
            .map(|s| (s.0 - current.0).abs() > 1.0 || (s.1 - current.1).abs() > 1.0)
            .unwrap_or(true)
        {
            self.last_viewport_size = Some(current);
            ctx.request_repaint();
        }

        // Update animation state
        if let Some(ref mut anim) = self.orderbook_animation {
            let was_animating = anim.is_animating();
            let still_animating = anim.update(delta_time_ms);

            // Log only when animation completes
            if was_animating && !still_animating {
                eprintln!("[INFO] Orderbook animation completed");
            }
        }

        // Process async messages (non-blocking, no block_on)
        while let Ok(msg) = self.message_rx.try_recv() {
            match msg {
                AppMessage::MetadataLoaded(metadata) => {
                    self.pending_metadata = Some(metadata);
                    ctx.request_repaint();
                }
                AppMessage::DataLoaded(ticker, data) => {
                    if let Ok(mut guard) = self.ticker_data.try_write() {
                        guard.insert(ticker, data);
                        ctx.request_repaint();
                    }
                }
                AppMessage::SetActiveTicker(ticker) => {
                    // Set ticker as loaded and active
                    self.ticker_panel.set_loaded_tickers(vec![ticker]);
                    ctx.request_repaint();
                }
                AppMessage::OverviewLoaded(ticker, overview_l1, total_raw_points) => {
                    eprintln!(
                        "[Timeline] overview loaded: ticker={}, overview_points={}, total_raw={}",
                        ticker,
                        overview_l1.len(),
                        total_raw_points
                    );
                    let state = TimelineState::new(ticker.clone(), overview_l1, total_raw_points);
                    if let Some(h) = self.tape_fetch_task.take() {
                        h.abort();
                    }
                    self.tape_desired_key = None;
                    self.tape_trades.clear();
                    self.tape_error = None;
                    self.tape_selected_time_ms = None;
                    self.tape_highlight_price = None;
                    self.tape_hover_price = None;
                    self.tape_loading = false;
                    self.pending_chart_seek_trade_ms = None;
                    self.tape_anchor_candle_time = None;
                    self.chart_tape_viewport_busy = false;
                    self.tape_quiet_key = None;
                    self.tape_quiet_since = None;
                    self.timeline_state = Some(state);
                    self.timeline.set_total_points(total_raw_points);
                    self.ticker_panel.set_active_ticker(Some(ticker));
                    if let Some(dt) = self.pending_jump_time.take() {
                        let _ = self.message_tx.send(AppMessage::JumpToTime(dt));
                    }
                    ctx.request_repaint();
                }
                AppMessage::ViewportLoaded(
                    ticker,
                    viewport_data,
                    start_index,
                    end_index,
                    set_slider_to,
                ) => {
                    eprintln!(
                        "[Timeline] ViewportLoaded: ticker={} viewport_points={} range=[{}, {})",
                        ticker,
                        viewport_data.len(),
                        start_index,
                        end_index
                    );
                    if let Some(ref mut ts) = self.timeline_state {
                        if ts.ticker == ticker {
                            self.loading_ticker_for_timeline = None;
                            let idx = ts.current_index_global;
                            // Only replace viewport if this window contains current slider position; otherwise ignore (stale response)
                            let contains = idx >= start_index && idx < end_index;
                            if contains {
                                ts.viewport_data = viewport_data.clone();
                                ts.viewport_start_index = start_index;
                                ts.viewport_end_index = end_index;
                                ts.viewport_loading = false;
                                self.viewport_request_pending = false;
                                ts.next_viewport_data = Vec::new();
                                ts.next_viewport_start_index = 0;
                                ts.next_viewport_end_index = 0;
                                // Force orderbook refresh on next frame
                                self.prev_timeline_idx = usize::MAX;
                                // Reset inspect index — new viewport data may have different range
                                self.inspect_data_index = None;
                                self.inspect_candle_snapshot = None;
                                self.tape_anchor_candle_time = None;
                                // After loading next page: move slider to given position (start of new page); otherwise keep current
                                if let Some(pos) = set_slider_to {
                                    let pos = pos.min(end_index.saturating_sub(1)).max(start_index);
                                    ts.current_index_global = pos;
                                    self.timeline.set_current_index(pos);
                                } else {
                                    self.timeline.set_current_index(idx);
                                }
                                let tx = self.message_tx.clone();
                                let ticker_send = ticker.clone();
                                let points = viewport_data;
                                let (s, e) = (start_index, end_index);
                                let interval_secs = self.candle_interval_secs;
                                self.runtime.spawn(async move {
                                    let candles = tokio::task::spawn_blocking(move || {
                                        Candle::from_market_data_points(
                                            &points,
                                            interval_secs as i64,
                                        )
                                    })
                                    .await
                                    .unwrap_or_default();
                                    let _ = tx.send(AppMessage::ViewportCandlesReady(
                                        ticker_send,
                                        candles,
                                        s,
                                        e,
                                    ));
                                });
                            } else {
                                ts.viewport_loading = false;
                                self.viewport_request_pending = false;
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                AppMessage::ViewportCandlesReady(ticker, _candles, start_index, end_index) => {
                    if let Some(ref mut ts) = self.timeline_state {
                        if ts.ticker == ticker
                            && ts.viewport_start_index == start_index
                            && ts.viewport_end_index == end_index
                        {
                            // viewport swap complete
                        }
                    }
                    ctx.request_repaint();
                }
                AppMessage::ViewportLoadFailed(ticker) => {
                    self.loading_ticker_for_timeline = None;
                    if let Some(ref mut ts) = self.timeline_state {
                        if ts.ticker == ticker {
                            ts.viewport_loading = false;
                            self.viewport_request_pending = false;
                            ts.preload_loading = false;
                            self.preload_request_pending = false;
                            eprintln!(
                                "[Viewport] load failed for {}, will retry on next move",
                                ticker
                            );
                        }
                    }
                    ctx.request_repaint();
                }
                AppMessage::JumpToTime(dt) => {
                    if let Some(ref mut ts) = self.timeline_state {
                        if let Some(global_index) = ts.index_for_time(dt) {
                            self.timeline.set_current_index(global_index);
                            ts.current_index_global = global_index;
                            let need_viewport = !ts.is_index_in_viewport(global_index);
                            if need_viewport
                                && !ts.viewport_loading
                                && !self.viewport_request_pending
                            {
                                self.viewport_request_pending = true;
                                ts.viewport_loading = true;
                                let window_half = 5000_usize;
                                let total = ts.total_raw_points;
                                let start = global_index.saturating_sub(window_half);
                                let end = (global_index + window_half).min(total);
                                let anchor = ts.anchor_time_for_start(start);
                                let ticker = ts.ticker.clone();
                                let client = self.backend_client.clone();
                                let tx = self.message_tx.clone();
                                eprintln!("[Viewport] jump to time: loading window for {} around index {} ([{}, {}))", ticker, global_index, start, end);
                                self.runtime.spawn(async move {
                                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                                    match client
                                        .get_window_auto(&ticker, start, end, anchor.as_deref())
                                        .await
                                    {
                                        Ok((points, rs, re)) => {
                                            let _ = tx.send(AppMessage::ViewportLoaded(
                                                ticker, points, rs, re, None,
                                            ));
                                        }
                                        Err(e) => {
                                            eprintln!("[Viewport] load failed: {}", e);
                                            let _ = tx.send(AppMessage::ViewportLoadFailed(ticker));
                                        }
                                    }
                                });
                            }
                        }
                    }
                    ctx.request_repaint();
                }
                AppMessage::ViewportPreloadLoaded(
                    ticker,
                    viewport_data,
                    start_index,
                    end_index,
                ) => {
                    if let Some(ref mut ts) = self.timeline_state {
                        if ts.ticker == ticker {
                            ts.next_viewport_data = viewport_data;
                            ts.next_viewport_start_index = start_index;
                            ts.next_viewport_end_index = end_index;
                            ts.preload_loading = false;
                            self.preload_request_pending = false;
                        }
                    }
                    ctx.request_repaint();
                }
                AppMessage::TapeTradesReady {
                    gen,
                    trades,
                    source_available,
                    error,
                } => {
                    if gen == self.tape_fetch_gen {
                        self.tape_trades = trades;
                        self.tape_source_available = source_available;
                        self.tape_error = error;
                        self.tape_loading = false;
                    }
                    ctx.request_repaint();
                }
                AppMessage::InstrumentSnapshotReady { gen, ticker, row } => {
                    if gen == self.instrument_snapshot_gen {
                        self.instrument_snapshot_applies_to = Some(ticker);
                        self.instrument_snapshot_row = row;
                        self.instrument_snapshot_inflight_for = None;
                        self.instrument_snapshot_task = None;
                    }
                    ctx.request_repaint();
                }
                AppMessage::CorrelationPeersReady { gen, response } => {
                    if gen == self.corr_peers_fetch_gen {
                        self.corr_peers_loading = false;
                        self.corr_peers_error = None;
                        self.corr_peers_utc_window = Some((response.from_ms, response.to_ms));
                        if let Some(pending) = self.corr_peers_pending_request.take() {
                            self.corr_peers_context = Some(pending);
                        } else {
                            self.corr_peers_context = Some(CorrPeersWindowContext {
                                anchor_ticker: response.anchor_ticker.clone(),
                                from_ms: response.from_ms,
                                to_ms: response.to_ms,
                            });
                        }
                        self.corr_peers_last = Some(response);
                    }
                    ctx.request_repaint();
                }
                AppMessage::CorrelationPeersFailed { gen, message } => {
                    if gen == self.corr_peers_fetch_gen {
                        self.corr_peers_loading = false;
                        self.corr_peers_error = Some(message);
                        let _ = self.corr_peers_pending_request.take();
                    }
                    ctx.request_repaint();
                }
                AppMessage::MetricsBaselineReady { gen, result } => {
                    if gen == self.metrics_baseline_gen {
                        self.metrics_baseline_inflight = None;
                        self.metrics_baseline_task = None;
                        match result {
                            Ok(resp) => self.metrics_baseline = Some(resp),
                            Err(_) => self.metrics_baseline = None,
                        }
                    }
                    ctx.request_repaint();
                }
                AppMessage::OpsAlert(text) => {
                    try_send_ops_notification(self.config.system_notifications_enabled, &text);
                }
                AppMessage::Error(err) => {
                    eprintln!("[MarketDataExplorer] {}", err);
                }
                AppMessage::ServerCandlesLoaded {
                    ticker,
                    candles,
                    interval_secs,
                    anchor_ms,
                    gen: _,
                } => {
                    // Feed directly into the candle controller.
                    let ctrl = self.ensure_candle_ctrl(&ticker, interval_secs);
                    if ctrl.server_candles.is_empty() || ctrl.interval_secs == interval_secs {
                        ctrl.server_candles = candles;
                        // Reset loading state — initial load is done.
                        ctrl.older_loading = false;
                        ctrl.newer_loading = false;
                    }
                    // Initialize LOD controller at the same anchor so it starts fetching segments.
                    if anchor_ms != 0 {
                        let ctrl_lod = self.ensure_candle_ctrl_lod(&ticker, interval_secs);
                        ctrl_lod.update_viewport(anchor_ms, 100);
                    }
                    if self.last_candle_poll.is_none() {
                        self.last_candle_poll = Some(std::time::Instant::now());
                    }
                    ctx.request_repaint();
                }
                AppMessage::RefreshRecentCandles {
                    ticker: _,
                    candles: _,
                    interval_secs: _,
                } => {
                    // Handled internally by CandleChartController via mpsc mailbox.
                    ctx.request_repaint();
                }
                AppMessage::ScannerResult(columns, data, time_ms, generated_sql) => {
                    self.scanner_loading = false;
                    self.scanner_error = None;
                    let data: Vec<serde_json::Value> = data
                        .into_iter()
                        .take(self::memory_limits::SAMPLE_DATA_MAX_ROWS)
                        .collect();
                    self.scanner_results_table =
                        Some((SqlResultsTable::from_json(&columns, &data), time_ms));
                    self.scanner_generated_sql = generated_sql.clone();
                    if let Some(ref sql) = generated_sql {
                        self.scanner_sql_buffer = sql.clone();
                        self.scanner_sql_user_edited = false;
                    }
                    ctx.request_repaint();
                }
                AppMessage::LiveMarketPoint(pt) => {
                    let ticker_ok = match (&self.ticker_panel.active_ticker, pt.ticker.as_deref()) {
                        (Some(active), Some(t)) => active == t,
                        _ => true,
                    };
                    if ticker_ok {
                        if self.live_mode {
                            if let Some(lod) = self.candle_ctrl_lod.as_ref() {
                                let candles = lod.candles();
                                if let Some(last) = candles.last() {
                                    let interval = lod.active_tf();
                                    let b = self.realtime_candle.get_or_insert_with(|| {
                                        crate::realtime_candle::RealtimeCandleBuilder::new(interval)
                                    });
                                    b.sync_from_last_closed(last, interval);
                                    b.apply_point(&pt);
                                }
                            }
                        }
                        self.live_overlay = Some(pt);
                        ctx.request_repaint();
                    }
                }
                AppMessage::LiveReadinessBlocked(msg) => {
                    self.stop_live_feed();
                    let status = self.status.clone();
                    self.runtime.spawn(async move {
                        *status.write().await = format!("❌ {}", msg);
                    });
                    ctx.request_repaint();
                }
                AppMessage::ScannerError(err) => {
                    self.pattern_extraction_status = None;
                    self.scanner_loading = false;
                    self.scanner_error = Some(err);
                    ctx.request_repaint();
                }
                AppMessage::ScannerLuaReady(lua) => {
                    self.scanner_lua_popup = Some(lua);
                    ctx.request_repaint();
                }
                AppMessage::ScannerSuggestReady(conditions) => {
                    self.pattern_extraction_status = None;
                    // LEGACY: Keeping this just in case, but usually we'll receive full sequence suggested from backend/explorer
                    if let Some(ref t) = self.ticker_panel.active_ticker {
                        self.scanner_tickers = t.clone();
                    }
                    let conditions: Vec<_> = conditions
                        .into_iter()
                        .filter(|c| !crate::scanner_model::condition_uses_removed_metric(c))
                        .collect();
                    if !conditions.is_empty() {
                        self.scanner_sequence.stages = vec![crate::scanner_model::PatternStage {
                            label: "Stage 1".to_string(),
                            conditions,
                            max_wait_min: 5,
                        }];
                        self.scanner_sql_mode_raw = false;
                    }
                    self.current_screen = AppScreen::Scanner;
                    ctx.request_repaint();
                }
                AppMessage::ScannerSequenceSuggestReady(mut sequence) => {
                    eprintln!(
                        "[App] >>> RECEIVED ScannerSequenceSuggestReady with {} stages",
                        sequence.stages.len()
                    );
                    self.pattern_extraction_status = None;
                    self.current_screen = AppScreen::Scanner;

                    if let Some(ref t) = self.ticker_panel.active_ticker {
                        eprintln!("[App] >>> Setting scanner tickers to {}", t);
                        self.scanner_tickers = t.clone();
                    }
                    crate::scanner_model::scrub_removed_scanner_metrics(&mut sequence);
                    if !sequence.stages.is_empty() {
                        eprintln!("[App] >>> Updating scanner_sequence and switching screen");
                        self.scanner_sequence = sequence;
                        self.scanner_sql_mode_raw = false;
                    } else {
                        eprintln!("[App] >>> WARNING: Received empty sequence stages!");
                    }
                    ctx.request_repaint();
                }
                AppMessage::ReplayReady(stdout, success, segments) => {
                    self.replay_loading = false;
                    self.replay_error = None;
                    self.replay_stdout = Some(stdout);
                    self.replay_position_segments = segments;
                    self.replay_last_success = success;
                    if self.replay_started_from_explorer {
                        self.explorer_replay_result_open = true;
                    }
                    self.replay_started_from_explorer = false;
                    ctx.request_repaint();
                }
                AppMessage::ReplayError(err) => {
                    self.replay_loading = false;
                    self.replay_error = Some(err);
                    self.replay_stdout = None;
                    self.replay_position_segments.clear();
                    self.replay_last_success = false;
                    if self.replay_started_from_explorer {
                        self.explorer_replay_result_open = true;
                    }
                    self.replay_started_from_explorer = false;
                    ctx.request_repaint();
                }
                AppMessage::ProjectLoaded(path, meta, blocks) => {
                    self.current_project_path = Some(path.clone());
                    self.project_meta = Some(meta.clone());
                    self.project_blocks_snapshot = blocks.clone();
                    self.explorer_replay_lua = blocks.strategy_lua.clone();
                    self.scanner_sql_buffer = blocks.query_sql.clone();
                    self.scanner_sql_user_edited = false;
                    let client = self.backend_client.clone();
                    let data_path = meta.data_source_path.clone();
                    let tx = self.message_tx.clone();
                    let ctx_repaint = ctx.clone();
                    self.runtime.spawn(async move {
                        if let Err(e) = client.set_data_source(data_path).await {
                            let _ = tx.send(AppMessage::Error(format!("Data source: {}", e)));
                        }
                        ctx_repaint.request_repaint();
                    });
                    push_recent_project(&mut self.config, path, 10);
                    let _ = save_config(&self.config);
                    ctx.request_repaint();
                }
            }
        }

        // Apply pending metadata (no block_on)
        if let Some(metadata) = self.pending_metadata.take() {
            let count = metadata.len();

            if let Ok(mut guard) = self.ticker_metadata.try_write() {
                *guard = metadata;
                eprintln!("[MarketDataExplorer] Metadata loaded: {} tickers", count);
            }

            ctx.request_repaint();
        }

        // Professional Dark Theme (не зависящая от темы macOS — строим от egui::Visuals::dark())
        let mut style = egui::Style::default();
        style.visuals = egui::Visuals::dark();

        // Background layers (deepest to lightest)
        style.visuals.dark_mode = true;
        style.visuals.window_fill = egui::Color32::from_rgb(12, 14, 18); // Deepest background
        style.visuals.panel_fill = egui::Color32::from_rgb(18, 20, 24); // Panel background
        style.visuals.faint_bg_color = egui::Color32::from_rgb(22, 25, 30); // Hover/inactive

        // Accent colors
        style.visuals.selection.bg_fill = egui::Color32::from_rgb(255, 140, 0); // Orange accent
        style.visuals.hyperlink_color = egui::Color32::from_rgb(100, 200, 255); // Blue links

        // Text
        style.visuals.override_text_color = Some(egui::Color32::from_rgb(220, 220, 220));

        // Кнопки — фиксированные светлые тона (не из системы)
        let btn_inactive = egui::Color32::from_rgb(200, 204, 212);
        let btn_hovered = egui::Color32::from_rgb(218, 222, 230);
        style.visuals.widgets.inactive.bg_fill = btn_inactive;
        style.visuals.widgets.inactive.weak_bg_fill = egui::Color32::from_rgb(25, 28, 33);
        style.visuals.widgets.inactive.bg_stroke.color = egui::Color32::from_rgb(40, 45, 50);
        style.visuals.widgets.inactive.fg_stroke.color = egui::Color32::from_rgb(28, 30, 36);
        style.visuals.widgets.hovered.bg_fill = btn_hovered;
        style.visuals.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(35, 40, 47);
        style.visuals.widgets.hovered.bg_stroke.color = egui::Color32::from_rgb(255, 140, 0);
        style.visuals.widgets.hovered.fg_stroke.color = egui::Color32::from_rgb(28, 30, 36);
        style.visuals.widgets.active.bg_fill = egui::Color32::from_rgb(255, 140, 0);
        style.visuals.widgets.active.weak_bg_fill = egui::Color32::from_rgb(255, 140, 0);
        style.visuals.widgets.active.fg_stroke.color = egui::Color32::from_rgb(28, 30, 36);

        // Spacing
        style.spacing.item_spacing = egui::vec2(8.0, 8.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.window_margin = egui::Margin::same(0.0);

        // Shadows for depth perception
        style.visuals.window_shadow = egui::epaint::Shadow {
            offset: egui::vec2(0.0, 4.0),
            blur: 8.0,
            spread: 0.0,
            color: egui::Color32::from_black_alpha(80),
        };
        style.visuals.popup_shadow = egui::epaint::Shadow {
            offset: egui::vec2(0.0, 6.0),
            blur: 12.0,
            spread: 0.0,
            color: egui::Color32::from_black_alpha(100),
        };

        ctx.set_style(style);

        crate::app::top_bar::show(self, ctx);

        egui::CentralPanel::default().show(ctx, |ui| {
            if self.current_screen == AppScreen::Explorer {
                crate::app::explorer::show(self, ctx);
            } else {
                crate::app::scanner::show(self, ctx, ui);
            }
        });

        self.timeline.update(ctx);

        // Request repaint on next frame if timeline is playing (for smooth animation)
        if self.timeline.is_playing() {
            ctx.request_repaint();
        }

        // Track frame times (60-frame rolling window)
        let frame_time = frame_start.elapsed();
        self.frame_times.push_back(frame_time);
        if self.frame_times.len() > 60 {
            self.frame_times.pop_front();
        }

        // Collect frame time samples when playing for avg/max stats
        if self.timeline.is_playing() {
            self.frame_time_samples.push(frame_time);
            if self.frame_time_samples.len() >= 60 {
                let avg_ms = self
                    .frame_time_samples
                    .iter()
                    .map(|d| d.as_secs_f64() * 1000.0)
                    .sum::<f64>()
                    / self.frame_time_samples.len() as f64;
                let max_ms = self
                    .frame_time_samples
                    .iter()
                    .map(|d| d.as_secs_f64() * 1000.0)
                    .fold(0.0f64, f64::max);
                self.frame_time_log_interval += 1;
                if self.frame_time_log_interval % 5 == 0 {
                    eprintln!(
                        "[perf] frame time: avg={:.1}ms max={:.1}ms (target: <33ms for 30 FPS)",
                        avg_ms, max_ms
                    );
                }
                self.frame_time_samples.clear();
            }
        } else {
            self.frame_time_samples.clear();
        }
    }
}
