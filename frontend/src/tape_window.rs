//! Half-open trade window [t_k, t_{k+1}) aligned to viewport rows (design spec).

use crate::models::MarketDataPoint;
use crate::time_display::parse_utc;

/// Лента тиков в Explorer — только на коротких ТФ (микроструктура / согласованность с бакетом свечи).
/// Стакан глубины показывается на всех интервалах (агрегат по выбранной свече/точке).
pub const EXPLORER_MICROSTRUCTURE_MAX_INTERVAL_SECS: u32 = 30;

#[inline]
pub fn explorer_microstructure_panels_visible(candle_interval_secs: u32) -> bool {
    candle_interval_secs > 0 && candle_interval_secs <= EXPLORER_MICROSTRUCTURE_MAX_INTERVAL_SECS
}

/// Max rows to request for long windows (drill-down / wide ranges). Backend returns the **tail**
/// (newest trades in `[from, to)`), so the list stays aligned with the right edge of the chart.
const TAPE_LIMIT_WIDE_RANGE: usize = 450;
const TAPE_LIMIT_MEDIUM_RANGE: usize = 1200;
const TAPE_LIMIT_SHORT_RANGE: usize = 3000;

/// Upper bound for API `limit` (backend caps at 10_000).
pub fn tape_fetch_limit_for_range_ms(range_ms: i64) -> usize {
    if range_ms <= 0 {
        return TAPE_LIMIT_SHORT_RANGE;
    }
    let minutes = range_ms / 60_000;
    match minutes {
        0..=20 => TAPE_LIMIT_SHORT_RANGE,
        21..=60 => TAPE_LIMIT_MEDIUM_RANGE,
        _ => TAPE_LIMIT_WIDE_RANGE,
    }
}

/// Half-open candle bucket `[floor(anchor_ms, iv), floor+iv)` in UTC ms (same rule as viewport-row bucket).
pub fn tape_bucket_bounds_ms(anchor_ms: i64, candle_interval_secs: u32) -> Option<(i64, i64)> {
    if candle_interval_secs == 0 {
        return None;
    }
    let iv = (candle_interval_secs as i64).saturating_mul(1000);
    if iv <= 0 {
        return None;
    }
    let t_from = anchor_ms.div_euclid(iv).saturating_mul(iv);
    let t_to = t_from.saturating_add(iv);
    if t_to <= t_from {
        return None;
    }
    Some((t_from, t_to))
}

/// Окно для загрузки ленты: **бакет свечи** `[floor(t_k, iv), floor+iv)` в UTC ms, если задан
/// `candle_interval_secs > 0`. Так объём на 30s-свече согласуется с тиками за тот же интервал;
/// иначе полуинтервал между двумя точками viewport (§4 spec).
pub fn tape_fetch_bounds_ms(
    data: &[MarketDataPoint],
    idx: usize,
    candle_interval_secs: u32,
) -> Option<(i64, i64)> {
    let row = data.get(idx)?;
    let t_k = point_time_ms(row)?;
    if candle_interval_secs > 0 {
        if let Some(b) = tape_bucket_bounds_ms(t_k, candle_interval_secs) {
            return Some(b);
        }
    }
    frame_time_bounds_ms(data, idx)
}

/// UTC bounds in milliseconds for trades: `[from, to)` matching spec §4 (между соседними строками viewport).
pub fn frame_time_bounds_ms(data: &[MarketDataPoint], idx: usize) -> Option<(i64, i64)> {
    let row = data.get(idx)?;
    let t_k = point_time_ms(row)?;
    let t_k1 = if idx + 1 < data.len() {
        point_time_ms(data.get(idx + 1)?)?
    } else {
        t_k + median_step_ms(data).max(1)
    };
    if t_k1 <= t_k {
        return None;
    }
    Some((t_k, t_k1))
}

fn point_time_ms(p: &MarketDataPoint) -> Option<i64> {
    let s = p.time.as_deref()?;
    parse_utc(s).map(|dt| dt.timestamp_millis())
}

/// Median positive delta between consecutive row times (fallback 60_000 ms).
pub fn median_step_ms(data: &[MarketDataPoint]) -> i64 {
    if data.len() < 2 {
        return 60_000;
    }
    let mut deltas: Vec<i64> = Vec::new();
    for w in data.windows(2) {
        if let (Some(a), Some(b)) = (point_time_ms(&w[0]), point_time_ms(&w[1])) {
            let d = b - a;
            if d > 0 {
                deltas.push(d);
            }
        }
    }
    if deltas.is_empty() {
        return 60_000;
    }
    deltas.sort_unstable();
    deltas[deltas.len() / 2]
}

