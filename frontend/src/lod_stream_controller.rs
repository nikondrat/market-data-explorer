//! LOD streaming candle cache controller.
//!
//! Replaces the flat `Vec<Candle>` + flag-based lazy-loading in `CandleChartController`
//! with a segment-based LRU cache with automatic timeframe selection (Auto-LOD).
//!
//! Key design points:
//! - Segment = 500 candles, globally time-aligned
//! - LRU cache: max 50k candles (~100 segments)
//! - No stored loading booleans — derived from `pending` set
//! - `Arc<Vec<Candle>>` for borrow-safe rendering
//! - DrillDown bypasses LRU; uses dedicated `drill_candles` buffer

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

use crate::candle_controller::CandleContext;
use crate::client::BackendClient;
use crate::models::{candle_from_candle_row, Candle};
use crate::ui::candle_chart::{parse_time_to_utc, DrillDownEntry};

// ─── Constants ────────────────────────────────────────────────────────────────

pub const SEGMENT_SIZE: usize = 500;
const MAX_CACHE_CANDLES: usize = 50_000;
const MAX_CONCURRENT_REQUESTS: usize = 5;

/// LOD timeframe chain, coarsest last. Only these values are valid active_tf candidates.
const LOD_TF_CHAIN: &[u32] = &[1, 5, 30, 60, 300, 900, 3600];

// ─── LOD selection ────────────────────────────────────────────────────────────

fn next_coarser(tf: u32) -> u32 {
    let idx = LOD_TF_CHAIN
        .iter()
        .position(|&x| x == tf)
        .unwrap_or(LOD_TF_CHAIN.len() - 1);
    LOD_TF_CHAIN
        .get(idx + 1)
        .copied()
        .unwrap_or_else(|| *LOD_TF_CHAIN.last().unwrap())
}

fn raw_lod_step(base_tf: u32, visible_count: usize) -> u32 {
    if visible_count <= 200 {
        base_tf
    } else if visible_count <= 600 {
        next_coarser(base_tf)
    } else {
        next_coarser(next_coarser(base_tf))
    }
}

/// LOD selection with ±20-candle hysteresis to prevent oscillation at thresholds.
fn compute_lod_tf(base_tf: u32, visible_count: usize, current_active_tf: u32) -> u32 {
    let candidate = raw_lod_step(base_tf, visible_count);
    if candidate == current_active_tf {
        return current_active_tf;
    }
    let coarsening = candidate > current_active_tf;
    let adjusted = if coarsening {
        visible_count.saturating_sub(20)
    } else {
        visible_count + 20
    };
    raw_lod_step(base_tf, adjusted)
}

// ─── Segment index math ───────────────────────────────────────────────────────

/// Convert a millisecond timestamp to a globally-aligned segment index.
/// All arithmetic in i64 to avoid overflow at large timestamps.
pub fn segment_idx_for_ms(ts_ms: i64, interval_secs: u32) -> i64 {
    ts_ms / (interval_secs as i64 * 1000 * SEGMENT_SIZE as i64)
}

/// Start timestamp (ms) of a segment.
pub fn segment_start_ms(segment_idx: i64, interval_secs: u32) -> i64 {
    segment_idx * interval_secs as i64 * 1000 * SEGMENT_SIZE as i64
}

// ─── Cache types ──────────────────────────────────────────────────────────────

#[derive(Hash, Eq, PartialEq, Clone, Debug)]
struct SegmentKey {
    ticker: String,
    interval_secs: u32,
    segment_idx: i64,
}

struct CachedSegment {
    candles: Vec<Candle>,
    last_accessed: Instant,
    /// Server returned empty array — no data in this time range.
    is_empty: bool,
}

struct LodCache {
    segments: HashMap<SegmentKey, CachedSegment>,
    total_candles: usize,
}

impl LodCache {
    fn new() -> Self {
        Self {
            segments: HashMap::new(),
            total_candles: 0,
        }
    }

