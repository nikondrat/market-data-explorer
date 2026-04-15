use crate::animation::AnimationState;
use crate::models::OrderBookLevels;
use eframe::egui;

const BID_COLOR: egui::Color32 = egui::Color32::from_rgb(40, 160, 90);
const ASK_COLOR: egui::Color32 = egui::Color32::from_rgb(200, 80, 80);
const BG_COLOR: egui::Color32 = egui::Color32::from_rgb(18, 20, 24);
const GRID_COLOR: egui::Color32 = egui::Color32::from_rgb(40, 44, 52);
const TEXT_OPACITY: u8 = 220;

/// Minimum row height before text becomes unreadable.
const ROW_HEIGHT_MIN: f32 = 11.0;
/// Maximum row height — prevents grotesque stretching when only 1-2 levels present.
const ROW_HEIGHT_MAX: f32 = 32.0;
const PRICE_ZONE_W: f32 = 55.0;
const MIN_TEXT_BAR_W: f32 = 28.0;
const MIN_TEXT_ROW_H: f32 = 10.0;

pub struct OrderBookWidget {
    /// Cache key: (rect size, level count). Invalidated on either change.
    static_cache: Option<(egui::Vec2, usize, Vec<egui::Shape>)>,
    shape_pool: Vec<egui::Shape>,
}

