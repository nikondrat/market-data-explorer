/// Feature engineering функции на Rust.
use anyhow::Result;
use rust_decimal::prelude::*;
use rust_decimal_macros::dec;

/// Вычисляет доходность (returns).
pub fn calculate_returns(prices: Vec<f64>) -> Result<Vec<f64>> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices_dec.len() < 2 {
        return Ok(vec![]);
    }

    let mut returns = Vec::with_capacity(prices_dec.len() - 1);
    for i in 1..prices_dec.len() {
        if !prices_dec[i - 1].is_zero() {
            let val = ((prices_dec[i] - prices_dec[i - 1]) / prices_dec[i - 1]).to_f64().unwrap_or(0.0);
            returns.push(val);
        } else {
            returns.push(0.0);
        }
    }

    Ok(returns)
}

/// Вычисляет волатильность как стандартное отклонение доходности в скользящем окне.
pub fn calculate_volatility(prices: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices_dec.len() < window + 1 {
        return Ok(vec![]);
    }

    let returns = calculate_returns(prices)?;
    let mut volatility = Vec::new();

    for i in window - 1..returns.len() {
        let window_returns = &returns[i + 1 - window..=i];
        let mean: f64 = window_returns.iter().sum::<f64>() / window as f64;
        let variance: f64 = window_returns.iter().map(|r| (r - mean).powi(2)).sum::<f64>() / window as f64;
        volatility.push(variance.sqrt());
    }

    Ok(volatility)
}

/// Вычисляет корреляцию между двумя временными рядами.
pub fn calculate_correlation(prices1: Vec<f64>, prices2: Vec<f64>) -> Result<f64> {
    let prices1_dec: Vec<Decimal> = prices1.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let prices2_dec: Vec<Decimal> = prices2.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices1_dec.len() != prices2_dec.len() || prices1_dec.len() < 2 {
        return Ok(0.0);
    }

    let returns1: Vec<f64> = (1..prices1_dec.len())
        .map(|i| if !prices1_dec[i - 1].is_zero() { ((prices1_dec[i] - prices1_dec[i - 1]) / prices1_dec[i - 1]).to_f64().unwrap_or(0.0) } else { 0.0 })
        .collect();
    
    let returns2: Vec<f64> = (1..prices2_dec.len())
        .map(|i| if !prices2_dec[i - 1].is_zero() { ((prices2_dec[i] - prices2_dec[i - 1]) / prices2_dec[i - 1]).to_f64().unwrap_or(0.0) } else { 0.0 })
        .collect();

    let mean1: f64 = returns1.iter().sum::<f64>() / returns1.len() as f64;
    let mean2: f64 = returns2.iter().sum::<f64>() / returns2.len() as f64;

    let mut covariance = 0.0;
    let mut variance1 = 0.0;
    let mut variance2 = 0.0;

    for i in 0..returns1.len() {
        let diff1 = returns1[i] - mean1;
        let diff2 = returns2[i] - mean2;
        covariance += diff1 * diff2;
        variance1 += diff1 * diff1;
        variance2 += diff2 * diff2;
    }

    let n = returns1.len() as f64;
    covariance /= n;
    variance1 /= n;
    variance2 /= n;

    let std_dev1 = variance1.sqrt();
    let std_dev2 = variance2.sqrt();

    if std_dev1 == 0.0 || std_dev2 == 0.0 {
        return Ok(0.0);
    }

    Ok(covariance / (std_dev1 * std_dev2))
}

/// Проверяет коинтеграцию между двумя временными рядами (упрощенная версия).
pub fn calculate_cointegration(prices1: Vec<f64>, prices2: Vec<f64>) -> Result<f64> {
    let prices1_dec: Vec<Decimal> = prices1.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let prices2_dec: Vec<Decimal> = prices2.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices1_dec.len() != prices2_dec.len() || prices1_dec.len() < 10 {
        return Ok(1.0);
    }

    let mean1: Decimal = prices1_dec.iter().sum::<Decimal>() / Decimal::from_usize(prices1_dec.len()).unwrap_or(dec!(1));
    let mean2: Decimal = prices2_dec.iter().sum::<Decimal>() / Decimal::from_usize(prices2_dec.len()).unwrap_or(dec!(1));
    
    if mean1.is_zero() || mean2.is_zero() {
        return Ok(1.0);
    }

    let normalized1: Vec<Decimal> = prices1_dec.iter().map(|&p| p / mean1).collect();
    let normalized2: Vec<Decimal> = prices2_dec.iter().map(|&p| p / mean2).collect();

    let spread: Vec<f64> = normalized1
        .iter()
        .zip(normalized2.iter())
        .map(|(&p1, &p2)| (p1 - p2).to_f64().unwrap_or(0.0))
        .collect();

    let spread_mean: f64 = spread.iter().sum::<f64>() / spread.len() as f64;
    let spread_variance: f64 = spread
        .iter()
        .map(|s| {
            let diff = s - spread_mean;
            diff * diff
        })
        .sum::<f64>()
        / spread.len() as f64;

    let spread_std = spread_variance.sqrt();
    Ok(spread_std)
}

