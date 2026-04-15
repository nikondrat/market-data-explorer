use crate::book_quality::QUOTE_GAP_THRESHOLD_SECS;
use crate::client::backend::ReplayPositionSegment;
use crate::formatting::{format_number, format_price};
use crate::models::{Candle, MarketDataPoint, OrderBookLevels};
#[cfg(feature = "archived_micro_charts")]
use crate::time_display::format_display_time_short;
use crate::time_display::{format_display_time, DisplayTimezone};
use crate::ui::market_metrics::{render_market_metrics, MetricsRenderMode};
use chrono::{DateTime, TimeZone, Utc};
use eframe::egui;

// Fixed candlestick dimensions (TradingView style)
const CANDLE_WIDTH: f32 = 8.0;
const CANDLE_SPACING: f32 = 2.0;
const CANDLE_PITCH: f32 = CANDLE_WIDTH + CANDLE_SPACING; // 10.0
const WICK_WIDTH: f32 = 1.0;

/// Minimum half-width of the horizontal delta bar when flow is non-neutral (px).
const FLOW_MIN_BAR_PX: f32 = 2.0;
/// Width of the wick gradient column (px).
const FLOW_WICK_GRADIENT_PX: f32 = 3.0;
/// v1: linear normalization; `flow_delta_bar_width_ratio(..., true)` supports log mode later.
const FLOW_BAR_LOG_SCALE: bool = false;

/// Buy minus sell (summed 1m buckets in the candle). Not tick-level DOM.
pub(crate) fn candle_flow_delta(candle: &Candle) -> f64 {
    candle.buy_vol_sum - candle.sell_vol_sum
}

/// Causal max |Δ| over `candles[0..=i]` for each index `i` (oldest → newest in the slice).
/// Avoids lookahead when the slice is time-ordered (replay / pan window).
pub(crate) fn causal_max_abs_flow_deltas(candles: &[Candle]) -> Vec<f64> {
    let mut out = Vec::with_capacity(candles.len());
    let mut run = f64::MIN_POSITIVE;
    for c in candles {
        let a = candle_flow_delta(c).abs();
        if a > run {
            run = a;
        }
        out.push(run);
    }
    out
}

pub(crate) fn flow_delta_bar_width_ratio(delta_abs: f64, max_abs: f64, log_scale: bool) -> f32 {
    if max_abs <= f64::EPSILON || delta_abs <= f64::EPSILON {
        return 0.0;
    }
    let num = if log_scale {
        (1.0 + delta_abs).ln()
    } else {
        delta_abs
    };
    let den = if log_scale {
        (1.0 + max_abs.max(delta_abs)).ln()
    } else {
        max_abs
    };
    if den <= f64::EPSILON {
        return 0.0;
    }
    (num / den).min(1.0) as f32
}

fn flow_delta_is_neutral(delta: f64, buy_sum: f64, sell_sum: f64) -> bool {
    let scale = buy_sum.abs().max(sell_sum.abs()).max(1e-9);
    delta.abs() / scale < 1e-6
}

/// Below this count, price scale uses body-centric wick capping (avoids huge empty band from one outlier wick).
const PRICE_RANGE_MIN_CANDLES: usize = 30;
const PRICE_PERCENTILE_LOW: f32 = 2.0;
const PRICE_PERCENTILE_HIGH: f32 = 98.0;
/// Max extra empty margin on the right of the last candle (fraction of candle plot width), gesture-driven at live edge.
const RIGHT_WHITESPACE_MAX_FRAC: f32 = 0.48;

const GAP_BAND_WIDTH: f32 = 12.0;

/// Empty candle columns to the left of the first visible bar inside `chart_width` (same pitch as bars).
/// Mirrors the idea of the right margin so the oldest bar is not flush against the widget edge.
const LEFT_GUTTER_CANDLE_SLOTS: usize = 3;

/// Returns `(pitch, start_x)` for the main candle grid: `start_x` is the left edge of candle index 0.
fn main_candle_grid_geometry(chart_width: f32, rect_left: f32, candle_count: usize) -> (f32, f32) {
    if candle_count == 0 {
        return (CANDLE_PITCH, rect_left);
    }
    let g = LEFT_GUTTER_CANDLE_SLOTS as f32;
    let pitch = chart_width / (candle_count as f32 + g);
    (pitch, rect_left + g * pitch)
}

/// Parse time string (RFC3339 or "YYYY-MM-DD HH:MM:SS") to DateTime<Utc>.
pub(crate) fn parse_time_to_utc(s: &str) -> Option<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        return Some(Utc.from_utc_datetime(&naive));
    }
    None
}

/// Fractional candle index in `culled` (same order as on chart) for `time_ms` (unit tests).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn fractional_index_for_time_ms(culled: &[Candle], time_ms: i64) -> Option<f32> {
    if culled.is_empty() {
        return None;
    }
    let t0 = parse_time_to_utc(&culled[0].time)?.timestamp_millis();
    let t_last = parse_time_to_utc(&culled[culled.len() - 1].time)?.timestamp_millis();
    if time_ms <= t0 {
        return Some(0.0);
    }
    if time_ms >= t_last {
        return Some(culled.len() as f32 - 1.0);
    }
    for i in 0..culled.len() - 1 {
        let t_a = parse_time_to_utc(&culled[i].time)?.timestamp_millis();
        let t_b = parse_time_to_utc(&culled[i + 1].time)?.timestamp_millis();
        if time_ms >= t_a && time_ms <= t_b {
            let f = if t_b > t_a {
                (time_ms - t_a) as f32 / (t_b - t_a) as f32
            } else {
                0.5
            };
            return Some(i as f32 + f);
        }
    }
    None
}

/// Ключ корзины кластеризации уровней: `round(price / ε)`.
#[cfg(feature = "archived_micro_charts")]
pub(crate) fn micro_cluster_bucket_key(price: f64, epsilon: f64) -> Option<i64> {
    if !price.is_finite() || price <= 0.0 || !epsilon.is_finite() || epsilon <= 0.0 {
        return None;
    }
    Some((price / epsilon).floor() as i64)
}

/// В каждой корзине остаётся наблюдение с наибольшим `t_ms` (последний снимок в окне).
/// Логика совпадает с кластеризацией в `render_micro_price_scale_overlays`; отдельная функция для тестов.
#[cfg(feature = "archived_micro_charts")]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn cluster_micro_level_buckets(items: &[(f64, i64)], epsilon: f64) -> Vec<(f64, i64)> {
    use std::collections::HashMap;
    let mut m: HashMap<i64, (f64, i64)> = HashMap::new();
    for &(price, t) in items {
        let Some(k) = micro_cluster_bucket_key(price, epsilon) else {
            continue;
        };
        m.entry(k)
            .and_modify(|e| {
                if t >= e.1 {
                    *e = (price, t);
                }
            })
            .or_insert((price, t));
    }
    let mut v: Vec<(f64, i64)> = m.into_values().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1));
    v
}

/// Find candle index by timestamp using binary search.
/// Returns the index of the candle whose time is closest to target_time.
/// Handles: empty array, out of bounds, nearest candle when no exact match.
fn find_candle_at_time(candles: &[Candle], target_time: DateTime<Utc>) -> Option<usize> {
    if candles.is_empty() {
        return None;
    }

    let idx = candles.binary_search_by(|candle| {
        let candle_time = parse_time_to_utc(&candle.time).unwrap_or(DateTime::<Utc>::MIN_UTC);
        candle_time.cmp(&target_time)
    });

    match idx {
        Ok(i) => Some(i),
        Err(i) => {
            if i == 0 {
                Some(0)
            } else if i >= candles.len() {
                Some(candles.len() - 1)
            } else {
                let parse =
                    |c: &Candle| parse_time_to_utc(&c.time).unwrap_or(DateTime::<Utc>::MIN_UTC);
                let dt_prev = (parse(&candles[i - 1]) - target_time).num_seconds().abs();
                let dt_next = (parse(&candles[i]) - target_time).num_seconds().abs();
                if dt_prev <= dt_next {
                    Some(i - 1)
                } else {
                    Some(i)
                }
            }
        }
    }
}

/// Pan offset (candles from the right edge) so the candle containing `trade_ms` sits in the viewport,
/// centered when there is enough history on both sides. Used when jumping from the trade tape.
pub fn pan_offset_for_trade_time_ms(
    candles: &[Candle],
    visible_count: usize,
    trade_ms: i64,
) -> Option<i32> {
    if candles.is_empty() || visible_count == 0 {
        return None;
    }
    let t = DateTime::<Utc>::from_timestamp_millis(trade_ms)?;
    let c_idx = find_candle_at_time(candles, t)?;
    let total = candles.len();
    let vc = visible_count.min(total).max(1);
    let half = vc / 2;
    let ideal_start = c_idx.saturating_sub(half);
    let max_start = total.saturating_sub(vc);
    let window_start = ideal_start.min(max_start);
    let window_end = (window_start + vc).min(total);
    let pan_offset = total.saturating_sub(window_end) as i32;
    Some(pan_offset.max(0))
}

#[derive(Clone, Debug)]
pub struct DrillDownEntry {
    pub interval_secs: u32,
    pub anchor_ms: i64,
    pub range_start_ms: i64,
    pub range_end_ms: i64,
}

#[derive(Clone)]
pub struct CandleChartState {
    /// Number of candles visible. Range [10, 500]. Replaces 50/100/200 buttons.
    pub visible_count: usize,
    /// Горизонтальные уровни iceberg на ценовой шкале (фаза 2 UX).
    pub overlay_iceberg_levels: bool,
    /// Горизонтальные уровни large wall на ценовой шкале.
    pub overlay_wall_levels: bool,
    /// Сессионные якоря (VWAP/HLC/gap) — UI заглушка до API календаря.
    pub overlay_session_anchors: bool,
    /// Pan offset from right edge in candles. 0 = live (rightmost).
    pub pan_offset_candles: i32,
    /// Sub-candle fractional scroll accumulator to avoid integer truncation to 0.
    pub pan_accumulator: f32,
    /// At `pan_offset_candles == 0`, extra horizontal shift (px) so the last candle can move left (room for side panels).
    pub right_whitespace_px: f32,
    /// Abs-indices of candles selected via Cmd+click for range drill-down.
    pub cmd_selected_indices: Vec<usize>,
    /// Abs-indices of candles selected via Cmd+Shift+click for scanner condition suggestion.
    pub scanner_selected_indices: Vec<usize>,
    /// Abs-indices of candles selected via Ctrl+Shift+drag for metrics comparison.
    pub compare_selected_indices: Vec<usize>,
    /// Pre-built Metrics Compare panel; Some while the floating window is visible.
    pub metrics_compare_panel: Option<MetricsComparePanel>,
    /// depth_snapshot of the rightmost visible candle from the previous frame.
    /// Used by the header strip (1-frame lag, imperceptible at ≥30 fps) so the
    /// header shows candle-aggregated metrics that follow pan movement.
    pub inspect_snapshot: Option<crate::models::MarketDataPoint>,
    /// Active drag selection for drill-down or scanner.
    pub drag_selection: Option<DragSelection>,
    /// VPVR ghost: объём за UTC-день правого края окна (без look-ahead вправо).
    pub vpvr_ghost_enabled: bool,
    /// Общая max-нормировка для основного VPVR и ghost.
    pub vpvr_ghost_shared_scale: bool,
}

/// One metric row in the Metrics Compare Panel.
#[derive(Clone, Debug)]
pub struct MetricCompareRow {
    /// Display name.
    pub label: &'static str,
    /// Section grouping: 0=LIQ, 1=MICRO, 2=TECH, 3=ANOM.
    pub section: u8,
    /// Unit suffix appended to formatted values (e.g. " bps", "M", "%").
    pub suffix: &'static str,
    /// Per-candle values in selection order.
    pub values: Vec<Option<f64>>,
    /// last − first (None if either is absent).
    pub delta: Option<f64>,
    /// Mean of non-None values.
    pub avg: Option<f64>,
    /// True when sign of first→last value flipped (neg→pos or pos→neg).
    pub has_sign_flip: bool,
    /// Relative change: delta / |first| * 100 (None if first ≈ 0).
    pub sign_delta_pct: Option<f64>,
}

/// Pre-computed snapshot used by the floating Metrics Compare Window.
/// Built once on drag-stop; rendered every frame while the window is open.
#[derive(Clone, Debug)]
pub struct MetricsComparePanel {
    pub n_candles: usize,
    /// Raw UTC time strings for each selected candle (used for display).
    pub candle_times: Vec<String>,
    /// Close price for each selected candle.
    pub close_values: Vec<f64>,
    /// Relative price change from first to last close (%).
    pub price_delta_pct: Option<f64>,
    /// Wall-clock span in seconds (including last candle's interval).
    pub span_secs: i64,
    /// All metric rows with at least one non-None value.
    pub rows: Vec<MetricCompareRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DragSelectionType {
    DrillDown,
    Scanner,
    /// Ctrl+Shift+drag — builds a Metrics Compare floating panel.
    MetricsCompare,
}

#[derive(Clone, Debug)]
pub struct DragSelection {
    pub start_idx: usize,
    pub current_idx: usize,
    pub kind: DragSelectionType,
}

impl Default for CandleChartState {
    fn default() -> Self {
        Self {
            visible_count: 100,
            overlay_iceberg_levels: cfg!(feature = "archived_micro_charts"),
            overlay_wall_levels: cfg!(feature = "archived_micro_charts"),
            overlay_session_anchors: false,
            pan_offset_candles: 0,
            pan_accumulator: 0.0,
            right_whitespace_px: 0.0,
            cmd_selected_indices: Vec::new(),
            scanner_selected_indices: Vec::new(),
            compare_selected_indices: Vec::new(),
            metrics_compare_panel: None,
            inspect_snapshot: None,
            drag_selection: None,
            vpvr_ghost_enabled: false,
            vpvr_ghost_shared_scale: false,
        }
    }
}

impl CandleChartState {
    pub fn reset_pan(&mut self) {
        self.pan_offset_candles = 0;
        self.pan_accumulator = 0.0;
        self.right_whitespace_px = 0.0;
    }
}

/// Layout info returned by CandleChart::show for downstream widgets alignment.
pub struct ChartLayout {
    pub clicked_time: Option<String>,
    /// Indices into the original `candles` slice that were rendered.
    pub visible_candles_range: std::ops::Range<usize>,
    pub effective_pitch: f32,
    /// Left edge of the first visible candle column (empty gutter columns lie between the chart rect and this x).
    pub start_x: f32,
    pub effective_candle_width: f32,
    /// New interval requested by timeframe buttons (u32 seconds), if clicked.
    pub requested_interval: Option<u32>,
    /// Range (start_ms, end_ms) for drill-down into a candle or selection of candles.
    pub drill_down_range: Option<(i64, i64)>,
    /// Index in drilldown_stack to jump to when breadcrumb level button clicked.
    pub drill_to_level: Option<usize>,
    /// True when Back button clicked — caller should pop tf_drilldown_stack.
    pub drill_back: bool,
    /// When Some, user released Cmd+Shift with scanner candles selected.
    /// Caller should fetch metrics and suggest scanner conditions.
    pub scanner_example_times_ms: Option<Vec<i64>>,
    /// When Some(ms), chart is near oldest loaded candle and caller should fetch older data
    /// before this timestamp. Value is the oldest candle's timestamp in milliseconds.
    pub fetch_older_before_ms: Option<i64>,
    /// When Some(ms), chart is near newest loaded candle and caller should fetch newer data
    /// after this timestamp. Value is the newest candle's timestamp in milliseconds.
    pub fetch_newer_after_ms: Option<i64>,
    /// Time string of the center-most visible candle; used to update "Now:" in timeline.
    pub current_center_time: Option<String>,
    /// Time of the rightmost (last) visible candle. Drives inspect state in the caller.
    pub last_visible_candle_time: Option<String>,
    /// depth_snapshot of the rightmost visible candle (same candle as last_visible_candle_time).
    /// Returned to caller so downstream panels (Orderbook Depth etc.) can update in sync.
    pub last_visible_candle_snapshot: Option<crate::models::MarketDataPoint>,
    /// Center timestamp (ms) of the current viewport — middle candle of the rendered window.
    /// Used by LodStreamController.update_viewport() after rendering.
    /// Falls back to 0 if the visible range is empty.
    pub viewport_center_ms: i64,
    /// Current visible_count from CandleChartState.
    /// Passed to LodStreamController.update_viewport().
    pub visible_count: usize,
    /// True when chart is panned into history (pan_offset_candles > 0).
    /// Used by downstream panels to suppress live-animation fallback.
    pub is_panned: bool,
    /// Pan/zoom/scroll on the candle area this frame — defer heavy fetches (e.g. trade tape) until idle.
    pub viewport_chart_user_busy: bool,
    /// Прямоугольник шапки Explorer (тикер + метрики + risk) для скриншота.
    pub explorer_header_screenshot_rect: Option<egui::Rect>,
    /// От «CANDLESTICK CHART» до области allocate_painter (свечи + оверлей стакана).
    pub explorer_chart_body_screenshot_rect: Option<egui::Rect>,
    /// Нажата кнопка скриншота шапки в этом кадре.
    pub screenshot_header_requested: bool,
}

/// State for the Shift+drag measurement ruler.
#[derive(Debug, Clone)]
pub struct RulerState {
    pub start_candle_idx: usize,
    pub end_candle_idx: usize,
    pub start_price: f64,
    pub end_price: f64,
}

pub struct CandleChart;

impl CandleChart {
    /// Returns the next finer TF (seconds) to drill into, or None if already at finest.
    pub fn drilldown_tf(current_secs: u32) -> Option<u32> {
        match current_secs {
            s if s >= 3600 => Some(300),
            s if s >= 300 => Some(30),
            s if s >= 30 => Some(5),
            _ => None,
        }
    }

    fn tf_label(secs: u32) -> &'static str {
        match secs {
            1 => "1s",
            5 => "5s",
            30 => "30s",
            60 => "1m",
            300 => "5m",
            900 => "15m",
            3600 => "1h",
            _ => "?",
        }
    }

    const REPLAY_TIMELINE_STRIP_ROW_H: f32 = 15.0;

