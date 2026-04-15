/// Вспомогательные вычисления на Rust.
use anyhow::Result;
use rust_decimal::prelude::*;

pub mod orderbook;
pub use orderbook::*;
pub mod costs;
pub use costs::BacktestCosts;
pub mod indicators;
pub use indicators::*;
pub mod imbalance;
pub use imbalance::*;
pub mod depth_heatmap_scale;
pub use depth_heatmap_scale::*;

/// Векторизованная сумма массива.
pub fn vectorized_sum(values_f: Vec<f64>) -> Result<f64> {
    let values: Vec<Decimal> = values_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    Ok(values.iter().sum::<Decimal>().to_f64().unwrap_or(0.0))
}

/// Статистика Велфорда для онлайн-расчета среднего и стандартного отклонения.
#[derive(Clone, Debug)]
pub struct WelfordStats {
    pub count: u64,
    pub mean: f64,
    pub m2: f64,
    pub decay: f64,
}

impl Default for WelfordStats {
    fn default() -> Self {
        Self::new(0.999)
    }
}

impl WelfordStats {
    pub fn new(decay: f64) -> Self {
        Self {
            count: 0,
            mean: 0.0,
            m2: 0.0,
            decay,
        }
    }

    pub fn update(&mut self, val: f64) {
        if val.is_nan() || val.is_infinite() { return; }
        let decay = self.decay;
        self.mean = if self.count == 0 { val } else { self.mean * decay + val * (1.0 - decay) };
        let delta = val - self.mean;
        self.m2 = if self.count == 0 { 0.0 } else { self.m2 * decay + delta * delta * (1.0 - decay) };
        if self.count < 1000 { self.count += 1; }
    }

    pub fn std_dev(&self) -> f64 {
        if self.count < 2 { return 0.0; }
        self.m2.sqrt()
    }

    pub fn z_score(&self, val: f64) -> f64 {
        let sd = self.std_dev();
        let min_sd = self.mean.abs() * 0.05 + 0.00001; 
        let sd_capped = sd.max(min_sd);
        (val - self.mean) / sd_capped
    }
}

/// Вычисляет Sharpe ratio.
pub fn calculate_sharpe_ratio(returns: Vec<f64>, risk_free_rate: f64) -> Result<f64> {
    if returns.is_empty() { return Ok(0.0); }
    let mean_return: f64 = returns.iter().sum::<f64>() / returns.len() as f64;
    let excess_return = mean_return - risk_free_rate;
    if returns.len() < 2 { return Ok(0.0); }
    let variance: f64 = returns.iter().map(|r| { let diff = r - mean_return; diff * diff }).sum::<f64>() / (returns.len() - 1) as f64;
    let std_dev = variance.sqrt();
    if std_dev == 0.0 { return Ok(0.0); }
    let annualized_return = excess_return * 252.0;
    let annualized_std = std_dev * (252.0_f64).sqrt();
    Ok(annualized_return / annualized_std)
}

/// Вычисляет Sortino ratio.
pub fn calculate_sortino_ratio(returns: Vec<f64>, risk_free_rate: f64) -> Result<f64> {
    if returns.is_empty() { return Ok(0.0); }
    let mean_return: f64 = returns.iter().sum::<f64>() / returns.len() as f64;
    let excess_return = mean_return - risk_free_rate;
    if returns.len() < 2 { return Ok(0.0); }
    let downside_variance: f64 = returns.iter().map(|r| { let diff = r - risk_free_rate; if diff < 0.0 { diff * diff } else { 0.0 } }).sum::<f64>() / (returns.len() - 1) as f64;
    let downside_std = downside_variance.sqrt();
    if downside_std == 0.0 { return Ok(0.0); }
    let annualized_return = excess_return * 252.0;
    let annualized_downside_std = downside_std * (252.0_f64).sqrt();
    Ok(annualized_return / annualized_downside_std)
}

