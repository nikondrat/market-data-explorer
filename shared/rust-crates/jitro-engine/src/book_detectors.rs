//! Stateful orderbook detectors: iceberg (large walls + refill) and spoofing.
//! Contract: (prev_state, book_snapshot, recent_trades, now_ms) → (new_state, outputs).
//! Used by metrics kernel (live/replay) and by prepare-market-data-db pipeline.
//!
//! **Determinism / same `now_ms`:** callers must pass [`BookSnapshot`] with bids sorted by
//! price **descending** and asks **ascending** (contract on the struct). Inside
//! [`iceberg_step`], bid and ask levels are visited in that canonical order (sorted raw ticks:
//! bids high→low, asks low→high) so replay is stable when several levels qualify as walls.

use std::collections::{HashMap, VecDeque};

/// Book snapshot: bids and asks as (price, qty). Bids descending, asks ascending.
#[derive(Clone, Debug, Default)]
pub struct BookSnapshot {
    pub bids: Vec<(f64, f64)>,
    pub asks: Vec<(f64, f64)>,
}

/// Single trade for detector input.
#[derive(Clone, Debug)]
pub struct TradeEvent {
    pub price: f64,
    pub side: i8, // 1 = sell (hit ask), -1 = buy (hit bid)
    pub time_ms: u64,
    pub qty: f64,
}

/// Config for iceberg/large-wall detection.
#[derive(Clone, Debug)]
pub struct IcebergConfig {
    pub large_wall_factor: f64,
    pub persistence_threshold_bid_ask: u32,
    pub cum_vol_retain_ms: u64,
    pub refill_window_ms: u64,
    /// Trade lookback window in ms for matching trades to book levels.
    /// Must match the caller's trade window (kernel uses 2000ms).
    pub trade_lookback_ms: u64,
}

impl IcebergConfig {
    /// Unified constructor: volume-adjusted large_wall_factor + tier-based persistence.
    ///
    /// - `is_tier_1`: tier-1 instruments get persistence_threshold = 7, others = 3.
    /// - `vol_10m` / `vol_30m`: used for volume adjustment. If vol_30m is zero, no adjustment.
    /// - `base_large_wall_factor`: base multiplier (typically from StrategyConfig, default 2.5).
    pub fn for_tier(
        is_tier_1: bool,
        vol_10m: f64,
        vol_30m: f64,
        base_large_wall_factor: f64,
    ) -> Self {
        let vol_adj = if vol_30m > 0.0 {
            1.0 + (vol_10m / vol_30m).min(5.0)
        } else {
            1.0
        };
        Self {
            large_wall_factor: base_large_wall_factor * vol_adj,
            persistence_threshold_bid_ask: if is_tier_1 { 7 } else { 3 },
            ..Self::default()
        }
    }
}

impl Default for IcebergConfig {
    fn default() -> Self {
        Self {
            large_wall_factor: 2.5,
            persistence_threshold_bid_ask: 3,
            cum_vol_retain_ms: 10_000,
            refill_window_ms: 5_000,
            trade_lookback_ms: 2000,
        }
    }
}

/// Output of one iceberg step.
#[derive(Clone, Debug, Default)]
pub struct IcebergOutput {
    pub iceberg_bid: f64,
    pub iceberg_ask: f64,
    pub large_wall_bid: f64,
    pub large_wall_ask: f64,
    pub large_wall_bid_persistence: u32,
    pub large_wall_ask_persistence: u32,
    pub iceberg_refill_rate: f64,
    pub iceberg_consume_rate: f64,
    /// Cumulative traded volume (lots) at the detected iceberg bid price.
    pub iceberg_bid_qty: f64,
    /// Cumulative traded volume (lots) at the detected iceberg ask price.
    pub iceberg_ask_qty: f64,
    /// Confidence 0.0–1.0: min(1.0, iceberg_bid_qty / (avg_depth × 3.0)).
    pub iceberg_bid_confidence: f64,
    /// Confidence 0.0–1.0: min(1.0, iceberg_ask_qty / (avg_depth × 3.0)).
    pub iceberg_ask_confidence: f64,
}

/// State for iceberg detection (carried between ticks).
#[derive(Clone, Debug, Default)]
pub struct IcebergState {
    pub iceberg_bid: f64,
    pub iceberg_ask: f64,
    pub large_wall_bid: f64,
    pub large_wall_ask: f64,
    pub large_wall_bid_persistence: u32,
    pub large_wall_ask_persistence: u32,
    pub cum_vol_at_price: HashMap<i64, (f64, u64)>,
    pub prev_bids: HashMap<i64, f64>,
    pub prev_asks: HashMap<i64, f64>,
    pub consume_window_bid: VecDeque<(u64, f64, f64)>,
    pub consume_window_ask: VecDeque<(u64, f64, f64)>,
}

