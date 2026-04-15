//! Stateless orderbook metrics for use in live, backtest, and future Lua.
//!
//! Book representation: bids = slice of (price, qty) sorted **descending** by price;
//! asks = slice of (price, qty) sorted **ascending** by price.

/// Spread in basis points. Returns 0.0 if best_bid <= 0.
pub fn spread_bps(best_bid: f64, best_ask: f64) -> f64 {
    if best_bid <= 0.0 {
        return 0.0;
    }
    ((best_ask - best_bid) / best_bid) * 10_000.0
}

/// Volume available within `max_bps` from reference price.
/// - `side`: 1 = buy (walk asks up from best), -1 = sell (walk bids down from best).
/// - `bids`: (price, qty) descending; `asks`: (price, qty) ascending.
pub fn get_volume_within_bps(
    side: i8,
    ref_price: f64,
    max_bps: f64,
    bids: &[(f64, f64)],
    asks: &[(f64, f64)],
) -> f64 {
    if ref_price <= 0.0 || max_bps < 0.0 {
        return 0.0;
    }
    let threshold = if side == 1 {
        ref_price * (1.0 + max_bps / 10_000.0)
    } else {
        ref_price * (1.0 - max_bps / 10_000.0)
    };
    const EPS: f64 = 1e-9;
    let mut total = 0.0;
    if side == 1 {
        for &(price, qty) in asks {
            if price > threshold + EPS {
                break;
            }
            total += qty;
        }
    } else {
        // Bids: best-first (descending). Accumulate from touch down to threshold.
        for &(price, qty) in bids.iter() {
            if price < threshold - EPS {
                break;
            }
            total += qty;
        }
    }
    total
}

/// Volume-weighted average execution price for a given `qty`.
/// - `side`: 1 = buy (walk asks), -1 = sell (walk bids).
/// - `asks`: ascending by price (best ask first), as from `TickerContext`.
/// - `bids`: **descending** by price (best bid first), as from `kernel::get_effective_price` (`BTreeMap` bids reversed).
/// If not enough liquidity, remaining is filled at `ref_price * penalty` (1.01 for buy, 0.99 for sell).
pub fn get_effective_price(
    side: i8,
    qty: f64,
    bids: &[(f64, f64)],
    asks: &[(f64, f64)],
    ref_price: f64,
) -> f64 {
    if qty <= 0.0 || ref_price <= 0.0 {
        return ref_price;
    }
    let mut remaining = qty;
    let mut total_notional = 0.0;
    if side == 1 {
        for &(price, level_qty) in asks {
            let fill = remaining.min(level_qty);
            total_notional += fill * price;
            remaining -= fill;
            if remaining <= 0.0 {
                break;
            }
        }
        if remaining > 0.0 {
            total_notional += remaining * ref_price * 1.01;
        }
    } else {
        // Bids are best-first (descending price). Sell consumes best bid, then deeper levels — no `.rev()`.
        for &(price, level_qty) in bids.iter() {
            let fill = remaining.min(level_qty);
            total_notional += fill * price;
            remaining -= fill;
            if remaining <= 0.0 {
                break;
            }
        }
        if remaining > 0.0 {
            total_notional += remaining * ref_price * 0.99;
        }
    }
    total_notional / qty
}

/// Buy pressure = bid_vol / (bid_vol + ask_vol). Returns 0.5 if total is 0.
pub fn buy_pressure(bid_vol_02: f64, ask_vol_02: f64) -> f64 {
    let total = bid_vol_02 + ask_vol_02;
    if total <= 0.0 {
        return 0.5;
    }
    bid_vol_02 / total
}

/// Symmetry ratio = bid_vol / ask_vol. Returns 10.0 if ask_vol is 0 (match vanguard sentinel).
pub fn symmetry_ratio(bid_vol_02: f64, ask_vol_02: f64) -> f64 {
    if ask_vol_02 <= 0.0 {
        return 10.0;
    }
    bid_vol_02 / ask_vol_02
}