/// Вычисляет максимальную просадку (max drawdown).
pub fn calculate_max_drawdown(equity_curve_f: Vec<f64>) -> Result<f64> {
    let equity_curve: Vec<Decimal> = equity_curve_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if equity_curve.is_empty() { return Ok(0.0); }
    let mut max_drawdown = 0.0;
    let mut peak = equity_curve[0];
    for &value in equity_curve.iter() {
        if value > peak { peak = value; }
        if !peak.is_zero() {
            let drawdown = ((peak - value) / peak).to_f64().unwrap_or(0.0);
            if drawdown > max_drawdown { max_drawdown = drawdown; }
        }
    }
    Ok(max_drawdown)
}

/// Вычисляет forward-looking движения.
pub fn calculate_forward_movements(
    closes_f: Vec<f64>,
    highs_f: Vec<f64>,
    lows_f: Vec<f64>,
    horizon: usize,
) -> Result<(Vec<f64>, Vec<f64>, Vec<usize>, Vec<usize>)> {
    let closes: Vec<Decimal> = closes_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let highs: Vec<Decimal> = highs_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let lows: Vec<Decimal> = lows_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let min_len = closes.len().min(highs.len()).min(lows.len());
    if min_len < horizon + 1 { return Ok((vec![], vec![], vec![], vec![])); }
    let n = min_len - horizon;
    let mut max_up_prices = Vec::with_capacity(n);
    let mut min_down_prices = Vec::with_capacity(n);
    let mut bars_to_max = Vec::with_capacity(n);
    let mut bars_to_min = Vec::with_capacity(n);
    for i in 0..n {
        let future_highs = &highs[i + 1..i + horizon + 1];
        let future_lows = &lows[i + 1..i + horizon + 1];
        if future_highs.is_empty() || future_lows.is_empty() {
            max_up_prices.push(closes[i].to_f64().unwrap_or(0.0));
            min_down_prices.push(closes[i].to_f64().unwrap_or(0.0));
            bars_to_max.push(0); bars_to_min.push(0); continue;
        }
        let mut max_high = future_highs[0]; let mut max_idx = 0;
        for (idx, &high) in future_highs.iter().enumerate() { if high > max_high { max_high = high; max_idx = idx; } }
        let mut min_low = future_lows[0]; let mut min_idx = 0;
        for (idx, &low) in future_lows.iter().enumerate() { if low < min_low { min_low = low; min_idx = idx; } }
        max_up_prices.push(max_high.to_f64().unwrap_or(0.0));
        min_down_prices.push(min_low.to_f64().unwrap_or(0.0));
        bars_to_max.push(max_idx + 1); bars_to_min.push(min_idx + 1);
    }
    Ok((max_up_prices, min_down_prices, bars_to_max, bars_to_min))
}

/// Вычисляет экстремумы в окнах.
pub fn calculate_window_extremes(
    highs_f: Vec<f64>,
    lows_f: Vec<f64>,
    start_idxs: Vec<usize>,
    end_idxs: Vec<usize>,
    is_up: bool,
) -> Result<(Vec<f64>, Vec<usize>)> {
    let highs: Vec<Decimal> = highs_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let lows: Vec<Decimal> = lows_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let n = start_idxs.len().min(end_idxs.len());
    let mut extreme_prices = Vec::with_capacity(n);
    let mut extreme_idxs = Vec::with_capacity(n);
    for i in 0..n {
        let start = start_idxs[i]; let end = end_idxs[i];
        if start >= end || end > highs.len() { extreme_prices.push(0.0); extreme_idxs.push(0); continue; }
        if is_up {
            let window = &lows[start..end]; let mut min_val = window[0]; let mut min_idx = 0;
            for (idx, &val) in window.iter().enumerate() { if val < min_val { min_val = val; min_idx = idx; } }
            extreme_prices.push(min_val.to_f64().unwrap_or(0.0)); extreme_idxs.push(start + min_idx);
        } else {
            let window = &highs[start..end]; let mut max_val = window[0]; let mut max_idx = 0;
            for (idx, &val) in window.iter().enumerate() { if val > max_val { max_val = val; max_idx = idx; } }
            extreme_prices.push(max_val.to_f64().unwrap_or(0.0)); extreme_idxs.push(start + max_idx);
        }
    }
    Ok((extreme_prices, extreme_idxs))
}

