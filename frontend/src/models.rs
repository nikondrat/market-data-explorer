use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct MarketDataPoint {
    #[serde(alias = "datetime")]
    pub time: Option<String>,
    #[serde(default)]
    pub ticker: Option<String>,
    #[serde(default)]
    pub mid_price: Option<f64>,
    #[serde(default)]
    pub spread_bps: Option<f64>,
    #[serde(default)]
    pub bid_capacity_rub: Option<f64>,
    #[serde(default)]
    pub ask_capacity_rub: Option<f64>,
    #[serde(default)]
    pub total_capacity_rub: Option<f64>,
    #[serde(default)]
    pub imbalance_top1: Option<f64>,
    #[serde(default)]
    pub imbalance_top5: Option<f64>,
    #[serde(default)]
    pub pressure_score: Option<f64>,

    /// From calculated_metrics (DB). Relative volatility, fraction (e.g. 0.05 = 5%).
    #[serde(default)]
    pub volatility_rel: Option<f64>,
    /// From calculated_metrics (DB). Momentum % over window.
    #[serde(default)]
    pub momentum_pct: Option<f64>,
    /// From calculated_metrics (DB). Toxicity proxy.
    #[serde(default)]
    pub toxicity_proxy: Option<f64>,
    /// From calculated_metrics (DB). Top of book bid qty.
    #[serde(default)]
    pub top_bid_qty: Option<f64>,
    /// From calculated_metrics (DB). Top of book ask qty.
    #[serde(default)]
    pub top_ask_qty: Option<f64>,
    /// From calculated_metrics. Order Flow Imbalance between snapshots.
    #[serde(default)]
    pub ofi: Option<f64>,
    /// From calculated_metrics. RSI(14) on mid_price.
    #[serde(default)]
    pub rsi_14: Option<f64>,
    /// From calculated_metrics. (max(mid)-min(mid))/min(mid)*100 over window.
    #[serde(default)]
    pub vol_range_pct: Option<f64>,
    /// From calculated_metrics. Z-score of mid_price in window.
    #[serde(default)]
    pub mid_zscore: Option<f64>,
    /// From calculated_metrics. Trade volume in 1m bucket (from raw T).
    #[serde(default)]
    pub volume_1m: Option<f64>,
    #[serde(default)]
    pub buy_vol_1m: Option<f64>,
    #[serde(default)]
    pub sell_vol_1m: Option<f64>,
    /// From calculated_metrics. VPIN from 1m buckets (volume imbalance over rolling window).
    #[serde(default)]
    pub vpin: Option<f64>,
    #[serde(default)]
    pub best_bid: Option<f64>,
    #[serde(default)]
    pub best_ask: Option<f64>,
    /// From calculated_metrics. Liquidity within 50 bps from mid (bid+ask volume).
    #[serde(default)]
    pub depth_50_bps: Option<f64>,
    /// Iceberg/large wall levels and spoofing flags; from calculated_metrics.
    #[serde(default)]
    pub iceberg_bid: Option<f64>,
    #[serde(default)]
    pub iceberg_ask: Option<f64>,
    #[serde(default)]
    pub large_wall_bid: Option<f64>,
    #[serde(default)]
    pub large_wall_ask: Option<f64>,
    #[serde(default)]
    pub iceberg_refill_rate: Option<f64>,
    #[serde(default)]
    pub iceberg_consume_rate: Option<f64>,
    #[serde(default)]
    pub spoofed_bid: Option<bool>,
    #[serde(default)]
    pub spoofed_ask: Option<bool>,
    #[serde(default)]
    pub is_dirty_book: Option<bool>,

    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub sequence: Option<i64>,
    #[serde(default)]
    pub bid_capacity_share: Option<f64>,
    #[serde(default)]
    pub capacity_ratio: Option<f64>,
    #[serde(default)]
    pub expected_slippage_bps: Option<f64>,
    #[serde(default)]
    pub avg_bid_size: Option<f64>,
    #[serde(default)]
    pub avg_ask_size: Option<f64>,

    // ── Fields present in MetricsRow but previously dropped ───────────────────
    #[serde(default)]
    pub obi_velocity: Option<f64>,
    #[serde(default)]
    pub toxicity_instant: Option<f64>,
    #[serde(default)]
    pub sma_20: Option<f64>,
    #[serde(default)]
    pub depth_velocity: Option<f64>,
    #[serde(default)]
    pub macd_line: Option<f64>,
    #[serde(default)]
    pub macd_signal: Option<f64>,
    #[serde(default)]
    pub macd_histogram: Option<f64>,
    #[serde(default)]
    pub bb_upper: Option<f64>,
    #[serde(default)]
    pub bb_middle: Option<f64>,
    #[serde(default)]
    pub bb_lower: Option<f64>,
    #[serde(default)]
    pub symmetry_ratio: Option<f64>,

    /// Версия схемы/детекторов микрометрик в пайплайне (для сопоставления с реплеем).
    #[serde(default)]
    pub micro_metrics_revision: Option<u32>,

    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orderbook: Option<OrderBookLevels>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QueryRequest {
    pub mode: String,
    pub ticker: Option<String>,
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
}

/// Ticker liquidity metadata from backend (for volume filter).
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)] // Used by TickerPanel in Task 3
pub struct TickerMetadata {
    pub ticker: String,
    pub avg_bid_capacity_rub: f64,
    pub avg_ask_capacity_rub: f64,
    pub total_avg_capacity: f64,
    pub liquidity_score: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct QueryResponse {
    #[allow(dead_code)]
    pub query_id: String,
    #[allow(dead_code)]
    pub mode: String,
    pub row_count: usize,
    pub data: Vec<serde_json::Value>,
    #[allow(dead_code)]
    pub aggregated: bool,
    pub execution_time_ms: u64,
}

/// Parse raw query data into MarketDataPoint list (for viewport/fullscan).
/// Rows without required fields may be skipped or partially filled.
pub fn parse_data_as_market_points(data: &[serde_json::Value]) -> Vec<MarketDataPoint> {
    data.iter()
        .filter_map(|v| serde_json::from_value(v.clone()).ok())
        .collect()
}

/// JSON from `GET /api/market-data/live/ws` → overlay point (mid + optional L2).
pub fn market_point_from_live_json(v: &serde_json::Value) -> Option<MarketDataPoint> {
    let kind = v.get("kind")?.as_str()?;
    let time = v
        .get("time")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| chrono::Utc::now().to_rfc3339());
    let mut pt = MarketDataPoint {
        time: Some(time),
        ticker: v
            .get("ticker")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string()),
        mid_price: v.get("mid_price").and_then(|x| x.as_f64()),
        best_bid: v.get("best_bid").and_then(|x| x.as_f64()),
        best_ask: v.get("best_ask").and_then(|x| x.as_f64()),
        spread_bps: v.get("spread_bps").and_then(|x| x.as_f64()),
        orderbook: None,
        ..Default::default()
    };
    if kind == "book" {
        let bids = v.get("orderbook_bids").and_then(|a| a.as_array())?;
        let asks = v.get("orderbook_asks").and_then(|a| a.as_array())?;
        let mut ob = OrderBookLevels {
            bids: Vec::new(),
            asks: Vec::new(),
        };
        for b in bids {
            let p = b.get("price").and_then(|x| x.as_f64()).unwrap_or(0.);
            let q = b.get("qty").and_then(|x| x.as_f64()).unwrap_or(0.);
            ob.bids.push((p, q));
        }
        for a in asks {
            let p = a.get("price").and_then(|x| x.as_f64()).unwrap_or(0.);
            let q = a.get("qty").and_then(|x| x.as_f64()).unwrap_or(0.);
            ob.asks.push((p, q));
        }
        ob.sanitize();
        pt.orderbook = Some(ob.normalize());
    }
    Some(pt)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OrderBookLevels {
    pub bids: Vec<(f64, f64)>, // (price, quantity)
    pub asks: Vec<(f64, f64)>,
}

