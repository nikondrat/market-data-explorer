//! Data model for the Universal Pattern Scanner condition builder.

/// Якорь для MFE/MAE (совпадает с `MfeAnchorMode` в backend `scanner.rs`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MfeAnchorMode {
    #[default]
    Mid,
    SyntheticBid,
    SyntheticAsk,
}

impl MfeAnchorMode {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Mid => "mid",
            Self::SyntheticBid => "bid (mid−½spr)",
            Self::SyntheticAsk => "ask (mid+½spr)",
        }
    }

    pub fn all() -> &'static [MfeAnchorMode] {
        &[Self::Mid, Self::SyntheticBid, Self::SyntheticAsk]
    }
}

/// Available pre-computed metric columns for condition building.
/// These are all available in the `base_metrics` CTE of the scanner SQL.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ConditionMetric {
    SpreadBps,
    AvgSpread1m,
    AvgSpread30s,
    AvgSpread5m,
    TickerAvg,
    Ofi,
    AvgOfi1m,
    AvgOfi30s,
    AvgOfi5m,
    PressureScore,
    AvgPressure1m,
    AvgPressure30s,
    AvgPressure5m,
    ToxicityInstant,
    /// Совпадает с backend `scanner.rs` (extract-pattern / SQL).
    LargeWallBid,
    LargeWallAsk,
    IcebergBid,
    IcebergAsk,
    BuyPressure,
    TopBidQty,
    TopAskQty,
    WallBidQty,
    WallAskQty,
    LargeWallBidPersistence,
    LargeWallAskPersistence,
    WallBidDistBps,
    WallAskDistBps,
    SpoofedBid,
    SpoofedAsk,
    IsDirtyBook,
    ImbalanceTop5,
    Vpin,
    /// Старые пресеты; не показывается в списке метрик, вырезается из SQL и из запросов к API.
    #[serde(rename = "MarketRs1m")]
    RemovedMarketRs1m,
    #[serde(rename = "MarketCorr30m")]
    RemovedMarketCorr30m,
    MidPrice,
    MidZscore,
    ObiVelocity,
    DepthVelocity,
    Rsi14,
    MacdHistogram,
    VolRangePct,
    ExpectedSlippageBps,
    BidCapacityShare,
    SymmetryRatio,
    /// Скользящая медиана спреда, 30 min RANGE — см. `median_spread_30m` в backend.
    MedianSpread30m,
    /// См. `bid_top5_share` в backend `scanner.rs`.
    BidTop5Share,
    BidMaxMedianRatio,
    AskTop5Share,
    AskMaxMedianRatio,
}

