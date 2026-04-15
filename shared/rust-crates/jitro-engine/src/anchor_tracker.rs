//! Multi-day liquidity anchors: walls + iceberg inference (spec 2026-03-29).
//! `AnchorTracker::step` wires `iceberg_step`, band merge, stream-time decay, and states.
//!
//! **Same `now_ms`:** [`BookSnapshot`](crate::book_detectors::BookSnapshot) must list bids **descending**
//! and asks **ascending** by price. [`crate::book_detectors::iceberg_step`] iterates levels in sorted
//! raw-tick order (bids high→low, asks low→high). Trades are applied in **slice order** after the
//! `time_ms <= now_ms` filter — for batched events at one timestamp, sort trades by
//! `(time_ms, price_raw, side, qty)` before calling [`AnchorTracker::step`] if feeds disagree on order.
//!
//! **Persistence (B2 pipeline, idempotency, API window caps):** documented in the
//! crate `README.md` (repository root of this crate).

use chrono::{DateTime, Utc};
use rust_decimal::prelude::FromPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::anchor_sizing::{apply_liquidity_anchor_sizing, SizingConfidenceParams};
use crate::book_detectors::{
    iceberg_step, BookSnapshot, IcebergConfig, IcebergOutput, IcebergState, TradeEvent,
};

/// Bump when snapshot/API fields change; keep in sync with backend and Lua docs.
pub const ANCHOR_SCHEMA_VERSION: u32 = 1;

/// L2 spot vs futures book (MOEX-style).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LiquidityInstrumentClass {
    SpotL2,
    FutL2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorSide {
    Bid,
    Ask,
    Ambiguous,
}

#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorState {
    Active,
    Decaying,
    Broken,
    Merged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizingConfidence {
    High,
    Medium,
    Low,
}

/// Kinds of “touch” between market state and the anchor price band.
///
/// **v1 canonical rule (decay, `last_touch`, refill gating in SP-03):** use only
/// [`Self::MidInBand`] — the quoted **mid** (or last trade mid) lies inside
/// `[price_center ± price_half_width_ticks]` (converted to price space). Variants
/// `BestBidInBand`, `BestAskInBand`, `LastTradeInBand` are reserved for future
/// alignment with Lua/docs and must not drive tracker logic in v1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnchorTouchKind {
    MidInBand,
    BestBidInBand,
    BestAskInBand,
    LastTradeInBand,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceCounts {
    pub wall_confirmations: u32,
    pub refill_cycles: u32,
    /// Reserved for v2 (price rejection away from level).
    pub price_rejection_count: u32,
}

/// One durable liquidity anchor (spec §5 + sizing §13).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiquidityAnchor {
    pub anchor_id: Uuid,
    pub ticker: String,
    pub instrument_class: LiquidityInstrumentClass,
    pub anchor_schema_version: u32,
    pub price_center: f64,
    pub price_half_width_ticks: u32,
    pub side: AnchorSide,
    pub first_seen_utc: DateTime<Utc>,
    pub last_touch_utc: DateTime<Utc>,
    pub score: f64,
    pub state: AnchorState,
    pub evidence_counts: EvidenceCounts,
    pub visible_qty_lots_at_center: u64,
    pub cum_visible_qty_lots_to_level: u64,
    pub iceberg_refilled_lots_est_min: u64,
    pub fillable_lots_cap: u64,
    pub sizing_confidence: SizingConfidence,
    /// When false, symmetric “short into ask anchor” fillable sizing must not be implied (spot).
    pub short_fillable_applicable: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AnchorTrackerConfig {
    /// `score *= exp(-decay_lambda_per_sec * dt_sec)` on absence of touch.
    pub decay_lambda_per_sec: f64,
    pub half_width_ticks: u32,
    /// Minimum visible book qty (same units as [`crate::BookSnapshot`](crate::BookSnapshot) levels).
    pub min_wall_qty: f64,
    pub min_refill_interval_ms: u64,
    pub max_active_anchors: usize,
    pub carry_across_sessions: bool,
    /// Below this score (after decay) → transition toward `Decaying` / retire (SP-03).
    pub decaying_score_threshold: f64,
    /// Consecutive slices without refill after aggressive trade-through → `Broken` (SP-03).
    pub broken_absence_slices: u32,
    /// Spread below this (bps) helps `SizingConfidence::High` (SP-04).
    pub spread_bps_high_confidence_max: f64,
    /// If true, hidden refill estimate may enter `fillable_lots_cap` (SP-04); default conservative false.
    pub sizing_include_hidden_estimate: bool,
    /// Mid–anchor distance above this (in whole ticks) forces `SizingConfidence::Low` (§13.3).
    pub sizing_far_from_mid_ticks: u32,
    /// When `carry_across_sessions` is false, a gap in `now_ms` larger than this clears anchors + iceberg state.
    pub session_gap_reset_ms: u64,
    /// Do not treat a missing L2 level as “gone” until this many consecutive slices (§12 holes).
    pub level_absence_confirm_slices: u32,
    /// Remove anchor from the active pool when score falls below this after decay.
    pub retire_score_threshold: f64,
    /// When true, a wall that is no longer visible because **mid moved away** (bid below mid, ask above mid)
    /// does not accumulate toward [`AnchorState::Broken`] from level absence alone — keeps latent «плита» in the pool.
    /// Futures default keeps the stricter legacy behaviour.
    pub off_book_wall_memory: bool,
}

impl Default for AnchorTrackerConfig {
    fn default() -> Self {
        Self::tier1()
    }
}