/// Вычисляет forward-looking движения (LEGACY версия).
pub fn calculate_forward_movements_legacy(
    prices_f: Vec<f64>,
    horizon: usize,
) -> Result<(Vec<f64>, Vec<f64>, Vec<usize>, Vec<usize>)> {
    let prices: Vec<Decimal> = prices_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices.len() < horizon + 1 { return Ok((vec![], vec![], vec![], vec![])); }
    let n = prices.len() - horizon;
    let mut max_up_prices = Vec::with_capacity(n);
    let mut min_down_prices = Vec::with_capacity(n);
    let mut bars_to_max = Vec::with_capacity(n);
    let mut bars_to_min = Vec::with_capacity(n);
    for i in 0..n {
        let future_window = &prices[i + 1..i + horizon + 1];
        if future_window.is_empty() {
            max_up_prices.push(prices[i].to_f64().unwrap_or(0.0));
            min_down_prices.push(prices[i].to_f64().unwrap_or(0.0));
            bars_to_max.push(0); bars_to_min.push(0); continue;
        }
        let mut max_price = future_window[0]; let mut min_price = future_window[0];
        let mut max_idx = 0; let mut min_idx = 0;
        for (idx, &price) in future_window.iter().enumerate() {
            if price > max_price { max_price = price; max_idx = idx; }
            if price < min_price { min_price = price; min_idx = idx; }
        }
        max_up_prices.push(max_price.to_f64().unwrap_or(0.0));
        min_down_prices.push(min_price.to_f64().unwrap_or(0.0));
        bars_to_max.push(max_idx + 1); bars_to_min.push(min_idx + 1);
    }
    Ok((max_up_prices, min_down_prices, bars_to_max, bars_to_min))
}

/// Вычисляет статистику окон после максимума.
pub fn calculate_after_peak_stats(
    highs_f: Vec<f64>,
    lows_f: Vec<f64>,
    closes_f: Vec<f64>,
    max_idxs: Vec<usize>,
    final_idxs: Vec<usize>,
) -> Result<(Vec<f64>, Vec<f64>, Vec<f64>)> {
    let highs: Vec<Decimal> = highs_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let lows: Vec<Decimal> = lows_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let closes: Vec<Decimal> = closes_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if max_idxs.len() != final_idxs.len() { return Ok((vec![], vec![], vec![])); }
    let n = max_idxs.len();
    let mut max_after_peak = Vec::with_capacity(n);
    let mut min_after_peak = Vec::with_capacity(n);
    let mut final_prices = Vec::with_capacity(n);
    for i in 0..n {
        let max_idx = max_idxs[i]; let final_idx = final_idxs[i];
        if max_idx >= highs.len() || final_idx > highs.len() || final_idx <= max_idx + 1 {
            max_after_peak.push(highs[max_idx.min(highs.len() - 1)].to_f64().unwrap_or(0.0));
            min_after_peak.push(lows[max_idx.min(lows.len() - 1)].to_f64().unwrap_or(0.0));
            final_prices.push(closes[max_idx.min(closes.len() - 1)].to_f64().unwrap_or(0.0));
            continue;
        }
        let window_highs = &highs[max_idx + 1..final_idx];
        let window_lows = &lows[max_idx + 1..final_idx];
        let window_closes = &closes[max_idx + 1..final_idx];
        if window_highs.is_empty() {
            max_after_peak.push(highs[max_idx].to_f64().unwrap_or(0.0));
            min_after_peak.push(lows[max_idx].to_f64().unwrap_or(0.0));
            final_prices.push(closes[max_idx].to_f64().unwrap_or(0.0));
            continue;
        }
        let max_val = window_highs.iter().copied().fold(Decimal::MIN, Decimal::max);
        let min_val = window_lows.iter().copied().fold(Decimal::MAX, Decimal::min);
        let final_price = window_closes[window_closes.len() - 1];
        max_after_peak.push(max_val.to_f64().unwrap_or(0.0));
        min_after_peak.push(min_val.to_f64().unwrap_or(0.0));
        final_prices.push(final_price.to_f64().unwrap_or(0.0));
    }
    Ok((max_after_peak, min_after_peak, final_prices))
}