    /// Две полосы по времени видимых свечей: окно гипотезы и интервал в позиции (ответ POST `/replay/execute`).
    pub fn render_replay_timeline_strips(
        ui: &mut egui::Ui,
        candles: &[Candle],
        segments: &[ReplayPositionSegment],
        effective_pitch: f32,
        start_x: f32,
    ) {
        if segments.is_empty() || candles.is_empty() {
            return;
        }

        let total_h = Self::REPLAY_TIMELINE_STRIP_ROW_H * 2.0 + 8.0;
        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), total_h),
            egui::Sense::hover(),
        );
        let rect = response.rect;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(14, 16, 20));

        let times_ms: Vec<i64> = candles
            .iter()
            .filter_map(|c| parse_time_to_utc(&c.time).map(|t| t.timestamp_millis()))
            .collect();
        if times_ms.is_empty() {
            return;
        }

        let time_to_x = |t_ms: i64| -> f32 {
            if times_ms.len() == 1 {
                return start_x;
            }
            if t_ms <= times_ms[0] {
                return start_x;
            }
            if t_ms >= *times_ms.last().unwrap() {
                return start_x + (times_ms.len() as f32 - 1.0) * effective_pitch;
            }
            let i = times_ms.partition_point(|&tm| tm < t_ms);
            let i = i.saturating_sub(1).min(times_ms.len() - 2);
            let t0 = times_ms[i];
            let t1 = times_ms[i + 1];
            let frac = if t1 > t0 {
                (t_ms - t0) as f32 / (t1 - t0) as f32
            } else {
                0.0
            };
            start_x + (i as f32 + frac) * effective_pitch
        };

        painter.text(
            egui::pos2(rect.left() + 4.0, rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            "Реплей",
            egui::FontId::proportional(9.0),
            egui::Color32::from_rgb(120, 130, 140),
        );

        let row_ctx_top = rect.top() + 12.0;
        let row_pos_top = row_ctx_top + Self::REPLAY_TIMELINE_STRIP_ROW_H + 2.0;
        let bar_h = (Self::REPLAY_TIMELINE_STRIP_ROW_H - 4.0).max(4.0);

        painter.text(
            egui::pos2(rect.left() + 4.0, row_ctx_top - 1.0),
            egui::Align2::LEFT_TOP,
            "Контекст",
            egui::FontId::proportional(8.0),
            egui::Color32::from_rgb(100, 110, 120),
        );
        painter.text(
            egui::pos2(rect.left() + 4.0, row_pos_top - 1.0),
            egui::Align2::LEFT_TOP,
            "Позиция",
            egui::FontId::proportional(8.0),
            egui::Color32::from_rgb(100, 110, 120),
        );

        let label_w = 52.0_f32;
        let bar_left = rect.left() + label_w;

        let mut hovered_tip: Option<String> = None;

        for seg in segments {
            let e_ms = seg.entry_time_ms as i64;
            let x_ms = seg.exit_time_ms as i64;

            // Позиция: entry → exit
            let mut px1 = time_to_x(e_ms);
            let mut px2 = time_to_x(x_ms);
            if px2 < px1 {
                std::mem::swap(&mut px1, &mut px2);
            }
            let min_w = 3.0_f32;
            if (px2 - px1).abs() < min_w {
                let c = (px1 + px2) * 0.5;
                px1 = c - min_w * 0.5;
                px2 = c + min_w * 0.5;
            }
            let pos_y1 = row_pos_top + 1.0;
            let pos_y2 = pos_y1 + bar_h;
            let x1c = px1.max(bar_left).min(rect.right());
            let x2c = px2.max(bar_left).min(rect.right());
            if x2c > x1c {
                let pos_color = if seg.side >= 0 {
                    egui::Color32::from_rgb(40, 140, 90)
                } else {
                    egui::Color32::from_rgb(180, 70, 80)
                };
                let pos_rect =
                    egui::Rect::from_min_max(egui::pos2(x1c, pos_y1), egui::pos2(x2c, pos_y2));
                painter.rect_filled(pos_rect, 2.0, pos_color);
                if let Some(hp) = response.hover_pos() {
                    if pos_rect.contains(hp) {
                        hovered_tip = Some(format!(
                            "Позиция: {} → {} ms · side {}",
                            seg.entry_time_ms, seg.exit_time_ms, seg.side
                        ));
                    }
                }
            }

            // Контекст: context_start → entry
            if let Some(cs) = seg.context_start_ms {
                let c0 = cs as i64;
                if c0 < e_ms {
                    let mut cx1 = time_to_x(c0);
                    let mut cx2 = time_to_x(e_ms);
                    if cx2 < cx1 {
                        std::mem::swap(&mut cx1, &mut cx2);
                    }
                    if (cx2 - cx1).abs() < min_w {
                        let c = (cx1 + cx2) * 0.5;
                        cx1 = c - min_w * 0.5;
                        cx2 = c + min_w * 0.5;
                    }
                    let ctx_y1 = row_ctx_top + 1.0;
                    let ctx_y2 = ctx_y1 + bar_h;
                    let a1 = cx1.max(bar_left).min(rect.right());
                    let a2 = cx2.max(bar_left).min(rect.right());
                    if a2 > a1 {
                        let ctx_color = if seg.side >= 0 {
                            egui::Color32::from_rgba_unmultiplied(50, 120, 85, 110)
                        } else {
                            egui::Color32::from_rgba_unmultiplied(140, 60, 70, 110)
                        };
                        let ctx_rect = egui::Rect::from_min_max(
                            egui::pos2(a1, ctx_y1),
                            egui::pos2(a2, ctx_y2),
                        );
                        painter.rect_filled(ctx_rect, 2.0, ctx_color);
                        if let Some(hp) = response.hover_pos() {
                            if ctx_rect.contains(hp) {
                                hovered_tip = Some(format!(
                                    "Контекст: {} → {} ms (до входа)",
                                    cs, seg.entry_time_ms
                                ));
                            }
                        }
                    }
                }
            }
        }

        if let Some(tip) = hovered_tip {
            response.on_hover_text(tip);
        }
    }

    /// Тикер, цена, время таймлайна и компактные метрики — над заголовком графика и Risk Calculator.
    fn render_explorer_chart_header(
        ui: &mut egui::Ui,
        ticker: &str,
        current_point_time: Option<&str>,
        display_mode: &DisplayTimezone,
        current_mid_price: Option<f64>,
        current_point: Option<&MarketDataPoint>,
        metrics_cache: &crate::quant_metrics::MetricsCache,
        metrics_baseline: Option<&crate::client::backend::MetricsBaselineResponse>,
    ) {
        // Prefer inspect_snapshot's time and price when panning (1-frame lag),
        // fall back to live timeline cursor values.
        let display_time = current_point
            .and_then(|p| p.time.as_deref())
            .or(current_point_time);
        let display_mid = current_point
            .and_then(|p| p.mid_price)
            .or(current_mid_price);

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(ticker)
                    .color(egui::Color32::from_rgb(200, 210, 220))
                    .strong()
                    .size(14.0),
            );
            if let Some(mid) = display_mid {
                ui.label(
                    egui::RichText::new(format!(" | {} RUB", format_price(mid)))
                        .color(egui::Color32::from_rgb(220, 225, 235))
                        .size(13.0),
                );
            }
            if let Some(time) = display_time {
                ui.label(
                    egui::RichText::new(format!(" | {}", format_display_time(time, display_mode)))
                        .color(egui::Color32::from_rgb(150, 160, 170))
                        .size(12.0),
                );
            }
        });
        ui.add_space(2.0);
        // Фиксированная «карман» под LIQ/MICRO/TECH/ANOM: при переносах строк лишнее
        // уходит во внутренний вертикальный скролл — высота области графика не меняется.
        const EXPLORER_METRICS_STRIP_VIEWPORT_H: f32 = 132.0;
        egui::ScrollArea::vertical()
            .id_salt("explorer_chart_header_metrics")
            .max_height(EXPLORER_METRICS_STRIP_VIEWPORT_H)
            .min_scrolled_height(EXPLORER_METRICS_STRIP_VIEWPORT_H)
            .auto_shrink([true, false])
            .show(ui, |ui| {
                render_market_metrics(
                    ui,
                    current_point,
                    Some(metrics_cache),
                    &MetricsRenderMode::HeaderStrip,
                    None,
                    metrics_baseline,
                );
            });
        ui.add_space(4.0);
    }

    /// Строка над Risk Calculator: только тикер + метрики (узкая колонка), кнопка скриншота справа вне области захвата.
    fn render_explorer_header_row_with_screenshot_button(
        ui: &mut egui::Ui,
        ticker: &str,
        current_point_time: Option<&str>,
        display_mode: &DisplayTimezone,
        current_mid_price: Option<f64>,
        current_point: Option<&MarketDataPoint>,
        metrics_cache: &crate::quant_metrics::MetricsCache,
        metrics_baseline: Option<&crate::client::backend::MetricsBaselineResponse>,
        screenshot_header_click_cell: &std::cell::Cell<bool>,
        explorer_header_rect_cell: &std::cell::Cell<Option<egui::Rect>>,
    ) {
        // Макс. ширина полосы LIQ/MICRO/ANOM (points): скрин не на всю панель (~960px при 2x).
        const HEADER_STRIP_MAX_WIDTH: f32 = 480.0;
        const ICON_BTN: f32 = 28.0;
        const GAP: f32 = 6.0;

        ui.horizontal(|ui| {
            let metrics_col = ui.vertical(|ui| {
                ui.set_max_width(HEADER_STRIP_MAX_WIDTH);
                Self::render_explorer_chart_header(
                    ui,
                    ticker,
                    current_point_time,
                    display_mode,
                    current_mid_price,
                    current_point,
                    metrics_cache,
                    metrics_baseline,
                );
            });
            explorer_header_rect_cell.set(Some(metrics_col.response.rect));

            let fill = (ui.available_width() - ICON_BTN - GAP).max(0.0);
            if fill > 0.0 {
                ui.add_space(fill);
            }
            if crate::ui::icon_button(
                ui,
                crate::ui::icon_button::CAMERA,
                "Скопировать шапку (тикер, метрики) в буфер",
            )
            .clicked()
            {
                screenshot_header_click_cell.set(true);
            }
        });
    }

    pub fn show(
        ui: &mut egui::Ui,
        candles: &[Candle],
        timeline_playing: bool,
        current_point_time: Option<&str>,
        _current_data_index: usize,
        _total_data_points: usize,
        ticker: Option<&str>,
        // Instrument min price step; None => `default_min_price_step_for_ticker_class`.
        #[cfg_attr(not(feature = "archived_micro_charts"), allow(unused_variables))]
        min_price_increment: Option<f64>,
        orderbook: Option<&OrderBookLevels>,
        // Линия этой цены на оверлее стакана у графика (наведение/клик по ленте).
        tape_trade_price_line: Option<f64>,
        metrics_cache: &crate::quant_metrics::MetricsCache,
        display_mode: &DisplayTimezone,
        chart_loading: bool,
        current_mid_price: Option<f64>,
        current_point: Option<&MarketDataPoint>,
        ruler_state: &mut Option<RulerState>,
        candle_interval_secs: u32,
        drilldown_stack: &[DrillDownEntry],
        partial_candle: Option<&Candle>,
        older_loading: bool,
        no_more_older: bool,
        newer_loading: bool,
        no_more_newer: bool,
        // Explorer: кнопки реплея; второй аргумент — видимое окно свечей (pan/zoom); диапазон POST — первая/последняя свеча, UTC `YYYY-MM-DD HH:MM:SS`.
        replay_explorer_bar: Option<&mut dyn FnMut(&mut egui::Ui, &[Candle])>,
        // Архивный baseline для z-score в полоске метрик (совпадает с бакетом свечи).
        metrics_baseline: Option<&crate::client::backend::MetricsBaselineResponse>,
    ) -> ChartLayout {
        if candles.is_empty() {
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(18, 20, 24))
                .inner_margin(12.0)
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        if let Some(tk) = ticker {
                            Self::render_explorer_chart_header(
                                ui,
                                tk,
                                current_point_time,
                                display_mode,
                                current_mid_price,
                                current_point,
                                metrics_cache,
                                metrics_baseline,
                            );
                            Self::show_risk_calculator(
                                ui,
                                ticker,
                                metrics_cache,
                                current_mid_price,
                                orderbook,
                            );
                            ui.add_space(8.0);
                        }
                        if let Some(f) = replay_explorer_bar {
                            f(ui, &[]);
                        }
                        ui.centered_and_justified(|ui| {
                            if chart_loading {
                                ui.label(
                                    egui::RichText::new("Loading…")
                                        .color(egui::Color32::from_rgb(255, 180, 80))
                                        .size(16.0),
                                );
                            } else {
                                ui.label(
                                    egui::RichText::new("No candle data")
                                        .color(egui::Color32::from_rgb(100, 110, 120)),
                                );
                            }
                        });
                    });
                });
            return ChartLayout {
                clicked_time: None,
                visible_candles_range: 0..0,
                effective_pitch: 10.0,
                start_x: 0.0,
                effective_candle_width: 8.0,
                requested_interval: None,
                drill_down_range: None,
                drill_to_level: None,
                drill_back: false,
                scanner_example_times_ms: None,
                fetch_older_before_ms: None,
                fetch_newer_after_ms: None,
                current_center_time: None,
                last_visible_candle_time: None,
                last_visible_candle_snapshot: None,
                viewport_center_ms: 0,
                visible_count: 0,
                is_panned: false,
                viewport_chart_user_busy: false,
                explorer_header_screenshot_rect: None,
                explorer_chart_body_screenshot_rect: None,
                screenshot_header_requested: false,
            };
        }

        let mut clicked_time: Option<String> = None;

        // Stable state_id by ticker only (no parent hierarchy) so 50/100/200 persist after load/layout change
        let state_id = egui::Id::new(("candle_chart_state", ticker.unwrap_or("")));
        let mut state = ui
            .ctx()
            .data(|d| d.get_temp::<CandleChartState>(state_id).unwrap_or_default());

        let requested_interval_cell: std::cell::Cell<Option<u32>> = std::cell::Cell::new(None);
        let drill_back_cell: std::cell::Cell<bool> = std::cell::Cell::new(false);
        let drill_down_range_cell: std::cell::RefCell<Option<(i64, i64)>> =
            std::cell::RefCell::new(None);
        let drill_to_level_cell: std::cell::Cell<Option<usize>> = std::cell::Cell::new(None);
        let fetch_older_cell: std::cell::Cell<Option<i64>> = std::cell::Cell::new(None);
        let fetch_newer_cell: std::cell::Cell<Option<i64>> = std::cell::Cell::new(None);
        let scanner_example_times_ms_cell: std::cell::RefCell<Option<Vec<i64>>> =
            std::cell::RefCell::new(None);

        // Pan offset defines the "anchor" of what we're viewing.
        // pan_offset_candles=0 → show newest candles (end of array).
        // pan_offset_candles=N → shift window N candles into the past.
        // Pan is independent of timeline position.
        let total = candles.len();
        let max_offset = total.saturating_sub(state.visible_count);
        // Clamp stored offset in case candles array shrank (e.g. interval change)
        if state.pan_offset_candles as usize > max_offset {
            state.pan_offset_candles = max_offset as i32;
        }
        let window_end = total.saturating_sub(state.pan_offset_candles as usize);
        let window_start = window_end.saturating_sub(state.visible_count);
        let visible_candles = &candles[window_start..window_end];

        const PREFETCH_THRESHOLD: usize = 30;

        // Index of the "current" candle within visible window (for playback highlight)
        let current_candle_idx_in_window: Option<usize> = if timeline_playing {
            current_point_time
                .and_then(parse_time_to_utc)
                .and_then(|t| find_candle_at_time(candles, t))
                .and_then(|global_idx| {
                    if global_idx >= window_start && global_idx < window_end {
                        Some(global_idx - window_start)
                    } else {
                        visible_candles.len().checked_sub(1)
                    }
                })
                .or_else(|| visible_candles.len().checked_sub(1))
        } else {
            None
        };

        // Empty window at playback start — show minimal UI with controls
        if visible_candles.is_empty() {
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(18, 20, 24))
                .inner_margin(12.0)
                .show(ui, |ui| {
                    if let Some(tk) = ticker {
                        Self::render_explorer_chart_header(
                            ui,
                            tk,
                            current_point_time,
                            display_mode,
                            current_mid_price,
                            state.inspect_snapshot.as_ref().or(current_point),
                            metrics_cache,
                            metrics_baseline,
                        );
                        Self::show_risk_calculator(
                            ui,
                            ticker,
                            metrics_cache,
                            current_mid_price,
                            orderbook,
                        );
                        ui.add_space(4.0);
                    }

                    ui.horizontal(|ui| {
                        ui.heading(
                            egui::RichText::new("CANDLESTICK CHART")
                                .color(egui::Color32::from_rgb(255, 140, 0)),
                        );
                        ui.label(
                            egui::RichText::new("Press Play to see candles build progressively")
                                .color(egui::Color32::from_rgb(150, 160, 170)),
                        );
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("Visible: {}", state.visible_count))
                                    .color(egui::Color32::GRAY)
                                    .size(11.0),
                            );
                        });
                    });
                    if let Some(f) = replay_explorer_bar {
                        f(ui, &[]);
                    }
                });
            let state_visible_count = state.visible_count;
            let state_is_panned = state.pan_offset_candles != 0;
            ui.ctx().data_mut(|d| d.insert_temp(state_id, state));
            return ChartLayout {
                clicked_time: None,
                visible_candles_range: 0..0,
                effective_pitch: 10.0,
                start_x: 0.0,
                effective_candle_width: 8.0,
                requested_interval: None,
                drill_down_range: None,
                drill_to_level: None,
                drill_back: false,
                scanner_example_times_ms: None,
                fetch_older_before_ms: None,
                fetch_newer_after_ms: None,
                current_center_time: None,
                last_visible_candle_time: None,
                last_visible_candle_snapshot: None,
                viewport_center_ms: 0,
                visible_count: state_visible_count,
                is_panned: state_is_panned,
                viewport_chart_user_busy: false,
                explorer_header_screenshot_rect: None,
                explorer_chart_body_screenshot_rect: None,
                screenshot_header_requested: false,
            };
        }

        // Layout info to pass to downstream panels (MicrostructurePanels alignment)
        let viewport_chart_user_busy_cell = std::cell::Cell::new(false);
        let layout_cell = std::cell::Cell::new(ChartLayout {
            clicked_time: None,
            visible_candles_range: 0..0,
            effective_pitch: CANDLE_PITCH,
            start_x: 0.0,
            effective_candle_width: CANDLE_WIDTH,
            requested_interval: None,
            drill_down_range: None,
            drill_to_level: None,
            drill_back: false,
            scanner_example_times_ms: None,
            fetch_older_before_ms: None,
            fetch_newer_after_ms: None,
            current_center_time: None,
            last_visible_candle_time: None,
            last_visible_candle_snapshot: None,
            viewport_center_ms: 0,
            visible_count: state.visible_count,
            is_panned: state.pan_offset_candles != 0,
            viewport_chart_user_busy: false,
            explorer_header_screenshot_rect: None,
            explorer_chart_body_screenshot_rect: None,
            screenshot_header_requested: false,
        });
        let explorer_header_rect_cell = std::cell::Cell::new(None::<egui::Rect>);
        let explorer_chart_body_rect_cell = std::cell::Cell::new(None::<egui::Rect>);
        let screenshot_header_click_cell = std::cell::Cell::new(false);
        egui::Frame::none()
            .fill(egui::Color32::from_rgb(18, 20, 24))
            .inner_margin(12.0)
            .show(ui, |ui| {
                // Continuous repaint during playback for candle animation
                if timeline_playing {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
                }
                if let Some(tk) = ticker {
                    Self::render_explorer_header_row_with_screenshot_button(
                        ui,
                        tk,
                        current_point_time,
                        display_mode,
                        current_mid_price,
                        state.inspect_snapshot.as_ref().or(current_point),
                        metrics_cache,
                        metrics_baseline,
                        &screenshot_header_click_cell,
                        &explorer_header_rect_cell,
                    );
                    Self::show_risk_calculator(ui, ticker, metrics_cache, current_mid_price, orderbook);
                }

                let chart_body_block = ui.scope(|ui| {
                ui.horizontal(|ui| {
                    ui.heading(egui::RichText::new("CANDLESTICK CHART")
                        .color(egui::Color32::from_rgb(255, 140, 0)));

                    ui.label(egui::RichText::new(format!("Showing {} of {} candles", visible_candles.len(), candles.len()))
                        .color(egui::Color32::from_rgb(150, 160, 170))
                        .size(11.0));

                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("Visible: {}", state.visible_count))
                                .color(egui::Color32::GRAY)
                                .size(11.0)
                        );
                    });
                });
                
                // --- DRILLDOWN BREADCRUMB ---
                if !drilldown_stack.is_empty() {
                    ui.horizontal(|ui| {
                        if ui.button(egui::RichText::new("← Back")
                            .color(egui::Color32::from_rgb(200, 200, 200))
                            .size(11.0)).clicked()
                        {
                            drill_back_cell.set(true);
                        }
                        for (i, entry) in drilldown_stack.iter().enumerate() {
                            if ui.button(egui::RichText::new(Self::tf_label(entry.interval_secs))
                                .color(egui::Color32::from_rgb(180, 180, 220))
                                .size(11.0)).clicked()
                            {
                                drill_to_level_cell.set(Some(i));
                            }
                            ui.label(egui::RichText::new(">")
                                .color(egui::Color32::DARK_GRAY).size(10.0));
                        }
                        ui.label(egui::RichText::new(Self::tf_label(candle_interval_secs))
                            .color(egui::Color32::from_rgb(255, 140, 0)).size(11.0));
                    });
                }

                // --- TIMEFRAME BUTTONS ---
                const TIMEFRAMES: &[(u32, &str)] = &[
                    (1, "1s"), (5, "5s"), (30, "30s"),
                    (60, "1m"), (300, "5m"), (900, "15m"), (3600, "1h"),
                ];
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("TF:").color(egui::Color32::GRAY).size(11.0));
                    for &(secs, label) in TIMEFRAMES {
                        let active = secs == candle_interval_secs;
                        let btn = egui::Button::new(
                            egui::RichText::new(label)
                                .size(11.0)
                                .color(if active { egui::Color32::BLACK } else { egui::Color32::WHITE })
                        )
                        .fill(if active {
                            egui::Color32::from_rgb(255, 140, 0)
                        } else {
                            egui::Color32::from_rgb(40, 44, 52)
                        });
                        if ui.add(btn).clicked() {
                            requested_interval_cell.set(Some(secs));
                        }
                    }
                    // Jump to the latest candle (right edge), not WebSocket live mode.
                    if state.pan_offset_candles > 0 {
                        ui.add_space(8.0);
                        let live_resp = ui
                            .button(
                                egui::RichText::new("⟳ Сейчас")
                                    .color(egui::Color32::from_rgb(255, 140, 0))
                                    .size(11.0),
                            )
                            .on_hover_text("Вернуться к актуальному краю графика");
                        if live_resp.clicked() {
                            state.pan_offset_candles = 0;
                            state.right_whitespace_px = 0.0;
                            ui.ctx().data_mut(|d| d.insert_temp(state_id, state.clone()));
                        }
                    }
                    if let Some(f) = replay_explorer_bar {
                        f(ui, visible_candles);
                    }
                });

                #[cfg(feature = "archived_micro_charts")]
                {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Микро:")
                                .color(egui::Color32::GRAY)
                                .size(11.0),
                        );
                        ui.checkbox(&mut state.overlay_iceberg_levels, "🧊 Ice");
                        ui.checkbox(&mut state.overlay_wall_levels, "■ Wall");
                        ui.add_enabled_ui(false, |ui| {
                            ui.checkbox(&mut state.overlay_session_anchors, "⚓ Якоря")
                                .on_hover_text(
                                    "Сессионные якоря (VWAP, H/L/C прошлого дня, гэп): календарь MOEX в API, фаза 7.",
                                );
                        });
                    });

                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("VPVR:")
                                .color(egui::Color32::GRAY)
                                .size(11.0),
                        );
                        let ghost_cb = ui.checkbox(&mut state.vpvr_ghost_enabled, "Ghost дня (UTC)");
                        ghost_cb.on_hover_text(
                            "Объём за календарный UTC-день правого края окна, только бары до правого края (без look-ahead). Контекст, не сигнал направления.",
                        );
                        if state.vpvr_ghost_enabled {
                            let shared_cb =
                                ui.checkbox(&mut state.vpvr_ghost_shared_scale, "Общая max-шкала");
                            shared_cb.on_hover_text(
                                "Одинаковая нормировка ширины для основного профиля и ghost; иначе ghost масштабируется на свой максимум.",
                            );
                        }
                    });
                }

                ui.add_space(8.0);

                // Запас под контент под телом графика в колонке Explorer (полосы, кнопка, таймлайн).
                #[cfg(feature = "archived_micro_charts")]
                const PANELS_BELOW_RESERVE: f32 = 322.0;
                #[cfg(not(feature = "archived_micro_charts"))]
                const PANELS_BELOW_RESERVE: f32 = 228.0;
                const CHART_HEIGHT_MIN: f32 = 500.0;
                // Без верхнего clamp: иначе на высоких окнах под таймлайном остаётся пустая полоса.
                let chart_height = (ui.available_height() - PANELS_BELOW_RESERVE).max(CHART_HEIGHT_MIN);
                let (response, painter) = ui.allocate_painter(
                    egui::vec2(ui.available_width(), chart_height),
                    egui::Sense::click_and_drag()
                );
                let response = response.on_hover_text("← → — сдвиг на одну свечу");
                let rect = response.rect;
                const CLICK_THRESHOLD: f32 = 3.0;

                // Detect pure click (not drag/scroll)
                let cmd_held = ui.input(|i| i.modifiers.command);
                let shift_held_for_cmd = ui.input(|i| i.modifiers.shift && i.modifiers.command);
                // Cmd released with pending drill-down selection
                let cmd_just_released = ui.input(|i| !i.modifiers.command)
                    && !state.cmd_selected_indices.is_empty();
                // Cmd released with pending scanner selection
                let scanner_just_released = ui.input(|i| !i.modifiers.command)
                    && !state.scanner_selected_indices.is_empty();

                // Read all input once — zoom and pan share the same input frame
                let (pinch, wheel_y, scroll_x) = ui.ctx().input(|i| {
                    (i.zoom_delta(), i.smooth_scroll_delta.y, i.smooth_scroll_delta.x)
                });
                // Horizontal swipe wins if scroll_x component dominates even slightly.
                // Using 0.5 instead of 2.0 so trackpad diagonal drift doesn't suppress pan.
                let mostly_horizontal = scroll_x.abs() > wheel_y.abs() * 0.5;

                // --- ZOOM: mouse wheel (vertical) + trackpad pinch ---
                if response.hovered() && !mostly_horizontal {
                    let zoom_changed = if (pinch - 1.0).abs() > 0.001 {
                        let factor = 1.0 / pinch;
                        let new_count = ((state.visible_count as f32 * factor) as usize).clamp(10, 500);
                        if new_count != state.visible_count { state.visible_count = new_count; true } else { false }
                    } else if wheel_y.abs() > 0.5 {
                        let log_count = (state.visible_count as f32).ln();
                        let new_log = (log_count - wheel_y * 0.008).clamp((10f32).ln(), (500f32).ln());
                        let new_count = new_log.exp().round() as usize;
                        if new_count != state.visible_count { state.visible_count = new_count; true } else { false }
                    } else { false };
                    if zoom_changed {
                        viewport_chart_user_busy_cell.set(true);
                        ui.ctx().data_mut(|d| d.insert_temp(state_id, state.clone()));
                        ui.ctx().request_repaint();
                    } else if response.hovered()
                        && ((pinch - 1.0).abs() > 0.001 || wheel_y.abs() > 0.5)
                    {
                        viewport_chart_user_busy_cell.set(true);
                    }
                }

                // No viewport culling needed - visible_candles already windowed by state.visible_count
                let culled_candles = visible_candles;
                let price_range = Self::merge_partial_into_price_range(
                    Self::get_price_range(visible_candles),
                    partial_candle,
                );
                // RangeInclusive хранит границы как заданы: при start>end clamp паникует — нормализуем парой float.
                let price_range = Self::sanitize_price_bounds(*price_range.start(), *price_range.end());
                let price_min = *price_range.start();
                let price_max = *price_range.end();
                let price_span = price_max - price_min;
                
                // Transform price to screen Y
                let price_to_y = |price: f32| -> f32 {
                    if price_span > 0.0 {
                        rect.top() + (price_max - price) / price_span * rect.height()
                    } else {
                        rect.center().y
                    }
                };

                // Clamp wick to visible range (same as body outlier cap) so huge shadows don't compress the chart
                let clamp_price = |p: f32| Self::clamp_price_to_bounds(p, price_min, price_max);

                // Pitch always fits candles to available width (TradingView-style).
                // Reserve 15% on the right so the last candle is not flush against the edge.
                // Reserve LEFT_GUTTER_CANDLE_SLOTS columns on the left (same pitch) so the oldest
                // visible bar is not flush against the left edge (drill-down / pan to start).
                let mut hovered_candle: Option<&Candle> = None;
                let mut hovered_candle_global_idx: Option<usize> = None;
                let chart_width = rect.width() * 0.85;
                let max_right_ws = chart_width * RIGHT_WHITESPACE_MAX_FRAC;
                state.right_whitespace_px = state.right_whitespace_px.min(max_right_ws);
                let (grid_pitch, start_x_base) =
                    main_candle_grid_geometry(chart_width, rect.left(), culled_candles.len());
                let (effective_pitch, effective_candle_width) = if !culled_candles.is_empty() {
                    let cw = (grid_pitch * 0.7).max(1.0);
                    (grid_pitch, cw)
                } else {
                    (CANDLE_PITCH, CANDLE_WIDTH)
                };
                let start_x = start_x_base - state.right_whitespace_px;

                // --- PAN: two-finger horizontal swipe (pixel-based) ---
                // macOS Natural Scrolling: scroll_x > 0 = fingers move right = view moves right
                //   = show OLDER data = increase pan_offset_candles (positive direction)
                // scroll_x < 0 = fingers move left = show NEWER data = decrease offset
                let mut pan_moved_older = false;
                let mut pan_moved_newer = false;
                if response.hovered() && mostly_horizontal && scroll_x.abs() > 0.1 {
                    viewport_chart_user_busy_cell.set(true);
                    state.pan_accumulator += scroll_x;
                    let acc = state.pan_accumulator;
                    let (rem, toward_older, toward_newer) = Self::consume_horizontal_pan_delta(
                        &mut state,
                        acc,
                        effective_pitch,
                        max_offset as i32,
                        max_right_ws,
                    );
                    state.pan_accumulator = rem;
                    pan_moved_older |= toward_older;
                    pan_moved_newer |= toward_newer;
                    ui.ctx().data_mut(|d| d.insert_temp(state_id, state.clone()));
                    ui.ctx().request_repaint();
                }

                // Update layout info for downstream widgets (MicrostructurePanels)
                let vis_range = window_start..window_end;
                let current_center_time = {
                    let n = vis_range.len();
                    if n == 0 {
                        None
                    } else {
                        let center_idx = vis_range.start
                            + (n / 2).min(n.saturating_sub(1));
                        candles.get(center_idx).map(|c| c.time.clone())
                    }
                };
                // Last visible candle: use partial candle at live edge (pan_offset == 0),
                // otherwise the last culled candle.
                let last_visible_candle_time = if state.pan_offset_candles == 0 {
                    partial_candle
                        .map(|p| p.time.clone())
                        .or_else(|| culled_candles.last().map(|c| c.time.clone()))
                } else {
                    culled_candles.last().map(|c| c.time.clone())
                };
                // Update inspect_snapshot for the header strip (used next frame, 1-frame lag).
                let last_visible_snapshot = if state.pan_offset_candles == 0 {
                    partial_candle
                        .and_then(|p| p.depth_snapshot.clone())
                        .or_else(|| culled_candles.last().and_then(|c| c.depth_snapshot.clone()))
                } else {
                    culled_candles.last().and_then(|c| c.depth_snapshot.clone())
                };
                // Always sync (including None) so a candle without embedded L2 does not keep a stale book.
                state.inspect_snapshot = last_visible_snapshot;
                layout_cell.set(ChartLayout {
                    clicked_time: None,
                    visible_candles_range: vis_range,
                    effective_pitch,
                    start_x,
                    effective_candle_width,
                    requested_interval: None,
                    drill_down_range: None,
                    drill_to_level: None,
                    drill_back: false,
                    scanner_example_times_ms: None,
                    fetch_older_before_ms: None,
                    fetch_newer_after_ms: None,
                    current_center_time,
                    last_visible_candle_time,
                    last_visible_candle_snapshot: state.inspect_snapshot.clone(),
                    viewport_center_ms: 0,
                    visible_count: state.visible_count,
                    is_panned: state.pan_offset_candles != 0,
                    viewport_chart_user_busy: viewport_chart_user_busy_cell.get(),
                    explorer_header_screenshot_rect: explorer_header_rect_cell.get(),
                    explorer_chart_body_screenshot_rect: None,
                    screenshot_header_requested: screenshot_header_click_cell.get(),
                });

                // Draw gap bands first (between candles where time delta > QUOTE_GAP_THRESHOLD_SECS)
                for idx in 1..culled_candles.len() {
                    let prev = &culled_candles[idx - 1];
                    let curr = &culled_candles[idx];
                    let t_prev = parse_time_to_utc(&prev.time).map(|t| t.timestamp()).unwrap_or(0);
                    let t_curr = parse_time_to_utc(&curr.time).map(|t| t.timestamp()).unwrap_or(0);
                    if t_curr - t_prev > QUOTE_GAP_THRESHOLD_SECS {
                        let band_left = start_x + (idx as f32 * effective_pitch) - GAP_BAND_WIDTH * 0.5;
                        let band_rect = egui::Rect::from_min_max(
                            egui::pos2(band_left, rect.top()),
                            egui::pos2(band_left + GAP_BAND_WIDTH, rect.bottom()),
                        );
                        painter.rect_filled(
                            band_rect,
                            0.0,
                            egui::Color32::from_rgba_unmultiplied(80, 80, 90, 180),
                        );
                        painter.text(
                            band_rect.center_top() + egui::vec2(0.0, 4.0),
                            egui::Align2::CENTER_TOP,
                            "Разрыв данных",
                            egui::FontId::proportional(9.0),
                            egui::Color32::from_rgb(140, 140, 150),
                        );
                    }
                }

                // --- WHALE SHADOW PERSISTENT LEVELS (archived_micro_charts) ---
                #[cfg(feature = "archived_micro_charts")]
                for shadow in &metrics_cache.shadow_tracker.active_shadows {
                    let y_raw = price_to_y(shadow.price as f32);

                    // If shadow price is out of visible range: draw edge marker instead of skipping
                    let out_of_range = y_raw < rect.top() || y_raw > rect.bottom();
                    let y = Self::clamp_y_in_chart_rect(y_raw, &rect);

                    // Find line start: compare by parsed timestamp to handle format mismatch
                    let shadow_ms = parse_time_to_utc(&shadow.start_time)
                        .map(|t| t.timestamp_millis());
                    let line_start_x = culled_candles.iter().enumerate()
                        .find(|(_, c)| {
                            shadow_ms.is_some()
                                && parse_time_to_utc(&c.time).map(|t| t.timestamp_millis()) == shadow_ms
                        })
                        .map(|(i, _)| start_x + (i as f32 * effective_pitch) + effective_candle_width / 2.0)
                        .unwrap_or(rect.left());

                    let alpha = if shadow.converted { 150u8 } else { 255u8 };
                    let color = if shadow.side == 1 {
                        egui::Color32::from_rgba_unmultiplied(0, 220, 120, alpha)
                    } else {
                        egui::Color32::from_rgba_unmultiplied(220, 80, 80, alpha)
                    };

                    let kind_prefix = match shadow.level_kind {
                        crate::quant_metrics::MicroLevelKind::Iceberg => "🧊 ",
                        crate::quant_metrics::MicroLevelKind::Wall => "■ ",
                    };
                    let stable_suffix = if shadow.is_stable() {
                        " · устойч."
                    } else {
                        ""
                    };

                    if out_of_range {
                        // Small triangle at chart edge pointing in the direction of the shadow
                        let edge_x = rect.right() - 65.0;
                        let dir = if y_raw < rect.top() { -1.0f32 } else { 1.0f32 };
                        painter.add(egui::Shape::convex_polygon(
                            vec![
                                egui::pos2(edge_x - 5.0, y),
                                egui::pos2(edge_x + 5.0, y),
                                egui::pos2(edge_x, y + dir * 6.0),
                            ],
                            color,
                            egui::Stroke::NONE,
                        ));
                        let label = if shadow.side == 1 { "⚓ BUY" } else { "⚓ SELL" };
                        painter.text(
                            egui::pos2(edge_x + 8.0, y),
                            egui::Align2::LEFT_CENTER,
                            format!("{}{} {:.2}{}", kind_prefix, label, shadow.price, stable_suffix),
                            egui::FontId::proportional(8.0),
                            color,
                        );
                        continue;
                    }

                    if shadow.converted {
                        let stroke = egui::Stroke::new(1.0, color);
                        let dash = 6.0_f32;
                        let gap = 4.0_f32;
                        let step = dash + gap;
                        let mut x = line_start_x;
                        while x < rect.right() {
                            let end_x = (x + dash).min(rect.right());
                            painter.line_segment([egui::pos2(x, y), egui::pos2(end_x, y)], stroke);
                            x += step;
                        }
                    } else {
                        painter.line_segment(
                            [egui::pos2(line_start_x, y), egui::pos2(rect.right(), y)],
                            egui::Stroke::new(1.5, color)
                        );
                    }

                    let label = if shadow.converted {
                        if shadow.side == 1 {
                            format!("{}↺ BUY SHADOW{}", kind_prefix, stable_suffix)
                        } else {
                            format!("{}↺ SELL SHADOW{}", kind_prefix, stable_suffix)
                        }
                    } else {
                        if shadow.side == 1 {
                            format!("{}⚓ BUY SHADOW{}", kind_prefix, stable_suffix)
                        } else {
                            format!("{}⚓ SELL SHADOW{}", kind_prefix, stable_suffix)
                        }
                    };

                    painter.text(
                        egui::pos2(rect.right() - 60.0, y - 2.0),
                        egui::Align2::RIGHT_BOTTOM,
                        label,
                        egui::FontId::proportional(9.0),
                        color
                    );
                }

                let flow_causal_max = causal_max_abs_flow_deltas(culled_candles);

                for (idx, candle) in culled_candles.iter().enumerate() {
                    let x = start_x + (idx as f32 * effective_pitch);
                    
                    // Additional culling check
                    if x + effective_candle_width < rect.left() || x > rect.right() {
                        continue;
                    }
                    
                    // Price coordinates: clamp wick high/low to visible range so anomalous shadows don't compress the chart
                    let high_p = clamp_price(candle.high as f32);
                    let low_p = clamp_price(candle.low as f32);
                    let high_y = price_to_y(high_p);
                    let low_y = price_to_y(low_p);
                    let open_y = price_to_y(candle.open as f32);
                    let close_y = price_to_y(candle.close as f32);
                    
                    let body_top_y = open_y.min(close_y);
                    let body_bottom_y = open_y.max(close_y);
                    
                    // Detect hover
                    let is_hovered = if let Some(pointer_pos) = response.hover_pos() {
                        let candle_rect = egui::Rect::from_min_max(
                            egui::pos2(x, high_y),
                            egui::pos2(x + effective_candle_width, low_y)
                        );
                        if candle_rect.expand(CLICK_THRESHOLD).contains(pointer_pos) {
                            hovered_candle = Some(candle);
                            hovered_candle_global_idx = Some(window_start + idx);
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    
                    // Colors: TradingView style
                    let is_bullish = candle.close >= candle.open;
                    let is_doji = (candle.close - candle.open).abs() < 0.0001; // threshold for doji
                    
                    let color = if is_doji {
                        egui::Color32::from_rgb(128, 128, 128)  // Gray for doji
                    } else if is_bullish {
                        egui::Color32::from_rgb(34, 139, 34)    // Green (ForestGreen)
                    } else {
                        egui::Color32::from_rgb(220, 20, 60)    // Red (Crimson)
                    };

                    // Draw wick (centered, 1px width)
                    let wick_x = x + effective_candle_width / 2.0;
                    painter.line_segment(
                        [egui::pos2(wick_x, high_y), egui::pos2(wick_x, low_y)],
                        egui::Stroke::new(WICK_WIDTH, color)
                    );

                    {
                        let max_flow = flow_causal_max.get(idx).copied().unwrap_or(f64::MIN_POSITIVE);
                        Self::paint_candle_flow_wick_gradient(
                            &painter,
                            wick_x,
                            high_y,
                            low_y,
                            close_y,
                            candle.buy_vol_sum,
                            candle.sell_vol_sum,
                            max_flow,
                        );
                    }

                    // Draw body (width from effective_candle_width)
                    let body_rect = egui::Rect::from_min_max(
                        egui::pos2(x, body_top_y),
                        egui::pos2(x + effective_candle_width, body_bottom_y)
                    );
                    
                    // Doji: draw as horizontal line if body too thin
                    if body_rect.height() < 1.0 {
                        painter.line_segment(
                            [egui::pos2(x, body_top_y), egui::pos2(x + effective_candle_width, body_top_y)],
                            egui::Stroke::new(1.0, color)
                        );
                    } else {
                        painter.rect_filled(body_rect, 0.0, color);
                    }

                    {
                        if let Some(ref snap) = candle.depth_snapshot {
                            if let Some(ps) = snap.pressure_score.or(snap.imbalance_top1) {
                                if ps.abs() > 0.05 {
                                    let alpha = ((ps.abs() * 100.0).clamp(20.0, 90.0)) as u8;
                                    let overlay_color = if ps > 0.0 {
                                        egui::Color32::from_rgba_unmultiplied(0, 200, 100, alpha)
                                    } else {
                                        egui::Color32::from_rgba_unmultiplied(220, 60, 60, alpha)
                                    };
                                    painter.rect_filled(body_rect, 0.0, overlay_color);
                                }
                            }
                        }

                        if candle.avg_spread_bps > 0.0 {
                            let strip_color = if candle.avg_spread_bps <= 2.0 {
                                egui::Color32::from_rgba_unmultiplied(0, 200, 100, 160)
                            } else if candle.avg_spread_bps <= 5.0 {
                                egui::Color32::from_rgba_unmultiplied(255, 165, 0, 160)
                            } else {
                                egui::Color32::from_rgba_unmultiplied(220, 60, 60, 160)
                            };
                            let strip_rect = egui::Rect::from_min_max(
                                egui::pos2(x + effective_candle_width - 2.0, high_y),
                                egui::pos2(x + effective_candle_width, low_y),
                            );
                            painter.rect_filled(strip_rect, 0.0, strip_color);
                        }

                        let max_flow = flow_causal_max.get(idx).copied().unwrap_or(f64::MIN_POSITIVE);
                        Self::paint_candle_flow_delta_bar(
                            &painter,
                            x,
                            effective_candle_width,
                            wick_x,
                            close_y,
                            candle.buy_vol_sum,
                            candle.sell_vol_sum,
                            max_flow,
                        );
                    }

                    // Highlight if hovered
                    if is_hovered {
                        painter.rect_stroke(
                            body_rect.expand(2.0),
                            2.0,
                            egui::Stroke::new(2.0, egui::Color32::from_rgb(255, 140, 0))
                        );
                    }

                    // Highlight Cmd selected candles (drill-down mode) — orange
                    if state.cmd_selected_indices.contains(&(window_start + idx)) {
                        painter.rect_stroke(
                            egui::Rect::from_min_max(
                                egui::pos2(x, high_y),
                                egui::pos2(x + effective_candle_width, low_y),
                            ).expand(2.0),
                            2.0,
                            egui::Stroke::new(2.0, egui::Color32::from_rgb(255, 140, 0)),
                        );
                    }

                    // Highlight Cmd+Shift selected candles (scanner mode) — cyan
                    if state.scanner_selected_indices.contains(&(window_start + idx)) {
                        painter.rect_stroke(
                            egui::Rect::from_min_max(
                                egui::pos2(x, high_y),
                                egui::pos2(x + effective_candle_width, low_y),
                            ).expand(3.0),
                            2.0,
                            egui::Stroke::new(2.0, egui::Color32::from_rgb(0, 200, 220)),
                        );
                    }

                    // Highlight Ctrl+Shift selected candles (metrics compare) — purple
                    if state.compare_selected_indices.contains(&(window_start + idx)) {
                        painter.rect_filled(
                            egui::Rect::from_min_max(
                                egui::pos2(x, rect.top()),
                                egui::pos2(x + effective_candle_width, rect.bottom()),
                            ),
                            0.0,
                            egui::Color32::from_rgba_unmultiplied(180, 100, 255, 25),
                        );
                        painter.rect_stroke(
                            egui::Rect::from_min_max(
                                egui::pos2(x, high_y),
                                egui::pos2(x + effective_candle_width, low_y),
                            ).expand(3.0),
                            2.0,
                            egui::Stroke::new(1.5, egui::Color32::from_rgb(180, 100, 255)),
                        );
                    }

                    // Playback cursor: vertical line through full chart height at current candle
                    if let Some(cur_idx) = current_candle_idx_in_window {
                        if idx == cur_idx {
                            let cursor_x = start_x + (cur_idx as f32 + 0.5) * effective_pitch;
                            let t = ui.ctx().input(|i| i.time) as f32;
                            let pulse = (t * 4.0).sin() * 0.5 + 0.5;
                            let alpha = (120.0 + pulse * 100.0) as u8;
                            let cursor_color = egui::Color32::from_rgba_unmultiplied(255, 200, 50, alpha);
                            painter.line_segment(
                                [egui::pos2(cursor_x, rect.top()), egui::pos2(cursor_x, rect.bottom())],
                                egui::Stroke::new(1.5, cursor_color),
                            );
                            // Small triangle at top pointing down
                            painter.add(egui::Shape::convex_polygon(
                                vec![
                                    egui::pos2(cursor_x - 5.0, rect.top()),
                                    egui::pos2(cursor_x + 5.0, rect.top()),
                                    egui::pos2(cursor_x, rect.top() + 8.0),
                                ],
                                cursor_color,
                                egui::Stroke::NONE,
                            ));
                        }
                    }

                    // --- WHALE SHADOW MARKERS (archived_micro_charts) ---
                    #[cfg(feature = "archived_micro_charts")]
                    {
                    let candle_ms = parse_time_to_utc(&candle.time).map(|t| t.timestamp_millis());
                    for shadow in &metrics_cache.shadow_tracker.active_shadows {
                        let shadow_ms = parse_time_to_utc(&shadow.start_time).map(|t| t.timestamp_millis());
                        let times_match = candle_ms.is_some() && candle_ms == shadow_ms;
                        if times_match {
                            if shadow.side == 1 {
                                // Bid Iceberg (Support) - Green arrow pointing UP under the candle
                                let tri_pos = egui::pos2(wick_x, low_y + 8.0);
                                painter.arrow(
                                    tri_pos + egui::vec2(0.0, 6.0),
                                    egui::vec2(0.0, -6.0),
                                    egui::Stroke::new(2.5, egui::Color32::from_rgb(0, 255, 127)) // SpringGreen
                                );
                            } else {
                                // Ask Iceberg (Resistance) - Red arrow pointing DOWN above the candle
                                let tri_pos = egui::pos2(wick_x, high_y - 8.0);
                                painter.arrow(
                                    tri_pos + egui::vec2(0.0, -6.0),
                                    egui::vec2(0.0, 6.0),
                                    egui::Stroke::new(2.5, egui::Color32::from_rgb(255, 69, 0)) // OrangeRed
                                );
                            }
                        }
                    }
                    }
                }

                let price_to_y_f64 = |price: f64| -> f32 {
                    if price_span > 0.0 {
                        rect.top()
                            + ((price_max as f64 - price) / price_span as f64 * rect.height() as f64) as f32
                    } else {
                        rect.center().y
                    }
                };
                // Горизонталь по цене сделки из ленты (hover или выбранная строка): свечи + полоса стакана.
                const CHART_OB_PRICE_SCALE_W: f32 = 55.0;
                if let Some(hp) = tape_trade_price_line.filter(|p| p.is_finite() && *p > 0.0) {
                    let y = price_to_y_f64(hp);
                    if y >= rect.top() && y <= rect.bottom() {
                        let x1 = rect.left();
                        let x2 = rect.right() - CHART_OB_PRICE_SCALE_W - 2.0;
                        if x2 > x1 {
                            painter.line_segment(
                                [egui::pos2(x1, y), egui::pos2(x2, y)],
                                egui::Stroke::new(
                                    1.5,
                                    egui::Color32::from_rgba_unmultiplied(255, 200, 100, 235),
                                ),
                            );
                        }
                    }
                }
                if let Some(ob) = orderbook {
                    Self::render_orderbook_overlay(
                        &painter,
                        rect,
                        ob,
                        &price_to_y_f64,
                    );
                }

                #[cfg(feature = "archived_micro_charts")]
                {
                    let anchor_idx = window_end.saturating_sub(1);
                    Self::render_vpvr_overlay(
                        &painter,
                        rect,
                        culled_candles,
                        candles,
                        anchor_idx,
                        &price_to_y,
                        ticker,
                        min_price_increment,
                        candle_interval_secs,
                        state.vpvr_ghost_enabled,
                        state.vpvr_ghost_shared_scale,
                        display_mode,
                    );
                    Self::render_micro_price_scale_overlays(
                        &painter,
                        &response,
                        rect,
                        culled_candles,
                        &price_to_y,
                        display_mode,
                        state.overlay_iceberg_levels,
                        state.overlay_wall_levels,
                        ticker,
                        min_price_increment,
                    );

                    let bq_win = crate::book_quality::window_summary(culled_candles);
                    crate::book_quality::paint_corner_badge(&painter, rect, &bq_win);
                }

        // Coordinate-based click detection
        if let Some(pos) = response.interact_pointer_pos() {
            let relative_x = pos.x - start_x;
            if relative_x >= 0.0 && response.clicked() {
                let candle_idx = (relative_x / effective_pitch) as usize;
                if candle_idx < culled_candles.len() {
                    let abs_idx = window_start + candle_idx;
                    if abs_idx < candles.len() {
                        let selected_candle = &candles[abs_idx];
                        
                        // Force update of inspect_snapshot on click
                        if let Some(ref snap) = selected_candle.depth_snapshot {
                            state.inspect_snapshot = Some(snap.clone());
                        }

                        let candle_start_ms = parse_time_to_utc(&selected_candle.time)
                                    .map(|t| t.timestamp_millis())
                                    .unwrap_or(0);
                                let _candle_end_ms = candle_start_ms + candle_interval_secs as i64 * 1000;

                                if shift_held_for_cmd {
                                    // Cmd+Shift+click: toggle candle in scanner selection
                                    state.cmd_selected_indices.clear();
                                    if let Some(p) = state.scanner_selected_indices.iter().position(|&i| i == abs_idx) {
                                        state.scanner_selected_indices.remove(p);
                                    } else {
                                        state.scanner_selected_indices.push(abs_idx);
                                    }
                                } else if cmd_held {
                                    // Cmd+click: toggle candle in drill-down selection
                                    state.scanner_selected_indices.clear();
                                    if let Some(p) = state.cmd_selected_indices.iter().position(|&i| i == abs_idx) {
                                        state.cmd_selected_indices.remove(p);
                                    } else {
                                        state.cmd_selected_indices.push(abs_idx);
                                    }
                                } else {
                                    // Plain click: position timeline
                                    state.cmd_selected_indices.clear();
                                    state.scanner_selected_indices.clear();
                                    state.metrics_compare_panel = None;
                                    state.compare_selected_indices.clear();
                                    clicked_time = Some(selected_candle.time.clone());
                                }
                            }
                        }
                    }
                }

                // Action on release of Cmd (for clicks) or Mouse (for drag)

                // Cmd released with pending drill-down selection → drill-down into range
                if cmd_just_released {
                    if Self::drilldown_tf(candle_interval_secs).is_some() && !state.cmd_selected_indices.is_empty() {
                        let min_ms = state.cmd_selected_indices.iter()
                            .filter_map(|&i| candles.get(i))
                            .filter_map(|c| parse_time_to_utc(&c.time))
                            .map(|t| t.timestamp_millis())
                            .min()
                            .unwrap_or(0);
                        let max_ms = state.cmd_selected_indices.iter()
                            .filter_map(|&i| candles.get(i))
                            .filter_map(|c| parse_time_to_utc(&c.time))
                            .map(|t| t.timestamp_millis() + candle_interval_secs as i64 * 1000)
                            .max()
                            .unwrap_or(0);
                        *drill_down_range_cell.borrow_mut() = Some((min_ms, max_ms));
                    }
                    state.cmd_selected_indices.clear();
                }

                // Cmd released with pending scanner selection → emit times for condition suggestion
                if scanner_just_released {
                    let times: Vec<i64> = state.scanner_selected_indices.iter()
                        .filter_map(|&i| candles.get(i))
                        .filter_map(|c| parse_time_to_utc(&c.time))
                        .map(|t| t.timestamp_millis())
                        .collect();
                    if !times.is_empty() {
                        *scanner_example_times_ms_cell.borrow_mut() = Some(times);
                    }
                    state.scanner_selected_indices.clear();
                }

                // Drag released → if it was a selection drag, trigger action immediately
                if response.drag_stopped() {
                    if let Some(ds) = state.drag_selection.take() {
                        let min_idx = ds.start_idx.min(ds.current_idx);
                        let max_idx = ds.start_idx.max(ds.current_idx);
                        
                        let min_ms = candles.get(min_idx)
                            .and_then(|c| parse_time_to_utc(&c.time))
                            .map(|t| t.timestamp_millis())
                            .unwrap_or(0);
                        let max_ms = candles.get(max_idx)
                            .and_then(|c| parse_time_to_utc(&c.time))
                            .map(|t| t.timestamp_millis() + candle_interval_secs as i64 * 1000)
                            .unwrap_or(0);

                        match ds.kind {
                            DragSelectionType::DrillDown => {
                                if Self::drilldown_tf(candle_interval_secs).is_some() {
                                    *drill_down_range_cell.borrow_mut() = Some((min_ms, max_ms));
                                }
                            }
                            DragSelectionType::Scanner => {
                                let times: Vec<i64> = (min_idx..=max_idx)
                                    .filter_map(|i| candles.get(i))
                                    .filter_map(|c| parse_time_to_utc(&c.time))
                                    .map(|t| t.timestamp_millis())
                                    .collect();
                                *scanner_example_times_ms_cell.borrow_mut() = Some(times);
                            }
                            DragSelectionType::MetricsCompare => {
                                let range: Vec<usize> = (min_idx..=max_idx).collect();
                                state.compare_selected_indices = range.clone();
                                state.metrics_compare_panel = Some(
                                    Self::build_compare_panel(candles, &range, candle_interval_secs),
                                );
                            }
                        }
                        state.cmd_selected_indices.clear();
                        state.scanner_selected_indices.clear();
                    }
                }

                // Render partial (forming) candle at the right edge when not panned.
                if state.pan_offset_candles == 0 {
                    if let Some(partial) = partial_candle {
                        let partial_x = start_x + culled_candles.len() as f32 * effective_pitch;
                        if partial_x < rect.right() {
                            let open_p = Self::clamp_price_to_bounds(partial.open as f32, price_min, price_max);
                            let close_p = Self::clamp_price_to_bounds(partial.close as f32, price_min, price_max);
                            let is_bullish = partial.close >= partial.open;
                            let base_color = if is_bullish {
                                egui::Color32::from_rgb(34, 139, 34)
                            } else {
                                egui::Color32::from_rgb(220, 20, 60)
                            };
                            // Semi-transparent fill
                            let fill = egui::Color32::from_rgba_unmultiplied(
                                base_color.r(), base_color.g(), base_color.b(), 80,
                            );
                            let stroke_color = egui::Color32::from_rgba_unmultiplied(
                                base_color.r(), base_color.g(), base_color.b(), 160,
                            );
                            let body_top_y = price_to_y(open_p.max(close_p));
                            let body_bottom_y = price_to_y(open_p.min(close_p));
                            let body_rect = egui::Rect::from_min_max(
                                egui::pos2(partial_x, body_top_y),
                                egui::pos2(partial_x + effective_candle_width, body_bottom_y.max(body_top_y + 1.0)),
                            );
                            painter.rect_filled(body_rect, 0.0, fill);
                            painter.rect_stroke(body_rect, 0.0, egui::Stroke::new(1.0, stroke_color));

                            // Wick
                            let high_y = price_to_y(Self::clamp_price_to_bounds(
                                partial.high as f32,
                                price_min,
                                price_max,
                            ));
                            let low_y = price_to_y(Self::clamp_price_to_bounds(
                                partial.low as f32,
                                price_min,
                                price_max,
                            ));
                            let wick_x = partial_x + effective_candle_width / 2.0;
                            painter.line_segment(
                                [egui::pos2(wick_x, high_y), egui::pos2(wick_x, low_y)],
                                egui::Stroke::new(WICK_WIDTH, stroke_color),
                            );

                            let close_y = price_to_y(close_p);
                            {
                                let max_partial = flow_causal_max
                                    .last()
                                    .copied()
                                    .unwrap_or(f64::MIN_POSITIVE)
                                    .max(candle_flow_delta(partial).abs())
                                    .max(f64::MIN_POSITIVE);
                                Self::paint_candle_flow_wick_gradient(
                                    &painter,
                                    wick_x,
                                    high_y,
                                    low_y,
                                    close_y,
                                    partial.buy_vol_sum,
                                    partial.sell_vol_sum,
                                    max_partial,
                                );
                                Self::paint_candle_flow_delta_bar(
                                    &painter,
                                    partial_x,
                                    effective_candle_width,
                                    wick_x,
                                    close_y,
                                    partial.buy_vol_sum,
                                    partial.sell_vol_sum,
                                    max_partial,
                                );
                            }

                            // Blinking "live" dot
                            let t = ui.ctx().input(|i| i.time) as f32;
                            let pulse_alpha = ((t * 3.0).sin() * 0.5 + 0.5) * 200.0;
                            let dot_color = egui::Color32::from_rgba_unmultiplied(
                                100, 220, 100, pulse_alpha as u8,
                            );
                            painter.circle_filled(
                                body_rect.right_top() + egui::vec2(4.0, -4.0),
                                3.5,
                                dot_color,
                            );
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                        }
                    }
                }

                // Visual feedback: request repaint for blink on click
                if clicked_time.is_some() {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }

                // Loading / end-of-data corner indicators
                {
                    let font = egui::FontId::proportional(11.0);
                    let left_text: Option<(&str, egui::Color32)> = if older_loading {
                        Some(("↻ Загрузка...", egui::Color32::from_rgb(200, 200, 80)))
                    } else if no_more_older {
                        Some(("⏮ Начало данных", egui::Color32::from_rgb(110, 110, 110)))
                    } else {
                        None
                    };
                    if let Some((text, color)) = left_text {
                        painter.text(
                            egui::pos2(rect.left() + 6.0, rect.bottom() - 16.0),
                            egui::Align2::LEFT_BOTTOM,
                            text,
                            font.clone(),
                            color,
                        );
                    }
                    let right_text: Option<(&str, egui::Color32)> = if newer_loading {
                        Some(("↻ Загрузка...", egui::Color32::from_rgb(200, 200, 80)))
                    } else if no_more_newer {
                        Some(("⏭ Конец данных", egui::Color32::from_rgb(110, 110, 110)))
                    } else {
                        None
                    };
                    if let Some((text, color)) = right_text {
                        painter.text(
                            egui::pos2(rect.right() - 6.0, rect.bottom() - 16.0),
                            egui::Align2::RIGHT_BOTTOM,
                            text,
                            font,
                            color,
                        );
                    }
                }
                
                let pressure_for_tooltip = hovered_candle_global_idx
                    .map(|i| (culled_candles, i, candle_interval_secs));
                let response = if let Some(candle) = hovered_candle {
                    response.on_hover_ui(|ui| {
                        ui.set_max_width(280.0);
                        
                        // Calculate change percentage
                        let change_abs = candle.close - candle.open;
                        let change_pct = if candle.open > 0.0 {
                            (change_abs / candle.open) * 100.0
                        } else {
                            0.0
                        };
                        let change_sign = if change_abs >= 0.0 { "+" } else { "" };
                        let change_color = if change_abs >= 0.0 {
                            egui::Color32::from_rgb(34, 139, 34)  // Green
                        } else {
                            egui::Color32::from_rgb(220, 20, 60)  // Red
                        };
                        
                        ui.label(egui::RichText::new(format!("Time: {}", format_display_time(&candle.time, display_mode)))
                            .color(egui::Color32::WHITE));
                        
                        // Change line: percentage + absolute prices
                        ui.horizontal(|ui| {
                            ui.label("Change:");
                            ui.label(egui::RichText::new(format!("{}{:.2}%", change_sign, change_pct))
                                .color(change_color)
                                .strong());
                            ui.label(egui::RichText::new(format!("({:.2} → {:.2})", candle.open, candle.close))
                                .color(egui::Color32::from_rgb(150, 160, 170))
                                .size(10.0));
                        });
                        
                        ui.separator();
                        ui.label(format!("O: {:.2} | H: {:.2}", candle.open, candle.high));
                        ui.label(format!("L: {:.2} | C: {:.2}", candle.low, candle.close));
                        ui.label(egui::RichText::new(format!("Vol (Σ1m): {}", format_number(candle.volume)))
                            .color(egui::Color32::from_rgb(180, 180, 180)));
                        if candle.buy_vol_sum.abs() > f64::EPSILON || candle.sell_vol_sum.abs() > f64::EPSILON {
                            ui.label(egui::RichText::new(format!(
                                "Buy/Sell 1m: {} / {}",
                                format_number(candle.buy_vol_sum),
                                format_number(candle.sell_vol_sum)
                            ))
                            .color(egui::Color32::from_rgb(150, 160, 170))
                            .size(10.0));
                            ui.label(
                                egui::RichText::new(
                                    "Профиль объёма по цене внутри бара аппроксимирован; buy/sell — сумма минутных агрегатов (те же единицы, что у объёма), не тиковый DOM. Ширина полоски |Δ| — каузально по видимому окну (без «будущих» баров).",
                                )
                                .color(egui::Color32::from_rgb(120, 128, 138))
                                .size(9.0)
                                .italics(),
                            );
                            if candle.depth_snapshot.as_ref().is_some_and(|s| {
                                s.pressure_score.or(s.imbalance_top1).is_some_and(|p| p.abs() > 0.05)
                            }) {
                                ui.label(
                                    egui::RichText::new(
                                        "Pressure и Δ по объёму могут расходиться — разные входы и горизонты.",
                                    )
                                    .color(egui::Color32::from_rgb(110, 118, 128))
                                    .size(9.0)
                                    .italics(),
                                );
                            }
                        }

                        ui.separator();
                        render_market_metrics(
                            ui,
                            candle.depth_snapshot.as_ref(),
                            Some(metrics_cache),
                            &MetricsRenderMode::Tooltip,
                            pressure_for_tooltip,
                            metrics_baseline,
                        );
                    })
                } else {
                    response
                };

                Self::render_price_scale(
                    ui,
                    &painter,
                    rect,
                    price_range.clone(),
                    &price_to_y,
                );

                if let Some(hover_pos) = response.hover_pos() {
                    Self::render_crosshair(
                        ui,
                        &painter,
                        rect,
                        hover_pos,
                        &price_to_y,
                        price_range.clone(),
                    );
                }

                let y_to_price = |y: f32| -> f64 {
                    if price_span > 0.0 {
                        (price_max - (y - rect.top()) / rect.height() * price_span) as f64
                    } else {
                        price_max as f64
                    }
                };
                let screen_x_to_candle_idx = |x: f32| -> usize {
                    if culled_candles.is_empty() { return 0; }
                    let idx = ((x - start_x) / effective_pitch).floor() as isize;
                    idx.max(0).min(culled_candles.len() as isize - 1) as usize
                };

                // --- MEASUREMENT RULER (Shift+drag) and PAN DRAG (no Shift) ---
                let shift_held = ui.input(|i| i.modifiers.shift);
                let cmd_held = ui.input(|i| i.modifiers.command);
                let ctrl_held = ui.input(|i| i.modifiers.ctrl);

                // Drag handling for selection/ruler/pan
                if response.drag_started() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        if rect.contains(pos) {
                            let cidx = screen_x_to_candle_idx(pos.x);
                            let abs_idx = window_start + cidx;
                            
                            if cmd_held && shift_held {
                                state.drag_selection = Some(DragSelection {
                                    start_idx: abs_idx,
                                    current_idx: abs_idx,
                                    kind: DragSelectionType::Scanner,
                                });
                            } else if cmd_held {
                                state.drag_selection = Some(DragSelection {
                                    start_idx: abs_idx,
                                    current_idx: abs_idx,
                                    kind: DragSelectionType::DrillDown,
                                });
                            } else if ctrl_held && shift_held {
                                state.drag_selection = Some(DragSelection {
                                    start_idx: abs_idx,
                                    current_idx: abs_idx,
                                    kind: DragSelectionType::MetricsCompare,
                                });
                            } else if shift_held {
                                let price = y_to_price(pos.y);
                                *ruler_state = Some(RulerState {
                                    start_candle_idx: cidx,
                                    end_candle_idx: cidx,
                                    start_price: price,
                                    end_price: price,
                                });
                            }
                        }
                    }
                } else if response.dragged() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        let cidx = screen_x_to_candle_idx(pos.x);
                        let abs_idx = window_start + cidx;

                        if let Some(ref mut ds) = state.drag_selection {
                            ds.current_idx = abs_idx;
                        } else if let Some(ref mut rs) = ruler_state {
                            rs.end_candle_idx = cidx;
                            rs.end_price = y_to_price(pos.y);
                        } else if !shift_held && !cmd_held {
                            // Pan the view
                            let drag_delta = response.drag_delta();
                            if drag_delta.x.abs() > 0.5 && effective_pitch > 0.0 {
                                viewport_chart_user_busy_cell.set(true);
                                state.pan_accumulator += drag_delta.x;
                                let acc = state.pan_accumulator;
                                let (rem, toward_older, toward_newer) =
                                    Self::consume_horizontal_pan_delta(
                                    &mut state,
                                    acc,
                                    effective_pitch,
                                    max_offset as i32,
                                    max_right_ws,
                                );
                                state.pan_accumulator = rem;
                                pan_moved_older |= toward_older;
                                pan_moved_newer |= toward_newer;
                                ui.ctx().data_mut(|d| d.insert_temp(state_id, state.clone()));
                                ui.ctx().request_repaint();
                            }
                        }
                    }
                } else if response.drag_stopped() {
                    if let Some(ds) = state.drag_selection.take() {
                        let min_idx = ds.start_idx.min(ds.current_idx);
                        let max_idx = ds.start_idx.max(ds.current_idx);
                        let range: Vec<usize> = (min_idx..=max_idx).collect();
                        
                        match ds.kind {
                            DragSelectionType::DrillDown => {
                                state.cmd_selected_indices = range;
                                // Triggers drill-down on cmd_just_released logic below
                            }
                            DragSelectionType::Scanner => {
                                state.scanner_selected_indices = range;
                                // Triggers scanner suggest on scanner_just_released logic below
                            }
                            DragSelectionType::MetricsCompare => {
                                state.compare_selected_indices = range;
                            }
                        }
                    }
                }

                // --- PAN: стрелки влево/вправо — шаг на одну свечу (та же логика, что у горизонтального свайпа).
                if response.hovered() && !culled_candles.is_empty() {
                    let step_px = effective_pitch.max(1.0);
                    let (arrow_left, arrow_right) = ui.ctx().input(|i| {
                        (
                            i.key_pressed(egui::Key::ArrowLeft),
                            i.key_pressed(egui::Key::ArrowRight),
                        )
                    });
                    if arrow_left || arrow_right {
                        viewport_chart_user_busy_cell.set(true);
                    }
                    if arrow_left {
                        let (_, toward_older, toward_newer) = Self::consume_horizontal_pan_delta(
                            &mut state,
                            step_px,
                            effective_pitch,
                            max_offset as i32,
                            max_right_ws,
                        );
                        pan_moved_older |= toward_older;
                        pan_moved_newer |= toward_newer;
                        ui.ctx().data_mut(|d| d.insert_temp(state_id, state.clone()));
                        ui.ctx().request_repaint();
                    }
                    if arrow_right {
                        let (_, toward_older, toward_newer) = Self::consume_horizontal_pan_delta(
                            &mut state,
                            -step_px,
                            effective_pitch,
                            max_offset as i32,
                            max_right_ws,
                        );
                        pan_moved_older |= toward_older;
                        pan_moved_newer |= toward_newer;
                        ui.ctx().data_mut(|d| d.insert_temp(state_id, state.clone()));
                        ui.ctx().request_repaint();
                    }
                }

                // Lazy-load prefetch: only triggered by pan (swipe/drag), never by zoom.
                // Recompute window bounds post-pan for accurate edge detection.
                if pan_moved_older || pan_moved_newer {
                    let pan_window_end = total.saturating_sub(state.pan_offset_candles as usize);
                    let pan_window_start = pan_window_end.saturating_sub(state.visible_count);
                    eprintln!(
                        "[Chart] pan: offset={} window=[{},{}) total={} moved_older={} moved_newer={}",
                        state.pan_offset_candles, pan_window_start, pan_window_end, total,
                        pan_moved_older, pan_moved_newer
                    );
                    if pan_moved_older && pan_window_start < PREFETCH_THRESHOLD {
                        if let Some(oldest) = candles.first() {
                            if let Some(t) = parse_time_to_utc(&oldest.time) {
                                eprintln!(
                                    "[Chart] fetch_older TRIGGERED: pan_window_start={} oldest_ms={}",
                                    pan_window_start, t.timestamp_millis()
                                );
                                fetch_older_cell.set(Some(t.timestamp_millis()));
                            }
                        }
                    } else if pan_moved_older {
                        eprintln!(
                            "[Chart] fetch_older NOT triggered: pan_window_start={} >= THRESHOLD={}",
                            pan_window_start, PREFETCH_THRESHOLD
                        );
                    }
                    if pan_moved_newer && pan_window_end + PREFETCH_THRESHOLD > total {
                        if let Some(newest) = candles.last() {
                            if let Some(t) = parse_time_to_utc(&newest.time) {
                                eprintln!(
                                    "[Chart] fetch_newer TRIGGERED: pan_window_end={} newest_ms={}",
                                    pan_window_end, t.timestamp_millis()
                                );
                                fetch_newer_cell.set(Some(t.timestamp_millis()));
                            }
                        }
                    }
                }

                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    *ruler_state = None;
                    state.metrics_compare_panel = None;
                    state.compare_selected_indices.clear();
                }

                if let Some(ref rs) = *ruler_state {
                    let max_ci = culled_candles.len().saturating_sub(1);
                    let si = rs.start_candle_idx.min(max_ci);
                    let ei = rs.end_candle_idx.min(max_ci);
                    let x1 = start_x + si as f32 * effective_pitch;
                    let x2 = start_x + ei as f32 * effective_pitch + effective_candle_width;
                    let y1 = price_to_y(rs.start_price as f32);
                    let y2 = price_to_y(rs.end_price as f32);

                    let shade_rect = egui::Rect::from_min_max(
                        egui::pos2(x1.min(x2), y1.min(y2)),
                        egui::pos2(x1.max(x2), y1.max(y2)),
                    );
                    painter.rect_filled(shade_rect, 0.0,
                        egui::Color32::from_rgba_unmultiplied(100, 150, 255, 30));

                    let ruler_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(100, 150, 255, 180));
                    painter.line_segment([egui::pos2(x1.min(x2), y1), egui::pos2(x1.max(x2), y1)], ruler_stroke);
                    painter.line_segment([egui::pos2(x1.min(x2), y2), egui::pos2(x1.max(x2), y2)], ruler_stroke);

                    if rs.start_price > 0.0 {
                        let delta_pct = (rs.end_price - rs.start_price) / rs.start_price * 100.0;
                        let delta_rub = rs.end_price - rs.start_price;
                        let n_candles = (ei as isize - si as isize).abs() + 1;
                        let sign = if delta_pct >= 0.0 { "+" } else { "" };

                        let shadows = &metrics_cache.shadow_tracker.active_shadows;
                        let nearest_buy = shadows.iter()
                            .filter(|s| s.side == 1 && !s.converted)
                            .min_by_key(|s| ((s.price - rs.end_price).abs() * 10000.0) as i64);
                        let nearest_sell = shadows.iter()
                            .filter(|s| s.side == -1 && !s.converted)
                            .min_by_key(|s| ((s.price - rs.end_price).abs() * 10000.0) as i64);

                        let mut tooltip = format!("Δ {sign}{:.3}% ({sign}{:.2} ₽)\nСвечей: {n_candles}",
                            delta_pct.abs(), delta_rub.abs());
                        if let Some(s) = nearest_buy {
                            let pct = (s.price - rs.end_price) / rs.end_price * 100.0;
                            tooltip.push_str(&format!("\nBUY SHADOW: {:+.3}%", pct));
                        }
                        if let Some(s) = nearest_sell {
                            let pct = (s.price - rs.end_price) / rs.end_price * 100.0;
                            tooltip.push_str(&format!("\nSELL SHADOW: {:+.3}%", pct));
                        }

                        let tip_x = x2.max(x1) + 8.0;
                        let tip_y = y2;
                        painter.text(
                            egui::pos2(tip_x.min(rect.right() - 140.0), tip_y),
                            egui::Align2::LEFT_CENTER,
                            tooltip,
                            egui::FontId::proportional(11.0),
                            egui::Color32::WHITE,
                        );
                    }
                }

                // --- DRAG SELECTION VISUALIZATION ---
                if let Some(ref ds) = state.drag_selection {
                    let min_idx = ds.start_idx.min(ds.current_idx);
                    let max_idx = ds.start_idx.max(ds.current_idx);
                    
                    if min_idx < window_end && max_idx >= window_start {
                        let vis_min = min_idx.max(window_start) - window_start;
                        let vis_max = max_idx.min(window_end - 1) - window_start;
                        
                        let x1 = start_x + vis_min as f32 * effective_pitch;
                        let x2 = start_x + vis_max as f32 * effective_pitch + effective_candle_width;
                        
                        let (color, label) = match ds.kind {
                            DragSelectionType::DrillDown => (egui::Color32::from_rgb(255, 140, 0), "DRILL-DOWN"),
                            DragSelectionType::Scanner => (egui::Color32::from_rgb(0, 200, 220), "SCANNER"),
                            DragSelectionType::MetricsCompare => (egui::Color32::from_rgb(180, 100, 255), "COMPARE"),
                        };
                        
                        let select_rect = egui::Rect::from_min_max(
                            egui::pos2(x1, rect.top()),
                            egui::pos2(x2, rect.bottom()),
                        );
                        
                        painter.rect_filled(select_rect, 0.0, color.gamma_multiply(0.1));
                        painter.rect_stroke(select_rect, 0.0, egui::Stroke::new(1.0, color.gamma_multiply(0.5)));
                        
                        painter.text(
                            select_rect.center_top() + egui::vec2(0.0, 20.0),
                            egui::Align2::CENTER_TOP,
                            format!("{} ({})", label, max_idx - min_idx + 1),
                            egui::FontId::proportional(12.0),
                            color,
                        );
                    }
                }

                if chart_loading {
                    painter.rect_filled(
                        rect,
                        2.0,
                        egui::Color32::from_rgba_unmultiplied(18, 20, 24, 200),
                    );
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "Loading…",
                        egui::FontId::proportional(18.0),
                        egui::Color32::from_rgb(255, 180, 80),
                    );
                }
                });
                explorer_chart_body_rect_cell.set(Some(chart_body_block.response.rect));
            });

        // --- METRICS COMPARE FLOATING WINDOW ---
        // Rendered after the main chart frame so the window can overlay the chart.
        // Clone to avoid holding a reference to state while potentially mutating it.
        if let Some(panel) = state.metrics_compare_panel.clone() {
            let mut still_open = true;
            egui::Window::new("Metrics Compare")
                .id(egui::Id::new("metrics_compare_window"))
                .open(&mut still_open)
                .default_width(480.0)
                .min_width(300.0)
                .resizable(true)
                .collapsible(false)
                .show(ui.ctx(), |ui| {
                    CandleChart::render_compare_panel(ui, &panel, display_mode);
                });
            if !still_open {
                state.metrics_compare_panel = None;
                state.compare_selected_indices.clear();
            }
        }

        // Save state
        ui.ctx().data_mut(|d| d.insert_temp(state_id, state));

        let mut layout = layout_cell.into_inner();
        layout.clicked_time = clicked_time;
        layout.requested_interval = requested_interval_cell.get();
        layout.drill_back = drill_back_cell.get();
        layout.drill_down_range = drill_down_range_cell.into_inner();
        layout.drill_to_level = drill_to_level_cell.get();
        layout.scanner_example_times_ms = scanner_example_times_ms_cell.into_inner();
        layout.fetch_older_before_ms = fetch_older_cell.get();
        layout.fetch_newer_after_ms = fetch_newer_cell.get();

        // Compute viewport_center_ms: middle candle of the rendered window
        layout.viewport_center_ms = {
            let rng = &layout.visible_candles_range;
            if !rng.is_empty() {
                let mid_idx = rng.start + rng.len() / 2;
                candles
                    .get(mid_idx)
                    .and_then(|c| parse_time_to_utc(&c.time))
                    .map(|t| t.timestamp_millis())
                    .unwrap_or(0)
            } else {
                0
            }
        };
        layout.explorer_header_screenshot_rect = explorer_header_rect_cell.get();
        layout.explorer_chart_body_screenshot_rect = explorer_chart_body_rect_cell.get();
        layout.screenshot_header_requested = screenshot_header_click_cell.get();
        layout.viewport_chart_user_busy = viewport_chart_user_busy_cell.get();
        layout
    }

    fn render_price_scale(
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: egui::Rect,
        price_range: std::ops::RangeInclusive<f32>,
        price_to_y: &impl Fn(f32) -> f32,
    ) {
        const SCALE_WIDTH: f32 = 50.0;
        const NUM_TICKS: usize = 8;

        let scale_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - SCALE_WIDTH, rect.top()),
            egui::vec2(SCALE_WIDTH, rect.height()),
        );

        painter.rect_filled(
            scale_rect,
            0.0,
            egui::Color32::from_rgba_unmultiplied(18, 20, 24, 200),
        );

        let price_range = Self::sanitize_price_bounds(*price_range.start(), *price_range.end());
        let price_min = *price_range.start();
        let price_max = *price_range.end();
        let price_step = (price_max - price_min) / NUM_TICKS as f32;

        for i in 0..=NUM_TICKS {
            let price = price_min + (i as f32 * price_step);
            let y = price_to_y(price);

            if y < rect.top() || y > rect.bottom() {
                continue;
            }

            painter.line_segment(
                [
                    egui::pos2(scale_rect.left(), y),
                    egui::pos2(scale_rect.left() + 5.0, y),
                ],
                egui::Stroke::new(1.0, egui::Color32::from_rgb(80, 84, 92)),
            );

            let label_pos = egui::pos2(scale_rect.left() + 8.0, y);
            let label_shape = ui.fonts(|fonts| {
                egui::Shape::text(
                    fonts,
                    label_pos,
                    egui::Align2::LEFT_CENTER,
                    format!("{:.2}", price),
                    egui::FontId::monospace(9.0),
                    egui::Color32::from_rgb(180, 180, 180),
                )
            });
            painter.add(label_shape);
        }
    }

    fn render_crosshair(
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: egui::Rect,
        hover_pos: egui::Pos2,
        price_to_y: &impl Fn(f32) -> f32,
        price_range: std::ops::RangeInclusive<f32>,
    ) {
        let _ = price_to_y;
        painter.line_segment(
            [
                egui::pos2(rect.left(), hover_pos.y),
                egui::pos2(rect.right(), hover_pos.y),
            ],
            egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(255, 140, 0, 150)),
        );

        let price_range = Self::sanitize_price_bounds(*price_range.start(), *price_range.end());
        let price_min = *price_range.start();
        let price_max = *price_range.end();
        let price_span = price_max - price_min;
        let y_ratio = (hover_pos.y - rect.top()) / rect.height();
        let hovered_price = if price_span > 0.0 {
            price_max - (y_ratio * price_span)
        } else {
            (price_max + price_min) * 0.5
        };

        const LABEL_WIDTH: f32 = 60.0;
        const LABEL_HEIGHT: f32 = 20.0;
        let label_rect = egui::Rect::from_min_size(
            egui::pos2(
                rect.right() - LABEL_WIDTH - 5.0,
                hover_pos.y - LABEL_HEIGHT * 0.5,
            ),
            egui::vec2(LABEL_WIDTH, LABEL_HEIGHT),
        );

        painter.rect_filled(label_rect, 2.0, egui::Color32::from_rgb(255, 140, 0));

        let price_text = ui.fonts(|fonts| {
            egui::Shape::text(
                fonts,
                label_rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("{:.2}", hovered_price),
                egui::FontId::monospace(11.0),
                egui::Color32::BLACK,
            )
        });
        painter.add(price_text);
    }

    /// Безопасный clamp по цене: `f32::clamp` паникует при min > max (в т.ч. из инвертированного `RangeInclusive`).
    #[inline]
    fn clamp_price_to_bounds(p: f32, lo: f32, hi: f32) -> f32 {
        let a = lo.min(hi);
        let b = lo.max(hi);
        p.clamp(a, b)
    }

    /// Полоса flow-delta клампится в [candle_x, candle_x + candle_w − bar_w]. При узкой свечи f32 даёт right < left.
    fn clamp_flow_delta_bar_left(wick_x: f32, bar_w: f32, candle_x: f32, candle_w: f32) -> f32 {
        let lo = candle_x;
        let hi = candle_x + candle_w - bar_w;
        if lo > hi {
            eprintln!(
                "[Chart:flow_delta_bar] inverted X clamp: candle_x={} candle_w={} bar_w={} right_bound={}",
                candle_x, candle_w, bar_w, hi
            );
        }
        let mn = lo.min(hi);
        let mx = lo.max(hi);
        (wick_x - bar_w * 0.5).clamp(mn, mx)
    }

    /// Поля top+2 / bottom−2; при низком rect верхняя граница может стать больше нижней.
    #[cfg(feature = "archived_micro_charts")]
    fn clamp_y_in_chart_rect(y_raw: f32, rect: &egui::Rect) -> f32 {
        let t = rect.top() + 2.0;
        let b = rect.bottom() - 2.0;
        if t > b {
            eprintln!(
                "[Chart:y_clamp] inverted Y clamp: top+2={} bottom-2={} h={}",
                t,
                b,
                rect.height()
            );
        }
        let mn = t.min(b);
        let mx = t.max(b);
        y_raw.clamp(mn, mx)
    }

    /// После приведения f64→f32 границы шкалы могут инвертироваться или схлопнуться — `f32::clamp` тогда паникует.
    fn sanitize_price_bounds(lo: f32, hi: f32) -> std::ops::RangeInclusive<f32> {
        let mut lo = lo;
        let mut hi = hi;
        if !lo.is_finite() || !hi.is_finite() {
            return 0.0..=100.0;
        }
        let lo0 = lo;
        let hi0 = hi;
        lo = lo0.min(hi0);
        hi = lo0.max(hi0);
        let span = hi - lo;
        if !span.is_finite() || span <= 1e-12 {
            let mid = (lo + hi) * 0.5;
            let eps = (mid.abs() * 1e-5).max(1e-5);
            let l = mid - eps;
            let r = mid + eps;
            let lo2 = l.min(r);
            let hi2 = l.max(r);
            return lo2..=hi2;
        }
        lo..=hi
    }

    /// Interprets `delta_px` as horizontal chart motion: positive = show older data / shrink right whitespace.
    /// At the live edge (`pan_offset == 0`), negative delta grows `right_whitespace_px` up to `max_right_ws`.
    /// Returns `(accumulator_remainder, pan_toward_older, pan_toward_newer)` for lazy-load prefetch
    /// (`true` only when `pan_offset_candles` changed, not for right-whitespace-only motion).
    pub(crate) fn consume_horizontal_pan_delta(
        state: &mut CandleChartState,
        mut delta_px: f32,
        pitch: f32,
        max_offset: i32,
        max_right_ws: f32,
    ) -> (f32, bool, bool) {
        let p = pitch.max(1.0);
        const EPS: f32 = 1e-3;
        let mut pan_toward_older = false;
        let mut pan_toward_newer = false;
        loop {
            if delta_px.abs() <= EPS {
                break;
            }
            if delta_px > 0.0 {
                if state.right_whitespace_px > EPS {
                    let t = delta_px.min(state.right_whitespace_px);
                    state.right_whitespace_px -= t;
                    delta_px -= t;
                    continue;
                }
                if state.pan_offset_candles < max_offset {
                    if delta_px + EPS < p {
                        break;
                    }
                    state.pan_offset_candles += 1;
                    delta_px -= p;
                    pan_toward_older = true;
                    continue;
                }
                break;
            } else if state.pan_offset_candles > 0 {
                if (-delta_px) + EPS < p {
                    break;
                }
                state.pan_offset_candles -= 1;
                delta_px += p;
                pan_toward_newer = true;
                continue;
            } else {
                let room = (max_right_ws - state.right_whitespace_px).max(0.0);
                if room <= EPS {
                    break;
                }
                let add = (-delta_px).min(room);
                state.right_whitespace_px += add;
                delta_px += add;
                continue;
            }
        }
        (delta_px, pan_toward_older, pan_toward_newer)
    }

    #[cfg(test)]
    pub(crate) fn price_range_for_test(candles: &[Candle]) -> std::ops::RangeInclusive<f32> {
        Self::get_price_range(candles)
    }

    /// Расширяет диапазон Y так, чтобы формирующаяся свеча (live) не клампилась к шкале только закрытых.
    fn merge_partial_into_price_range(
        range: std::ops::RangeInclusive<f32>,
        partial: Option<&Candle>,
    ) -> std::ops::RangeInclusive<f32> {
        let range = Self::sanitize_price_bounds(*range.start(), *range.end());
        let Some(p) = partial else {
            return range;
        };
        let lo = *range.start() as f64;
        let hi = *range.end() as f64;
        let mid = (lo + hi) * 0.5;
        let span0 = (hi - lo).max(1e-9);
        const MAX_DEV: f64 = 2.5;
        let cap_lo = mid - MAX_DEV * span0;
        let cap_hi = mid + MAX_DEV * span0;
        let raw_low = p.low.min(p.open).min(p.close);
        let raw_high = p.high.max(p.open).max(p.close);
        let pmin = raw_low.max(cap_lo);
        let pmax = raw_high.min(cap_hi);
        let nl = lo.min(pmin);
        let nh = hi.max(pmax);
        let span = (nh - nl).max(1e-9);
        let pad = span * 0.1;
        Self::sanitize_price_bounds((nl - pad) as f32, (nh + pad) as f32)
    }

    fn get_price_range(candles: &[Candle]) -> std::ops::RangeInclusive<f32> {
        if candles.is_empty() {
            return 0.0..=100.0;
        }
        // Small windows: cap wicks relative to body envelope so one spike does not empty the plot vertically.
        if candles.len() < PRICE_RANGE_MIN_CANDLES {
            let body_lo = candles
                .iter()
                .map(|c| c.open.min(c.close))
                .fold(f64::INFINITY, f64::min);
            let body_hi = candles
                .iter()
                .map(|c| c.open.max(c.close))
                .fold(f64::NEG_INFINITY, f64::max);
            let span = (body_hi - body_lo).max(1e-9);
            const MAX_DEV: f64 = 2.5;
            let wick_lo = body_lo - MAX_DEV * span;
            let wick_hi = body_hi + MAX_DEV * span;
            let mut min_price = f64::INFINITY;
            let mut max_price = f64::NEG_INFINITY;
            for candle in candles {
                let lo = candle.low.max(wick_lo);
                let hi = candle.high.min(wick_hi);
                min_price = min_price.min(lo);
                max_price = max_price.max(hi);
            }
            let padding = (max_price - min_price) * 0.1;
            return Self::sanitize_price_bounds(
                (min_price - padding) as f32,
                (max_price + padding) as f32,
            );
        }
        let mut prices: Vec<f64> = candles.iter().flat_map(|c| [c.low, c.high]).collect();
        prices.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = prices.len();
        if n == 0 {
            return 0.0..=100.0;
        }
        let idx_low = (PRICE_PERCENTILE_LOW / 100.0 * (n - 1) as f32).round() as usize;
        let idx_high = (PRICE_PERCENTILE_HIGH / 100.0 * (n - 1) as f32).round() as usize;
        let orig_p_low = prices[idx_low.min(n - 1)];
        let orig_p_high = prices[idx_high.min(n - 1)];
        let span = (orig_p_high - orig_p_low).max(1e-9);
        let mid = (orig_p_low + orig_p_high) / 2.0;
        const MAX_DEVIATION_RATIO: f64 = 2.5;
        let max_dev = MAX_DEVIATION_RATIO * span;
        let p_low = orig_p_low.max(mid - max_dev);
        let p_high = orig_p_high.min(mid + max_dev);
        if p_low != orig_p_low || p_high != orig_p_high {
            eprintln!(
                "[Chart:price] outlier cap applied: p_low {} -> {}, p_high {} -> {} (mid={}, span={})",
                orig_p_low, p_low, orig_p_high, p_high, mid, span
            );
        }
        let span = (p_high - p_low).max(0.0);
        let padding = span * 0.1;
        Self::sanitize_price_bounds((p_low - padding) as f32, (p_high + padding) as f32)
    }

    fn render_orderbook_overlay(
        painter: &egui::Painter,
        rect: egui::Rect,
        orderbook: &OrderBookLevels,
        price_to_y: &impl Fn(f64) -> f32,
    ) {
        use crate::formatting::format_number;

        const OVERLAY_WIDTH_PCT: f32 = 0.12;
        const BAR_HEIGHT: f32 = 3.0;

        // Space for price scale is ~55px. We draw the overlay to the left of it.
        let price_scale_w = 55.0;
        let overlay_right = rect.right() - price_scale_w - 2.0;
        let overlay_width = rect.width() * OVERLAY_WIDTH_PCT;
        let overlay_left = overlay_right - overlay_width;

        // Draw a light background for the OB overlay area
        let bg_rect = egui::Rect::from_min_max(
            egui::pos2(overlay_left, rect.top()),
            egui::pos2(overlay_right, rect.bottom()),
        );
        painter.rect_filled(
            bg_rect,
            0.0,
            egui::Color32::from_rgba_unmultiplied(30, 32, 38, 200),
        );

        // Vertical border lines for the OB overlay
        painter.line_segment(
            [
                egui::pos2(overlay_left, rect.top()),
                egui::pos2(overlay_left, rect.bottom()),
            ],
            egui::Stroke::new(1.0, egui::Color32::from_rgb(80, 85, 95)),
        );
        painter.line_segment(
            [
                egui::pos2(overlay_right, rect.top()),
                egui::pos2(overlay_right, rect.bottom()),
            ],
            egui::Stroke::new(1.0, egui::Color32::from_rgb(80, 85, 95)),
        );

        // We take the top 30 levels by price (closest to spread)
        let bids: Vec<_> = orderbook
            .bids
            .iter()
            .filter(|(p, q)| *p > 0.0 && *q > 0.0)
            .take(30)
            .collect();

        let asks: Vec<_> = orderbook
            .asks
            .iter()
            .filter(|(p, q)| *p > 0.0 && *q > 0.0)
            .take(30)
            .collect();

        if bids.is_empty() && asks.is_empty() {
            return;
        }

        let max_qty = bids
            .iter()
            .chain(asks.iter())
            .map(|(_, qty)| qty.abs())
            .fold(0.0f64, f64::max);

        if max_qty <= f64::EPSILON {
            return;
        }

        for (price, qty) in bids {
            let y = price_to_y(*price);
            if y < rect.top() || y > rect.bottom() {
                continue;
            }

            let bar_width = (*qty / max_qty * overlay_width as f64) as f32;
            let bar_rect = egui::Rect::from_min_size(
                egui::Pos2::new(overlay_right - bar_width, y - BAR_HEIGHT / 2.0),
                egui::Vec2::new(bar_width, BAR_HEIGHT),
            );

            painter.rect_filled(bar_rect, 0.0, egui::Color32::from_rgb(0, 220, 110)); // Green

            if bar_width > 30.0 {
                painter.text(
                    egui::Pos2::new(overlay_right - bar_width - 4.0, y),
                    egui::Align2::RIGHT_CENTER,
                    format_number(*qty),
                    egui::FontId::proportional(8.0),
                    egui::Color32::from_rgb(180, 255, 180),
                );
            }
        }

        for (price, qty) in asks {
            let y = price_to_y(*price);
            if y < rect.top() || y > rect.bottom() {
                continue;
            }

            let bar_width = (*qty / max_qty * overlay_width as f64) as f32;
            let bar_rect = egui::Rect::from_min_size(
                egui::Pos2::new(overlay_right - bar_width, y - BAR_HEIGHT / 2.0),
                egui::Vec2::new(bar_width, BAR_HEIGHT),
            );

            painter.rect_filled(bar_rect, 0.0, egui::Color32::from_rgb(240, 70, 70)); // Red

            if bar_width > 30.0 {
                painter.text(
                    egui::Pos2::new(overlay_right - bar_width - 4.0, y),
                    egui::Align2::RIGHT_CENTER,
                    format_number(*qty),
                    egui::FontId::proportional(8.0),
                    egui::Color32::from_rgb(255, 200, 200),
                );
            }
        }
    }

    #[cfg(feature = "archived_micro_charts")]
    fn vpvr_stroke_dashed_horizontal(
        painter: &egui::Painter,
        x0: f32,
        x1: f32,
        y: f32,
        stroke: egui::Stroke,
    ) {
        const DASH: f32 = 4.0;
        const GAP: f32 = 3.0;
        let mut x = x0;
        while x < x1 {
            let xe = (x + DASH).min(x1);
            painter.line_segment([egui::pos2(x, y), egui::pos2(xe, y)], stroke);
            x = xe + GAP;
        }
    }

    #[cfg(feature = "archived_micro_charts")]
    fn render_vpvr_overlay(
        painter: &egui::Painter,
        rect: egui::Rect,
        visible_candles: &[Candle],
        all_candles: &[Candle],
        anchor_idx: usize,
        price_to_y: &impl Fn(f32) -> f32,
        ticker: Option<&str>,
        min_price_increment: Option<f64>,
        candle_interval_secs: u32,
        ghost_enabled: bool,
        ghost_shared_scale: bool,
        display_mode: &DisplayTimezone,
    ) {
        const VPVR_WIDTH_PCT: f32 = 0.17;

        if visible_candles.is_empty() {
            return;
        }

        let real_vol_count = visible_candles
            .iter()
            .filter(|c| c.volume > f64::EPSILON || c.buy_vol_sum + c.sell_vol_sum > f64::EPSILON)
            .count();

        let overlay_left = rect.left() + 4.0;
        let max_bar_width = rect.width() * VPVR_WIDTH_PCT;

        let step_from_meta = min_price_increment.filter(|s| *s > f64::EPSILON);
        let step_fallback = step_from_meta.is_none();
        let price_step = step_from_meta.unwrap_or_else(|| {
            crate::models::default_min_price_step_for_ticker_class(ticker.unwrap_or(""))
        });

        if real_vol_count == 0 {
            painter.text(
                egui::pos2(overlay_left, rect.top() + 4.0),
                egui::Align2::LEFT_TOP,
                "VPVR: нет объёма в окне",
                egui::FontId::proportional(8.0),
                egui::Color32::from_rgba_unmultiplied(200, 160, 120, 220),
            );
            return;
        }

        let Some(vp) = crate::archived_micro_charts::vpvr::compute_vpvr_window(
            visible_candles,
            price_step,
            crate::archived_micro_charts::vpvr::DEFAULT_VA_FRACTION,
            crate::archived_micro_charts::vpvr::DEFAULT_VOID_QUANTILE,
        ) else {
            painter.text(
                egui::pos2(overlay_left, rect.top() + 4.0),
                egui::Align2::LEFT_TOP,
                "VPVR: нет объёма в окне",
                egui::FontId::proportional(8.0),
                egui::Color32::from_rgba_unmultiplied(200, 160, 120, 220),
            );
            return;
        };

        let ghost_vp = if ghost_enabled && anchor_idx < all_candles.len() {
            crate::archived_micro_charts::vpvr::ghost_day_candles(all_candles, anchor_idx).and_then(
                |ghost_slice| {
                    let redundant = ghost_slice.len() == visible_candles.len()
                        && ghost_slice.as_ptr() == visible_candles.as_ptr();
                    if redundant {
                        return None;
                    }
                    crate::archived_micro_charts::vpvr::compute_vpvr_window(
                        ghost_slice,
                        price_step,
                        crate::archived_micro_charts::vpvr::DEFAULT_VA_FRACTION,
                        crate::archived_micro_charts::vpvr::DEFAULT_VOID_QUANTILE,
                    )
                },
            )
        } else {
            None
        };

        let tf_label = Self::tf_label(candle_interval_secs);
        let n = visible_candles.len();
        let legend_color = egui::Color32::from_rgba_unmultiplied(170, 175, 185, 200);
        let mut legend_lines: Vec<String> = vec![
            format!("VPVR · {} бар(ов) · ТФ {} · close-only", n, tf_label),
            "Не карта лимитов в стакане".to_string(),
            if step_fallback {
                format!(
                    "Шаг цены: предполож. {} (класс инстр.)",
                    format_price(price_step)
                )
            } else {
                format!("Шаг цены: {}", format_price(price_step))
            },
        ];
        if vp.wide_bar_approximation {
            legend_lines.push("Широкие бары — грубая аппроксимация".to_string());
        }
        legend_lines.push("Пустоты: низкий объём — не прогноз направления".to_string());
        legend_lines.push("Основной: по видимому окну (не сессия)".to_string());
        if let Some(ref gv) = ghost_vp {
            let anchor_disp = all_candles
                .get(anchor_idx)
                .map(|c| format_display_time(&c.time, display_mode))
                .unwrap_or_else(|| "—".to_string());
            legend_lines.push(format!(
                "Ghost: UTC день до {} · {} бар(ов) · только загруженные данные",
                anchor_disp, gv.n_bars
            ));
            if gv.wide_bar_approximation {
                legend_lines.push("Ghost: широкие бары — грубая аппроксимация".to_string());
            }
        } else if ghost_enabled {
            legend_lines.push(
                "Ghost: выкл. или совпадает с окном / нет объёма за день в буфере".to_string(),
            );
        }

        let line_h = 10.0_f32;
        let mut y_leg = rect.bottom() - 6.0;
        for line in legend_lines.iter().rev() {
            painter.text(
                egui::pos2(overlay_left, y_leg),
                egui::Align2::LEFT_BOTTOM,
                line.as_str(),
                egui::FontId::proportional(7.5),
                legend_color,
            );
            y_leg -= line_h;
        }

        let max_vol = vp
            .levels
            .iter()
            .map(|l| l.total)
            .fold(0.0f64, f64::max)
            .max(f64::EPSILON);

        let max_ghost = ghost_vp
            .as_ref()
            .map(|g| {
                g.levels
                    .iter()
                    .map(|l| l.total)
                    .fold(0.0f64, f64::max)
                    .max(f64::EPSILON)
            })
            .unwrap_or(0.0);

        let shared_denom = if ghost_shared_scale && ghost_vp.is_some() {
            max_vol.max(max_ghost).max(f64::EPSILON)
        } else {
            0.0
        };
        let denom_main = if shared_denom > f64::EPSILON {
            shared_denom
        } else {
            max_vol
        };
        let denom_ghost = if shared_denom > f64::EPSILON {
            shared_denom
        } else {
            max_ghost.max(f64::EPSILON)
        };

        let step_f = price_step as f32;
        let half_step = (step_f * 0.5).max(1e-6);

        // ── Ghost (under main): faint VA, bars, dashed VA bounds ──────────────
        if let Some(ref gvp) = ghost_vp {
            let g_va_low_p = gvp.va_low_key as f64 * price_step;
            let g_va_high_p = gvp.va_high_key as f64 * price_step;
            let gy_top = price_to_y(g_va_high_p as f32);
            let gy_bot = price_to_y(g_va_low_p as f32);
            let (g_y0, g_y1) = if gy_top <= gy_bot {
                (gy_top, gy_bot)
            } else {
                (gy_bot, gy_top)
            };
            let g_clip_top = g_y0.max(rect.top());
            let g_clip_bot = g_y1.min(rect.bottom());
            if g_clip_top < g_clip_bot {
                let gtint = egui::Rect::from_min_max(
                    egui::pos2(overlay_left - 1.0, g_clip_top),
                    egui::pos2(overlay_left + max_bar_width + 2.0, g_clip_bot),
                );
                painter.rect_filled(
                    gtint,
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(90, 110, 150, 16),
                );
            }

            let dash_stroke = egui::Stroke::new(
                1.0,
                egui::Color32::from_rgba_unmultiplied(130, 155, 195, 140),
            );
            let x1_dash = overlay_left + max_bar_width + 2.0;
            for gp in [g_va_low_p, g_va_high_p] {
                let yy = price_to_y(gp as f32);
                if yy >= rect.top() && yy <= rect.bottom() {
                    Self::vpvr_stroke_dashed_horizontal(
                        painter,
                        overlay_left - 1.0,
                        x1_dash,
                        yy,
                        dash_stroke,
                    );
                }
            }

            for level in &gvp.levels {
                let price = level.price as f32;
                let y = price_to_y(price);
                if y < rect.top() || y > rect.bottom() {
                    continue;
                }
                let step_px =
                    (price_to_y(price - half_step) - price_to_y(price + half_step)).abs() * 0.5;
                let bar_half = step_px.clamp(1.0, 8.0);
                let bar_width = (level.total / denom_ghost * max_bar_width as f64) as f32;
                let bar_rect = egui::Rect::from_min_max(
                    egui::pos2(overlay_left, y - bar_half),
                    egui::pos2(overlay_left + bar_width, y + bar_half),
                );
                painter.rect_filled(
                    bar_rect,
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(110, 135, 175, 48),
                );
            }
        }

        // ── Main profile ─────────────────────────────────────────────────────
        let va_low_p = vp.va_low_key as f64 * price_step;
        let va_high_p = vp.va_high_key as f64 * price_step;
        let y_va_top = price_to_y(va_high_p as f32);
        let y_va_bot = price_to_y(va_low_p as f32);
        let (va_y0, va_y1) = if y_va_top <= y_va_bot {
            (y_va_top, y_va_bot)
        } else {
            (y_va_bot, y_va_top)
        };
        let va_clip_top = va_y0.max(rect.top());
        let va_clip_bot = va_y1.min(rect.bottom());
        if va_clip_top < va_clip_bot {
            let tint = egui::Rect::from_min_max(
                egui::pos2(overlay_left - 1.0, va_clip_top),
                egui::pos2(overlay_left + max_bar_width + 2.0, va_clip_bot),
            );
            painter.rect_filled(
                tint,
                0.0,
                egui::Color32::from_rgba_unmultiplied(120, 140, 200, 28),
            );
        }

        for level in &vp.levels {
            let price = level.price as f32;
            let y = price_to_y(price);
            if y < rect.top() || y > rect.bottom() {
                continue;
            }

            let step_px =
                (price_to_y(price - half_step) - price_to_y(price + half_step)).abs() * 0.5;
            let bar_half = step_px.clamp(1.0, 8.0);

            let bar_width = (level.total / denom_main * max_bar_width as f64) as f32;
            let bar_rect = egui::Rect::from_min_max(
                egui::pos2(overlay_left, y - bar_half),
                egui::pos2(overlay_left + bar_width, y + bar_half),
            );

            let total = level.buy + level.sell;
            let buy_ratio = if total > f64::EPSILON {
                level.buy / total
            } else {
                0.5
            };
            let mut alpha: u8 = if vp.void_keys.contains(&level.key) {
                72
            } else {
                120
            };
            if level.key == vp.poc_key {
                alpha = alpha.saturating_add(35);
            }
            let color = egui::Color32::from_rgba_unmultiplied(
                (220.0 * (1.0 - buy_ratio)) as u8,
                (200.0 * buy_ratio) as u8,
                60,
                alpha,
            );

            painter.rect_filled(bar_rect, 0.0, color);

            if level.key == vp.poc_key {
                painter.rect_stroke(
                    bar_rect.expand(1.0),
                    0.0,
                    egui::Stroke::new(
                        1.0,
                        egui::Color32::from_rgba_unmultiplied(255, 220, 120, 200),
                    ),
                );
            }
        }

        let poc_y = price_to_y((vp.poc_key as f64 * price_step) as f32);
        if poc_y >= rect.top() && poc_y <= rect.bottom() {
            painter.text(
                egui::pos2(overlay_left + max_bar_width + 3.0, poc_y),
                egui::Align2::LEFT_CENTER,
                "POC",
                egui::FontId::proportional(7.0),
                egui::Color32::from_rgba_unmultiplied(255, 210, 130, 220),
            );
        }
    }

    #[cfg(feature = "archived_micro_charts")]
    fn render_micro_price_scale_overlays(
        painter: &egui::Painter,
        response: &egui::Response,
        rect: egui::Rect,
        candles: &[Candle],
        price_to_y: &impl Fn(f32) -> f32,
        display_mode: &DisplayTimezone,
        overlay_ice: bool,
        overlay_wall: bool,
        ticker: Option<&str>,
        min_price_increment: Option<f64>,
    ) {
        use std::collections::HashMap;

        const TOP_N: usize = 3;
        const K_SPREAD: f64 = 1.0;
        const SPREAD_BPS_LOW_CONF: f64 = 35.0;
        const CAPACITY_RUB_LOW_CONF: f64 = 500_000.0;
        const HOVER_PX: f32 = 6.0;

        if !overlay_ice && !overlay_wall {
            return;
        }

        #[derive(Clone)]
        struct Acc {
            price: f64,
            t_ms: i64,
            candle_time: String,
            snap_time: Option<String>,
            low_conf: bool,
            revision: Option<u32>,
        }

        fn merge_hit(
            map: &mut HashMap<i64, Acc>,
            price: f64,
            candle_time: &str,
            snap: &MarketDataPoint,
            eps: f64,
        ) {
            let Some(k) = micro_cluster_bucket_key(price, eps) else {
                return;
            };
            let candle_ms = parse_time_to_utc(candle_time)
                .map(|t| t.timestamp_millis())
                .unwrap_or(0);
            let snap_ms = snap
                .time
                .as_deref()
                .and_then(parse_time_to_utc)
                .map(|t| t.timestamp_millis())
                .filter(|&m| m > 0)
                .unwrap_or(candle_ms);
            let spread_wide = snap
                .spread_bps
                .map(|b| b > SPREAD_BPS_LOW_CONF)
                .unwrap_or(false);
            let low_cap = snap
                .total_capacity_rub
                .map(|c| c > 0.0 && c < CAPACITY_RUB_LOW_CONF)
                .unwrap_or(false);
            let low_conf = spread_wide || low_cap;
            let revision = snap.micro_metrics_revision;
            map.entry(k)
                .and_modify(|a| {
                    if snap_ms >= a.t_ms {
                        a.price = price;
                        a.t_ms = snap_ms;
                        a.candle_time = candle_time.to_string();
                        a.snap_time = snap.time.clone();
                        a.low_conf = low_conf;
                        a.revision = revision;
                    }
                })
                .or_insert(Acc {
                    price,
                    t_ms: snap_ms,
                    candle_time: candle_time.to_string(),
                    snap_time: snap.time.clone(),
                    low_conf,
                    revision,
                });
        }

        fn top_n_accs(mut map: HashMap<i64, Acc>, n: usize) -> Vec<Acc> {
            let mut v: Vec<Acc> = map.drain().map(|(_, a)| a).collect();
            v.sort_by(|a, b| b.t_ms.cmp(&a.t_ms));
            v.truncate(n);
            v
        }

        let step_floor = min_price_increment
            .filter(|s| *s > f64::EPSILON)
            .unwrap_or_else(|| {
                crate::models::default_min_price_step_for_ticker_class(ticker.unwrap_or(""))
            });

        let mut spread_prices: Vec<f64> = Vec::new();
        for c in candles {
            if let Some(s) = c.depth_snapshot.as_ref() {
                if let (Some(mid), Some(bps)) = (s.mid_price, s.spread_bps) {
                    if mid > f64::EPSILON {
                        spread_prices.push(bps / 10_000.0 * mid);
                    }
                }
            }
        }
        spread_prices.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let med_spread = if spread_prices.is_empty() {
            0.0
        } else {
            let mid = spread_prices.len() / 2;
            if spread_prices.len() % 2 == 1 {
                spread_prices[mid]
            } else {
                (spread_prices[mid - 1] + spread_prices[mid]) / 2.0
            }
        };

        let epsilon = step_floor.max(K_SPREAD * med_spread).max(1e-9);

        let mut ice_bid: HashMap<i64, Acc> = HashMap::new();
        let mut ice_ask: HashMap<i64, Acc> = HashMap::new();
        let mut wall_bid: HashMap<i64, Acc> = HashMap::new();
        let mut wall_ask: HashMap<i64, Acc> = HashMap::new();

        for c in candles {
            let Some(snap) = c.depth_snapshot.as_ref() else {
                continue;
            };
            if overlay_ice {
                if let Some(p) = snap.iceberg_bid.filter(|&x| x > 0.0) {
                    merge_hit(&mut ice_bid, p, &c.time, snap, epsilon);
                }
                if let Some(p) = snap.iceberg_ask.filter(|&x| x > 0.0) {
                    merge_hit(&mut ice_ask, p, &c.time, snap, epsilon);
                }
            }
            if overlay_wall {
                if let Some(p) = snap.large_wall_bid.filter(|&x| x > 0.0) {
                    merge_hit(&mut wall_bid, p, &c.time, snap, epsilon);
                }
                if let Some(p) = snap.large_wall_ask.filter(|&x| x > 0.0) {
                    merge_hit(&mut wall_ask, p, &c.time, snap, epsilon);
                }
            }
        }

        struct HoverRow {
            y: f32,
            tip: String,
        }
        let mut hover_rows: Vec<HoverRow> = Vec::new();

        let configs: [(HashMap<i64, Acc>, &'static str, &'static str, u8, u8, u8); 4] = [
            (ice_bid, "B·Ice", "айсберг bid", 0, 200, 100),
            (ice_ask, "A·Ice", "айсберг ask", 220, 60, 60),
            (wall_bid, "B·Wall", "крупная стена bid", 0, 255, 136),
            (wall_ask, "A·Wall", "крупная стена ask", 255, 68, 102),
        ];

        for (map, label_short, label_ru, cr, cg, cb) in configs {
            for acc in top_n_accs(map, TOP_N) {
                let p = acc.price as f32;
                let y_raw = price_to_y(p);
                let out_above = y_raw < rect.top();
                let out_below = y_raw > rect.bottom();
                let y = Self::clamp_y_in_chart_rect(y_raw, &rect);
                let alpha_line: u8 = if acc.low_conf { 85 } else { 145 };
                let col = egui::Color32::from_rgba_unmultiplied(cr, cg, cb, alpha_line);

                if out_above || out_below {
                    let edge_x = rect.right() - 62.0;
                    let dir = if out_above { -1.0_f32 } else { 1.0_f32 };
                    let arrow = if out_above { "↑" } else { "↓" };
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            egui::pos2(edge_x - 5.0, y),
                            egui::pos2(edge_x + 5.0, y),
                            egui::pos2(edge_x, y + dir * 6.0),
                        ],
                        col,
                        egui::Stroke::NONE,
                    ));
                    painter.text(
                        egui::pos2(edge_x - 6.0, y),
                        egui::Align2::RIGHT_CENTER,
                        format!("{} {}", arrow, label_short),
                        egui::FontId::proportional(7.0),
                        col,
                    );
                }

                let stroke = egui::Stroke::new(if acc.low_conf { 1.0 } else { 1.2 }, col);
                Self::vpvr_stroke_dashed_horizontal(painter, rect.left(), rect.right(), y, stroke);

                painter.text(
                    egui::pos2(rect.right() - 4.0, y - 1.0),
                    egui::Align2::RIGHT_BOTTOM,
                    format!("{} {:.2}", label_short, acc.price),
                    egui::FontId::proportional(8.0),
                    col,
                );

                let snap_disp = acc.snap_time.as_deref().map_or_else(
                    || "нет в данных; ориентир — время бакета свечи".to_string(),
                    |t| format_display_time_short(t, display_mode),
                );
                let candle_disp = format_display_time_short(&acc.candle_time, display_mode);
                let conf_line = if acc.low_conf {
                    "\nНизкая уверенность: широкий спред или мало ёмкости стакана."
                } else {
                    ""
                };
                let rev_line = acc
                    .revision
                    .map(|r| format!("\nРевизия метрик: {}", r))
                    .unwrap_or_default();
                let tip = format!(
                    "Оценочный уровень детектора: {}\nЦена: {}\nВремя снимка (UTC): {}\nБакет свечи (UTC): {}{}{}",
                    label_ru,
                    format_price(acc.price),
                    snap_disp,
                    candle_disp,
                    rev_line,
                    conf_line
                );
                hover_rows.push(HoverRow { y, tip });
            }
        }

        if let Some(hpos) = response.hover_pos() {
            if rect.contains(hpos) {
                if let Some(best) = hover_rows.iter().min_by(|a, b| {
                    let da = (a.y - hpos.y).abs();
                    let db = (b.y - hpos.y).abs();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                }) {
                    if (best.y - hpos.y).abs() < HOVER_PX {
                        let tip = best.tip.clone();
                        response.clone().on_hover_ui_at_pointer(|ui| {
                            ui.label(egui::RichText::new(tip).small());
                        });
                    }
                }
            }
        }
    }

    /// Vertical gradient on the wick (behind the body): from close toward H or L by flow sign. Skipped when neutral or no volumes.
    fn paint_candle_flow_wick_gradient(
        painter: &egui::Painter,
        wick_x: f32,
        high_y: f32,
        low_y: f32,
        close_y: f32,
        buy_sum: f64,
        sell_sum: f64,
        max_abs_causal: f64,
    ) {
        if buy_sum.abs() <= f64::EPSILON && sell_sum.abs() <= f64::EPSILON {
            return;
        }
        let delta = buy_sum - sell_sum;
        if flow_delta_is_neutral(delta, buy_sum, sell_sum) {
            return;
        }
        let ratio = flow_delta_bar_width_ratio(
            delta.abs(),
            max_abs_causal.max(f64::MIN_POSITIVE),
            FLOW_BAR_LOG_SCALE,
        );
        if ratio <= f32::EPSILON {
            return;
        }
        let (start_y, end_y) = if delta > 0.0 {
            (close_y, high_y)
        } else {
            (close_y, low_y)
        };
        let dy = (end_y - start_y).abs();
        if dy < 1.0 {
            return;
        }
        let gw = FLOW_WICK_GRADIENT_PX;
        let left = wick_x - gw * 0.5;
        let n = ((dy / 5.0).round() as usize).clamp(4, 14);
        let base = if delta > 0.0 {
            (0u8, 200u8, 100u8)
        } else {
            (220u8, 60u8, 60u8)
        };
        let rf = ratio as f64;
        for i in 0..n {
            let t0 = i as f32 / n as f32;
            let t1 = (i + 1) as f32 / n as f32;
            let y0 = start_y + (end_y - start_y) * t0;
            let y1 = start_y + (end_y - start_y) * t1;
            let top = y0.min(y1);
            let bottom = y0.max(y1);
            let alpha = (((1.0 - t0 as f64) * 55.0 * rf) as u8).max(8);
            let color = egui::Color32::from_rgba_unmultiplied(base.0, base.1, base.2, alpha);
            painter.rect_filled(
                egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(left + gw, bottom)),
                0.0,
                color,
            );
        }
    }

    /// Horizontal bar at close: width ∝ |Δ| vs causal max in the window (no future bars). Neutral → symmetric gray bar.
    fn paint_candle_flow_delta_bar(
        painter: &egui::Painter,
        candle_x: f32,
        candle_w: f32,
        wick_x: f32,
        close_y: f32,
        buy_sum: f64,
        sell_sum: f64,
        max_abs_causal: f64,
    ) {
        if buy_sum.abs() <= f64::EPSILON && sell_sum.abs() <= f64::EPSILON {
            return;
        }
        let delta = buy_sum - sell_sum;
        let denom = max_abs_causal.max(f64::MIN_POSITIVE);
        let neutral = flow_delta_is_neutral(delta, buy_sum, sell_sum);

        let bar_h = 2.0_f32;
        let y0 = close_y - bar_h * 0.5;

        if neutral {
            let bar_w = (candle_w * 0.28).max(FLOW_MIN_BAR_PX).min(candle_w);
            let left = Self::clamp_flow_delta_bar_left(wick_x, bar_w, candle_x, candle_w);
            let gray = egui::Color32::from_rgba_unmultiplied(150, 155, 165, 210);
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(left, y0),
                    egui::pos2(left + bar_w, y0 + bar_h),
                ),
                0.0,
                gray,
            );
            return;
        }

        let ratio = flow_delta_bar_width_ratio(delta.abs(), denom, FLOW_BAR_LOG_SCALE);
        let mut bar_w = candle_w * ratio;
        if bar_w < FLOW_MIN_BAR_PX {
            bar_w = FLOW_MIN_BAR_PX;
        }
        bar_w = bar_w.min(candle_w);
        let left = Self::clamp_flow_delta_bar_left(wick_x, bar_w, candle_x, candle_w);
        let color = if delta > 0.0 {
            egui::Color32::from_rgba_unmultiplied(0, 200, 100, 235)
        } else {
            egui::Color32::from_rgba_unmultiplied(220, 60, 60, 235)
        };
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(left, y0), egui::pos2(left + bar_w, y0 + bar_h)),
            0.0,
            color,
        );
    }

    fn show_risk_calculator(
        ui: &mut egui::Ui,
        ticker: Option<&str>,
        metrics_cache: &crate::quant_metrics::MetricsCache,
        current_mid_price: Option<f64>,
        orderbook: Option<&crate::models::OrderBookLevels>,
    ) {
        let tk = match ticker {
            Some(t) => t,
            None => return,
        };
        let mid = match current_mid_price.filter(|&v| v > 0.0) {
            Some(v) => v,
            None => return,
        };

        let rc_id = egui::Id::new(("risk_calc", tk));
        let mut rc = ui
            .ctx()
            .data(|d| d.get_temp::<RiskCalcState>(rc_id).unwrap_or_default());

        ui.collapsing("⚙ Risk Calculator", |ui| {
            ui.horizontal(|ui| {
                ui.label("Счёт (₽):");
                let resp =
                    ui.add(egui::TextEdit::singleline(&mut rc.account_input).desired_width(80.0));
                if resp.changed() {
                    if let Ok(v) = rc.account_input.trim().parse::<f64>() {
                        rc.account_size_rub = v;
                    }
                }
                ui.label("Риск %:");
                let resp2 =
                    ui.add(egui::TextEdit::singleline(&mut rc.risk_input).desired_width(40.0));
                if resp2.changed() {
                    if let Ok(v) = rc.risk_input.trim().parse::<f64>() {
                        rc.risk_pct = v.clamp(0.01, 100.0);
                    }
                }
                ui.label("Slippage bps:");
                let resp3 =
                    ui.add(egui::TextEdit::singleline(&mut rc.slippage_input).desired_width(35.0));
                if resp3.changed() {
                    if let Ok(v) = rc.slippage_input.trim().parse::<f64>() {
                        rc.slippage_bps = v.clamp(0.1, 100.0);
                    }
                }
            });

            let lot_size = crate::models::lot_size_for_ticker(tk);
            let lot_price = mid * lot_size as f64;
            // entry = mid + 2bps (MOEX fixed commission estimate)
            let entry_price = mid * 1.0002;

            // Auto-fill stop from highest active BUY SHADOW
            let stop_price = metrics_cache
                .shadow_tracker
                .active_shadows
                .iter()
                .filter(|s| s.side == 1 && !s.converted && s.price < mid)
                .map(|s| s.price)
                .fold(f64::NAN, f64::max);

            let risk_per_lot = if stop_price.is_finite() {
                ((entry_price - stop_price) * lot_size as f64).max(0.01)
            } else {
                lot_price * 0.003
            };

            let max_lots = (rc.account_size_rub / lot_price).floor() as u64;
            let risk_lots =
                ((rc.account_size_rub * rc.risk_pct / 100.0) / risk_per_lot).floor() as u64;
            let risk_lots = risk_lots.min(max_lots);

            // Safe lots: how many lots fit within slippage_bps from best ask
            let safe_lots: Option<u64> = orderbook.and_then(|ob| {
                let valid_asks: Vec<(f64, f64)> = ob
                    .asks
                    .iter()
                    .copied()
                    .filter(|(p, q)| *p > 0.0 && *q > 0.0)
                    .collect();
                if valid_asks.is_empty() {
                    return None;
                }
                let best_ask = valid_asks
                    .iter()
                    .map(|(p, _)| *p)
                    .fold(f64::INFINITY, f64::min);
                if best_ask <= 0.0 || best_ask.is_infinite() {
                    return None;
                }
                let price_limit = best_ask * (1.0 + rc.slippage_bps / 10_000.0);
                let total_qty: f64 = {
                    let mut sorted = valid_asks.clone();
                    sorted
                        .sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
                    sorted
                        .iter()
                        .take_while(|(price, _)| *price <= price_limit)
                        .map(|(_, qty)| qty)
                        .sum()
                };
                Some((total_qty / lot_size as f64).floor() as u64)
            });

            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "Лот: {:.2} ₽ ×{} = {:.0} ₽",
                        mid, lot_size, lot_price
                    ))
                    .color(egui::Color32::from_rgb(200, 210, 220)),
                );
                ui.separator();
                ui.label(
                    egui::RichText::new(format!("Entry: {:.2}", entry_price))
                        .color(egui::Color32::from_rgb(255, 200, 100)),
                );
            });
            if stop_price.is_finite() {
                ui.label(
                    egui::RichText::new(format!(
                        "Стоп: ⚓ {:.2}  |  Риск/лот: {:.2} ₽",
                        stop_price, risk_per_lot
                    ))
                    .color(egui::Color32::from_rgb(0, 200, 120)),
                );
            } else {
                ui.label(
                    egui::RichText::new("Стоп: нет активного BUY SHADOW ниже цены")
                        .color(egui::Color32::from_rgb(150, 150, 150)),
                );
            }
            ui.label(
                egui::RichText::new(format!(
                    "Войти: {} лотов макс  |  По риску {:.1}%: {} лотов",
                    max_lots, rc.risk_pct, risk_lots
                ))
                .color(egui::Color32::WHITE)
                .strong(),
            );

            // Safe entry size from orderbook liquidity
            match safe_lots {
                Some(safe) => {
                    let effective = safe.min(risk_lots);
                    let safe_color = if safe >= risk_lots {
                        egui::Color32::from_rgb(0, 210, 130) // green: стакан поглощает всё
                    } else if safe > 0 {
                        egui::Color32::from_rgb(255, 165, 0) // orange: частично
                    } else {
                        egui::Color32::from_rgb(220, 80, 80) // red: нет ликвидности
                    };
                    ui.label(
                        egui::RichText::new(format!(
                            "Стакан ±{:.0}bps: {} лотов доступно  →  войти {} лотов",
                            rc.slippage_bps, safe, effective
                        ))
                        .color(safe_color),
                    );
                }
                None => {
                    ui.label(
                        egui::RichText::new("Стакан: нет данных")
                            .color(egui::Color32::from_rgb(100, 100, 120)),
                    );
                }
            }
        });

        ui.ctx().data_mut(|d| d.insert_temp(rc_id, rc));
    }

    // ──────────────────────────────────────────────────────────────────────────
    // Metrics Compare Panel helpers
    // ──────────────────────────────────────────────────────────────────────────

    /// Builds a `MetricsComparePanel` from the selected candle indices.
    /// All per-candle values are extracted from `depth_snapshot`; candles
    /// without a snapshot contribute `None` for every metric.
    fn build_compare_panel(
        candles: &[crate::models::Candle],
        indices: &[usize],
        interval_secs: u32,
    ) -> MetricsComparePanel {
        let selected: Vec<&crate::models::Candle> =
            indices.iter().filter_map(|&i| candles.get(i)).collect();

        let n = selected.len();
        let candle_times: Vec<String> = selected.iter().map(|c| c.time.clone()).collect();
        let close_values: Vec<f64> = selected.iter().map(|c| c.close).collect();

        let price_delta_pct = if n >= 2 {
            let first = close_values.first().copied().unwrap_or(0.0);
            let last = close_values.last().copied().unwrap_or(0.0);
            if first.abs() > f64::EPSILON {
                Some((last - first) / first * 100.0)
            } else {
                None
            }
        } else {
            None
        };

        let span_secs = {
            let ft = parse_time_to_utc(candle_times.first().map(String::as_str).unwrap_or(""))
                .map(|t| t.timestamp())
                .unwrap_or(0);
            let lt = parse_time_to_utc(candle_times.last().map(String::as_str).unwrap_or(""))
                .map(|t| t.timestamp())
                .unwrap_or(0);
            lt - ft + interval_secs as i64
        };

        type Extractor = fn(&crate::models::MarketDataPoint) -> Option<f64>;
        #[allow(clippy::type_complexity)]
        let mut rows: Vec<MetricCompareRow> = Vec::new();

        let mut ingest_descs = |descs: &[(&'static str, u8, &'static str, Extractor)]| {
            for &(label, section, suffix, extract) in descs {
                let values: Vec<Option<f64>> = selected
                    .iter()
                    .map(|c| c.depth_snapshot.as_ref().and_then(extract))
                    .collect();

                if !values.iter().any(|v| v.is_some()) {
                    continue;
                }

                let non_none: Vec<f64> = values.iter().filter_map(|v| *v).collect();
                let avg = if !non_none.is_empty() {
                    Some(non_none.iter().sum::<f64>() / non_none.len() as f64)
                } else {
                    None
                };

                let first_val = values.iter().find_map(|v| *v);
                let last_val = values.iter().rev().find_map(|v| *v);

                let delta = match (first_val, last_val) {
                    (Some(f), Some(l)) => Some(l - f),
                    _ => None,
                };
                let has_sign_flip = match (first_val, last_val) {
                    (Some(f), Some(l)) => (f < 0.0 && l > 0.0) || (f > 0.0 && l < 0.0),
                    _ => false,
                };
                let sign_delta_pct = match (first_val, delta) {
                    (Some(f), Some(d)) if f.abs() > f64::EPSILON => Some(d / f.abs() * 100.0),
                    _ => None,
                };

                rows.push(MetricCompareRow {
                    label,
                    section,
                    suffix,
                    values,
                    delta,
                    avg,
                    has_sign_flip,
                    sign_delta_pct,
                });
            }
        };

        #[cfg(feature = "archived_micro_charts")]
        ingest_descs(&[
            ("Spread", 0, " bps", |p| p.spread_bps),
            ("Cap", 0, "M", |p| {
                p.total_capacity_rub.map(|v| v / 1_000_000.0)
            }),
            ("Bid%", 0, "%", |p| p.bid_capacity_share.map(|v| v * 100.0)),
            ("Slip", 0, " bps", |p| p.expected_slippage_bps),
            ("VPIN", 1, "", |p| p.vpin),
            ("Press", 1, "", |p| p.pressure_score),
            ("Imb L1", 1, "", |p| p.imbalance_top1),
            ("Tox", 1, "", |p| p.toxicity_proxy),
            ("OBI vel", 1, "", |p| p.obi_velocity),
            ("Depth vel", 1, "", |p| p.depth_velocity),
            ("Sym", 1, "", |p| p.symmetry_ratio),
            ("RSI", 2, "", |p| p.rsi_14),
            ("MACD line", 2, "", |p| p.macd_line),
            ("MACD hist", 2, "", |p| p.macd_histogram),
            ("Z-Score", 2, "", |p| p.mid_zscore),
            ("VRange%", 2, "%", |p| p.vol_range_pct),
            ("Ice bid", 3, "", |p| p.iceberg_bid),
            ("Ice ask", 3, "", |p| p.iceberg_ask),
            ("Refill/s", 3, "/s", |p| p.iceberg_refill_rate),
        ]);
        #[cfg(not(feature = "archived_micro_charts"))]
        ingest_descs(&[
            ("RSI", 2, "", |p| p.rsi_14),
            ("MACD line", 2, "", |p| p.macd_line),
            ("MACD hist", 2, "", |p| p.macd_histogram),
            ("Z-Score", 2, "", |p| p.mid_zscore),
            ("VRange%", 2, "%", |p| p.vol_range_pct),
        ]);

        MetricsComparePanel {
            n_candles: n,
            candle_times,
            close_values,
            price_delta_pct,
            span_secs,
            rows,
        }
    }

    /// Renders the contents of the floating Metrics Compare Window.
    fn render_compare_panel(
        ui: &mut egui::Ui,
        panel: &MetricsComparePanel,
        display_mode: &crate::time_display::DisplayTimezone,
    ) {
        use crate::time_display::format_display_time;

        let n = panel.n_candles;
        if n == 0 {
            ui.label("Нет данных");
            return;
        }

        const DIM: egui::Color32 = egui::Color32::from_rgb(120, 130, 145);
        const SZ: f32 = 11.0;

        // ── Header: time span + price change ──────────────────────────────
        ui.horizontal(|ui| {
            let first_t = panel.candle_times.first().map(String::as_str).unwrap_or("");
            let last_t = panel.candle_times.last().map(String::as_str).unwrap_or("");
            ui.label(
                egui::RichText::new(format!(
                    "{} → {}",
                    format_display_time(first_t, display_mode),
                    format_display_time(last_t, display_mode),
                ))
                .color(egui::Color32::WHITE)
                .size(SZ),
            );
            ui.label(
                egui::RichText::new(format!("  {} свечей", n))
                    .color(DIM)
                    .size(SZ),
            );
        });

        if let Some(dpct) = panel.price_delta_pct {
            let sign = if dpct >= 0.0 { "+" } else { "" };
            let color = if dpct >= 0.0 {
                egui::Color32::from_rgb(80, 200, 100)
            } else {
                egui::Color32::from_rgb(220, 80, 80)
            };
            ui.label(
                egui::RichText::new(format!("Δ цена: {sign}{dpct:.3}%"))
                    .color(color)
                    .size(SZ),
            );
        }

        ui.separator();

        let small_range = n <= 5;

        if small_range {
            // ── Chain view: label | val₁ → val₂ → … ──────────────────────
            egui::Grid::new("mcp_chain")
                .num_columns(2)
                .striped(true)
                .spacing([8.0, 2.0])
                .show(ui, |ui| {
                    // Time row
                    ui.label(egui::RichText::new("Time").color(DIM).size(SZ));
                    let times_str = panel
                        .candle_times
                        .iter()
                        .map(|t| {
                            let s = format_display_time(t, display_mode);
                            // keep only HH:MM:SS
                            s.splitn(2, ' ').last().unwrap_or(&s).to_string()
                        })
                        .collect::<Vec<_>>()
                        .join(" → ");
                    ui.label(
                        egui::RichText::new(times_str)
                            .color(egui::Color32::WHITE)
                            .size(SZ),
                    );
                    ui.end_row();

                    // Close row
                    ui.label(egui::RichText::new("Close").color(DIM).size(SZ));
                    let close_str = panel
                        .close_values
                        .iter()
                        .map(|v| format!("{v:.2}"))
                        .collect::<Vec<_>>()
                        .join(" → ");
                    ui.label(
                        egui::RichText::new(close_str)
                            .color(egui::Color32::from_rgb(220, 225, 235))
                            .size(SZ),
                    );
                    ui.end_row();

                    let mut last_section: u8 = 255;
                    for row in &panel.rows {
                        // Section separator
                        if row.section != last_section {
                            last_section = row.section;
                            let (sec_name, sec_color) = Self::section_style(row.section);
                            ui.label(
                                egui::RichText::new(format!("── {sec_name}"))
                                    .color(sec_color)
                                    .size(SZ - 0.5)
                                    .strong(),
                            );
                            ui.label("");
                            ui.end_row();
                        }

                        ui.label(egui::RichText::new(row.label).color(DIM).size(SZ));

                        let chain = row
                            .values
                            .iter()
                            .map(|v| match v {
                                Some(f) => format!("{f:.2}{}", row.suffix),
                                None => "—".to_string(),
                            })
                            .collect::<Vec<_>>()
                            .join(" → ");

                        let text_color = Self::delta_color(row);
                        ui.label(egui::RichText::new(chain).color(text_color).size(SZ));
                        ui.end_row();
                    }
                });
        } else {
            // ── Table view: Metric | First | Last | Δ | Avg ───────────────
            egui::Grid::new("mcp_table")
                .num_columns(5)
                .striped(true)
                .spacing([10.0, 2.0])
                .show(ui, |ui| {
                    for hdr in ["Метрика", "First", "Last", "Δ", "Avg"] {
                        ui.label(egui::RichText::new(hdr).color(DIM).size(SZ).strong());
                    }
                    ui.end_row();

                    // Time row
                    let first_t = format_display_time(
                        panel.candle_times.first().map(String::as_str).unwrap_or(""),
                        display_mode,
                    );
                    let last_t = format_display_time(
                        panel.candle_times.last().map(String::as_str).unwrap_or(""),
                        display_mode,
                    );
                    let span_label = if panel.span_secs < 60 {
                        format!("{}s", panel.span_secs)
                    } else if panel.span_secs < 3600 {
                        format!("{}m", panel.span_secs / 60)
                    } else {
                        format!("{:.1}h", panel.span_secs as f64 / 3600.0)
                    };
                    ui.label(egui::RichText::new("Time").color(DIM).size(SZ));
                    ui.label(
                        egui::RichText::new(first_t)
                            .color(egui::Color32::WHITE)
                            .size(SZ),
                    );
                    ui.label(
                        egui::RichText::new(last_t)
                            .color(egui::Color32::WHITE)
                            .size(SZ),
                    );
                    ui.label(egui::RichText::new(span_label).color(DIM).size(SZ));
                    ui.label(egui::RichText::new("").size(SZ));
                    ui.end_row();

                    // Close row
                    let fc = panel.close_values.first().copied().unwrap_or(0.0);
                    let lc = panel.close_values.last().copied().unwrap_or(0.0);
                    let dpct_str = panel
                        .price_delta_pct
                        .map(|d| format!("{:+.3}%", d))
                        .unwrap_or_default();
                    let dpct_color = panel
                        .price_delta_pct
                        .map(|d| {
                            if d >= 0.0 {
                                egui::Color32::from_rgb(80, 200, 100)
                            } else {
                                egui::Color32::from_rgb(220, 80, 80)
                            }
                        })
                        .unwrap_or(DIM);
                    ui.label(egui::RichText::new("Close").color(DIM).size(SZ));
                    ui.label(egui::RichText::new(format!("{fc:.2}")).size(SZ));
                    ui.label(egui::RichText::new(format!("{lc:.2}")).size(SZ));
                    ui.label(egui::RichText::new(dpct_str).color(dpct_color).size(SZ));
                    ui.label(egui::RichText::new("").size(SZ));
                    ui.end_row();

                    let mut last_section: u8 = 255;
                    for row in &panel.rows {
                        if row.section != last_section {
                            last_section = row.section;
                            let (sec_name, sec_color) = Self::section_style(row.section);
                            ui.label(
                                egui::RichText::new(format!("── {sec_name}"))
                                    .color(sec_color)
                                    .size(SZ - 0.5)
                                    .strong(),
                            );
                            for _ in 0..4 {
                                ui.label("");
                            }
                            ui.end_row();
                        }

                        let first_val = row.values.iter().find_map(|v| *v);
                        let last_val = row.values.iter().rev().find_map(|v| *v);
                        let fmt = |v: Option<f64>| {
                            v.map(|f| format!("{f:.2}{}", row.suffix))
                                .unwrap_or_else(|| "—".to_string())
                        };
                        let delta_str = row
                            .delta
                            .map(|d| format!("{:+.2}{}", d, row.suffix))
                            .unwrap_or_else(|| "—".to_string());
                        let avg_str = row
                            .avg
                            .map(|a| format!("{a:.2}{}", row.suffix))
                            .unwrap_or_default();

                        let text_color = Self::delta_color(row);

                        ui.label(egui::RichText::new(row.label).color(DIM).size(SZ));
                        ui.label(egui::RichText::new(fmt(first_val)).size(SZ));
                        ui.label(egui::RichText::new(fmt(last_val)).size(SZ));
                        ui.label(egui::RichText::new(delta_str).color(text_color).size(SZ));
                        ui.label(egui::RichText::new(avg_str).color(DIM).size(SZ));
                        ui.end_row();
                    }
                });
        }

        ui.add_space(4.0);
        ui.label(
            egui::RichText::new("Ctrl+Shift+drag для нового выделения · Esc или ✕ чтобы закрыть")
                .color(DIM)
                .size(9.5)
                .italics(),
        );
    }

    /// Returns (section_name, section_color) for a given section id.
    fn section_style(section: u8) -> (&'static str, egui::Color32) {
        match section {
            0 => ("LIQ", egui::Color32::from_rgb(100, 180, 255)),
            1 => ("MICRO", egui::Color32::from_rgb(255, 160, 60)),
            2 => ("TECH", egui::Color32::from_rgb(120, 220, 120)),
            3 => ("ANOM", egui::Color32::from_rgb(255, 80, 120)),
            _ => ("", egui::Color32::GRAY),
        }
    }

    /// Returns the display color for a metric row based on its delta significance.
    fn delta_color(row: &MetricCompareRow) -> egui::Color32 {
        if row.has_sign_flip {
            return egui::Color32::from_rgb(220, 80, 80);
        }
        if let Some(pct) = row.sign_delta_pct {
            if pct.abs() >= 20.0 {
                return egui::Color32::from_rgb(255, 160, 60);
            }
        }
        if row.delta.map(|d| d.abs()).unwrap_or(0.0) < f64::EPSILON {
            return egui::Color32::from_rgb(100, 108, 120);
        }
        egui::Color32::from_rgb(200, 210, 220)
    }
}