/// Index into `data` minimizing |t_row - t_trade|; tie-break: prefer the largest `t_row` with `t_row <= t_trade`, else smallest `t_row` among ties.
pub fn nearest_data_index_for_time_ms(data: &[MarketDataPoint], t_trade_ms: i64) -> Option<usize> {
    let mut candidates: Vec<(usize, i64, i64)> = Vec::new();
    for (i, p) in data.iter().enumerate() {
        let Some(t) = point_time_ms(p) else { continue };
        let d = (t - t_trade_ms).abs();
        candidates.push((i, t, d));
    }
    if candidates.is_empty() {
        return None;
    }
    let min_d = candidates.iter().map(|c| c.2).min().unwrap();
    let ties: Vec<_> = candidates.into_iter().filter(|c| c.2 == min_d).collect();
    let before: Vec<_> = ties.iter().filter(|c| c.1 <= t_trade_ms).collect();
    if let Some(best) = before.iter().max_by_key(|c| c.1) {
        return Some(best.0);
    }
    ties.iter().min_by_key(|c| c.1).map(|c| c.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(time: &str) -> MarketDataPoint {
        MarketDataPoint {
            time: Some(time.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn frame_bounds_half_open() {
        let data = vec![
            pt("2024-04-03T14:00:00.000Z"),
            pt("2024-04-03T14:00:01.000Z"),
        ];
        let (a, b) = frame_time_bounds_ms(&data, 0).unwrap();
        assert_eq!(
            a,
            chrono::DateTime::parse_from_rfc3339("2024-04-03T14:00:00.000Z")
                .unwrap()
                .timestamp_millis()
        );
        assert_eq!(
            b,
            chrono::DateTime::parse_from_rfc3339("2024-04-03T14:00:01.000Z")
                .unwrap()
                .timestamp_millis()
        );
    }

    #[test]
    fn tape_bucket_matches_row_bucket() {
        let ms = chrono::DateTime::parse_from_rfc3339("2024-04-08T06:37:45.500Z")
            .unwrap()
            .timestamp_millis();
        let (a, b) = tape_bucket_bounds_ms(ms, 30).unwrap();
        let t063730 = chrono::DateTime::parse_from_rfc3339("2024-04-08T06:37:30.000Z")
            .unwrap()
            .timestamp_millis();
        let t063800 = chrono::DateTime::parse_from_rfc3339("2024-04-08T06:38:00.000Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(a, t063730);
        assert_eq!(b, t063800);
    }

    #[test]
    fn tape_fetch_aligns_to_candle_bucket() {
        let data = vec![pt("2024-04-08T06:37:45.500Z")]; // UTC; 30s bucket 06:37:30..06:38:00
        let (a, b) = tape_fetch_bounds_ms(&data, 0, 30).unwrap();
        let t063730 = chrono::DateTime::parse_from_rfc3339("2024-04-08T06:37:30.000Z")
            .unwrap()
            .timestamp_millis();
        let t063800 = chrono::DateTime::parse_from_rfc3339("2024-04-08T06:38:00.000Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(a, t063730);
        assert_eq!(b, t063800);
    }

    #[test]
    fn tape_fetch_limit_tiers_by_range() {
        assert_eq!(tape_fetch_limit_for_range_ms(10 * 60_000), 3000);
        assert_eq!(tape_fetch_limit_for_range_ms(45 * 60_000), 1200);
        assert_eq!(tape_fetch_limit_for_range_ms(120 * 60_000), 450);
    }

    #[test]
    fn microstructure_gate_30s() {
        assert!(explorer_microstructure_panels_visible(30));
        assert!(explorer_microstructure_panels_visible(5));
        assert!(!explorer_microstructure_panels_visible(60));
        assert!(!explorer_microstructure_panels_visible(900));
    }

    #[test]
    fn nearest_prefers_not_after_trade_when_tie() {
        let data = vec![
            pt("2024-04-03T14:00:00.000Z"),
            pt("2024-04-03T14:00:02.000Z"),
        ];
        let mid = chrono::DateTime::parse_from_rfc3339("2024-04-03T14:00:01.000Z")
            .unwrap()
            .timestamp_millis();
        let i = nearest_data_index_for_time_ms(&data, mid).unwrap();
        assert!(i <= 1);
    }
}