impl OrderBookWidget {
    pub fn new() -> Self {
        Self {
            static_cache: None,
            shape_pool: Vec::with_capacity(100),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        animation: Option<&AnimationState>,
        override_orderbook: Option<&OrderBookLevels>,
        _timeline_idx: usize,
        iceberg_bid: Option<f64>,
        iceberg_ask: Option<f64>,
        available_height: f32,
        highlight_trade_price: Option<f64>,
    ) {
        let available_width = ui.available_width();

        let orderbook = if let Some(ob) = override_orderbook {
            ob.clone()
        } else if let Some(anim) = animation {
            anim.lerp_current()
        } else {
            return;
        };

        let visible_bid_levels = orderbook
            .bids
            .iter()
            .filter(|(p, q)| *p > 0.0 && *q > 0.0)
            .count();
        let visible_ask_levels = orderbook
            .asks
            .iter()
            .filter(|(p, q)| *p > 0.0 && *q > 0.0)
            .count();
        let level_count = visible_bid_levels.max(visible_ask_levels).max(1);

        // Row height: distribute available space evenly but clamp to [ROW_HEIGHT_MIN, ROW_HEIGHT_MAX].
        // This prevents microscopic rows (many levels) and giant blocks (few levels).
        const HEADER_RESERVED: f32 = 24.0;
        let bars_available = (available_height - HEADER_RESERVED).max(0.0);
        let row_h = (bars_available / level_count as f32).clamp(ROW_HEIGHT_MIN, ROW_HEIGHT_MAX);
        let bars_height = row_h * level_count as f32;

        let (total_bid_qty, total_bid_rub) = orderbook
            .bids
            .iter()
            .filter(|(price, qty)| *price > 0.0 && *qty > 0.0)
            .fold((0.0, 0.0), |(q, r), (price, qty)| {
                (q + qty, r + (price * qty))
            });
        let (total_ask_qty, total_ask_rub) = orderbook
            .asks
            .iter()
            .filter(|(price, qty)| *price > 0.0 && *qty > 0.0)
            .fold((0.0, 0.0), |(q, r), (price, qty)| {
                (q + qty, r + (price * qty))
            });

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "BID: {:.0} шт / {:.2}M RUB",
                    total_bid_qty,
                    total_bid_rub / 1_000_000.0
                ))
                .color(egui::Color32::from_rgb(120, 220, 150))
                .size(10.0),
            );
            ui.separator();
            ui.label(
                egui::RichText::new(format!(
                    "ASK: {:.0} шт / {:.2}M RUB",
                    total_ask_qty,
                    total_ask_rub / 1_000_000.0
                ))
                .color(egui::Color32::from_rgb(240, 120, 120))
                .size(10.0),
            );
        });

        ui.add_space(4.0);

        let (rect, _response) = ui.allocate_exact_size(
            egui::vec2(available_width, bars_height),
            egui::Sense::hover(),
        );

        self.render_butterfly(
            ui,
            rect,
            &orderbook,
            level_count,
            iceberg_bid,
            iceberg_ask,
            highlight_trade_price,
        );
    }

    fn render_butterfly(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        orderbook: &OrderBookLevels,
        level_count: usize,
        iceberg_bid: Option<f64>,
        iceberg_ask: Option<f64>,
        highlight_trade_price: Option<f64>,
    ) {
        let painter = ui.painter();

        painter.rect_filled(rect, 0.0, BG_COLOR);

        // Invalidate static cache when rect size or level count changes.
        let size_changed = self
            .static_cache
            .as_ref()
            .map(|(cached_size, cached_levels, _)| {
                *cached_size != rect.size() || *cached_levels != level_count
            })
            .unwrap_or(true);

        if size_changed {
            let static_shapes = self.create_static_layer(&rect, level_count);
            self.static_cache = Some((rect.size(), level_count, static_shapes));
        }

        if let Some((_, _, ref shapes)) = self.static_cache {
            painter.extend(shapes.iter().cloned());
        }

        self.render_bars(
            ui,
            painter,
            &rect,
            orderbook,
            level_count,
            iceberg_bid,
            iceberg_ask,
            highlight_trade_price,
        );
    }

    fn create_static_layer(&self, rect: &egui::Rect, level_count: usize) -> Vec<egui::Shape> {
        let mut shapes = Vec::with_capacity(level_count + 2);
        let center_x = rect.center().x;

        for i in 0..=level_count {
            let y = rect.top() + (i as f32 * rect.height() / level_count as f32);
            shapes.push(egui::Shape::line_segment(
                [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
                egui::Stroke::new(0.5, GRID_COLOR),
            ));
        }

        shapes.push(egui::Shape::line_segment(
            [
                egui::pos2(center_x, rect.top()),
                egui::pos2(center_x, rect.bottom()),
            ],
            egui::Stroke::new(2.0, egui::Color32::from_rgb(80, 84, 92)),
        ));

        shapes
    }

    fn render_bars(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: &egui::Rect,
        orderbook: &OrderBookLevels,
        level_count: usize,
        iceberg_bid: Option<f64>,
        iceberg_ask: Option<f64>,
        highlight_trade_price: Option<f64>,
    ) {
        let global_max_qty = orderbook
            .bids
            .iter()
            .chain(orderbook.asks.iter())
            .filter(|(p, q)| *p > 0.0 && *q > 0.0)
            .map(|(_, qty)| qty.abs())
            .fold(0.0f64, f64::max);

        if global_max_qty <= f64::EPSILON {
            return;
        }

        let bar_area_w = ((rect.width() / 2.0) - PRICE_ZONE_W).max(0.0);
        let center_x = rect.center().x;
        let bar_height = rect.height() / level_count as f32;

        let rows = build_rows(&orderbook.bids, &orderbook.asks, level_count);

        fn price_matches_highlight(hp: f64, level: f64) -> bool {
            if level <= 0.0 {
                return false;
            }
            let eps = (hp.abs() * 1e-6).max(1e-6);
            (level - hp).abs() <= eps
        }

        let mut trade_highlight_line_drawn = false;
        for (i, row) in rows.iter().enumerate() {
            let y = rect.top() + i as f32 * bar_height;
            let row_h = (bar_height - 1.0).max(1.0);
            let show_text = bar_height >= MIN_TEXT_ROW_H;

            if row.bid_qty > 0.0 {
                let bar_w = (row.bid_qty / global_max_qty * bar_area_w as f64) as f32;
                let bar_rect = egui::Rect::from_min_size(
                    egui::pos2(center_x - bar_w, y),
                    egui::vec2(bar_w, row_h),
                );
                let color = calculate_bar_color(BID_COLOR, row.bid_qty, global_max_qty);

                if iceberg_bid.map_or(false, |pl| (row.bid_price - pl).abs() < 0.0001) {
                    let glow = egui::Color32::from_rgba_unmultiplied(0, 255, 255, 100);
                    painter.rect_filled(bar_rect.expand(2.0), 2.0, glow);
                    let icon_pos = egui::pos2(bar_rect.left() - 15.0, y + bar_height * 0.3);
                    painter.text(
                        icon_pos,
                        egui::Align2::RIGHT_TOP,
                        "⚡⚓",
                        egui::FontId::proportional(10.0),
                        egui::Color32::WHITE,
                    );
                }

                self.shape_pool
                    .push(egui::Shape::rect_filled(bar_rect, 0.0, color));

                if show_text && bar_w > MIN_TEXT_BAR_W {
                    let text_pos = egui::pos2(center_x - 4.0, y + bar_height * 0.3);
                    let shape = ui.fonts(|f| {
                        egui::Shape::text(
                            f,
                            text_pos,
                            egui::Align2::RIGHT_TOP,
                            format!("{:.0}", row.bid_qty),
                            egui::FontId::proportional(10.0),
                            egui::Color32::from_rgba_unmultiplied(255, 255, 255, TEXT_OPACITY),
                        )
                    });
                    self.shape_pool.push(shape);
                }

                if show_text {
                    let price_pos = egui::pos2(rect.left() + 4.0, y + bar_height * 0.3);
                    let shape = ui.fonts(|f| {
                        egui::Shape::text(
                            f,
                            price_pos,
                            egui::Align2::LEFT_TOP,
                            format!("{:.2}", row.bid_price),
                            egui::FontId::proportional(9.0),
                            egui::Color32::from_rgb(220, 220, 220),
                        )
                    });
                    self.shape_pool.push(shape);
                }
            }

            if row.ask_qty > 0.0 {
                let bar_w = (row.ask_qty / global_max_qty * bar_area_w as f64) as f32;
                let bar_rect =
                    egui::Rect::from_min_size(egui::pos2(center_x, y), egui::vec2(bar_w, row_h));
                let color = calculate_bar_color(ASK_COLOR, row.ask_qty, global_max_qty);

                if iceberg_ask.map_or(false, |pl| (row.ask_price - pl).abs() < 0.0001) {
                    let glow = egui::Color32::from_rgba_unmultiplied(255, 0, 255, 100);
                    painter.rect_filled(bar_rect.expand(2.0), 2.0, glow);
                    let icon_pos = egui::pos2(bar_rect.right() + 15.0, y + bar_height * 0.3);
                    painter.text(
                        icon_pos,
                        egui::Align2::LEFT_TOP,
                        "⚓⚡",
                        egui::FontId::proportional(10.0),
                        egui::Color32::WHITE,
                    );
                }

                self.shape_pool
                    .push(egui::Shape::rect_filled(bar_rect, 0.0, color));

                if show_text && bar_w > MIN_TEXT_BAR_W {
                    let text_pos = egui::pos2(center_x + 4.0, y + bar_height * 0.3);
                    let shape = ui.fonts(|f| {
                        egui::Shape::text(
                            f,
                            text_pos,
                            egui::Align2::LEFT_TOP,
                            format!("{:.0}", row.ask_qty),
                            egui::FontId::proportional(10.0),
                            egui::Color32::from_rgba_unmultiplied(255, 255, 255, TEXT_OPACITY),
                        )
                    });
                    self.shape_pool.push(shape);
                }

                if show_text {
                    let price_pos = egui::pos2(rect.right() - 4.0, y + bar_height * 0.3);
                    let shape = ui.fonts(|f| {
                        egui::Shape::text(
                            f,
                            price_pos,
                            egui::Align2::RIGHT_TOP,
                            format!("{:.2}", row.ask_price),
                            egui::FontId::proportional(9.0),
                            egui::Color32::from_rgb(220, 220, 220),
                        )
                    });
                    self.shape_pool.push(shape);
                }
            }

            if let Some(hp) = highlight_trade_price {
                let hit = price_matches_highlight(hp, row.bid_price)
                    || price_matches_highlight(hp, row.ask_price);
                if hit {
                    trade_highlight_line_drawn = true;
                    let mid_y = y + row_h * 0.5;
                    self.shape_pool.push(egui::Shape::line_segment(
                        [
                            egui::pos2(rect.left(), mid_y),
                            egui::pos2(rect.right(), mid_y),
                        ],
                        egui::Stroke::new(
                            2.5,
                            egui::Color32::from_rgba_unmultiplied(255, 220, 80, 250),
                        ),
                    ));
                }
            }
        }

        if let Some(hp) = highlight_trade_price {
            if hp.is_finite()
                && hp > 0.0
                && !trade_highlight_line_drawn
                && !rows.is_empty()
            {
                let mut best: Option<(f64, usize)> = None;
                for (i, row) in rows.iter().enumerate() {
                    let mut d = f64::MAX;
                    if row.bid_price > 0.0 {
                        d = d.min((row.bid_price - hp).abs());
                    }
                    if row.ask_price > 0.0 {
                        d = d.min((row.ask_price - hp).abs());
                    }
                    if d < f64::MAX {
                        let replace = best.map_or(true, |(bd, _)| d < bd);
                        if replace {
                            best = Some((d, i));
                        }
                    }
                }
                if let Some((_, i)) = best {
                    let y = rect.top() + i as f32 * bar_height;
                    let row_h2 = (bar_height - 1.0).max(1.0);
                    let mid_y = y + row_h2 * 0.5;
                    self.shape_pool.push(egui::Shape::line_segment(
                        [
                            egui::pos2(rect.left(), mid_y),
                            egui::pos2(rect.right(), mid_y),
                        ],
                        egui::Stroke::new(
                            1.5,
                            egui::Color32::from_rgba_unmultiplied(255, 200, 100, 180),
                        ),
                    ));
                }
            }
        }

        painter.extend(self.shape_pool.drain(..));
    }
}