impl ConditionMetric {
    pub fn sql_name(&self) -> &'static str {
        match self {
            Self::SpreadBps => "spread_bps",
            Self::AvgSpread1m => "avg_spread_1m",
            Self::AvgSpread30s => "avg_spread_30s",
            Self::AvgSpread5m => "avg_spread_5m",
            Self::TickerAvg => "ticker_avg",
            Self::Ofi => "ofi",
            Self::AvgOfi1m => "avg_ofi_1m",
            Self::AvgOfi30s => "avg_ofi_30s",
            Self::AvgOfi5m => "avg_ofi_5m",
            Self::PressureScore => "pressure_score",
            Self::AvgPressure1m => "avg_pressure_1m",
            Self::AvgPressure30s => "avg_pressure_30s",
            Self::AvgPressure5m => "avg_pressure_5m",
            Self::ToxicityInstant => "toxicity_instant",
            Self::LargeWallBid => "large_wall_bid",
            Self::LargeWallAsk => "large_wall_ask",
            Self::IcebergBid => "iceberg_bid",
            Self::IcebergAsk => "iceberg_ask",
            Self::BuyPressure => "buy_pressure",
            Self::TopBidQty => "top_bid_qty",
            Self::TopAskQty => "top_ask_qty",
            Self::WallBidQty => "wall_bid_qty",
            Self::WallAskQty => "wall_ask_qty",
            Self::LargeWallBidPersistence => "large_wall_bid_persistence",
            Self::LargeWallAskPersistence => "large_wall_ask_persistence",
            Self::WallBidDistBps => "wall_bid_dist_bps",
            Self::WallAskDistBps => "wall_ask_dist_bps",
            Self::SpoofedBid => "spoofed_bid",
            Self::SpoofedAsk => "spoofed_ask",
            Self::IsDirtyBook => "is_dirty_book",
            Self::ImbalanceTop5 => "imbalance_top5",
            Self::Vpin => "vpin",
            Self::RemovedMarketRs1m => "_removed_rs",
            Self::RemovedMarketCorr30m => "_removed_corr",
            Self::MidPrice => "mid_price",
            Self::MidZscore => "mid_zscore",
            Self::ObiVelocity => "obi_velocity",
            Self::DepthVelocity => "depth_velocity",
            Self::Rsi14 => "rsi_14",
            Self::MacdHistogram => "macd_histogram",
            Self::VolRangePct => "vol_range_pct",
            Self::ExpectedSlippageBps => "expected_slippage_bps",
            Self::BidCapacityShare => "bid_capacity_share",
            Self::SymmetryRatio => "symmetry_ratio",
            Self::MedianSpread30m => "median_spread_30m",
            Self::BidTop5Share => "bid_top5_share",
            Self::BidMaxMedianRatio => "bid_max_median_ratio",
            Self::AskTop5Share => "ask_top5_share",
            Self::AskMaxMedianRatio => "ask_max_median_ratio",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::SpreadBps => "spread_bps",
            Self::AvgSpread1m => "avg_spread_1m",
            Self::AvgSpread30s => "S30s",
            Self::AvgSpread5m => "S5m",
            Self::TickerAvg => "ticker_avg",
            Self::Ofi => "ofi",
            Self::AvgOfi1m => "avg_ofi_1m",
            Self::AvgOfi30s => "OFI30s",
            Self::AvgOfi5m => "OFI5m",
            Self::PressureScore => "pressure_score",
            Self::AvgPressure1m => "avg_pressure_1m",
            Self::AvgPressure30s => "P30s",
            Self::AvgPressure5m => "P5m",
            Self::ToxicityInstant => "Tox",
            Self::LargeWallBid => "WallBid",
            Self::LargeWallAsk => "WallAsk",
            Self::IcebergBid => "IceBid",
            Self::IcebergAsk => "IceAsk",
            Self::BuyPressure => "BuyP",
            Self::TopBidQty => "Bid1",
            Self::TopAskQty => "Ask1",
            Self::WallBidQty => "WallBidQ",
            Self::WallAskQty => "WallAskQ",
            Self::LargeWallBidPersistence => "WallBidPers",
            Self::LargeWallAskPersistence => "WallAskPers",
            Self::WallBidDistBps => "WbDist",
            Self::WallAskDistBps => "WaDist",
            Self::SpoofedBid => "SpoofB",
            Self::SpoofedAsk => "SpoofA",
            Self::IsDirtyBook => "Dirty",
            Self::ImbalanceTop5 => "imbalance_top5",
            Self::Vpin => "vpin",
            Self::RemovedMarketRs1m => "(removed)",
            Self::RemovedMarketCorr30m => "(removed)",
            Self::MidPrice => "mid_price",
            Self::MidZscore => "mid_zscore",
            Self::ObiVelocity => "OBIvel",
            Self::DepthVelocity => "Dvel",
            Self::Rsi14 => "RSI",
            Self::MacdHistogram => "MACD_hist",
            Self::VolRangePct => "VRange",
            Self::ExpectedSlippageBps => "Slip",
            Self::BidCapacityShare => "Bid%",
            Self::SymmetryRatio => "Sym",
            Self::MedianSpread30m => "MedS30m",
            Self::BidTop5Share => "BidTop5%",
            Self::BidMaxMedianRatio => "BidMax/Med",
            Self::AskTop5Share => "AskTop5%",
            Self::AskMaxMedianRatio => "AskMax/Med",
        }
    }

    pub fn all() -> &'static [ConditionMetric] {
        use ConditionMetric::*;
        &[
            SpreadBps,
            AvgSpread1m,
            AvgSpread30s,
            AvgSpread5m,
            TickerAvg,
            Ofi,
            AvgOfi1m,
            AvgOfi30s,
            AvgOfi5m,
            PressureScore,
            AvgPressure1m,
            AvgPressure30s,
            AvgPressure5m,
            ToxicityInstant,
            LargeWallBid,
            LargeWallAsk,
            IcebergBid,
            IcebergAsk,
            BuyPressure,
            TopBidQty,
            TopAskQty,
            WallBidQty,
            WallAskQty,
            LargeWallBidPersistence,
            LargeWallAskPersistence,
            WallBidDistBps,
            WallAskDistBps,
            SpoofedBid,
            SpoofedAsk,
            IsDirtyBook,
            ImbalanceTop5,
            Vpin,
            MidPrice,
            MidZscore,
            ObiVelocity,
            DepthVelocity,
            Rsi14,
            MacdHistogram,
            VolRangePct,
            ExpectedSlippageBps,
            BidCapacityShare,
            SymmetryRatio,
            MedianSpread30m,
            BidTop5Share,
            BidMaxMedianRatio,
            AskTop5Share,
            AskMaxMedianRatio,
        ]
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ConditionOp {
    Lt,
    Lte,
    Gt,
    Gte,
    Eq,
}