fn price_to_raw(price: f64) -> i64 {
    (price * 10_000_000.0).round() as i64
}

fn raw_to_price(p: i64) -> f64 {
    p as f64 / 10_000_000.0
}

/// Вычисляет (consume_rate, refill_rate) в лотах/сек из скользящего окна.
/// actual_span_sec = время от старейшего события до now_ms, минимум 1.0с (защита от деления на ноль).
fn calc_rates(window: &VecDeque<(u64, f64, f64)>, now_ms: u64) -> (f64, f64) {
    let actual_span_sec = window
        .front()
        .map(|(t, _, _)| (now_ms.saturating_sub(*t) as f64 / 1000.0).max(1.0))
        .unwrap_or(1.0);
    let (total_traded, total_refill) = window
        .iter()
        .fold((0.0, 0.0), |(t, r), (_, traded, refill)| {
            (t + traded, r + refill)
        });
    (
        total_traded / actual_span_sec,
        total_refill / actual_span_sec,
    )
}

/// One step of iceberg/large-wall detection. Updates state in place and returns outputs.
pub fn iceberg_step(
    state: &mut IcebergState,
    book: &BookSnapshot,
    trades: &[TradeEvent],
    now_ms: u64,
    avg_book_depth: f64,
    config: &IcebergConfig,
) -> IcebergOutput {
    let persistence_threshold = config.persistence_threshold_bid_ask;
    let retain_until = now_ms.saturating_sub(config.cum_vol_retain_ms);
    state.cum_vol_at_price.retain(|_, (_, t)| *t > retain_until);

    let bids_map: HashMap<i64, f64> = book
        .bids
        .iter()
        .map(|(p, q)| (price_to_raw(*p), *q))
        .collect();
    let asks_map: HashMap<i64, f64> = book
        .asks
        .iter()
        .map(|(p, q)| (price_to_raw(*p), *q))
        .collect();

    if state.iceberg_bid != 0.0 && !bids_map.contains_key(&price_to_raw(state.iceberg_bid)) {
        state.iceberg_bid = 0.0;
        state.consume_window_bid.clear();
    }
    if state.iceberg_ask != 0.0 && !asks_map.contains_key(&price_to_raw(state.iceberg_ask)) {
        state.iceberg_ask = 0.0;
        state.consume_window_ask.clear();
    }

    let prev_lw_bid = state.large_wall_bid;
    let prev_lw_ask = state.large_wall_ask;
    state.large_wall_bid = 0.0;
    state.large_wall_ask = 0.0;

    let mut level_data_bid: HashMap<i64, (f64, f64)> = HashMap::new();
    let mut level_data_ask: HashMap<i64, (f64, f64)> = HashMap::new();

    let mut bid_prices: Vec<i64> = bids_map.keys().copied().collect();
    bid_prices.sort_unstable_by(|a, b| b.cmp(a));

    for &price_raw in &bid_prices {
        let qty = bids_map[&price_raw];
        let price = raw_to_price(price_raw);
        if avg_book_depth > 0.0 && qty > avg_book_depth * config.large_wall_factor {
            state.large_wall_bid = price;
            if (state.large_wall_bid - prev_lw_bid).abs() < 1e-12 {
                state.large_wall_bid_persistence =
                    state.large_wall_bid_persistence.saturating_add(1);
            } else {
                state.large_wall_bid_persistence = 1;
            }
        }
        let traded: f64 = trades
            .iter()
            .filter(|t| {
                t.time_ms >= now_ms.saturating_sub(config.trade_lookback_ms)
                    && t.side < 0
                    && (t.price - price).abs() < 1e-9
            })
            .map(|t| t.qty)
            .sum();

        if traded > 0.0 {
            let entry = state
                .cum_vol_at_price
                .entry(price_raw)
                .or_insert((0.0, now_ms));

            let refill_at_level = if let Some(&prev_q) = state.prev_bids.get(&price_raw) {
                let wall_delta = prev_q - qty;
                if traded > wall_delta && traded > 1.0 {
                    (traded - wall_delta).max(0.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            level_data_bid.insert(price_raw, (traded, refill_at_level));

            entry.0 += traded;
            entry.1 = now_ms;

            if entry.0 > qty * 1.5 && state.large_wall_bid_persistence >= persistence_threshold {
                state.iceberg_bid = price;
            }
        }
    }
    if state.large_wall_bid == 0.0 {
        state.large_wall_bid_persistence = 0;
    }

    // Evict и обновить consume_window_bid для финального iceberg_bid уровня
    let retain_cutoff = now_ms.saturating_sub(config.refill_window_ms);
    state
        .consume_window_bid
        .retain(|(t, _, _)| *t > retain_cutoff);
    if state.iceberg_bid != 0.0 {
        let pr = price_to_raw(state.iceberg_bid);
        if let Some(&(traded, refill)) = level_data_bid.get(&pr) {
            if traded > 0.0 {
                state.consume_window_bid.push_back((now_ms, traded, refill));
            }
        }
    }

    let mut ask_prices: Vec<i64> = asks_map.keys().copied().collect();
    ask_prices.sort_unstable();

    for &price_raw in &ask_prices {
        let qty = asks_map[&price_raw];
        let price = raw_to_price(price_raw);
        if avg_book_depth > 0.0 && qty > avg_book_depth * config.large_wall_factor {
            state.large_wall_ask = price;
            if (state.large_wall_ask - prev_lw_ask).abs() < 1e-12 {
                state.large_wall_ask_persistence =
                    state.large_wall_ask_persistence.saturating_add(1);
            } else {
                state.large_wall_ask_persistence = 1;
            }
        }
        let traded: f64 = trades
            .iter()
            .filter(|t| {
                t.time_ms >= now_ms.saturating_sub(config.trade_lookback_ms)
                    && t.side > 0
                    && (t.price - price).abs() < 1e-9
            })
            .map(|t| t.qty)
            .sum();

        if traded > 0.0 {
            let entry = state
                .cum_vol_at_price
                .entry(price_raw)
                .or_insert((0.0, now_ms));

            let refill_at_level = if let Some(&prev_q) = state.prev_asks.get(&price_raw) {
                let wall_delta = prev_q - qty;
                if traded > wall_delta && traded > 1.0 {
                    (traded - wall_delta).max(0.0)
                } else {
                    0.0
                }
            } else {
                0.0
            };
            level_data_ask.insert(price_raw, (traded, refill_at_level));

            entry.0 += traded;
            entry.1 = now_ms;

            if entry.0 > qty * 1.5 && state.large_wall_ask_persistence >= persistence_threshold {
                state.iceberg_ask = price;
            }
        }
    }
    if state.large_wall_ask == 0.0 {
        state.large_wall_ask_persistence = 0;
    }

    // Evict и обновить consume_window_ask для финального iceberg_ask уровня
    state
        .consume_window_ask
        .retain(|(t, _, _)| *t > retain_cutoff);
    if state.iceberg_ask != 0.0 {
        let pr = price_to_raw(state.iceberg_ask);
        if let Some(&(traded, refill)) = level_data_ask.get(&pr) {
            if traded > 0.0 {
                state.consume_window_ask.push_back((now_ms, traded, refill));
            }
        }
    }

    state.prev_bids = bids_map;
    state.prev_asks = asks_map;

    // Merge bid/ask окна → единые rates
    let (merged_consume, merged_refill) = {
        let bid_active = state.iceberg_bid != 0.0;
        let ask_active = state.iceberg_ask != 0.0;
        match (bid_active, ask_active) {
            (true, false) => calc_rates(&state.consume_window_bid, now_ms),
            (false, true) => calc_rates(&state.consume_window_ask, now_ms),
            (true, true) => {
                let (bc, br) = calc_rates(&state.consume_window_bid, now_ms);
                let (ac, ar) = calc_rates(&state.consume_window_ask, now_ms);
                (bc.max(ac), br.max(ar))
            }
            (false, false) => (0.0, 0.0),
        }
    };

    // Compute iceberg qty and confidence from cum_vol_at_price
    let (iceberg_bid_qty, iceberg_bid_confidence) = if state.iceberg_bid != 0.0 {
        let pr = price_to_raw(state.iceberg_bid);
        let qty = state
            .cum_vol_at_price
            .get(&pr)
            .map(|(v, _)| *v)
            .unwrap_or(0.0);
        let conf = if avg_book_depth > 0.0 {
            (qty / (avg_book_depth * 3.0)).min(1.0)
        } else {
            0.0
        };
        (qty, conf)
    } else {
        (0.0, 0.0)
    };
    let (iceberg_ask_qty, iceberg_ask_confidence) = if state.iceberg_ask != 0.0 {
        let pr = price_to_raw(state.iceberg_ask);
        let qty = state
            .cum_vol_at_price
            .get(&pr)
            .map(|(v, _)| *v)
            .unwrap_or(0.0);
        let conf = if avg_book_depth > 0.0 {
            (qty / (avg_book_depth * 3.0)).min(1.0)
        } else {
            0.0
        };
        (qty, conf)
    } else {
        (0.0, 0.0)
    };

    IcebergOutput {
        iceberg_bid: state.iceberg_bid,
        iceberg_ask: state.iceberg_ask,
        large_wall_bid: state.large_wall_bid,
        large_wall_ask: state.large_wall_ask,
        large_wall_bid_persistence: state.large_wall_bid_persistence,
        large_wall_ask_persistence: state.large_wall_ask_persistence,
        iceberg_refill_rate: merged_refill,
        iceberg_consume_rate: merged_consume,
        iceberg_bid_qty,
        iceberg_ask_qty,
        iceberg_bid_confidence,
        iceberg_ask_confidence,
    }
}

/// Spoofing: volume pulled without a trade at that level.
#[derive(Clone, Debug, Default)]
pub struct SpoofingState {
    pub book_history: VecDeque<(u64, HashMap<i64, f64>, HashMap<i64, f64>)>,
    pub spoofed_levels: HashMap<i64, u64>,
    pub last_dirty_check: u64,
    pub is_dirty_book: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SpoofingOutput {
    pub spoofed_bid: bool,
    pub spoofed_ask: bool,
    pub is_dirty_book: bool,
    pub best_bid_spoofed: bool,
    pub best_ask_spoofed: bool,
}

const SPOOF_BLOCK_MS: u64 = 10_000;
const DIRTY_CHECK_INTERVAL_MS: u64 = 500;
const BOOK_HISTORY_WINDOW_MS: u64 = 500;

/// One step of spoofing detection. Updates state in place, returns outputs.
pub fn spoofing_step(
    state: &mut SpoofingState,
    book: &BookSnapshot,
    trades: &[TradeEvent],
    now_ms: u64,
    avg_book_depth: f64,
) -> SpoofingOutput {
    let bids_map: HashMap<i64, f64> = book
        .bids
        .iter()
        .map(|(p, q)| (price_to_raw(*p), *q))
        .collect();
    let asks_map: HashMap<i64, f64> = book
        .asks
        .iter()
        .map(|(p, q)| (price_to_raw(*p), *q))
        .collect();

    if now_ms > state.last_dirty_check + DIRTY_CHECK_INTERVAL_MS {
        let trade_cutoff = now_ms.saturating_sub(DIRTY_CHECK_INTERVAL_MS);
        let recent_count = trades.iter().filter(|t| t.time_ms > trade_cutoff).count();
        state.is_dirty_book = state.book_history.len() > 5 && recent_count == 0;
        state.last_dirty_check = now_ms;
    }

    state
        .spoofed_levels
        .retain(|_, block_until| now_ms < *block_until);

    let min_depth = (avg_book_depth * 2.0).max(100.0);
    let trade_cutoff_500 = now_ms.saturating_sub(500);

    if let Some((_, prev_bids, prev_asks)) = state.book_history.front() {
        for (p_raw, prev_q) in prev_bids.iter() {
            if let Some(&cur_q) = bids_map.get(p_raw) {
                if cur_q < prev_q * 0.5 && *prev_q > min_depth {
                    let price = raw_to_price(*p_raw);
                    let was_trade = trades
                        .iter()
                        .any(|t| t.time_ms > trade_cutoff_500 && (t.price - price).abs() < 1e-9);
                    if !was_trade {
                        state.spoofed_levels.insert(*p_raw, now_ms + SPOOF_BLOCK_MS);
                    }
                }
            }
        }
        for (p_raw, prev_q) in prev_asks.iter() {
            if let Some(&cur_q) = asks_map.get(p_raw) {
                if cur_q < prev_q * 0.5 && *prev_q > min_depth {
                    let price = raw_to_price(*p_raw);
                    let was_trade = trades
                        .iter()
                        .any(|t| t.time_ms > trade_cutoff_500 && (t.price - price).abs() < 1e-9);
                    if !was_trade {
                        state.spoofed_levels.insert(*p_raw, now_ms + SPOOF_BLOCK_MS);
                    }
                }
            }
        }
    }

    state
        .book_history
        .push_back((now_ms, bids_map.clone(), asks_map.clone()));
    while state
        .book_history
        .front()
        .map_or(false, |(t, _, _)| now_ms > *t + BOOK_HISTORY_WINDOW_MS)
    {
        state.book_history.pop_front();
    }

    let best_bid_raw = book
        .bids
        .first()
        .map(|(p, _)| price_to_raw(*p))
        .unwrap_or(0);
    let best_ask_raw = book
        .asks
        .first()
        .map(|(p, _)| price_to_raw(*p))
        .unwrap_or(0);

    SpoofingOutput {
        spoofed_bid: state
            .spoofed_levels
            .keys()
            .any(|&k| book.bids.iter().any(|(p, _)| price_to_raw(*p) == k)),
        spoofed_ask: state
            .spoofed_levels
            .keys()
            .any(|&k| book.asks.iter().any(|(p, _)| price_to_raw(*p) == k)),
        is_dirty_book: state.is_dirty_book,
        best_bid_spoofed: state.spoofed_levels.contains_key(&best_bid_raw),
        best_ask_spoofed: state.spoofed_levels.contains_key(&best_ask_raw),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iceberg_state_default() {
        let s = IcebergState::default();
        assert_eq!(s.iceberg_bid, 0.0);
        assert_eq!(s.large_wall_bid_persistence, 0);
        assert!(s.consume_window_bid.is_empty());
        assert!(s.consume_window_ask.is_empty());
    }

    #[test]
    fn iceberg_step_smoke() {
        let mut state = IcebergState::default();
        // Данные без стены: qtys (50, 30) ≤ avg_depth(100) * factor(2.5) = 250
        let book = BookSnapshot {
            bids: vec![(100.0, 50.0), (99.5, 30.0)],
            asks: vec![(100.5, 40.0), (101.0, 20.0)],
        };
        let config = IcebergConfig::default();
        let out = iceberg_step(&mut state, &book, &[], 1000, 100.0, &config);
        assert_eq!(out.iceberg_bid, 0.0);
        assert_eq!(out.iceberg_ask, 0.0);
    }

    #[test]
    fn iceberg_large_wall_detection_without_fallback() {
        let mut state = IcebergState::default();
        // qty 50 > 10*2.5 => large_wall_bid = 100.0; no refill => iceberg_bid stays 0 (no fallback)
        let book = BookSnapshot {
            bids: vec![(100.0, 50.0), (99.5, 10.0)],
            asks: vec![(100.5, 40.0), (101.0, 20.0)],
        };
        let config = IcebergConfig::default();
        let out = iceberg_step(&mut state, &book, &[], 1000, 10.0, &config);
        assert_eq!(out.large_wall_bid, 100.0);
        // No fallback: iceberg_bid stays 0 when no trade refill detected
        assert_eq!(out.iceberg_bid, 0.0);
    }

    #[test]
    fn spoofing_step_empty_book() {
        let mut state = SpoofingState::default();
        let book = BookSnapshot::default();
        let out = spoofing_step(&mut state, &book, &[], 1000, 50.0);
        assert!(!out.best_bid_spoofed);
        assert!(!out.best_ask_spoofed);
    }

    #[test]
    fn iceberg_step_sber_wall_persists_130k() {
        let mut state = IcebergState::default();
        let config = IcebergConfig {
            large_wall_factor: 1.5,
            persistence_threshold_bid_ask: 3,
            ..IcebergConfig::default()
        };
        // avg_book_depth ~1461 (из эталонных данных SBER 2026-02-17)
        let avg_depth = 1461.0_f64;

        // Реальный стакан SBER со стеной 130_824 на bid[310.44]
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

        // Запускаем 4 итерации без трейдов — ждём persistence >= 3
        for i in 0..4u64 {
            iceberg_step(&mut state, &book, &[], 1000 + i, avg_depth, &config);
        }

        // large_wall_bid должен указывать на уровень со стеной (130_824 >> 1461*1.5=2192).
        // Порог = 1461 * 1.5 = 2191.5. Несколько уровней > порога; при обходе bid по убыванию
        // цены последняя подходящая стена — 310.44 (стена 130k).
        assert!(
            state.large_wall_bid > 0.0,
            "large_wall_bid должен быть != 0 при наличии стены 130k"
        );
        assert!(
            (state.large_wall_bid - 310.44).abs() < 0.001,
            "large_wall_bid={}, expected 310.44",
            state.large_wall_bid
        );
        // iceberg_bid остаётся 0.0 — нет трейдов (refill), fallback удалён
        assert_eq!(
            state.iceberg_bid, 0.0,
            "iceberg_bid должен быть 0 без трейдов (нет refill, fallback удалён)"
        );
    }

    #[test]
    fn consume_rate_zero_without_trades() {
        let mut state = IcebergState::default();
        let book = BookSnapshot {
            bids: vec![(100.0, 50.0)],
            asks: vec![(100.5, 40.0)],
        };
        let config = IcebergConfig::default();
        let out = iceberg_step(&mut state, &book, &[], 1000, 10.0, &config);
        assert_eq!(out.iceberg_consume_rate, 0.0);
        assert_eq!(out.iceberg_refill_rate, 0.0);
    }

    #[test]
    fn refill_rate_correct_units() {
        let mut window: VecDeque<(u64, f64, f64)> = VecDeque::new();
        window.push_back((0, 10.0, 5.0));
        let (consume, refill) = calc_rates(&window, 5000);
        assert!((consume - 2.0).abs() < 1e-9, "consume={consume}");
        assert!((refill - 1.0).abs() < 1e-9, "refill={refill}");
    }

    #[test]
    fn rates_cleared_on_iceberg_disappear() {
        let mut state = IcebergState::default();
        state.iceberg_bid = 310.44;
        state.consume_window_bid.push_back((0, 10.0, 5.0));

        let book = BookSnapshot {
            bids: vec![(310.50, 50.0)],
            asks: vec![(310.55, 40.0)],
        };
        let config = IcebergConfig::default();
        iceberg_step(&mut state, &book, &[], 1000, 50.0, &config);

        assert_eq!(state.iceberg_bid, 0.0);
        assert!(
            state.consume_window_bid.is_empty(),
            "буфер должен быть очищен при исчезновении айсберга"
        );
    }

    #[test]
    fn iceberg_step_bid_level_vec_order_normalized() {
        let mut sa = IcebergState::default();
        let mut sb = IcebergState::default();
        let book_desc = BookSnapshot {
            bids: vec![(100.0, 9000.0), (99.9, 100.0)],
            asks: vec![(100.1, 500.0)],
        };
        let book_asc = BookSnapshot {
            bids: vec![(99.9, 100.0), (100.0, 9000.0)],
            asks: vec![(100.1, 500.0)],
        };
        let cfg = IcebergConfig {
            large_wall_factor: 2.0,
            persistence_threshold_bid_ask: 1,
            ..IcebergConfig::default()
        };
        let avg = 3200.0_f64;
        let oa = iceberg_step(&mut sa, &book_desc, &[], 1000, avg, &cfg);
        let ob = iceberg_step(&mut sb, &book_asc, &[], 1000, avg, &cfg);
        assert_eq!(oa.large_wall_bid, ob.large_wall_bid);
        assert_eq!(oa.iceberg_bid, ob.iceberg_bid);
    }

    #[test]
    fn iceberg_step_two_runs_bit_identical() {
        let book = BookSnapshot {
            bids: vec![(100.0, 50.0), (99.5, 10.0)],
            asks: vec![(100.5, 40.0), (101.0, 20.0)],
        };
        let config = IcebergConfig::default();
        let mut a = IcebergState::default();
        let mut b = IcebergState::default();
        let out_a = iceberg_step(&mut a, &book, &[], 1000, 10.0, &config);
        let out_b = iceberg_step(&mut b, &book, &[], 1000, 10.0, &config);
        assert_eq!(format!("{out_a:?}"), format!("{out_b:?}"));
        assert_eq!(a.iceberg_bid, b.iceberg_bid);
        assert_eq!(a.large_wall_bid, b.large_wall_bid);
    }

    #[test]
    fn window_eviction() {
        let mut window: VecDeque<(u64, f64, f64)> = VecDeque::new();
        window.push_back((0, 5.0, 2.0));
        window.push_back((6000, 10.0, 4.0));

        let retain_cutoff = 7000u64.saturating_sub(5000);
        window.retain(|(t, _, _)| *t > retain_cutoff);

        let (consume, refill) = calc_rates(&window, 7000);
        // Только событие t=6000: span = 7000 - 6000 = 1000ms = 1.0с (floor)
        assert!((consume - 10.0).abs() < 1e-9, "consume={consume}");
        assert!((refill - 4.0).abs() < 1e-9, "refill={refill}");
    }
}
