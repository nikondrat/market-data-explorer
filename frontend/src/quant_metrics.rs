//! Кэш метрик для explorer: волатильность, CWAP, режим, **трекер устойчивости уровней** (iceberg / wall).
//!
//! # Устойчивость уровней (`ShadowTracker`) — v1
//!
//! - **«Тот же уровень»:** \|Δp\| ≤ ε, где ε = max(min_price_step класса инструмента, α·(median(spread_bps)/10⁴)·mid).
//!   α = [`EPSILON_SPREAD_ALPHA`]. Медиана берётся по последним снимкам `spread_bps` на таймлайне (окно ≤ 15).
//! - **Слияние:** последовательные снимки в пределах ε наращивают один [`WhaleShadow`] (`merged_ticks`).
//! - **«Устойчивый»:** `merged_ticks ≥ 3` — эвристика **стабильности детектора** на пройденном таймлайне, не вероятность движения цены.
//! - **Iceberg vs wall:** разные [`MicroLevelKind`]; не сливаются между собой (меньше путаницы с Lua/Radar, где тип уровня различим).
//! - **Refill / consume:** поля снимка — скорости в единицах пайплайна; сумма по тикам таймлайна — **не** интеграл во времени без dt (в тултипах указано).
//! - **Look-ahead:** обновление только от текущей точки таймлайна и уже загруженных данных.

use crate::models::{MarketDataPoint, OrderBookLevels};
use std::collections::VecDeque;

/// Множитель α при расширении ε от медианного спреда (см. план фазы 8).
const EPSILON_SPREAD_ALPHA: f64 = 0.75;
/// Минимум последовательных снимков в пределах ε для бейджа «устойчивый».
pub const STABLE_LEVEL_MIN_TICKS: u32 = 3;
const SPREAD_SAMPLES_MAX: usize = 15;

/// Cached metrics for rolling calculations
#[derive(Debug, Clone)]
pub struct MetricsCache {
    pub timeline_idx: usize,
    pub volatility: Option<f64>,
    pub vwap: Option<f64>, // Actually CWAP (Capacity-Weighted)
    pub momentum: Option<f64>,
    pub toxicity: ToxicityLevel,
    pub order_stats: OrderStats,
    pub regime: MarketRegime,
    pub shadow_tracker: ShadowTracker,

    // Advanced detection fields from DB/Backend
    pub iceberg_bid: Option<f64>,
    pub iceberg_ask: Option<f64>,
    pub spoofed_bid: bool,
    pub spoofed_ask: bool,

    // Rolling window for calculations (last 20 points)
    rolling_window: VecDeque<MarketDataPoint>,
    prev_orderbook: Option<OrderBookSnapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicroLevelKind {
    Iceberg,
    Wall,
}

#[derive(Debug, Clone, Default)]
pub struct ShadowTracker {
    pub active_shadows: Vec<WhaleShadow>,
    spread_samples: VecDeque<f64>,
}

#[derive(Debug, Clone)]
pub struct WhaleShadow {
    pub price: f64,
    pub side: i8, // 1=bid/support, -1=ask/resistance
    pub level_kind: MicroLevelKind,
    pub start_time: String,
    pub last_time: String,
    /// Сколько снимков таймлайна слито в этот уровень (в пределах ε).
    pub merged_ticks: u32,
    pub price_min: f64,
    pub price_max: f64,
    /// Сумма полей `iceberg_refill_rate` по слитым снимкам (не интеграл по времени).
    pub sum_refill: f64,
    /// Сумма полей `iceberg_consume_rate` по слитым снимкам.
    pub sum_consume: f64,
    pub strength: f32, // 1.0 = original, 0.5 = converted
    pub converted: bool,
    pub broken_candle_idx: Option<usize>,
}

impl WhaleShadow {
    #[inline]
    pub fn is_stable(&self) -> bool {
        self.merged_ticks >= STABLE_LEVEL_MIN_TICKS
    }