impl ConditionOp {
    pub fn sql(&self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Lte => "<=",
            Self::Gt => ">",
            Self::Gte => ">=",
            Self::Eq => "=",
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Lt => "<",
            Self::Lte => "≤",
            Self::Gt => ">",
            Self::Gte => "≥",
            Self::Eq => "=",
        }
    }
    pub fn all() -> &'static [ConditionOp] {
        use ConditionOp::*;
        &[Lt, Lte, Gt, Gte, Eq]
    }
}

/// Right-hand side of a condition.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ConditionRhs {
    /// Literal number: `spread_bps < 5.0`
    Constant(f64),
    /// Another metric column: `spread_bps < ofi`
    Column(ConditionMetric),
    /// Scaled metric: `spread_bps < 0.5 * avg_spread_1m`
    Scaled {
        factor: f64,
        metric: ConditionMetric,
    },
    /// Raw SQL expression (advanced fallback)
    Raw(String),
}

impl ConditionRhs {
    pub fn to_sql(&self) -> String {
        match self {
            Self::Constant(v) => format!("{}", round_sig(*v, 4)),
            Self::Column(m) => m.sql_name().to_string(),
            Self::Scaled { factor, metric } => {
                format!("{} * {}", round_sig(*factor, 4), metric.sql_name())
            }
            Self::Raw(s) => s.clone(),
        }
    }

    /// Discriminant for combobox rendering.
    pub fn rhs_type_label(&self) -> &'static str {
        match self {
            Self::Constant(_) => "const",
            Self::Column(_) => "col",
            Self::Scaled { .. } => "factor × col",
            Self::Raw(_) => "raw SQL",
        }
    }
}

/// Logic connector placed BEFORE this condition (ignored for index 0).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ConditionLogic {
    And,
    Or,
}

/// One row in the visual condition builder.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PatternCondition {
    pub metric: ConditionMetric,
    pub op: ConditionOp,
    pub rhs: ConditionRhs,
    /// Connector before this row (ignored for first row).
    pub logic: ConditionLogic,
}

/// One stage in a sequence pattern.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PatternStage {
    pub conditions: Vec<PatternCondition>,
    /// Max time allowed to transition to the next stage (minutes).
    pub max_wait_min: u32,
    pub label: String,
}

impl Default for PatternStage {
    fn default() -> Self {
        Self {
            conditions: vec![PatternCondition::default()],
            max_wait_min: 5,
            label: "Stage".to_string(),
        }
    }
}

/// A complete sequence of stages.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, Default)]
pub struct PatternSequence {
    pub stages: Vec<PatternStage>,
}

/// Условия с устаревшими метриками RS/корреляции (десериализация старых пресетов).
pub fn condition_uses_removed_metric(c: &PatternCondition) -> bool {
    use ConditionMetric::*;
    if matches!(c.metric, RemovedMarketRs1m | RemovedMarketCorr30m) {
        return true;
    }
    match &c.rhs {
        ConditionRhs::Column(m) | ConditionRhs::Scaled { metric: m, .. } => {
            matches!(m, RemovedMarketRs1m | RemovedMarketCorr30m)
        }
        _ => false,
    }
}