    fn insert(&mut self, key: SegmentKey, segment: CachedSegment) {
        let new_count = segment.candles.len();
        if let Some(old) = self.segments.insert(key, segment) {
            self.total_candles = self.total_candles.saturating_sub(old.candles.len());
        }
        self.total_candles += new_count;
    }

    /// Evict the segment with the oldest `last_accessed` that is not in `pending`.
    fn evict_lru(&mut self, pending: &HashSet<SegmentKey>) {
        let oldest_key = self
            .segments
            .iter()
            .filter(|(k, _)| !pending.contains(k))
            .min_by_key(|(_, v)| v.last_accessed)
            .map(|(k, _)| k.clone());
        if let Some(key) = oldest_key {
            if let Some(seg) = self.segments.remove(&key) {
                self.total_candles = self.total_candles.saturating_sub(seg.candles.len());
            }
        }
    }
}

// ─── Internal messages ────────────────────────────────────────────────────────

enum LodMsg {
    SegmentLoaded {
        key: SegmentKey,
        candles: Vec<Candle>,
        gen: u64,
    },
    DrillLoaded {
        candles: Vec<Candle>,
        gen: u64,
    },
    /// Tail refresh: merge fresh candles into recent segment(s) without gen bump.
    TailRefreshed {
        candles: Vec<Candle>,
        interval_secs: u32,
        ticker: String,
        in_drill: bool,
    },
}

// ─── Controller ───────────────────────────────────────────────────────────────

pub struct LodStreamController {
    ticker: String,

    cache: LodCache,
    /// Assembled render slice for Normal mode. Rebuilt lazily when `view_dirty`.
    view_cache: Arc<Vec<Candle>>,
    /// Arc snapshot of `drill_candles`. Rebuilt once when drill_candles changes.
    drill_view_cache: Arc<Vec<Candle>>,
    view_dirty: bool,

    viewport_center_ms: i64,
    visible_count_hint: usize,

    base_tf_val: u32,
    active_tf_val: u32,

    pending: HashSet<SegmentKey>,
    /// Suppresses repeated `PENDING` stderr lines while the same segment waits on the network.
    pending_rebuild_log_next: Option<Instant>,
    data_min_ms: Option<i64>,
    data_max_ms: Option<i64>,

    /// Bumped on ticker/TF change and mode transitions; stale responses discarded.
    gen: u64,

    drill_candles: Vec<Candle>,
    context: CandleContext,
    drill_stack: Vec<DrillDownEntry>,
    forming_candle: Option<Candle>,

    client: Arc<BackendClient>,
    runtime: Arc<tokio::runtime::Runtime>,
    tx: mpsc::UnboundedSender<LodMsg>,
    rx: mpsc::UnboundedReceiver<LodMsg>,
}

