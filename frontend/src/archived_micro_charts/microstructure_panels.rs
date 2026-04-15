use crate::models::Candle;
use crate::time_display::{format_display_time_short, DisplayTimezone};
use crate::ui::pressure_viewport::{
    causal_pressure_z, pressure_score_series, viewport_stat_window_bars, CausalPressureZ,
};
use eframe::egui;

const PANEL_HEIGHT: f32 = 60.0;
const ICEBERG_PANEL_HEIGHT: f32 = 40.0;
/// Верх: spread + slip (bps), низ: capacity (₽) + depth@50bps (объём).
const LIQUIDITY_PANEL_HEIGHT: f32 = 72.0;
const LIQUIDITY_SUB_H: f32 = 34.0;
const COLOR_SPREAD_LINE: egui::Color32 = egui::Color32::from_rgb(120, 190, 255);
const COLOR_SLIP_LINE: egui::Color32 = egui::Color32::from_rgb(255, 170, 80);
const COLOR_CAP_LINE: egui::Color32 = egui::Color32::from_rgb(140, 220, 140);
const COLOR_DEPTH_LINE: egui::Color32 = egui::Color32::from_rgb(200, 140, 255);
const COLOR_FRAGILE: egui::Color32 = egui::Color32::from_rgb(255, 220, 60);
const ZERO_LINE_COLOR: egui::Color32 = egui::Color32::from_rgb(80, 84, 92);
const OFI_POS_COLOR: egui::Color32 = egui::Color32::from_rgb(0, 200, 100);
const OFI_NEG_COLOR: egui::Color32 = egui::Color32::from_rgb(220, 60, 60);
const DELTA_COLOR: egui::Color32 = egui::Color32::from_rgb(100, 180, 255);
/// Линия VPIN — не зелёный/красный pressure/OFI (фаза 4 / сценарии).
const COLOR_VPIN_LINE: egui::Color32 = egui::Color32::from_rgb(168, 130, 255);
const COLOR_TOX_LINE: egui::Color32 = egui::Color32::from_rgb(230, 145, 55);
const VPIN_TOX_PANEL_HEIGHT: f32 = 58.0;

const OFI_HOVER_DETAIL: &[&str] = &[
    "OFI: сдвиг ликвидности между снапшотами стакана.",
    "Шкала зависит от агрегации; сравнение — внутри тикера и окна.",
];
const PRESSURE_HOVER_DETAIL: &[&str] = &[
    "Pressure score — агрессия/поток в бакете (отдельно от Imb. L1).",
    "Масштаб как в данных пайплайна; не спред и не объём сделок.",
];

const EVENT_STRIP_HEIGHT: f32 = 14.0;
/// Полоса сегментов реплея (вход→выход), выше event strip.
pub const REPLAY_POSITION_STRIP_HEIGHT: f32 = 18.0;
const COLOR_ICEBERG_BID: egui::Color32 = egui::Color32::from_rgb(0, 200, 100);
const COLOR_ICEBERG_ASK: egui::Color32 = egui::Color32::from_rgb(220, 60, 60);
const COLOR_WALL_BID: egui::Color32 = egui::Color32::from_rgb(0, 255, 136);
const COLOR_WALL_ASK: egui::Color32 = egui::Color32::from_rgb(255, 68, 102);
const COLOR_SPOOF: egui::Color32 = egui::Color32::from_rgb(255, 215, 0);
const COLOR_DIRTY: egui::Color32 = egui::Color32::from_rgb(120, 120, 120);

#[inline]
fn with_panel_trust(c: egui::Color32, panel_trust: f32) -> egui::Color32 {
    c.gamma_multiply(panel_trust.clamp(0.38, 1.0))
}

fn pressure_hover_extras(current: f64, cz: &CausalPressureZ) -> Vec<String> {
    let mut v: Vec<String> = PRESSURE_HOVER_DETAIL
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    v.push(format!("сырое {:.4}", current));
    v.push(format!(
        "μ/σ по прошлым {} барам: {:.4} / {:.4} (окно ≤{})",
        cz.n_prior, cz.mean_prior, cz.std_prior, cz.window_cap
    ));
    if cz.insufficient_history {
        v.push("разогрев: для z нужно ≥2 прошлых значения".to_string());
    } else if cz.flat_variance {
        v.push("σ≈0 в окне — z=0".to_string());
    } else if let Some(z) = cz.z {
        v.push(format!("z (причинный) {:+.2}", z));
    }
    v.push("поток в бакете, не прогноз исхода".to_string());
    v
}

pub struct MicrostructurePanels;

impl MicrostructurePanels {
    /// Renders OFI bar chart + Cumulative Delta line chart below the candle chart.
    /// Returns Some(candle_time) if user clicked a bar (for timeline jump).
    pub fn show(
        ui: &mut egui::Ui,
        candles: &[Candle],
        effective_pitch: f32,
        start_x: f32,
        effective_candle_width: f32,
        display_mode: &DisplayTimezone,
        candle_interval_secs: u32,
        panel_trust: f32,
    ) -> Option<String> {
        if candles.is_empty() {
            return None;
        }

        let mut clicked_time: Option<String> = None;

        clicked_time = clicked_time.or_else(|| {
            Self::render_liquidity_time_panel(
                ui,
                candles,
                effective_pitch,
                start_x,
                effective_candle_width,
                display_mode,
                panel_trust,
            )
        });

        ui.add_space(2.0);

        // --- OFI Panel ---
        let ofi_values: Vec<f64> = candles.iter().map(|c| c.ofi_sum).collect();
        let ofi_has_data = ofi_values.iter().any(|&v| v.abs() > f64::EPSILON);

        clicked_time = clicked_time.or_else(|| {
            Self::render_bar_panel(
                ui,
                candles,
                &ofi_values,
                if ofi_has_data {
                    "OFI"
                } else {
                    "OFI (нет данных в этом окне)"
                },
                OFI_POS_COLOR,
                OFI_NEG_COLOR,
                effective_pitch,
                start_x,
                effective_candle_width,
                display_mode,
                OFI_HOVER_DETAIL,
                panel_trust,
            )
        });

        ui.add_space(2.0);

        // --- Pressure score (отдельно от imbalance L1) ---
        let pressure_opts: Vec<Option<f64>> = candles
            .iter()
            .map(|c| c.depth_snapshot.as_ref().and_then(|s| s.pressure_score))
            .collect();
        let pressure_has_data = pressure_opts.iter().any(|v| v.is_some());
        let pressure_series = pressure_score_series(candles);
        let stat_w = viewport_stat_window_bars(candle_interval_secs);

        clicked_time = clicked_time.or_else(|| {
            Self::render_optional_bar_panel(
                ui,
                candles,
                &pressure_opts,
                if pressure_has_data {
                    "Pressure score (агрессия/поток)"
                } else {
                    "Pressure score (нет данных в этом окне)"
                },
                egui::Color32::from_rgb(0, 200, 100),
                egui::Color32::from_rgb(220, 60, 60),
                effective_pitch,
                start_x,
                effective_candle_width,
                display_mode,
                |idx, val| {
                    causal_pressure_z(&pressure_series, idx, stat_w)
                        .map(|cz| pressure_hover_extras(val, &cz))
                },
                panel_trust,
            )
        });

        ui.add_space(2.0);

        let imb_opts: Vec<Option<f64>> = candles
            .iter()
            .map(|c| c.depth_snapshot.as_ref().and_then(|s| s.imbalance_top1))
            .collect();
        let imb_has = imb_opts.iter().any(|v| v.is_some());

        clicked_time = clicked_time.or_else(|| {
            Self::render_optional_bar_panel(
                ui,
                candles,
                &imb_opts,
                if imb_has {
                    "Imb. L1 (перекос лучшего уровня, −1…1)"
                } else {
                    "Imb. L1 (нет данных в этом окне)"
                },
                egui::Color32::from_rgb(0, 200, 100),
                egui::Color32::from_rgb(220, 60, 60),
                effective_pitch,
                start_x,
                effective_candle_width,
                display_mode,
                |_, val| Some(vec![format!("сырое {:.4} (не pressure_score)", val)]),
                panel_trust,
            )
        });

        ui.add_space(2.0);

        clicked_time = clicked_time.or_else(|| {
            Self::render_vpin_toxicity_panel(
                ui,
                candles,
                effective_pitch,
                start_x,
                effective_candle_width,
                display_mode,
                panel_trust,
            )
        });

        clicked_time
    }