#[derive(Clone)]
struct RiskCalcState {
    account_size_rub: f64,
    risk_pct: f64,
    account_input: String,
    risk_input: String,
    slippage_bps: f64,
    slippage_input: String,
}

impl Default for RiskCalcState {
    fn default() -> Self {
        Self {
            account_size_rub: 500_000.0,
            risk_pct: 1.0,
            account_input: "500000".to_string(),
            risk_input: "1.0".to_string(),
            slippage_bps: 5.0,
            slippage_input: "5".to_string(),
        }
    }
}

#[cfg(test)]
mod flow_apx_tests {
    use super::*;
    use crate::models::Candle;

    fn synth_candle(buy: f64, sell: f64) -> Candle {
        Candle {
            time: "2020-01-01 00:00:00".to_string(),
            open: 100.0,
            high: 101.0,
            low: 99.0,
            close: 100.5,
            volume: buy + sell,
            depth_snapshot: None,
            ofi_sum: 0.0,
            buy_vol_sum: buy,
            sell_vol_sum: sell,
            avg_spread_bps: 0.0,
            is_closed: true,
        }
    }

    #[test]
    fn candle_flow_delta_sign() {
        let c = synth_candle(80.0, 20.0);
        assert!((candle_flow_delta(&c) - 60.0).abs() < 1e-9);
        let c2 = synth_candle(10.0, 10.0);
        assert!(candle_flow_delta(&c2).abs() < 1e-9);
    }