    #[inline]
    pub fn corridor_width(&self) -> f64 {
        (self.price_max - self.price_min).max(0.0)
    }
}

impl ShadowTracker {
    pub fn reset(&mut self) {
        self.active_shadows.clear();
        self.spread_samples.clear();
    }

    fn epsilon_price(mid: f64, spread_bps: Option<f64>, min_tick: f64) -> f64 {
        if !mid.is_finite() || mid <= 0.0 {
            return min_tick.max(1e-9);
        }
        let spread_term = spread_bps
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|bps| EPSILON_SPREAD_ALPHA * (bps / 10_000.0) * mid)
            .unwrap_or(0.0);
        spread_term.max(min_tick).max(1e-12)
    }

    fn median_spread(samples: &VecDeque<f64>) -> Option<f64> {
        if samples.is_empty() {
            return None;
        }
        let mut v: Vec<f64> = samples.iter().copied().collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        Some(v[v.len() / 2])
    }

    fn merge_or_push(
        &mut self,
        side: i8,
        kind: MicroLevelKind,
        price: f64,
        time_str: String,
        epsilon: f64,
        refill: Option<f64>,
        consume: Option<f64>,
    ) {
        if price <= 0.0 || !price.is_finite() {
            return;
        }
        let found = self.active_shadows.iter_mut().find(|s| {
            !s.converted
                && s.side == side
                && s.level_kind == kind
                && (s.price - price).abs() <= epsilon
        });
        if let Some(s) = found {
            s.price = price;
            s.last_time = time_str.clone();
            s.merged_ticks = s.merged_ticks.saturating_add(1);
            s.price_min = s.price_min.min(price);
            s.price_max = s.price_max.max(price);
            if let Some(r) = refill.filter(|v| v.is_finite()) {
                s.sum_refill += r;
            }
            if let Some(c) = consume.filter(|v| v.is_finite()) {
                s.sum_consume += c;
            }
        } else {
            self.active_shadows.push(WhaleShadow {
                price,
                side,
                level_kind: kind,
                start_time: time_str.clone(),
                last_time: time_str,
                merged_ticks: 1,
                price_min: price,
                price_max: price,
                sum_refill: refill.filter(|v| v.is_finite()).unwrap_or(0.0),
                sum_consume: consume.filter(|v| v.is_finite()).unwrap_or(0.0),
                strength: 1.0,
                converted: false,
                broken_candle_idx: None,
            });
        }
    }

