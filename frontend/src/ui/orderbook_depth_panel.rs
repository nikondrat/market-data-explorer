use crate::animation::AnimationState;
use crate::formatting::format_number;
use crate::models::{MarketDataPoint, OrderBookLevels};
use crate::quant_metrics::MetricsCache;
use crate::time_display::{format_display_time, DisplayTimezone};
use crate::ui::OrderBookWidget;
use eframe::egui;

pub struct OrderBookDepthPanel {
    orderbook_widget: OrderBookWidget,
}

impl OrderBookDepthPanel {
    pub fn new() -> Self {
        Self {
            orderbook_widget: OrderBookWidget::new(),
        }
    }

    /// `snapshot_time_utc` — UTC-время точки, к которой относятся уровни стакана (как у последней видимой свечи на графике).
    pub(crate) fn render_title(
        &self,
        ui: &mut egui::Ui,
        snapshot_time_utc: Option<&str>,
        display_mode: &DisplayTimezone,
    ) {
        ui.vertical(|ui| {
            ui.label(
                egui::RichText::new("[ORDERBOOK DEPTH]")
                    .color(egui::Color32::from_rgb(255, 140, 0))
                    .size(14.0)
                    .strong(),
            );
            let sub = match snapshot_time_utc {
                Some(t) => {
                    let formatted = format_display_time(t, display_mode);
                    format!("Снимок: {formatted}")
                }
                None => "Снимок: время неизвестно (сверьте с меткой на графике)".to_string(),
            };
            ui.label(
                egui::RichText::new(sub)
                    .size(11.0)
                    .color(egui::Color32::from_rgb(150, 155, 168)),
            );
        });
        ui.add_space(8.0);
    }

    fn render_volume_columns(&self, ui: &mut egui::Ui, point: Option<&MarketDataPoint>) {
        let (ask_cap, bid_cap) = match point {
            Some(p) => (
                p.ask_capacity_rub.unwrap_or(0.0),
                p.bid_capacity_rub.unwrap_or(0.0),
            ),
            None => (0.0, 0.0),
        };

        let total = ask_cap + bid_cap;

        if total == 0.0 {
            ui.label(egui::RichText::new("No volume data").color(egui::Color32::GRAY));
            return;
        }

        let ask_pct = ((ask_cap / total * 100.0).round() as i32).max(0).min(100);
        let bid_pct = ((bid_cap / total * 100.0).round() as i32).max(0).min(100);

        let available_width = ui.available_width();

        if available_width < 200.0 {
            ui.vertical(|ui| {
                ui.label(egui::RichText::new("Volume").color(egui::Color32::GRAY));
                ui.label(
                    egui::RichText::new(format!("A: {} ({}%)", format_number(ask_cap), ask_pct))
                        .size(11.0),
                );
                ui.label(
                    egui::RichText::new(format!("B: {} ({}%)", format_number(bid_cap), bid_pct))
                        .size(11.0),
                );
            });
        } else {
            ui.columns(2, |cols| {
                // BID column (left)
                cols[0].vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("BID")
                            .color(egui::Color32::from_rgb(99, 255, 99))
                            .strong(),
                    );

                    ui.label(
                        egui::RichText::new(format_number(bid_cap))
                            .size(18.0)
                            .color(egui::Color32::WHITE),
                    );

                    let progress = (bid_cap / total) as f32;
                    let bar = egui::widgets::ProgressBar::new(progress)
                        .fill(egui::Color32::from_rgb(99, 255, 99))
                        .desired_height(8.0);
                    ui.add(bar);

                    ui.label(
                        egui::RichText::new(format!("{}%", bid_pct))
                            .size(12.0)
                            .color(egui::Color32::LIGHT_GRAY),
                    );
                });

                // ASK column (right)
                cols[1].vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new("ASK")
                            .color(egui::Color32::from_rgb(255, 99, 99))
                            .strong(),
                    );

                    ui.label(
                        egui::RichText::new(format_number(ask_cap))
                            .size(18.0)
                            .color(egui::Color32::WHITE),
                    );

                    let progress = (ask_cap / total) as f32;
                    let bar = egui::widgets::ProgressBar::new(progress)
                        .fill(egui::Color32::from_rgb(255, 99, 99))
                        .desired_height(8.0);
                    ui.add(bar);

                    ui.label(
                        egui::RichText::new(format!("{}%", ask_pct))
                            .size(12.0)
                            .color(egui::Color32::LIGHT_GRAY),
                    );
                });
            });
        }

        ui.add_space(8.0);
    }

    /// Тело панели без заголовка `[ORDERBOOK DEPTH]` — для строки с кнопкой скриншота рядом с заголовком.
    pub fn show_body(
        &mut self,
        ui: &mut egui::Ui,
        current_point: Option<&MarketDataPoint>,
        metrics_cache: &MetricsCache,
        orderbook_animation: Option<&AnimationState>,
        override_orderbook: Option<&OrderBookLevels>,
        _display_mode: &DisplayTimezone,
        highlight_trade_price: Option<f64>,
    ) {
        self.render_volume_columns(ui, current_point);

        ui.separator();
        ui.add_space(8.0);

        let available_h = ui.available_height().max(60.0);
        let available_w = ui.available_width();

        let override_ob =
            override_orderbook.or_else(|| current_point.and_then(|p| p.orderbook.as_ref()));

        if orderbook_animation.is_some() || override_ob.is_some() {
            ui.allocate_ui(egui::vec2(available_w, available_h), |ui| {
                self.orderbook_widget.show(
                    ui,
                    orderbook_animation,
                    override_ob,
                    0,
                    metrics_cache.iceberg_bid,
                    metrics_cache.iceberg_ask,
                    available_h,
                    highlight_trade_price,
                );
            });
        } else {
            ui.allocate_ui(egui::vec2(available_w, available_h), |ui| {
                ui.centered_and_justified(|ui| {
                    ui.label(egui::RichText::new("No orderbook data").color(egui::Color32::GRAY));
                });
            });
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        current_point: Option<&MarketDataPoint>,
        metrics_cache: &MetricsCache,
        orderbook_animation: Option<&AnimationState>,
        override_orderbook: Option<&OrderBookLevels>,
        display_mode: &DisplayTimezone,
        snapshot_time_utc: Option<&str>,
        highlight_trade_price: Option<f64>,
    ) {
        self.render_title(ui, snapshot_time_utc, display_mode);
        self.show_body(
            ui,
            current_point,
            metrics_cache,
            orderbook_animation,
            override_orderbook,
            display_mode,
            highlight_trade_price,
        );
    }
}