    #[test]
    fn causal_max_abs_flow_deltas_monotone_and_no_future_leak() {
        let v = vec![
            synth_candle(50.0, 50.0),
            synth_candle(100.0, 0.0),
            synth_candle(0.0, 40.0),
        ];
        let m = causal_max_abs_flow_deltas(&v);
        assert_eq!(m.len(), 3);
        assert!(m[0] <= m[1]);
        assert!(m[1] <= m[2]);
        assert!((m[1] - 100.0).abs() < 1e-9);
        assert!((m[2] - 100.0).abs() < 1e-9);
    }

    #[test]
    fn flow_delta_bar_width_ratio_linear() {
        assert!((flow_delta_bar_width_ratio(50.0, 100.0, false) - 0.5).abs() < 1e-5);
        assert!((flow_delta_bar_width_ratio(100.0, 100.0, false) - 1.0).abs() < 1e-5);
        assert_eq!(flow_delta_bar_width_ratio(0.0, 100.0, false), 0.0);
    }

    #[test]
    fn flow_delta_bar_log_boosts_small_delta_vs_huge_max() {
        let lin = flow_delta_bar_width_ratio(100.0, 1e9, false);
        let lg = flow_delta_bar_width_ratio(100.0, 1e9, true);
        assert!(lg > lin);
    }