    pub fn update(
        &mut self,
        current_price: f64,
        new_point: &MarketDataPoint,
        ticker: Option<&str>,
    ) {
        if current_price <= 0.0 || !current_price.is_finite() {
            return;
        }

        if let Some(sb) = new_point.spread_bps.filter(|v| v.is_finite() && *v > 0.0) {
            self.spread_samples.push_back(sb);
            while self.spread_samples.len() > SPREAD_SAMPLES_MAX {
                self.spread_samples.pop_front();
            }
        }

        let min_tick = crate::models::default_min_price_step_for_ticker_class(ticker.unwrap_or(""));
        let spread_for_eps = Self::median_spread(&self.spread_samples)
            .or_else(|| new_point.spread_bps.filter(|v| v.is_finite() && *v > 0.0));
        let epsilon = Self::epsilon_price(current_price, spread_for_eps, min_tick);
        let break_dist = f64::max(current_price * 0.001, 3.0 * epsilon);

        // 1. Пробой — конвертация полярности
        let mut to_convert: Vec<usize> = Vec::new();
        for (i, shadow) in self.active_shadows.iter().enumerate() {
            if shadow.converted {
                continue;
            }
            let broken = (shadow.side == 1 && current_price < shadow.price - break_dist)
                || (shadow.side == -1 && current_price > shadow.price + break_dist);
            if broken {
                to_convert.push(i);
            }
        }
        for i in to_convert {
            let s = &mut self.active_shadows[i];
            s.side = -s.side;
            s.converted = true;
            s.strength = 0.5;
            s.broken_candle_idx = Some(0);
        }

        // 2. TTL converted
        for s in self.active_shadows.iter_mut() {
            if s.converted {
                if let Some(cnt) = s.broken_candle_idx.as_mut() {
                    *cnt += 1;
                }
            }
        }
        self.active_shadows
            .retain(|s| !s.converted || s.broken_candle_idx.map_or(true, |n| n < 50));

        let t = new_point.time.clone().unwrap_or_default();
        let refill = new_point.iceberg_refill_rate;
        let consume = new_point.iceberg_consume_rate;
        // Одна пара refill/consume на снимок — не дублируем в bid и ask айсберга.
        let mut refill_once = refill;
        let mut consume_once = consume;

        if let Some(price) = new_point.iceberg_bid.filter(|p| p.is_finite() && *p > 0.0) {
            self.merge_or_push(
                1,
                MicroLevelKind::Iceberg,
                price,
                t.clone(),
                epsilon,
                refill_once,
                consume_once,
            );
            refill_once = None;
            consume_once = None;
        }
        if let Some(price) = new_point.iceberg_ask.filter(|p| p.is_finite() && *p > 0.0) {
            self.merge_or_push(
                -1,
                MicroLevelKind::Iceberg,
                price,
                t.clone(),
                epsilon,
                refill_once,
                consume_once,
            );
        }
        if let Some(price) = new_point
            .large_wall_bid
            .filter(|p| p.is_finite() && *p > 0.0)
        {
            self.merge_or_push(
                1,
                MicroLevelKind::Wall,
                price,
                t.clone(),
                epsilon,
                None,
                None,
            );
        }
        if let Some(price) = new_point
            .large_wall_ask
            .filter(|p| p.is_finite() && *p > 0.0)
        {
            self.merge_or_push(-1, MicroLevelKind::Wall, price, t, epsilon, None, None);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MarketRegime {
    Unknown,
    Normal,
    Accumulation, // Big money buying (icebergs, bid pressure)
    Distribution, // Big money selling (icebergs, ask pressure)
    Panic,        // Fast move with high toxicity
    MarketMaker,  // High toxicity, high frequency, balanced
    Spoofing,     // Active manipulation detected
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToxicityLevel {
    Clean,
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, Default)]
pub struct OrderStats {
    pub avg_bid_size: f64,
    pub avg_ask_size: f64,
    pub top_bid_qty: f64,
    pub top_ask_qty: f64,
}

#[derive(Debug, Clone)]
pub struct OrderBookSnapshot {
    pub bids: Vec<(f64, f64)>,
    pub asks: Vec<(f64, f64)>,
}

impl MetricsCache {
    pub fn new() -> Self {
        Self {
            timeline_idx: 0,
            volatility: None,
            vwap: None,
            momentum: None,
            toxicity: ToxicityLevel::Clean,
            order_stats: OrderStats::default(),
            regime: MarketRegime::Unknown,
            shadow_tracker: ShadowTracker::default(),
            iceberg_bid: None,
            iceberg_ask: None,
            spoofed_bid: false,
            spoofed_ask: false,
            rolling_window: VecDeque::with_capacity(20),
            prev_orderbook: None,
        }
    }

    /// Update cache if timeline index changed.
    /// Prefers DB fields (volatility_rel, momentum_pct, toxicity_proxy, top_bid_qty, top_ask_qty) when present; falls back to rolling calculations.
    pub fn update(&mut self, timeline_idx: usize, point: &MarketDataPoint, ticker: Option<&str>) {
        if self.timeline_idx == timeline_idx {
            return; // Already cached
        }

        self.timeline_idx = timeline_idx;

        // Add to rolling window (for fallback calculations)
        self.rolling_window.push_back(point.clone());
        if self.rolling_window.len() > 20 {
            self.rolling_window.pop_front();
        }

        // Prefer DB metrics when present
        self.volatility = point
            .volatility_rel
            .or_else(|| calculate_volatility(&self.rolling_window));
        self.vwap = calculate_cwap(&self.rolling_window);
        self.momentum = point
            .momentum_pct
            .or_else(|| calculate_momentum(&self.rolling_window));
        self.toxicity = toxicity_level_from_proxy(point.toxicity_proxy)
            .unwrap_or_else(|| calculate_toxicity(&self.prev_orderbook, &point.orderbook));
        self.order_stats = order_stats_prefer_db(point, &point.orderbook);

        // Advanced detection from backend
        self.iceberg_bid = point.iceberg_bid;
        self.iceberg_ask = point.iceberg_ask;
        self.spoofed_bid = point.spoofed_bid.unwrap_or(false);
        self.spoofed_ask = point.spoofed_ask.unwrap_or(false);

        // Update shadows — derive mid from orderbook if point.mid_price is absent
        let current_price = point.mid_price.unwrap_or_else(|| {
            point
                .orderbook
                .as_ref()
                .and_then(|ob| {
                    let best_bid = ob.bids.first().map(|(p, _)| *p)?;
                    let best_ask = ob.asks.first().map(|(p, _)| *p)?;
                    Some((best_bid + best_ask) / 2.0)
                })
                .unwrap_or(0.0)
        });
        self.shadow_tracker.update(current_price, point, ticker);

        // Detect Market Regime
        self.regime = self.detect_regime(point);

        if let Some(ref ob) = point.orderbook {
            self.prev_orderbook = Some(OrderBookSnapshot {
                bids: ob.bids.clone(),
                asks: ob.asks.clone(),
            });
        } else {
            self.prev_orderbook = None;
        }
    }

    /// Detect current market regime based on various metrics
    fn detect_regime(&self, point: &MarketDataPoint) -> MarketRegime {
        let is_spoofing = self.spoofed_bid || self.spoofed_ask;
        if is_spoofing {
            return MarketRegime::Spoofing;
        }

        let is_high_tox = matches!(self.toxicity, ToxicityLevel::High);
        let vol = self.volatility.unwrap_or(0.0);
        let mom = self.momentum.unwrap_or(0.0).abs();

        // Panic detection: high toxicity + high volatility + movement
        if is_high_tox && vol > 0.02 && mom > 0.5 {
            return MarketRegime::Panic;
        }

        // Market Maker: high toxicity but balanced imbalance and low movement
        let imb = point.imbalance_top5.unwrap_or(0.0).abs();
        if is_high_tox && imb < 0.2 && mom < 0.2 {
            return MarketRegime::MarketMaker;
        }

        // Accumulation: Hidden buying or strong bid pressure
        let has_iceberg_bid = self.iceberg_bid.is_some();
        let bid_pressure = point.imbalance_top5.unwrap_or(0.0) > 0.4;
        if has_iceberg_bid || (bid_pressure && !is_high_tox) {
            return MarketRegime::Accumulation;
        }

        // Distribution: Hidden selling or strong ask pressure
        let has_iceberg_ask = self.iceberg_ask.is_some();
        let ask_pressure = point.imbalance_top5.unwrap_or(0.0) < -0.4;
        if has_iceberg_ask || (ask_pressure && !is_high_tox) {
            return MarketRegime::Distribution;
        }

        if vol > 0.005 || mom > 0.1 {
            MarketRegime::Normal
        } else {
            MarketRegime::Unknown
        }
    }
}

/// Map DB toxicity_proxy (f64) to ToxicityLevel. Uses simple thresholds; tune if needed.
pub(crate) fn toxicity_level_from_proxy(proxy: Option<f64>) -> Option<ToxicityLevel> {
    let v = proxy?;
    if v > 0.2 {
        Some(ToxicityLevel::High)
    } else if v > 0.05 {
        Some(ToxicityLevel::Medium)
    } else if v > 0.01 {
        Some(ToxicityLevel::Low)
    } else {
        Some(ToxicityLevel::Clean)
    }
}

/// Order stats: prefer top_bid_qty/top_ask_qty from DB when present; fill rest from orderbook.
fn order_stats_prefer_db(
    point: &MarketDataPoint,
    orderbook: &Option<OrderBookLevels>,
) -> OrderStats {
    let from_ob = calculate_order_stats(orderbook);
    OrderStats {
        avg_bid_size: from_ob.avg_bid_size,
        avg_ask_size: from_ob.avg_ask_size,
        top_bid_qty: point.top_bid_qty.unwrap_or(from_ob.top_bid_qty),
        top_ask_qty: point.top_ask_qty.unwrap_or(from_ob.top_ask_qty),
    }
}

/// Calculate rolling volatility (std dev of mid prices)
/// Returns relative volatility as a fraction (0.05 = 5%)
pub fn calculate_volatility(window: &VecDeque<MarketDataPoint>) -> Option<f64> {
    if window.len() < 2 {
        return None;
    }

    let prices: Vec<f64> = window.iter().filter_map(|p| p.mid_price).collect();

    if prices.len() < 2 {
        return None;
    }

    let mean = prices.iter().sum::<f64>() / prices.len() as f64;

    // Avoid division by zero
    if mean < f64::EPSILON {
        return None;
    }

    let variance =
        prices.iter().map(|p| (p - mean).powi(2)).sum::<f64>() / (prices.len() - 1) as f64;

    let std_dev = variance.sqrt();

    // Return relative volatility (std_dev / mean)
    Some(std_dev / mean)
}

/// Calculate Capacity-Weighted Average Price (CWAP)
pub fn calculate_cwap(window: &VecDeque<MarketDataPoint>) -> Option<f64> {
    if window.is_empty() {
        return None;
    }

    let mut weighted_sum = 0.0;
    let mut total_capacity = 0.0;

    for point in window {
        if let (Some(mid), Some(bid_cap), Some(ask_cap)) = (
            point.mid_price,
            point.bid_capacity_rub,
            point.ask_capacity_rub,
        ) {
            let capacity = bid_cap + ask_cap;
            weighted_sum += mid * capacity;
            total_capacity += capacity;
        }
    }

    if total_capacity > 0.0 {
        Some(weighted_sum / total_capacity)
    } else {
        None
    }
}

/// Calculate momentum (% change over window)
pub fn calculate_momentum(window: &VecDeque<MarketDataPoint>) -> Option<f64> {
    if window.len() < 2 {
        return None;
    }

    let first = window.front()?.mid_price?;
    let last = window.back()?.mid_price?;

    if first == 0.0 {
        return None;
    }

    Some((last - first) / first * 100.0)
}

/// Calculate toxicity (spoofing detection heuristic)
pub fn calculate_toxicity(
    prev: &Option<OrderBookSnapshot>,
    current: &Option<OrderBookLevels>,
) -> ToxicityLevel {
    let (prev, curr) = match (prev, current) {
        (Some(p), Some(c)) => (p, c),
        _ => return ToxicityLevel::Clean,
    };

    // Heuristic: Large orders appearing/disappearing at top levels
    let top_bid_delta = if !prev.bids.is_empty() && !curr.bids.is_empty() {
        (curr.bids[0].1 - prev.bids[0].1).abs()
    } else {
        0.0
    };

    let top_ask_delta = if !prev.asks.is_empty() && !curr.asks.is_empty() {
        (curr.asks[0].1 - prev.asks[0].1).abs()
    } else {
        0.0
    };

    let max_delta = top_bid_delta.max(top_ask_delta);

    // Thresholds (arbitrary, tune based on data)
    if max_delta > 100.0 {
        ToxicityLevel::High
    } else if max_delta > 50.0 {
        ToxicityLevel::Medium
    } else if max_delta > 20.0 {
        ToxicityLevel::Low
    } else {
        ToxicityLevel::Clean
    }
}

/// Calculate order book statistics
pub fn calculate_order_stats(orderbook: &Option<OrderBookLevels>) -> OrderStats {
    let ob = match orderbook {
        Some(ob) => ob,
        None => return OrderStats::default(),
    };

    let avg_bid_size = if !ob.bids.is_empty() {
        ob.bids.iter().map(|(_, qty)| qty).sum::<f64>() / ob.bids.len() as f64
    } else {
        0.0
    };

    let avg_ask_size = if !ob.asks.is_empty() {
        ob.asks.iter().map(|(_, qty)| qty).sum::<f64>() / ob.asks.len() as f64
    } else {
        0.0
    };

    let top_bid_qty = ob.bids.first().map(|(_, qty)| *qty).unwrap_or(0.0);
    let top_ask_qty = ob.asks.first().map(|(_, qty)| *qty).unwrap_or(0.0);

    OrderStats {
        avg_bid_size,
        avg_ask_size,
        top_bid_qty,
        top_ask_qty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_point(mid_price: f64) -> MarketDataPoint {
        MarketDataPoint {
            mid_price: Some(mid_price),
            ..Default::default()
        }
    }

    #[test]
    fn test_volatility() {
        let mut window = VecDeque::new();

        for price in [100.0, 101.0, 99.0, 102.0, 98.0] {
            window.push_back(make_point(price));
        }

        let vol = calculate_volatility(&window);
        assert!(vol.is_some());
        assert!(vol.unwrap() > 0.0);
    }

    #[test]
    fn test_momentum() {
        let mut window = VecDeque::new();

        window.push_back(make_point(100.0));
        window.push_back(make_point(110.0));

        let momentum = calculate_momentum(&window).unwrap();
        assert_eq!(momentum, 10.0); // 10% increase
    }

    fn point_iceberg_bid(time: &str, mid: f64, spread_bps: f64, bid: f64) -> MarketDataPoint {
        MarketDataPoint {
            time: Some(time.to_string()),
            mid_price: Some(mid),
            spread_bps: Some(spread_bps),
            iceberg_bid: Some(bid),
            ..Default::default()
        }
    }

    #[test]
    fn shadow_tracker_merges_within_epsilon() {
        let mut st = ShadowTracker::default();
        let tk = Some("SBER");
        st.update(
            300.0,
            &point_iceberg_bid("2024-01-01T10:00:00Z", 300.0, 5.0, 299.95),
            tk,
        );
        assert_eq!(st.active_shadows.len(), 1);
        assert_eq!(st.active_shadows[0].merged_ticks, 1);
        st.update(
            300.0,
            &point_iceberg_bid("2024-01-01T10:00:01Z", 300.0, 5.0, 299.97),
            tk,
        );
        assert_eq!(st.active_shadows.len(), 1);
        assert_eq!(st.active_shadows[0].merged_ticks, 2);
    }

    #[test]
    fn shadow_tracker_stable_flag_after_three_ticks() {
        let mut st = ShadowTracker::default();
        let tk = Some("SBER");
        for i in 0..3 {
            st.update(
                300.0,
                &point_iceberg_bid(&format!("2024-01-01T10:00:{i:02}Z"), 300.0, 5.0, 299.96),
                tk,
            );
        }
        let s = &st.active_shadows[0];
        assert!(s.is_stable());
        assert_eq!(s.merged_ticks, 3);
    }

    #[test]
    fn shadow_tracker_separate_wall_and_iceberg() {
        let mut st = ShadowTracker::default();
        let tk = Some("SBER");
        let mut p = point_iceberg_bid("2024-01-01T10:00:00Z", 300.0, 5.0, 299.0);
        p.large_wall_bid = Some(299.0);
        st.update(300.0, &p, tk);
        let ice = st
            .active_shadows
            .iter()
            .filter(|s| s.level_kind == MicroLevelKind::Iceberg)
            .count();
        let wall = st
            .active_shadows
            .iter()
            .filter(|s| s.level_kind == MicroLevelKind::Wall)
            .count();
        assert_eq!(ice, 1);
        assert_eq!(wall, 1);
    }
}