impl OrderBookLevels {
    /// Remove NaN, Infinity, and negative values from orderbook levels.
    /// Retains only valid entries where both price > 0.0 AND qty > 0.0.
    pub fn sanitize(&mut self) {
        self.bids.retain_mut(|(price, qty)| {
            // Replace invalid values with 0.0
            if price.is_nan() || price.is_infinite() || *price < 0.0 {
                *price = 0.0;
            }
            if qty.is_nan() || qty.is_infinite() || *qty < 0.0 {
                *qty = 0.0;
            }
            // Retain only if both are positive
            *price > 0.0 && *qty > 0.0
        });

        self.asks.retain_mut(|(price, qty)| {
            if price.is_nan() || price.is_infinite() || *price < 0.0 {
                *price = 0.0;
            }
            if qty.is_nan() || qty.is_infinite() || *qty < 0.0 {
                *qty = 0.0;
            }
            *price > 0.0 && *qty > 0.0
        });
    }

    /// Normalize orderbook to exactly 20 bids and 20 asks.
    /// Pads with (0.0, 0.0) if < 20 levels, truncates if > 20 levels.
    /// Used to ensure AnimationState receives consistent 40-level layout.
    pub fn normalize(mut self) -> Self {
        self.bids.resize(20, (0.0, 0.0));
        self.asks.resize(20, (0.0, 0.0));
        self
    }
}

