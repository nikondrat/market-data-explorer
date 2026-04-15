//! Liquidity anchor sizing (spec §13): visible lots, aggressive path, cap, confidence.
//!
//! **Rounding:** visible qty → lots uses **floor** (conservative; never overstate executable size).
//!
//! **§13.1 aggressive path — edge when the anchor band is “inside” the touch:**
//! - **Ask anchor:** if `best_ask` is already inside `[band_lo, band_hi]`, there is no walk along
//!   the ask ladder before reaching the band → `cum_visible_qty_lots_to_level == 0` (only
//!   `visible_qty_lots_at_center` reflects the band).
//! - **Bid anchor:** symmetric — if `best_bid` is already inside the band → cum path `0`.
//! - If the entire band lies on the wrong side of the touch (`best_ask > band_hi` for asks,
//!   `best_bid < band_lo` for bids), the aggressive path does not connect → cum `0`.

use rust_decimal::prelude::*;

use crate::anchor_tracker::{AnchorSide, AnchorState, AnchorTrackerConfig, SizingConfidence};
use crate::book_detectors::{BookSnapshot, IcebergState};

const PRICE_EPS: f64 = 1e-9;

/// Same grid as [`crate::book_detectors::iceberg_step`] (`cum_vol_at_price` keys).
#[inline]
fn price_raw_key(price: f64) -> i64 {
    (price * 10_000_000.0).round() as i64
}

/// Converts instrument qty (shares/contracts) to lots; **floor** toward zero.
#[inline]
pub fn qty_to_lots_floor(qty: f64, lot_size: f64) -> u64 {
    if !qty.is_finite() || lot_size <= PRICE_EPS || !lot_size.is_finite() {
        return 0;
    }
    let lots = (qty / lot_size).floor();
    if lots <= 0.0 {
        0
    } else if lots >= u64::MAX as f64 {
        u64::MAX
    } else {
        lots as u64
    }
}

/// Price band `[center − w, center + w]` with `w = half_width_ticks * tick_size`.
#[inline]
pub fn anchor_band_edges(price_center: f64, half_width_ticks: u32, tick_size: f64) -> Option<(f64, f64)> {
    if !price_center.is_finite() || tick_size <= PRICE_EPS || !tick_size.is_finite() {
        return None;
    }
    let w = half_width_ticks as f64 * tick_size;
    Some((price_center - w, price_center + w))
}

fn visible_qty_in_band_on_side(book: &BookSnapshot, side: AnchorSide, band_lo: f64, band_hi: f64) -> f64 {
    let in_band = |p: f64| p + PRICE_EPS >= band_lo && p - PRICE_EPS <= band_hi;
    match side {
        AnchorSide::Bid => book
            .bids
            .iter()
            .filter(|(p, _)| in_band(*p))
            .map(|(_, q)| *q)
            .sum(),
        AnchorSide::Ask => book
            .asks
            .iter()
            .filter(|(p, _)| in_band(*p))
            .map(|(_, q)| *q)
            .sum(),
        AnchorSide::Ambiguous => {
            let b: f64 = book
                .bids
                .iter()
                .filter(|(p, _)| in_band(*p))
                .map(|(_, q)| *q)
                .sum();
            let a: f64 = book
                .asks
                .iter()
                .filter(|(p, _)| in_band(*p))
                .map(|(_, q)| *q)
                .sum();
            b.max(a)
        }
    }
}

/// §13.1 — visible volume in the anchor band on the anchor side, in lots (floor).
pub fn visible_qty_lots_at_center(
    book: &BookSnapshot,
    side: AnchorSide,
    band_lo: f64,
    band_hi: f64,
    lot_size: f64,
) -> u64 {
    let qty = visible_qty_in_band_on_side(book, side, band_lo, band_hi);
    qty_to_lots_floor(qty, lot_size)
}

