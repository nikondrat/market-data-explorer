use eframe::egui;

use crate::formatting::{format_number, input_text_color_for_widget};
use crate::models::TickerMetadata;
use crate::ui::{compact_button, compact_drag_value, icon_button, wide_button, TRASH, XMARK};
use std::collections::HashMap;

pub struct TickerPanel {
    search_query: String,
    selected_tickers: Vec<String>,
    pub active_ticker: Option<String>, // Currently viewed ticker
    min_volume_rub: f64,               // Minimum total volume filter (RUB)
}

impl TickerPanel {
    pub fn new() -> Self {
        Self {
            search_query: String::new(),
            selected_tickers: Vec::new(),
            active_ticker: None,
            min_volume_rub: 0.0, // No filter by default
        }
    }

    pub fn selected_tickers(&self) -> &[String] {
        &self.selected_tickers
    }

    pub fn set_loaded_tickers(&mut self, tickers: Vec<String>) {
        self.selected_tickers = tickers;
        if !self.selected_tickers.is_empty() && self.active_ticker.is_none() {
            self.active_ticker = Some(self.selected_tickers[0].clone());
        }
    }

    /// Sets the currently viewed ticker (e.g. after loading new data).
    pub fn set_active_ticker(&mut self, ticker: Option<String>) {
        self.active_ticker = ticker;
    }