/// Helper function: sanitize orderbook in-place (removes invalid levels).
pub fn sanitize_orderbook(ob: &mut OrderBookLevels) {
    ob.sanitize();
}

/// Helper function: normalize orderbook to 20 bids + 20 asks (pads with zeros).
pub fn normalize_orderbook(ob: OrderBookLevels) -> OrderBookLevels {
    ob.normalize()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Candle {
    pub time: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
    pub depth_snapshot: Option<MarketDataPoint>,
    /// Sum of OFI values across all points in this candle's bucket.
    #[serde(default)]
    pub ofi_sum: f64,
    /// Sum of buy_vol_1m values across all points in this candle's bucket.
    #[serde(default)]
    pub buy_vol_sum: f64,
    /// Sum of sell_vol_1m values across all points in this candle's bucket.
    #[serde(default)]
    pub sell_vol_sum: f64,
    /// Average spread_bps across all points in this candle's bucket (0.0 if unavailable).
    #[serde(default)]
    pub avg_spread_bps: f64,
    /// False if this candle's time bucket has not yet closed (forming/live candle).
    #[serde(default = "default_true")]
    pub is_closed: bool,
}

fn default_true() -> bool {
    true
}

impl Candle {
    /// Interval (seconds) so that viewport points yield at most `max_candles` candles (~10 points/sec).
    pub fn viewport_interval_for_max_candles(points_len: usize, max_candles: usize) -> i64 {
        if points_len == 0 || max_candles == 0 {
            return 60;
        }
        let duration_secs = points_len as f64 / 10.0;
        let interval = (duration_secs / max_candles as f64).ceil() as i64;
        interval.max(1)
    }

    pub fn from_market_data_points(points: &[MarketDataPoint], interval_seconds: i64) -> Vec<Self> {
        use chrono::DateTime;
        use std::collections::HashMap;

        if points.is_empty() {
            return Vec::new();
        }

        // Group by time bucket
        let mut buckets: HashMap<i64, Vec<&MarketDataPoint>> = HashMap::new();

        for point in points {
            if let Some(time_str) = &point.time {
                let timestamp = if let Ok(dt) = DateTime::parse_from_rfc3339(time_str) {
                    dt.timestamp()
                } else {
                    match chrono::NaiveDateTime::parse_from_str(time_str, "%Y-%m-%d %H:%M:%S") {
                        Ok(naive_dt) => {
                            use chrono::TimeZone;
                            chrono::Utc.from_utc_datetime(&naive_dt).timestamp()
                        }
                        Err(_) => continue,
                    }
                };

                let bucket = timestamp / interval_seconds;
                buckets.entry(bucket).or_insert_with(Vec::new).push(point);
            }
        }

        // Convert to candles
        let mut candles: Vec<_> = buckets
            .into_iter()
            .filter_map(|(bucket, bucket_points)| {
                if bucket_points.is_empty() {
                    return None;
                }

                let prices: Vec<f64> = bucket_points
                    .iter()
                    .filter_map(|p| {
                        if let Some(mid) = p.mid_price {
                            Some(mid)
                        } else if let Some(spread_bps) = p.spread_bps {
                            Some(100.0 + spread_bps * 0.1)
                        } else {
                            None
                        }
                    })
                    .collect();

                if prices.is_empty() {
                    return None;
                }

                let open = prices[0];
                let close = prices[prices.len() - 1];
                let high = prices.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let low = prices.iter().copied().fold(f64::INFINITY, f64::min);

                let volume = bucket_points
                    .iter()
                    .filter_map(|p| {
                        let bid = p.bid_capacity_rub.unwrap_or(0.0);
                        let ask = p.ask_capacity_rub.unwrap_or(0.0);
                        Some(bid + ask)
                    })
                    .sum();

                let time =
                    chrono::DateTime::from_timestamp(bucket * interval_seconds, 0)?.to_rfc3339();

                let mid_idx = bucket_points.len() / 2;
                let depth_snapshot = bucket_points.get(mid_idx).map(|p| (*p).clone());

                let ofi_sum = bucket_points.iter().filter_map(|p| p.ofi).sum::<f64>();
                let buy_vol_sum = bucket_points
                    .iter()
                    .filter_map(|p| p.buy_vol_1m)
                    .sum::<f64>();
                let sell_vol_sum = bucket_points
                    .iter()
                    .filter_map(|p| p.sell_vol_1m)
                    .sum::<f64>();
                let spread_vals: Vec<f64> =
                    bucket_points.iter().filter_map(|p| p.spread_bps).collect();
                let avg_spread_bps = if spread_vals.is_empty() {
                    0.0
                } else {
                    spread_vals.iter().sum::<f64>() / spread_vals.len() as f64
                };

                Some(Candle {
                    time,
                    open,
                    high,
                    low,
                    close,
                    volume,
                    depth_snapshot,
                    ofi_sum,
                    buy_vol_sum,
                    sell_vol_sum,
                    avg_spread_bps,
                    is_closed: true,
                })
            })
            .collect();

        candles.sort_by(|a, b| a.time.cmp(&b.time));
        candles
    }
}

/// Returns the exchange lot size for a MOEX ticker.
/// Fallback is 1 (safe for any unknown instrument).
pub fn lot_size_for_ticker(ticker: &str) -> u32 {
    match ticker {
        "SBER" | "SBERF" | "SBERP" => 10,
        "GAZP" => 10,
        "LKOH" => 1,
        "TCSG" => 1,
        "NVTK" => 1,
        "ROSN" => 1,
        "GMKN" => 1,
        t if t.starts_with("Si") => 1000,
        t if t.starts_with("RI") => 1,
        _ => 1,
    }
}

/// Fallback min price increment when instrument metadata is unavailable.
/// Uses the same coarse **class** patterns as `lot_size_for_ticker`, not per-ticker tables.
pub fn default_min_price_step_for_ticker_class(ticker: &str) -> f64 {
    if ticker.starts_with("Si") {
        1.0
    } else if ticker.starts_with("RI") || ticker.starts_with("MX") {
        10.0
    } else {
        0.01
    }
}

/// Convert a `MetricsRow` (from bincode viewport protocol) to a `MarketDataPoint`.
///
/// Top-20 L2 levels embedded in `MetricsRow` are reconstructed into `OrderBookLevels`.
/// Time is formatted as "YYYY-MM-DD HH:MM:SS" UTC from `time_ms`.
pub fn market_point_from_metrics_row(r: &jitro_engine::MetricsRow) -> MarketDataPoint {
    let time = if r.time_ms > 0 {
        chrono::DateTime::from_timestamp_millis(r.time_ms)
            .map(|dt: chrono::DateTime<chrono::Utc>| dt.format("%Y-%m-%d %H:%M:%S").to_string())
    } else {
        None
    };

    let orderbook = {
        macro_rules! level {
            ($p:expr, $q:expr) => {
                $p.filter(|&p| p > 0.0)
                    .and_then(|p| $q.filter(|&q| q > 0.0).map(|q| (p, q)))
            };
        }
        let bids: Vec<(f64, f64)> = [
            level!(r.bid_price_1, r.bid_qty_1),
            level!(r.bid_price_2, r.bid_qty_2),
            level!(r.bid_price_3, r.bid_qty_3),
            level!(r.bid_price_4, r.bid_qty_4),
            level!(r.bid_price_5, r.bid_qty_5),
            level!(r.bid_price_6, r.bid_qty_6),
            level!(r.bid_price_7, r.bid_qty_7),
            level!(r.bid_price_8, r.bid_qty_8),
            level!(r.bid_price_9, r.bid_qty_9),
            level!(r.bid_price_10, r.bid_qty_10),
            level!(r.bid_price_11, r.bid_qty_11),
            level!(r.bid_price_12, r.bid_qty_12),
            level!(r.bid_price_13, r.bid_qty_13),
            level!(r.bid_price_14, r.bid_qty_14),
            level!(r.bid_price_15, r.bid_qty_15),
            level!(r.bid_price_16, r.bid_qty_16),
            level!(r.bid_price_17, r.bid_qty_17),
            level!(r.bid_price_18, r.bid_qty_18),
            level!(r.bid_price_19, r.bid_qty_19),
            level!(r.bid_price_20, r.bid_qty_20),
        ]
        .into_iter()
        .flatten()
        .collect();
        let asks: Vec<(f64, f64)> = [
            level!(r.ask_price_1, r.ask_qty_1),
            level!(r.ask_price_2, r.ask_qty_2),
            level!(r.ask_price_3, r.ask_qty_3),
            level!(r.ask_price_4, r.ask_qty_4),
            level!(r.ask_price_5, r.ask_qty_5),
            level!(r.ask_price_6, r.ask_qty_6),
            level!(r.ask_price_7, r.ask_qty_7),
            level!(r.ask_price_8, r.ask_qty_8),
            level!(r.ask_price_9, r.ask_qty_9),
            level!(r.ask_price_10, r.ask_qty_10),
            level!(r.ask_price_11, r.ask_qty_11),
            level!(r.ask_price_12, r.ask_qty_12),
            level!(r.ask_price_13, r.ask_qty_13),
            level!(r.ask_price_14, r.ask_qty_14),
            level!(r.ask_price_15, r.ask_qty_15),
            level!(r.ask_price_16, r.ask_qty_16),
            level!(r.ask_price_17, r.ask_qty_17),
            level!(r.ask_price_18, r.ask_qty_18),
            level!(r.ask_price_19, r.ask_qty_19),
            level!(r.ask_price_20, r.ask_qty_20),
        ]
        .into_iter()
        .flatten()
        .collect();
        if bids.is_empty() && asks.is_empty() {
            None
        } else {
            Some(OrderBookLevels { bids, asks })
        }
    };

    let opt_f = |v: f64| if v.is_finite() { Some(v) } else { None };
    let opt_f_pos = |v: f64| {
        if v.is_finite() && v > 0.0 {
            Some(v)
        } else {
            None
        }
    };

    MarketDataPoint {
        time,
        ticker: if r.ticker.is_empty() {
            None
        } else {
            Some(r.ticker.clone())
        },
        mid_price: opt_f_pos(r.mid_price),
        spread_bps: opt_f(r.spread_bps),
        imbalance_top1: opt_f(r.imbalance_top1),
        best_bid: opt_f_pos(r.best_bid),
        best_ask: opt_f_pos(r.best_ask),
        top_bid_qty: opt_f(r.top_bid_qty),
        top_ask_qty: opt_f(r.top_ask_qty),
        sequence: r.sequence,
        bid_capacity_rub: r.bid_capacity_rub.and_then(|v| opt_f(v)),
        ask_capacity_rub: r.ask_capacity_rub.and_then(|v| opt_f(v)),
        total_capacity_rub: r.total_capacity_rub.and_then(|v| opt_f(v)),
        imbalance_top5: r.imbalance_top5.and_then(|v| opt_f(v)),
        pressure_score: r.pressure_score.and_then(|v| opt_f(v)),
        depth_50_bps: r.depth_50_bps.and_then(|v| opt_f(v)),
        iceberg_bid: r.iceberg_bid.and_then(|v| opt_f(v)),
        iceberg_ask: r.iceberg_ask.and_then(|v| opt_f(v)),
        large_wall_bid: r.large_wall_bid.and_then(|v| opt_f(v)),
        large_wall_ask: r.large_wall_ask.and_then(|v| opt_f(v)),
        iceberg_refill_rate: r.iceberg_refill_rate.and_then(|v| opt_f(v)),
        spoofed_bid: r.spoofed_bid,
        spoofed_ask: r.spoofed_ask,
        is_dirty_book: r.is_dirty_book,
        bid_capacity_share: r.bid_capacity_share.and_then(|v| opt_f(v)),
        expected_slippage_bps: r.expected_slippage_bps.and_then(|v| opt_f(v)),
        avg_bid_size: r.avg_bid_size.and_then(|v| opt_f(v)),
        avg_ask_size: r.avg_ask_size.and_then(|v| opt_f(v)),
        symmetry_ratio: Some(r.symmetry_ratio),
        orderbook,
        ..Default::default()
    }
}

/// Build order book levels from raw L2 tuples (e.g. GET `/candles/l2` or `CandleRow` bids/asks).
pub fn order_book_levels_from_l2_tuples(
    bids: &[(f64, f64); 20],
    asks: &[(f64, f64); 20],
) -> Option<OrderBookLevels> {
    let bids: Vec<(f64, f64)> = bids
        .iter()
        .copied()
        .filter(|(p, q)| *p > 0.0 && *q > 0.0)
        .collect();
    let asks: Vec<(f64, f64)> = asks
        .iter()
        .copied()
        .filter(|(p, q)| *p > 0.0 && *q > 0.0)
        .collect();
    if bids.is_empty() && asks.is_empty() {
        None
    } else {
        Some(OrderBookLevels { bids, asks })
    }
}

/// Convert a server-aggregated `CandleRow` to a `Candle` for rendering.
/// Reconstructs `depth_snapshot` (MarketDataPoint) from L2 arrays.
pub fn candle_from_candle_row(r: &jitro_engine::CandleRow) -> Candle {
    let time = chrono::DateTime::from_timestamp_millis(r.time_ms)
        .map(|dt: chrono::DateTime<chrono::Utc>| dt.to_rfc3339())
        .unwrap_or_default();

    let orderbook = {
        let empty: [(f64, f64); 20] = [(0.0, 0.0); 20];
        let bids_arr = r.bids.as_ref().unwrap_or(&empty);
        let asks_arr = r.asks.as_ref().unwrap_or(&empty);
        order_book_levels_from_l2_tuples(bids_arr, asks_arr)
    };

    let depth_snapshot = Some(MarketDataPoint {
        time: Some(time.clone()),
        ticker: if r.ticker.is_empty() {
            None
        } else {
            Some(r.ticker.clone())
        },
        mid_price: {
            let mid = (r.open + r.close) / 2.0;
            if mid > 0.0 {
                Some(mid)
            } else {
                None
            }
        },
        total_capacity_rub: Some(r.avg_total_capacity_rub),
        spread_bps: if r.avg_spread_bps.is_finite() && r.avg_spread_bps > 0.0 {
            Some(r.avg_spread_bps)
        } else {
            None
        },
        imbalance_top1: if r.avg_imbalance.is_finite() {
            Some(r.avg_imbalance)
        } else {
            None
        },
        bid_capacity_rub: r.avg_bid_capacity_rub,
        ask_capacity_rub: r.avg_ask_capacity_rub,
        pressure_score: r.avg_pressure_score,
        depth_50_bps: r.avg_depth_50_bps,
        expected_slippage_bps: r.avg_expected_slippage_bps,
        top_bid_qty: r.avg_top_bid_qty,
        top_ask_qty: r.avg_top_ask_qty,
        avg_bid_size: r.avg_bid_size,
        avg_ask_size: r.avg_ask_size,
        symmetry_ratio: r.avg_symmetry_ratio,
        iceberg_refill_rate: r.avg_iceberg_refill_rate,
        iceberg_bid: r.peak_iceberg_bid,
        iceberg_ask: r.peak_iceberg_ask,
        large_wall_bid: r.last_large_wall_bid,
        large_wall_ask: r.last_large_wall_ask,
        spoofed_bid: r.any_spoofed_bid,
        spoofed_ask: r.any_spoofed_ask,
        is_dirty_book: r.any_dirty_book,
        orderbook,
        ..Default::default()
    });

    Candle {
        time,
        open: r.open,
        high: r.high,
        low: r.low,
        close: r.close,
        volume: r.volume,
        ofi_sum: 0.0,
        buy_vol_sum: 0.0,
        sell_vol_sum: 0.0,
        avg_spread_bps: r.avg_spread_bps,
        depth_snapshot,
        is_closed: true,
    }
}

#[cfg(test)]
mod sanitization_tests {
    use super::*;

    #[test]
    fn test_sanitize_nan_infinity() {
        let mut ob = OrderBookLevels {
            bids: vec![
                (f64::NAN, 100.0),
                (50.0, f64::INFINITY),
                (40.0, -10.0),
                (39.0, 50.0),
            ],
            asks: vec![(60.0, 150.0)],
        };

        sanitize_orderbook(&mut ob);

        // Only valid bid should remain
        assert_eq!(ob.bids.len(), 1);
        assert_eq!(ob.bids[0], (39.0, 50.0));
        assert_eq!(ob.asks.len(), 1);
    }

    #[test]
    fn test_normalize_incomplete() {
        let ob = OrderBookLevels {
            bids: vec![(50.0, 100.0), (49.0, 80.0)],
            asks: vec![(51.0, 90.0)],
        };

        let normalized = normalize_orderbook(ob);

        assert_eq!(normalized.bids.len(), 20);
        assert_eq!(normalized.asks.len(), 20);
        assert_eq!(normalized.bids[2], (0.0, 0.0));
    }

    #[test]
    fn test_normalize_oversized() {
        // Create orderbook with > 20 levels
        let mut bids = Vec::new();
        for i in 0..25 {
            bids.push((100.0 - i as f64, 50.0));
        }
        let mut asks = Vec::new();
        for i in 0..30 {
            asks.push((101.0 + i as f64, 60.0));
        }

        let ob = OrderBookLevels { bids, asks };

        let normalized = normalize_orderbook(ob);

        // Must truncate to exactly 20
        assert_eq!(normalized.bids.len(), 20);
        assert_eq!(normalized.asks.len(), 20);

        // First level should be preserved
        assert_eq!(normalized.bids[0], (100.0, 50.0));
        assert_eq!(normalized.asks[0], (101.0, 60.0));

        // Last level should be truncated (not the 25th or 30th)
        assert_eq!(normalized.bids[19], (81.0, 50.0));
        assert_eq!(normalized.asks[19], (120.0, 60.0));
    }
}