/// Удаляет из последовательности условия с метриками, убранными из API.
pub fn scrub_removed_scanner_metrics(seq: &mut PatternSequence) {
    for stage in &mut seq.stages {
        stage
            .conditions
            .retain(|c| !condition_uses_removed_metric(c));
    }
}

/// Двухстадийный шаблон «spring narrowing» (roadmap §1.1). База фаз — **`avg_spread_1m`**.
/// Фаза B: OFI относительно **`avg_ofi_1m`**.
pub fn spring_narrowing_preset() -> PatternSequence {
    PatternSequence {
        stages: vec![
            PatternStage {
                label: "Phase A — wide spread".to_string(),
                max_wait_min: 15,
                conditions: vec![PatternCondition {
                    metric: ConditionMetric::SpreadBps,
                    op: ConditionOp::Gt,
                    rhs: ConditionRhs::Scaled {
                        factor: 1.2,
                        metric: ConditionMetric::AvgSpread1m,
                    },
                    logic: ConditionLogic::And,
                }],
            },
            PatternStage {
                label: "Phase B — narrow + flow".to_string(),
                max_wait_min: 15,
                conditions: vec![
                    PatternCondition {
                        metric: ConditionMetric::SpreadBps,
                        op: ConditionOp::Lt,
                        rhs: ConditionRhs::Scaled {
                            factor: 0.65,
                            metric: ConditionMetric::AvgSpread1m,
                        },
                        logic: ConditionLogic::And,
                    },
                    PatternCondition {
                        metric: ConditionMetric::Ofi,
                        op: ConditionOp::Gt,
                        rhs: ConditionRhs::Scaled {
                            factor: 1.15,
                            metric: ConditionMetric::AvgOfi1m,
                        },
                        logic: ConditionLogic::And,
                    },
                ],
            },
        ],
    }
}

/// Узкий/широкий спред относительно **медианы** спреда в 30m окне (`median_spread_30m` в `base_metrics`).
pub fn narrow_spread_median_preset() -> PatternSequence {
    PatternSequence {
        stages: vec![
            PatternStage {
                label: "Phase A — wide vs median 30m".to_string(),
                max_wait_min: 15,
                conditions: vec![PatternCondition {
                    metric: ConditionMetric::SpreadBps,
                    op: ConditionOp::Gt,
                    rhs: ConditionRhs::Scaled {
                        factor: 1.2,
                        metric: ConditionMetric::MedianSpread30m,
                    },
                    logic: ConditionLogic::And,
                }],
            },
            PatternStage {
                label: "Phase B — narrow vs median + flow".to_string(),
                max_wait_min: 15,
                conditions: vec![
                    PatternCondition {
                        metric: ConditionMetric::SpreadBps,
                        op: ConditionOp::Lt,
                        rhs: ConditionRhs::Scaled {
                            factor: 0.55,
                            metric: ConditionMetric::MedianSpread30m,
                        },
                        logic: ConditionLogic::And,
                    },
                    PatternCondition {
                        metric: ConditionMetric::Ofi,
                        op: ConditionOp::Gt,
                        rhs: ConditionRhs::Scaled {
                            factor: 1.15,
                            metric: ConditionMetric::AvgOfi1m,
                        },
                        logic: ConditionLogic::And,
                    },
                ],
            },
        ],
    }
}

impl Default for PatternCondition {
    fn default() -> Self {
        Self {
            metric: ConditionMetric::SpreadBps,
            op: ConditionOp::Lt,
            rhs: ConditionRhs::Scaled {
                factor: 0.5,
                metric: ConditionMetric::AvgSpread1m,
            },
            logic: ConditionLogic::And,
        }
    }
}

impl PatternCondition {
    pub fn mirror(&mut self) {
        // Mirror operator
        self.op = match self.op {
            ConditionOp::Lt => ConditionOp::Gt,
            ConditionOp::Lte => ConditionOp::Gte,
            ConditionOp::Gt => ConditionOp::Lt,
            ConditionOp::Gte => ConditionOp::Lte,
            ConditionOp::Eq => ConditionOp::Eq,
        };

        // Mirror constant if it's likely directional (OFI, Pressure, Z-Score)
        match self.metric {
            ConditionMetric::Ofi
            | ConditionMetric::AvgOfi1m
            | ConditionMetric::PressureScore
            | ConditionMetric::AvgPressure1m
            | ConditionMetric::MidZscore
            | ConditionMetric::ImbalanceTop5 => {
                if let ConditionRhs::Constant(v) = &mut self.rhs {
                    *v = -(*v);
                }
            }
            _ => {}
        }
    }
}

