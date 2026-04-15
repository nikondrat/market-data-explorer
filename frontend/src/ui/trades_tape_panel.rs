//! Trade tape column (Explorer) — tick rows for half-open window [t_from, t_to).

use crate::app::MarketDataExplorer;
use crate::formatting::format_compact_rub_notional;
use crate::tape_window::tape_fetch_limit_for_range_ms;
use crate::time_display::{format_display_time, DisplayTimezone};
use crate::ui::icon_button::{icon_button, CAMERA};
use chrono_tz::Europe::Moscow;
use chrono_tz::Tz;
use eframe::egui;
use std::cell::Cell;

/// Fixed row height so every line matches (no bold/size jumps).
const TAPE_ROW_HEIGHT: f32 = 17.0;

/// Rows at or above this percentile (by lots in the current tape) get a stronger background.
const VOLUME_HIGHLIGHT_P_STRONG: f64 = 0.88;
/// Softer band for the next slice (still above typical prints in this window).
const VOLUME_HIGHLIGHT_P_SOFT: f64 = 0.65;

/// `p` in [0, 1] — ascending sorted quantities, inclusive index.
fn qty_percentile(sorted_qty: &[f64], p: f64) -> Option<f64> {
    if sorted_qty.is_empty() {
        return None;
    }
    let n = sorted_qty.len();
    if n == 1 {
        return Some(sorted_qty[0]);
    }
    let p = p.clamp(0.0, 1.0);
    let idx = ((n - 1) as f64 * p).round() as usize;
    Some(sorted_qty[idx.min(n - 1)])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VolumeRowHighlight {
    None,
    Soft,
    Strong,
}

fn volume_row_highlight(qty: f64, sorted_qty: &[f64]) -> VolumeRowHighlight {
    if sorted_qty.len() < 2 {
        return VolumeRowHighlight::None;
    }
    let Some(t_soft) = qty_percentile(sorted_qty, VOLUME_HIGHLIGHT_P_SOFT) else {
        return VolumeRowHighlight::None;
    };
    let Some(t_strong) = qty_percentile(sorted_qty, VOLUME_HIGHLIGHT_P_STRONG) else {
        return VolumeRowHighlight::None;
    };
    if qty + f64::EPSILON >= t_strong {
        VolumeRowHighlight::Strong
    } else if qty + f64::EPSILON >= t_soft {
        VolumeRowHighlight::Soft
    } else {
        VolumeRowHighlight::None
    }
}

fn tape_row_fill(band: VolumeRowHighlight) -> egui::Color32 {
    match band {
        VolumeRowHighlight::Strong => egui::Color32::from_rgba_unmultiplied(130, 145, 210, 48),
        VolumeRowHighlight::Soft => egui::Color32::from_rgba_unmultiplied(130, 145, 210, 22),
        VolumeRowHighlight::None => egui::Color32::TRANSPARENT,
    }
}

/// Сетка как в Excel: одна моноширинная строка, те же позиции для заголовка и данных.
const COL_TIME: usize = 12;
const COL_PRICE: usize = 9;
const COL_LOTS: usize = 7;
const COL_RUB: usize = 7;

/// Образец для измерения ширины (максимальные ширины полей + пробелы).
const TAPE_GRID_WIDTH_SAMPLE: &str = "12:34:56.789 999999.99 9999999 9999999";

fn fixed_width_left(s: &str, w: usize) -> String {
    let ch: String = s.chars().take(w).collect();
    format!("{:<width$}", ch, width = w)
}

fn fixed_width_right(s: &str, w: usize) -> String {
    let ch: String = s.chars().take(w).collect();
    format!("{:>width$}", ch, width = w)
}

/// Строка таблицы: `время + цена + лоты + ₽Σ` с одинаковыми интервалами, как у заголовка.
fn tape_row_line(time_cell: &str, price: f64, lots: f64, rub_display: &str) -> String {
    let t = fixed_width_left(time_cell, COL_TIME);
    let p = format!("{price:>width$.2}", width = COL_PRICE);
    let l = format!("{lots:>width$.0}", width = COL_LOTS);
    let r = fixed_width_right(rub_display, COL_RUB);
    format!("{t} {p} {l} {r}")
}

fn tape_header_line_labels() -> String {
    let t = fixed_width_left("время", COL_TIME);
    let p = fixed_width_right("цена", COL_PRICE);
    let l = fixed_width_right("лоты", COL_LOTS);
    let r = fixed_width_right("₽Σ", COL_RUB);
    format!("{t} {p} {l} {r}")
}

fn tape_monospace_grid_width(ui: &egui::Ui, font_id: &egui::FontId) -> f32 {
    ui.fonts(|f| {
        f.layout_no_wrap(
            TAPE_GRID_WIDTH_SAMPLE.to_string(),
            font_id.clone(),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        .x
    })
}

#[allow(clippy::too_many_arguments)]
pub fn show_trades_tape_column(
    ui: &mut egui::Ui,
    app: &mut MarketDataExplorer,
    data: &[crate::models::MarketDataPoint],
    t_from_ms: i64,
    t_to_ms: i64,
    display_mode: &DisplayTimezone,
    context_caption: &str,
    screenshot_clicked: &Cell<bool>,
    tape_ticker: &str,
    header_mid_price: Option<f64>,
    header_time_utc_str: Option<&str>,
    lot_size: f64,
    snapshot_from_registry: bool,
) {
    let lot_hint = if lot_size.fract() < 1e-9 {
        format!("{:.0}", lot_size)
    } else {
        format!("{:.2}", lot_size)
    };
    let src_suffix = if snapshot_from_registry {
        String::new()
    } else {
        " (оценка)".to_string()
    };

    ui.vertical(|ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("[TRADE TAPE]")
                            .color(egui::Color32::from_rgb(255, 200, 100))
                            .size(13.0)
                            .strong(),
                    );
                    if !tape_ticker.is_empty() {
                        ui.label(
                            egui::RichText::new(" · ")
                                .size(12.0)
                                .color(egui::Color32::GRAY),
                        );
                        ui.label(
                            egui::RichText::new(format!("1 лот = {} шт{}", lot_hint, src_suffix))
                                .size(12.0)
                                .strong()
                                .color(egui::Color32::from_rgb(180, 220, 255)),
                        );
                    }
                });
                ui.label(
                    egui::RichText::new(context_caption)
                        .size(10.0)
                        .color(egui::Color32::GRAY),
                );
            });
            if icon_button(ui, CAMERA, "Лента сделок — в буфер обмена").clicked()
            {
                screenshot_clicked.set(true);
            }
        });

        if !tape_ticker.is_empty() {
            let price_s = header_mid_price
                .filter(|p| p.is_finite())
                .map(|p| format!("{:.2}", p))
                .unwrap_or_else(|| "—".to_string());
            let time_s = header_time_utc_str
                .map(|s| format_display_time(s, display_mode))
                .unwrap_or_else(|| "—".to_string());
            let ctx_line = format!("{} | {} RUB | {}", tape_ticker, price_s, time_s);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(ctx_line)
                        .size(11.0)
                        .color(egui::Color32::LIGHT_GRAY),
                )
                .wrap(),
            )
            .on_hover_text(format!(
                "Контекст свечи/стакана (mid). Сумма в колонке «₽Σ»: цена × лоты × {} шт/лот.",
                lot_hint
            ));
        }

        let t0 = chrono::DateTime::from_timestamp_millis(t_from_ms)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default();
        let t1 = chrono::DateTime::from_timestamp_millis(t_to_ms)
            .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
            .unwrap_or_default();
        ui.label(
            egui::RichText::new(format!(
                "{} → {}",
                format_display_time(&t0, display_mode),
                format_display_time(&t1, display_mode)
            ))
            .size(10.0)
            .color(egui::Color32::GRAY),
        );
        let n = app.tape_trades.len();
        let range_ms = t_to_ms.saturating_sub(t_from_ms);
        let fetch_cap = tape_fetch_limit_for_range_ms(range_ms);
        ui.label(
            egui::RichText::new(format!("{n} trades"))
                .size(11.0)
                .color(egui::Color32::LIGHT_GRAY),
        );
        if range_ms >= 25 * 60_000 {
            ui.label(
                egui::RichText::new(format!(
                    "Хвост окна: до {fetch_cap} сделок с конца интервала (к правому краю графика)."
                ))
                .size(9.0)
                .color(egui::Color32::from_rgb(130, 135, 145)),
            );
        }
        if app.tape_loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(egui::RichText::new("Загрузка ленты…").weak().size(10.0));
            });
        } else if let Some(ref err) = app.tape_error {
            ui.label(
                egui::RichText::new(err.as_str())
                    .size(10.0)
                    .color(egui::Color32::from_rgb(255, 120, 120)),
            );
        } else if !app.tape_source_available && n == 0 {
            ui.label(
                egui::RichText::new("Нет raw market_data (archive/raw)")
                    .size(10.0)
                    .color(egui::Color32::GRAY),
            );
        }
        ui.add_space(6.0);
        ui.separator();

        let sel = app.tape_selected_time_ms;
        let clicked = Cell::new(None::<(i64, f64)>);
        let tape_hover_cell = Cell::new(None::<f64>);
        let tape_font = egui::FontId::monospace(11.0);
        egui::ScrollArea::vertical()
            .max_height(ui.available_height())
            .auto_shrink([true; 2])
            .show(ui, |ui| {
                tape_hover_cell.set(None);
                ui.spacing_mut().item_spacing = egui::vec2(0.0, 1.0);
                ui.style_mut().override_font_id = Some(tape_font.clone());
                let grid_w = tape_monospace_grid_width(ui, &tape_font);
                let header_txt = tape_header_line_labels();
                ui.add(egui::Label::new(
                    egui::RichText::new(header_txt)
                        .font(tape_font.clone())
                        .color(egui::Color32::from_rgb(130, 135, 145)),
                ))
                .on_hover_text(format!(
                    "₽Σ ≈ цена × лоты × {} шт/лот (объём в ленте — в лотах биржи).\n\nСтроки с большим объёмом (лоты) в этом окне слегка подсвечены фоном относительно остальных сделок.",
                    lot_hint
                ));
                if app.tape_trades.is_empty()
                    && app.tape_error.is_none()
                    && app.tape_source_available
                    && !app.tape_loading
                {
                    ui.label(
                        egui::RichText::new("No trades in this frame").color(egui::Color32::GRAY),
                    );
                    return;
                }
                let mut sorted_qty: Vec<f64> =
                    app.tape_trades.iter().map(|t| t.qty).collect();
                sorted_qty.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

                for tr in &app.tape_trades {
                    let is_sel = sel == Some(tr.time_ms);
                    let vol_band = volume_row_highlight(tr.qty, &sorted_qty);
                    let row_fill = tape_row_fill(vol_band);
                    let side_txt = if tr.side == 1 {
                        "B"
                    } else if tr.side == -1 {
                        "S"
                    } else {
                        "?"
                    };
                    let side_color = if tr.side == 1 {
                        egui::Color32::from_rgb(99, 255, 99)
                    } else if tr.side == -1 {
                        egui::Color32::from_rgb(255, 99, 99)
                    } else {
                        egui::Color32::GRAY
                    };
                    let rub = tr.price * tr.qty * lot_size;
                    let rub_short = format_compact_rub_notional(rub);
                    let time_cell = format_trade_row_time_fixed(tr.time_ms, display_mode);
                    let row_txt = tape_row_line(&time_cell, tr.price, tr.qty, &rub_short);
                    let base_color = if is_sel {
                        egui::Color32::WHITE
                    } else {
                        egui::Color32::from_rgb(200, 205, 215)
                    };
                    let hover = format!(
                        "≈ {:.0} ₽\nцена × лоты × {} шт/лот{}",
                        rub,
                        lot_size,
                        if vol_band != VolumeRowHighlight::None {
                            "\n\nФон: крупнее большинства сделок в этом окне ленты (по лотам)."
                        } else {
                            ""
                        }
                    );
                    let row_outer = egui::Frame::none()
                        .fill(row_fill)
                        .inner_margin(egui::Margin::symmetric(3.0, 0.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let r = ui
                                    .add_sized(
                                        egui::vec2(grid_w, TAPE_ROW_HEIGHT),
                                        egui::SelectableLabel::new(
                                            is_sel,
                                            egui::RichText::new(row_txt)
                                                .font(tape_font.clone())
                                                .color(base_color),
                                        ),
                                    )
                                    .on_hover_text(&hover);
                                if r.clicked() {
                                    clicked.set(Some((tr.time_ms, tr.price)));
                                }
                                ui.label(
                                    egui::RichText::new(side_txt)
                                        .font(tape_font.clone())
                                        .color(side_color),
                                );
                            })
                            .response
                        });
                    if row_outer.response.hovered() {
                        tape_hover_cell.set(Some(tr.price));
                    }
                }
            });
        app.tape_hover_price = tape_hover_cell.get();
        if let Some((tms, pr)) = clicked.get() {
            app.seek_timeline_for_trade_time(data, tms, pr);
        }
    });
}

/// Fixed-width clock in the same zone as the header (`format_display_time`), for monospace columns.
fn format_trade_row_time_fixed(ms: i64, mode: &DisplayTimezone) -> String {
    let Some(utc) = chrono::DateTime::from_timestamp_millis(ms) else {
        return "—".to_string();
    };
    match mode {
        DisplayTimezone::Local => utc
            .with_timezone(&Moscow)
            .format("%H:%M:%S%.3f")
            .to_string(),
        DisplayTimezone::Utc => utc.format("%H:%M:%S%.3f").to_string(),
        DisplayTimezone::Custom(name) => {
            let tz: Tz = name.parse().unwrap_or(Moscow);
            utc.with_timezone(&tz).format("%H:%M:%S%.3f").to_string()
        }
    }
}