impl LodStreamController {
    /// Creates controller with empty cache.
    /// Call `update_viewport(anchor_ms, visible_count)` immediately after to trigger initial fetch.
    pub fn new(
        ticker: String,
        base_tf: u32,
        client: Arc<BackendClient>,
        runtime: Arc<tokio::runtime::Runtime>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            ticker,
            cache: LodCache::new(),
            view_cache: Arc::new(vec![]),
            drill_view_cache: Arc::new(vec![]),
            view_dirty: false,
            viewport_center_ms: 0,
            visible_count_hint: 100,
            base_tf_val: base_tf,
            active_tf_val: base_tf,
            pending: HashSet::new(),
            pending_rebuild_log_next: None,
            data_min_ms: None,
            data_max_ms: None,
            gen: 0,
            drill_candles: vec![],
            context: CandleContext::Normal,
            drill_stack: vec![],
            forming_candle: None,
            client,
            runtime,
            tx,
            rx,
        }
    }

    /// Drain internal channel and rebuild view_cache if dirty.
    /// Call once per frame before rendering.
    pub fn poll(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            self.apply(msg);
        }
        if self.view_dirty && !self.in_drilldown() {
            self.rebuild_view();
        }
    }

    fn apply(&mut self, msg: LodMsg) {
        match msg {
            LodMsg::SegmentLoaded { key, candles, gen } => {
                if gen != self.gen {
                    return;
                }
                self.pending.remove(&key);
                let is_empty = candles.is_empty();
                self.cache.insert(
                    key,
                    CachedSegment {
                        candles,
                        last_accessed: Instant::now(),
                        is_empty,
                    },
                );
                if !self.in_drilldown() {
                    self.view_dirty = true;
                }
            }
            LodMsg::DrillLoaded { candles, gen } => {
                if gen != self.gen {
                    return;
                }
                self.drill_candles = candles;
                self.drill_view_cache = Arc::new(self.drill_candles.clone());
            }
            LodMsg::TailRefreshed {
                candles,
                interval_secs,
                ticker,
                in_drill,
            } => {
                if ticker != self.ticker {
                    return;
                }
                if in_drill {
                    if !self.in_drilldown() {
                        return;
                    }
                    self.merge_into_drill(&candles);
                } else {
                    if self.in_drilldown() {
                        return;
                    }
                    if interval_secs != self.active_tf_val {
                        return;
                    }
                    let mut dirty = false;
                    for fresh in &candles {
                        let fresh_ms = match parse_time_to_utc(&fresh.time) {
                            Some(t) => t.timestamp_millis(),
                            None => continue,
                        };
                        let seg_idx = segment_idx_for_ms(fresh_ms, interval_secs);
                        let key = SegmentKey {
                            ticker: self.ticker.clone(),
                            interval_secs,
                            segment_idx: seg_idx,
                        };
                        if let Some(seg) = self.cache.segments.get_mut(&key) {
                            let replaced = if let Some(pos) = seg.candles.iter().position(|c| {
                                parse_time_to_utc(&c.time)
                                    .map(|t| t.timestamp_millis() == fresh_ms)
                                    .unwrap_or(false)
                            }) {
                                seg.candles[pos] = fresh.clone();
                                true
                            } else {
                                let last_ms = seg
                                    .candles
                                    .last()
                                    .and_then(|c| parse_time_to_utc(&c.time))
                                    .map(|t| t.timestamp_millis())
                                    .unwrap_or(i64::MIN);
                                if fresh_ms > last_ms {
                                    seg.candles.push(fresh.clone());
                                    self.cache.total_candles += 1;
                                    true
                                } else {
                                    false
                                }
                            };
                            if replaced {
                                dirty = true;
                            }
                        }
                    }
                    if dirty {
                        self.view_dirty = true;
                    }
                }
            }
        }
    }

    fn merge_into_drill(&mut self, fresh_candles: &[Candle]) {
        let mut changed = false;
        for fresh in fresh_candles {
            let fresh_ms = match parse_time_to_utc(&fresh.time) {
                Some(t) => t.timestamp_millis(),
                None => continue,
            };
            if let Some(pos) = self.drill_candles.iter().position(|c| {
                parse_time_to_utc(&c.time)
                    .map(|t| t.timestamp_millis() == fresh_ms)
                    .unwrap_or(false)
            }) {
                self.drill_candles[pos] = fresh.clone();
                changed = true;
            } else {
                let last_ms = self
                    .drill_candles
                    .last()
                    .and_then(|c| parse_time_to_utc(&c.time))
                    .map(|t| t.timestamp_millis())
                    .unwrap_or(i64::MIN);
                if fresh_ms > last_ms {
                    self.drill_candles.push(fresh.clone());
                    changed = true;
                }
            }
        }
        if changed {
            self.drill_view_cache = Arc::new(self.drill_candles.clone());
        }
    }

    // ─── Public API ───────────────────────────────────────────────────────────

    /// Assembled render buffer. Returns Arc clone (cheap — atomic ref count only).
    pub fn candles(&self) -> Arc<Vec<Candle>> {
        if self.in_drilldown() {
            Arc::clone(&self.drill_view_cache)
        } else {
            Arc::clone(&self.view_cache)
        }
    }

    /// Called by explorer.rs after `CandleChart::show()` returns.
    /// Updates viewport_center_ms and visible_count_hint; triggers prefetch.
    /// Sets view_dirty if viewport or visible count changed.
    pub fn update_viewport(&mut self, center_ms: i64, visible_count: usize) {
        if self.in_drilldown() {
            return;
        }
        let changed =
            center_ms != self.viewport_center_ms || visible_count != self.visible_count_hint;
        self.viewport_center_ms = center_ms;
        self.visible_count_hint = visible_count;

        let new_active_tf = compute_lod_tf(self.base_tf_val, visible_count, self.active_tf_val);
        if new_active_tf != self.active_tf_val {
            self.active_tf_val = new_active_tf;
            self.view_cache = Arc::new(vec![]);
            self.view_dirty = true;
        } else if changed {
            self.view_dirty = true;
        }

        if center_ms != 0 {
            self.issue_prefetch();
        }
    }

    /// TF button clicked: change base_tf. Bumps gen, clears view, reloads.
    pub fn set_base_tf(&mut self, base_tf: u32) {
        self.base_tf_val = base_tf;
        let new_active_tf = compute_lod_tf(base_tf, self.visible_count_hint, self.active_tf_val);
        self.active_tf_val = new_active_tf;
        self.bump_gen();
        self.view_cache = Arc::new(vec![]);
        self.view_dirty = true;
        if self.viewport_center_ms != 0 {
            self.issue_prefetch();
        }
    }

    /// Set data boundary for pan clamping. Raw values stored; quantization applied at comparison time.
    pub fn set_data_bounds(&mut self, min_ms: i64, max_ms: i64) {
        self.data_min_ms = Some(min_ms);
        self.data_max_ms = Some(max_ms);
    }

    /// Active TF: LOD-selected in Normal mode; locked drill TF in DrillDown mode.
    pub fn active_tf(&self) -> u32 {
        self.active_tf_val
    }
    pub fn base_tf(&self) -> u32 {
        self.base_tf_val
    }
    pub fn ticker(&self) -> &str {
        &self.ticker
    }

    pub fn older_loading(&self) -> bool {
        if self.in_drilldown() {
            return false;
        }
        self.pending.contains(&self.left_neighbor_key())
    }

    pub fn no_more_older(&self) -> bool {
        if self.in_drilldown() {
            return true;
        }
        if self.view_cache.is_empty() {
            return false;
        }
        let left_key = self.left_neighbor_key();
        if let Some(raw_min) = self.data_min_ms {
            let quantized_min = segment_start_ms(
                segment_idx_for_ms(raw_min, self.active_tf_val),
                self.active_tf_val,
            );
            if segment_start_ms(left_key.segment_idx, self.active_tf_val) < quantized_min {
                return true;
            }
        }
        self.cache
            .segments
            .get(&left_key)
            .map(|s| s.is_empty)
            .unwrap_or(false)
    }

    pub fn newer_loading(&self) -> bool {
        if self.in_drilldown() {
            return false;
        }
        self.pending.contains(&self.right_neighbor_key())
    }

    pub fn no_more_newer(&self) -> bool {
        if self.in_drilldown() {
            return true;
        }
        if self.view_cache.is_empty() {
            return false;
        }
        let right_key = self.right_neighbor_key();
        if let Some(raw_max) = self.data_max_ms {
            let quantized_max = segment_start_ms(
                segment_idx_for_ms(raw_max, self.active_tf_val) + 1,
                self.active_tf_val,
            );
            if segment_start_ms(right_key.segment_idx, self.active_tf_val) >= quantized_max {
                return true;
            }
        }
        self.cache
            .segments
            .get(&right_key)
            .map(|s| s.is_empty)
            .unwrap_or(false)
    }

    pub fn in_drilldown(&self) -> bool {
        !matches!(self.context, CandleContext::Normal)
    }

    pub fn drill_stack(&self) -> &[DrillDownEntry] {
        &self.drill_stack
    }

    pub fn forming_candle(&self) -> Option<&Candle> {
        self.forming_candle.as_ref()
    }

    pub fn set_forming_candle(&mut self, candle: Option<Candle>) {
        self.forming_candle = candle;
    }

    /// Enter DrillDown: push current state, switch to finer TF, fetch range.
    pub fn drill_down(&mut self, range_start_ms: i64, range_end_ms: i64, next_tf: u32) {
        self.drill_stack.push(DrillDownEntry {
            interval_secs: self.active_tf_val,
            anchor_ms: range_start_ms,
            range_start_ms,
            range_end_ms,
        });
        self.active_tf_val = next_tf;
        self.context = CandleContext::DrillDown {
            range_start_ms,
            range_end_ms,
        };
        self.bump_gen();
        self.drill_candles.clear();
        self.drill_view_cache = Arc::new(vec![]);

        let ticker = self.ticker.clone();
        let interval = next_tf;
        let gen = self.gen;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            let range_duration_ms = range_end_ms - range_start_ms;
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
                            .map(|t| {
                                let ms = t.timestamp_millis();
                                ms >= range_start_ms && ms < range_end_ms
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                let _ = tx.send(LodMsg::DrillLoaded { candles, gen });
            }
        });
    }

    /// Pop one drill level; re-enable LOD in Normal mode.
    pub fn drill_back(&mut self) {
        if let Some(entry) = self.drill_stack.pop() {
            self.active_tf_val = entry.interval_secs;
            self.context = CandleContext::Normal;
            self.bump_gen();
            self.drill_candles.clear();
            self.drill_view_cache = Arc::new(vec![]);
            self.view_dirty = true;
        }
    }

    /// Jump to a specific breadcrumb level (0-based into drill_stack).
    pub fn drill_to_level(&mut self, target_level: usize) {
        if target_level < self.drill_stack.len() {
            let entry = self.drill_stack[target_level].clone();
            self.drill_stack.truncate(target_level);
            self.active_tf_val = entry.interval_secs;
            self.context = CandleContext::Normal;
            self.bump_gen();
            self.drill_candles.clear();
            self.drill_view_cache = Arc::new(vec![]);
            self.view_dirty = true;
        }
    }

    /// Refresh last N candles for live data. Does not bump gen.
    pub fn refresh_recent(&mut self, anchor_ms: i64, count: u32) {
        if anchor_ms == 0 {
            return;
        }
        let ticker = self.ticker.clone();
        let interval = self.active_tf_val;
        let in_drill = self.in_drilldown();
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            if let Ok(resp) = client
                .get_candles_bin(&ticker, interval, anchor_ms, count, 0)
                .await
            {
                let candles: Vec<Candle> = resp
                    .candles
                    .iter()
                    .map(|r| candle_from_candle_row(r))
                    .collect();
                let _ = tx.send(LodMsg::TailRefreshed {
                    candles,
                    interval_secs: interval,
                    ticker,
                    in_drill,
                });
            }
        });
    }

    // ─── Private helpers ──────────────────────────────────────────────────────

    fn key(&self, segment_idx: i64) -> SegmentKey {
        SegmentKey {
            ticker: self.ticker.clone(),
            interval_secs: self.active_tf_val,
            segment_idx,
        }
    }

    fn bump_gen(&mut self) {
        self.gen += 1;
        self.pending.clear();
    }

    fn request_segment(&mut self, segment_idx: i64) {
        if self.pending.len() >= MAX_CONCURRENT_REQUESTS {
            return;
        }
        let key = self.key(segment_idx);
        if self.pending.contains(&key) || self.cache.segments.contains_key(&key) {
            return;
        }

        // LRU eviction if adding this segment would exceed limit
        while self.cache.total_candles + SEGMENT_SIZE > MAX_CACHE_CANDLES {
            let had_candidates = self
                .cache
                .segments
                .iter()
                .any(|(k, _)| !self.pending.contains(k));
            self.cache.evict_lru(&self.pending);
            if !had_candidates {
                return;
            } // pathological: entire cache in-flight
        }

        self.pending.insert(key.clone());
        let ticker = key.ticker.clone();
        let interval_secs = key.interval_secs;
        let seg_idx = key.segment_idx;
        let gen = self.gen;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            match client
                .get_candles_segment(&ticker, interval_secs, seg_idx)
                .await
            {
                Ok(resp) => {
                    let candles: Vec<Candle> = resp
                        .candles
                        .iter()
                        .map(|r| candle_from_candle_row(r))
                        .collect();
                    let _ = tx.send(LodMsg::SegmentLoaded { key, candles, gen });
                }
                Err(_) => {
                    // Treat error as empty — prevents repeated retries on the same frame
                    let _ = tx.send(LodMsg::SegmentLoaded {
                        key,
                        candles: vec![],
                        gen,
                    });
                }
            }
        });
    }

    fn issue_prefetch(&mut self) {
        if self.viewport_center_ms == 0 {
            return;
        }
        let center_seg = segment_idx_for_ms(self.viewport_center_ms, self.active_tf_val);
        let viewport_seg_count = (self.visible_count_hint / SEGMENT_SIZE).max(1) as i64 + 1;
        let half_segs = viewport_seg_count + 1;
        for seg_idx in (center_seg - half_segs)..=(center_seg + half_segs) {
            if self.pending.len() >= MAX_CONCURRENT_REQUESTS {
                break;
            }
            let key = self.key(seg_idx);
            if self.pending.contains(&key) {
                continue;
            }
            if self.cache.segments.contains_key(&key) {
                continue;
            }
            self.request_segment(seg_idx);
        }

        // Boundary probing: probe past empty segments to discover data further left/right.
        // Required because empty segments are transparent in rebuild_view, but the center-based
        // range above may never reach segments outside center ± half_segs.
        let probe_depth = half_segs * 6; // max segments to probe past boundary

        // Left boundary probe: find leftmost segment of current view_cache, then probe further left
        let leftmost_seg_opt = self
            .view_cache
            .first()
            .and_then(|c| parse_time_to_utc(&c.time))
            .map(|t| segment_idx_for_ms(t.timestamp_millis(), self.active_tf_val));
        if let Some(leftmost_seg) = leftmost_seg_opt {
            let mut probe = leftmost_seg - 1;
            let probe_limit = leftmost_seg - probe_depth;
            while probe >= probe_limit {
                if self.pending.len() >= MAX_CONCURRENT_REQUESTS {
                    break;
                }
                let key = self.key(probe);
                if self.pending.contains(&key) {
                    break;
                } // in-flight, wait
                match self.cache.segments.get(&key) {
                    Some(seg) if seg.is_empty => {
                        // Empty gap: skip and probe further left
                        probe -= 1;
                    }
                    Some(_) => break, // non-empty data already loaded, no need to probe
                    None => {
                        self.request_segment(probe);
                        break;
                    }
                }
            }
        }

        // Right boundary probe (symmetric)
        let rightmost_seg_opt = self
            .view_cache
            .last()
            .and_then(|c| parse_time_to_utc(&c.time))
            .map(|t| segment_idx_for_ms(t.timestamp_millis(), self.active_tf_val));
        if let Some(rightmost_seg) = rightmost_seg_opt {
            let mut probe = rightmost_seg + 1;
            let probe_limit = rightmost_seg + probe_depth;
            while probe <= probe_limit {
                if self.pending.len() >= MAX_CONCURRENT_REQUESTS {
                    break;
                }
                let key = self.key(probe);
                if self.pending.contains(&key) {
                    break;
                }
                match self.cache.segments.get(&key) {
                    Some(seg) if seg.is_empty => {
                        probe += 1;
                    }
                    Some(_) => break,
                    None => {
                        self.request_segment(probe);
                        break;
                    }
                }
            }
        }
    }

    fn left_neighbor_key(&self) -> SegmentKey {
        let leftmost_seg = segment_idx_for_ms(
            self.view_cache
                .first()
                .and_then(|c| parse_time_to_utc(&c.time))
                .map(|t| t.timestamp_millis())
                .unwrap_or(self.viewport_center_ms),
            self.active_tf_val,
        );
        self.key(leftmost_seg - 1)
    }

    fn right_neighbor_key(&self) -> SegmentKey {
        let rightmost_seg = segment_idx_for_ms(
            self.view_cache
                .last()
                .and_then(|c| parse_time_to_utc(&c.time))
                .map(|t| t.timestamp_millis())
                .unwrap_or(self.viewport_center_ms),
            self.active_tf_val,
        );
        self.key(rightmost_seg + 1)
    }

    /// Assemble contiguous candle run around viewport_center_ms into view_cache.
    /// Only called in Normal mode, when view_dirty = true.
    fn rebuild_view(&mut self) {
        if self.viewport_center_ms == 0 {
            return;
        }
        let center_seg = segment_idx_for_ms(self.viewport_center_ms, self.active_tf_val);
        let center_key = self.key(center_seg);

        // Center segment must be loaded before assembly can proceed
        let center_state = if let Some(seg) = self.cache.segments.get(&center_key) {
            if seg.is_empty {
                CenterState::Empty
            } else {
                CenterState::Loaded
            }
        } else if self.pending.contains(&center_key) {
            CenterState::Pending
        } else {
            CenterState::Missing
        };

        match center_state {
            CenterState::Empty => {
                self.pending_rebuild_log_next = None;
                self.view_cache = Arc::new(vec![]);
                self.view_dirty = false;
                return;
            }
            CenterState::Pending => {
                let now = Instant::now();
                if self.pending_rebuild_log_next.map_or(true, |t| now >= t) {
                    self.pending_rebuild_log_next = Some(now + Duration::from_secs(2));
                }
                return;
            }
            CenterState::Missing => {
                self.request_segment(center_seg);
                return;
            }
            CenterState::Loaded => {
                self.pending_rebuild_log_next = None;
            }
        }

        let viewport_seg_count = (self.visible_count_hint / SEGMENT_SIZE).max(1) as i64 + 1;
        let half_segs = viewport_seg_count + 1;
        // Hard cap on total distance to avoid infinite loops through consecutive empty segments.
        let max_walk_dist = half_segs * 6;

        // Walk left from center.
        // Count only NON-EMPTY segments toward the half_segs soft limit.
        // Empty (is_empty) segments are transparent: skip over them to find real data.
        // Stop at Missing (not-yet-fetched) segments.
        let mut left_seg = center_seg;
        let mut non_empty_left = 0i64;
        loop {
            if center_seg - left_seg >= max_walk_dist {
                break;
            }
            if non_empty_left >= half_segs {
                break;
            }
            let prev = left_seg - 1;
            let prev_key = self.key(prev);
            match self.cache.segments.get(&prev_key) {
                Some(s) if !s.is_empty && !s.candles.is_empty() => {
                    left_seg = prev;
                    non_empty_left += 1;
                }
                Some(_) => {
                    // Empty segment: walk through it (counts as 0 data, still included in range)
                    left_seg = prev;
                }
                None => break, // Missing: stop, will be fetched by issue_prefetch
            }
        }

        // Walk right from center (same logic).
        let mut right_seg = center_seg;
        let mut non_empty_right = 0i64;
        loop {
            if right_seg - center_seg >= max_walk_dist {
                break;
            }
            if non_empty_right >= half_segs {
                break;
            }
            let next = right_seg + 1;
            let next_key = self.key(next);
            match self.cache.segments.get(&next_key) {
                Some(s) if !s.is_empty && !s.candles.is_empty() => {
                    right_seg = next;
                    non_empty_right += 1;
                }
                Some(_) => {
                    right_seg = next;
                }
                None => break,
            }
        }

        // Assemble contiguous run; touch LRU timestamps
        let capacity = (right_seg - left_seg + 1) as usize * SEGMENT_SIZE;
        let mut v: Vec<Candle> = Vec::with_capacity(capacity);
        for idx in left_seg..=right_seg {
            let key = self.key(idx);
            if let Some(seg) = self.cache.segments.get_mut(&key) {
                seg.last_accessed = Instant::now();
                v.extend_from_slice(&seg.candles);
            }
        }
        self.view_cache = Arc::new(v);
        self.view_dirty = false;
    }
}

