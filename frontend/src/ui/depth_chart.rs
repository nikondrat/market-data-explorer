use crate::models::{MarketDataPoint, OrderBookLevels};
use crate::quant_metrics::{MetricsCache, ToxicityLevel};
use crate::time_display::{format_display_time, DisplayTimezone};
use eframe::egui;

pub struct DepthChartWidget;

impl DepthChartWidget {
    pub fn show(
        ui: &mut egui::Ui,
        data_point: Option<&MarketDataPoint>,
        timeline_idx: usize,
        cached_shapes: &mut Option<(usize, Vec<egui::Shape>)>,
        metrics_cache: &MetricsCache,
        display_mode: &DisplayTimezone,
    ) {
        if data_point.is_none() {
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(18, 20, 24))
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(100.0);
                        ui.colored_label(
                            egui::Color32::from_rgb(200, 100, 100),
                            egui::RichText::new("⚠ No data loaded").size(16.0),
                        );
                        ui.label("Select a ticker and click 'Load Data' to begin");
                    });
                });
            return;
        }

        let point = data_point.unwrap();

        egui::Frame::none()
            .fill(egui::Color32::from_rgb(18, 20, 24))
            .inner_margin(egui::Margin::same(12.0))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    // --- ORDER BOOK Visualization at TOP (first) ---
                    ui.label(
                        egui::RichText::new("📊 ORDER BOOK")
                            .color(egui::Color32::from_rgb(255, 140, 0)),
                    );

                    egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .show(ui, |ui| {
                            if let Some(ref ob) = point.orderbook {
                                Self::render_orderbook_bars(ui, ob, timeline_idx, cached_shapes);
                            } else {
                                ui.label("L2 data not available");
                            }
                        });

                    ui.add_space(8.0);

                    // --- Ticker/Price/Timestamp BELOW orderbook ---
                    ui.label(
                        egui::RichText::new(point.ticker.as_deref().unwrap_or("—"))
                            .strong()
                            .size(16.0),
                    );

                    if let Some(mid) = point.mid_price {
                        ui.label(format!("{:.2} RUB", mid));
                    }

                    if let Some(time) = &point.time {
                        ui.label(
                            egui::RichText::new(format_display_time(time, display_mode))
                                .size(11.0)
                                .color(egui::Color32::GRAY),
                        );
                    }

                    ui.add_space(8.0);

                    // --- Metrics Grid: 2 columns × 2 rows ---
                    let available_width = ui.available_width();

                    if available_width < 200.0 {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new("Metrics").color(egui::Color32::GRAY));
                            Self::render_liquidity_cell(ui, point);
                            Self::render_dynamics_cell(ui, metrics_cache);
                            Self::render_imbalance_cell(ui, point);
                            Self::render_orders_cell(ui, metrics_cache);
                        });
                    } else {
                        ui.columns(2, |cols| {
                            // Left column: LIQUIDITY, DYNAMICS
                            Self::render_liquidity_cell(&mut cols[0], point);
                            Self::render_dynamics_cell(&mut cols[0], metrics_cache);

                            // Right column: IMBALANCE, ORDERS
                            Self::render_imbalance_cell(&mut cols[1], point);
                            Self::render_orders_cell(&mut cols[1], metrics_cache);
                        });
                    }

                    ui.add_space(8.0);

                    // Original visualization (bid/ask bars)
                    Self::draw_depth_bars(ui, point);
                });
            });
    }

    fn render_orderbook_bars(
        ui: &mut egui::Ui,
        ob: &OrderBookLevels,
        timeline_idx: usize,
        cached_shapes: &mut Option<(usize, Vec<egui::Shape>)>,
    ) {
        const BAR_HEIGHT: f32 = 10.0;
        const BAR_SPACING: f32 = 12.0;
        const TOTAL_BARS: usize = 40;

        let available_width = ui.available_size().x;
        let total_height = (TOTAL_BARS as f32) * BAR_SPACING;

        // Generate max_qty for cache check and empty detection
        let max_qty = ob
            .bids
            .iter()
            .chain(ob.asks.iter())
            .map(|(_, qty)| *qty)
            .fold(0.0f64, f64::max);

        if max_qty == 0.0 {
            ui.label("Empty orderbook");
            return;
        }

        // Allocate space for bars
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(available_width, total_height),
            egui::Sense::hover(),
        );
        let origin = rect.min;

        // Check cache
        if let Some((cached_idx, shapes)) = cached_shapes {
            if *cached_idx == timeline_idx {
                let painter = ui.painter();
                for shape in shapes {
                    let translated = translate_shape(shape, origin);
                    painter.add(translated);
                }
                return;
            }
        }

        // Generate new shapes

        let mut shapes = Vec::with_capacity(TOTAL_BARS);

        // Draw asks (top to bottom: best ask first) - 20 red bars
        for (i, (_, qty)) in ob.asks.iter().take(20).enumerate() {
            let bar_width = (qty / max_qty * available_width as f64) as f32;
            let y_offset = i as f32 * BAR_SPACING;

            let rect = egui::Rect::from_min_size(
                egui::Pos2::new(0.0, y_offset),
                egui::vec2(bar_width, BAR_HEIGHT),
            );

            shapes.push(egui::Shape::rect_filled(
                rect,
                0.0,
                egui::Color32::from_rgb(255, 99, 99),
            ));
        }

        // Draw bids (top to bottom: best bid first) - 20 green bars
        let bid_y_start = 20.0 * BAR_SPACING;
        for (i, (_, qty)) in ob.bids.iter().take(20).enumerate() {
            let bar_width = (qty / max_qty * available_width as f64) as f32;
            let y_offset = bid_y_start + i as f32 * BAR_SPACING;

            let rect = egui::Rect::from_min_size(
                egui::Pos2::new(0.0, y_offset),
                egui::vec2(bar_width, BAR_HEIGHT),
            );

            shapes.push(egui::Shape::rect_filled(
                rect,
                0.0,
                egui::Color32::from_rgb(99, 255, 99),
            ));
        }

        // Paint shapes (translate to actual position)
        let painter = ui.painter();
        for shape in &shapes {
            let translated = translate_shape(shape, origin);
            painter.add(translated);
        }

        // Cache for next frame (store with relative coords, origin added when drawing)
        *cached_shapes = Some((timeline_idx, shapes));
    }

    fn render_liquidity_cell(ui: &mut egui::Ui, point: &MarketDataPoint) {
        ui.group(|ui| {
            ui.label(
                egui::RichText::new("💰 LIQUIDITY")
                    .strong()
                    .color(egui::Color32::WHITE),
            );

            if let Some(spread) = point.spread_bps {
                ui.label(
                    egui::RichText::new(format!("Spread: {:.2} bps", spread))
                        .color(egui::Color32::WHITE),
                );
            }

            if let (Some(bid), Some(ask)) = (point.bid_capacity_rub, point.ask_capacity_rub) {
                let total = bid + ask;
                ui.label(
                    egui::RichText::new(format!("Total Cap: {:.2}M RUB", total / 1_000_000.0))
                        .color(egui::Color32::WHITE),
                );

                let score = if total > 5_000_000.0 {
                    "🟢 HIGH"
                } else if total > 1_000_000.0 {
                    "🟡 MEDIUM"
                } else {
                    "🔴 LOW"
                };
                ui.label(
                    egui::RichText::new(format!("Score: {}", score)).color(egui::Color32::WHITE),
                );
            }
        });
    }

    fn render_imbalance_cell(ui: &mut egui::Ui, point: &MarketDataPoint) {
        ui.group(|ui| {
            ui.label(
                egui::RichText::new("⚖️ IMBALANCE")
                    .strong()
                    .color(egui::Color32::WHITE),
            );

            if let (Some(bid), Some(ask)) = (point.bid_capacity_rub, point.ask_capacity_rub) {
                let total = bid + ask;
                if total > 0.0 {
                    let bid_pct = bid / total * 100.0;
                    let ask_pct = ask / total * 100.0;

                    ui.label(
                        egui::RichText::new(format!(
                            "Bid: {:.2}M ({:.1}%) 🟢",
                            bid / 1_000_000.0,
                            bid_pct
                        ))
                        .color(egui::Color32::WHITE),
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "Ask: {:.2}M ({:.1}%) 🔴",
                            ask / 1_000_000.0,
                            ask_pct
                        ))
                        .color(egui::Color32::WHITE),
                    );

                    let pressure = if bid > ask * 1.2 {
                        "+🟢 BUYERS"
                    } else if ask > bid * 1.2 {
                        "+🔴 SELLERS"
                    } else {
                        "⚖️ NEUTRAL"
                    };
                    ui.label(
                        egui::RichText::new(format!("Pressure: {}", pressure))
                            .color(egui::Color32::WHITE),
                    );
                }
            }
        });
    }

    fn render_dynamics_cell(ui: &mut egui::Ui, cache: &MetricsCache) {
        ui.group(|ui| {
            ui.label(
                egui::RichText::new("📈 DYNAMICS")
                    .strong()
                    .color(egui::Color32::WHITE),
            );

            if let Some(vol) = cache.volatility {
                ui.label(
                    egui::RichText::new(format!("Volatility: {:.4}", vol))
                        .color(egui::Color32::WHITE),
                );
            }

            if let Some(vwap) = cache.vwap {
                ui.label(
                    egui::RichText::new(format!("CWAP: {:.2}", vwap)).color(egui::Color32::WHITE),
                );
            }

            if let Some(mom) = cache.momentum {
                let color = if mom > 0.0 {
                    egui::Color32::GREEN
                } else {
                    egui::Color32::RED
                };
                ui.label(egui::RichText::new(format!("Momentum: {:.2}%", mom)).color(color));
            }
        });
    }

    fn render_orders_cell(ui: &mut egui::Ui, cache: &MetricsCache) {
        ui.group(|ui| {
            ui.label(
                egui::RichText::new("📦 ORDERS")
                    .strong()
                    .color(egui::Color32::WHITE),
            );

            let stats = &cache.order_stats;
            ui.label(
                egui::RichText::new(format!("Avg Bid Size: {:.0}", stats.avg_bid_size))
                    .color(egui::Color32::WHITE),
            );
            ui.label(
                egui::RichText::new(format!("Avg Ask Size: {:.0}", stats.avg_ask_size))
                    .color(egui::Color32::WHITE),
            );
            ui.label(
                egui::RichText::new(format!("Top Bid Qty: {:.0}", stats.top_bid_qty))
                    .color(egui::Color32::WHITE),
            );
            ui.label(
                egui::RichText::new(format!("Top Ask Qty: {:.0}", stats.top_ask_qty))
                    .color(egui::Color32::WHITE),
            );

            let tox = match cache.toxicity {
                ToxicityLevel::Clean => "🟢 CLEAN",
                ToxicityLevel::Low => "🟡 LOW",
                ToxicityLevel::Medium => "🟠 MEDIUM",
                ToxicityLevel::High => "🔴 HIGH",
            };
            ui.label(egui::RichText::new(format!("Toxicity: {}", tox)).color(egui::Color32::WHITE));
        });
    }

    fn draw_depth_bars(ui: &mut egui::Ui, point: &MarketDataPoint) {
        use egui_plot::{Bar, BarChart, Legend, Plot, PlotBounds};

        let bid_mln = point.bid_capacity_rub.unwrap_or(0.0) / 1_000_000.0;
        let ask_mln = point.ask_capacity_rub.unwrap_or(0.0) / 1_000_000.0;

        let bid_bar = Bar::new(-0.5, bid_mln)
            .width(0.8)
            .name("BID")
            .fill(egui::Color32::from_rgb(0, 180, 80));

        let ask_bar = Bar::new(0.5, ask_mln)
            .width(0.8)
            .name("ASK")
            .fill(egui::Color32::from_rgb(255, 80, 80));

        Plot::new("depth_chart")
            .height(400.0)
            .show_axes(true)
            .show_grid(true)
            .allow_zoom(false)
            .allow_drag(false)
            .allow_scroll(false)
            .legend(Legend::default().position(egui_plot::Corner::RightTop))
            .show(ui, |plot_ui| {
                plot_ui.set_plot_bounds(PlotBounds::from_min_max(
                    [-1.5, 0.0],
                    [1.5, (bid_mln.max(ask_mln) * 1.2)],
                ));
                plot_ui.bar_chart(BarChart::new(vec![bid_bar]));
                plot_ui.bar_chart(BarChart::new(vec![ask_bar]));
            });
    }
}

/// Translates a Shape by the given offset (for cached shapes with relative coords).
fn translate_shape(shape: &egui::Shape, offset: egui::Pos2) -> egui::Shape {
    match shape {
        egui::Shape::Rect(rect_shape) => egui::Shape::rect_filled(
            rect_shape.rect.translate(offset.to_vec2()),
            rect_shape.rounding,
            rect_shape.fill,
        ),
        other => other.clone(),
    }
}
