//! Self-contained candle data controller.
//!
//! All async candle requests go through this controller.
//! `explorer.rs` only calls `controller.candles()`, `controller.poll()` and high-level command methods.

use crate::client::BackendClient;
use crate::models::{candle_from_candle_row, Candle};
use crate::ui::candle_chart::{parse_time_to_utc, DrillDownEntry};
use std::sync::Arc;
use tokio::sync::mpsc;

// ─── Context ──────────────────────────────────────────────────────────────────

/// Viewing context — determines which candle window is active.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum CandleContext {
    #[default]
    Normal,
    DrillDown {
        range_start_ms: i64,
        range_end_ms: i64,
    },
}

// ─── Internal async messages ──────────────────────────────────────────────────

/// Messages produced by background tasks and consumed by `poll()`.
pub enum CandleMsg {
    Loaded {
        ticker: String,
        candles: Vec<Candle>,
        interval_secs: u32,
        anchor_ms: i64,
        gen: u64,
    },
    OlderPrepend {
        ticker: String,
        candles: Vec<Candle>,
        interval_secs: u32,
    },
    NewerAppend {
        ticker: String,
        candles: Vec<Candle>,
        interval_secs: u32,
    },
    /// Refreshes the tail of server_candles by merging (update-or-append) without replacing the full array.
    TailRefreshed {
        ticker: String,
        candles: Vec<Candle>,
        interval_secs: u32,
    },
}

// ─── Controller ───────────────────────────────────────────────────────────────

pub struct CandleChartController {
    pub ticker: String,
    pub interval_secs: u32,

    pub server_candles: Vec<Candle>,
    pub forming_candle: Option<Candle>,
    pub context: CandleContext,
    pub drill_stack: Vec<DrillDownEntry>,

    pub older_loading: bool,
    pub newer_loading: bool,
    pub no_more_older: bool,
    pub no_more_newer: bool,

    request_gen: u64,
    last_batch_at: Option<std::time::Instant>,

    client: Arc<BackendClient>,
    runtime: Arc<tokio::runtime::Runtime>,
    tx: mpsc::UnboundedSender<CandleMsg>,
    rx: mpsc::UnboundedReceiver<CandleMsg>,
}