    #[test]
    fn flow_delta_is_neutral_near_balance() {
        assert!(flow_delta_is_neutral(0.0, 1_000.0, 1_000.0));
        assert!(!flow_delta_is_neutral(10.0, 1_000.0, 990.0));
    }
}

#[cfg(test)]
mod price_bounds_tests {
    use super::CandleChart;

    #[test]
    fn sanitize_reorders_inverted_float_pair() {
        let r = CandleChart::sanitize_price_bounds(1013.1743_f32, 1013.17426_f32);
        assert!(*r.start() <= *r.end());
        assert!((*r.end() - *r.start()).is_finite());
    }

    #[test]
    fn clamp_price_accepts_inverted_bounds_without_panic() {
        let p = CandleChart::clamp_price_to_bounds(1013.17_f32, 1013.1743_f32, 1013.17426_f32);
        assert!(p.is_finite());
        assert_eq!(p, 1013.17426_f32);
    }

    #[test]
    fn fractional_index_interpolates_between_two_candles() {
        use super::fractional_index_for_time_ms;
        use crate::models::Candle;
        use chrono::TimeZone;
        let culled = vec![
            Candle {
                time: "2024-01-01 10:00:00".to_string(),
                open: 1.0,
                high: 1.0,
                low: 1.0,
                close: 1.0,
                volume: 0.0,
                depth_snapshot: None,
                ofi_sum: 0.0,
                buy_vol_sum: 0.0,
                sell_vol_sum: 0.0,
                avg_spread_bps: 0.0,
                is_closed: true,
            },
            Candle {
                time: "2024-01-01 11:00:00".to_string(),
                open: 1.0,
                high: 1.0,
                low: 1.0,
                close: 1.0,
                volume: 0.0,
                depth_snapshot: None,
                ofi_sum: 0.0,
                buy_vol_sum: 0.0,
                sell_vol_sum: 0.0,
                avg_spread_bps: 0.0,
                is_closed: true,
            },
        ];
        let t_mid = chrono::Utc
            .with_ymd_and_hms(2024, 1, 1, 10, 30, 0)
            .unwrap()
            .timestamp_millis();
        let f = fractional_index_for_time_ms(&culled, t_mid).expect("midpoint");
        assert!((f - 0.5).abs() < 0.01, "got {f}");
    }