/// Raw OFI from one book update. Caller applies smoothing (e.g. 0.7 * prev + 0.3 * raw).
pub fn raw_ofi(
    best_bid: f64,
    best_ask: f64,
    bid_vol_02: f64,
    ask_vol_02: f64,
    prev_best_bid: f64,
    prev_best_ask: f64,
    prev_bid_vol_02: f64,
    prev_ask_vol_02: f64,
) -> f64 {
    let mut ofi = 0.0;
    if prev_bid_vol_02 != 0.0 {
        if best_bid > prev_best_bid {
            ofi += bid_vol_02;
        } else if best_bid == prev_best_bid {
            ofi += bid_vol_02 - prev_bid_vol_02;
        } else {
            ofi -= prev_bid_vol_02;
        }
    }
    if prev_ask_vol_02 != 0.0 {
        if best_ask < prev_best_ask {
            ofi += ask_vol_02;
        } else if best_ask == prev_best_ask {
            ofi += ask_vol_02 - prev_ask_vol_02;
        } else {
            ofi -= prev_ask_vol_02;
        }
    }
    ofi
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_bps_zero_bid() {
        assert_eq!(spread_bps(0.0, 100.0), 0.0);
    }

    #[test]
    fn spread_bps_typical() {
        let bps = spread_bps(100.0, 100.02);
        assert!(bps > 1.9 && bps < 2.1);
    }

    #[test]
    fn buy_pressure_half() {
        assert_eq!(buy_pressure(1.0, 1.0), 0.5);
    }

    #[test]
    fn symmetry_ratio_one() {
        assert_eq!(symmetry_ratio(1.0, 1.0), 1.0);
    }

    #[test]
    fn volume_within_bps_buy() {
        let asks = [(100.0, 10.0), (100.5, 20.0), (101.5, 30.0)];
        let bids = [(99.0, 5.0)];
        let vol = get_volume_within_bps(1, 100.0, 50.0, &bids, &asks);
        assert!((vol - 30.0).abs() < 0.01, "vol={}", vol);
    }

    #[test]
    fn effective_price_buy_full_fill() {
        let asks = [(100.0, 10.0), (101.0, 20.0)];
        let bids = [(99.0, 5.0)];
        let p = get_effective_price(1, 15.0, &bids, &asks, 100.0);
        assert!(p >= 100.0 && p <= 101.0);
    }

    #[test]
    fn effective_price_ref_price_penalty_when_insufficient() {
        let asks = [(100.0, 5.0)];
        let bids = [];
        let p = get_effective_price(1, 10.0, &bids, &asks, 100.0);
        assert!(p > 100.0);
    }

    #[test]
    fn raw_ofi_bid_up_volume_increase() {
        // best_bid > prev_best_bid → OFI += bid_vol_02
        let ofi = raw_ofi(101.0, 100.0, 50.0, 0.0, 100.0, 100.0, 30.0, 0.0);
        assert_eq!(ofi, 50.0);
    }

    #[test]
    fn raw_ofi_ask_down_volume_increase() {
        // best_ask < prev_best_ask → OFI += ask_vol_02
        let ofi = raw_ofi(100.0, 99.0, 0.0, 40.0, 100.0, 100.0, 0.0, 20.0);
        assert_eq!(ofi, 40.0);
    }

    #[test]
    fn raw_ofi_same_level_volume_change() {
        // best_bid == prev_best_bid → OFI += (bid_vol_02 - prev_bid_vol_02)
        let ofi = raw_ofi(100.0, 100.0, 60.0, 0.0, 100.0, 100.0, 40.0, 0.0);
        assert_eq!(ofi, 20.0);
    }

    #[test]
    fn effective_price_sber_buy_small_qty() {
        // SBER asks: 310.53 × 1302, 310.54 × 3131, ...
        let asks = vec![(310.53, 1302.0), (310.54, 3131.0), (310.55, 29.0)];
        let bids = vec![(310.52, 1022.0), (310.51, 719.0)];
        // Купить 500 лотов — всё влезает в 310.53 × 1302
        let price = get_effective_price(1, 500.0, &bids, &asks, 310.52);
        assert!((price - 310.53).abs() < 0.001, "price={price}");
    }

    #[test]
    fn effective_price_sber_buy_sweeps_two_levels() {
        let asks = vec![(310.53, 1302.0), (310.54, 3131.0)];
        let bids = vec![(310.52, 1022.0)];
        // Купить 2000 лотов — заходим в 310.54
        let price = get_effective_price(1, 2000.0, &bids, &asks, 310.52);
        // VWAP: (1302*310.53 + 698*310.54) / 2000
        let expected = (1302.0 * 310.53 + 698.0 * 310.54) / 2000.0;
        assert!((price - expected).abs() < 0.01, "price={price}, expected={expected}");
    }

    #[test]
    fn effective_price_sell_starts_at_best_bid() {
        // Biды как в ядре: лучший бид первый (по убыванию цены).
        let bids = vec![(310.52, 1022.0), (310.51, 719.0), (310.50, 500.0)];
        let asks = vec![(310.53, 1302.0)];
        let price = get_effective_price(-1, 100.0, &bids, &asks, 310.52);
        assert!(
            (price - 310.52).abs() < 0.0001,
            "sell 100 at touch must match best bid, got {price}"
        );
        let price2 = get_effective_price(-1, 1100.0, &bids, &asks, 310.52);
        let expected2 = (1022.0 * 310.52 + 78.0 * 310.51) / 1100.0;
        assert!(
            (price2 - expected2).abs() < 0.001,
            "price2={price2}, expected={expected2}"
        );
    }

    #[test]
    fn raw_ofi_sber_bid_removed() {
        // Снимок 1: best_bid=310.52, qty=1022; Снимок 2: best_bid=310.52, qty=992 (уменьшился)
        // OFI: bid_delta = 992 - 1022 = -30, ask без изменений
        let ofi = raw_ofi(
            310.52, 310.53, 992.0, 1302.0,
            310.52, 310.53, 1022.0, 1302.0,
        );
        // bid уменьшился: ofi = (992-1022) - (1302-1302) = -30
        assert!(ofi < 0.0, "ofi={ofi} — уменьшение bid должно давать отрицательный OFI");
        assert!((ofi - (-30.0)).abs() < 1.0, "ofi={ofi}, expected~-30");
    }
}
