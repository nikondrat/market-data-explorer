/// Технические индикаторы на Rust для высокой производительности.
use anyhow::Result;
use rust_decimal::prelude::*;
use rust_decimal_macros::dec;

/// Вычисляет RSI (Relative Strength Index).
pub fn calculate_rsi(prices: Vec<f64>, period: usize) -> Result<Vec<f64>> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices_dec.len() < period + 1 {
        return Ok(vec![]);
    }

    let mut rsi_values = Vec::with_capacity(prices_dec.len() - period);
    let mut avg_gain = dec!(0);
    let mut avg_loss = dec!(0);
    
    for j in 1..=period {
        let chg = prices_dec[j] - prices_dec[j - 1];
        if chg > dec!(0) { avg_gain += chg; } else { avg_loss += -chg; }
    }
    
    let period_dec = Decimal::from_usize(period).unwrap_or(dec!(14));
    avg_gain /= period_dec;
    avg_loss /= period_dec;
    
    if avg_loss.is_zero() { rsi_values.push(100.0); } else {
        let rs = (avg_gain / avg_loss).to_f64().unwrap_or(0.0);
        rsi_values.push(100.0 - (100.0 / (1.0 + rs)));
    }
    
    let period_minus_1 = Decimal::from_usize(period - 1).unwrap_or(dec!(13));
    
    for i in period + 1..prices_dec.len() {
        let change = prices_dec[i] - prices_dec[i - 1];
        let current_gain = if change > dec!(0) { change } else { dec!(0) };
        let current_loss = if change < dec!(0) { -change } else { dec!(0) };
        
        avg_gain = (avg_gain * period_minus_1 + current_gain) / period_dec;
        avg_loss = (avg_loss * period_minus_1 + current_loss) / period_dec;
        
        if avg_loss.is_zero() { rsi_values.push(100.0); } else {
            let rs = (avg_gain / avg_loss).to_f64().unwrap_or(0.0);
            rsi_values.push(100.0 - (100.0 / (1.0 + rs)));
        }
    }
    Ok(rsi_values)
}

/// Вычисляет MACD.
pub fn calculate_macd(
    prices: Vec<f64>,
    fast_period: usize,
    slow_period: usize,
    signal_period: usize,
) -> Result<(Vec<f64>, Vec<f64>, Vec<f64>)> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices_dec.len() < slow_period + signal_period {
        return Ok((vec![], vec![], vec![]));
    }
    let fast_ema = calculate_ema(&prices_dec, fast_period);
    let slow_ema = calculate_ema(&prices_dec, slow_period);
    let mut macd_line = Vec::new();
    let min_len = fast_ema.len().min(slow_ema.len());
    let offset = fast_ema.len() - min_len;
    for i in 0..min_len { 
        let val = (fast_ema[offset + i] - slow_ema[i]).to_f64().unwrap_or(0.0);
        macd_line.push(val); 
    }
    
    let macd_line_dec: Vec<Decimal> = macd_line.iter().map(|&x| Decimal::from_f64(x).unwrap_or_default()).collect();
    let signal_line_dec = calculate_ema(&macd_line_dec, signal_period);
    let signal_line: Vec<f64> = signal_line_dec.iter().map(|&x| x.to_f64().unwrap_or(0.0)).collect();
    
    let mut histogram = Vec::new();
    let signal_offset = macd_line.len() - signal_line.len();
    for i in 0..signal_line.len() { histogram.push(macd_line[signal_offset + i] - signal_line[i]); }
    Ok((macd_line, signal_line, histogram))
}

