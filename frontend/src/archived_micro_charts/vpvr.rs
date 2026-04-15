//! VPVR over the visible candle window: close-only bins, POC, contiguous value area, void hint.
//! Ghost profile: UTC calendar day through the anchor bar index only (no look-ahead past the viewport right edge).

use crate::models::Candle;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use std::collections::{HashMap, HashSet};

fn parse_candle_time_utc(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(Utc.from_utc_datetime(&naive));
    }
    None
}

/// Inclusive indices: UTC calendar day of `anchor_idx`, from first bar of that day in buffer through anchor (no look-ahead past the viewport right edge).
pub fn ghost_day_inclusive_range(
    all: &[Candle],
    anchor_idx: usize,
) -> Option<std::ops::RangeInclusive<usize>> {
    if anchor_idx >= all.len() {
        return None;
    }
    let anchor_dt = parse_candle_time_utc(&all[anchor_idx].time)?;
    let day = anchor_dt.date_naive();
    let mut start = anchor_idx;
    while start > 0 {
        let t = parse_candle_time_utc(&all[start - 1].time)?;
        if t.date_naive() != day {
            break;
        }
        start -= 1;
    }
    Some(start..=anchor_idx)
}

/// Candles for the ghost profile (subslice of `all`, no allocation).
pub fn ghost_day_candles<'a>(all: &'a [Candle], anchor_idx: usize) -> Option<&'a [Candle]> {
    let r = ghost_day_inclusive_range(all, anchor_idx)?;
    let s = *r.start();
    let e = *r.end();
    all.get(s..=e)
}

pub const DEFAULT_VA_FRACTION: f64 = 0.70;
pub const DEFAULT_VOID_QUANTILE: f64 = 0.25;
/// If any bar's (high−low) exceeds this many tick steps, UI may warn that close-only binning is coarse.
pub const WIDE_BAR_STEP_RATIO: f64 = 40.0;