impl AnchorTrackerConfig {
    /// Large caps, liquid names: tighter band, stricter wall size, shorter anti-refill debounce.
    pub fn tier1() -> Self {
        Self {
            decay_lambda_per_sec: 0.018,
            half_width_ticks: 2,
            min_wall_qty: 8_000.0,
            min_refill_interval_ms: 120,
            max_active_anchors: 32,
            carry_across_sessions: false,
            decaying_score_threshold: 0.35,
            broken_absence_slices: 6,
            spread_bps_high_confidence_max: 12.0,
            sizing_include_hidden_estimate: false,
            sizing_far_from_mid_ticks: 48,
            session_gap_reset_ms: 12 * 3600 * 1000,
            level_absence_confirm_slices: 4,
            retire_score_threshold: 0.12,
            off_book_wall_memory: true,
        }
    }

    /// Mid / second tier: wider band, stronger refill debounce, faster decay under silence.
    pub fn tier2() -> Self {
        Self {
            decay_lambda_per_sec: 0.028,
            half_width_ticks: 5,
            min_wall_qty: 2_200.0,
            min_refill_interval_ms: 550,
            max_active_anchors: 48,
            carry_across_sessions: false,
            decaying_score_threshold: 0.42,
            broken_absence_slices: 5,
            spread_bps_high_confidence_max: 18.0,
            sizing_include_hidden_estimate: false,
            sizing_far_from_mid_ticks: 72,
            session_gap_reset_ms: 12 * 3600 * 1000,
            level_absence_confirm_slices: 5,
            retire_score_threshold: 0.14,
            off_book_wall_memory: true,
        }
    }

    /// Derivatives: tick-tight band, smaller absolute qty threshold, fewer concurrent anchors.
    pub fn futures() -> Self {
        Self {
            decay_lambda_per_sec: 0.022,
            half_width_ticks: 1,
            min_wall_qty: 180.0,
            min_refill_interval_ms: 220,
            max_active_anchors: 24,
            carry_across_sessions: false,
            decaying_score_threshold: 0.38,
            broken_absence_slices: 7,
            spread_bps_high_confidence_max: 8.0,
            sizing_include_hidden_estimate: false,
            sizing_far_from_mid_ticks: 36,
            session_gap_reset_ms: 10 * 3600 * 1000,
            level_absence_confirm_slices: 3,
            retire_score_threshold: 0.11,
            off_book_wall_memory: false,
        }
    }
}

/// True iff two observation prices (same tick grid) could belong to one anchor of half-width `w` ticks.
///
/// Equivalent to: ∃ center C such that |a−C|≤w and |b−C|≤w  ⇔  |a−b| ≤ 2w.
#[inline]
pub fn observations_merge_same_anchor(
    obs_a_ticks: i64,
    obs_b_ticks: i64,
    half_width_ticks: i32,
) -> bool {
    if half_width_ticks < 0 {
        return false;
    }
    let w2 = (half_width_ticks as i64).saturating_mul(2);
    (obs_a_ticks - obs_b_ticks).abs() <= w2
}

/// Replay-stable id: same `(ticker, side, price_raw)` yields the same UUID on every run.
pub fn stable_anchor_id(ticker: &str, side: AnchorSide, price_raw: i64) -> Uuid {
    const FNV_OFFSET: u128 = 14695981039346656037;
    const FNV_PRIME: u128 = 1099511628211;
    let mut h = FNV_OFFSET;
    for &b in ticker.as_bytes() {
        h ^= b as u128;
        h = h.wrapping_mul(FNV_PRIME);
    }
    let side_byte = match side {
        AnchorSide::Bid => 1u8,
        AnchorSide::Ask => 2,
        AnchorSide::Ambiguous => 3,
    };
    h ^= side_byte as u128;
    h = h.wrapping_mul(FNV_PRIME);
    h ^= price_raw as u128;
    h = h.wrapping_mul(FNV_PRIME);
    Uuid::from_u128(h)
}

/// Golden-style fingerprint over `(anchor_id, center_ticks, score×1000, state)`; order-independent.
pub fn liquidity_anchors_determinism_digest(anchors: &[LiquidityAnchor]) -> u128 {
    let mut rows: Vec<(u128, i64, i64, u8)> = anchors
        .iter()
        .map(|a| {
            let st = match a.state {
                AnchorState::Active => 0u8,
                AnchorState::Decaying => 1,
                AnchorState::Broken => 2,
                AnchorState::Merged => 3,
            };
            (
                a.anchor_id.as_u128(),
                (a.price_center * 10_000_000.0).round() as i64,
                (a.score * 1000.0).round() as i64,
                st,
            )
        })
        .collect();
    rows.sort();
    let mut h: u128 = 14695981039346656037;
    for (id, ct, sb, st) in rows {
        h ^= id;
        h = h.wrapping_mul(1099511628211);
        h ^= (ct as u128) ^ ((sb as u128) << 32) ^ ((st as u128) << 48);
        h = h.wrapping_mul(1099511628211);
    }
    h
}

/// Top-K якорей в JSON/Lua-снапшоте (внутренний пул ограничен `max_active_anchors`).
pub const SNAPSHOT_LIQUIDITY_ANCHORS_TOP_K: usize = 24;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub struct LiquidityAnchorSnapshotRow {
    pub anchor_id: String,
    pub center: f64,
    pub price_half_width_ticks: u32,
    pub side: AnchorSide,
    pub score: f64,
    pub state: AnchorState,
    pub distance_to_mid_ticks: i64,
    pub visible_qty_lots_at_center: u64,
    pub cum_visible_qty_lots_to_level: u64,
    pub iceberg_refilled_lots_est_min: u64,
    pub fillable_lots_cap: u64,
    pub sizing_confidence: SizingConfidence,
    pub short_fillable_applicable: bool,
    pub first_seen_ms: i64,
    pub last_touch_ms: i64,
}