/// §13.1 — aggressive sweep into the band, in lots (floor).
pub fn cum_visible_qty_lots_to_level(
    book: &BookSnapshot,
    side: AnchorSide,
    band_lo: f64,
    band_hi: f64,
    lot_size: f64,
) -> u64 {
    match side {
        AnchorSide::Ask => {
            let Some(&(best_ask, _)) = book.asks.first() else {
                return 0;
            };
            // Band strictly below touch: no ask-side walk reaches it.
            if best_ask > band_hi + PRICE_EPS {
                return 0;
            }
            // Touch already inside band: no prior levels to consume on the ladder.
            if best_ask + PRICE_EPS >= band_lo && best_ask - PRICE_EPS <= band_hi {
                return 0;
            }
            let qty: f64 = book
                .asks
                .iter()
                .filter(|(p, _)| *p + PRICE_EPS >= best_ask && *p - PRICE_EPS <= band_hi)
                .map(|(_, q)| *q)
                .sum();
            qty_to_lots_floor(qty, lot_size)
        }
        AnchorSide::Bid => {
            let Some(&(best_bid, _)) = book.bids.first() else {
                return 0;
            };
            if best_bid < band_lo - PRICE_EPS {
                return 0;
            }
            if best_bid + PRICE_EPS >= band_lo && best_bid - PRICE_EPS <= band_hi {
                return 0;
            }
            let qty: f64 = book
                .bids
                .iter()
                .filter(|(p, _)| *p - PRICE_EPS <= best_bid && *p + PRICE_EPS >= band_lo)
                .map(|(_, q)| *q)
                .sum();
            qty_to_lots_floor(qty, lot_size)
        }
        AnchorSide::Ambiguous => 0,
    }
}

fn visible_qty_at_price_side(book: &BookSnapshot, side: AnchorSide, price: f64) -> f64 {
    match side {
        AnchorSide::Bid | AnchorSide::Ambiguous => book
            .bids
            .iter()
            .filter(|(p, _)| (*p - price).abs() < PRICE_EPS)
            .map(|(_, q)| *q)
            .sum(),
        AnchorSide::Ask => book
            .asks
            .iter()
            .filter(|(p, _)| (*p - price).abs() < PRICE_EPS)
            .map(|(_, q)| *q)
            .sum(),
    }
}

/// §13.1 — lower bound on hidden refills at `price_center` from iceberg cum vol vs current visible.
pub fn iceberg_refilled_lots_est_min(
    state: &IcebergState,
    side: AnchorSide,
    price_center: f64,
    book: &BookSnapshot,
    lot_size: f64,
) -> u64 {
    let one_side = |s: AnchorSide| -> u64 {
        if matches!(s, AnchorSide::Ambiguous) {
            return 0;
        }
        let key = price_raw_key(price_center);
        let cum = state.cum_vol_at_price.get(&key).map(|(v, _)| *v).unwrap_or(0.0);
        let vis = visible_qty_at_price_side(book, s, price_center);
        let hidden = (cum - vis).max(0.0);
        qty_to_lots_floor(hidden, lot_size)
    };
    match side {
        AnchorSide::Bid => one_side(AnchorSide::Bid),
        AnchorSide::Ask => one_side(AnchorSide::Ask),
        AnchorSide::Ambiguous => one_side(AnchorSide::Bid).max(one_side(AnchorSide::Ask)),
    }
}

/// Max lots affordable given a RUB notional cap, mid, and units per lot (e.g. shares per MOEX lot).
/// Returns `None` if inputs are non-positive or mid/units invalid.
pub fn lots_cap_from_rub_capacity(
    capacity_rub: Decimal,
    mid_price_rub_per_unit: Decimal,
    units_per_lot: Decimal,
) -> Option<u64> {
    if capacity_rub <= Decimal::ZERO || mid_price_rub_per_unit <= Decimal::ZERO || units_per_lot <= Decimal::ZERO {
        return None;
    }
    let rub_per_lot = mid_price_rub_per_unit.checked_mul(units_per_lot)?;
    if rub_per_lot <= Decimal::ZERO {
        return None;
    }
    let lots_dec = capacity_rub.checked_div(rub_per_lot)?;
    lots_dec.trunc().to_u64()
}

