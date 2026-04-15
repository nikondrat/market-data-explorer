//! Формирующаяся свеча **только из live WebSocket** (`LiveMarketPoint`).
//! Отличается от `build_forming_candle_for_playback`: там анимация по таймлайну из архива.
//!
//! Якорь бакета — последняя **закрытая** свеча LOD (`last_closed.time` = начало бакета);
//! текущий открытый бакет начинается в `last_closed_start + interval`.

use crate::models::{Candle, MarketDataPoint};
use crate::time_display::parse_utc;

pub struct RealtimeCandleBuilder {
    interval_secs: u32,
    /// `time` последней закрытой свечи с сервера (мс начала того бакета).
    last_closed_start_ms: i64,
    /// Начало бакета, который сейчас накапливаем (0 = ещё не было точки).
    active_bucket_start_ms: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
    /// Был ли хотя бы один успешный `apply_point` для текущего `active_bucket_start_ms`.
    has_ohlc: bool,
}

impl RealtimeCandleBuilder {
    pub fn new(interval_secs: u32) -> Self {
        Self {
            interval_secs,
            last_closed_start_ms: 0,
            active_bucket_start_ms: 0,
            open: 0.0,
            high: f64::NEG_INFINITY,
            low: f64::INFINITY,
            close: 0.0,
            volume: 0.0,
            has_ohlc: false,
        }
    }

    /// Обновить якорь от последней закрытой свечи API (перед каждым `apply_point`).
    pub fn sync_from_last_closed(&mut self, last_closed: &Candle, interval_secs: u32) {
        self.interval_secs = interval_secs;
        let Some(last_start) = parse_utc(&last_closed.time).map(|t| t.timestamp_millis()) else {
            return;
        };
        if last_start != self.last_closed_start_ms {
            self.last_closed_start_ms = last_start;
            self.has_ohlc = false;
            self.active_bucket_start_ms = 0;
            self.high = f64::NEG_INFINITY;
            self.low = f64::INFINITY;
        }
    }

    /// Цена: `mid_price`; для сделки в JSON уже кладётся в `mid_price`.
    pub fn apply_point(&mut self, pt: &MarketDataPoint) {
        let Some(price) = pt.mid_price else {
            return;
        };
        let Some(t_ms) = pt
            .time
            .as_deref()
            .and_then(|s| parse_utc(s).map(|t| t.timestamp_millis()))
        else {
            return;
        };
        let interval_ms = self.interval_secs as i64 * 1000;
        if interval_ms <= 0 {
            return;
        }

        let rel = t_ms - self.last_closed_start_ms;
        let bucket_idx = rel.div_euclid(interval_ms);
        // bucket_idx 0 = бакет последней закрытой свечи; live нужен >= 1
        if bucket_idx < 1 {
            return;
        }
        let bucket_start_ms = self.last_closed_start_ms + bucket_idx * interval_ms;

        if !self.has_ohlc || bucket_start_ms != self.active_bucket_start_ms {
            self.active_bucket_start_ms = bucket_start_ms;
            self.open = price;
            self.high = price;
            self.low = price;
            self.close = price;
            self.has_ohlc = true;
        } else {
            self.high = self.high.max(price);
            self.low = self.low.min(price);
            self.close = price;
        }
    }

    pub fn current(&self) -> Option<Candle> {
        if !self.has_ohlc {
            return None;
        }
        let time = chrono::DateTime::from_timestamp_millis(self.active_bucket_start_ms)?
            .format("%Y-%m-%dT%H:%M:%S%.3fZ")
            .to_string();
        Some(Candle {
            time,
            open: self.open,
            high: self.high,
            low: self.low,
            close: self.close,
            volume: self.volume,
            depth_snapshot: None,
            ofi_sum: 0.0,
            buy_vol_sum: 0.0,
            sell_vol_sum: 0.0,
            avg_spread_bps: 0.0,
            is_closed: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::MarketDataPoint;

    fn pt(time: &str, mid: f64) -> MarketDataPoint {
        MarketDataPoint {
            time: Some(time.to_string()),
            mid_price: Some(mid),
            ..Default::default()
        }
    }

    fn closed_candle(time: &str) -> Candle {
        Candle {
            time: time.to_string(),
            open: 100.0,
            high: 101.0,
            low: 99.0,
            close: 100.5,
            volume: 1.0,
            depth_snapshot: None,
            ofi_sum: 0.0,
            buy_vol_sum: 0.0,
            sell_vol_sum: 0.0,
            avg_spread_bps: 0.0,
            is_closed: true,
        }
    }

    #[test]
    fn single_tick_ohlc_equal() {
        let last = closed_candle("2025-03-20T17:30:00.000Z");
        let mut b = RealtimeCandleBuilder::new(300);
        b.sync_from_last_closed(&last, 300);
        b.apply_point(&pt("2025-03-20T17:35:00.000Z", 60.11));
        let c = b.current().unwrap();
        assert!((c.open - 60.11).abs() < 1e-9);
        assert!((c.high - 60.11).abs() < 1e-9);
        assert!((c.low - 60.11).abs() < 1e-9);
        assert!((c.close - 60.11).abs() < 1e-9);
    }

    #[test]
    fn high_low_track_multiple_ticks_same_bucket() {
        let last = closed_candle("2025-03-20T17:30:00.000Z");
        let mut b = RealtimeCandleBuilder::new(300);
        b.sync_from_last_closed(&last, 300);
        b.apply_point(&pt("2025-03-20T17:35:10.000Z", 60.0));
        b.apply_point(&pt("2025-03-20T17:35:20.000Z", 61.0));
        b.apply_point(&pt("2025-03-20T17:35:30.000Z", 59.5));
        let c = b.current().unwrap();
        assert!((c.open - 60.0).abs() < 1e-9);
        assert!((c.close - 59.5).abs() < 1e-9);
        assert!((c.high - 61.0).abs() < 1e-9);
        assert!((c.low - 59.5).abs() < 1e-9);
    }

    #[test]
    fn new_bucket_after_interval_roll() {
        let last = closed_candle("2025-03-20T17:30:00.000Z");
        let mut b = RealtimeCandleBuilder::new(300);
        b.sync_from_last_closed(&last, 300);
        b.apply_point(&pt("2025-03-20T17:35:00.000Z", 60.0));
        b.apply_point(&pt("2025-03-20T17:40:00.000Z", 61.0));
        let c = b.current().unwrap();
        assert!(c.time.starts_with("2025-03-20T17:40:00"));
        assert!((c.open - 61.0).abs() < 1e-9);
    }

    #[test]
    fn skip_points_in_closed_bucket() {
        let last = closed_candle("2025-03-20T17:30:00.000Z");
        let mut b = RealtimeCandleBuilder::new(300);
        b.sync_from_last_closed(&last, 300);
        b.apply_point(&pt("2025-03-20T17:32:00.000Z", 59.0));
        assert!(b.current().is_none());
    }
}