    /// Регрессия: при узкой свече `candle_x + candle_w - bar_w` может оказаться чуть меньше `candle_x` (f32).
    #[cfg(feature = "archived_micro_charts")]
    #[test]
    fn flow_delta_bar_left_does_not_panic_when_x_bounds_invert() {
        let candle_x = 1013.1743_f32;
        let candle_w = 0.35_f32;
        let bar_w = (candle_w * 0.28_f32)
            .max(super::FLOW_MIN_BAR_PX)
            .min(candle_w);
        let wick_x = candle_x + candle_w * 0.5;
        let left = CandleChart::clamp_flow_delta_bar_left(wick_x, bar_w, candle_x, candle_w);
        assert!(left.is_finite());
    }
}

#[cfg(all(test, feature = "archived_micro_charts"))]
mod micro_overlay_cluster_tests {
    use super::{cluster_micro_level_buckets, micro_cluster_bucket_key};

    #[test]
    fn bucket_key_merges_close_prices() {
        assert_eq!(
            micro_cluster_bucket_key(100.03, 0.1),
            micro_cluster_bucket_key(100.08, 0.1)
        );
    }

    #[test]
    fn cluster_keeps_latest_time_in_bucket() {
        let v = vec![(100.0, 10_i64), (100.04, 5_i64)];
        let out = cluster_micro_level_buckets(&v, 0.1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, 10);
        assert!((out[0].0 - 100.0).abs() < 1e-9);
    }