impl CandleChartController {
    pub fn new(
        ticker: String,
        interval_secs: u32,
        client: Arc<BackendClient>,
        runtime: Arc<tokio::runtime::Runtime>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            ticker,
            interval_secs,
            server_candles: vec![],
            forming_candle: None,
            context: CandleContext::Normal,
            drill_stack: vec![],
            older_loading: false,
            newer_loading: false,
            no_more_older: false,
            no_more_newer: false,
            request_gen: 0,
            last_batch_at: None,
            client,
            runtime,
            tx,
            rx,
        }
    }

    /// Drain internal message queue and apply state mutations.
    /// Call once per frame before rendering.
    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            self.apply(msg);
        }
    }

    fn apply(&mut self, msg: CandleMsg) {
        match msg {
            CandleMsg::Loaded {
                ticker,
                candles,
                interval_secs,
                anchor_ms: _,
                gen,
            } => {
                if ticker != self.ticker
                    || interval_secs != self.interval_secs
                    || gen != self.request_gen
                {
                    return; // stale response — discard
                }
                self.server_candles = candles;
            }
            CandleMsg::OlderPrepend {
                ticker,
                candles,
                interval_secs,
            } => {
                self.older_loading = false;
                self.last_batch_at = Some(std::time::Instant::now());
                if ticker != self.ticker || interval_secs != self.interval_secs {
                    return;
                }
                if candles.is_empty() {
                    self.no_more_older = true;
                    return;
                }
                let existing_first_ms = self
                    .server_candles
                    .first()
                    .and_then(|c| parse_time_to_utc(&c.time))
                    .map(|t: chrono::DateTime<chrono::Utc>| t.timestamp_millis())
                    .unwrap_or(i64::MAX);
                let new: Vec<Candle> = candles
                    .into_iter()
                    .filter(|c| {
                        parse_time_to_utc(&c.time)
                            .map(|t: chrono::DateTime<chrono::Utc>| {
                                t.timestamp_millis() < existing_first_ms
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                if new.is_empty() {
                    self.no_more_older = true;
                    return;
                }
                let mut merged = new;
                merged.extend(std::mem::take(&mut self.server_candles));
                self.server_candles = merged;
            }
            CandleMsg::NewerAppend {
                ticker,
                candles,
                interval_secs,
            } => {
                self.newer_loading = false;
                self.last_batch_at = Some(std::time::Instant::now());
                if ticker != self.ticker || interval_secs != self.interval_secs {
                    return;
                }
                if candles.is_empty() {
                    self.no_more_newer = true;
                    return;
                }
                let existing_last_ms = self
                    .server_candles
                    .last()
                    .and_then(|c| parse_time_to_utc(&c.time))
                    .map(|t: chrono::DateTime<chrono::Utc>| t.timestamp_millis())
                    .unwrap_or(i64::MIN);
                let new: Vec<Candle> = candles
                    .into_iter()
                    .filter(|c| {
                        parse_time_to_utc(&c.time)
                            .map(|t: chrono::DateTime<chrono::Utc>| {
                                t.timestamp_millis() > existing_last_ms
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                if new.is_empty() {
                    self.no_more_newer = true;
                    return;
                }
                self.server_candles.extend(new);
            }
            CandleMsg::TailRefreshed {
                ticker,
                candles,
                interval_secs,
            } => {
                if ticker != self.ticker
                    || interval_secs != self.interval_secs
                    || candles.is_empty()
                {
                    return;
                }
                // Merge: update existing candles by timestamp, append only truly new ones.
                for fresh in candles {
                    let fresh_ms = match parse_time_to_utc(&fresh.time) {
                        Some(t) => t.timestamp_millis(),
                        None => continue,
                    };
                    if let Some(pos) = self.server_candles.iter().position(|c| {
                        parse_time_to_utc(&c.time)
                            .map(|t: chrono::DateTime<chrono::Utc>| {
                                t.timestamp_millis() == fresh_ms
                            })
                            .unwrap_or(false)
                    }) {
                        self.server_candles[pos] = fresh;
                    } else {
                        let last_ms = self
                            .server_candles
                            .last()
                            .and_then(|c| parse_time_to_utc(&c.time))
                            .map(|t: chrono::DateTime<chrono::Utc>| t.timestamp_millis())
                            .unwrap_or(i64::MIN);
                        if fresh_ms > last_ms {
                            self.server_candles.push(fresh);
                        }
                    }
                }
            }
        }
    }

    /// Is any candle request in flight or is state empty?
    pub fn is_loading(&self) -> bool {
        self.older_loading || self.newer_loading || self.server_candles.is_empty()
    }

    /// Current drill depth (0 = Normal).
    pub fn drill_depth(&self) -> usize {
        self.drill_stack.len()
    }

    pub fn in_drilldown(&self) -> bool {
        !matches!(self.context, CandleContext::Normal)
    }

    // ─── Load commands ────────────────────────────────────────────────────────

    /// Initial or re-load: fetch 100 candles around anchor.
    pub fn load(&mut self, anchor_ms: i64) {
        self.bump_gen();
        self.server_candles.clear();
        self.forming_candle = None;
        self.reset_loading_flags();
        let (ticker, interval, gen, client, tx, rt) = self.spawn_params();
        rt.spawn(async move {
            if let Ok(resp) = client
                .get_candles_bin(&ticker, interval, anchor_ms, 100, 0)
                .await
            {
                let candles: Vec<Candle> = resp
                    .candles
                    .iter()
                    .map(|r| candle_from_candle_row(r))
                    .collect();
                let _ = tx.send(CandleMsg::Loaded {
                    ticker,
                    candles,
                    interval_secs: interval,
                    anchor_ms,
                    gen,
                });
            }
        });
    }

    /// Periodic refresh of the last N candles (no gen bump — does not cancel pending).
    pub fn refresh_recent(&self, anchor_ms: i64, count: u32) {
        if anchor_ms == 0 || self.server_candles.is_empty() {
            return;
        }
        let (ticker, interval, _gen, client, tx, rt) = self.spawn_params();
        rt.spawn(async move {
            if let Ok(resp) = client
                .get_candles_bin(&ticker, interval, anchor_ms, count, 0)
                .await
            {
                let candles: Vec<Candle> = resp
                    .candles
                    .iter()
                    .map(|r| candle_from_candle_row(r))
                    .collect();
                let _ = tx.send(CandleMsg::TailRefreshed {
                    ticker,
                    candles,
                    interval_secs: interval,
                });
            }
        });
    }

    /// Lazy-load older candles (left pan). Guarded: not in drilldown, not throttled, not already loading.
    pub fn fetch_older(&mut self, before_ms: i64) {
        if self.in_drilldown() || self.older_loading || self.no_more_older {
            return;
        }
        if self.is_throttled() {
            return;
        }
        self.older_loading = true;
        let (ticker, interval, _gen, client, tx, rt) = self.spawn_params();
        rt.spawn(async move {
            match client
                .get_candles_bin(&ticker, interval, before_ms, 100, 0)
                .await
            {
                Ok(resp) => {
                    let candles: Vec<Candle> = resp
                        .candles
                        .iter()
                        .map(|r| candle_from_candle_row(r))
                        .collect();
                    let _ = tx.send(CandleMsg::OlderPrepend {
                        ticker,
                        candles,
                        interval_secs: interval,
                    });
                }
                Err(_) => {
                    let _ = tx.send(CandleMsg::OlderPrepend {
                        ticker,
                        candles: vec![],
                        interval_secs: interval,
                    });
                }
            }
        });
    }

    /// Lazy-load newer candles (right pan). Guarded: not in drilldown, not throttled, not already loading.
    pub fn fetch_newer(&mut self, after_ms: i64) {
        if self.in_drilldown() || self.newer_loading || self.no_more_newer {
            return;
        }
        if self.is_throttled() {
            return;
        }
        self.newer_loading = true;
        let (ticker, interval, _gen, client, tx, rt) = self.spawn_params();
        rt.spawn(async move {
            match client
                .get_candles_bin(&ticker, interval, after_ms, 0, 100)
                .await
            {
                Ok(resp) => {
                    let candles: Vec<Candle> = resp
                        .candles
                        .iter()
                        .map(|r| candle_from_candle_row(r))
                        .collect();
                    let _ = tx.send(CandleMsg::NewerAppend {
                        ticker,
                        candles,
                        interval_secs: interval,
                    });
                }
                Err(_) => {
                    let _ = tx.send(CandleMsg::NewerAppend {
                        ticker,
                        candles: vec![],
                        interval_secs: interval,
                    });
                }
            }
        });
    }

    // ─── Drill commands ───────────────────────────────────────────────────────

    /// Enter drill-down: push current state onto stack, switch to finer TF.
    pub fn drill_down(&mut self, range_start_ms: i64, range_end_ms: i64, next_tf: u32) {
        self.drill_stack.push(DrillDownEntry {
            interval_secs: self.interval_secs,
            anchor_ms: range_start_ms,
            range_start_ms,
            range_end_ms,
        });
        self.interval_secs = next_tf;
        self.context = CandleContext::DrillDown {
            range_start_ms,
            range_end_ms,
        };
        self.bump_gen();
        self.server_candles.clear();
        self.forming_candle = None;
        self.reset_loading_flags();

        let (ticker, interval, gen, client, tx, rt) = self.spawn_params();
        let range_duration_ms = range_end_ms - range_start_ms;
        rt.spawn(async move {
            let after_count = ((range_duration_ms / (interval as i64 * 1000)) + 1 + 50) as u32;
            if let Ok(resp) = client
                .get_candles_bin(&ticker, interval, range_start_ms, 0, after_count)
                .await
            {
                let candles: Vec<Candle> = resp
                    .candles
                    .iter()
                    .map(|r| candle_from_candle_row(r))
                    .filter(|c| {
                        parse_time_to_utc(&c.time)
                            .map(|t: chrono::DateTime<chrono::Utc>| {
                                let ms = t.timestamp_millis();
                                ms >= range_start_ms && ms < range_end_ms
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                let _ = tx.send(CandleMsg::Loaded {
                    ticker,
                    candles,
                    interval_secs: interval,
                    anchor_ms: range_start_ms,
                    gen,
                });
            }
        });
    }

    /// Pop one level from drill stack.
    pub fn drill_back(&mut self) {
        if let Some(prev) = self.drill_stack.pop() {
            self.restore_from_entry(prev);
        }
    }

    /// Jump to a specific breadcrumb level (0-based index into drill_stack).
    pub fn drill_to_level(&mut self, target_level: usize) {
        if target_level < self.drill_stack.len() {
            let entry = self.drill_stack[target_level].clone();
            self.drill_stack.truncate(target_level);
            self.restore_from_entry(entry);
        }
    }

    /// Change timeframe (non-drill, e.g. TF button click).
    pub fn change_tf(&mut self, new_interval_secs: u32, anchor_ms: i64) {
        self.interval_secs = new_interval_secs;
        self.drill_stack.clear();
        self.context = CandleContext::Normal;
        self.bump_gen();
        self.server_candles.clear();
        self.forming_candle = None;
        self.reset_loading_flags();

        let (ticker, interval, gen, client, tx, rt) = self.spawn_params();
        rt.spawn(async move {
            if let Ok(resp) = client
                .get_candles_bin(&ticker, interval, anchor_ms, 100, 0)
                .await
            {
                let candles: Vec<Candle> = resp
                    .candles
                    .iter()
                    .map(|r| candle_from_candle_row(r))
                    .collect();
                let _ = tx.send(CandleMsg::Loaded {
                    ticker,
                    candles,
                    interval_secs: interval,
                    anchor_ms,
                    gen,
                });
            }
        });
    }

    /// Millisecond timestamp of the last (newest) candle, or 0 if empty.
    pub fn current_anchor_ms(&self) -> i64 {
        self.server_candles
            .last()
            .and_then(|c| parse_time_to_utc(&c.time))
            .map(|t: chrono::DateTime<chrono::Utc>| t.timestamp_millis())
            .unwrap_or(0)
    }

    // ─── Internal helpers ─────────────────────────────────────────────────────

    fn restore_from_entry(&mut self, entry: DrillDownEntry) {
        self.interval_secs = entry.interval_secs;
        self.context = CandleContext::Normal;
        self.bump_gen();
        self.server_candles.clear();
        self.forming_candle = None;
        self.reset_loading_flags();

        let anchor_ms = entry.anchor_ms;
        let (ticker, interval, gen, client, tx, rt) = self.spawn_params();
        rt.spawn(async move {
            if let Ok(resp) = client
                .get_candles_bin(&ticker, interval, anchor_ms, 100, 100)
                .await
            {
                let candles: Vec<Candle> = resp
                    .candles
                    .iter()
                    .map(|r| candle_from_candle_row(r))
                    .collect();
                let _ = tx.send(CandleMsg::Loaded {
                    ticker,
                    candles,
                    interval_secs: interval,
                    anchor_ms,
                    gen,
                });
            }
        });
    }

    fn bump_gen(&mut self) {
        self.request_gen += 1;
    }

    fn reset_loading_flags(&mut self) {
        self.older_loading = false;
        self.newer_loading = false;
        self.no_more_older = false;
        self.no_more_newer = false;
    }

    fn is_throttled(&self) -> bool {
        self.last_batch_at
            .map(|t| t.elapsed() < std::time::Duration::from_millis(600))
            .unwrap_or(false)
    }

    fn spawn_params(
        &self,
    ) -> (
        String,
        u32,
        u64,
        Arc<BackendClient>,
        mpsc::UnboundedSender<CandleMsg>,
        Arc<tokio::runtime::Runtime>,
    ) {
        (
            self.ticker.clone(),
            self.interval_secs,
            self.request_gen,
            self.client.clone(),
            self.tx.clone(),
            self.runtime.clone(),
        )
    }
}
