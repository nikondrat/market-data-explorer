//! Примитивы индикаторов для стратегий (live, backtest, будущие Lua-скрипты).
//! Все функции stateless; сглаживание и состояние — у вызывающего.

/// Одна итерация EMA: prev * (1 - alpha) + cur * alpha.
/// alpha в (0, 1]; типично 0.01, 0.1, 0.3. При alpha=0 возвращает prev.
#[inline]
pub fn ema_step(prev: f64, cur: f64, alpha: f64) -> f64 {
    if alpha <= 0.0 {
        return prev;
    }
    let a = alpha.min(1.0);
    prev * (1.0 - a) + cur * a
}

/// Мгновенная токсичность (Kyle lambda-подобная): (buy_pressure - 0.5) * price_change * 1000.
/// Сглаживание (0.8*prev + 0.2*cur) делает вызывающий код.
#[inline]
pub fn toxicity_instant(buy_pressure: f64, price_change: f64) -> f64 {
    (buy_pressure - 0.5) * price_change * 1000.0
}

/// Нереализованный PnL как доля от входа: (current - entry) / entry для long,
/// (entry - current) / entry для short. Защита от нулевого entry.
#[inline]
pub fn unrealized_pnl_ratio(entry_price: f64, current_price: f64, is_long: bool) -> f64 {
    if entry_price == 0.0 {
        return 0.0;
    }
    if is_long {
        (current_price - entry_price) / entry_price
    } else {
        (entry_price - current_price) / entry_price
    }
}

/// VPIN из вектора дисбалансов баков: sum(imbalances) / (n * bucket_size).
/// При пустом срезе или bucket_size <= 0 возвращает 0.0.
#[inline]
/// VPIN по набору закрытых бакетов (bucket_sizes[i] — размер i-го бакета на момент его закрытия).
/// VPIN = sum(|buy_vol_i - sell_vol_i|) / sum(bucket_size_i).
/// Каждый бакет хранится как (imbalance, bucket_size); это корректная формула при переменном bucket_size.
pub fn vpin_from_buckets(buckets: &[(f64, f64)]) -> f64 {
    if buckets.is_empty() {
        return 0.0;
    }
    let (sum_imb, sum_vol) = buckets.iter().fold((0.0f64, 0.0f64), |(si, sv), &(imb, bsz)| {
        (si + imb, sv + bsz)
    });
    if sum_vol <= 0.0 {
        return 0.0;
    }
    (sum_imb / sum_vol).min(1.0)
}

/// Устаревшая версия — оставлена для совместимости. Использует фиксированный bucket_size,
/// что некорректно при динамическом bucket_size. Предпочитайте vpin_from_buckets.
pub fn vpin_from_imbalances(imbalances: &[f64], bucket_size: f64) -> f64 {
    if bucket_size <= 0.0 || imbalances.is_empty() {
        return 0.0;
    }
    let sum: f64 = imbalances.iter().sum();
    let n = imbalances.len() as f64;
    sum / (n * bucket_size)
}

/// Один шаг обновления basis velocity и acceleration: velocity = prev_velocity * alpha_vel + raw_velocity * (1 - alpha_vel),
/// acceleration = prev_acceleration * alpha_acc + (new_velocity - prev_velocity) * (1 - alpha_acc).
/// raw_velocity обычно = basis_change / linked_price (нормализованное изменение базиса).
/// Возвращает (new_velocity, new_acceleration).
#[inline]
pub fn basis_velocity_step(
    prev_velocity: f64,
    prev_acceleration: f64,
    raw_velocity: f64,
    alpha_vel: f64,
    alpha_acc: f64,
) -> (f64, f64) {
    let new_velocity = prev_velocity * alpha_vel + raw_velocity * (1.0 - alpha_vel);
    let acc_raw = new_velocity - prev_velocity;
    let new_acceleration = prev_acceleration * alpha_acc + acc_raw * (1.0 - alpha_acc);
    (new_velocity, new_acceleration)
}

/// Волатильность по диапазону цен в окне: (max - min) / min. Знаменатель = min(prices).
/// При пустом срезе или min <= 0 возвращает 0.0.
#[inline]
pub fn vol_from_price_range(prices: &[f64]) -> f64 {
    if prices.is_empty() {
        return 0.0;
    }
    let min_p = prices.iter().copied().fold(f64::INFINITY, f64::min);
    let max_p = prices.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if !min_p.is_finite() || !max_p.is_finite() || min_p <= 0.0 {
        return 0.0;
    }
    (max_p - min_p) / min_p
}

/// Волатильность по уже известным min/max: (max_p - min_p) / min_p. При min_p <= 0 возвращает 0.0.
#[inline]
pub fn vol_from_min_max(min_p: f64, max_p: f64) -> f64 {
    if !min_p.is_finite() || !max_p.is_finite() || min_p <= 0.0 {
        return 0.0;
    }
    (max_p - min_p) / min_p
}