    #[test]
    fn cluster_separates_far_prices() {
        let v = vec![(100.0, 1_i64), (200.0, 2_i64)];
        let out = cluster_micro_level_buckets(&v, 0.1);
        assert_eq!(out.len(), 2);
    }
}

#[cfg(test)]
mod chart_gutter_tests {
    use super::{main_candle_grid_geometry, CANDLE_PITCH, LEFT_GUTTER_CANDLE_SLOTS};

    #[test]
    fn gutter_shifts_first_candle_right_by_n_slots() {
        let chart_w = 850.0;
        let left = 10.0;
        let n = 100_usize;
        let g = LEFT_GUTTER_CANDLE_SLOTS as f32;
        let pitch = chart_w / (n as f32 + g);
        let (p, sx) = main_candle_grid_geometry(chart_w, left, n);
        assert!((p - pitch).abs() < 1e-4);
        assert!((sx - (left + g * pitch)).abs() < 1e-4);
    }

    #[test]
    fn empty_candles_falls_back_to_fixed_pitch_and_rect_left() {
        let (p, sx) = main_candle_grid_geometry(800.0, 5.0, 0);
        assert_eq!(p, CANDLE_PITCH);
        assert_eq!(sx, 5.0);
    }
}

#[cfg(test)]
mod horizontal_whitespace_tests {
    use super::{Candle, CandleChart, CandleChartState};