/// §13.2 — `min` of visible path (optionally plus hidden estimate), risk, and optional ₽ cap (precomputed lots).
pub fn fillable_lots_cap(
    cum_visible_qty_lots_to_level: u64,
    iceberg_refilled_lots_est_min: u64,
    sizing_include_hidden_estimate: bool,
    risk_limit_lots: Option<u64>,
    rub_capacity_lots_cap: Option<u64>,
) -> u64 {
    let mut path = cum_visible_qty_lots_to_level;
    if sizing_include_hidden_estimate {
        path = path.saturating_add(iceberg_refilled_lots_est_min);
    }
    let mut cap = path;
    if let Some(r) = risk_limit_lots {
        cap = cap.min(r);
    }
    if let Some(c) = rub_capacity_lots_cap {
        cap = cap.min(c);
    }
    cap
}

/// Inputs for §13.3 (callers supply book-quality flags from kernel / spoofing).
#[derive(Clone, Debug)]
pub struct SizingConfidenceParams {
    pub is_dirty_book: bool,
    pub spoofed_on_path: bool,
    pub anchor_state: AnchorState,
    pub spread_bps: f64,
    pub spread_bps_high_max: f64,
    pub sizing_include_hidden_estimate: bool,
    pub data_gap: bool,
    pub far_from_mid: bool,
    pub auction_or_incomplete_book: bool,
}

impl SizingConfidenceParams {
    pub fn from_config(config: &AnchorTrackerConfig, anchor_state: AnchorState, spread_bps: f64) -> Self {
        Self {
            is_dirty_book: false,
            spoofed_on_path: false,
            anchor_state,
            spread_bps,
            spread_bps_high_max: config.spread_bps_high_confidence_max,
            sizing_include_hidden_estimate: config.sizing_include_hidden_estimate,
            data_gap: false,
            far_from_mid: false,
            auction_or_incomplete_book: false,
        }
    }
}

/// §13.3 — priority: **Low** (unsafe book / anchor context) → **Medium** (decay, wide spread, hidden policy) → **High**.
pub fn sizing_confidence(p: &SizingConfidenceParams) -> SizingConfidence {
    if p.auction_or_incomplete_book
        || p.data_gap
        || p.is_dirty_book
        || p.spoofed_on_path
        || p.far_from_mid
    {
        return SizingConfidence::Low;
    }
    if matches!(p.anchor_state, AnchorState::Broken) {
        return SizingConfidence::Low;
    }
    if p.spread_bps >= p.spread_bps_high_max
        || matches!(p.anchor_state, AnchorState::Decaying)
        || p.sizing_include_hidden_estimate
    {
        return SizingConfidence::Medium;
    }
    if matches!(p.anchor_state, AnchorState::Active) {
        SizingConfidence::High
    } else {
        // Merged / Ambiguous state handling: not “clean active tight book”.
        SizingConfidence::Medium
    }
}