    /// Панель ликвидности во времени: spread + expected slippage (bps, с усечением выбросов),
    /// total capacity (₽) и depth@50bps; разрывы при отсутствии точки; маркер «хрупкий рынок».
    pub fn render_liquidity_time_panel(
        ui: &mut egui::Ui,
        candles: &[Candle],
        effective_pitch: f32,
        start_x: f32,
        effective_candle_width: f32,
        display_mode: &DisplayTimezone,
        panel_trust: f32,
    ) -> Option<String> {
        if candles.is_empty() {
            return None;
        }

        let n = candles.len();
        let spread: Vec<Option<f64>> = candles
            .iter()
            .map(|c| c.depth_snapshot.as_ref().and_then(|s| s.spread_bps))
            .collect();
        let slip: Vec<Option<f64>> = candles
            .iter()
            .map(|c| {
                c.depth_snapshot
                    .as_ref()
                    .and_then(|s| s.expected_slippage_bps)
            })
            .collect();
        let depth: Vec<Option<f64>> = candles
            .iter()
            .map(|c| c.depth_snapshot.as_ref().and_then(|s| s.depth_50_bps))
            .collect();
        let cap: Vec<Option<f64>> = candles
            .iter()
            .map(|c| {
                c.depth_snapshot.as_ref().and_then(|s| {
                    let bid = s.bid_capacity_rub.unwrap_or(0.0);
                    let ask = s.ask_capacity_rub.unwrap_or(0.0);
                    if bid > 0.0 || ask > 0.0 {
                        Some(bid + ask)
                    } else {
                        s.total_capacity_rub.filter(|&v| v.is_finite() && v > 0.0)
                    }
                })
            })
            .collect();

        let has_any = spread.iter().any(|x| x.is_some())
            || slip.iter().any(|x| x.is_some())
            || depth.iter().any(|x| x.is_some())
            || cap.iter().any(|x| x.is_some());

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), LIQUIDITY_PANEL_HEIGHT),
            egui::Sense::click(),
        );
        let full_rect = response.rect;
        painter.rect_filled(full_rect, 0.0, egui::Color32::from_rgb(16, 18, 22));

        if !has_any {
            painter.text(
                full_rect.center(),
                egui::Align2::CENTER_CENTER,
                "Liq (нет данных в этом окне)",
                egui::FontId::proportional(9.0),
                egui::Color32::from_rgb(80, 84, 92),
            );
            return None;
        }

        let upper = egui::Rect::from_min_max(
            full_rect.left_top(),
            egui::pos2(full_rect.right(), full_rect.top() + LIQUIDITY_SUB_H),
        );
        let lower = egui::Rect::from_min_max(
            egui::pos2(full_rect.left(), full_rect.top() + LIQUIDITY_SUB_H + 2.0),
            full_rect.right_bottom(),
        );
        painter.line_segment(
            [
                egui::pos2(full_rect.left(), full_rect.top() + LIQUIDITY_SUB_H + 1.0),
                egui::pos2(full_rect.right(), full_rect.top() + LIQUIDITY_SUB_H + 1.0),
            ],
            egui::Stroke::new(1.0, ZERO_LINE_COLOR),
        );

        painter.text(
            egui::pos2(full_rect.left() + 4.0, full_rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            "Liq · slip ~100k₽/сторона (как в metrics) · график ≠ вероятность сигнала",
            egui::FontId::proportional(8.5),
            egui::Color32::from_rgb(130, 138, 148),
        );

        let bps_samples: Vec<f64> = spread
            .iter()
            .chain(slip.iter())
            .filter_map(|&x| x)
            .filter(|v| v.is_finite())
            .collect();
        let clip_bps = Self::clip_upper(&bps_samples, 0.95, 2.5, 3.0);
        let mut bps_clipped_idx: std::collections::HashSet<usize> =
            std::collections::HashSet::new();
        Self::draw_optional_lines(
            &painter,
            n,
            &spread,
            start_x,
            effective_pitch,
            effective_candle_width,
            upper,
            0.0,
            clip_bps,
            clip_bps,
            with_panel_trust(COLOR_SPREAD_LINE, panel_trust),
            &mut bps_clipped_idx,
        );
        Self::draw_optional_lines(
            &painter,
            n,
            &slip,
            start_x,
            effective_pitch,
            effective_candle_width,
            upper,
            0.0,
            clip_bps,
            clip_bps,
            with_panel_trust(COLOR_SLIP_LINE, panel_trust),
            &mut bps_clipped_idx,
        );

        let cap_samples: Vec<f64> = cap
            .iter()
            .filter_map(|&x| x)
            .filter(|v| v.is_finite())
            .collect();
        let depth_samples: Vec<f64> = depth
            .iter()
            .filter_map(|&x| x)
            .filter(|v| v.is_finite())
            .collect();
        let clip_cap = Self::clip_upper(&cap_samples, 0.95, 2.0, 1.0);
        let clip_depth = Self::clip_upper(&depth_samples, 0.95, 2.0, 1.0);
        let mut cap_clipped: std::collections::HashSet<usize> = std::collections::HashSet::new();
        let mut depth_clipped: std::collections::HashSet<usize> = std::collections::HashSet::new();
        Self::draw_optional_lines(
            &painter,
            n,
            &cap,
            start_x,
            effective_pitch,
            effective_candle_width,
            lower,
            0.0,
            clip_cap,
            clip_cap,
            with_panel_trust(COLOR_CAP_LINE, panel_trust),
            &mut cap_clipped,
        );
        Self::draw_optional_lines(
            &painter,
            n,
            &depth,
            start_x,
            effective_pitch,
            effective_candle_width,
            lower,
            0.0,
            clip_depth,
            clip_depth,
            with_panel_trust(COLOR_DEPTH_LINE, panel_trust),
            &mut depth_clipped,
        );

        let fragile = Self::fragile_flags(&spread, &depth);
        for (idx, &is_fragile) in fragile.iter().enumerate() {
            if !is_fragile {
                continue;
            }
            let xc = start_x + idx as f32 * effective_pitch + effective_candle_width * 0.5;
            if xc < full_rect.left() || xc > full_rect.right() {
                continue;
            }
            let tip = egui::pos2(xc, full_rect.top() + 5.0);
            let tri = [
                tip,
                egui::pos2(xc - 3.0, full_rect.top() + 11.0),
                egui::pos2(xc + 3.0, full_rect.top() + 11.0),
            ];
            painter.add(egui::Shape::convex_polygon(
                tri.to_vec(),
                with_panel_trust(COLOR_FRAGILE, panel_trust),
                egui::Stroke::NONE,
            ));
        }

        let mut clicked: Option<String> = None;
        let mut hovered: Option<usize> = None;
        for (idx, candle) in candles.iter().enumerate() {
            let x0 = start_x + idx as f32 * effective_pitch;
            if x0 + effective_candle_width < full_rect.left() || x0 > full_rect.right() {
                continue;
            }
            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    if pos.x >= x0 && pos.x < x0 + effective_pitch {
                        clicked = Some(candle.time.clone());
                    }
                }
            }
            if let Some(hp) = response.hover_pos() {
                if hp.x >= x0 && hp.x < x0 + effective_pitch && full_rect.contains(hp) {
                    hovered = Some(idx);
                }
            }
        }

        if let Some(idx) = hovered {
            let c = &candles[idx];
            let snap = c.depth_snapshot.as_ref();
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(egui::RichText::new("Ликвидность (UTC-бакет свечи)").strong());
                ui.label(
                    egui::RichText::new("Для сделок сверяйте спред/slip с бэктестом и комиссией.")
                        .size(10.0)
                        .color(egui::Color32::from_rgb(150, 160, 170)),
                );
                if let Some(s) = snap.and_then(|p| p.spread_bps) {
                    ui.label(format!("Spread: {:.2} bps", s));
                }
                if let Some(s) = snap.and_then(|p| p.expected_slippage_bps) {
                    let warn = if bps_clipped_idx.contains(&idx) {
                        " ⚠ усечено на шкале"
                    } else {
                        ""
                    };
                    ui.label(format!("Slip (≈100k₽/side): {:.2} bps{}", s, warn));
                }
                if let Some(d) = snap.and_then(|p| p.depth_50_bps) {
                    let warn = if depth_clipped.contains(&idx) {
                        " ⚠ усечено на шкале"
                    } else {
                        ""
                    };
                    ui.label(format!("Depth@50bps (объём): {:.0}{}", d, warn));
                }
                if let Some(s) = snap {
                    let bid = s.bid_capacity_rub.unwrap_or(0.0);
                    let ask = s.ask_capacity_rub.unwrap_or(0.0);
                    if bid > 0.0 || ask > 0.0 {
                        let w = if cap_clipped.contains(&idx) {
                            " ⚠ усечено на шкале"
                        } else {
                            ""
                        };
                        ui.label(format!("Cap bid+ask: {:.0} ₽{}", bid + ask, w));
                    } else if let Some(t) = s.total_capacity_rub.filter(|v| *v > 0.0) {
                        let w = if cap_clipped.contains(&idx) {
                            " ⚠ усечено на шкале"
                        } else {
                            ""
                        };
                        ui.label(format!("Cap: {:.0} ₽{}", t, w));
                    }
                }
                if fragile.get(idx).copied().unwrap_or(false) {
                    ui.label(
                        egui::RichText::new("⚠ Хрупкий рынок: узкий спред при тонкой глубине")
                            .color(COLOR_FRAGILE),
                    );
                }
                ui.label(
                    egui::RichText::new(format_display_time_short(&c.time, display_mode))
                        .size(10.0)
                        .color(egui::Color32::from_rgb(150, 160, 170)),
                );
            });
        }

        clicked
    }

    fn clip_upper(samples: &[f64], quantile: f64, headroom: f64, floor: f64) -> f64 {
        if samples.is_empty() {
            return floor;
        }
        let mut s = samples.to_vec();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let qi = ((s.len() - 1) as f64 * quantile).round() as usize;
        let qv = s[qi.min(s.len() - 1)];
        (qv * headroom).max(floor)
    }

    /// Линии только между соседними свечами с обеими точками; без интерполяции через пропуски.
    fn draw_optional_lines(
        painter: &egui::Painter,
        n: usize,
        values: &[Option<f64>],
        start_x: f32,
        pitch: f32,
        candle_w: f32,
        rect: egui::Rect,
        vmin: f64,
        vmax: f64,
        clip_max: f64,
        color: egui::Color32,
        clipped_indices: &mut std::collections::HashSet<usize>,
    ) {
        let span = (vmax - vmin).max(1e-9);
        let to_y = |v: f64| -> f32 {
            let t = ((v.clamp(vmin, clip_max) - vmin) / span).clamp(0.0, 1.0);
            rect.bottom() - 2.0 - t as f32 * (rect.height() - 4.0).max(1.0)
        };
        let cx = |i: usize| -> f32 { start_x + i as f32 * pitch + candle_w / 2.0 };
        for i in 0..n.saturating_sub(1) {
            let (Some(a), Some(b)) = (
                values.get(i).copied().flatten(),
                values.get(i + 1).copied().flatten(),
            ) else {
                continue;
            };
            if !a.is_finite() || !b.is_finite() {
                continue;
            }
            if a > clip_max {
                clipped_indices.insert(i);
            }
            if b > clip_max {
                clipped_indices.insert(i + 1);
            }
            let p0 = egui::pos2(cx(i), to_y(a));
            let p1 = egui::pos2(cx(i + 1), to_y(b));
            painter.line_segment([p0, p1], egui::Stroke::new(1.25, color));
        }
    }

    fn fragile_flags(spread: &[Option<f64>], depth: &[Option<f64>]) -> Vec<bool> {
        let n = spread.len().min(depth.len());
        let mut joint: Vec<(f64, f64)> = Vec::new();
        for i in 0..n {
            if let (Some(s), Some(d)) = (spread[i], depth[i]) {
                if s.is_finite() && d.is_finite() && d > 0.0 && s > 0.0 {
                    joint.push((s, d));
                }
            }
        }
        let mut out = vec![false; n];
        if joint.len() < 8 {
            return out;
        }
        let mut ss: Vec<f64> = joint.iter().map(|x| x.0).collect();
        let mut dd: Vec<f64> = joint.iter().map(|x| x.1).collect();
        ss.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        dd.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let i25 = ((ss.len() - 1) as f64 * 0.25).round() as usize;
        let ps = ss[i25.min(ss.len() - 1)];
        let pd = dd[i25.min(dd.len() - 1)];
        for i in 0..n {
            if let (Some(s), Some(d)) = (spread[i], depth[i]) {
                if s.is_finite() && d.is_finite() && s <= ps && d <= pd && s < 18.0 {
                    out[i] = true;
                }
            }
        }
        out
    }

    fn render_bar_panel(
        ui: &mut egui::Ui,
        candles: &[Candle],
        values: &[f64],
        label: &str,
        pos_color: egui::Color32,
        neg_color: egui::Color32,
        effective_pitch: f32,
        start_x: f32,
        effective_candle_width: f32,
        display_mode: &DisplayTimezone,
        hover_detail: &[&str],
        panel_trust: f32,
    ) -> Option<String> {
        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), PANEL_HEIGHT),
            egui::Sense::click(),
        );
        let rect = response.rect;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(18, 20, 24));

        let max_abs = values.iter().map(|v| v.abs()).fold(0.0f64, f64::max);
        if max_abs < f64::EPSILON {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(9.0),
                egui::Color32::from_rgb(80, 84, 92),
            );
            return None;
        }

        // Zero line
        let zero_y = rect.center().y;
        painter.line_segment(
            [
                egui::pos2(rect.left(), zero_y),
                egui::pos2(rect.right(), zero_y),
            ],
            egui::Stroke::new(1.0, ZERO_LINE_COLOR),
        );

        // Label
        painter.text(
            egui::pos2(rect.left() + 4.0, rect.top() + 2.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::proportional(9.0),
            egui::Color32::from_rgb(150, 160, 170),
        );

        let mut clicked: Option<String> = None;
        let mut hovered_info: Option<(String, f64)> = None;

        for (idx, (candle, &val)) in candles.iter().zip(values.iter()).enumerate() {
            let x = start_x + (idx as f32 * effective_pitch);
            if x + effective_candle_width < rect.left() || x > rect.right() {
                continue;
            }

            let bar_half = (val.abs() / max_abs * (PANEL_HEIGHT / 2.0 - 2.0) as f64) as f32;
            let base = if val >= 0.0 { pos_color } else { neg_color };
            let color = with_panel_trust(base, panel_trust);

            let (bar_top, bar_bottom) = if val >= 0.0 {
                (zero_y - bar_half, zero_y)
            } else {
                (zero_y, zero_y + bar_half)
            };

            let bar_rect = egui::Rect::from_min_max(
                egui::pos2(x, bar_top),
                egui::pos2(x + effective_candle_width, bar_bottom),
            );
            painter.rect_filled(bar_rect, 0.0, color);

            // Click detection
            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    if pos.x >= x && pos.x < x + effective_pitch {
                        clicked = Some(candle.time.clone());
                    }
                }
            }

            // Track hover info
            if let Some(hover) = response.hover_pos() {
                if hover.x >= x && hover.x < x + effective_pitch && rect.contains(hover) {
                    hovered_info = Some((candle.time.clone(), val));
                }
            }
        }

        if let Some((time, val)) = hovered_info {
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(format!("{}: {:.4}", label, val));
                ui.label(
                    egui::RichText::new(format_display_time_short(&time, display_mode))
                        .size(10.0)
                        .color(egui::Color32::from_rgb(150, 160, 170)),
                );
                for line in hover_detail {
                    ui.label(
                        egui::RichText::new(*line)
                            .size(10.0)
                            .color(egui::Color32::from_rgb(110, 118, 128)),
                    );
                }
            });
        }

        clicked
    }

    /// VPIN (proxy) и toxicity (proxy; иначе instant) на общей временной оси с **разными** вертикальными масштабами.
    fn render_vpin_toxicity_panel(
        ui: &mut egui::Ui,
        candles: &[Candle],
        effective_pitch: f32,
        start_x: f32,
        effective_candle_width: f32,
        display_mode: &DisplayTimezone,
        panel_trust: f32,
    ) -> Option<String> {
        if candles.is_empty() {
            return None;
        }

        let mut vpin: Vec<Option<f64>> = Vec::with_capacity(candles.len());
        let mut tox_line: Vec<Option<f64>> = Vec::with_capacity(candles.len());
        let mut tox_proxy: Vec<Option<f64>> = Vec::with_capacity(candles.len());
        let mut tox_instant: Vec<Option<f64>> = Vec::with_capacity(candles.len());
        let mut vol_1m: Vec<Option<f64>> = Vec::with_capacity(candles.len());

        for c in candles {
            let s = c.depth_snapshot.as_ref();
            vpin.push(s.and_then(|p| p.vpin).filter(|x| x.is_finite()));
            let proxy = s.and_then(|p| p.toxicity_proxy).filter(|x| x.is_finite());
            let inst = s.and_then(|p| p.toxicity_instant).filter(|x| x.is_finite());
            tox_proxy.push(proxy);
            tox_instant.push(inst);
            tox_line.push(proxy.or(inst));
            vol_1m.push(s.and_then(|p| p.volume_1m).filter(|x| x.is_finite()));
        }

        let use_proxy_for_tox = tox_proxy.iter().any(|v| v.is_some());
        let tox_label = if use_proxy_for_tox {
            "Toxicity proxy"
        } else {
            "Toxicity (instant)"
        };

        let mut vol_pos: Vec<f64> = vol_1m
            .iter()
            .filter_map(|x| *x)
            .filter(|v| *v > 0.0)
            .collect();
        vol_pos.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let vol_thresh = if vol_pos.is_empty() {
            None
        } else {
            let med = vol_pos[vol_pos.len() / 2];
            Some((med * 0.08_f64).max(1e-9))
        };
        let low_vol: Vec<bool> = vol_1m
            .iter()
            .map(|v| match (v, vol_thresh) {
                (None, Some(_)) => true,
                (Some(vol), Some(t)) => *vol < t,
                _ => false,
            })
            .collect();

        let vpin_active = vpin.iter().any(|v| v.map_or(false, |x| x.abs() > 1e-12));
        let tox_active = tox_line.iter().any(|v| v.is_some());
        if !vpin_active && !tox_active {
            let (response, painter) = ui.allocate_painter(
                egui::vec2(ui.available_width(), VPIN_TOX_PANEL_HEIGHT),
                egui::Sense::hover(),
            );
            let rect = response.rect;
            painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(18, 20, 24));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "VPIN / Toxicity (нет данных в этом окне)",
                egui::FontId::proportional(9.0),
                egui::Color32::from_rgb(80, 84, 92),
            );
            return None;
        }

        let vpin_min = vpin.iter().filter_map(|v| *v).fold(f64::INFINITY, f64::min);
        let vpin_max = vpin
            .iter()
            .filter_map(|v| *v)
            .fold(f64::NEG_INFINITY, f64::max);
        let (vpin_lo, vpin_hi) = if !vpin_active {
            (0.0, 1.0)
        } else if (vpin_max - vpin_min).abs() < 1e-12 {
            (vpin_min - 0.5, vpin_max + 0.5)
        } else {
            (vpin_min, vpin_max)
        };
        let vpin_span = (vpin_hi - vpin_lo).max(1e-12);

        let tox_vals: Vec<f64> = tox_line.iter().filter_map(|v| *v).collect();
        let (tox_lo, tox_hi) = if tox_vals.is_empty() {
            (0.0, 1.0)
        } else {
            let tmin = tox_vals.iter().cloned().fold(f64::INFINITY, f64::min);
            let tmax = tox_vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
            if (tmax - tmin).abs() < 1e-12 {
                (tmin - 1.0, tmax + 1.0)
            } else {
                (tmin, tmax)
            }
        };
        let tox_span = (tox_hi - tox_lo).max(1e-12);

        let pt = panel_trust.clamp(0.38, 1.0);

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), VPIN_TOX_PANEL_HEIGHT),
            egui::Sense::click().union(egui::Sense::hover()),
        );
        let rect = response.rect;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(18, 20, 24));

        let zero_y = rect.center().y;
        painter.line_segment(
            [
                egui::pos2(rect.left(), zero_y),
                egui::pos2(rect.right(), zero_y),
            ],
            egui::Stroke::new(1.0, ZERO_LINE_COLOR),
        );

        let plot_top = rect.top() + 14.0;
        let plot_bottom = rect.bottom() - 4.0;
        let plot_h = (plot_bottom - plot_top).max(8.0);

        let y_vpin =
            |v: f64| -> f32 { plot_bottom - ((v - vpin_lo) / vpin_span * plot_h as f64) as f32 };
        let y_tox =
            |v: f64| -> f32 { plot_bottom - ((v - tox_lo) / tox_span * plot_h as f64) as f32 };

        for i in 0..candles.len().saturating_sub(1) {
            if vpin_active {
                if let (Some(a), Some(b)) = (vpin[i], vpin[i + 1]) {
                    let x1 = start_x + i as f32 * effective_pitch + effective_candle_width / 2.0;
                    let x2 =
                        start_x + (i + 1) as f32 * effective_pitch + effective_candle_width / 2.0;
                    if x2 < rect.left() || x1 > rect.right() {
                        continue;
                    }
                    let dim = low_vol.get(i).copied().unwrap_or(false)
                        || low_vol.get(i + 1).copied().unwrap_or(false);
                    let alpha = (if dim { 0.38 } else { 1.0 }) * pt;
                    painter.line_segment(
                        [egui::pos2(x1, y_vpin(a)), egui::pos2(x2, y_vpin(b))],
                        egui::Stroke::new(1.5, COLOR_VPIN_LINE.gamma_multiply(alpha)),
                    );
                }
            }
            if tox_active {
                if let (Some(a), Some(b)) = (tox_line[i], tox_line[i + 1]) {
                    let x1 = start_x + i as f32 * effective_pitch + effective_candle_width / 2.0;
                    let x2 =
                        start_x + (i + 1) as f32 * effective_pitch + effective_candle_width / 2.0;
                    if x2 < rect.left() || x1 > rect.right() {
                        continue;
                    }
                    let dim = low_vol.get(i).copied().unwrap_or(false)
                        || low_vol.get(i + 1).copied().unwrap_or(false);
                    let alpha = (if dim { 0.38 } else { 1.0 }) * pt;
                    painter.line_segment(
                        [egui::pos2(x1, y_tox(a)), egui::pos2(x2, y_tox(b))],
                        egui::Stroke::new(1.5, COLOR_TOX_LINE.gamma_multiply(alpha)),
                    );
                }
            }
        }

        let small = egui::FontId::proportional(8.5);
        let label_y = rect.top() + 2.0;
        painter.text(
            egui::pos2(rect.left() + 4.0, label_y),
            egui::Align2::LEFT_TOP,
            "VPIN proxy",
            small.clone(),
            with_panel_trust(COLOR_VPIN_LINE, panel_trust),
        );
        painter.text(
            egui::pos2(rect.left() + 72.0, label_y),
            egui::Align2::LEFT_TOP,
            tox_label,
            small.clone(),
            with_panel_trust(COLOR_TOX_LINE, panel_trust),
        );

        if vpin_active {
            painter.text(
                egui::pos2(rect.left() + 4.0, plot_top),
                egui::Align2::LEFT_TOP,
                format!("{:.3}", vpin_hi),
                small.clone(),
                with_panel_trust(COLOR_VPIN_LINE.gamma_multiply(0.85), panel_trust),
            );
            painter.text(
                egui::pos2(rect.left() + 4.0, plot_bottom - 2.0),
                egui::Align2::LEFT_BOTTOM,
                format!("{:.3}", vpin_lo),
                small.clone(),
                with_panel_trust(COLOR_VPIN_LINE.gamma_multiply(0.85), panel_trust),
            );
        }
        if tox_active {
            painter.text(
                egui::pos2(rect.right() - 4.0, plot_top),
                egui::Align2::RIGHT_TOP,
                format!("{:.3}", tox_hi),
                small.clone(),
                with_panel_trust(COLOR_TOX_LINE.gamma_multiply(0.85), panel_trust),
            );
            painter.text(
                egui::pos2(rect.right() - 4.0, plot_bottom - 2.0),
                egui::Align2::RIGHT_BOTTOM,
                format!("{:.3}", tox_lo),
                small.clone(),
                with_panel_trust(COLOR_TOX_LINE.gamma_multiply(0.85), panel_trust),
            );
        }

        let info_rect = egui::Rect::from_min_max(
            egui::pos2(rect.right() - 18.0, rect.top() + 1.0),
            egui::pos2(rect.right() - 2.0, rect.top() + 13.0),
        );
        painter.text(
            info_rect.center(),
            egui::Align2::CENTER_CENTER,
            "ⓘ",
            egui::FontId::proportional(10.0),
            egui::Color32::from_rgb(120, 128, 140),
        );

        let info_resp = ui.interact(
            info_rect,
            response.id.with("vpin_tox_info"),
            egui::Sense::hover(),
        );
        if info_resp.hovered() {
            info_resp.on_hover_ui(|ui| {
                ui.set_max_width(420.0);
                ui.label(egui::RichText::new("Методология").strong());
                ui.label(
                    "VPIN в данных — прокси по 1m-бакетам (дисбаланс объёма в скользящем окне), не классический Easley–O'Hara без явной спецификации в БД.",
                );
                ui.label(
                    "Toxicity — эвристический прокси по стакану/объёму; не доказательство манипуляции и не замена бэктеста.",
                );
                ui.label(
                    "Не путать корреляцию признака с движением цены с вероятностью исхода по сигналу (precision): панель — контекст, не торговый триггер.",
                );
                ui.label("Интерпретация зависит от ликвидности, спреда и режима дня.");
            });
        }

        let mut clicked: Option<String> = None;
        let mut hovered: Option<usize> = None;

        for (idx, candle) in candles.iter().enumerate() {
            let x = start_x + idx as f32 * effective_pitch;
            if x + effective_candle_width < rect.left() || x > rect.right() {
                continue;
            }
            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    if pos.x >= x && pos.x < x + effective_pitch {
                        clicked = Some(candle.time.clone());
                    }
                }
            }
            if let Some(hover) = response.hover_pos() {
                if hover.x >= x && hover.x < x + effective_pitch && rect.contains(hover) {
                    hovered = Some(idx);
                }
            }
        }

        if let Some(idx) = hovered {
            let candle = &candles[idx];
            let low = low_vol.get(idx).copied().unwrap_or(false);
            let vp = vpin.get(idx).copied().flatten();
            let tx = tox_line.get(idx).copied().flatten();
            let tx_i = tox_instant.get(idx).copied().flatten();
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(
                    egui::RichText::new(format_display_time_short(&candle.time, display_mode))
                        .size(10.0)
                        .color(egui::Color32::from_rgb(150, 160, 170)),
                );
                if let Some(v) = vp {
                    ui.label(
                        egui::RichText::new(format!("VPIN proxy: {:.4}", v)).color(COLOR_VPIN_LINE),
                    );
                } else {
                    ui.label(egui::RichText::new("VPIN: —").color(COLOR_VPIN_LINE));
                }
                ui.label(
                    egui::RichText::new(
                        "Прокси по 1m-бакетам; при низком объёме в бакете менее устойчив.",
                    )
                    .size(10.0)
                    .color(egui::Color32::from_rgb(110, 118, 128)),
                );
                if let Some(v) = tx {
                    ui.label(
                        egui::RichText::new(format!("{}: {:.4}", tox_label, v)).color(COLOR_TOX_LINE),
                    );
                } else {
                    ui.label(egui::RichText::new("Toxicity: —").color(COLOR_TOX_LINE));
                }
                if use_proxy_for_tox {
                    if let Some(v) = tx_i {
                        ui.label(
                            egui::RichText::new(format!("Toxicity instant (вторично): {:.4}", v))
                                .size(10.0)
                                .color(egui::Color32::from_rgb(140, 145, 155)),
                        );
                    }
                }
                ui.label(
                    egui::RichText::new(
                        "Прокси признака одностороннего потока; не прогноз исхода и не доказательство злоупотребления.",
                    )
                    .size(10.0)
                    .color(egui::Color32::from_rgb(110, 118, 128)),
                );
                if low {
                    ui.label(
                        egui::RichText::new("Низкий объём в бакете — сниженная уверенность по VPIN.")
                            .size(10.0)
                            .color(egui::Color32::from_rgb(180, 140, 80)),
                    );
                }
                if let Some(v) = vol_1m.get(idx).copied().flatten() {
                    ui.label(
                        egui::RichText::new(format!("volume_1m: {:.2}", v))
                            .size(10.0)
                            .color(egui::Color32::from_rgb(120, 128, 138)),
                    );
                }
            });
        }

        clicked
    }

    /// Бар-панель с `Option` на бар: пропуски без подстановки нуля; тултип с доп. строками.
    fn render_optional_bar_panel(
        ui: &mut egui::Ui,
        candles: &[Candle],
        values: &[Option<f64>],
        label: &str,
        pos_color: egui::Color32,
        neg_color: egui::Color32,
        effective_pitch: f32,
        start_x: f32,
        effective_candle_width: f32,
        display_mode: &DisplayTimezone,
        hover_extras: impl Fn(usize, f64) -> Option<Vec<String>>,
        panel_trust: f32,
    ) -> Option<String> {
        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), PANEL_HEIGHT),
            egui::Sense::click(),
        );
        let rect = response.rect;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(18, 20, 24));

        let max_abs = values
            .iter()
            .filter_map(|v| *v)
            .map(|v| v.abs())
            .fold(0.0f64, f64::max);
        if max_abs < f64::EPSILON {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(9.0),
                egui::Color32::from_rgb(80, 84, 92),
            );
            return None;
        }

        let zero_y = rect.center().y;
        painter.line_segment(
            [
                egui::pos2(rect.left(), zero_y),
                egui::pos2(rect.right(), zero_y),
            ],
            egui::Stroke::new(1.0, ZERO_LINE_COLOR),
        );

        painter.text(
            egui::pos2(rect.left() + 4.0, rect.top() + 2.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::proportional(9.0),
            egui::Color32::from_rgb(150, 160, 170),
        );

        let mut clicked: Option<String> = None;
        let mut hovered_info: Option<(String, f64, Vec<String>)> = None;

        for (idx, (candle, val_opt)) in candles.iter().zip(values.iter()).enumerate() {
            let x = start_x + (idx as f32 * effective_pitch);
            if x + effective_candle_width < rect.left() || x > rect.right() {
                continue;
            }

            if let Some(val) = *val_opt {
                let bar_half = (val.abs() / max_abs * (PANEL_HEIGHT / 2.0 - 2.0) as f64) as f32;
                let base = if val >= 0.0 { pos_color } else { neg_color };
                let color = with_panel_trust(base, panel_trust);

                let (bar_top, bar_bottom) = if val >= 0.0 {
                    (zero_y - bar_half, zero_y)
                } else {
                    (zero_y, zero_y + bar_half)
                };

                let bar_rect = egui::Rect::from_min_max(
                    egui::pos2(x, bar_top),
                    egui::pos2(x + effective_candle_width, bar_bottom),
                );
                painter.rect_filled(bar_rect, 0.0, color);

                if response.clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        if pos.x >= x && pos.x < x + effective_pitch {
                            clicked = Some(candle.time.clone());
                        }
                    }
                }

                if let Some(hover) = response.hover_pos() {
                    if hover.x >= x && hover.x < x + effective_pitch && rect.contains(hover) {
                        let extras = hover_extras(idx, val).unwrap_or_default();
                        hovered_info = Some((candle.time.clone(), val, extras));
                    }
                }
            }
        }

        if let Some((time, val, extras)) = hovered_info {
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(format!("{}: {:.4}", label, val));
                for line in extras {
                    ui.label(
                        egui::RichText::new(line)
                            .size(10.0)
                            .color(egui::Color32::from_rgb(150, 160, 170)),
                    );
                }
                ui.label(
                    egui::RichText::new(format_display_time_short(&time, display_mode))
                        .size(10.0)
                        .color(egui::Color32::from_rgb(150, 160, 170)),
                );
            });
        }

        clicked
    }

    /// Горизонтальные сегменты реплея (вход→выход), выровнены по `effective_pitch` / `start_x` как остальные панели.
    /// `segments` — из POST /replay/execute (`position_segments`), не из stdout.
    pub fn render_replay_position_strip(
        ui: &mut egui::Ui,
        candles: &[Candle],
        segments: &[crate::client::backend::ReplayPositionSegment],
        effective_pitch: f32,
        start_x: f32,
        _effective_candle_width: f32,
    ) {
        if segments.is_empty() || candles.is_empty() {
            return;
        }

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), REPLAY_POSITION_STRIP_HEIGHT),
            egui::Sense::hover(),
        );
        let rect = response.rect;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(14, 16, 20));
        painter.text(
            egui::pos2(rect.left() + 4.0, rect.top() + 1.0),
            egui::Align2::LEFT_TOP,
            "Replay",
            egui::FontId::proportional(9.0),
            egui::Color32::from_rgb(120, 130, 140),
        );

        let times_ms: Vec<i64> = candles
            .iter()
            .filter_map(|c| {
                crate::ui::candle_chart::parse_time_to_utc(&c.time).map(|t| t.timestamp_millis())
            })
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

        let mut hovered_json: Option<String> = None;

        for seg in segments {
            let e_ms = seg.entry_time_ms as i64;
            let x_ms = seg.exit_time_ms as i64;
            let mut x1 = time_to_x(e_ms);
            let mut x2 = time_to_x(x_ms);
            if x2 < x1 {
                std::mem::swap(&mut x1, &mut x2);
            }
            let raw_left = x1;
            let raw_right = x2;
            let y1 = rect.top() + 4.0;
            let y2 = rect.bottom() - 3.0;
            let x1c = x1.max(rect.left());
            let x2c = x2.min(rect.right());
            let seg_clipped = raw_left < rect.left() || raw_right > rect.right();
            if x2c <= x1c {
                continue;
            }
            let color = if seg.side >= 0 {
                egui::Color32::from_rgb(40, 140, 90)
            } else {
                egui::Color32::from_rgb(180, 70, 80)
            };
            let bar_rect = egui::Rect::from_min_max(egui::pos2(x1c, y1), egui::pos2(x2c, y2));
            painter.rect_filled(bar_rect, 2.0, color);

            if let Some(hp) = response.hover_pos() {
                if bar_rect.contains(hp) {
                    let mut tip = serde_json::to_string_pretty(&seg.entry_snapshot)
                        .unwrap_or_else(|_| "{}".to_string());
                    if seg_clipped {
                        tip.push_str("\n\n(часть сегмента за пределами загруженного окна — обрезано по краю)");
                    }
                    hovered_json = Some(tip);
                }
            }
        }

        if let Some(tip) = hovered_json {
            response.on_hover_ui_at_pointer(|ui| {
                ui.set_max_width(520.0);
                ui.monospace(tip);
            });
        }
    }

    /// Тонкая полоса событий (айсберг, стены, спуфинг) синхронизированная со свечами.
    /// Возвращает Some(candle_time) при клике — для переключения таймлайна.
    pub fn render_event_strip(
        ui: &mut egui::Ui,
        candles: &[Candle],
        effective_pitch: f32,
        start_x: f32,
        effective_candle_width: f32,
    ) -> Option<String> {
        use crate::book_quality::{
            dirty_long_run_mask, quote_gap_before, spoof_smoothed, SPOOF_SMOOTH_WINDOW,
        };

        if candles.is_empty() {
            return None;
        }

        let spoof_s = spoof_smoothed(candles, SPOOF_SMOOTH_WINDOW);
        let gap_b = quote_gap_before(candles);
        let dirty_long = dirty_long_run_mask(candles);

        let price_in_range_candle = |c: &Candle, price: f64| -> bool {
            let margin = (c.high - c.low).abs() * 0.1 + c.low * 0.005;
            price >= c.low - margin && price <= c.high + margin
        };

        let has_any = (0..candles.len()).any(|i| {
            gap_b.get(i).copied().unwrap_or(false)
                || spoof_s.get(i).copied().unwrap_or(false)
                || candles[i]
                    .depth_snapshot
                    .as_ref()
                    .map(|s| s.is_dirty_book.unwrap_or(false))
                    .unwrap_or(false)
                || candles[i]
                    .depth_snapshot
                    .as_ref()
                    .map(|s| {
                        s.iceberg_bid
                            .map_or(false, |p| price_in_range_candle(&candles[i], p))
                            || s.iceberg_ask
                                .map_or(false, |p| price_in_range_candle(&candles[i], p))
                            || s.large_wall_bid
                                .map_or(false, |p| price_in_range_candle(&candles[i], p))
                            || s.large_wall_ask
                                .map_or(false, |p| price_in_range_candle(&candles[i], p))
                    })
                    .unwrap_or(false)
        });

        if !has_any {
            return None;
        }

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), EVENT_STRIP_HEIGHT),
            egui::Sense::click(),
        );
        let rect = response.rect;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(14, 16, 20));

        const COLOR_GAP_MARK: egui::Color32 = egui::Color32::from_rgb(140, 160, 210);

        let mut clicked: Option<String> = None;
        let cy = rect.center().y;
        let dot_r = 3.5_f32;

        for (idx, candle) in candles.iter().enumerate() {
            let x_cell = start_x + idx as f32 * effective_pitch;
            let x_center = x_cell + effective_candle_width / 2.0;
            if x_center < rect.left() || x_center > rect.right() {
                continue;
            }

            let q_gap = gap_b.get(idx).copied().unwrap_or(false);
            let q_spoof = spoof_s.get(idx).copied().unwrap_or(false);
            let q_dirty = candle
                .depth_snapshot
                .as_ref()
                .map(|s| s.is_dirty_book.unwrap_or(false))
                .unwrap_or(false);

            let mut struct_dots: Vec<egui::Color32> = Vec::new();
            if let Some(s) = candle.depth_snapshot.as_ref() {
                let pr = |price: f64| price_in_range_candle(candle, price);
                if s.iceberg_bid.map_or(false, pr) {
                    struct_dots.push(COLOR_ICEBERG_BID);
                }
                if s.iceberg_ask.map_or(false, pr) {
                    struct_dots.push(COLOR_ICEBERG_ASK);
                }
                if s.large_wall_bid.map_or(false, pr) {
                    struct_dots.push(COLOR_WALL_BID);
                }
                if s.large_wall_ask.map_or(false, pr) {
                    struct_dots.push(COLOR_WALL_ASK);
                }
            }

            let n_quality = (q_dirty as u8) + (q_gap as u8) + (q_spoof as u8);
            if n_quality == 0 && struct_dots.is_empty() {
                continue;
            }

            if dirty_long.get(idx).copied().unwrap_or(false) {
                let band = egui::Rect::from_min_max(
                    egui::pos2(x_cell, rect.top()),
                    egui::pos2(
                        (x_cell + effective_candle_width).min(rect.right()),
                        rect.bottom(),
                    ),
                );
                painter.rect_filled(
                    band,
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(100, 100, 110, 55),
                );
            }

            let mut dots: Vec<egui::Color32> = Vec::new();
            if n_quality > 0 {
                let qc = if q_dirty {
                    COLOR_DIRTY
                } else if q_gap {
                    COLOR_GAP_MARK
                } else {
                    COLOR_SPOOF
                };
                dots.push(qc);
            }
            dots.extend(struct_dots.iter().copied());

            let n = dots.len().max(1);
            let step = (effective_candle_width / n as f32).min(dot_r * 2.5);
            let total_w = step * dots.len().saturating_sub(1) as f32;
            let x0 = x_center - total_w * 0.5;

            for (i, col) in dots.iter().enumerate() {
                let cx = x0 + i as f32 * step;
                let r = if i == 0 && n_quality > 0 {
                    dot_r + 0.4
                } else {
                    dot_r
                };
                painter.circle_filled(egui::pos2(cx, cy), r, *col);
            }

            if n_quality > 1 {
                let extra = n_quality - 1;
                painter.text(
                    egui::pos2(x_center + dot_r * 2.4, cy - 1.0),
                    egui::Align2::LEFT_CENTER,
                    format!("+{}", extra),
                    egui::FontId::proportional(8.0),
                    egui::Color32::from_rgb(160, 165, 175),
                );
            }

            if let Some(hover) = response.hover_pos() {
                if hover.x >= x_cell && hover.x < x_cell + effective_pitch && rect.contains(hover) {
                    let mut tip = String::new();
                    if q_dirty {
                        tip.push_str("✕ Нестабильный стакан (dirty book)\n");
                    }
                    if q_gap {
                        tip.push_str("‖ Разрыв котировок (долгий интервал между бакетами)\n");
                    }
                    if q_spoof {
                        tip.push_str(&format!(
                            "⚡ Признак спуфа (сглаживание, окно {} баров)\n",
                            SPOOF_SMOOTH_WINDOW
                        ));
                    }
                    if let Some(s) = candle.depth_snapshot.as_ref() {
                        let pr = |price: f64| price_in_range_candle(candle, price);
                        if let Some(v) = s.iceberg_bid.filter(|&p| pr(p)) {
                            tip.push_str(&format!("🧊 Iceberg bid @ {:.2}\n", v));
                        }
                        if let Some(v) = s.iceberg_ask.filter(|&p| pr(p)) {
                            tip.push_str(&format!("🧊 Iceberg ask @ {:.2}\n", v));
                        }
                        if let Some(v) = s.large_wall_bid.filter(|&p| pr(p)) {
                            tip.push_str(&format!("■ Wall bid @ {:.2}\n", v));
                        }
                        if let Some(v) = s.large_wall_ask.filter(|&p| pr(p)) {
                            tip.push_str(&format!("■ Wall ask @ {:.2}\n", v));
                        }
                        if let Some(r) = s.iceberg_refill_rate.filter(|&v| v > f64::EPSILON) {
                            tip.push_str(&format!("refill: {:.3}/s\n", r));
                        }
                        if let Some(c) = s.iceberg_consume_rate.filter(|&v| v > f64::EPSILON) {
                            tip.push_str(&format!("consume: {:.3}/s\n", c));
                        }
                    }
                    let tip = tip.trim_end_matches('\n');
                    painter.text(
                        egui::pos2(
                            (x_cell + effective_candle_width / 2.0).min(rect.right() - 120.0),
                            rect.top() - 2.0,
                        ),
                        egui::Align2::LEFT_BOTTOM,
                        tip,
                        egui::FontId::proportional(10.0),
                        egui::Color32::WHITE,
                    );
                }
            }

            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    if pos.x >= x_cell && pos.x < x_cell + effective_pitch {
                        clicked = Some(candle.time.clone());
                    }
                }
            }
        }

        clicked
    }

    /// Панель айсберг-событий: зелёные бары вверх (bid), красные вниз (ask).
    /// Высота бара пропорциональна iceberg_refill_rate (если есть), иначе — фиксированная.
    pub fn render_iceberg_panel(
        ui: &mut egui::Ui,
        candles: &[Candle],
        effective_pitch: f32,
        start_x: f32,
        effective_candle_width: f32,
        display_mode: &DisplayTimezone,
        panel_trust: f32,
    ) -> Option<String> {
        if candles.is_empty() {
            return None;
        }

        struct IcebergEvent {
            has_bid: bool,
            has_ask: bool,
            refill_rate: Option<f64>,
            bid_price: Option<f64>,
            ask_price: Option<f64>,
        }

        let events: Vec<IcebergEvent> = candles
            .iter()
            .map(|c| {
                let price_in_range = |price: f64| -> bool {
                    let margin = (c.high - c.low).abs() * 0.1 + c.low * 0.005;
                    price >= c.low - margin && price <= c.high + margin
                };
                match &c.depth_snapshot {
                    None => IcebergEvent {
                        has_bid: false,
                        has_ask: false,
                        refill_rate: None,
                        bid_price: None,
                        ask_price: None,
                    },
                    Some(s) => {
                        let bid_price = s.iceberg_bid.filter(|&p| price_in_range(p));
                        let ask_price = s.iceberg_ask.filter(|&p| price_in_range(p));
                        IcebergEvent {
                            has_bid: bid_price.is_some(),
                            has_ask: ask_price.is_some(),
                            refill_rate: s.iceberg_refill_rate,
                            bid_price,
                            ask_price,
                        }
                    }
                }
            })
            .collect();

        let has_any = events.iter().any(|e| e.has_bid || e.has_ask);
        let max_refill = events
            .iter()
            .filter_map(|e| e.refill_rate)
            .fold(0.0_f64, f64::max);

        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), ICEBERG_PANEL_HEIGHT),
            egui::Sense::click(),
        );
        let rect = response.rect;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(16, 18, 22));

        if !has_any {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Iceberg (нет данных в этом окне)",
                egui::FontId::proportional(9.0),
                egui::Color32::from_rgb(80, 84, 92),
            );
            return None;
        }

        let zero_y = rect.center().y;
        painter.line_segment(
            [
                egui::pos2(rect.left(), zero_y),
                egui::pos2(rect.right(), zero_y),
            ],
            egui::Stroke::new(1.0, ZERO_LINE_COLOR),
        );

        painter.text(
            egui::pos2(rect.left() + 4.0, rect.top() + 2.0),
            egui::Align2::LEFT_TOP,
            "Iceberg",
            egui::FontId::proportional(9.0),
            egui::Color32::from_rgb(150, 160, 170),
        );

        let half_h = ICEBERG_PANEL_HEIGHT / 2.0 - 2.0;

        let mut clicked: Option<String> = None;
        let mut hovered_info: Option<(usize, egui::Pos2)> = None;

        for (idx, (candle, ev)) in candles.iter().zip(events.iter()).enumerate() {
            if !ev.has_bid && !ev.has_ask {
                continue;
            }
            let x = start_x + (idx as f32 * effective_pitch);
            if x + effective_candle_width < rect.left() || x > rect.right() {
                continue;
            }

            let bar_frac = if max_refill > f64::EPSILON {
                (ev.refill_rate.unwrap_or(0.0) / max_refill).clamp(0.0, 1.0) as f32
            } else {
                0.8
            };
            let bar_h = (bar_frac * half_h).max(2.0);

            if ev.has_bid {
                let bar_rect = egui::Rect::from_min_max(
                    egui::pos2(x, zero_y - bar_h),
                    egui::pos2(x + effective_candle_width, zero_y),
                );
                painter.rect_filled(
                    bar_rect,
                    0.0,
                    with_panel_trust(COLOR_ICEBERG_BID.gamma_multiply(0.85), panel_trust),
                );
            }

            if ev.has_ask {
                let bar_rect = egui::Rect::from_min_max(
                    egui::pos2(x, zero_y),
                    egui::pos2(x + effective_candle_width, zero_y + bar_h),
                );
                painter.rect_filled(
                    bar_rect,
                    0.0,
                    with_panel_trust(COLOR_ICEBERG_ASK.gamma_multiply(0.85), panel_trust),
                );
            }

            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    if pos.x >= x && pos.x < x + effective_pitch {
                        clicked = Some(candle.time.clone());
                    }
                }
            }

            if let Some(hover) = response.hover_pos() {
                if hover.x >= x && hover.x < x + effective_pitch && rect.contains(hover) {
                    hovered_info = Some((idx, hover));
                }
            }
        }

        if let Some((idx, _pos)) = hovered_info {
            let candle = &candles[idx];
            let ev = &events[idx];
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(
                    egui::RichText::new("🧊 Iceberg").color(egui::Color32::from_rgb(100, 200, 255)),
                );
                if let Some(p) = ev.bid_price {
                    ui.label(
                        egui::RichText::new(format!("Bid @ {:.2}", p)).color(COLOR_ICEBERG_BID),
                    );
                }
                if let Some(p) = ev.ask_price {
                    ui.label(
                        egui::RichText::new(format!("Ask @ {:.2}", p)).color(COLOR_ICEBERG_ASK),
                    );
                }
                if let Some(r) = ev.refill_rate.filter(|&v| v > f64::EPSILON) {
                    ui.label(format!("Refill {:.2}/s", r));
                }
                if let Some(c) = candle
                    .depth_snapshot
                    .as_ref()
                    .and_then(|s| s.iceberg_consume_rate)
                    .filter(|&v| v > f64::EPSILON)
                {
                    ui.label(format!("Consume {:.2}/s", c));
                }
                ui.label(
                    egui::RichText::new(format_display_time_short(&candle.time, display_mode))
                        .size(10.0)
                        .color(egui::Color32::from_rgb(150, 160, 170)),
                );
            });
        }

        clicked
    }

    fn render_line_panel(
        ui: &mut egui::Ui,
        candles: &[Candle],
        values: &[f64],
        label: &str,
        effective_pitch: f32,
        start_x: f32,
        effective_candle_width: f32,
    ) -> Option<String> {
        let (response, painter) = ui.allocate_painter(
            egui::vec2(ui.available_width(), PANEL_HEIGHT),
            egui::Sense::click(),
        );
        let rect = response.rect;
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(18, 20, 24));

        if values.is_empty() {
            return None;
        }

        let min_val = values.iter().cloned().fold(f64::INFINITY, f64::min);
        let max_val = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let span = (max_val - min_val).max(1.0);

        let val_to_y = |v: f64| -> f32 {
            rect.bottom() - ((v - min_val) / span * (rect.height() as f64 - 4.0)) as f32 - 2.0
        };

        // Zero line if in range
        if min_val <= 0.0 && max_val >= 0.0 {
            let zy = val_to_y(0.0);
            painter.line_segment(
                [egui::pos2(rect.left(), zy), egui::pos2(rect.right(), zy)],
                egui::Stroke::new(1.0, ZERO_LINE_COLOR),
            );
        }

        // Label
        painter.text(
            egui::pos2(rect.left() + 4.0, rect.top() + 2.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::proportional(9.0),
            egui::Color32::from_rgb(150, 160, 170),
        );

        // Draw line through visible candles
        let mut points: Vec<egui::Pos2> = Vec::with_capacity(values.len());
        for (idx, &val) in values.iter().enumerate() {
            let x = start_x + (idx as f32 * effective_pitch) + effective_candle_width / 2.0;
            if x < rect.left() || x > rect.right() {
                continue;
            }
            points.push(egui::pos2(x, val_to_y(val)));
        }

        if points.len() >= 2 {
            painter.add(egui::Shape::line(
                points,
                egui::Stroke::new(1.5, DELTA_COLOR),
            ));
        }

        // Click + hover
        let mut clicked: Option<String> = None;
        let mut hovered_info: Option<(String, f64)> = None;

        for (idx, candle) in candles.iter().enumerate() {
            let x = start_x + (idx as f32 * effective_pitch);
            if x + effective_candle_width < rect.left() || x > rect.right() {
                continue;
            }
            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    if pos.x >= x && pos.x < x + effective_pitch {
                        clicked = Some(candle.time.clone());
                    }
                }
            }
            if let Some(hover) = response.hover_pos() {
                if hover.x >= x && hover.x < x + effective_pitch && rect.contains(hover) {
                    let val = values.get(idx).copied().unwrap_or(0.0);
                    hovered_info = Some((candle.time.clone(), val));
                }
            }
        }

        if let Some((time, val)) = hovered_info {
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(format!("{}: {:.0}", label, val));
                ui.label(
                    egui::RichText::new(&time)
                        .size(10.0)
                        .color(egui::Color32::from_rgb(150, 160, 170)),
                );
            });
        }

        clicked
    }
}

#[cfg(test)]
mod liquidity_plot_tests {
    fn adjacent_segment_count(n: usize, values: &[Option<f64>]) -> usize {
        let mut c = 0;
        for i in 0..n.saturating_sub(1) {
            if values.get(i).copied().flatten().is_some()
                && values.get(i + 1).copied().flatten().is_some()
            {
                c += 1;
            }
        }
        c
    }

    #[test]
    fn line_breaks_on_missing_point_no_forward_fill() {
        let v = vec![Some(1.0), None, Some(3.0), Some(4.0)];
        assert_eq!(
            adjacent_segment_count(4, &v),
            1,
            "only 3→4, not across the hole"
        );
    }

    #[test]
    fn contiguous_chain_counts_n_minus_1() {
        let v = vec![Some(1.0), Some(2.0), Some(3.0)];
        assert_eq!(adjacent_segment_count(3, &v), 2);
    }
}