impl LiquidityAnchorSnapshotRow {
    pub fn from_anchor(a: &LiquidityAnchor, mid_price: f64, tick_size: f64) -> Self {
        let tick = tick_size.max(1e-12);
        let distance_to_mid_ticks = ((a.price_center - mid_price).abs() / tick).round() as i64;
        Self {
            anchor_id: a.anchor_id.to_string(),
            center: a.price_center,
            price_half_width_ticks: a.price_half_width_ticks,
            side: a.side,
            score: a.score,
            state: a.state,
            distance_to_mid_ticks,
            visible_qty_lots_at_center: a.visible_qty_lots_at_center,
            cum_visible_qty_lots_to_level: a.cum_visible_qty_lots_to_level,
            iceberg_refilled_lots_est_min: a.iceberg_refilled_lots_est_min,
            fillable_lots_cap: a.fillable_lots_cap,
            sizing_confidence: a.sizing_confidence,
            short_fillable_applicable: a.short_fillable_applicable,
            first_seen_ms: a.first_seen_utc.timestamp_millis(),
            last_touch_ms: a.last_touch_utc.timestamp_millis(),
        }
    }
}

/// Optional quality flags from `spoofing_step` / kernel (spec §12). When absent, spoof/dirty are not assumed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BookQualityFlags {
    pub is_dirty_book: bool,
    pub spoofed_bid: bool,
    pub spoofed_ask: bool,
    pub best_bid_spoofed: bool,
    pub best_ask_spoofed: bool,
}

#[inline]
fn price_to_raw(price: f64) -> i64 {
    (price * 10_000_000.0).round() as i64
}

#[inline]
fn stream_time_utc(now_ms: u64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(now_ms as i64)
        .unwrap_or_else(|| DateTime::from_timestamp(0, 0).expect("epoch"))
}

#[inline]
fn mid_from_book(book: &BookSnapshot) -> Option<f64> {
    match (book.bids.first(), book.asks.first()) {
        (Some((bb, _)), Some((ba, _))) => Some((bb + ba) / 2.0),
        _ => None,
    }
}

#[inline]
fn spread_bps(book: &BookSnapshot) -> Option<f64> {
    match (book.bids.first(), book.asks.first()) {
        (Some((bb, _)), Some((ba, _))) => {
            let mid = (bb + ba) / 2.0;
            if mid.abs() < 1e-15 {
                return None;
            }
            Some((ba - bb) / mid * 10_000.0)
        }
        _ => None,
    }
}

fn avg_book_depth(book: &BookSnapshot) -> f64 {
    let n = book.bids.len() + book.asks.len();
    if n == 0 {
        return 0.0;
    }
    let sum: f64 = book.bids.iter().map(|(_, q)| q).sum::<f64>()
        + book.asks.iter().map(|(_, q)| q).sum::<f64>();
    sum / n as f64
}

fn qty_on_side(book: &BookSnapshot, side: AnchorSide, price: f64) -> f64 {
    let pr = price_to_raw(price);
    let levels = match side {
        AnchorSide::Bid => &book.bids,
        AnchorSide::Ask => &book.asks,
        AnchorSide::Ambiguous => return 0.0,
    };
    levels
        .iter()
        .find(|(p, _)| price_to_raw(*p) == pr)
        .map(|(_, q)| *q)
        .unwrap_or(0.0)
}

#[inline]
fn half_width_price(ticks: u32, tick_size: f64) -> f64 {
    ticks as f64 * tick_size
}

/// v1 canonical touch: mid inside `[center ± half_width]` in price space (see [`AnchorTouchKind::MidInBand`]).
fn mid_touches_anchor(mid: f64, center: f64, half_width_ticks: u32, tick_size: f64) -> bool {
    let half = half_width_price(half_width_ticks, tick_size);
    (mid - center).abs() <= half
}

fn short_fillable_for_side(class: LiquidityInstrumentClass, side: AnchorSide) -> bool {
    match class {
        LiquidityInstrumentClass::SpotL2 => side != AnchorSide::Ask,
        LiquidityInstrumentClass::FutL2 => true,
    }
}

struct AnchorSlot {
    inner: LiquidityAnchor,
    /// Consecutive slices without the level on the book (L2 hole / pull).
    level_absence_slices: u32,
    /// Consecutive slices qualifying for “broken out” without refill (after absence confirmed).
    broken_run_slices: u32,
    last_refill_confirm_ms: u64,
}

impl AnchorSlot {
    fn new(
        ticker: &str,
        class: LiquidityInstrumentClass,
        side: AnchorSide,
        price_center: f64,
        half_width_ticks: u32,
        now_ms: u64,
        lot_size: f64,
    ) -> Self {
        let ts = stream_time_utc(now_ms);
        let visible = qty_on_side(&BookSnapshot::default(), side, price_center);
        let lots = (visible / lot_size.max(1e-12)).max(0.0) as u64;
        Self {
            inner: LiquidityAnchor {
                anchor_id: stable_anchor_id(ticker, side, price_to_raw(price_center)),
                ticker: ticker.to_string(),
                instrument_class: class,
                anchor_schema_version: ANCHOR_SCHEMA_VERSION,
                price_center,
                price_half_width_ticks: half_width_ticks,
                side,
                first_seen_utc: ts,
                last_touch_utc: ts,
                score: 0.42,
                state: AnchorState::Active,
                evidence_counts: EvidenceCounts::default(),
                visible_qty_lots_at_center: lots,
                cum_visible_qty_lots_to_level: 0,
                iceberg_refilled_lots_est_min: 0,
                fillable_lots_cap: lots,
                sizing_confidence: SizingConfidence::Medium,
                short_fillable_applicable: short_fillable_for_side(class, side),
            },
            level_absence_slices: 0,
            broken_run_slices: 0,
            last_refill_confirm_ms: 0,
        }
    }
}

/// Per-instrument anchor pool: calls `iceberg_step`, merges bands, applies stream-time decay and caps.
pub struct AnchorTracker {
    config: AnchorTrackerConfig,
    iceberg_config: IcebergConfig,
    iceberg_state: IcebergState,
    ticker: String,
    instrument_class: LiquidityInstrumentClass,
    anchors: Vec<AnchorSlot>,
    last_event_ms: Option<u64>,
    prev_large_wall_bid_persistence: u32,
    prev_large_wall_ask_persistence: u32,
}