/// Convert a list of conditions to a SQL WHERE clause body (no "WHERE" keyword).
/// Returns "1=1" if the list is empty.
pub fn conditions_to_sql(conditions: &[PatternCondition]) -> String {
    let conditions: Vec<&PatternCondition> = conditions
        .iter()
        .filter(|c| !condition_uses_removed_metric(c))
        .collect();
    if conditions.is_empty() {
        return "1=1".to_string();
    }
    let mut parts = Vec::new();
    for (i, c) in conditions.iter().enumerate() {
        let clause = format!("{} {} {}", c.metric.sql_name(), c.op.sql(), c.rhs.to_sql());
        if i == 0 {
            parts.push(clause);
        } else {
            let kw = match c.logic {
                ConditionLogic::And => "AND",
                ConditionLogic::Or => "OR",
            };
            parts.push(format!("{} {}", kw, clause));
        }
    }
    parts.join("\n  ")
}

/// Convert a sequence of stages to a Lua strategy script.
/// Generate scanner conditions from metric snapshots at selected candles.
///
/// Algorithm:
/// 1. For each metric: compute deviation score = (observed - neutral) / typical_sigma
/// 2. Rank all metrics by |deviation_score| descending
/// 3. Include all metrics with |score| > 1.0 (at least 1-sigma away from normal)
/// 4. Use 70% of observed as threshold (allows for natural variation when scanning)
/// Cap at 10 conditions to avoid over-fitting.
pub fn suggest_conditions_from_metrics(
    snapshots: &[crate::client::backend::MetricSnapshot],
) -> Vec<PatternCondition> {
    if snapshots.is_empty() {
        return Vec::new();
    }

    let n = snapshots.len() as f64;

    // --- compute averages for all metrics ---
    macro_rules! avg {
        ($field:ident) => {
            snapshots.iter().map(|s| s.$field).sum::<f64>() / n
        };
    }
    let avg_spread = avg!(spread_bps);
    let avg_spread_1m = avg!(avg_spread_1m);
    let avg_ticker_avg = avg!(ticker_avg);
    let avg_ofi = avg!(ofi);
    let avg_tox = avg!(toxicity_instant);
    let avg_imb = avg!(imbalance_top5);
    let avg_mid_zscore = avg!(mid_zscore);
    let avg_rsi = avg!(rsi_14);
    let avg_obi_vel = avg!(obi_velocity);
    let avg_dvel = avg!(depth_velocity);
    let avg_vpin = avg!(vpin);
    let avg_slip = avg!(expected_slippage_bps);
    let avg_bid_share = avg!(bid_capacity_share);
    let avg_vrange = avg!(vol_range_pct);
    let avg_macd = avg!(macd_histogram);
    let avg_sym = avg!(symmetry_ratio);
    let avg_pressure = avg!(pressure_score);

    // --- Metric descriptor: (neutral_value, typical_1sigma, metric_enum, observed_avg) ---
    // Sigma values are empirical for MOEX 1m bars. Larger sigma = less sensitive.
    struct M {
        neutral: f64,
        sigma: f64,
        metric: ConditionMetric,
        observed: f64,
    }
    let metrics = vec![
        // Spread: neutral = ticker_avg, sigma = ticker_avg/2
        M {
            neutral: avg_ticker_avg.max(3.0),
            sigma: avg_ticker_avg.max(3.0) / 2.0,
            metric: ConditionMetric::SpreadBps,
            observed: avg_spread,
        },
        // Slippage: neutral = spread, sigma = spread/2
        M {
            neutral: avg_spread,
            sigma: avg_spread.max(1.0) / 2.0,
            metric: ConditionMetric::ExpectedSlippageBps,
            observed: avg_slip,
        },
        // Toxicity: neutral = 0, sigma = 0.4 (signed)
        M {
            neutral: 0.0,
            sigma: 0.4,
            metric: ConditionMetric::ToxicityInstant,
            observed: avg_tox,
        },
        // VPIN: neutral = 0.5, sigma = 0.15
        M {
            neutral: 0.5,
            sigma: 0.15,
            metric: ConditionMetric::Vpin,
            observed: avg_vpin,
        },
        // OFI: neutral = 0, sigma = 15
        M {
            neutral: 0.0,
            sigma: 15.0,
            metric: ConditionMetric::AvgOfi1m,
            observed: avg_ofi,
        },
        // Mid Z-Score: neutral = 0, sigma = 0.4
        M {
            neutral: 0.0,
            sigma: 0.4,
            metric: ConditionMetric::MidZscore,
            observed: avg_mid_zscore,
        },
        // RSI: neutral = 50, sigma = 12
        M {
            neutral: 50.0,
            sigma: 12.0,
            metric: ConditionMetric::Rsi14,
            observed: avg_rsi,
        },
        // Vol Range: neutral = 0.01, sigma = 0.015
        M {
            neutral: 0.01,
            sigma: 0.015,
            metric: ConditionMetric::VolRangePct,
            observed: avg_vrange,
        },
        // MACD: neutral = 0, sigma = 0.004
        M {
            neutral: 0.0,
            sigma: 0.004,
            metric: ConditionMetric::MacdHistogram,
            observed: avg_macd,
        },
        // Symmetry Ratio: neutral = 0.6, sigma = 0.3
        M {
            neutral: 0.6,
            sigma: 0.3,
            metric: ConditionMetric::SymmetryRatio,
            observed: avg_sym,
        },
        // OBI Velocity: neutral = 0, sigma = 0.15
        M {
            neutral: 0.0,
            sigma: 0.15,
            metric: ConditionMetric::ObiVelocity,
            observed: avg_obi_vel,
        },
        // Depth Velocity: neutral = 0, sigma = 80000
        M {
            neutral: 0.0,
            sigma: 80000.0,
            metric: ConditionMetric::DepthVelocity,
            observed: avg_dvel,
        },
        // Bid Capacity Share: neutral = 0.5, sigma = 0.08
        M {
            neutral: 0.5,
            sigma: 0.08,
            metric: ConditionMetric::BidCapacityShare,
            observed: avg_bid_share,
        },
        // Imbalance Top5: neutral = 0, sigma = 0.2
        M {
            neutral: 0.0,
            sigma: 0.2,
            metric: ConditionMetric::ImbalanceTop5,
            observed: avg_imb,
        },
        // Pressure Score: neutral = 0, sigma = 40
        M {
            neutral: 0.0,
            sigma: 40.0,
            metric: ConditionMetric::PressureScore,
            observed: avg_pressure,
        },
    ];

    // Score each metric by deviation magnitude
    let mut scored: Vec<(f64, &M)> = metrics
        .iter()
        .map(|m| {
            let z = (m.observed - m.neutral) / m.sigma.max(1e-9);
            (z.abs(), m)
        })
        .filter(|(z, _)| *z > 0.8) // At least 0.8-sigma from normal
        .collect();

    // Sort by anomaly score descending
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut conditions: Vec<PatternCondition> = Vec::new();

    // --- Spread always comes first as a relative condition ---
    if avg_spread_1m > 0.0 {
        let narrow_ratio = avg_spread / avg_spread_1m;
        // If spread is narrowing vs baseline, use relative condition
        if narrow_ratio < 0.92 {
            let factor = ((narrow_ratio + 0.05) * 20.0).ceil() / 20.0;
            let factor = factor.max(0.3).min(0.95);
            conditions.push(PatternCondition {
                metric: ConditionMetric::SpreadBps,
                op: ConditionOp::Lt,
                rhs: ConditionRhs::Scaled {
                    factor,
                    metric: ConditionMetric::AvgSpread1m,
                },
                logic: ConditionLogic::And,
            });
        } else if narrow_ratio > 1.3 {
            // Spread expanding - also useful to detect
            let factor = ((narrow_ratio - 0.1) * 20.0).floor() / 20.0;
            let factor = factor.max(1.1).min(3.0);
            conditions.push(PatternCondition {
                metric: ConditionMetric::SpreadBps,
                op: ConditionOp::Gt,
                rhs: ConditionRhs::Scaled {
                    factor,
                    metric: ConditionMetric::AvgSpread1m,
                },
                logic: ConditionLogic::And,
            });
        }
    }

    // Include top-scoring metrics as conditions (cap at 9 total)
    for (z_score, m) in &scored {
        if conditions.len() >= 9 {
            break;
        }
        // Skip if this metric is already represented
        let already_have = conditions.iter().any(|c| c.metric == m.metric);
        if already_have {
            continue;
        }
        // Skip spread - already handled above
        if m.metric == ConditionMetric::SpreadBps {
            continue;
        }

        let threshold = build_threshold(m.observed, m.neutral, *z_score);
        let op = if m.observed > m.neutral {
            ConditionOp::Gt
        } else {
            ConditionOp::Lt
        };

        // Behavioral conversion: prefer relative (Scaled) RHS if a baseline exists
        let rhs = match m.metric {
            ConditionMetric::AvgOfi1m if avg_ofi.abs() > 5.0 => {
                let factor = round_sig(threshold / 10.0_f64.max(avg_ofi.abs()), 2);
                ConditionRhs::Scaled {
                    factor,
                    metric: ConditionMetric::AvgOfi5m,
                }
            }
            ConditionMetric::BuyPressure | ConditionMetric::PressureScore
                if avg_pressure.abs() > 10.0 =>
            {
                let factor = round_sig(threshold / avg_pressure.abs(), 2);
                ConditionRhs::Scaled {
                    factor,
                    metric: ConditionMetric::AvgPressure1m,
                }
            }
            ConditionMetric::ExpectedSlippageBps if avg_spread > 1.0 => {
                let factor = round_sig(threshold / avg_spread, 2);
                ConditionRhs::Scaled {
                    factor,
                    metric: ConditionMetric::AvgSpread1m,
                }
            }
            _ => ConditionRhs::Constant(round_sig(threshold, 3)),
        };

        conditions.push(PatternCondition {
            metric: m.metric.clone(),
            op,
            rhs,
            logic: ConditionLogic::And,
        });
    }

    conditions
}

