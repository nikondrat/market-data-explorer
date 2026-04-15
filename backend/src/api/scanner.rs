//! Pattern Scanner API: find events like "spread narrowing" across tickers.

use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use tera::Context;
use tracing::info;

use crate::error::{AppError, Result};
use crate::AppState;

/// Якорная цена для MFE/MAE после сигнала (roadmap §6 / §11): mid или синтетический bid/ask из mid и `spread_bps`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MfeAnchorMode {
    #[default]
    Mid,
    /// `mid * (1 - spread_bps/20000)` — лимит на bid.
    SyntheticBid,
    /// `mid * (1 + spread_bps/20000)` — лимит на ask.
    SyntheticAsk,
}

/// SQL выражение для якоря: `qualified` — с префиксом `m.` (join к `base_metrics`).
fn mfe_entry_sql(anchor: MfeAnchorMode, qualified: bool) -> String {
    let (mid, sp) = if qualified {
        ("m.mid_price", "m.spread_bps")
    } else {
        ("mid_price", "spread_bps")
    };
    match anchor {
        MfeAnchorMode::Mid => mid.to_string(),
        MfeAnchorMode::SyntheticBid => format!("({mid} * (1.0 - {sp} / 20000.0))"),
        MfeAnchorMode::SyntheticAsk => format!("({mid} * (1.0 + {sp} / 20000.0))"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ConditionMetric {
    SpreadBps, AvgSpread1m, AvgSpread30s, AvgSpread5m,
    TickerAvg,
    PressureScore, AvgPressure1m, AvgPressure30s, AvgPressure5m,
    TopBidQty, TopAskQty, WallBidQty, WallAskQty,
    LargeWallBid, LargeWallAsk, IcebergBid, IcebergAsk, BuyPressure,
    LargeWallBidPersistence, LargeWallAskPersistence,
    ImbalanceTop5,
    WallBidDistBps, WallAskDistBps,
    SpoofedBid, SpoofedAsk, IsDirtyBook,
    MidPrice,
    ExpectedSlippageBps, BidCapacityShare, SymmetryRatio,
    /// `quantile_cont(spread_bps, 0.5)` в окне 30 min RANGE (не колонка parquet).
    MedianSpread30m,
    /// Сумма `bid_qty_1..5` / сумма всех присутствующих `bid_qty_*` (до 20), из union parquet.
    BidTop5Share,
    /// `list_max(bid_qty_k) / list_median([...])` по присутствующим уровням bid в строке.
    BidMaxMedianRatio,
    /// Аналог `bid_top5_share` для `ask_qty_*`.
    AskTop5Share,
    /// Аналог `bid_max_median_ratio` для `ask_qty_*`.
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
            Self::PressureScore => "pressure_score",
            Self::AvgPressure1m => "avg_pressure_1m",
            Self::AvgPressure30s => "avg_pressure_30s",
            Self::AvgPressure5m => "avg_pressure_5m",
            Self::LargeWallBid => "large_wall_bid",
            Self::LargeWallAsk => "large_wall_ask",
            Self::IcebergBid => "iceberg_bid",
            Self::IcebergAsk => "iceberg_ask",
            Self::BuyPressure => "buy_pressure",
            Self::ImbalanceTop5 => "imbalance_top5",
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
            Self::MidPrice => "mid_price",
            Self::ExpectedSlippageBps => "expected_slippage_bps",
            Self::BidCapacityShare => "bid_capacity_share", Self::SymmetryRatio => "symmetry_ratio",
            Self::MedianSpread30m => "median_spread_30m",
            Self::BidTop5Share => "bid_top5_share",
            Self::BidMaxMedianRatio => "bid_max_median_ratio",
            Self::AskTop5Share => "ask_top5_share",
            Self::AskMaxMedianRatio => "ask_max_median_ratio",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ConditionOp { Lt, Lte, Gt, Gte, Eq }
impl ConditionOp {
    pub fn sql(&self) -> &'static str {
        match self { Self::Lt => "<", Self::Lte => "<=", Self::Gt => ">", Self::Gte => ">=", Self::Eq => "=" }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ConditionRhs {
    Constant(f64), Column(ConditionMetric), Scaled { factor: f64, metric: ConditionMetric }, Raw(String),
}
impl ConditionRhs {
    pub fn to_sql(&self) -> String {
        match self {
            Self::Constant(v) => format!("{}", round_sig(*v, 4)),
            Self::Column(m) => m.sql_name().to_string(),
            Self::Scaled { factor, metric } => format!("{} * {}", round_sig(*factor, 4), metric.sql_name()),
            Self::Raw(s) => s.clone(),
        }
    }

    pub fn references_metric(&self, m: ConditionMetric) -> bool {
        match self {
            Self::Constant(_) => false,
            Self::Column(metric) => *metric == m,
            Self::Scaled { factor: _, metric } => *metric == m,
            Self::Raw(s) => s.contains(m.sql_name()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ConditionLogic { And, Or }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatternCondition {
    pub metric: ConditionMetric, pub op: ConditionOp, pub rhs: ConditionRhs, pub logic: ConditionLogic,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatternStage {
    pub conditions: Vec<PatternCondition>, pub max_wait_min: u32, pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatternSequence {
    pub stages: Vec<PatternStage>,
}

#[derive(Debug, Deserialize)]
pub struct ScannerRequest {
    pub tickers: Option<String>,
    /// SQL WHERE clause body (no "WHERE" keyword). Example: "spread_bps < 0.4 * avg_spread_1m"
    #[serde(default = "default_where_clause")]
    pub where_clause: String,
    #[serde(default = "default_horizon_min")]
    pub horizon_min: u32,
    #[serde(default = "default_min_liquidity")]
    pub min_liquidity: f64,
    #[serde(default)]
    pub mfe_anchor: MfeAnchorMode,
}

fn default_where_clause() -> String {
    "spread_bps < 0.4 * avg_spread_1m AND avg_spread_1m > 1.3 * ticker_avg".to_string()
}
fn default_horizon_min() -> u32 { 10 }
fn default_min_liquidity() -> f64 { 1_000_000.0 }

#[derive(Debug, Serialize)]
pub struct ScannerResponse {
    pub columns: Vec<String>,
    pub data: Vec<serde_json::Value>,
    pub execution_time_ms: u64,
    /// Generated SQL query (for display/debugging in the UI).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generated_sql: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SequenceRequest {
    pub sequence: PatternSequence,
    pub tickers: Option<String>,
    pub horizon_min: u32,
    pub min_liquidity: f64,
    #[serde(default)]
    pub mfe_anchor: MfeAnchorMode,
}

#[derive(Debug, Deserialize)]
pub struct GenerateLuaRequest {
    pub sequence: PatternSequence,
    pub tickers: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct GenerateLuaResponse {
    pub lua: String,
}

/// POST /api/market-data/scanner/generate-lua
pub async fn generate_lua(
    State(_state): State<AppState>,
    axum::Json(params): axum::Json<GenerateLuaRequest>,
) -> Result<axum::Json<GenerateLuaResponse>> {
    use crate::lua_generator_template::render_lua_generator;
    let sequence = &params.sequence;

    // 1. Determine direction early
    let mut is_long = true;
    for stage in &sequence.stages {
        let label_lower = stage.label.to_lowercase();
        if label_lower.contains("entry") || label_lower.contains("trigger") || label_lower.contains("action") {
            for cond in &stage.conditions {
                match cond.metric {
                    ConditionMetric::IcebergAsk | ConditionMetric::LargeWallAsk => { is_long = false; break; }
                    ConditionMetric::IcebergBid | ConditionMetric::LargeWallBid => { is_long = true; break; }
                    ConditionMetric::ImbalanceTop5 | ConditionMetric::BuyPressure => {
                        if let ConditionRhs::Constant(v) = cond.rhs {
                            if cond.op == ConditionOp::Lt || cond.op == ConditionOp::Lte {
                                if v < 0.0 { is_long = false; break; }
                            }
                        }
                        if cond.op == ConditionOp::Lt || cond.op == ConditionOp::Lte {
                            is_long = false;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let signal_type = if is_long { "enter_long" } else { "enter_short" };
    let signal_label = if is_long { "🟢 <b>ENTER LONG</b>" } else { "🔴 <b>ENTER SHORT</b>" };
    // Conservative prices: long enters at ask, short at bid
    let price_var = if is_long { "ask" } else { "bid" };
    let pnl_formula = if is_long { "(mid - pos.entry_price) / pos.entry_price" } else { "(pos.entry_price - mid) / pos.entry_price" };

    let mut context = Context::new();
    
    // Collect unique metrics for localization
    #[derive(Serialize, PartialEq, Eq, Hash)]
    struct MetricView {
        var_name: String,
        sql_name: String,
    }
    let mut metrics_map = std::collections::HashSet::new();
    
    // Always add spread_bps and mid_price as core? No, they are in core variables.
    
    let ticker_list = if let Some(t) = params.tickers {
        if t.trim().is_empty() { "{}".to_string() }
        else {
            let quoted: Vec<String> = t.split(',').map(|s| format!("'{}'", s.trim())).collect();
            format!("{{ {} }}", quoted.join(", "))
        }
    } else {
        "{}" .to_string()
    };
    context.insert("tickers", &ticker_list);
    context.insert("pnl_formula", pnl_formula);
    context.insert("signal_type", signal_type);
    context.insert("signal_label", signal_label);
    context.insert("price_var", price_var);

    let mut entry_stage_idx = None;
    let mut exit_stage_idx = None;

    #[derive(Serialize)]
    struct StageView {
        label: String,
        lua_cond: String,
    }
    let mut stage_views = Vec::new();

    for (i, stage) in sequence.stages.iter().enumerate() {
        let stage_idx = i + 1;
        let label_lower = stage.label.to_lowercase();
        
        if label_lower.contains("entry") || (i == 1 && sequence.stages.len() >= 2) || (i == 0 && sequence.stages.len() == 1) {
            if entry_stage_idx.is_none() { entry_stage_idx = Some(stage_idx); }
        }
        if label_lower.contains("exit") {
            exit_stage_idx = Some(stage_idx);
        }

        stage_views.push(StageView {
            label: stage.label.clone(),
            lua_cond: conditions_to_lua_localized(&stage.conditions, &mut metrics_map),
        });
    }
    context.insert("stages", &stage_views);
    
    let mut metrics_vec: Vec<_> = metrics_map.into_iter().collect();
    metrics_vec.sort_by(|a, b| a.var_name.cmp(&b.var_name));
    context.insert("metrics", &metrics_vec);

    let entry_idx = entry_stage_idx.unwrap_or(sequence.stages.len());
    context.insert("entry_stage_idx", &entry_idx);
    if let Some(exit_idx) = exit_stage_idx {
        context.insert("exit_stage_idx", &exit_idx);
    }

    let mut check_prev = Vec::new();
    for i in 0..entry_idx - 1 {
        let s_idx = i + 1;
        let next_s_idx = i + 2;
        let max_wait_ms = sequence.stages[i].max_wait_min * 60 * 1000;
        check_prev.push(format!("(state.stage_times[ticker][{next_s_idx}] or 0) > 0 and (state.stage_times[ticker][{s_idx}] or 0) > 0 and (state.stage_times[ticker][{next_s_idx}] - state.stage_times[ticker][{s_idx}]) < {max_wait_ms}"));
    }
    if !check_prev.is_empty() {
        context.insert("check_prev_conds", &check_prev.join("\n           and "));
    }

    let lua = render_lua_generator(&context).map_err(|e| {
        tracing::error!("lua_generator.tera render: {}", e);
        AppError::Internal(format!("Template error: {}", e))
    })?;

    Ok(axum::Json(GenerateLuaResponse { lua }))
}

fn conditions_to_lua_localized(
    conditions: &[PatternCondition], 
    metrics: &mut std::collections::HashSet<MetricView>
) -> String {
    if conditions.is_empty() {
        return "true".to_string();
    }
    
    let mut parts = Vec::new();
    for (i, c) in conditions.iter().enumerate() {
        let var_name = c.metric.sql_name().to_string();
        let metric_expr = if var_name == "spread_bps" || var_name == "mid_price" || var_name == "best_bid" || var_name == "best_ask" {
            // Core variables already localized in template
            var_name.clone()
        } else {
            metrics.insert(MetricView { var_name: var_name.clone(), sql_name: var_name.clone() });
            var_name.clone()
        };

        let op = c.op.sql();
        let rhs = match &c.rhs {
            ConditionRhs::Constant(v) => format!("{}", round_sig(*v, 4)),
            ConditionRhs::Column(m) => {
                let m_name = m.sql_name().to_string();
                if m_name != "spread_bps" && m_name != "mid_price" && m_name != "best_bid" && m_name != "best_ask" {
                    metrics.insert(MetricView { var_name: m_name.clone(), sql_name: m_name.clone() });
                }
                m_name
            }
            ConditionRhs::Scaled { factor, metric } => {
                let m_name = metric.sql_name().to_string();
                if m_name != "spread_bps" && m_name != "mid_price" && m_name != "best_bid" && m_name != "best_ask" {
                    metrics.insert(MetricView { var_name: m_name.clone(), sql_name: m_name.clone() });
                }
                format!("{} * {}", round_sig(*factor, 4), m_name)
            }
            ConditionRhs::Raw(s) => s.clone(),
        };
        let clause = format!("({} {} {})", metric_expr, op, rhs);
        if i == 0 {
            parts.push(clause);
        } else {
            let kw = match c.logic { ConditionLogic::And => "and", ConditionLogic::Or => "or" };
            parts.push(format!("{} {}", kw, clause));
        }
    }
    parts.join(" ")
}

#[derive(Serialize, PartialEq, Eq, Hash)]
struct MetricView {
    var_name: String,
    sql_name: String,
}

/// POST /api/market-data/scanner/sequence
pub async fn get_sequence_scanner(
    State(state): State<AppState>,
    axum::Json(params): axum::Json<SequenceRequest>,
) -> Result<axum::Json<ScannerResponse>> {
    let start_time = std::time::Instant::now();

    let config = state.db.config().await
        .ok_or(crate::error::AppError::NoDataSourceConfigured)?;
    let archive_path = config.archive_path
        .ok_or(crate::error::AppError::NoDataSourceConfigured)?;
    
    let ticker_list: Option<Vec<String>> = params.tickers.as_ref().map(|t| {
        t.split(',').map(|s| s.trim().to_string()).collect()
    });

    let calc_metrics_glob = if let Some(ref list) = ticker_list {
        if list.len() == 1 {
            archive_path.join(format!("calculated_metrics/ticker={}/*.parquet", list[0]))
        } else if list.len() < 10 {
            archive_path.join(format!("calculated_metrics/ticker={{{}}}/*.parquet", list.join(",")))
        } else {
            archive_path.join("calculated_metrics/**/*.parquet")
        }
    } else {
        archive_path.join("calculated_metrics/**/*.parquet")
    }.display().to_string();

    let conn = state.db.get_connection().await?;
    let resp = tokio::task::spawn_blocking(move || {
        let conn_ref = conn.connection();
        
        // Discover available columns
        let mut stmt = conn_ref.prepare(&format!("DESCRIBE SELECT * FROM read_parquet('{}', union_by_name=true) LIMIT 0", calc_metrics_glob))?;
        let mut rows = stmt.query([])?;
        let mut available_cols = Vec::new();
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            available_cols.push(name);
        }

        let sql = generate_sequence_sql(
            &params.sequence,
            &ticker_list,
            params.horizon_min,
            params.min_liquidity,
            &calc_metrics_glob,
            &available_cols,
            params.mfe_anchor,
        );
        let sql_for_display = sql.clone();
        
        info!("[Scanner SQL] Generated query:\n{}", sql);

        conn_ref.execute("SET memory_limit='4GB'", [])?;
        conn_ref.execute("SET threads=2", [])?;
        conn_ref.execute("SET max_temp_directory_size='1GB'", [])?;

        let mut stmt = conn_ref.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let col_names: Vec<String> = rows.as_ref().map(|s| s.column_names()).unwrap_or_default();
        let mut data = Vec::new();
        while let Some(row) = rows.next()? {
            let mut map = serde_json::Map::new();
            for (i, col) in col_names.iter().enumerate() {
                let val = row.get_ref(i)?;
                map.insert(col.clone(), crate::api::search::value_to_json(val).map_err(|e| AppError::Internal(e.to_string()))?);
            }
            data.push(serde_json::Value::Object(map));
        }
        
        Ok::<ScannerResponse, AppError>(ScannerResponse {
            columns: col_names,
            data,
            execution_time_ms: start_time.elapsed().as_millis() as u64,
            generated_sql: Some(sql_for_display),
        })
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    Ok(axum::Json(resp))
}

fn conditions_to_sql(conditions: &[PatternCondition]) -> String {
    if conditions.is_empty() { return "1=1".to_string(); }
    let mut parts = Vec::new();
    for (i, c) in conditions.iter().enumerate() {
        let clause = format!("{} {} {}", c.metric.sql_name(), c.op.sql(), c.rhs.to_sql());
        let kw = if i == 0 { "" } else { match c.logic { ConditionLogic::And => "AND ", ConditionLogic::Or => "OR " } };
        parts.push(format!("{}{}", kw, clause));
    }
    parts.join(" ")
}

/// Optional parquet float columns mirrored in `downsampled` / `base_metrics` (excluding fixed downsampled lines).
const OPTIONAL_PARQUET_FLOAT: &[&str] = &[
    "toxicity_instant", "top_bid_qty", "top_ask_qty", "wall_bid_qty", "wall_ask_qty",
    "large_wall_bid_persistence", "large_wall_ask_persistence",
    "imbalance_top5", "vpin", "mid_zscore",
    "obi_velocity", "depth_velocity", "rsi_14", "macd_histogram", "vol_range_pct",
    "expected_slippage_bps", "bid_capacity_share", "symmetry_ratio",
];

const OPTIONAL_PARQUET_BOOL: &[&str] = &["spoofed_bid", "spoofed_ask", "is_dirty_book"];

/// Already aggregated in the fixed `downsampled` SELECT (avoid duplicate aliases).
const DOWNSAMPLED_FIXED_FLOAT: &[&str] = &[
    "buy_pressure", "toxicity_instant", "mid_zscore", "imbalance_top5",
];

/// Optional parquet columns for `base_metrics` (float metrics + bool flags as 0/1 for SQL conditions).
fn push_optional_parquet_metrics(select_metrics: &mut Vec<String>, has_col: impl Fn(&str) -> bool) {
    for m in OPTIONAL_PARQUET_FLOAT {
        if has_col(m) {
            select_metrics.push(format!("m.{m}"));
        } else {
            select_metrics.push(format!("0.0 AS {m}"));
        }
    }
    for m in OPTIONAL_PARQUET_BOOL {
        if has_col(m) {
            select_metrics.push(format!("CASE WHEN m.{m} THEN 1.0 ELSE 0.0 END AS {m}"));
        } else {
            select_metrics.push(format!("0.0 AS {m}"));
        }
    }
}

/// Extra `AVG` / `MAX(CASE…)` lines for `downsampled` so `base_metrics` optional expressions can reference `m.*`.
fn push_downsampled_optional_aggregates(lines: &mut Vec<String>, available_cols: &[String]) {
    let has_col = |name: &str| available_cols.iter().any(|c| c == name);
    for i in 1_u8..=20 {
        for prefix in ["bid_qty", "ask_qty"] {
            let name = format!("{prefix}_{i}");
            if has_col(&name) {
                lines.push(format!("         AVG(m.{name}) AS {name}"));
            }
        }
    }
    for m in OPTIONAL_PARQUET_FLOAT {
        if DOWNSAMPLED_FIXED_FLOAT.iter().copied().any(|x| x == *m) {
            continue;
        }
        if has_col(m) {
            lines.push(format!("         AVG(m.{m}) AS {m}"));
        }
    }
    for m in OPTIONAL_PARQUET_BOOL {
        if has_col(m) {
            lines.push(format!(
                "         MAX(CASE WHEN m.{m} THEN 1.0 ELSE 0.0 END) AS {m}"
            ));
        }
    }
}

/// Производные по стакану из `*_qty_1..20` (roadmap §5.1 / Appendix A): без новых колонок в parquet.
fn push_derived_book_metrics_for_side(
    select_metrics: &mut Vec<String>,
    available_cols: &[String],
    qty_col_prefix: &str,
    top5_share_alias: &str,
    max_median_alias: &str,
) {
    let has_col = |name: &str| available_cols.iter().any(|c| c == name);
    let levels: Vec<u8> = (1_u8..=20)
        .filter(|&i| has_col(&format!("{}_{}", qty_col_prefix, i)))
        .collect();
    if levels.is_empty() {
        select_metrics.push(format!("0.0 AS {top5_share_alias}"));
        select_metrics.push(format!("0.0 AS {max_median_alias}"));
        return;
    }
    let top5: Vec<u8> = levels.iter().copied().filter(|&i| i <= 5).collect();
    let sum_top5 = if top5.is_empty() {
        "0.0".to_string()
    } else {
        top5
            .iter()
            .map(|i| format!("COALESCE(m.{}_{}, 0.0)", qty_col_prefix, i))
            .collect::<Vec<_>>()
            .join(" + ")
    };
    let sum_all = levels
        .iter()
        .map(|i| format!("COALESCE(m.{}_{}, 0.0)", qty_col_prefix, i))
        .collect::<Vec<_>>()
        .join(" + ");
    select_metrics.push(format!(
        "COALESCE(({sum_top5}) / NULLIF(({sum_all}), 0.0), 0.0) AS {top5_share_alias}"
    ));
    let list_inner = levels
        .iter()
        .map(|i| format!("m.{}_{}", qty_col_prefix, i))
        .collect::<Vec<_>>()
        .join(", ");
    select_metrics.push(format!(
        "COALESCE(list_max([{list_inner}]) / NULLIF(list_median([{list_inner}]), 0.0), 0.0) AS {max_median_alias}"
    ));
}

fn push_derived_book_metrics(select_metrics: &mut Vec<String>, available_cols: &[String]) {
    push_derived_book_metrics_for_side(
        select_metrics,
        available_cols,
        "bid_qty",
        "bid_top5_share",
        "bid_max_median_ratio",
    );
    push_derived_book_metrics_for_side(
        select_metrics,
        available_cols,
        "ask_qty",
        "ask_top5_share",
        "ask_max_median_ratio",
    );
}

/// Расстояние от mid до цены крупной стены (bps). Колонки `large_wall_*` — из parquet; при отсутствии в union — константа 0.
fn push_derived_wall_dist_bps(select_metrics: &mut Vec<String>, has_col: impl Fn(&str) -> bool) {
    let bid_expr = if has_col("large_wall_bid") {
        "CASE WHEN m.mid_price IS NOT NULL AND m.mid_price > 0 AND m.large_wall_bid IS NOT NULL AND m.large_wall_bid > 0 \
         THEN ((m.mid_price - m.large_wall_bid) / m.mid_price * 10000.0) ELSE 0.0 END AS wall_bid_dist_bps"
    } else {
        "0.0 AS wall_bid_dist_bps"
    };
    let ask_expr = if has_col("large_wall_ask") {
        "CASE WHEN m.mid_price IS NOT NULL AND m.mid_price > 0 AND m.large_wall_ask IS NOT NULL AND m.large_wall_ask > 0 \
         THEN ((m.large_wall_ask - m.mid_price) / m.mid_price * 10000.0) ELSE 0.0 END AS wall_ask_dist_bps"
    } else {
        "0.0 AS wall_ask_dist_bps"
    };
    select_metrics.push(bid_expr.to_string());
    select_metrics.push(ask_expr.to_string());
}

fn get_window_metrics_sql_for_raw(where_clause: &str) -> String {
    let mut needed = Vec::new();
    let uses = |name: &str| where_clause.contains(name);

    needed.push("AVG(m.spread_bps) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '1 minute' PRECEDING AND CURRENT ROW) as avg_spread_1m");

    if uses("median_spread_30m") {
        needed.push("approx_quantile(m.spread_bps, 0.5) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '30 minutes' PRECEDING AND CURRENT ROW) as median_spread_30m");
    }
    if uses("avg_spread_30s") {
        needed.push("AVG(m.spread_bps) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '30 seconds' PRECEDING AND CURRENT ROW) as avg_spread_30s");
    }
    // ... остальное остается AVG ...
    if uses("avg_ofi_30s") {
        needed.push("AVG(m.ofi) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '30 seconds' PRECEDING AND CURRENT ROW) as avg_ofi_30s");
    }
    if uses("avg_pressure_30s") {
        needed.push("AVG(m.pressure_score) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '30 seconds' PRECEDING AND CURRENT ROW) as avg_pressure_30s");
    }
    if uses("avg_ofi_1m") {
        needed.push("AVG(m.ofi) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '1 minute' PRECEDING AND CURRENT ROW) as avg_ofi_1m");
    }
    if uses("avg_pressure_1m") {
        needed.push("AVG(m.pressure_score) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '1 minute' PRECEDING AND CURRENT ROW) as avg_pressure_1m");
    }
    if uses("avg_spread_5m") {
        needed.push("AVG(m.spread_bps) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '5 minutes' PRECEDING AND CURRENT ROW) as avg_spread_5m");
    }
    if uses("avg_ofi_5m") {
        needed.push("AVG(m.ofi) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '5 minutes' PRECEDING AND CURRENT ROW) as avg_ofi_5m");
    }
    if uses("avg_pressure_5m") {
        needed.push("AVG(m.pressure_score) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '5 minutes' PRECEDING AND CURRENT ROW) as avg_pressure_5m");
    }

    needed.join(",\n         ")
}

fn get_window_metrics_sql(sequence: &PatternSequence) -> String {
    let mut needed = Vec::new();
    let uses_metric = |m: ConditionMetric| {
        sequence.stages.iter().any(|s| s.conditions.iter().any(|c| c.metric == m || c.rhs.references_metric(m)))
    };

    // avg_spread_1m is always needed for the WHERE avg_spread_1m > 0 filter in stages
    needed.push("AVG(m.spread_bps) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '1 minute' PRECEDING AND CURRENT ROW) as avg_spread_1m");

    if uses_metric(ConditionMetric::MedianSpread30m) {
        needed.push("approx_quantile(m.spread_bps, 0.5) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '30 minutes' PRECEDING AND CURRENT ROW) as median_spread_30m");
    }
    if uses_metric(ConditionMetric::AvgSpread30s) {
        needed.push("AVG(m.spread_bps) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '30 seconds' PRECEDING AND CURRENT ROW) as avg_spread_30s");
    }
    if uses_metric(ConditionMetric::AvgPressure30s) {
        needed.push("AVG(m.pressure_score) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '30 seconds' PRECEDING AND CURRENT ROW) as avg_pressure_30s");
    }
    if uses_metric(ConditionMetric::AvgPressure1m) {
        needed.push("AVG(m.pressure_score) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '1 minute' PRECEDING AND CURRENT ROW) as avg_pressure_1m");
    }
    if uses_metric(ConditionMetric::AvgSpread5m) {
        needed.push("AVG(m.spread_bps) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '5 minutes' PRECEDING AND CURRENT ROW) as avg_spread_5m");
    }
    if uses_metric(ConditionMetric::AvgPressure5m) {
        needed.push("AVG(m.pressure_score) OVER (PARTITION BY m.ticker ORDER BY m.time RANGE BETWEEN INTERVAL '5 minutes' PRECEDING AND CURRENT ROW) as avg_pressure_5m");
    }

    needed.join(",\n         ")
}

fn generate_sequence_sql(
    sequence: &PatternSequence,
    ticker_list: &Option<Vec<String>>,
    horizon_min: u32,
    min_liquidity: f64,
    calc_metrics_glob: &str,
    available_cols: &[String],
    mfe_anchor: MfeAnchorMode,
) -> String {
    let has_col = |name: &str| available_cols.iter().any(|c| c == name);

    let ticker_filter = if let Some(ref list) = ticker_list {
        let quoted: Vec<String> = list.iter().map(|s| format!("'{}'", s)).collect();
        format!("AND ticker IN ({})", quoted.join(","))
    } else {
        "".to_string()
    };

    let mut select_metrics = Vec::new();
    push_optional_parquet_metrics(&mut select_metrics, has_col);
    push_derived_book_metrics(&mut select_metrics, available_cols);
    push_derived_wall_dist_bps(&mut select_metrics, has_col);
    let extras_metrics = select_metrics.join(",\n         ");
    let window_metrics = get_window_metrics_sql(sequence);

    let mut sql = String::new();
    sql.push_str("WITH ticker_stats AS (\n");
    sql.push_str("  SELECT ticker, AVG(spread_bps) as ticker_avg\n");
    sql.push_str(&format!("  FROM read_parquet('{}', union_by_name=true)\n", calc_metrics_glob));
    sql.push_str(&format!("  WHERE 1=1 {}\n", ticker_filter));
    sql.push_str("  GROUP BY ticker\n");
    sql.push_str(&format!("  HAVING AVG(bid_capacity_rub + ask_capacity_rub) >= {}\n", min_liquidity));
    sql.push_str("),\n");
    
    // Step 1: Downsample to 1s buckets to reduce rows 10x
    sql.push_str("downsampled AS (\n");
    sql.push_str("  SELECT time_bucket(INTERVAL '1 second', m.time) as time, m.ticker,\n");
    sql.push_str("         AVG(m.spread_bps) as spread_bps, AVG(m.mid_price) as mid_price,\n");
    sql.push_str("         AVG(m.pressure_score) as pressure_score, AVG(m.ofi) as ofi,\n");
    sql.push_str("         AVG(m.buy_pressure) as buy_pressure,\n");
    sql.push_str("         AVG(m.toxicity_instant) as toxicity_instant,\n");
    sql.push_str("         AVG(m.mid_zscore) as mid_zscore,\n");
    sql.push_str("         AVG(m.imbalance_top5) as imbalance_top5,\n");
    sql.push_str("         MAX(m.large_wall_bid) as large_wall_bid, MAX(m.large_wall_ask) as large_wall_ask,\n");
    sql.push_str("         MAX(m.iceberg_bid) as iceberg_bid, MAX(m.iceberg_ask) as iceberg_ask");
    let mut downsampled_extra: Vec<String> = Vec::new();
    push_downsampled_optional_aggregates(&mut downsampled_extra, available_cols);
    for line in &downsampled_extra {
        sql.push_str(",\n");
        sql.push_str(line);
    }
    sql.push_str(",\n");
    sql.push_str("         AVG(ts.ticker_avg) as ticker_avg\n");
    sql.push_str(&format!("  FROM read_parquet('{}', union_by_name=true) m\n", calc_metrics_glob));
    sql.push_str("  JOIN ticker_stats ts ON m.ticker = ts.ticker\n");
    sql.push_str("  GROUP BY 1, 2\n");
    sql.push_str("),\n");

    sql.push_str("base_metrics AS (\n");
    if extras_metrics.is_empty() {
        sql.push_str(&format!("  SELECT m.*,\n         {}\n", window_metrics));
    } else {
        sql.push_str(&format!(
            "  SELECT m.*,\n         {},\n         {}\n",
            extras_metrics, window_metrics
        ));
    }
    sql.push_str("  FROM downsampled m\n");
    sql.push_str("),\n");

    for (i, stage) in sequence.stages.iter().enumerate() {
        if i == 0 {
            let cond_sql = conditions_to_sql(&stage.conditions);
            sql.push_str("stage1 AS (\n");
            sql.push_str(&format!("  SELECT time, ticker FROM base_metrics WHERE ({}) AND avg_spread_1m > 0\n", cond_sql));
            sql.push_str("  QUALIFY LAG(time) OVER (PARTITION BY ticker ORDER BY time) IS NULL \n");
            sql.push_str("       OR time > LAG(time) OVER (PARTITION BY ticker ORDER BY time) + INTERVAL '1 minute'\n");
            sql.push_str("),\n");
        }
    }

    // Stage-by-stage chain discovery (Optimization: MIN(time) to avoid Cartesian explosion)
    let mut last_stage_name = "stage1".to_string();
    for i in 1..sequence.stages.len() {
        let curr_stage_n = i + 1;
        let prev_stage_n = i;
        let max_wait = sequence.stages[i-1].max_wait_min;
        let cond_sql = conditions_to_sql(&sequence.stages[i].conditions);
        let next_stage_name = format!("s{}_to_s{}", prev_stage_n, curr_stage_n);
        
        sql.push_str(&format!("{} AS (\n", next_stage_name));
        if i == 1 {
            // Join stage1 to base_metrics to find FIRST match of stage2
            sql.push_str(&format!("  SELECT s1.ticker, s1.time as s1_time, MIN(m.time) as s{}_time\n", curr_stage_n));
            sql.push_str("  FROM stage1 s1\n");
            sql.push_str(&format!("  JOIN base_metrics m ON s1.ticker = m.ticker AND m.time > s1.time AND m.time <= s1.time + INTERVAL '{} minutes'\n", max_wait));
            sql.push_str(&format!("  WHERE ({}) AND avg_spread_1m > 0\n", cond_sql));
            sql.push_str("  GROUP BY s1.ticker, s1.time\n");
        } else {
            // Join previous link to base_metrics to find FIRST match of next stage
            sql.push_str(&format!("  SELECT sm.*, MIN(m.time) as s{}_time\n", curr_stage_n));
            sql.push_str(&format!("  FROM {} sm\n", last_stage_name));
            let prev_time_col = format!("s{}_time", prev_stage_n);
            sql.push_str(&format!("  JOIN base_metrics m ON sm.ticker = m.ticker AND m.time > sm.{} AND m.time <= sm.{} + INTERVAL '{} minutes'\n", prev_time_col, prev_time_col, max_wait));
            sql.push_str(&format!("  WHERE ({}) AND avg_spread_1m > 0\n", cond_sql));
            sql.push_str(&format!("  GROUP BY ALL\n"));
        }
        sql.push_str("),\n");
        last_stage_name = next_stage_name;
    }

    let final_matches = last_stage_name;
    let last_time_col = format!("s{}_time", sequence.stages.len());

    // Deduplication step: cooldown — no two events within 5 minutes for same ticker.
    sql.push_str("cooldown_matches AS (\n");
    sql.push_str(&format!("  SELECT * FROM {}\n", final_matches));
    sql.push_str("  QUALIFY LAG(s1_time) OVER (PARTITION BY ticker ORDER BY s1_time) IS NULL\n");
    sql.push_str("       OR s1_time > LAG(s1_time) OVER (PARTITION BY ticker ORDER BY s1_time) + INTERVAL '5 minutes'\n");
    sql.push_str("),\n");

    let entry_q = mfe_entry_sql(mfe_anchor, true);
    sql.push_str("detected_events AS (\n");
    sql.push_str(&format!("  SELECT sm.ticker, sm.s1_time as time, sm.{} as exit_time, {} as entry_anchor,\n", last_time_col, entry_q));
    sql.push_str(&format!("         MAX(m2.mid_price) OVER (PARTITION BY sm.ticker, sm.s1_time) as max_p,\n"));
    sql.push_str(&format!("         MIN(m2.mid_price) OVER (PARTITION BY sm.ticker, sm.s1_time) as min_p\n"));
    sql.push_str("  FROM cooldown_matches sm\n");
    sql.push_str("  JOIN base_metrics m ON sm.ticker = m.ticker AND sm.s1_time = m.time\n");
    sql.push_str(&format!("  LEFT JOIN base_metrics m2 ON sm.ticker = m2.ticker AND m2.time >= sm.{} AND m2.time <= sm.{} + INTERVAL '{} minutes'\n", 
        last_time_col, last_time_col, horizon_min));
    sql.push_str(")\n");
    
    // Final filtering by profitability to remove noise
    // Stocks: 0.25%+, Futures: 0.2%+
    let min_mfe = if ticker_list.as_ref().map_or(false, |list| list.iter().any(|t| t.contains('-') || t.len() > 5)) {
        0.20 // Likely futures
    } else {
        0.25 // Stocks
    };

    sql.push_str("SELECT ticker, time, \n");
    sql.push_str("       ROUND((max_p - entry_anchor) / entry_anchor * 100, 3) as mfe_long,\n");
    sql.push_str("       ROUND((min_p - entry_anchor) / entry_anchor * 100, 3) as mae_long,\n");
    sql.push_str("       ROUND((entry_anchor - min_p) / entry_anchor * 100, 3) as mfe_short,\n");
    sql.push_str("       ROUND((entry_anchor - max_p) / entry_anchor * 100, 3) as mae_short\n");
    sql.push_str("FROM detected_events\n");
    sql.push_str(&format!("WHERE ABS(max_p - entry_anchor) / entry_anchor * 100 >= {} OR ABS(entry_anchor - min_p) / entry_anchor * 100 >= {}\n", min_mfe, min_mfe));
    sql.push_str("GROUP BY ticker, time, entry_anchor, max_p, min_p\n");
    sql.push_str("ORDER BY time DESC LIMIT 500");

    sql
}

/// GET /api/market-data/scanner?tickers=SBER,LKOH&where_clause=...&horizon_min=10&min_liquidity=1000000
pub async fn get_scanner(
    State(state): State<AppState>,
    Query(params): Query<ScannerRequest>,
) -> Result<axum::Json<ScannerResponse>> {
    let start_time = std::time::Instant::now();

    let config = state.db.config().await
        .ok_or(crate::error::AppError::NoDataSourceConfigured)?;
    let archive_path = config.archive_path
        .ok_or(crate::error::AppError::NoDataSourceConfigured)?;
    
    let ticker_list: Option<Vec<String>> = params.tickers.as_ref().map(|t| {
        t.split(',').map(|s| s.trim().to_string()).collect()
    });

    // Performance optimization: use specific glob if tickers are provided
    let calc_metrics_glob = if let Some(ref list) = ticker_list {
        if list.len() == 1 {
            archive_path.join(format!("calculated_metrics/ticker={}/*.parquet", list[0]))
        } else if list.len() < 10 {
            // Brace expansion for a few tickers: {SBER,LKOH}
            archive_path.join(format!("calculated_metrics/ticker={{{}}}/*.parquet", list.join(",")))
        } else {
            archive_path.join("calculated_metrics/**/*.parquet")
        }
    } else {
        archive_path.join("calculated_metrics/**/*.parquet")
    }.display().to_string();
    
    let ticker_filter = if let Some(ref list) = ticker_list {
        let quoted: Vec<String> = list.iter().map(|s| format!("'{}'", s)).collect();
        format!("AND m.ticker IN ({})", quoted.join(","))
    } else {
        "".to_string()
    };

    let ticker_filter_for_stats = if let Some(ref list) = ticker_list {
        let quoted: Vec<String> = list.iter().map(|s| format!("'{}'", s)).collect();
        format!("AND ticker IN ({})", quoted.join(","))
    } else {
        "".to_string()
    };

    let conn = state.db.get_connection().await?;

    let resp = tokio::task::spawn_blocking(move || {
        let conn_ref = conn.connection();
        
        // Discover available columns to avoid "Column not found" errors
        let mut stmt = conn_ref.prepare(&format!("DESCRIBE SELECT * FROM read_parquet('{}', union_by_name=true) LIMIT 0", calc_metrics_glob))?;
        let mut rows = stmt.query([])?;
        let mut available_cols = Vec::new();
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            available_cols.push(name);
        }
        let has_col = |name: &str| available_cols.iter().any(|c| c == name);

        let mut select_metrics = vec![
            "m.pressure_score".to_string(), "m.ofi".to_string(),
        ];
        push_optional_parquet_metrics(&mut select_metrics, has_col);
        push_derived_book_metrics(&mut select_metrics, &available_cols);
        push_derived_wall_dist_bps(&mut select_metrics, has_col);
        let _select_metrics_str = select_metrics.join(", ");
        let entry_bare = mfe_entry_sql(params.mfe_anchor, false);

        let window_metrics_sql = get_window_metrics_sql_for_raw(&params.where_clause);

        let sql = format!(r#"
        WITH ticker_stats AS (
          SELECT ticker, AVG(spread_bps) as ticker_avg
          FROM read_parquet('{calc}', union_by_name=true)
          WHERE 1=1 {}
          GROUP BY ticker
          HAVING AVG(bid_capacity_rub + ask_capacity_rub) >= {}
        ),
        downsampled AS (
          SELECT time_bucket(INTERVAL '1 second', m.time) as time, m.ticker,
                 AVG(m.spread_bps) as spread_bps, AVG(m.mid_price) as mid_price,
                 AVG(m.pressure_score) as pressure_score, AVG(m.ofi) as ofi,
                 AVG(ts.ticker_avg) as ticker_avg
          FROM read_parquet('{calc}', union_by_name=true) m
          JOIN ticker_stats ts ON m.ticker = ts.ticker
          WHERE 1=1 {}
          GROUP BY 1, 2
        ),
        base_metrics AS (
          SELECT m.*,
                 {},
                 MAX(m.mid_price) OVER (PARTITION BY m.ticker ORDER BY m.time
                   RANGE BETWEEN CURRENT ROW AND INTERVAL '{} minutes' FOLLOWING) as max_p,
                 MIN(m.mid_price) OVER (PARTITION BY m.ticker ORDER BY m.time
                   RANGE BETWEEN CURRENT ROW AND INTERVAL '{} minutes' FOLLOWING) as min_p
          FROM downsampled m
        ),
        detected_events AS (
          SELECT * EXCLUDE(max_p, min_p, mid_price),
                 mid_price,
                 {entry} as entry_anchor,
                 (max_p - ({entry})) / ({entry}) * 100 as mfe_long,
                 (min_p - ({entry})) / ({entry}) * 100 as mae_long,
                 (({entry}) - min_p) / ({entry}) * 100 as mfe_short,
                 (({entry}) - max_p) / ({entry}) * 100 as mae_short
          FROM base_metrics
          WHERE ({})
            AND avg_spread_1m > 0
        ),
        ranked_events AS (
          SELECT *,
                 ROW_NUMBER() OVER (
                   PARTITION BY ticker, CAST(time AS DATE),
                   (EXTRACT(HOUR FROM time)*60 + EXTRACT(MINUTE FROM time)) / 10
                   ORDER BY ABS(mfe_long) DESC
                 ) as r
          FROM detected_events
        )
        SELECT * EXCLUDE(r, ticker_avg, median_spread_30m, avg_spread_30s, avg_ofi_30s, avg_pressure_30s, avg_spread_1m, avg_ofi_1m, avg_pressure_1m, avg_spread_5m, avg_ofi_5m, avg_pressure_5m, mfe_long, mae_long, mfe_short, mae_short),
               ROUND(median_spread_30m, 2) as median_spread_30m,
               ROUND(avg_spread_30s, 2)   as avg_spread_30s,
               ROUND(avg_ofi_30s, 4)      as avg_ofi_30s,
               ROUND(avg_pressure_30s, 4) as avg_pressure_30s,
               ROUND(avg_spread_1m, 2)    as avg_spread_1m,
               ROUND(avg_ofi_1m, 4)       as avg_ofi_1m,
               ROUND(avg_pressure_1m, 4)  as avg_pressure_1m,
               ROUND(avg_spread_5m, 2)    as avg_spread_5m,
               ROUND(avg_ofi_5m, 4)       as avg_ofi_5m,
               ROUND(avg_pressure_5m, 4)  as avg_pressure_5m,
               ROUND(ticker_avg, 2)       as ticker_avg,
               ROUND(mfe_long, 3)  as mfe_long,  ROUND(mae_long, 3)  as mae_long,
               ROUND(mfe_short, 3) as mfe_short, ROUND(mae_short, 3) as mae_short
        FROM ranked_events
        WHERE r = 1
        ORDER BY time DESC
        LIMIT 500
    "#,
        ticker_filter_for_stats,
        params.min_liquidity,
        ticker_filter,
        window_metrics_sql,
        params.horizon_min, params.horizon_min,
        params.where_clause,
        entry = entry_bare,
        calc = calc_metrics_glob,
    );

        info!("[Scanner] executing pattern search...");

        // DuckDB multiple statements in one call
        conn_ref.execute("SET memory_limit='4GB'", [])?;
        conn_ref.execute("SET threads=2", [])?;
        conn_ref.execute("SET max_temp_directory_size='1GB'", [])?;

        let mut stmt = conn_ref.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let col_names: Vec<String> = rows
            .as_ref()
            .map(|s| s.column_names())
            .unwrap_or_default();
        let mut data = Vec::new();
        while let Some(row) = rows.next()? {
            let mut map = serde_json::Map::new();
            for (i, col) in col_names.iter().enumerate() {
                let val = row.get_ref(i)?;
                map.insert(col.clone(), crate::api::search::value_to_json(val).map_err(|e| AppError::Internal(e.to_string()))?);
            }
            data.push(serde_json::Value::Object(map));
        }
        
        Ok::<ScannerResponse, AppError>(ScannerResponse {
            columns: col_names,
            data,
            execution_time_ms: start_time.elapsed().as_millis() as u64,
            generated_sql: None,
        })
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    Ok(axum::Json(resp))
}

#[derive(Debug, Deserialize)]
pub struct ExtractPatternRequest {
    pub ticker: String,
    pub entry_start_ms: i64,
    pub entry_end_ms: i64,
    pub exit_start_ms: Option<i64>,
    pub exit_end_ms: Option<i64>,
}

/// POST /api/market-data/scanner/extract-pattern
pub async fn extract_pattern(
    State(state): State<AppState>,
    axum::Json(params): axum::Json<ExtractPatternRequest>,
) -> Result<axum::Json<PatternSequence>> {
    let config = state.db.config().await
        .ok_or(AppError::NoDataSourceConfigured)?;
    let archive_path = config.archive_path
        .ok_or(AppError::NoDataSourceConfigured)?;
    
    let ticker = params.ticker.trim().to_string();
    let calc_metrics_glob = archive_path.join(format!("calculated_metrics/ticker={}/*.parquet", ticker)).display().to_string();

    let conn = state.db.get_connection().await?;
    let e_start = params.entry_start_ms;
    let e_end = params.entry_end_ms;
    let baseline_start_ms = e_start - 10 * 60 * 1000; // 10 minutes before

    let sequence = tokio::task::spawn_blocking(move || {
        let conn_ref = conn.connection();
        
        tracing::info!("[ExtractPattern] Analyzing ticker={} Entry=[{}, {}] Exit={:?}", 
            ticker, e_start, e_end, params.exit_start_ms);

        // Discover available columns to avoid "Column not found" errors
        let mut stmt = conn_ref.prepare(&format!("DESCRIBE SELECT * FROM read_parquet('{}', union_by_name=true) LIMIT 0", calc_metrics_glob))?;
        let mut rows = stmt.query([])?;
        let mut available_cols = Vec::new();
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            available_cols.push(name);
        }
        let has_col = |name: &str| available_cols.iter().any(|c| c == name);

        // 1. Fetch baseline stats
        let wall_bid_col = if has_col("large_wall_bid") { "large_wall_bid" } else { "0.0" };
        let wall_ask_col = if has_col("large_wall_ask") { "large_wall_ask" } else { "0.0" };
        let ice_bid_col = if has_col("iceberg_bid") { "iceberg_bid" } else { "0.0" };
        let ice_ask_col = if has_col("iceberg_ask") { "iceberg_ask" } else { "0.0" };
        let buy_press_col = if has_col("buy_pressure") { "buy_pressure" } else { "0.0" };

        let sql_baseline = format!(r#"
            SELECT 
                median(spread_bps) as med_spread,
                stddev(spread_bps) as std_spread,
                median(ofi) as med_ofi,
                stddev(ofi) as std_ofi,
                max({wall_bid}) as max_wall_bid,
                max({wall_ask}) as max_wall_ask,
                avg({buy_press}) as avg_buy_press,
                avg(toxicity_instant) as avg_tox,
                stddev(toxicity_instant) as std_tox,
                avg(mid_zscore) as avg_z
            FROM read_parquet('{glob}', union_by_name=true)
            WHERE epoch_ms(time) >= {b_start} AND epoch_ms(time) < {b_end}
        "#, glob = calc_metrics_glob, b_start = baseline_start_ms, b_end = e_start,
            wall_bid = wall_bid_col, wall_ask = wall_ask_col, buy_press = buy_press_col);

        let mut stmt = conn_ref.prepare(&sql_baseline)?;
        let mut rows = stmt.query([])?;
        let baseline = if let Some(row) = rows.next()? {
            let b = (row.get::<_, f64>(0).unwrap_or(5.0), row.get::<_, f64>(1).unwrap_or(2.0),
                     row.get::<_, f64>(2).unwrap_or(0.0), row.get::<_, f64>(3).unwrap_or(10.0),
                     row.get::<_, f64>(4).unwrap_or(0.0), row.get::<_, f64>(5).unwrap_or(0.0),
                     row.get::<_, f64>(6).unwrap_or(0.0), row.get::<_, f64>(7).unwrap_or(0.5),
                     row.get::<_, f64>(8).unwrap_or(0.2), row.get::<_, f64>(9).unwrap_or(0.0));
            tracing::info!("[ExtractPattern] Baseline: med_spread={:.2} avg_tox={:.2} avg_z={:.2}", b.0, b.7, b.9);
            b
        } else {
            (5.0, 2.0, 0.0, 10.0, 0.0, 0.0, 0.0, 0.5, 0.2, 0.0)
        };

        // 2. Fetch Entry selection stats
        let sql_entry = format!(r#"
            SELECT 
                avg(spread_bps) as avg_spread,
                avg(ofi) as avg_ofi,
                max({wall_bid}) as max_wall_bid,
                max({wall_ask}) as max_wall_ask,
                max({ice_bid}) as max_ice_bid,
                max({ice_ask}) as max_ice_ask,
                avg({buy_press}) as avg_buy_press,
                avg(toxicity_instant) as avg_tox,
                avg(mid_zscore) as avg_z,
                avg(imbalance_top5) as avg_imb,
                arg_min(mid_price, time) as first_price,
                arg_max(mid_price, time) as last_price
            FROM read_parquet('{glob}', union_by_name=true)
            WHERE epoch_ms(time) >= {s_start} AND epoch_ms(time) <= {s_end}
        "#, glob = calc_metrics_glob, s_start = e_start, s_end = e_end,
            wall_bid = wall_bid_col, wall_ask = wall_ask_col,
            ice_bid = ice_bid_col, ice_ask = ice_ask_col, buy_press = buy_press_col);

        let mut stmt = conn_ref.prepare(&sql_entry)?;
        let mut rows = stmt.query([])?;
        let entry_stats = if let Some(row) = rows.next()? {
            let s = (row.get::<_, f64>(0).unwrap_or(0.0), row.get::<_, f64>(1).unwrap_or(0.0),
                     row.get::<_, f64>(2).unwrap_or(0.0), row.get::<_, f64>(3).unwrap_or(0.0),
                     row.get::<_, f64>(4).unwrap_or(0.0), row.get::<_, f64>(5).unwrap_or(0.0),
                     row.get::<_, f64>(6).unwrap_or(0.0), row.get::<_, f64>(7).unwrap_or(0.0),
                     row.get::<_, f64>(8).unwrap_or(0.0), row.get::<_, f64>(9).unwrap_or(0.0),
                     row.get::<_, f64>(10).unwrap_or(0.0), row.get::<_, f64>(11).unwrap_or(0.0));
            tracing::info!("[ExtractPattern] Entry selection: avg_tox={:.2} avg_z={:.2} p_move={:.2}", s.7, s.8, s.11 - s.10);
            s
        } else {
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
        };

        // 3. Build stages
        let mut stages = Vec::new();
        
        // Stage 1: Setup (Baseline state)
        let mut context_conds = vec![PatternCondition {
            metric: ConditionMetric::AvgSpread1m,
            op: ConditionOp::Lte,
            rhs: ConditionRhs::Constant(round_sig(baseline.0 * 1.5, 2)),
            logic: ConditionLogic::And,
        }];

        // Security Discriminator: Toxicity - removed in schema v6
        // Security Discriminator: MidZscore - removed in schema v6

        stages.push(PatternStage {
            label: "Context".to_string(),
            max_wait_min: 15,
            conditions: context_conds,
        });

        // Stage 2: Trigger (Entry conditions)
        let mut trigger_conds = Vec::new();
        
        // Direction detection: based on price move and OFI
        let p_move = entry_stats.11 - entry_stats.10;
        let is_short_biased = p_move < 0.0 || (p_move == 0.0 && (entry_stats.1 < 0.0 || entry_stats.9 < 0.0));
        tracing::info!("[ExtractPattern] Direction bias: {}", if is_short_biased { "SHORT" } else { "LONG" });

        // 1. Imbalance: use behavioral threshold (0.4 is significantly biased)
        if entry_stats.9.abs() > 0.2 {
            let (op, val) = if is_short_biased {
                (ConditionOp::Lt, 0.45) // Шортим только если дисбаланс в пользу асков (или нейтрален)
            } else {
                (ConditionOp::Gt, 0.55) // Лонжим только если дисбаланс в пользу бидов
            };
            trigger_conds.push(PatternCondition {
                metric: ConditionMetric::ImbalanceTop5,
                op,
                rhs: ConditionRhs::Constant(val),
                logic: ConditionLogic::And,
            });
        }

        // 2. Spread narrowing: relative to the 1m average
        if entry_stats.0 < baseline.0 * 0.9 {
            let factor = round_sig(entry_stats.0 / baseline.0, 2);
            trigger_conds.push(PatternCondition {
                metric: ConditionMetric::SpreadBps,
                op: ConditionOp::Lt,
                rhs: ConditionRhs::Scaled { factor: factor.max(0.4), metric: ConditionMetric::AvgSpread1m },
                logic: ConditionLogic::And,
            });
        }

        // 3. OFI: removed in schema v6

        // 4. Large Wall Detection (behavior: resistance appears)
        let wall_bid = entry_stats.2;
        let wall_ask = entry_stats.3;
        if is_short_biased {
            if wall_ask > 0.0 {
                trigger_conds.push(PatternCondition {
                    metric: ConditionMetric::LargeWallAsk,
                    op: ConditionOp::Gt,
                    rhs: ConditionRhs::Constant(0.0),
                    logic: ConditionLogic::And,
                });
            }
            // Анти-фильтр: не должно быть плит на покупку
            trigger_conds.push(PatternCondition {
                metric: ConditionMetric::LargeWallBid,
                op: ConditionOp::Eq,
                rhs: ConditionRhs::Constant(0.0),
                logic: ConditionLogic::And,
            });
        } else {
            if wall_bid > 0.0 {
                trigger_conds.push(PatternCondition {
                    metric: ConditionMetric::LargeWallBid,
                    op: ConditionOp::Gt,
                    rhs: ConditionRhs::Constant(0.0),
                    logic: ConditionLogic::And,
                });
            }
            // Анти-фильтр: не должно быть плит на продажу
            trigger_conds.push(PatternCondition {
                metric: ConditionMetric::LargeWallAsk,
                op: ConditionOp::Eq,
                rhs: ConditionRhs::Constant(0.0),
                logic: ConditionLogic::And,
            });
        }

        // 5. Iceberg Detection (behavior: hidden resistance)
        let ice_bid = entry_stats.4;
        let ice_ask = entry_stats.5;
        if is_short_biased && ice_ask > 0.0 {
            trigger_conds.push(PatternCondition {
                metric: ConditionMetric::IcebergAsk,
                op: ConditionOp::Gt,
                rhs: ConditionRhs::Constant(0.0),
                logic: ConditionLogic::And,
            });
        } else if !is_short_biased && ice_bid > 0.0 {
            trigger_conds.push(PatternCondition {
                metric: ConditionMetric::IcebergBid,
                op: ConditionOp::Gt,
                rhs: ConditionRhs::Constant(0.0),
                logic: ConditionLogic::And,
            });
        }

        // 6. Buy Pressure / Intensity
        if entry_stats.6.abs() > 2.0 {
            let factor = round_sig(entry_stats.6 / baseline.6.abs().max(1.0), 2);
            trigger_conds.push(PatternCondition {
                metric: ConditionMetric::BuyPressure,
                op: if entry_stats.6 > 0.0 { ConditionOp::Gt } else { ConditionOp::Lt },
                rhs: ConditionRhs::Scaled { factor: factor.abs() * 0.7, metric: ConditionMetric::AvgPressure1m },
                logic: ConditionLogic::And,
            });
        }

        // 5. OFI Spike: removed in schema v6

        if trigger_conds.is_empty() {
            trigger_conds.push(PatternCondition {
                metric: ConditionMetric::SpreadBps,
                op: ConditionOp::Lte,
                rhs: ConditionRhs::Constant(round_sig(entry_stats.0, 2)),
                logic: ConditionLogic::And,
            });
        }

        stages.push(PatternStage {
            label: "Entry Action".to_string(),
            max_wait_min: 10,
            conditions: trigger_conds,
        });

        // 4. Optional Stage 3: Exit conditions (from second selection)
        if let (Some(x_start), Some(x_end)) = (params.exit_start_ms, params.exit_end_ms) {
            let sql_exit = format!(r#"
                SELECT 
                    avg(spread_bps) as avg_spread,
                    avg(ofi) as avg_ofi,
                    max({wall_bid}) as max_wall_bid,
                    max({wall_ask}) as max_wall_ask
                FROM read_parquet('{glob}', union_by_name=true)
                WHERE epoch_ms(time) >= {s_start} AND epoch_ms(time) <= {s_end}
            "#, glob = calc_metrics_glob, s_start = x_start, s_end = x_end,
                wall_bid = wall_bid_col, wall_ask = wall_ask_col);

            let mut stmt = conn_ref.prepare(&sql_exit)?;
            let mut rows = stmt.query([])?;
            if let Some(row) = rows.next()? {
            let x = (row.get::<_, f64>(0).unwrap_or(0.0), row.get::<_, f64>(1).unwrap_or(0.0),
                     row.get::<_, f64>(2).unwrap_or(0.0), row.get::<_, f64>(3).unwrap_or(0.0));
            
            tracing::info!("[ExtractPattern] Exit selection: avg_spread={:.2} avg_ofi={:.2}", x.0, x.1);
            
            let mut exit_conds = Vec::new();

            // 1. Spread widening (universal sign of impulse end)
            if x.0 > entry_stats.0 * 1.3 {
                exit_conds.push(PatternCondition {
                    metric: ConditionMetric::SpreadBps,
                    op: ConditionOp::Gt,
                    rhs: ConditionRhs::Scaled { factor: 1.15, metric: ConditionMetric::AvgSpread1m },
                    logic: ConditionLogic::And,
                });
            }
            
            // 2. OFI Reversal: removed in schema v6

            // 3. Opposite Iceberg Detection (Resistance appearance)
            // Note: entry_stats indexes: 4=ice_bid, 5=ice_ask
            // If we entered on IceBid (Long), and now see IceAsk (Resistance)
            let sql_ice_exit = format!(r#"
                SELECT max({ice_bid}) as max_ice_bid, max({ice_ask}) as max_ice_ask
                FROM read_parquet('{glob}', union_by_name=true)
                WHERE epoch_ms(time) >= {s_start} AND epoch_ms(time) <= {s_end}
            "#, glob = calc_metrics_glob, s_start = x_start, s_end = x_end,
                ice_bid = ice_bid_col, ice_ask = ice_ask_col);
            
            // We reuse the connection to check for icebergs in exit zone
            let mut ice_stmt = conn_ref.prepare(&sql_ice_exit)?;
            let mut ice_rows = ice_stmt.query([])?;
            if let Some(ice_row) = ice_rows.next()? {
                let ice_bid_exit = ice_row.get::<_, f64>(0).unwrap_or(0.0);
                let ice_ask_exit = ice_row.get::<_, f64>(1).unwrap_or(0.0);
                
                if entry_stats.4 > 0.0 && ice_ask_exit > 0.0 {
                    tracing::info!("[ExtractPattern] Exit: Opposite Iceberg (Ask) detected for Long entry");
                    exit_conds.push(PatternCondition {
                        metric: ConditionMetric::IcebergAsk,
                        op: ConditionOp::Gt,
                        rhs: ConditionRhs::Constant(0.0),
                        logic: ConditionLogic::And,
                    });
                } else if entry_stats.5 > 0.0 && ice_bid_exit > 0.0 {
                    tracing::info!("[ExtractPattern] Exit: Opposite Iceberg (Bid) detected for Short entry");
                    exit_conds.push(PatternCondition {
                        metric: ConditionMetric::IcebergBid,
                        op: ConditionOp::Gt,
                        rhs: ConditionRhs::Constant(0.0),
                        logic: ConditionLogic::And,
                    });
                }
            }

            if exit_conds.is_empty() {
                exit_conds.push(PatternCondition {
                    metric: ConditionMetric::SpreadBps,
                    op: ConditionOp::Gte,
                    rhs: ConditionRhs::Constant(round_sig(x.0 * 0.9, 2)),
                    logic: ConditionLogic::And,
                });
            }

                stages.push(PatternStage {
                    label: "Exit Signal".to_string(),
                    max_wait_min: 60,
                    conditions: exit_conds,
                });
            }
        }

        tracing::info!("[ExtractPattern] Sequence generated with {} stages", stages.len());
        Ok::<PatternSequence, AppError>(PatternSequence { stages })
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    Ok(axum::Json(sequence))
}

fn round_sig(v: f64, sig: u32) -> f64 {
    if v == 0.0 { return 0.0; }
    let magnitude = v.abs().log10().floor();
    let factor = 10f64.powi(sig as i32 - 1 - magnitude as i32);
    (v * factor).round() / factor
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq_one_stage_with_core_window_metrics() -> PatternSequence {
        PatternSequence {
            stages: vec![PatternStage {
                conditions: vec![
                    PatternCondition {
                        metric: ConditionMetric::MedianSpread30m,
                        op: ConditionOp::Gte,
                        rhs: ConditionRhs::Constant(0.0),
                        logic: ConditionLogic::And,
                    },
                    PatternCondition {
                        metric: ConditionMetric::AvgSpread30s,
                        op: ConditionOp::Gte,
                        rhs: ConditionRhs::Constant(-1.0),
                        logic: ConditionLogic::And,
                    },
                    PatternCondition {
                        metric: ConditionMetric::AvgSpread5m,
                        op: ConditionOp::Gte,
                        rhs: ConditionRhs::Constant(-1.0),
                        logic: ConditionLogic::And,
                    },
                ],
                max_wait_min: 5,
                label: "s".to_string(),
            }],
        }
    }

    #[test]
    fn generate_sequence_sql_includes_fixed_windows_and_optional_flags() {
        let seq = seq_one_stage_with_core_window_metrics();
        let cols = vec![
            "ticker".to_string(),
            "time".to_string(),
            "spread_bps".to_string(),
            "pressure_score".to_string(),
            "ofi".to_string(),
            "bid_capacity_rub".to_string(),
            "ask_capacity_rub".to_string(),
            "bid_qty_1".to_string(),
            "bid_qty_2".to_string(),
            "ask_qty_1".to_string(),
            "spoofed_bid".to_string(),
        ];
        let sql = generate_sequence_sql(&seq, &None, 10, 1_000_000.0, "archive/m.parquet", &cols, MfeAnchorMode::Mid);
        assert!(sql.contains("median_spread_30m"));
        assert!(sql.contains("approx_quantile"));
        assert!(sql.contains("bid_top5_share"));
        assert!(sql.contains("ask_top5_share"));
        assert!(sql.contains("ask_max_median_ratio"));
        assert!(sql.contains("list_median"));
        assert!(sql.matches("list_max").count() >= 2);
        assert!(sql.contains("avg_spread_30s"));
        assert!(sql.contains("avg_spread_5m"));
        assert!(sql.contains("INTERVAL '30 seconds'"));
        assert!(sql.contains("INTERVAL '5 minutes'"));
        assert!(sql.contains("CASE WHEN m.spoofed_bid"));
    }

    #[test]
    fn generate_sequence_sql_zeroes_spoof_when_column_absent() {
        let seq = PatternSequence {
            stages: vec![PatternStage {
                conditions: vec![],
                max_wait_min: 5,
                label: "s".to_string(),
            }],
        };
        let cols = vec![
            "ticker".to_string(),
            "time".to_string(),
            "spread_bps".to_string(),
            "pressure_score".to_string(),
            "ofi".to_string(),
            "bid_capacity_rub".to_string(),
            "ask_capacity_rub".to_string(),
        ];
        let sql = generate_sequence_sql(&seq, &None, 10, 1_000_000.0, "x", &cols, MfeAnchorMode::Mid);
        assert!(sql.contains("0.0 AS spoofed_bid"));
        assert!(!sql.contains("CASE WHEN m.spoofed_bid"));
    }

    #[test]
    fn generate_sequence_sql_zeroes_book_derivatives_when_no_qty_columns() {
        let seq = PatternSequence {
            stages: vec![PatternStage {
                conditions: vec![],
                max_wait_min: 5,
                label: "s".to_string(),
            }],
        };
        let cols = vec![
            "ticker".to_string(),
            "time".to_string(),
            "spread_bps".to_string(),
            "pressure_score".to_string(),
            "ofi".to_string(),
            "bid_capacity_rub".to_string(),
            "ask_capacity_rub".to_string(),
        ];
        let sql = generate_sequence_sql(&seq, &None, 10, 1_000_000.0, "x", &cols, MfeAnchorMode::Mid);
        assert!(sql.contains("0.0 AS bid_top5_share"));
        assert!(sql.contains("0.0 AS bid_max_median_ratio"));
        assert!(sql.contains("0.0 AS ask_top5_share"));
        assert!(sql.contains("0.0 AS ask_max_median_ratio"));
        assert!(!sql.contains("list_max"));
    }

    #[test]
    fn generate_sequence_sql_synthetic_bid_anchor_in_mfe() {
        let seq = PatternSequence {
            stages: vec![PatternStage {
                conditions: vec![],
                max_wait_min: 5,
                label: "s".to_string(),
            }],
        };
        let cols = vec![
            "ticker".to_string(),
            "time".to_string(),
            "spread_bps".to_string(),
            "pressure_score".to_string(),
            "ofi".to_string(),
            "bid_capacity_rub".to_string(),
            "ask_capacity_rub".to_string(),
        ];
        let sql = generate_sequence_sql(&seq, &None, 10, 1_000_000.0, "x", &cols, MfeAnchorMode::SyntheticBid);
        assert!(sql.contains("m.spread_bps / 20000.0"));
        assert!(sql.contains("as entry_anchor"));
    }

    #[test]
    fn generate_sequence_sql_wall_dist_uses_large_wall_columns_when_present() {
        let seq = PatternSequence {
            stages: vec![PatternStage {
                conditions: vec![],
                max_wait_min: 5,
                label: "s".to_string(),
            }],
        };
        let cols = vec![
            "ticker".to_string(),
            "time".to_string(),
            "spread_bps".to_string(),
            "mid_price".to_string(),
            "large_wall_bid".to_string(),
            "large_wall_ask".to_string(),
            "pressure_score".to_string(),
            "ofi".to_string(),
            "bid_capacity_rub".to_string(),
            "ask_capacity_rub".to_string(),
        ];
        let sql = generate_sequence_sql(&seq, &None, 10, 1_000_000.0, "x", &cols, MfeAnchorMode::Mid);
        assert!(sql.contains("wall_bid_dist_bps"));
        assert!(sql.contains("m.large_wall_bid"));
        assert!(sql.contains("wall_ask_dist_bps"));
        assert!(sql.contains("m.large_wall_ask"));
    }

    #[test]
    fn generate_sequence_sql_wall_dist_zero_when_large_wall_absent() {
        let seq = PatternSequence {
            stages: vec![PatternStage {
                conditions: vec![],
                max_wait_min: 5,
                label: "s".to_string(),
            }],
        };
        let cols = vec![
            "ticker".to_string(),
            "time".to_string(),
            "spread_bps".to_string(),
            "pressure_score".to_string(),
            "ofi".to_string(),
            "bid_capacity_rub".to_string(),
            "ask_capacity_rub".to_string(),
        ];
        let sql = generate_sequence_sql(&seq, &None, 10, 1_000_000.0, "x", &cols, MfeAnchorMode::Mid);
        assert!(sql.contains("0.0 AS wall_bid_dist_bps"));
        assert!(sql.contains("0.0 AS wall_ask_dist_bps"));
        // `downsampled` still aggregates `large_wall_*` (NULL if absent in parquet); distance uses literals.
        assert!(!sql.contains("(m.mid_price - m.large_wall_bid)"));
        assert!(!sql.contains("(m.large_wall_ask - m.mid_price)"));
    }
}