impl AnchorTracker {
    pub fn new(
        ticker: String,
        instrument_class: LiquidityInstrumentClass,
        config: AnchorTrackerConfig,
        iceberg_config: IcebergConfig,
    ) -> Self {
        Self {
            config,
            iceberg_config,
            iceberg_state: IcebergState::default(),
            ticker,
            instrument_class,
            anchors: Vec::new(),
            last_event_ms: None,
            prev_large_wall_bid_persistence: 0,
            prev_large_wall_ask_persistence: 0,
        }
    }

    pub fn config(&self) -> &AnchorTrackerConfig {
        &self.config
    }

    pub fn anchors(&self) -> impl Iterator<Item = &LiquidityAnchor> {
        self.anchors.iter().map(|s| &s.inner)
    }

    pub fn clear_all(&mut self) {
        self.anchors.clear();
        self.iceberg_state = IcebergState::default();
        self.prev_large_wall_bid_persistence = 0;
        self.prev_large_wall_ask_persistence = 0;
        self.last_event_ms = None;
    }

    /// Сброс при смене тикера / лота / шага цены; подставляет новые профили конфигов.
    pub fn rebind_instrument(
        &mut self,
        ticker: String,
        instrument_class: LiquidityInstrumentClass,
        config: AnchorTrackerConfig,
        iceberg_config: IcebergConfig,
    ) {
        self.clear_all();
        self.ticker = ticker;
        self.instrument_class = instrument_class;
        self.config = config;
        self.iceberg_config = iceberg_config;
    }

    fn reset_session_gap(&mut self) {
        self.clear_all();
    }

    /// Advance one event: book + trades, **`now_ms` from the market data stream** (replay/live), not `Instant::now()`.
    ///
    /// Inputs: normalized L2 book, trades with `time_ms` in the same clock as `now_ms`, `tick_size` / `lot_size` for the
    /// symbol, optional `BookQualityFlags` from `spoofing_step`. Causality: only trades with `time_ms <= now_ms` feed
    /// `iceberg_step`. Incomplete book (missing bid or ask): no new anchors and no score increases; decay still runs.
    pub fn step(
        &mut self,
        book: &BookSnapshot,
        trades: &[TradeEvent],
        now_ms: u64,
        tick_size: f64,
        lot_size: f64,
        quality: Option<&BookQualityFlags>,
    ) -> IcebergOutput {
        let tick_size = tick_size.max(1e-12);
        let lot_size = lot_size.max(1e-12);

        if !self.config.carry_across_sessions {
            if let Some(prev) = self.last_event_ms {
                if now_ms.saturating_sub(prev) > self.config.session_gap_reset_ms {
                    self.reset_session_gap();
                }
            }
        }

        let dt_sec = match self.last_event_ms {
            Some(prev) if now_ms >= prev => (now_ms - prev) as f64 / 1000.0,
            _ => 0.0,
        };

        let ts = stream_time_utc(now_ms);
        let mid = mid_from_book(book);
        let spread = spread_bps(book);
        let book_complete = !book.bids.is_empty() && !book.asks.is_empty();

        self.apply_stream_decay(dt_sec, mid, tick_size, book_complete);

        let filtered_trades: Vec<TradeEvent> = trades
            .iter()
            .filter(|t| t.time_ms <= now_ms)
            .cloned()
            .collect();

        let avg_depth = avg_book_depth(book);
        let out = iceberg_step(
            &mut self.iceberg_state,
            book,
            &filtered_trades,
            now_ms,
            avg_depth,
            &self.iceberg_config,
        );

        let block_evidence = !book_complete;
        let q_flags = quality.copied().unwrap_or_default();
        let block_bid_score =
            q_flags.is_dirty_book || q_flags.spoofed_bid || q_flags.best_bid_spoofed;
        let block_ask_score =
            q_flags.is_dirty_book || q_flags.spoofed_ask || q_flags.best_ask_spoofed;

        if !block_evidence {
            if out.large_wall_bid > 0.0 {
                let q_b = qty_on_side(book, AnchorSide::Bid, out.large_wall_bid);
                if q_b >= self.config.min_wall_qty {
                    self.ingest_wall(
                        AnchorSide::Bid,
                        out.large_wall_bid,
                        q_b,
                        out.large_wall_bid_persistence,
                        now_ms,
                        tick_size,
                        lot_size,
                        !block_bid_score,
                        out.iceberg_refill_rate,
                    );
                }
            }
            if out.large_wall_ask > 0.0 {
                let q_a = qty_on_side(book, AnchorSide::Ask, out.large_wall_ask);
                if q_a >= self.config.min_wall_qty {
                    self.ingest_wall(
                        AnchorSide::Ask,
                        out.large_wall_ask,
                        q_a,
                        out.large_wall_ask_persistence,
                        now_ms,
                        tick_size,
                        lot_size,
                        !block_ask_score,
                        out.iceberg_refill_rate,
                    );
                }
            }
        }

        self.update_level_absence_and_broken(book, mid, tick_size, lot_size, ts);
        self.apply_mid_touch_and_decay_state(ts, mid, tick_size, book_complete);
        self.refresh_sizing(
            book,
            spread,
            &q_flags,
            book_complete,
            tick_size,
            lot_size,
            mid,
        );
        self.retire_low_scores();
        self.enforce_max_anchors();

        self.prev_large_wall_bid_persistence = out.large_wall_bid_persistence;
        self.prev_large_wall_ask_persistence = out.large_wall_ask_persistence;
        self.last_event_ms = Some(now_ms);

        out
    }

