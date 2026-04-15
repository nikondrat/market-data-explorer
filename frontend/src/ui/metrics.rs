use eframe::egui;
use crate::models::MarketDataPoint;
use crate::time_display::{DisplayTimezone, format_display_time};

pub struct MetricsPanel;

impl MetricsPanel {
    pub fn show(ui: &mut egui::Ui, data_point: Option<&MarketDataPoint>, display_mode: &DisplayTimezone) {
        ui.heading("Metrics");
        
        if let Some(point) = data_point {
            egui::Grid::new("metrics_grid")
                .num_columns(2)
                .spacing([40.0, 8.0])
                .striped(true)
                .show(ui, |ui| {
                    ui.label("Ticker:");
                    ui.label(point.ticker.as_deref().unwrap_or("—"));
                    ui.end_row();
                    
                    if let Some(time) = &point.time {
                        ui.label("Time:");
                        ui.label(format_display_time(time, display_mode));
                        ui.end_row();
                    }
                    
                    ui.label("Mid Price:");
                    ui.label(point.mid_price.map(|v| format!("{:.2}", v)).unwrap_or_else(|| "—".to_string()));
                    ui.end_row();

                    ui.label("Spread (bps):");
                    ui.label(point.spread_bps.map(|v| format!("{:.2}", v)).unwrap_or_else(|| "—".to_string()));
                    ui.end_row();

                    ui.separator();
                    ui.separator();
                    ui.end_row();

                    ui.label("Bid Capacity (₽):");
                    ui.label(point.bid_capacity_rub.map(|v| format!("{:.0}", v)).unwrap_or_else(|| "—".to_string()));
                    ui.end_row();

                    ui.label("Ask Capacity (₽):");
                    ui.label(point.ask_capacity_rub.map(|v| format!("{:.0}", v)).unwrap_or_else(|| "—".to_string()));
                    ui.end_row();

                    ui.label("Total Capacity (₽):");
                    ui.label(point.total_capacity_rub.map(|v| format!("{:.0}", v)).unwrap_or_else(|| "—".to_string()));
                    ui.end_row();

                    ui.separator();
                    ui.separator();
                    ui.end_row();

                    ui.label("Imbalance Top1:");
                    ui.label(point.imbalance_top1.map(|v| format!("{:.4}", v)).unwrap_or_else(|| "—".to_string()));
                    ui.end_row();

                    ui.label("Imbalance Top5:");
                    ui.label(point.imbalance_top5.map(|v| format!("{:.4}", v)).unwrap_or_else(|| "—".to_string()));
                    ui.end_row();

                    ui.label("Pressure Score:");
                    ui.label(point.pressure_score.map(|v| format!("{:.2}", v)).unwrap_or_else(|| "—".to_string()));
                    ui.end_row();
                });

            ui.with_layout(
                egui::Layout::top_down(egui::Align::Center),
                |_ui| {},
            );
        } else {
            ui.label("No data selected");
        }
    }
}
