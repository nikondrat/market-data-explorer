use chrono::{DateTime, TimeZone, Utc};

/// Parse time string to UTC DateTime.
pub fn parse_time_to_utc(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(Utc.from_utc_datetime(&naive));
    }
    None
}

/// Fallback, если `RealtimeCandleBuilder` ещё не дал свечу: точки viewport + опционально последняя live-точка.
/// Основной realtime-путь — `crate::realtime_candle::RealtimeCandleBuilder` из WS.
pub fn build_partial_candle_with_live(
    server_candles: &[crate::models::Candle],
    viewport_points: &[crate::models::MarketDataPoint],
    live: Option<&crate::models::MarketDataPoint>,
    live_ticker_filter: Option<&str>,
    interval_secs: u32,
) -> Option<crate::models::Candle> {
    let last_closed = server_candles.last()?;
    let last_closed_end_ms =
        parse_time_to_utc(&last_closed.time)?.timestamp_millis() + interval_secs as i64 * 1000;

    let mut partial_points: Vec<&crate::models::MarketDataPoint> = viewport_points
        .iter()
        .filter(|p| {
            p.time
                .as_deref()
                .and_then(parse_time_to_utc)
                .map(|t| t.timestamp_millis() >= last_closed_end_ms)
                .unwrap_or(false)
        })
        .collect();

    if let Some(l) = live {
        let ticker_ok = match (live_ticker_filter, l.ticker.as_deref()) {
            (Some(want), Some(got)) => want == got,
            _ => true,
        };
        if ticker_ok && l.mid_price.is_some() {
            let in_bucket = l
                .time
                .as_deref()
                .and_then(parse_time_to_utc)
                .map(|t| t.timestamp_millis() >= last_closed_end_ms)
                .unwrap_or(true);
            if in_bucket {
                partial_points.push(l);
            }
        }
    }

    if partial_points.is_empty() {
        return None;
    }

    let prices: Vec<f64> = partial_points.iter().filter_map(|p| p.mid_price).collect();
    if prices.is_empty() {
        return None;
    }

    let open = *prices.first()?;
    let close = *prices.last()?;
    let high = prices
        .iter()
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max)
        .max(open)
        .max(close);
    let low = prices
        .iter()
        .cloned()
        .fold(f64::INFINITY, f64::min)
        .min(open)
        .min(close);

    let bucket_start_ms = last_closed_end_ms;
    let time = chrono::DateTime::from_timestamp_millis(bucket_start_ms)?
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string();

    Some(crate::models::Candle {
        time,
        open,
        high,
        low,
        close,
        volume: 0.0,
        depth_snapshot: None,
        ofi_sum: 0.0,
        buy_vol_sum: 0.0,
        sell_vol_sum: 0.0,
        avg_spread_bps: 0.0,
        is_closed: false,
    })
}

/// Build a partial candle for playback animation.
///
/// When the timeline is playing and `current_time_ms` falls within the last server
/// candle's time bucket, this function rebuilds that candle from viewport ticks up to
/// `current_time_ms`. The caller should remove the last closed candle from the display
/// array and pass the result as `partial_candle` to CandleChart — it will render in
/// the same slot with the "forming" animation.
///
/// Returns `None` when:
/// - `server_candles` is empty
/// - `current_time_ms` is outside the last bucket (candle is already closed)
/// - No viewport ticks are available for that bucket yet
pub fn build_forming_candle_for_playback(
    server_candles: &[crate::models::Candle],
    viewport_data: &[crate::models::MarketDataPoint],
    current_time_ms: i64,
    interval_secs: u32,
) -> Option<crate::models::Candle> {
    let last_candle = server_candles.last()?;
    let bucket_start_ms = parse_time_to_utc(&last_candle.time)?.timestamp_millis();
    let bucket_end_ms = bucket_start_ms + interval_secs as i64 * 1000;

    // Only build partial when cursor is inside the last bucket.
    if current_time_ms < bucket_start_ms || current_time_ms >= bucket_end_ms {
        return None;
    }

    let prices: Vec<f64> = viewport_data
        .iter()
        .filter_map(|p| {
            let t = p
                .time
                .as_deref()
                .and_then(parse_time_to_utc)?
                .timestamp_millis();
            if t >= bucket_start_ms && t <= current_time_ms {
                p.mid_price
            } else {
                None
            }
        })
        .collect();

    if prices.is_empty() {
        return None;
    }

    let open = *prices.first()?;
    let close = *prices.last()?;
    let high = prices
        .iter()
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max)
        .max(open)
        .max(close);
    let low = prices
        .iter()
        .cloned()
        .fold(f64::INFINITY, f64::min)
        .min(open)
        .min(close);

    Some(crate::models::Candle {
        time: last_candle.time.clone(),
        open,
        high,
        low,
        close,
        volume: 0.0,
        depth_snapshot: None,
        ofi_sum: 0.0,
        buy_vol_sum: 0.0,
        sell_vol_sum: 0.0,
        avg_spread_bps: 0.0,
        is_closed: false,
    })
}