    /// Тот же `now_ms`, что у метрик; `IcebergOutput` и `IcebergState` из kernel после `detect_icebergs` (без второго `iceberg_step`).
    pub fn step_with_kernel_iceberg(
        &mut self,
        book: &BookSnapshot,
        now_ms: u64,
        iceberg_out: &IcebergOutput,
        iceberg_state: &IcebergState,
        tick_size: f64,
        lot_size: f64,
        quality: Option<&BookQualityFlags>,
    ) {
        let tick_size = tick_size.max(1e-12);
        let lot_size = lot_size.max(1e-12);

        if !self.config.carry_across_sessions {
            if let Some(prev) = self.last_event_ms {
                if now_ms.saturating_sub(prev) > self.config.session_gap_reset_ms {
                    self.reset_session_gap();
                }
            }
        }

        let dt_sec = match self.last_event_ms {
            Some(prev) if now_ms >= prev => (now_ms - prev) as f64 / 1000.0,
            _ => 0.0,
        };

        let ts = stream_time_utc(now_ms);
        let mid = mid_from_book(book);
        let spread = spread_bps(book);
        let book_complete = !book.bids.is_empty() && !book.asks.is_empty();

        self.apply_stream_decay(dt_sec, mid, tick_size, book_complete);

        let block_evidence = !book_complete;
        let q_flags = quality.copied().unwrap_or_default();
        let block_bid_score =
            q_flags.is_dirty_book || q_flags.spoofed_bid || q_flags.best_bid_spoofed;
        let block_ask_score =
            q_flags.is_dirty_book || q_flags.spoofed_ask || q_flags.best_ask_spoofed;

        if !block_evidence {
            if iceberg_out.large_wall_bid > 0.0 {
                let q_b = qty_on_side(book, AnchorSide::Bid, iceberg_out.large_wall_bid);
                if q_b >= self.config.min_wall_qty {
                    self.ingest_wall(
                        AnchorSide::Bid,
                        iceberg_out.large_wall_bid,
                        q_b,
                        iceberg_out.large_wall_bid_persistence,
                        now_ms,
                        tick_size,
                        lot_size,
                        !block_bid_score,
                        iceberg_out.iceberg_refill_rate,
                    );
                }
            }
            if iceberg_out.large_wall_ask > 0.0 {
                let q_a = qty_on_side(book, AnchorSide::Ask, iceberg_out.large_wall_ask);
                if q_a >= self.config.min_wall_qty {
                    self.ingest_wall(
                        AnchorSide::Ask,
                        iceberg_out.large_wall_ask,
                        q_a,
                        iceberg_out.large_wall_ask_persistence,
                        now_ms,
                        tick_size,
                        lot_size,
                        !block_ask_score,
                        iceberg_out.iceberg_refill_rate,
                    );
                }
            }
        }

        self.update_level_absence_and_broken(book, mid, tick_size, lot_size, ts);
        self.apply_mid_touch_and_decay_state(ts, mid, tick_size, book_complete);
        self.refresh_sizing_with_iceberg_state(
            book,
            spread,
            &q_flags,
            book_complete,
            tick_size,
            lot_size,
            mid,
            iceberg_state,
        );
        self.retire_low_scores();
        self.enforce_max_anchors();

        self.prev_large_wall_bid_persistence = iceberg_out.large_wall_bid_persistence;
        self.prev_large_wall_ask_persistence = iceberg_out.large_wall_ask_persistence;
        self.last_event_ms = Some(now_ms);
    }

    pub fn top_k_snapshot_rows(
        &self,
        k: usize,
        mid_price: f64,
        tick_size: f64,
    ) -> Vec<LiquidityAnchorSnapshotRow> {
        let mut ordered: Vec<&LiquidityAnchor> = self.anchors.iter().map(|s| &s.inner).collect();
        ordered.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        ordered
            .into_iter()
            .take(k)
            .map(|a| LiquidityAnchorSnapshotRow::from_anchor(a, mid_price, tick_size))
            .collect()
    }

    /// Exponential decay for anchors **without** a v1 mid touch this slice (spec §6.2).
    fn apply_stream_decay(
        &mut self,
        dt_sec: f64,
        mid: Option<f64>,
        tick_size: f64,
        book_complete: bool,
    ) {
        let lam = self.config.decay_lambda_per_sec;
        for slot in &mut self.anchors {
            let touched = match (mid, book_complete) {
                (Some(m), true) => mid_touches_anchor(
                    m,
                    slot.inner.price_center,
                    slot.inner.price_half_width_ticks,
                    tick_size,
                ),
                _ => false,
            };
            if !touched && dt_sec > 0.0 && lam > 0.0 {
                slot.inner.score *= (-lam * dt_sec).exp();
            }
        }
    }

    fn apply_mid_touch_and_decay_state(
        &mut self,
        ts: DateTime<Utc>,
        mid: Option<f64>,
        tick_size: f64,
        book_complete: bool,
    ) {
        let mut touched = vec![false; self.anchors.len()];
        if let (Some(m), true) = (mid, book_complete) {
            for (i, slot) in self.anchors.iter_mut().enumerate() {
                if mid_touches_anchor(
                    m,
                    slot.inner.price_center,
                    slot.inner.price_half_width_ticks,
                    tick_size,
                ) {
                    touched[i] = true;
                    slot.inner.last_touch_utc = ts;
                    if slot.inner.state == AnchorState::Decaying {
                        slot.inner.state = AnchorState::Active;
                    }
                }
            }
        }
        for (i, slot) in self.anchors.iter_mut().enumerate() {
            if matches!(slot.inner.state, AnchorState::Broken | AnchorState::Merged) {
                continue;
            }
            if !touched[i] && slot.inner.score < self.config.decaying_score_threshold {
                slot.inner.state = AnchorState::Decaying;
            }
        }
    }

    /// §13 sizing using this tracker’s `iceberg_state` (after [`Self::step`]’s `iceberg_step`).
    fn refresh_sizing(
        &mut self,
        book: &BookSnapshot,
        spread_bps: Option<f64>,
        q: &BookQualityFlags,
        book_complete: bool,
        tick_size: f64,
        lot_size: f64,
        mid: Option<f64>,
    ) {
        let ice = &self.iceberg_state;
        Self::apply_sizing_to_anchors(
            &mut self.anchors,
            &self.config,
            book,
            Some(ice),
            spread_bps,
            q,
            book_complete,
            tick_size,
            lot_size,
            mid,
        );
    }