/// Compute a conservative threshold for scanning: between neutral and observed,
/// shifted so we catch ~80% of similar events (not just the extremes we saw).
fn build_threshold(observed: f64, neutral: f64, z_score: f64) -> f64 {
    // For very strong signals (z > 3), use 50% of the way from neutral to observed.
    // For moderate signals (z ~1), use 70% of the way.
    let retention = if z_score > 4.0 {
        0.40
    } else if z_score > 2.0 {
        0.55
    } else {
        0.70
    };
    neutral + (observed - neutral) * retention
}

/// Round to `sig` significant figures (avoids floating-point noise in conditions).
fn round_sig(v: f64, sig: u32) -> f64 {
    if v == 0.0 {
        return 0.0;
    }
    let magnitude = v.abs().log10().floor();
    let factor = 10f64.powi(sig as i32 - 1 - magnitude as i32);
    (v * factor).round() / factor
}

/// Generate a sequence of stages from a range of metric snapshots.
/// Uses multi-metric regime-change scoring to find the optimal split point.
pub fn suggest_sequence_from_metrics(
    snapshots: &[crate::client::backend::MetricSnapshot],
) -> PatternSequence {
    if snapshots.is_empty() {
        return PatternSequence::default();
    }

    if snapshots.len() <= 3 {
        return PatternSequence {
            stages: vec![PatternStage {
                label: "State 1".to_string(),
                conditions: suggest_conditions_from_metrics(snapshots),
                max_wait_min: 5,
            }],
        };
    }

    let n = snapshots.len();

    // Multi-metric regime change: at each transition, compute
    // normalized total change across ALL metrics simultaneously.
    // The point with max total normalized change is the split.
    let split_idx = find_regime_change_point(snapshots);

    // If split is at ends, keep as single stage
    if split_idx == 0 || split_idx >= n {
        return PatternSequence {
            stages: vec![PatternStage {
                label: "Setup".to_string(),
                conditions: suggest_conditions_from_metrics(snapshots),
                max_wait_min: 10,
            }],
        };
    }

    let stage1 = &snapshots[0..split_idx];
    let stage2 = &snapshots[split_idx..];

    let mut stages = Vec::new();
    if !stage1.is_empty() {
        stages.push(PatternStage {
            label: "Setup".to_string(),
            conditions: suggest_conditions_from_metrics(stage1),
            max_wait_min: 5,
        });
    }
    if !stage2.is_empty() {
        stages.push(PatternStage {
            label: "Trigger".to_string(),
            conditions: suggest_conditions_from_metrics(stage2),
            max_wait_min: 10,
        });
    }

    PatternSequence { stages }
}