#[derive(Clone, Debug, PartialEq)]
pub struct VpvrLevel {
    pub key: i64,
    pub price: f64,
    pub buy: f64,
    pub sell: f64,
    pub total: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VpvrWindow {
    pub levels: Vec<VpvrLevel>,
    pub poc_key: i64,
    pub va_low_key: i64,
    pub va_high_key: i64,
    pub void_keys: HashSet<i64>,
    pub total_volume: f64,
    pub n_bars: usize,
    pub wide_bar_approximation: bool,
}

fn candle_volume(c: &Candle) -> f64 {
    if c.volume > f64::EPSILON {
        c.volume
    } else {
        c.buy_vol_sum + c.sell_vol_sum
    }
}

/// Build a volume profile from `candles` using **close** prices only, binned to `price_step`.
pub fn compute_vpvr_window(
    candles: &[Candle],
    price_step: f64,
    va_fraction: f64,
    void_quantile: f64,
) -> Option<VpvrWindow> {
    let step = price_step.max(1e-12);
    if candles.is_empty() {
        return None;
    }

    let mut levels_map: HashMap<i64, (f64, f64, f64)> = HashMap::new();
    let mut max_range_over_step = 0.0f64;

    for c in candles {
        let vol = candle_volume(c);
        if vol <= f64::EPSILON {
            continue;
        }
        let key = (c.close / step).round() as i64;
        let e = levels_map.entry(key).or_insert((0.0, 0.0, 0.0));
        e.0 += c.buy_vol_sum;
        e.1 += c.sell_vol_sum;
        e.2 += vol;

        let range = (c.high - c.low).max(0.0);
        max_range_over_step = max_range_over_step.max(range / step);
    }

    if levels_map.is_empty() {
        return None;
    }

    let wide_bar_approximation = max_range_over_step > WIDE_BAR_STEP_RATIO;

    let mut levels: Vec<VpvrLevel> = levels_map
        .into_iter()
        .map(|(key, (buy, sell, total))| VpvrLevel {
            key,
            price: key as f64 * step,
            buy,
            sell,
            total,
        })
        .collect();
    levels.sort_by_key(|l| l.key);

    let total_volume: f64 = levels.iter().map(|l| l.total).sum();
    if total_volume <= f64::EPSILON {
        return None;
    }

    let mut poc_key = levels[0].key;
    let mut poc_vol = levels[0].total;
    for l in levels.iter().skip(1) {
        if l.total > poc_vol + f64::EPSILON
            || ((l.total - poc_vol).abs() <= f64::EPSILON && l.key > poc_key)
        {
            poc_key = l.key;
            poc_vol = l.total;
        }
    }

    let n = levels.len();
    let poc_idx = levels.iter().position(|l| l.key == poc_key).unwrap_or(0);

    let target = total_volume * va_fraction.clamp(0.1, 0.99);
    let mut included = levels[poc_idx].total;
    let mut low_i = poc_idx;
    let mut high_i = poc_idx;

    while included < target - f64::EPSILON && (low_i > 0 || high_i + 1 < n) {
        let left_vol = if low_i > 0 {
            levels[low_i - 1].total
        } else {
            0.0
        };
        let right_vol = if high_i + 1 < n {
            levels[high_i + 1].total
        } else {
            0.0
        };
        if left_vol <= f64::EPSILON && right_vol <= f64::EPSILON {
            break;
        }
        if left_vol >= right_vol && low_i > 0 {
            low_i -= 1;
            included += left_vol;
        } else if high_i + 1 < n {
            high_i += 1;
            included += right_vol;
        } else if low_i > 0 {
            low_i -= 1;
            included += levels[low_i].total;
        } else {
            break;
        }
    }

    let va_low_key = levels[low_i].key;
    let va_high_key = levels[high_i].key;

    let void_keys: HashSet<i64> = if levels.len() < 2 {
        HashSet::new()
    } else {
        let mut vols: Vec<f64> = levels.iter().map(|l| l.total).collect();
        vols.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let q = void_quantile.clamp(0.05, 0.5);
        let cutoff_idx = ((vols.len() as f64 - 1.0) * q).round() as usize;
        let cutoff_idx = cutoff_idx.min(vols.len().saturating_sub(1));
        let cutoff = vols[cutoff_idx];
        levels
            .iter()
            .filter(|l| l.total <= cutoff + f64::EPSILON)
            .map(|l| l.key)
            .collect()
    };

    Some(VpvrWindow {
        levels,
        poc_key,
        va_low_key,
        va_high_key,
        void_keys,
        total_volume,
        n_bars: candles.len(),
        wide_bar_approximation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candle_at(close: f64, vol: f64) -> Candle {
        Candle {
            time: String::new(),
            open: close,
            high: close,
            low: close,
            close,
            volume: vol,
            depth_snapshot: None,
            ofi_sum: 0.0,
            buy_vol_sum: vol * 0.5,
            sell_vol_sum: vol * 0.5,
            avg_spread_bps: 0.0,
            is_closed: true,
        }
    }

    #[test]
    fn single_price_bin_poc_va() {
        let candles = vec![
            candle_at(100.0, 10.0),
            candle_at(100.0, 20.0),
            candle_at(100.0, 5.0),
        ];
        let w = compute_vpvr_window(&candles, 1.0, 0.7, 0.25).expect("vpvr");
        assert_eq!(w.levels.len(), 1);
        assert_eq!(w.poc_key, 100);
        assert_eq!(w.va_low_key, 100);
        assert_eq!(w.va_high_key, 100);
        assert!(w.void_keys.is_empty());
    }

    #[test]
    fn va_expands_from_poc() {
        let mut a = candle_at(100.0, 10.0);
        a.high = 100.0;
        a.low = 100.0;
        let mut b = candle_at(101.0, 30.0);
        b.high = 101.0;
        b.low = 101.0;
        let mut c = candle_at(102.0, 5.0);
        c.high = 102.0;
        c.low = 102.0;
        let candles = vec![a, b, c];
        let w = compute_vpvr_window(&candles, 1.0, 0.7, 0.25).unwrap();
        assert_eq!(w.poc_key, 101);
        assert!(w.va_low_key <= 101 && w.va_high_key >= 101);
    }

    #[test]
    fn poc_tie_prefers_higher_key() {
        let candles = vec![candle_at(100.0, 10.0), candle_at(101.0, 10.0)];
        let w = compute_vpvr_window(&candles, 1.0, 0.7, 0.25).unwrap();
        assert_eq!(w.poc_key, 101);
    }

    #[test]
    fn wide_bar_sets_flag() {
        let mut wide = candle_at(100.0, 100.0);
        wide.high = 150.0;
        wide.low = 100.0;
        let w = compute_vpvr_window(&[wide], 0.01, 0.7, 0.25).unwrap();
        assert!(w.wide_bar_approximation);
    }

    #[test]
    fn no_volume_returns_none() {
        let c = candle_at(100.0, 0.0);
        assert!(compute_vpvr_window(&[c], 0.01, 0.7, 0.25).is_none());
    }

    fn candle_time(close: f64, vol: f64, time: &str) -> Candle {
        let mut c = candle_at(close, vol);
        c.time = time.to_string();
        c
    }

    #[test]
    fn ghost_day_range_respects_utc_midnight() {
        let all = vec![
            candle_time(100.0, 1.0, "2024-06-10 20:00:00"),
            candle_time(100.0, 1.0, "2024-06-10 21:00:00"),
            candle_time(101.0, 1.0, "2024-06-11 07:00:00"),
            candle_time(101.0, 1.0, "2024-06-11 08:00:00"),
        ];
        let r = ghost_day_inclusive_range(&all, 1).expect("range");
        assert_eq!(*r.start(), 0);
        assert_eq!(*r.end(), 1);
        let r2 = ghost_day_inclusive_range(&all, 3).expect("range2");
        assert_eq!(*r2.start(), 2);
        assert_eq!(*r2.end(), 3);
    }

    #[test]
    fn ghost_day_candles_subslice_matches_range() {
        let all = vec![
            candle_time(100.0, 5.0, "2024-01-02 10:00:00"),
            candle_time(100.0, 5.0, "2024-01-02 11:00:00"),
        ];
        let sl = ghost_day_candles(&all, 1).expect("slice");
        assert_eq!(sl.len(), 2);
    }
}