/// Вычисляет RSI(period) по вектору цен.
/// Использует простое среднее (SMA) для первого шага и EMA для последующих (Wilder's smoothing).
pub fn calculate_rsi_from_history(prices: &[f64], period: usize) -> f64 {
    if prices.len() <= period {
        return 50.0; // Недостаточно данных
    }

    let mut gains = 0.0;
    let mut losses = 0.0;

    // 1. Первый шаг: SMA за период
    for i in 1..=period {
        let change = prices[i] - prices[i - 1];
        if change > 0.0 {
            gains += change;
        } else {
            losses -= change;
        }
    }

    let mut avg_gain = gains / period as f64;
    let mut avg_loss = losses / period as f64;

    // 2. Wilder's smoothing для остальных данных
    for i in (period + 1)..prices.len() {
        let change = prices[i] - prices[i - 1];
        let (gain, loss) = if change > 0.0 {
            (change, 0.0)
        } else {
            (0.0, -change)
        };

        avg_gain = (avg_gain * (period - 1) as f64 + gain) / period as f64;
        avg_loss = (avg_loss * (period - 1) as f64 + loss) / period as f64;
    }

    if avg_loss == 0.0 {
        return 100.0;
    }

    let rs = avg_gain / avg_loss;
    100.0 - (100.0 / (1.0 + rs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ema_step_alpha_zero_returns_prev() {
        assert_eq!(ema_step(10.0, 20.0, 0.0), 10.0);
    }

    #[test]
    fn ema_step_alpha_one_returns_cur() {
        assert!((ema_step(10.0, 20.0, 1.0) - 20.0).abs() < 1e-10);
    }

    #[test]
    fn ema_step_typical() {
        let r = ema_step(100.0, 110.0, 0.1);
        assert!(r > 100.0 && r < 110.0);
        assert!((r - 101.0).abs() < 1.0);
    }

    #[test]
    fn toxicity_instant_neutral_pressure() {
        assert_eq!(toxicity_instant(0.5, 0.001), 0.0);
    }

    #[test]
    fn toxicity_instant_positive() {
        let t = toxicity_instant(0.6, 0.001);
        assert!(t > 0.0 && t < 1.0);
    }

    #[test]
    fn unrealized_pnl_long_profit() {
        let r = unrealized_pnl_ratio(100.0, 102.0, true);
        assert!((r - 0.02).abs() < 1e-10);
    }

    #[test]
    fn unrealized_pnl_short_profit() {
        let r = unrealized_pnl_ratio(100.0, 98.0, false);
        assert!((r - 0.02).abs() < 1e-10);
    }

    #[test]
    fn unrealized_pnl_entry_zero() {
        assert_eq!(unrealized_pnl_ratio(0.0, 100.0, true), 0.0);
    }

    #[test]
    fn vpin_empty() {
        assert_eq!(vpin_from_imbalances(&[], 100.0), 0.0);
    }

    #[test]
    fn vpin_bucket_zero() {
        assert_eq!(vpin_from_imbalances(&[10.0, 20.0], 0.0), 0.0);
    }

    #[test]
    fn vpin_typical() {
        let v = vpin_from_imbalances(&[50.0, 50.0], 100.0);
        assert!((v - 0.5).abs() < 1e-10);
    }

    #[test]
    fn basis_velocity_step_smoothing() {
        let (v1, a1) = basis_velocity_step(0.0, 0.0, 0.01, 0.6, 0.3);
        assert!(v1 > 0.0 && v1 < 0.01);
        assert!(a1 > 0.0);
        let (v2, a2) = basis_velocity_step(0.004, 0.0001, 0.008, 0.6, 0.3);
        assert!(v2 > 0.004 && v2 < 0.008);
        assert!(a2 > 0.0 && a2 < 0.01);
    }

    #[test]
    fn vol_from_price_range_typical() {
        let v = vol_from_price_range(&[100.0, 102.0, 98.0, 101.0]);
        assert!((v - (102.0 - 98.0) / 98.0).abs() < 1e-10);
        assert!(vol_from_price_range(&[]) == 0.0);
        assert!(vol_from_price_range(&[0.0, 1.0]) == 0.0);
    }

    #[test]
    fn vol_from_min_max_typical() {
        assert!((vol_from_min_max(98.0, 102.0) - (102.0 - 98.0) / 98.0).abs() < 1e-10);
        assert!(vol_from_min_max(0.0, 1.0) == 0.0);
    }

    #[test]
    fn vpin_sber_imbalanced_flow() {
        // 10 buckets: 8 buy-heavy (imbalance=800, size=1000), 2 sell-heavy (imbalance=200, size=1000)
        let buckets: Vec<(f64, f64)> = vec![
            (800.0, 1000.0), (800.0, 1000.0), (800.0, 1000.0), (800.0, 1000.0),
            (800.0, 1000.0), (800.0, 1000.0), (800.0, 1000.0), (800.0, 1000.0),
            (200.0, 1000.0), (200.0, 1000.0),
        ];
        let vpin = vpin_from_buckets(&buckets);
        // VPIN = sum(imbalance) / sum(size) = (8*800 + 2*200) / 10000 = 6800/10000 = 0.68
        assert!((vpin - 0.68).abs() < 0.01, "vpin={vpin}");
    }
}