    /// §13 sizing with an external `IcebergState` ([`Self::step_with_kernel_iceberg`]).
    fn refresh_sizing_with_iceberg_state(
        &mut self,
        book: &BookSnapshot,
        spread_bps: Option<f64>,
        q: &BookQualityFlags,
        book_complete: bool,
        tick_size: f64,
        lot_size: f64,
        mid: Option<f64>,
        iceberg_state: &IcebergState,
    ) {
        Self::apply_sizing_to_anchors(
            &mut self.anchors,
            &self.config,
            book,
            Some(iceberg_state),
            spread_bps,
            q,
            book_complete,
            tick_size,
            lot_size,
            mid,
        );
    }

    fn apply_sizing_to_anchors(
        anchors: &mut [AnchorSlot],
        config: &AnchorTrackerConfig,
        book: &BookSnapshot,
        iceberg_state: Option<&IcebergState>,
        spread_bps: Option<f64>,
        q: &BookQualityFlags,
        book_complete: bool,
        tick_size: f64,
        lot_size: f64,
        mid: Option<f64>,
    ) {
        let spread_val = spread_bps.unwrap_or(config.spread_bps_high_confidence_max * 2.0);
        let mid_dec = Decimal::from_f64(mid.unwrap_or(0.0)).unwrap_or(Decimal::ZERO);
        let units_dec = Decimal::from_f64(lot_size).unwrap_or(Decimal::ONE);

        for slot in anchors.iter_mut() {
            let spoof_on_path = match slot.inner.side {
                AnchorSide::Bid => q.spoofed_bid || q.best_bid_spoofed,
                AnchorSide::Ask => q.spoofed_ask || q.best_ask_spoofed,
                AnchorSide::Ambiguous => q.spoofed_bid || q.spoofed_ask,
            };
            let far_from_mid = mid
                .map(|m| {
                    let d = ((slot.inner.price_center - m) / tick_size).abs();
                    d > config.sizing_far_from_mid_ticks as f64
                })
                .unwrap_or(true);

            let conf = SizingConfidenceParams {
                is_dirty_book: q.is_dirty_book,
                spoofed_on_path: spoof_on_path,
                anchor_state: slot.inner.state,
                spread_bps: spread_val,
                spread_bps_high_max: config.spread_bps_high_confidence_max,
                sizing_include_hidden_estimate: config.sizing_include_hidden_estimate,
                data_gap: false,
                far_from_mid,
                auction_or_incomplete_book: !book_complete,
            };

            apply_liquidity_anchor_sizing(
                &mut slot.inner,
                book,
                iceberg_state,
                config,
                tick_size,
                lot_size,
                None,
                None,
                mid_dec,
                units_dec,
                conf,
            );
        }
    }

    fn ingest_wall(
        &mut self,
        side: AnchorSide,
        wall_price: f64,
        qty: f64,
        persistence: u32,
        now_ms: u64,
        tick_size: f64,
        lot_size: f64,
        allow_score: bool,
        refill_rate: f64,
    ) {
        let wall_ticks = (wall_price / tick_size).round() as i64;
        let half = self.config.half_width_ticks as i32;
        let idx = self.anchors.iter().position(|s| {
            s.inner.side == side
                && observations_merge_same_anchor(
                    wall_ticks,
                    (s.inner.price_center / tick_size).round() as i64,
                    half,
                )
        });

        let lots = (qty / lot_size).max(0.0) as u64;

        if let Some(i) = idx {
            let slot = &mut self.anchors[i];
            slot.inner.price_center = wall_price;
            slot.inner.visible_qty_lots_at_center = lots;
            slot.inner.fillable_lots_cap = lots;
            slot.level_absence_slices = 0;
            slot.broken_run_slices = 0;
            if allow_score {
                slot.inner.evidence_counts.wall_confirmations = slot
                    .inner
                    .evidence_counts
                    .wall_confirmations
                    .saturating_add(1);
                slot.inner.score = (slot.inner.score + 0.07).min(1.0);
            }
            let prev_p = match side {
                AnchorSide::Bid => self.prev_large_wall_bid_persistence,
                AnchorSide::Ask => self.prev_large_wall_ask_persistence,
                _ => 0,
            };
            if allow_score
                && persistence > prev_p
                && now_ms.saturating_sub(slot.last_refill_confirm_ms)
                    >= self.config.min_refill_interval_ms
                && refill_rate > 1e-6
            {
                slot.inner.evidence_counts.refill_cycles =
                    slot.inner.evidence_counts.refill_cycles.saturating_add(1);
                slot.last_refill_confirm_ms = now_ms;
                slot.inner.score = (slot.inner.score + 0.04).min(1.0);
            }
        } else {
            let mut slot = AnchorSlot::new(
                &self.ticker,
                self.instrument_class,
                side,
                wall_price,
                self.config.half_width_ticks,
                now_ms,
                lot_size,
            );
            slot.inner.visible_qty_lots_at_center = lots;
            slot.inner.fillable_lots_cap = lots;
            if allow_score {
                slot.inner.evidence_counts.wall_confirmations = 1;
            } else {
                slot.inner.score = 0.25;
            }
            self.anchors.push(slot);
        }
    }

