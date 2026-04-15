//! Давление (`pressure_score`) в окне графика: единицы, причинный z-score, краевые случаи.
//!
//! ## Единицы (согласование с pipeline / БД)
//!
//! | Поле | Типичный смысл | Диапазон в продукте |
//! |------|----------------|---------------------|
//! | `pressure_score` | Доля/интенсивность агрессии или bid-ёмкости (см. пайплайн) | чаще **0…1** или **0…100** в сыром виде; в UI показываем сырое значение как в данных |
//! | `imbalance_top1` | Дисбаланс лучшего уровня: \((bid-ask)/(bid+ask)\) | **−1…+1**, не смешивать с `pressure_score` |
//!
//! Z-score в тултипе: только **внутри текущего инструмента и ТФ**; только по **прошлым** барам
//! относительно выбранной свечи (без look-ahead для реплея/скраббера).

use crate::models::Candle;
use crate::time_display::{format_display_time_short, DisplayTimezone};
use eframe::egui;

/// Минимум длины истории для оценки σ (кроме режима «дед рынок»).
const MIN_PRIOR_FOR_STDDEV: usize = 2;
const STD_EPS: f64 = 1e-9;
const MAX_WINDOW_BARS: usize = 48;
const TWO_HOURS_SEC: u32 = 2 * 60 * 60;

/// Число баров для причинной статистики: min(48, 2 ч / шаг свечи).
#[must_use]
pub fn viewport_stat_window_bars(interval_secs: u32) -> usize {
    let step = interval_secs.max(1);
    let by_time = (TWO_HOURS_SEC / step) as usize;
    MAX_WINDOW_BARS.min(by_time.max(1))
}

#[must_use]
pub fn pressure_score_series(candles: &[Candle]) -> Vec<Option<f64>> {
    candles
        .iter()
        .map(|c| c.depth_snapshot.as_ref().and_then(|s| s.pressure_score))
        .collect()
}

/// Причинный z для `pressure_score` на индексе `idx`: среднее и σ только по `[idx - window .. idx)`.
#[derive(Debug, Clone, PartialEq)]
pub struct CausalPressureZ {
    pub current: f64,
    /// `None` при холодном старте или дед рынке (σ≈0).
    pub z: Option<f64>,
    pub mean_prior: f64,
    pub std_prior: f64,
    pub n_prior: usize,
    pub window_cap: usize,
    pub insufficient_history: bool,
    pub flat_variance: bool,
}

#[must_use]
pub fn causal_pressure_z(
    series: &[Option<f64>],
    idx: usize,
    window_cap: usize,
) -> Option<CausalPressureZ> {
    let current = *series.get(idx)?.as_ref()?;
    let w = window_cap.max(1);
    let start = idx.saturating_sub(w);
    let mut prior: Vec<f64> = Vec::new();
    for v in series.iter().take(idx).skip(start) {
        if let Some(x) = v {
            prior.push(*x);
        }
    }
    let n_prior = prior.len();
    let insufficient_history = n_prior < MIN_PRIOR_FOR_STDDEV;
    if insufficient_history {
        let mean_prior = if n_prior == 1 { prior[0] } else { 0.0 };
        return Some(CausalPressureZ {
            current,
            z: None,
            mean_prior,
            std_prior: 0.0,
            n_prior,
            window_cap: w,
            insufficient_history: true,
            flat_variance: false,
        });
    }
    let mean_prior = prior.iter().sum::<f64>() / n_prior as f64;
    let var = prior
        .iter()
        .map(|x| {
            let d = x - mean_prior;
            d * d
        })
        .sum::<f64>()
        / (n_prior.saturating_sub(1).max(1)) as f64;
    let std_prior = var.sqrt();
    if std_prior < STD_EPS {
        return Some(CausalPressureZ {
            current,
            z: Some(0.0),
            mean_prior,
            std_prior,
            n_prior,
            window_cap: w,
            insufficient_history: false,
            flat_variance: true,
        });
    }
    let z = (current - mean_prior) / std_prior;
    Some(CausalPressureZ {
        current,
        z: Some(z),
        mean_prior,
        std_prior,
        n_prior,
        window_cap: w,
        insufficient_history: false,
        flat_variance: false,
    })
}

const PRESSURE_STRIP_HEIGHT: f32 = 60.0;
const ZERO_LINE_COLOR: egui::Color32 = egui::Color32::from_rgb(80, 84, 92);
const POS_COLOR: egui::Color32 = egui::Color32::from_rgb(0, 200, 100);
const NEG_COLOR: egui::Color32 = egui::Color32::from_rgb(220, 60, 60);