    fn state() -> CandleChartState {
        CandleChartState {
            visible_count: 50,
            pan_offset_candles: 0,
            pan_accumulator: 0.0,
            right_whitespace_px: 0.0,
            ..Default::default()
        }
    }

    #[test]
    fn live_edge_negative_delta_grows_whitespace_capped() {
        let mut s = state();
        let pitch = 10.0;
        let max_ws = 100.0;
        let (rem, toward_older, toward_newer) =
            CandleChart::consume_horizontal_pan_delta(&mut s, -250.0, pitch, 100, max_ws);
        assert!((s.right_whitespace_px - 100.0).abs() < 1.0);
        assert!(!toward_older && !toward_newer);
        assert!(rem < 0.0);
    }

    #[test]
    fn whitespace_consumed_before_pan_older() {
        let mut s = state();
        s.right_whitespace_px = 25.0;
        let pitch = 10.0;
        let (rem, o, _n) =
            CandleChart::consume_horizontal_pan_delta(&mut s, 50.0, pitch, 100, 200.0);
        assert!(
            (s.right_whitespace_px - 0.0).abs() < 0.01,
            "ws={}",
            s.right_whitespace_px
        );
        assert_eq!(s.pan_offset_candles, 2);
        assert!(o);
        assert!((rem - 5.0).abs() < 1e-2, "rem={rem}");
    }

    #[test]
    fn small_window_price_range_caps_outlier_wick() {
        let c1 = Candle {
            time: "2024-06-01T10:00:00Z".to_string(),
            open: 100.0,
            high: 100.5,
            low: 99.5,
            close: 100.2,
            volume: 1.0,
            depth_snapshot: None,
            ofi_sum: 0.0,
            buy_vol_sum: 0.0,
            sell_vol_sum: 0.0,
            avg_spread_bps: 0.0,
            is_closed: true,
        };
        let c2 = Candle {
            time: "2024-06-01T11:00:00Z".to_string(),
            open: 100.0,
            high: 500.0,
            low: 99.0,
            close: 100.1,
            volume: 1.0,
            depth_snapshot: None,
            ofi_sum: 0.0,
            buy_vol_sum: 0.0,
            sell_vol_sum: 0.0,
            avg_spread_bps: 0.0,
            is_closed: true,
        };
        let r = CandleChart::price_range_for_test(&[c1, c2]);
        assert!(*r.end() < 200.0, "hi={}", r.end());
    }
}

#[cfg(test)]
mod pan_offset_for_trade_tests {
    use super::pan_offset_for_trade_time_ms;
    use crate::models::Candle;
    use chrono::TimeZone;

    fn candle_at_hour(h: u32) -> Candle {
        let t = chrono::Utc.with_ymd_and_hms(2024, 6, 1, h, 0, 0).unwrap();
        Candle {
            time: t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            open: 1.0,
            high: 1.0,
            low: 1.0,
            close: 1.0,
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
    fn pan_puts_target_candle_in_window() {
        let candles: Vec<Candle> = (0..10_u32).map(candle_at_hour).collect();
        let ms = chrono::Utc
            .with_ymd_and_hms(2024, 6, 1, 2, 0, 0)
            .unwrap()
            .timestamp_millis();
        let pan = pan_offset_for_trade_time_ms(&candles, 5, ms).unwrap();
        assert_eq!(pan, 5);
    }
}