/// Fills §13 fields on [`LiquidityAnchor`](crate::anchor_tracker::LiquidityAnchor) for one book slice (pure aside from `anchor` write).
pub fn apply_liquidity_anchor_sizing(
    anchor: &mut crate::anchor_tracker::LiquidityAnchor,
    book: &BookSnapshot,
    iceberg_state: Option<&IcebergState>,
    config: &AnchorTrackerConfig,
    tick_size: f64,
    lot_size: f64,
    risk_limit_lots: Option<u64>,
    capacity_rub: Option<Decimal>,
    mid_price_rub_per_unit: Decimal,
    units_per_lot: Decimal,
    confidence_extra: SizingConfidenceParams,
) {
    let Some((band_lo, band_hi)) = anchor_band_edges(anchor.price_center, anchor.price_half_width_ticks, tick_size)
    else {
        anchor.visible_qty_lots_at_center = 0;
        anchor.cum_visible_qty_lots_to_level = 0;
        anchor.iceberg_refilled_lots_est_min = 0;
        anchor.fillable_lots_cap = 0;
        anchor.sizing_confidence = SizingConfidence::Low;
        return;
    };

    anchor.visible_qty_lots_at_center = visible_qty_lots_at_center(book, anchor.side, band_lo, band_hi, lot_size);
    anchor.cum_visible_qty_lots_to_level = cum_visible_qty_lots_to_level(book, anchor.side, band_lo, band_hi, lot_size);

    anchor.iceberg_refilled_lots_est_min = iceberg_state
        .map(|s| iceberg_refilled_lots_est_min(s, anchor.side, anchor.price_center, book, lot_size))
        .unwrap_or(0);

    let rub_lots = capacity_rub.and_then(|c| lots_cap_from_rub_capacity(c, mid_price_rub_per_unit, units_per_lot));

    anchor.fillable_lots_cap = fillable_lots_cap(
        anchor.cum_visible_qty_lots_to_level,
        anchor.iceberg_refilled_lots_est_min,
        config.sizing_include_hidden_estimate,
        risk_limit_lots,
        rub_lots,
    );

    let mut conf = confidence_extra;
    conf.spread_bps_high_max = config.spread_bps_high_confidence_max;
    conf.sizing_include_hidden_estimate = config.sizing_include_hidden_estimate;
    conf.anchor_state = anchor.state;
    anchor.sizing_confidence = sizing_confidence(&conf);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anchor_tracker::LiquidityInstrumentClass;
    use chrono::Utc;
    use rust_decimal_macros::dec;
    use uuid::Uuid;

    fn book_ask_path() -> BookSnapshot {
        BookSnapshot {
            bids: vec![(99.90, 1_000.0)],
            asks: vec![
                (100.00, 100.0),
                (100.10, 200.0),
                (100.20, 50.0),
                (100.30, 999.0),
            ],
        }
    }

    #[test]
    fn visible_qty_lots_mock_levels() {
        let book = book_ask_path();
        let lot = 10.0;
        // band [100.14, 100.26], center 100.2, half_width 6 ticks of 0.01
        let (lo, hi) = anchor_band_edges(100.2, 6, 0.01).unwrap();
        assert!((lo - 100.14).abs() < 1e-9);
        assert!((hi - 100.26).abs() < 1e-9);
        let v = visible_qty_lots_at_center(&book, AnchorSide::Ask, lo, hi, lot);
        // only 100.20 level in band → 50 qty → 5 lots
        assert_eq!(v, 5);
    }

    #[test]
    fn cum_visible_ask_path_sums_to_band_hi() {
        let book = book_ask_path();
        let lot = 1.0;
        let (lo, hi) = anchor_band_edges(100.2, 6, 0.01).unwrap();
        let cum = cum_visible_qty_lots_to_level(&book, AnchorSide::Ask, lo, hi, lot);
        // asks from best 100.0 through 100.26: 100+200+50 = 350
        assert_eq!(cum, 350);
    }

    #[test]
    fn cum_zero_when_best_ask_already_in_band() {
        let book = BookSnapshot {
            bids: vec![],
            asks: vec![(100.0, 10.0), (100.05, 20.0)],
        };
        let (lo, hi) = (99.95_f64, 100.10_f64);
        assert_eq!(cum_visible_qty_lots_to_level(&book, AnchorSide::Ask, lo, hi, 1.0), 0);
    }

    #[test]
    fn cum_zero_when_band_below_best_ask() {
        let book = BookSnapshot {
            bids: vec![],
            asks: vec![(100.5, 10.0)],
        };
        let (lo, hi) = (100.0_f64, 100.1_f64);
        assert_eq!(cum_visible_qty_lots_to_level(&book, AnchorSide::Ask, lo, hi, 1.0), 0);
    }

    #[test]
    fn fillable_cap_hidden_flag() {
        let cum = 100_u64;
        let ice = 40_u64;
        assert_eq!(
            fillable_lots_cap(cum, ice, false, None, None),
            100,
            "conservative: no hidden in cap"
        );
        assert_eq!(fillable_lots_cap(cum, ice, true, None, None), 140);
        assert_eq!(fillable_lots_cap(cum, ice, true, Some(120), None), 120);
        assert_eq!(fillable_lots_cap(cum, ice, true, None, Some(110)), 110);
    }

    #[test]
    fn lots_from_rub_capacity_decimal() {
        let cap = lots_cap_from_rub_capacity(dec!(100_000), dec!(250), dec!(1)).unwrap();
        assert_eq!(cap, 400);
    }

    #[test]
    fn confidence_dirty_low_active_tight_high() {
        let mut p = SizingConfidenceParams {
            is_dirty_book: true,
            spoofed_on_path: false,
            anchor_state: AnchorState::Active,
            spread_bps: 5.0,
            spread_bps_high_max: 12.0,
            sizing_include_hidden_estimate: false,
            data_gap: false,
            far_from_mid: false,
            auction_or_incomplete_book: false,
        };
        assert_eq!(sizing_confidence(&p), SizingConfidence::Low);
        p.is_dirty_book = false;
        assert_eq!(sizing_confidence(&p), SizingConfidence::High);
    }

    #[test]
    fn confidence_wide_spread_medium() {
        let p = SizingConfidenceParams {
            is_dirty_book: false,
            spoofed_on_path: false,
            anchor_state: AnchorState::Active,
            spread_bps: 20.0,
            spread_bps_high_max: 12.0,
            sizing_include_hidden_estimate: false,
            data_gap: false,
            far_from_mid: false,
            auction_or_incomplete_book: false,
        };
        assert_eq!(sizing_confidence(&p), SizingConfidence::Medium);
    }

    #[test]
    fn apply_sizing_updates_anchor() {
        let mut anchor = crate::anchor_tracker::LiquidityAnchor {
            anchor_id: Uuid::nil(),
            ticker: "TEST".into(),
            instrument_class: LiquidityInstrumentClass::SpotL2,
            anchor_schema_version: 1,
            price_center: 100.2,
            price_half_width_ticks: 6,
            side: AnchorSide::Ask,
            first_seen_utc: Utc::now(),
            last_touch_utc: Utc::now(),
            score: 1.0,
            state: AnchorState::Active,
            evidence_counts: Default::default(),
            visible_qty_lots_at_center: 0,
            cum_visible_qty_lots_to_level: 0,
            iceberg_refilled_lots_est_min: 0,
            fillable_lots_cap: 0,
            sizing_confidence: SizingConfidence::Low,
            short_fillable_applicable: true,
        };
        let book = book_ask_path();
        let mut ice = IcebergState::default();
        let key = price_raw_key(100.2);
        ice.cum_vol_at_price.insert(key, (500.0, 0));
        let cfg = AnchorTrackerConfig::tier1();
        let conf = SizingConfidenceParams {
            is_dirty_book: false,
            spoofed_on_path: false,
            anchor_state: AnchorState::Active,
            spread_bps: 5.0,
            spread_bps_high_max: cfg.spread_bps_high_confidence_max,
            sizing_include_hidden_estimate: false,
            data_gap: false,
            far_from_mid: false,
            auction_or_incomplete_book: false,
        };
        apply_liquidity_anchor_sizing(
            &mut anchor,
            &book,
            Some(&ice),
            &cfg,
            0.01,
            1.0,
            Some(400),
            None,
            dec!(100),
            dec!(1),
            conf,
        );
        assert_eq!(anchor.visible_qty_lots_at_center, 50);
        assert_eq!(anchor.cum_visible_qty_lots_to_level, 350);
        assert_eq!(anchor.iceberg_refilled_lots_est_min, 450);
        assert_eq!(anchor.fillable_lots_cap, 350);
        assert_eq!(anchor.sizing_confidence, SizingConfidence::High);
    }
}