/// Вычисляет статистику окон после минимума.
pub fn calculate_after_trough_stats(
    highs_f: Vec<f64>,
    lows_f: Vec<f64>,
    closes_f: Vec<f64>,
    min_idxs: Vec<usize>,
    final_idxs: Vec<usize>,
) -> Result<(Vec<f64>, Vec<f64>, Vec<f64>)> {
    let highs: Vec<Decimal> = highs_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let lows: Vec<Decimal> = lows_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let closes: Vec<Decimal> = closes_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if min_idxs.len() != final_idxs.len() { return Ok((vec![], vec![], vec![])); }
    let n = min_idxs.len();
    let mut min_after_trough = Vec::with_capacity(n);
    let mut max_after_trough = Vec::with_capacity(n);
    let mut final_prices = Vec::with_capacity(n);
    for i in 0..n {
        let min_idx = min_idxs[i]; let final_idx = final_idxs[i];
        if min_idx >= lows.len() || final_idx > lows.len() || final_idx <= min_idx + 1 {
            min_after_trough.push(lows[min_idx.min(lows.len() - 1)].to_f64().unwrap_or(0.0));
            max_after_trough.push(highs[min_idx.min(highs.len() - 1)].to_f64().unwrap_or(0.0));
            final_prices.push(closes[min_idx.min(closes.len() - 1)].to_f64().unwrap_or(0.0));
            continue;
        }
        let window_highs = &highs[min_idx + 1..final_idx];
        let window_lows = &lows[min_idx + 1..final_idx];
        let window_closes = &closes[min_idx + 1..final_idx];
        if window_highs.is_empty() {
            min_after_trough.push(lows[min_idx].to_f64().unwrap_or(0.0));
            max_after_trough.push(highs[min_idx].to_f64().unwrap_or(0.0));
            final_prices.push(closes[min_idx].to_f64().unwrap_or(0.0));
            continue;
        }
        let min_val = window_lows.iter().copied().fold(Decimal::MAX, Decimal::min);
        let max_val = window_highs.iter().copied().fold(Decimal::MIN, Decimal::max);
        let final_price = window_closes[window_closes.len() - 1];
        min_after_trough.push(min_val.to_f64().unwrap_or(0.0));
        max_after_trough.push(max_val.to_f64().unwrap_or(0.0));
        final_prices.push(final_price.to_f64().unwrap_or(0.0));
    }
    Ok((min_after_trough, max_after_trough, final_prices))
}

/// Вычисляет время отката.
pub fn calculate_pullback_times(
    lows_f: Vec<f64>,
    highs_f: Vec<f64>,
    peak_idxs: Vec<usize>,
    final_idxs: Vec<usize>,
    is_up: bool,
) -> Result<Vec<usize>> {
    let lows: Vec<Decimal> = lows_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let highs: Vec<Decimal> = highs_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if peak_idxs.len() != final_idxs.len() { return Ok(vec![0; peak_idxs.len()]); }
    let n = peak_idxs.len();
    let mut pullback_times = Vec::with_capacity(n);
    for i in 0..n {
        let peak_idx = peak_idxs[i]; let final_idx = final_idxs[i];
        if peak_idx >= lows.len() || peak_idx >= highs.len() || final_idx > lows.len() || final_idx > highs.len() || final_idx <= peak_idx + 1 {
            pullback_times.push(0); continue;
        }
        if is_up {
            let window_lows = &lows[peak_idx + 1..final_idx];
            if window_lows.is_empty() { pullback_times.push(0); continue; }
            let mut min_val = window_lows[0]; let mut min_idx_in_window = 0;
            for (idx, &val) in window_lows.iter().enumerate() { if val < min_val { min_val = val; min_idx_in_window = idx; } }
            pullback_times.push(min_idx_in_window + 1);
        } else {
            let window_highs = &highs[peak_idx + 1..final_idx];
            if window_highs.is_empty() { pullback_times.push(0); continue; }
            let mut max_val = window_highs[0]; let mut max_idx_in_window = 0;
            for (idx, &val) in window_highs.iter().enumerate() { if val > max_val { max_val = val; max_idx_in_window = idx; } }
            pullback_times.push(max_idx_in_window + 1);
        }
    }
    Ok(pullback_times)
}