// Helper enum to avoid double-borrow in rebuild_view
enum CenterState {
    Empty,
    Pending,
    Missing,
    Loaded,
}

// ─── Unit tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segment_idx_round_trips() {
        let tf = 60u32;
        let ts_ms = 1_700_000_000_000i64;
        let idx = segment_idx_for_ms(ts_ms, tf);
        let start = segment_start_ms(idx, tf);
        let end = segment_start_ms(idx + 1, tf);
        assert!(start <= ts_ms, "start={} ts={}", start, ts_ms);
        assert!(ts_ms < end, "ts={} end={}", ts_ms, end);
    }

    #[test]
    fn segment_size_is_500() {
        let tf = 60u32;
        let width = segment_start_ms(1, tf) - segment_start_ms(0, tf);
        let candles_per_seg = width / (tf as i64 * 1000);
        assert_eq!(candles_per_seg, SEGMENT_SIZE as i64);
    }

    #[test]
    fn lod_step_boundaries() {
        let base = 1u32;
        assert_eq!(raw_lod_step(base, 200), 1);
        assert_eq!(raw_lod_step(base, 201), 5);
        assert_eq!(raw_lod_step(base, 600), 5);
        assert_eq!(raw_lod_step(base, 601), 30);
    }

    #[test]
    fn lod_step_clamped_at_coarsest() {
        // base_tf = 3600 (coarsest) — always returns 3600 regardless of visible_count
        assert_eq!(raw_lod_step(3600, 0), 3600);
        assert_eq!(raw_lod_step(3600, 1000), 3600);
    }

    #[test]
    fn hysteresis_prevents_oscillation_at_boundary() {
        let base = 1u32;
        // At exactly 201, hysteresis prevents immediate coarsening: adjusted=201-20=181 ≤ 200 → stays at 1
        let tf1 = compute_lod_tf(base, 201, 1);
        assert_eq!(tf1, 1);
        // At 201 with current=5 (already coarse) — candidate==current → stays at 5
        let tf2 = compute_lod_tf(base, 201, 5);
        assert_eq!(tf2, 5);
        // At 221 with current=1 — adjusted=221-20=201 > 200 → coarsen to 5
        let tf3 = compute_lod_tf(base, 221, 1);
        assert_eq!(tf3, 5);
        // At 222 with current=1 — adjusted=202 > 200 → also coarsens to 5
        let tf4 = compute_lod_tf(base, 222, 1);
        assert_eq!(tf4, 5);
    }

    #[test]
    fn lru_cache_eviction() {
        let mut cache = LodCache::new();
        let pending = HashSet::new();
        // Insert many segments to exceed limit
        let ticker = "TEST".to_string();
        for i in 0..110 {
            let key = SegmentKey {
                ticker: ticker.clone(),
                interval_secs: 60,
                segment_idx: i,
            };
            let candles = vec![Default::default(); SEGMENT_SIZE];
            cache.insert(
                key,
                CachedSegment {
                    candles,
                    last_accessed: Instant::now(),
                    is_empty: false,
                },
            );
        }
        // total_candles should be 110 * 500 = 55_000 (over MAX_CACHE_CANDLES)
        assert!(cache.total_candles > MAX_CACHE_CANDLES);
        // After eviction, should lose one segment
        let before = cache.total_candles;
        cache.evict_lru(&pending);
        assert_eq!(cache.total_candles, before - SEGMENT_SIZE);
        assert_eq!(cache.segments.len(), 109);
    }
}