const PRESSURE_HOVER_DETAIL: &[&str] = &[
    "Pressure score — агрессия/поток в бакете (отдельно от Imb. L1).",
    "Масштаб как в данных пайплайна; не спред и не объём сделок.",
];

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

/// Полоса `pressure_score` под графиком свечей (ось времени совпадает с графиком).
/// Возвращает время свечи при клике по полосе — для прыжка таймлайна.
#[must_use]
pub fn render_pressure_score_strip(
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

    let pressure_opts: Vec<Option<f64>> = pressure_score_series(candles);
    let pressure_has_data = pressure_opts.iter().any(|v| v.is_some());
    let stat_w = viewport_stat_window_bars(candle_interval_secs);
    let label = if pressure_has_data {
        "Pressure score (агрессия/поток)"
    } else {
        "Pressure score (нет данных в этом окне)"
    };

    let (response, painter) = ui.allocate_painter(
        egui::vec2(ui.available_width(), PRESSURE_STRIP_HEIGHT),
        egui::Sense::click(),
    );
    let rect = response.rect;
    painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(18, 20, 24));

    let max_abs = pressure_opts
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

    for (idx, (candle, val_opt)) in candles.iter().zip(pressure_opts.iter()).enumerate() {
        let x = start_x + (idx as f32 * effective_pitch);
        if x + effective_candle_width < rect.left() || x > rect.right() {
            continue;
        }

        if let Some(val) = *val_opt {
            let bar_half =
                (val.abs() / max_abs * (PRESSURE_STRIP_HEIGHT / 2.0 - 2.0) as f64) as f32;
            let base = if val >= 0.0 { POS_COLOR } else { NEG_COLOR };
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
                    let extras = causal_pressure_z(&pressure_opts, idx, stat_w)
                        .map(|cz| pressure_hover_extras(val, &cz))
                        .unwrap_or_default();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::MarketDataPoint;

    fn candle_with_pressure(t: &str, p: Option<f64>) -> Candle {
        let mut snap = MarketDataPoint::default();
        snap.pressure_score = p;
        snap.time = Some(t.to_string());
        Candle {
            time: t.to_string(),
            open: 0.0,
            high: 0.0,
            low: 0.0,
            close: 0.0,
            volume: 0.0,
            ofi_sum: 0.0,
            buy_vol_sum: 0.0,
            sell_vol_sum: 0.0,
            avg_spread_bps: 0.0,
            depth_snapshot: Some(snap),
            is_closed: true,
        }
    }

    #[test]
    fn viewport_window_clamps_to_two_hours() {
        assert_eq!(viewport_stat_window_bars(60), 48);
        assert_eq!(viewport_stat_window_bars(300), 24);
        assert_eq!(viewport_stat_window_bars(900), 8);
    }

    #[test]
    fn causal_excludes_current_from_mean() {
        let candles = vec![
            candle_with_pressure("t0", Some(10.0)),
            candle_with_pressure("t1", Some(11.0)),
            candle_with_pressure("t2", Some(9.0)),
            candle_with_pressure("t3", Some(40.0)),
        ];
        let s = pressure_score_series(&candles);
        let z = causal_pressure_z(&s, 3, 48).expect("z");
        assert!((z.mean_prior - 10.0).abs() < 1e-9);
        assert_eq!(z.n_prior, 3);
        assert!(z.z.expect("z val") > 5.0);
    }

    #[test]
    fn insufficient_history_no_z() {
        let candles = vec![
            candle_with_pressure("t0", Some(1.0)),
            candle_with_pressure("t1", Some(5.0)),
        ];
        let s = pressure_score_series(&candles);
        let z = causal_pressure_z(&s, 1, 48).expect("struct");
        assert!(z.insufficient_history);
        assert!(z.z.is_none());
    }

    #[test]
    fn flat_variance_z_zero() {
        let candles = vec![
            candle_with_pressure("t0", Some(3.0)),
            candle_with_pressure("t1", Some(3.0)),
            candle_with_pressure("t2", Some(3.0)),
        ];
        let s = pressure_score_series(&candles);
        let z = causal_pressure_z(&s, 2, 48).expect("struct");
        assert!(z.flat_variance);
        assert_eq!(z.z, Some(0.0));
    }

    #[test]
    fn missing_pressure_returns_none() {
        let candles = vec![candle_with_pressure("t0", None)];
        let s = pressure_score_series(&candles);
        assert!(causal_pressure_z(&s, 0, 48).is_none());
    }
}
