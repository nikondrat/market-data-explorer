//! Imbalance-related formulas for use in live, backtest, and pipeline.
//! VPIN is in indicators::vpin_from_imbalances; OFI is in orderbook::raw_ofi.
//! Here: book density (avg qty over N levels) and pull velocity raw component.

/// Average quantity over the first `n_levels` bid and ask levels.
/// Caller provides precomputed arrays (e.g. qty at best_bid, best_bid - step, ...).
/// If shorter than n_levels, averages over available; empty → (0.0, 0.0).
#[inline]
pub fn book_density(
    bid_qtys: &[f64],
    ask_qtys: &[f64],
    n_levels: usize,
) -> (f64, f64) {
    let n = n_levels.max(1);
    let b: f64 = bid_qtys.iter().take(n).sum::<f64>() / n as f64;
    let a: f64 = ask_qtys.iter().take(n).sum::<f64>() / n as f64;
    (b, a)
}

/// Raw pull velocity component for one side: volume disappeared without a trade (cancellation).
/// - `delta_vol`: change in level volume (negative = volume decreased).
/// - `sync_vol`: volume explained by trades on this side in the same window.
/// - `norm`: normalization divisor (e.g. avg_book_depth * 0.1). Use 1.0 if no scaling.
/// Returns (delta_vol_decrease - sync_vol).max(0.0) / norm. Caller applies EMA.
#[inline]
pub fn pull_vel_component(delta_vol: f64, sync_vol: f64, norm: f64) -> f64 {
    if norm <= 0.0 {
        return 0.0;
    }
    let pulling = if delta_vol < 0.0 {
        (delta_vol.abs() - sync_vol).max(0.0)
    } else {
        0.0
    };
    pulling / norm
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn book_density_empty() {
        let (b, a) = book_density(&[], &[], 10);
        assert_eq!(b, 0.0);
        assert_eq!(a, 0.0);
    }

    #[test]
    fn book_density_five_levels() {
        let bids = [10.0, 20.0, 30.0, 40.0, 50.0];
        let asks = [5.0, 15.0, 25.0];
        let (b, a) = book_density(&bids, &asks, 10);
        assert!((b - 15.0).abs() < 0.01);
        assert!((a - 4.5).abs() < 0.01);
    }

    #[test]
    fn pull_vel_component_negative_delta() {
        let p = pull_vel_component(-10.0, 3.0, 2.0);
        assert!((p - 3.5).abs() < 0.01);
    }

    #[test]
    fn pull_vel_component_sync_exceeds_delta() {
        let p = pull_vel_component(-5.0, 10.0, 1.0);
        assert_eq!(p, 0.0);
    }
}