/// Определяет режим рынка (Trend, Mean Reversion, High Volatility, Low Volatility).
pub fn detect_market_regime(prices: Vec<f64>, window: usize) -> Result<String> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices_dec.len() < window + 1 {
        return Ok("Unknown".to_string());
    }

    let vol = calculate_volatility(prices, window)?;
    let curr_vol = *vol.last().unwrap_or(&0.0);
    let avg_vol = vol.iter().sum::<f64>() / vol.len() as f64;

    let total_change = (prices_dec.last().unwrap_or(&dec!(0)) - prices_dec[prices_dec.len() - window]).abs();
    let mut abs_sum_change = dec!(0);
    for i in (prices_dec.len() - window + 1)..prices_dec.len() {
        abs_sum_change += (prices_dec[i] - prices_dec[i - 1]).abs();
    }
    
    let efficiency_ratio = if abs_sum_change.is_zero() { 0.0 } else { (total_change / abs_sum_change).to_f64().unwrap_or(0.0) };

    if curr_vol > avg_vol * 1.5 {
        return Ok("HighVol".to_string());
    }
    
    if efficiency_ratio > 0.6 {
        return Ok("Trending".to_string());
    } else if efficiency_ratio < 0.3 {
        return Ok("MeanReverting".to_string());
    }

    Ok("Sideways".to_string())
}

/// Вычисляет OBI Divergence.
pub fn calculate_obi_divergence(price_returns: Vec<f64>, obi_changes: Vec<f64>) -> Result<Vec<f64>> {
    if price_returns.len() != obi_changes.len() {
        return Ok(vec![]);
    }

    let mut divergence = Vec::with_capacity(price_returns.len());
    for i in 0..price_returns.len() {
        divergence.push(price_returns[i] - obi_changes[i]);
    }

    Ok(divergence)
}

/// Вычисляет Depth Velocity (скорость изменения ликвидности).
pub fn calculate_depth_velocity(depth_values: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    let depth_values_dec: Vec<Decimal> = depth_values.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if depth_values_dec.len() < window + 1 {
        return Ok(vec![0.0; depth_values_dec.len()]);
    }

    let mut velocity = Vec::with_capacity(depth_values_dec.len());
    for _ in 0..window {
        velocity.push(0.0);
    }

    for i in window..depth_values_dec.len() {
        let prev_val = depth_values_dec[i - window];
        if !prev_val.is_zero() {
            let v = ((depth_values_dec[i] - prev_val) / prev_val).to_f64().unwrap_or(0.0);
            velocity.push(v);
        } else {
            velocity.push(0.0);
        }
    }

    Ok(velocity)
}

/// Вычисляет процент изменения (pct_change).
pub fn calculate_pct_change(values: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    let values_dec: Vec<Decimal> = values.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if values_dec.len() < window + 1 {
        return Ok(vec![0.0; values_dec.len()]);
    }

    let mut pct_changes = Vec::with_capacity(values_dec.len());
    for _ in 0..window {
        pct_changes.push(0.0);
    }

    for i in window..values_dec.len() {
        let prev = values_dec[i - window];
        if !prev.is_zero() {
            pct_changes.push(((values_dec[i] - prev) / prev).to_f64().unwrap_or(0.0));
        } else {
            pct_changes.push(0.0);
        }
    }

    Ok(pct_changes)
}

/// Вычисляет разность (diff).
pub fn calculate_diff(values: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    let values_dec: Vec<Decimal> = values.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if values_dec.len() < window + 1 {
        return Ok(vec![0.0; values_dec.len()]);
    }

    let mut diffs = Vec::with_capacity(values_dec.len());
    for _ in 0..window {
        diffs.push(0.0);
    }

    for i in window..values_dec.len() {
        diffs.push((values_dec[i] - values_dec[i - window]).to_f64().unwrap_or(0.0));
    }

    Ok(diffs)
}

/// Вычисляет скользящее среднее (SMA).
pub fn calculate_sma(values: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    let values_dec: Vec<Decimal> = values.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if values_dec.len() < window {
        return Ok(vec![0.0; values_dec.len()]);
    }

    let mut sma = Vec::with_capacity(values_dec.len());
    let window_dec = Decimal::from_usize(window).unwrap_or(dec!(20));
    for i in 0..values_dec.len() {
        if i + 1 < window {
            sma.push(0.0);
        } else {
            let sum: Decimal = values_dec[i + 1 - window..=i].iter().sum();
            sma.push((sum / window_dec).to_f64().unwrap_or(0.0));
        }
    }

    Ok(sma)
}