    /// Активировать тикер (добавить в выбранные при необходимости) — навигация пиров и т.п.
    pub fn activate_peer_ticker(&mut self, ticker: String) {
        if !self.selected_tickers.iter().any(|t| t == &ticker) {
            self.selected_tickers.push(ticker.clone());
        }
        self.active_ticker = Some(ticker);
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        available_tickers: &[String],
        ticker_metadata: &HashMap<String, TickerMetadata>,
    ) -> TickerPanelAction {
        let mut action = TickerPanelAction::None;

        egui::Frame::none()
            .fill(egui::Color32::from_rgb(15, 17, 21))  // Darker background
            .inner_margin(12.0)
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().max(1.0));
                // Header
                ui.horizontal(|ui| {
                    ui.heading(egui::RichText::new("[TICKERS]")
                        .color(egui::Color32::from_rgb(255, 140, 0))
                        .size(14.0));
                    
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(format!("{} selected", self.selected_tickers.len()))
                            .color(egui::Color32::from_rgb(150, 160, 170))
                            .size(11.0));
                    });
                });
                
                ui.add_space(8.0);
                
                // Search box
                let prev = ui.visuals().override_text_color;
                ui.visuals_mut().override_text_color = Some(input_text_color_for_widget(ui));
                ui.add(
                    egui::TextEdit::singleline(&mut self.search_query)
                        .hint_text("[Search] tickers...")
                        .desired_width(ui.available_width())
                );
                ui.visuals_mut().override_text_color = prev;
                
                ui.add_space(8.0);
                
                // Volume filter
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(20, 23, 28))
                    .inner_margin(8.0)
                    .rounding(4.0)
                    .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(40, 45, 50)))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new("[VOLUME FILTER (RUB)]")
                            .color(egui::Color32::from_rgb(200, 210, 220))
                            .size(10.0)
                            .strong());
                        
                        if ticker_metadata.is_empty() {
                            ui.label(egui::RichText::new("⏳ Loading metadata...")
                                .color(egui::Color32::from_rgb(120, 130, 140))
                                .size(9.0)
                                .italics());
                        }
                        
                        ui.add_space(4.0);
                        
                        // Min volume row — поле в стиле кнопок, без стрелок; изменение перетаскиванием.
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Min:").color(egui::Color32::from_rgb(150, 200, 255)).size(11.0));
                            let r = compact_drag_value(
                                ui,
                                &mut self.min_volume_rub,
                                10_000.0, // шаг 10 тысяч
                                0.0..=f64::INFINITY,
                                " RUB",
                            );
                            r.on_hover_text("Перетащите влево/вправо, шаг 10 000");
                        });
                        
                        ui.add_space(4.0);
                        
                        // Quick presets
                        ui.horizontal(|ui| {
                            if compact_button(ui, "500k", "Min volume 500k ₽").clicked() {
                                self.min_volume_rub = 500_000.0;
                            }
                            if compact_button(ui, "1M", "Min volume 1M ₽").clicked() {
                                self.min_volume_rub = 1_000_000.0;
                            }
                            if compact_button(ui, "Reset", "Reset volume filter").clicked() {
                                self.min_volume_rub = 0.0;
                            }
                        });
                    });
                
                ui.add_space(8.0);
                
                // Selected tickers section — ограничение по ширине как в AVAILABLE
                if !self.selected_tickers.is_empty() {
                    let loaded_max_w = ui.available_width().max(1.0);
                    egui::Frame::none()
                        .fill(egui::Color32::from_rgb(25, 28, 33))
                        .inner_margin(8.0)
                        .rounding(4.0)
                        .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(50, 55, 65)))
                        .show(ui, |ui| {
                            ui.set_max_width(loaded_max_w);
                            ui.label(egui::RichText::new("LOADED")
                                .color(egui::Color32::from_rgb(200, 210, 220))
                                .size(10.0)
                                .strong());
                            
                            ui.add_space(4.0);
                            
                            let mut to_remove = None;
                            for (idx, ticker) in self.selected_tickers.iter().enumerate() {
                                let is_active = self.active_ticker.as_ref() == Some(ticker);
                                
                                ui.horizontal(|ui| {
                                    ui.set_max_width(loaded_max_w - 16.0);
                                    let btn_w = ui.available_width() - 32.0;
                                    let btn = ui.add_sized(
                                        [btn_w.max(1.0), 28.0],
                                        egui::Button::new(egui::RichText::new(ticker.as_str())
                                            .color(if is_active { 
                                                egui::Color32::from_rgb(255, 200, 0) 
                                            } else { 
                                                egui::Color32::from_rgb(100, 200, 255) 
                                            })
                                            .size(13.0)
                                            .strong())
                                            .fill(if is_active {
                                                egui::Color32::from_rgb(60, 50, 0)
                                            } else {
                                                egui::Color32::TRANSPARENT
                                            })
                                    );
                                    
                                    if btn.clicked() {
                                        self.active_ticker = Some(ticker.clone());
                                        action = TickerPanelAction::SwitchTicker(ticker.clone());
                                    }
                                    
                                    if icon_button(ui, XMARK, "Remove ticker").clicked() {
                                        to_remove = Some(idx);
                                        if self.active_ticker.as_ref() == Some(ticker) {
                                            self.active_ticker = None;
                                        }
                                    }
                                });
                            }
                            
                            if let Some(idx) = to_remove {
                                self.selected_tickers.remove(idx);
                                if self.selected_tickers.is_empty() {
                                    self.active_ticker = None;
                                } else if self.active_ticker.is_none() {
                                    self.active_ticker = Some(self.selected_tickers[0].clone());
                                }
                            }
                        });
                    
                    ui.add_space(8.0);
                    
                    // Load data — широкая кнопка с текстом в том же стиле; Clear — иконка
                    if wide_button(ui, "Load data", "Load market data for selected tickers").clicked() {
                        action = TickerPanelAction::LoadData;
                    }
                    if icon_button(ui, TRASH, "Clear loaded data").clicked() {
                        action = TickerPanelAction::ClearData;
                    }
                    
                    ui.add_space(8.0);
                }
                
                // Available tickers — кнопки в том же визуальном стиле (скругление, фон).
                // Справа от тикера: средний объём в рублях (total_avg_capacity); цвет по ликвидности (high = зелёный, medium = оранжевый, low = красный).
                // В перспективе: иконки по типу (акция/фьючерс) и валюте, когда бэкенд будет отдавать instrument_type и currency в метаданных.
                let avail_label = ui.label(egui::RichText::new("AVAILABLE")
                    .color(egui::Color32::from_rgb(200, 210, 220))
                    .size(10.0)
                    .strong());
                avail_label.on_hover_text("Справа внутри строки: объём в RUB и цвет ликвидности (зелёный — высокая, оранжевый — средняя, красный — низкая)");
                
                ui.add_space(4.0);
                
                let scroll_max_w = ui.available_width().max(1.0);
                egui::ScrollArea::vertical()
                    .max_height(ui.available_height())
                    .show(ui, |ui| {
                        ui.set_max_width(scroll_max_w);
                        // Deduplicate and filter tickers
                        let mut unique_tickers: Vec<String> = available_tickers
                            .iter()
                            .cloned()
                            .collect::<std::collections::HashSet<_>>()
                            .into_iter()
                            .collect();
                        unique_tickers.sort();
                        
                        let filtered: Vec<_> = unique_tickers
                            .iter()
                            .filter(|t| {
                                // Text search filter
                                let matches_search = if self.search_query.is_empty() {
                                    true
                                } else {
                                    t.to_lowercase().contains(&self.search_query.to_lowercase())
                                };
                                
                                if !matches_search {
                                    return false;
                                }
                                
                                // Volume filter using metadata
                                if self.min_volume_rub > 0.0 {
                                    // Filter active: only show tickers with metadata that pass threshold
                                    if let Some(meta) = ticker_metadata.get(*t) {
                                        meta.total_avg_capacity >= self.min_volume_rub
                                    } else {
                                        // No metadata: hide when filter active
                                        false
                                    }
                                } else {
                                    // No filter: show all
                                    true
                                }
                            })
                            .collect();
                        
                        for ticker in filtered {
                            let is_selected = self.selected_tickers.contains(ticker);
                            let text_color = if is_selected {
                                egui::Color32::WHITE
                            } else {
                                egui::Color32::from_rgb(220, 220, 220)
                            };
                            
                            let row_w = ui.available_width().max(1.0).min(scroll_max_w);
                            let row_h = 28.0;
                            let (rect, response) = ui.allocate_exact_size(egui::vec2(row_w, row_h), egui::Sense::click());
                            
                            if ui.is_rect_visible(rect) {
                                let bg = if is_selected {
                                    egui::Color32::from_rgb(50, 100, 150)
                                } else {
                                    egui::Color32::from_rgb(25, 28, 33)
                                };
                                ui.painter().rect_filled(rect, 2.0, bg);
                                
                                let font_id = egui::FontId::new(13.0, egui::FontFamily::Proportional);
                                let font_id_small = egui::FontId::new(10.0, egui::FontFamily::Proportional);
                                let padding = 8.0;
                                let inner = rect.shrink2(egui::vec2(padding, 0.0));
                                
                                // Тикер слева; объём справа — оба внутри одной кнопки, ширина строки ограничена row_w
                                let (vol_text, vol_color) = if let Some(meta) = ticker_metadata.get(ticker) {
                                    let formatted_vol = format_number(meta.total_avg_capacity);
                                    let (color, _) = match meta.liquidity_score.as_str() {
                                        "high" => (egui::Color32::from_rgb(100, 255, 100), "high"),
                                        "medium" => (egui::Color32::from_rgb(255, 200, 100), "medium"),
                                        _ => (egui::Color32::from_rgb(255, 100, 100), "low"),
                                    };
                                    (format!("· {} RUB", formatted_vol), color)
                                } else {
                                    (String::new(), text_color)
                                };
                                
                                ui.painter().text(
                                    egui::pos2(inner.min.x, rect.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    ticker.as_str(),
                                    font_id,
                                    text_color,
                                );
                                if !vol_text.is_empty() {
                                    ui.painter().text(
                                        egui::pos2(inner.max.x, rect.center().y),
                                        egui::Align2::RIGHT_CENTER,
                                        vol_text.as_str(),
                                        font_id_small,
                                        vol_color,
                                    );
                                }
                            }
                            
                            if response.clicked() {
                                if is_selected {
                                    self.selected_tickers.retain(|t| t != ticker);
                                } else {
                                    self.selected_tickers.push(ticker.clone());
                                }
                            }
                            if let Some(meta) = ticker_metadata.get(ticker) {
                                response.on_hover_text(format!(
                                    "{} — средний объём в рублях",
                                    match meta.liquidity_score.as_str() {
                                        "high" => "Высокая ликвидность",
                                        "medium" => "Средняя ликвидность",
                                        _ => "Низкая ликвидность",
                                    }
                                ));
                            }
                        }
                    });
            });

        action
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TickerPanelAction {
    None,
    LoadData,
    ClearData,
    SwitchTicker(String),
}