    fn update_level_absence_and_broken(
        &mut self,
        book: &BookSnapshot,
        mid: Option<f64>,
        tick_size: f64,
        lot_size: f64,
        ts: DateTime<Utc>,
    ) {
        let min_q = self.config.min_wall_qty;
        let confirm = self.config.level_absence_confirm_slices;
        let half_px = |ticks: u32| half_width_price(ticks, tick_size);

        for slot in &mut self.anchors {
            if slot.inner.side == AnchorSide::Ambiguous {
                continue;
            }
            let q = qty_on_side(book, slot.inner.side, slot.inner.price_center);
            if q < min_q {
                slot.level_absence_slices = slot.level_absence_slices.saturating_add(1);
            } else {
                slot.level_absence_slices = 0;
                slot.broken_run_slices = 0;
            }

            let level_gone = slot.level_absence_slices >= confirm;
            if let Some(mid) = mid {
                let c = slot.inner.price_center;
                let w = half_px(slot.inner.price_half_width_ticks);
                let broke = match slot.inner.side {
                    AnchorSide::Bid => mid > c + w,
                    AnchorSide::Ask => mid < c - w,
                    AnchorSide::Ambiguous => false,
                };
                if level_gone && broke {
                    if self.config.off_book_wall_memory {
                        // Mid ушёл от уровня; отсутствие строки в L2 не трактуем как «пробой» плиты.
                        slot.broken_run_slices = 0;
                    } else {
                        slot.broken_run_slices = slot.broken_run_slices.saturating_add(1);
                    }
                } else if !level_gone
                    || mid_touches_anchor(mid, c, slot.inner.price_half_width_ticks, tick_size)
                {
                    slot.broken_run_slices = 0;
                }
            }

            if slot.broken_run_slices >= self.config.broken_absence_slices
                && matches!(
                    slot.inner.state,
                    AnchorState::Active | AnchorState::Decaying
                )
            {
                slot.inner.state = AnchorState::Broken;
                slot.inner.last_touch_utc = ts;
            }

            let q = qty_on_side(book, slot.inner.side, slot.inner.price_center);
            let lots = (q / lot_size).max(0.0) as u64;
            slot.inner.visible_qty_lots_at_center = lots;
            slot.inner.fillable_lots_cap = lots;
        }
    }

    fn retire_low_scores(&mut self) {
        let thr = self.config.retire_score_threshold;
        self.anchors
            .retain(|s| s.inner.score >= thr || s.inner.state == AnchorState::Broken);
    }