/// Вычисляет скорость изменения OBI (Order Book Imbalance).
pub fn calculate_obi_velocity(obi_values: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    if obi_values.len() < window + 1 {
        return Ok(vec![0.0; obi_values.len()]);
    }

    let mut velocity = Vec::with_capacity(obi_values.len());
    for _ in 0..window {
        velocity.push(0.0);
    }

    for i in window..obi_values.len() {
        let delta = obi_values[i] - obi_values[i - window];
        velocity.push(delta);
    }

    Ok(velocity)
}

/// Определяет "Panic Mode" на основе волатильности и направления цены.
pub fn detect_panic_mode(prices: Vec<f64>, window: usize) -> Result<f64> {
    let prices_dec: Vec<Decimal> = prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if prices_dec.len() < window + 1 {
        return Ok(0.0);
    }

    let returns = calculate_returns(prices.clone())?;
    let last_return = *returns.last().unwrap_or(&0.0);
    
    let vol = calculate_volatility(prices, window)?;
    let curr_vol = *vol.last().unwrap_or(&0.0);
    let avg_vol = vol.iter().sum::<f64>() / vol.len() as f64;

    if curr_vol > avg_vol * 2.0 && last_return < -0.01 {
        return Ok(1.0);
    }

    Ok(0.0)
}

/// Рассчитывает токсичность потока ордеров (Order Flow Toxicity).
pub fn calculate_toxicity(obi_values: Vec<f64>, price_changes: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    let n = obi_values.len();
    if n < window || price_changes.len() < n {
        return Ok(vec![0.0; n]);
    }

    let mut toxicity = vec![0.0; n];
    
    for i in window..n {
        let window_obi = &obi_values[i-window..i];
        let window_price = &price_changes[i-window..i];
        
        let mut tox_score = 0.0;
        for j in 0..window {
            tox_score += window_obi[j] * window_price[j];
        }
        toxicity[i] = tox_score / window as f64;
    }

    Ok(toxicity)
}

/// Вычисляет Basis Velocity.
pub fn calculate_basis_velocity(spot_prices: Vec<f64>, future_prices: Vec<f64>, window: usize) -> Result<Vec<f64>> {
    let spot_prices_dec: Vec<Decimal> = spot_prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    let future_prices_dec: Vec<Decimal> = future_prices.iter().map(|&p| Decimal::from_f64(p).unwrap_or_default()).collect();
    if spot_prices_dec.len() != future_prices_dec.len() || spot_prices_dec.len() < window + 1 {
        return Ok(vec![0.0; spot_prices_dec.len()]);
    }

    let mut velocity = Vec::with_capacity(spot_prices_dec.len());
    for _ in 0..window {
        velocity.push(0.0);
    }

    for i in window..spot_prices_dec.len() {
        let spot = spot_prices_dec[i];
        let future = future_prices_dec[i];
        let prev_spot = spot_prices_dec[i - window];
        let prev_future = future_prices_dec[i - window];

        if !spot.is_zero() && !prev_spot.is_zero() {
            let current_basis = (future - spot) / spot;
            let prev_basis = (prev_future - prev_spot) / prev_spot;
            velocity.push((current_basis - prev_basis).to_f64().unwrap_or(0.0));
        } else {
            velocity.push(0.0);
        }
    }

    Ok(velocity)
}

/// Вычисляет Implied APR для базиса.
pub fn calculate_implied_apr(spot: f64, future: f64, days_to_expiry: f64) -> Result<f64> {
    let spot_dec = Decimal::from_f64(spot).unwrap_or_default();
    let future_dec = Decimal::from_f64(future).unwrap_or_default();
    let days_to_expiry_dec = Decimal::from_f64(days_to_expiry).unwrap_or_default();
    if spot_dec.is_zero() || days_to_expiry_dec.is_zero() {
        return Ok(0.0);
    }
    let basis_pct = (future_dec - spot_dec) / spot_dec;
    let apr = (basis_pct * dec!(100.0) * (dec!(365.0) / days_to_expiry_dec)).to_f64().unwrap_or(0.0);
    Ok(apr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_calculate_returns() {
        let prices = vec![100.0, 110.0, 121.0];
        let returns = calculate_returns(prices).unwrap();
        assert_eq!(returns.len(), 2);
        assert!((returns[0] - 0.1).abs() < 0.0001);
        assert!((returns[1] - 0.1).abs() < 0.0001);
    }
}