fn calculate_bar_color(base: egui::Color32, qty: f64, max_qty: f64) -> egui::Color32 {
    let intensity = (qty / max_qty).min(1.0).max(0.0) as f32;
    let brightness_factor = 0.4 + (intensity * 0.6);

    egui::Color32::from_rgb(
        (base.r() as f32 * brightness_factor) as u8,
        (base.g() as f32 * brightness_factor) as u8,
        (base.b() as f32 * brightness_factor) as u8,
    )
}

#[derive(Default, Clone)]
struct OrderBookRow {
    bid_price: f64,
    bid_qty: f64,
    ask_price: f64,
    ask_qty: f64,
}

fn build_rows(bids: &[(f64, f64)], asks: &[(f64, f64)], level_count: usize) -> Vec<OrderBookRow> {
    let mut rows = vec![OrderBookRow::default(); level_count];
    for (i, (price, qty)) in bids
        .iter()
        .filter(|(p, q)| *p > 0.0 && *q > 0.0)
        .take(level_count)
        .enumerate()
    {
        rows[i].bid_price = *price;
        rows[i].bid_qty = *qty;
    }
    for (i, (price, qty)) in asks
        .iter()
        .filter(|(p, q)| *p > 0.0 && *q > 0.0)
        .take(level_count)
        .enumerate()
    {
        rows[i].ask_price = *price;
        rows[i].ask_qty = *qty;
    }
    rows
}
