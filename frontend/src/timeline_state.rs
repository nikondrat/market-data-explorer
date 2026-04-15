//! State for virtual timeline: overview (downsampled) + sliding viewport window.

use crate::models::MarketDataPoint;
use crate::time_display::parse_utc;
use chrono::{DateTime, Utc};

/// State for infinite timeline: overview L1 always loaded, viewport window loaded on demand.
#[derive(Debug, Default)]
pub struct TimelineState {
    /// Ticker this state is for.
    pub ticker: String,
    /// Overview data (downsampled, e.g. 606 points for 606K raw).
    pub overview_l1: Vec<MarketDataPoint>,
    /// Total number of raw points (from overview response).
    pub total_raw_points: usize,
    /// Current viewport window (raw data).
    pub viewport_data: Vec<MarketDataPoint>,
    /// Start index (in global 0..total_raw_points) of viewport_data.
    pub viewport_start_index: usize,
    /// End index (exclusive) of viewport_data.
    pub viewport_end_index: usize,
    /// Current position in global index (0..total_raw_points).
    pub current_index_global: usize,
    /// True while a viewport request is in flight.
    pub viewport_loading: bool,
    /// Preloaded next window (when playing near edge); swapped in when play crosses boundary.
    pub next_viewport_data: Vec<MarketDataPoint>,
    pub next_viewport_start_index: usize,
    pub next_viewport_end_index: usize,
    /// True while a preload request is in flight.
    pub preload_loading: bool,
    /// Local volatility per overview index (range of mid_price in window [i-2, i+3]); computed on demand.
    volatility_cache: Option<Vec<f64>>,
}

impl TimelineState {
    pub fn new(ticker: String, overview_l1: Vec<MarketDataPoint>, total_raw_points: usize) -> Self {
        Self {
            ticker,
            overview_l1,
            total_raw_points,
            viewport_data: Vec::new(),
            viewport_start_index: 0,
            viewport_end_index: 0,
            current_index_global: 0,
            viewport_loading: false,
            next_viewport_data: Vec::new(),
            next_viewport_start_index: 0,
            next_viewport_end_index: 0,
            preload_loading: false,
            volatility_cache: None,
        }
    }

    /// Ensures volatility_cache is filled; returns slice (empty if overview empty).
    fn volatility_slice(&mut self) -> &[f64] {
        if self.volatility_cache.is_none() && !self.overview_l1.is_empty() {
            let mut v = Vec::with_capacity(self.overview_l1.len());
            for i in 0..self.overview_l1.len() {
                let lo = i.saturating_sub(2);
                let hi = (i + 3).min(self.overview_l1.len());
                let window = &self.overview_l1[lo..hi];
                let prices: Vec<f64> = window.iter().filter_map(|p| p.mid_price).collect();
                let vol = if prices.len() < 2 {
                    0.0
                } else {
                    let min_p = prices.iter().cloned().fold(f64::INFINITY, f64::min);
                    let max_p = prices.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                    max_p - min_p
                };
                v.push(vol);
            }
            self.volatility_cache = Some(v);
        }
        self.volatility_cache.as_deref().unwrap_or(&[])
    }

    /// Volatility at overview index for the current raw index (use when deciding viewport size).
    pub fn volatility_at_raw_index(&mut self, raw_index: usize) -> f64 {
        if self.overview_l1.is_empty() {
            return 0.0;
        }
        let step = (self.total_raw_points / self.overview_l1.len()).max(1);
        let overview_index = (raw_index / step).min(self.overview_l1.len().saturating_sub(1));
        let slice = self.volatility_slice();
        slice.get(overview_index).copied().unwrap_or(0.0)
    }

    /// Whether the current global index is inside the loaded viewport.
    pub fn is_index_in_viewport(&self, global_index: usize) -> bool {
        global_index >= self.viewport_start_index && global_index < self.viewport_end_index
    }

    /// Local index within viewport_data for a global index (call only when is_index_in_viewport).
    pub fn global_to_local_index(&self, global_index: usize) -> usize {
        global_index - self.viewport_start_index
    }

    /// Current point from viewport (if loaded and index in range).
    pub fn current_point(&self) -> Option<&MarketDataPoint> {
        if !self.is_index_in_viewport(self.current_index_global) {
            return None;
        }
        let local = self.global_to_local_index(self.current_index_global);
        self.viewport_data.get(local)
    }

    /// Time string for keyset pagination: overview point that covers `start_index` (for backend window?anchor_time=).
    pub fn anchor_time_for_start(&self, start_index: usize) -> Option<String> {
        if self.overview_l1.is_empty() {
            return None;
        }
        let step = (self.total_raw_points / self.overview_l1.len()).max(1);
        let overview_index = (start_index / step).min(self.overview_l1.len().saturating_sub(1));
        self.overview_l1
            .get(overview_index)
            .and_then(|p| p.time.clone())
    }

    /// Approximate Unix milliseconds for the current position.
    /// Uses current_point (if loaded) or falls back to overview interpolation.
    pub fn current_anchor_ms(&self) -> i64 {
        // Try exact viewport point first
        if let Some(p) = self.current_point() {
            if let Some(t) = p.time.as_deref().and_then(parse_utc) {
                return t.timestamp_millis();
            }
        }
        // Fallback: overview interpolation
        if !self.overview_l1.is_empty() {
            let step = (self.total_raw_points / self.overview_l1.len()).max(1);
            let overview_idx =
                (self.current_index_global / step).min(self.overview_l1.len().saturating_sub(1));
            if let Some(p) = self.overview_l1.get(overview_idx) {
                if let Some(t) = p.time.as_deref().and_then(parse_utc) {
                    return t.timestamp_millis();
                }
            }
        }
        chrono::Utc::now().timestamp_millis()
    }

    /// Approximate global raw index for a given timestamp (UTC).
    /// Uses overview_l1 to find the overview point closest to `target`, then maps to global index.
    pub fn index_for_time(&self, target: DateTime<Utc>) -> Option<usize> {
        if self.overview_l1.is_empty() {
            return None;
        }
        let step = (self.total_raw_points / self.overview_l1.len()).max(1);
        let mut best_overview_index = None::<usize>;
        let mut best_diff_secs = i64::MAX;
        for (i, p) in self.overview_l1.iter().enumerate() {
            let Some(t) = p.time.as_deref().and_then(parse_utc) else {
                continue;
            };
            let diff = (t - target).num_seconds().abs();
            if diff < best_diff_secs {
                best_diff_secs = diff;
                best_overview_index = Some(i);
            }
        }
        let overview_index = best_overview_index?;
        let global = (overview_index * step).min(self.total_raw_points.saturating_sub(1));
        Some(global)
    }
}
