//! Колонка «пиры по корреляции» между лентой и графиком.

use super::{AppMessage, CorrPeersWindowContext, MarketDataExplorer};
use crate::client::backend::CorrelationPeersPeerRow;
use crate::models::Candle;
use crate::ui::candle_chart;
use eframe::egui;

pub fn selection_range_ms(
    candles: &[Candle],
    visible: &std::ops::Range<usize>,
    ruler: Option<&candle_chart::RulerState>,
    interval_secs: u32,
) -> Option<(i64, i64)> {
    if candles.is_empty() || visible.start >= visible.end || visible.end > candles.len() {
        return None;
    }
    let span = visible.end - visible.start;
    let max_rel = span.saturating_sub(1);
    let (g0, g1) = if let Some(rs) = ruler {
        let s = rs.start_candle_idx.min(max_rel);
        let e = rs.end_candle_idx.min(max_rel);
        let a = visible.start + s.min(e);
        let b = visible.start + s.max(e);
        (a.min(b), a.max(b))
    } else {
        (visible.start, visible.end - 1)
    };
    let t0 = candles
        .get(g0)
        .and_then(|c| candle_chart::parse_time_to_utc(&c.time))?;
    let t1 = candles
        .get(g1)
        .and_then(|c| candle_chart::parse_time_to_utc(&c.time))?;
    let from_ms = t0.timestamp_millis();
    let last_open_ms = t1.timestamp_millis();
    let to_ms = last_open_ms + (interval_secs as i64) * 1000 - 1;
    let lo = from_ms.min(to_ms);
    let hi = from_ms.max(to_ms);
    Some((lo, hi))
}

pub fn show_column(
    ui: &mut egui::Ui,
    app: &mut MarketDataExplorer,
    ctx: &egui::Context,
    panel_w: f32,
    panel_h: f32,
    active_ticker: Option<&str>,
) {
    ui.allocate_ui_with_layout(
        egui::vec2(panel_w, panel_h),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_max_width(panel_w);
            ui.label(egui::RichText::new("Пиры (корреляция)").strong().size(11.0));
            if let Some(ref ctx) = app.corr_peers_context {
                ui.label(
                    egui::RichText::new(format!(
                        "Последний якорь: {} ({}…{})",
                        ctx.anchor_ticker, ctx.from_ms, ctx.to_ms
                    ))
                    .small()
                    .weak(),
                );
            }
            let range_opt = selection_range_ms(
                &app.explorer_peers_last_candles,
                &app.explorer_peers_last_visible,
                app.ruler_state.as_ref(),
                app.explorer_peers_last_interval_secs,
            );
            ui.horizontal(|ui| {
                let find_enabled =
                    active_ticker.is_some() && range_opt.is_some() && !app.corr_peers_loading;
                if ui
                    .add_enabled(find_enabled, egui::Button::new("Найти пиров"))
                    .clicked()
                {
                    if let (Some(ticker), Some((from_ms, to_ms))) = (active_ticker, range_opt) {
                        app.corr_peers_fetch_gen = app.corr_peers_fetch_gen.saturating_add(1);
                        let gen = app.corr_peers_fetch_gen;
                        app.corr_peers_loading = true;
                        app.corr_peers_error = None;
                        app.corr_peers_pending_request = Some(CorrPeersWindowContext {
                            anchor_ticker: ticker.to_string(),
                            from_ms,
                            to_ms,
                        });
                        let client = app.backend_client.clone();
                        let tx = app.message_tx.clone();
                        let t = ticker.to_string();
                        let iv = app.explorer_peers_last_interval_secs;
                        let runtime = app.runtime.clone();
                        let ctx_c = ctx.clone();
                        runtime.spawn(async move {
                            let res = client
                                .post_correlation_peers(&t, iv, from_ms, to_ms, "close")
                                .await;
                            match res {
                                Ok(response) => {
                                    let _ = tx
                                        .send(AppMessage::CorrelationPeersReady { gen, response });
                                }
                                Err(e) => {
                                    let _ = tx.send(AppMessage::CorrelationPeersFailed {
                                        gen,
                                        message: e.to_string(),
                                    });
                                }
                            }
                            ctx_c.request_repaint();
                        });
                    }
                }
                if app.corr_peers_loading {
                    ui.spinner();
                }
            });
            if let Some(err) = app.corr_peers_error.as_deref() {
                ui.colored_label(egui::Color32::from_rgb(220, 120, 100), err);
            }
            if !app.peer_nav_stack.is_empty() {
                if ui.small_button("← Назад").clicked() {
                    app.navigate_back_from_peer();
                    ctx.request_repaint();
                }
            }
            if range_opt.is_none() {
                ui.label(
                    egui::RichText::new("Окно: видимые свечи или выделение Shift+drag на графике.")
                        .weak()
                        .small(),
                );
            } else if let Some((a, b)) = range_opt {
                ui.label(
                    egui::RichText::new(format!("UTC ms: {} … {}", a, b))
                        .small()
                        .weak(),
                );
            }
            if let Some(ref last) = app.corr_peers_last {
                for w in last.warnings.iter().take(4) {
                    ui.label(
                        egui::RichText::new(w.as_str())
                            .small()
                            .color(egui::Color32::from_rgb(200, 180, 80)),
                    );
                }
            }
            let scroll_h = (panel_h - 96.0).max(80.0);
            egui::ScrollArea::vertical()
                .max_height(scroll_h)
                .show(ui, |ui| {
                    if let Some(last) = app.corr_peers_last.as_ref() {
                        let pos = last.positive.clone();
                        let neg = last.negative.clone();
                        ui.collapsing("Сонаправленные", |ui| {
                            peer_rows_ui(ui, app, ctx, &pos);
                        });
                        ui.collapsing("Противофаза", |ui| {
                            peer_rows_ui(ui, app, ctx, &neg);
                        });
                    } else if !app.corr_peers_loading {
                        ui.label(egui::RichText::new("Нажмите «Найти пиров».").weak().small());
                    }
                });
        },
    );
}

fn peer_rows_ui(
    ui: &mut egui::Ui,
    app: &mut MarketDataExplorer,
    ctx: &egui::Context,
    rows: &[CorrelationPeersPeerRow],
) {
    if rows.is_empty() {
        ui.label(egui::RichText::new("(пусто)").weak().small());
        return;
    }
    let window = app.corr_peers_utc_window;
    let jump_center_ms = window.map(|(f, t)| (f + t) / 2).unwrap_or(0);
    for row in rows {
        let label = format!(
            "{}  ρ={:.3}  n={}  lag={}",
            row.ticker, row.correlation, row.n_points, row.best_lag_buckets
        );
        if ui.button(label).clicked() {
            let stack = app
                .ticker_panel
                .active_ticker
                .clone()
                .zip(window)
                .map(|(t, (f, t0))| (t, f, t0));
            app.navigate_explorer_to_peer(row.ticker.clone(), jump_center_ms, stack);
            ctx.request_repaint();
        }
    }
}