/// Вычисляет время до достижения целевого уровня.
pub fn calculate_time_to_level(
    highs_f: Vec<f64>,
    lows_f: Vec<f64>,
    entry_idxs: Vec<usize>,
    target_prices_f: Vec<f64>,
    max_idxs: Vec<usize>,
    is_up: bool,
) -> Result<Vec<usize>> {
    let highs: Vec<Decimal> = highs_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let lows: Vec<Decimal> = lows_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let target_prices: Vec<Decimal> = target_prices_f.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if entry_idxs.len() != target_prices.len() || entry_idxs.len() != max_idxs.len() { return Ok(vec![0; entry_idxs.len()]); }
    let n = entry_idxs.len();
    let mut times_to_level = Vec::with_capacity(n);
    for i in 0..n {
        let entry_idx = entry_idxs[i]; let target_price = target_prices[i]; let max_idx = max_idxs[i];
        if entry_idx >= highs.len() || entry_idx >= lows.len() || max_idx >= highs.len() || max_idx >= lows.len() || entry_idx >= max_idx {
            times_to_level.push(0); continue;
        }
        let search_end = (max_idx + 1).min(highs.len()).min(lows.len());
        if entry_idx + 1 >= search_end { times_to_level.push(0); continue; }
        if is_up {
            let window_highs = &highs[entry_idx + 1..search_end]; let mut found = false;
            for (idx, &high) in window_highs.iter().enumerate() { if high >= target_price { times_to_level.push(idx + 1); found = true; break; } }
            if !found { times_to_level.push(0); }
        } else {
            let window_lows = &lows[entry_idx + 1..search_end]; let mut found = false;
            for (idx, &low) in window_lows.iter().enumerate() { if low <= target_price { times_to_level.push(idx + 1); found = true; break; } }
            if !found { times_to_level.push(0); }
        }
    }
    Ok(times_to_level)
}

/// Вычисляет Sector Delta.
pub fn calculate_sector_delta(
    ticker_returns: Vec<f64>,
    sector_returns: Vec<f64>,
) -> Result<Vec<f64>> {
    let n = ticker_returns.len().min(sector_returns.len());
    let mut delta = Vec::with_capacity(n);
    for i in 0..n {
        delta.push(ticker_returns[i] - sector_returns[i]);
    }
    Ok(delta)
}

/// Вычисляет коэффициент корреляции Пирсона.
pub fn calculate_correlation(x: Vec<f64>, y: Vec<f64>) -> Result<f64> {
    let n = x.len().min(y.len());
    if n < 2 {
        return Ok(0.0);
    }

    let x_sum: f64 = x.iter().take(n).sum();
    let y_sum: f64 = y.iter().take(n).sum();
    let x_mean = x_sum / n as f64;
    let y_mean = y_sum / n as f64;

    let mut num = 0.0;
    let mut den_x = 0.0;
    let mut den_y = 0.0;

    for i in 0..n {
        let x_diff = x[i] - x_mean;
        let y_diff = y[i] - y_mean;
        num += x_diff * y_diff;
        den_x += x_diff * x_diff;
        den_y += y_diff * y_diff;
    }

    let den = (den_x * den_y).sqrt();
    if den == 0.0 {
        return Ok(0.0);
    }

    Ok(num / den)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;

    #[test]
    fn test_welford_stats() {
        let mut stats = WelfordStats::default();
        stats.update(10.0);
        stats.update(20.0);
        assert_eq!(stats.count, 2);
        assert!((stats.mean - 10.01).abs() < 0.01); 
    }

    #[test]
    fn test_sharpe_ratio() {
        let returns = vec![0.01, 0.02, -0.01, 0.03];
        let sharpe = calculate_sharpe_ratio(returns, 0.0).unwrap();
        assert!(sharpe > 0.0);
    }

    #[test]
    fn test_max_drawdown() {
        let equity = vec![100.0, 110.0, 90.0, 120.0, 80.0];
        let mdd = calculate_max_drawdown(equity).unwrap();
        assert!((mdd - 0.3333).abs() < 0.001);
    }
}