/// Вычисляет Bollinger Bands.
pub fn calculate_bollinger_bands(
    prices: Vec<f64>,
    period: usize,
    num_std: f64,
) -> Result<(Vec<f64>, Vec<f64>, Vec<f64>)> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices_dec.len() < period {
        return Ok((vec![], vec![], vec![]));
    }
    let mut upper_band = Vec::new();
    let mut middle_band = Vec::new();
    let mut lower_band = Vec::new();
    for i in period - 1..prices_dec.len() {
        let window = &prices_dec[i + 1 - period..=i];
        let mean: Decimal = window.iter().sum::<Decimal>() / Decimal::from_usize(period).unwrap_or(dec!(20));
        let mean_f64 = mean.to_f64().unwrap_or(0.0);
        let variance: f64 = window.iter().map(|&x| (x.to_f64().unwrap_or(0.0) - mean_f64).powi(2)).sum::<f64>() / period as f64;
        let std_dev = variance.sqrt();
        middle_band.push(mean_f64);
        upper_band.push(mean_f64 + num_std * std_dev);
        lower_band.push(mean_f64 - num_std * std_dev);
    }
    Ok((upper_band, middle_band, lower_band))
}

/// Вычисляет экспоненциальное скользящее среднее (EMA).
fn calculate_ema(prices: &[Decimal], period: usize) -> Vec<Decimal> {
    if prices.len() < period { return vec![]; }
    let period_dec = Decimal::from_usize(period).unwrap_or(dec!(1));
    let multiplier = dec!(2) / (period_dec + dec!(1));
    let mut ema = Vec::with_capacity(prices.len() - period + 1);
    
    let first_sma: Decimal = prices[0..period].iter().sum::<Decimal>() / period_dec;
    ema.push(first_sma);
    
    for i in period..prices.len() {
        let prev_ema = *ema.last().expect("EMA vector should not be empty");
        let current_ema = (prices[i] - prev_ema) * multiplier + prev_ema;
        ema.push(current_ema);
    }
    ema
}

/// Находит уровни поддержки и сопротивления.
pub fn find_support_resistance(prices: Vec<f64>, window: usize) -> Result<(Vec<f64>, Vec<f64>)> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices_dec.len() < window * 2 { return Ok((vec![], vec![])); }
    let mut support_levels = Vec::new();
    let mut resistance_levels = Vec::new();
    for i in window..prices_dec.len() - window {
        let current_price = prices_dec[i];
        let mut is_local_min = true;
        let mut is_local_max = true;
        for j in (i - window)..i {
            if prices_dec[j] < current_price { is_local_min = false; }
            if prices_dec[j] > current_price { is_local_max = false; }
        }
        for j in (i + 1)..=(i + window) {
            if j < prices_dec.len() {
                if prices_dec[j] < current_price { is_local_min = false; }
                if prices_dec[j] > current_price { is_local_max = false; }
            }
        }
        if is_local_min { support_levels.push(current_price.to_f64().unwrap_or(0.0)); }
        if is_local_max { resistance_levels.push(current_price.to_f64().unwrap_or(0.0)); }
    }
    Ok((support_levels, resistance_levels))
}

/// Распознает паттерны свечей.
pub fn detect_candle_patterns(
    opens: Vec<f64>,
    highs: Vec<f64>,
    lows: Vec<f64>,
    closes: Vec<f64>,
) -> Result<Vec<(usize, String)>> {
    let opens_dec: Vec<Decimal> = opens.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let highs_dec: Vec<Decimal> = highs.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let lows_dec: Vec<Decimal> = lows.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let closes_dec: Vec<Decimal> = closes.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    
    if opens_dec.len() != highs_dec.len() || opens_dec.len() != lows_dec.len() || opens_dec.len() != closes_dec.len() { return Ok(vec![]); }
    let mut patterns = Vec::new();
    for i in 1..opens_dec.len() {
        let body_size = (closes_dec[i] - opens_dec[i]).abs();
        let total_range = highs_dec[i] - lows_dec[i];
        if total_range > dec!(0) && (body_size / total_range).to_f64().unwrap_or(1.0) < 0.3 && (opens_dec[i].min(closes_dec[i]) - lows_dec[i]) > body_size * dec!(2.0) {
            patterns.push((i, "hammer".to_string()));
        }
        if total_range > dec!(0) && (body_size / total_range).to_f64().unwrap_or(1.0) < 0.3 && (highs_dec[i] - opens_dec[i].max(closes_dec[i])) > body_size * dec!(2.0) {
            patterns.push((i, "inverted_hammer".to_string()));
        }
        if i > 0 {
            if closes_dec[i-1] < opens_dec[i-1] && closes_dec[i] > opens_dec[i] && opens_dec[i] < closes_dec[i-1] && closes_dec[i] > opens_dec[i-1] {
                patterns.push((i, "bullish_engulfing".to_string()));
            }
            if closes_dec[i-1] > opens_dec[i-1] && closes_dec[i] < opens_dec[i] && opens_dec[i] > closes_dec[i-1] && closes_dec[i] < opens_dec[i-1] {
                patterns.push((i, "bearish_engulfing".to_string()));
            }
        }
    }
    Ok(patterns)
}