    fn enforce_max_anchors(&mut self) {
        while self.anchors.len() > self.config.max_active_anchors {
            let remove = self
                .anchors
                .iter()
                .enumerate()
                .filter(|(_, s)| s.inner.state != AnchorState::Merged)
                .min_by(|(_, a), (_, b)| {
                    a.inner.score.total_cmp(&b.inner.score).then_with(|| {
                        a.inner
                            .anchor_id
                            .as_u128()
                            .cmp(&b.inner.anchor_id.as_u128())
                    })
                })
                .map(|(i, _)| i);
            if let Some(i) = remove {
                self.anchors.remove(i);
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_same_anchor_within_double_half_width() {
        let w = 3;
        assert!(observations_merge_same_anchor(100, 103, w));
        assert!(observations_merge_same_anchor(100, 106, w));
        assert!(!observations_merge_same_anchor(100, 107, w));
    }

    #[test]
    fn tier_presets_differ() {
        let a = AnchorTrackerConfig::tier1();
        let b = AnchorTrackerConfig::tier2();
        let f = AnchorTrackerConfig::futures();
        assert_ne!(a.half_width_ticks, b.half_width_ticks);
        assert_ne!(a.min_wall_qty, b.min_wall_qty);
        assert_ne!(f.half_width_ticks, a.half_width_ticks);
        assert_ne!(f.min_wall_qty, a.min_wall_qty);
        assert!(a.off_book_wall_memory);
        assert!(!f.off_book_wall_memory);
    }

    /// Bid «плита» ниже mid после роста цены не переводится в `Broken`, если включена память off-book.
    #[test]
    fn off_book_wall_memory_keeps_bid_anchor_when_mid_rallies() {
        use crate::book_detectors::{IcebergOutput, IcebergState};

        let mut cfg = AnchorTrackerConfig::tier1();
        cfg.min_wall_qty = 100.0;
        cfg.off_book_wall_memory = true;
        cfg.broken_absence_slices = 3;
        cfg.level_absence_confirm_slices = 2;
        let mut tr = AnchorTracker::new(
            "TEST".into(),
            LiquidityInstrumentClass::SpotL2,
            cfg,
            IcebergConfig::default(),
        );
        let wall_price = 99.5_f64;
        let mut out = IcebergOutput::default();
        out.large_wall_bid = wall_price;
        out.iceberg_refill_rate = 0.01;
        let ice_state = IcebergState::default();
        let book1 = BookSnapshot {
            bids: vec![(100.0, 200.0), (wall_price, 10_000.0)],
            asks: vec![(100.06, 400.0)],
        };
        tr.step_with_kernel_iceberg(&book1, 1_000, &out, &ice_state, 0.01, 1.0, None);
        assert_eq!(tr.anchors().count(), 1);
        let book2 = BookSnapshot {
            bids: vec![(100.50, 200.0)],
            asks: vec![(100.60, 400.0)],
        };
        for i in 1..=12u64 {
            tr.step_with_kernel_iceberg(
                &book2,
                1_000 + i * 100,
                &IcebergOutput::default(),
                &ice_state,
                0.01,
                1.0,
                None,
            );
        }
        let a = tr.anchors().next().expect("anchor");
        assert_ne!(
            a.state,
            AnchorState::Broken,
            "off_book_wall_memory: anchor should stay Active/Decaying when quote moves away from the wall"
        );
    }

    /// Mid outside band + incomplete book slices → decay drives score down and `Decaying` (SP-03-B).
    #[test]
    fn tracker_decay_without_mid_touch_moves_to_decaying() {
        let mut cfg = AnchorTrackerConfig::futures();
        cfg.decay_lambda_per_sec = 1.2;
        cfg.half_width_ticks = 2;
        cfg.min_wall_qty = 80.0;
        cfg.decaying_score_threshold = 0.36;
        // Keep slot in pool while asserting decay (retire_low_scores would drop it if score < threshold).
        cfg.retire_score_threshold = -1.0;

        let mut tr = AnchorTracker::new(
            "TEST".into(),
            LiquidityInstrumentClass::FutL2,
            cfg,
            IcebergConfig::default(),
        );

        let book_full = BookSnapshot {
            bids: vec![(100.0, 400.0), (99.99, 10.0)],
            asks: vec![(100.06, 40.0)],
        };
        tr.step(&book_full, &[], 1_000, 0.01, 1.0, None);
        assert_eq!(tr.anchors().count(), 1);
        let s0 = tr.anchors().next().unwrap().score;

        let book_partial = BookSnapshot {
            bids: vec![(100.0, 400.0)],
            asks: vec![],
        };
        for i in 1..=6u64 {
            tr.step(&book_partial, &[], 1_000 + i * 1_000, 0.01, 1.0, None);
        }
        let a = tr.anchors().next().unwrap();
        assert!(
            a.score < s0,
            "score should decay without touch, got {} vs {}",
            a.score,
            s0
        );
        assert_eq!(a.state, AnchorState::Decaying);
    }

    /// `is_dirty_book` blocks score increases from wall evidence (SP-03-C).
    #[test]
    fn tracker_dirty_book_does_not_raise_score() {
        let mut cfg = AnchorTrackerConfig::futures();
        cfg.min_wall_qty = 80.0;
        let dirty = BookQualityFlags {
            is_dirty_book: true,
            ..Default::default()
        };

        let book = BookSnapshot {
            bids: vec![(100.0, 400.0), (99.99, 10.0)],
            asks: vec![(100.06, 40.0)],
        };

        let mut clean = AnchorTracker::new(
            "T".into(),
            LiquidityInstrumentClass::FutL2,
            cfg.clone(),
            IcebergConfig::default(),
        );
        let mut dirty_tr = AnchorTracker::new(
            "T".into(),
            LiquidityInstrumentClass::FutL2,
            cfg,
            IcebergConfig::default(),
        );

        for ms in [1000u64, 1100, 1200, 1300, 1400] {
            clean.step(&book, &[], ms, 0.01, 1.0, None);
            dirty_tr.step(&book, &[], ms, 0.01, 1.0, Some(&dirty));
        }
        let sc = clean.anchors().next().unwrap().score;
        let sd = dirty_tr.anchors().next().unwrap().score;
        assert!(
            sc > sd + 0.05,
            "clean should outscore dirty book; clean={sc} dirty={sd}"
        );
    }

    /// Large `now_ms` gap with `carry_across_sessions: false` clears anchors (SP-03-D).
    #[test]
    fn tracker_session_gap_resets_pool() {
        let mut cfg = AnchorTrackerConfig::futures();
        cfg.min_wall_qty = 80.0;
        cfg.session_gap_reset_ms = 5_000;
        cfg.carry_across_sessions = false;

        let mut tr = AnchorTracker::new(
            "T".into(),
            LiquidityInstrumentClass::FutL2,
            cfg,
            IcebergConfig::default(),
        );
        let book = BookSnapshot {
            bids: vec![(100.0, 400.0), (99.99, 10.0)],
            asks: vec![(100.06, 40.0)],
        };
        tr.step(&book, &[], 0, 0.01, 1.0, None);
        assert_eq!(tr.anchors().count(), 1);
        let empty = BookSnapshot::default();
        tr.step(&empty, &[], 6_000, 0.01, 1.0, None);
        assert_eq!(
            tr.anchors().count(),
            0,
            "session gap clears pool; empty book does not create new anchors"
        );
    }

    /// `max_active_anchors` evicts lowest-score slot (SP-03-D).
    #[test]
    fn tracker_max_active_evicts_lowest_score() {
        let mut cfg = AnchorTrackerConfig::futures();
        cfg.min_wall_qty = 80.0;
        cfg.max_active_anchors = 1;

        let mut tr = AnchorTracker::new(
            "T".into(),
            LiquidityInstrumentClass::FutL2,
            cfg,
            IcebergConfig::default(),
        );
        let book = BookSnapshot {
            bids: vec![(100.0, 400.0)],
            asks: vec![(100.5, 400.0)],
        };
        tr.step(&book, &[], 1000, 0.01, 1.0, None);
        assert!(
            tr.anchors().count() <= 1,
            "pool must respect max_active_anchors"
        );
    }

    #[test]
    fn anchor_tracker_replay_digest_bit_identical_twice() {
        let book = BookSnapshot {
            bids: vec![
                (310.52, 1022.0),
                (310.51, 719.0),
                (310.50, 987.0),
                (310.49, 2093.0),
                (310.48, 325.0),
                (310.44, 130824.0),
            ],
            asks: vec![(310.53, 1302.0), (310.54, 3131.0)],
        };
        let ice = IcebergConfig {
            large_wall_factor: 1.5,
            persistence_threshold_bid_ask: 3,
            ..IcebergConfig::default()
        };
        let cfg = AnchorTrackerConfig::tier1();
        let mut a = AnchorTracker::new(
            "SBER".into(),
            LiquidityInstrumentClass::SpotL2,
            cfg.clone(),
            ice.clone(),
        );
        let mut b = AnchorTracker::new("SBER".into(), LiquidityInstrumentClass::SpotL2, cfg, ice);
        let tick = 0.01_f64;
        let lot = 1.0_f64;
        for i in 0..5u64 {
            a.step(&book, &[], 10_000 + i, tick, lot, None);
            b.step(&book, &[], 10_000 + i, tick, lot, None);
        }
        let va: Vec<LiquidityAnchor> = a.anchors().cloned().collect();
        let vb: Vec<LiquidityAnchor> = b.anchors().cloned().collect();
        assert!(!va.is_empty(), "expected ≥1 anchor after wall replay");
        let da = liquidity_anchors_determinism_digest(&va);
        let db = liquidity_anchors_determinism_digest(&vb);
        assert_eq!(da, db);
        assert_eq!(
            da, 56476641952647090897176902035500779835_u128,
            "locked golden for SBER wall ×5 replay (change only if semantics intentionally change)"
        );
    }
}