/// Find the index where a regime change is most pronounced.
/// Computes a weighted multi-metric state-change score at each transition.
fn find_regime_change_point(snapshots: &[crate::client::backend::MetricSnapshot]) -> usize {
    let n = snapshots.len();
    if n < 2 {
        return 0;
    }

    // Metric weights: how important each metric is for detecting regime change.
    // Higher weight = contributes more to regime change score.
    struct WeightedMetric {
        values: Vec<f64>,
        sigma: f64, // Expected typical 1-sigma range for this metric
        weight: f64,
    }

    let metrics: Vec<WeightedMetric> = vec![
        WeightedMetric {
            values: snapshots.iter().map(|s| s.toxicity_instant).collect(),
            sigma: 0.4,
            weight: 3.0,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.depth_velocity).collect(),
            sigma: 80000.0,
            weight: 2.5,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.obi_velocity).collect(),
            sigma: 0.15,
            weight: 2.0,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.pressure_score).collect(),
            sigma: 40.0,
            weight: 2.0,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.ofi).collect(),
            sigma: 15.0,
            weight: 1.5,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.symmetry_ratio).collect(),
            sigma: 0.3,
            weight: 1.5,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.mid_zscore).collect(),
            sigma: 0.4,
            weight: 1.5,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.vpin).collect(),
            sigma: 0.15,
            weight: 1.0,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.imbalance_top5).collect(),
            sigma: 0.2,
            weight: 1.0,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.rsi_14).collect(),
            sigma: 12.0,
            weight: 0.8,
        },
        WeightedMetric {
            values: snapshots.iter().map(|s| s.mid_price).collect(),
            sigma: 1.0,
            weight: 1.2,
        },
    ];

    let mut best_score = f64::NEG_INFINITY;
    let mut best_idx = n / 2;

    // For each possible split point (skip first and last to have meaningful windows)
    let min_window = 2.min(n / 3);
    for split in min_window..(n - min_window + 1) {
        let mut total_score = 0.0;

        for m in &metrics {
            // Mean of each side
            let mean_a: f64 = m.values[0..split].iter().sum::<f64>() / split as f64;
            let mean_b: f64 = m.values[split..].iter().sum::<f64>() / (n - split) as f64;
            // Normalized change
            let delta = ((mean_b - mean_a) / m.sigma.max(1e-9)).abs();
            total_score += delta * m.weight;
        }

        if total_score > best_score {
            best_score = total_score;
            best_idx = split;
        }
    }

    best_idx
}

#[cfg(test)]
mod extract_pattern_deser_tests {
    use super::*;

    /// Регрессия: ответ `POST .../extract-pattern` содержит метрики wall/iceberg/buy_pressure;
    /// без этих вариантов в `ConditionMetric` десериализация падает и UI не переходит в Scanner.
    #[test]
    fn deserializes_extract_pattern_json_with_iceberg_bid() {
        let json = r#"{
            "stages": [
                {
                    "label": "Context",
                    "max_wait_min": 15,
                    "conditions": [
                        {"metric": "AvgSpread1m", "op": "Lte", "rhs": {"Constant": 4.2}, "logic": "And"}
                    ]
                },
                {
                    "label": "Entry Action",
                    "max_wait_min": 10,
                    "conditions": [
                        {"metric": "IcebergBid", "op": "Gt", "rhs": {"Constant": 0.0}, "logic": "And"}
                    ]
                }
            ]
        }"#;
        let seq: PatternSequence =
            serde_json::from_str(json).expect("PatternSequence from extract-pattern");
        assert_eq!(seq.stages.len(), 2);
        assert!(matches!(
            seq.stages[1].conditions[0].metric,
            ConditionMetric::IcebergBid
        ));
    }
}