/// Вычисляет VWAP.
pub fn calculate_vwap(prices: Vec<f64>, volumes: Vec<f64>) -> Result<Vec<f64>> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let volumes_dec: Vec<Decimal> = volumes.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let n = prices_dec.len().min(volumes_dec.len());
    if n == 0 { return Ok(vec![]); }
    let mut vwap_values = Vec::with_capacity(n);
    let mut cumulative_pv = dec!(0);
    let mut cumulative_v = dec!(0);
    for i in 0..n {
        cumulative_pv += prices_dec[i] * volumes_dec[i];
        cumulative_v += volumes_dec[i];
        if cumulative_v.is_zero() { vwap_values.push(prices_dec[i].to_f64().unwrap_or(0.0)); } else { vwap_values.push((cumulative_pv / cumulative_v).to_f64().unwrap_or(0.0)); }
    }
    Ok(vwap_values)
}

/// Вычисляет Rolling Z-Score.
pub fn calculate_zscore(values: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    let values_dec: Vec<Decimal> = values.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if values_dec.len() < window { return Ok(vec![0.0; values_dec.len()]); }
    let mut zscores = Vec::with_capacity(values_dec.len());
    for _ in 0..window - 1 { zscores.push(0.0); }
    let window_dec = Decimal::from_usize(window).unwrap_or(dec!(1));
    for i in window - 1..values_dec.len() {
        let subset = &values_dec[i + 1 - window..=i];
        let mean: Decimal = subset.iter().sum::<Decimal>() / window_dec;
        let mean_f64 = mean.to_f64().unwrap_or(0.0);
        let variance: f64 = subset.iter().map(|&x| (x.to_f64().unwrap_or(0.0) - mean_f64).powi(2)).sum::<f64>() / window as f64;
        let std_dev = variance.sqrt();
        if std_dev == 0.0 { zscores.push(0.0); } else { zscores.push((values_dec[i].to_f64().unwrap_or(0.0) - mean_f64) / std_dev); }
    }
    Ok(zscores)
}

/// Вычисляет OBI Velocity (скорость изменения дисбаланса).
pub fn calculate_obi_velocity(obi_values: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    if obi_values.len() < window { return Ok(vec![0.0; obi_values.len()]); }
    let mut velocity = Vec::with_capacity(obi_values.len());
    for _ in 0..window { velocity.push(0.0); }
    for i in window..obi_values.len() {
        velocity.push(obi_values[i] - obi_values[i - window]);
    }
    Ok(velocity)
}

/// Вычисляет Sector Momentum (среднее движение группы тикеров).
pub fn calculate_sector_momentum(returns: Vec<Vec<f64>>) -> Result<Vec<f64>> {
    if returns.is_empty() { return Ok(vec![]); }
    let n = returns[0].len();
    let mut momentum = Vec::with_capacity(n);
    for i in 0..n {
        let mut sum = 0.0;
        let mut count = 0;
        for ticker_rets in &returns {
            if i < ticker_rets.len() {
                sum += ticker_rets[i];
                count += 1;
            }
        }
        momentum.push(if count > 0 { sum / count as f64 } else { 0.0 });
    }
    Ok(momentum)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rsi_calculation() {
        let prices = vec![100.0, 101.0, 102.0, 101.0, 100.0, 99.0, 98.0, 99.0, 100.0, 101.0, 102.0, 103.0, 104.0, 105.0, 106.0];
        let rsi = calculate_rsi(prices, 14).unwrap();
        assert!(!rsi.is_empty());
    }
}
