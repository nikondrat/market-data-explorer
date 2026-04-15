use crate::time_display::{format_display_time, DisplayTimezone};
use eframe::egui;

/// Format a date string "YYYY-MM-DD" to short form "D Mon" (e.g. 17 Feb).
fn format_date_short(date_str: &str) -> String {
    if date_str.len() < 10 {
        return date_str.to_string();
    }
    if let Ok(d) = chrono::NaiveDate::parse_from_str(&date_str[..10], "%Y-%m-%d") {
        d.format("%e %b").to_string().trim().to_string()
    } else {
        date_str.to_string()
    }
}

pub struct TimelineScrubber {
    current_index: usize,
    total_points: usize,
    is_playing: bool,
    speed_multiplier: f32,
    frames_since_last_advance: u32,
}

impl TimelineScrubber {
    pub fn new() -> Self {
        Self {
            current_index: 0,
            total_points: 0,
            is_playing: false,
            speed_multiplier: 1.0,
            frames_since_last_advance: 0,
        }
    }

    pub fn set_total_points(&mut self, total: usize) {
        self.total_points = total;
        if self.current_index >= total && total > 0 {
            self.current_index = total - 1;
        }
    }

    pub fn total_points(&self) -> usize {
        self.total_points
    }

    pub fn current_index(&self) -> usize {
        self.current_index
    }

    pub fn is_playing(&self) -> bool {
        self.is_playing
    }

    pub fn set_current_index(&mut self, index: usize) {
        if index < self.total_points {
            self.current_index = index;
        }
    }

    /// Показывает timeline. current_time — время текущей точки, range_start/range_end — диапазон данных (первая/последняя точка).
    /// coverage_dates — список дат с данными (из API coverage) для подписи "Data: 17, 18, 26 Feb, 1 Mar".
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        current_time: Option<&str>,
        range_start: Option<&str>,
        range_end: Option<&str>,
        display_mode: &DisplayTimezone,
        coverage_dates: Option<&[String]>,
    ) -> bool {
        egui::Frame::none()
            .fill(egui::Color32::from_rgb(18, 20, 24))
            .inner_margin(egui::Margin::same(12.0))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("TIMELINE")
                                .strong()
                                .color(egui::Color32::from_rgb(255, 140, 0)),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.total_points > 0 {
                                // Диапазон времени (от — до) - по глобальному режиму времени
                                let range_text = match (range_start, range_end) {
                                    (Some(s), Some(e)) => format!(
                                        "{} — {}",
                                        format_display_time(s, display_mode),
                                        format_display_time(e, display_mode)
                                    ),
                                    (Some(s), None) => {
                                        format!("{} — …", format_display_time(s, display_mode))
                                    }
                                    (None, Some(e)) => {
                                        format!("… — {}", format_display_time(e, display_mode))
                                    }
                                    (None, None) => String::new(),
                                };
                                if !range_text.is_empty() {
                                    ui.label(
                                        egui::RichText::new(range_text)
                                            .color(egui::Color32::from_rgb(150, 160, 170))
                                            .size(11.0),
                                    );
                                    ui.separator();
                                }
                                if let Some(time_str) = current_time {
                                    let formatted = format_display_time(time_str, display_mode);
                                    ui.label(
                                        egui::RichText::new(format!("Now: {}", formatted))
                                            .color(egui::Color32::from_rgb(100, 200, 255))
                                            .size(12.0),
                                    );
                                    ui.separator();
                                }
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} / {}",
                                        self.current_index + 1,
                                        self.total_points
                                    ))
                                    .color(egui::Color32::from_rgb(100, 200, 255)),
                                );
                            } else {
                                ui.colored_label(
                                    egui::Color32::from_rgb(200, 100, 100),
                                    "No data loaded",
                                );
                            }
                        });
                    });

                    if let Some(dates) = coverage_dates {
                        if !dates.is_empty() {
                            let label: String = dates
                                .iter()
                                .map(|s| format_date_short(s))
                                .collect::<Vec<_>>()
                                .join(", ");
                            ui.label(
                                egui::RichText::new(format!("Data: {}", label))
                                    .color(egui::Color32::from_rgb(100, 110, 120))
                                    .size(10.0),
                            );
                        }
                    }
                });
            });

        false
    }

    pub fn auto_advance(&mut self) -> bool {
        if self.is_playing && self.current_index < self.total_points.saturating_sub(1) {
            // Frame-based throttling
            let frames_per_step = (30.0 / self.speed_multiplier) as u32;
            self.frames_since_last_advance += 1;

            if self.frames_since_last_advance >= frames_per_step {
                self.frames_since_last_advance = 0;
                self.current_index += 1;
                true
            } else {
                true // Still need to repaint for smooth animation
            }
        } else if self.is_playing {
            self.is_playing = false;
            self.frames_since_last_advance = 0;
            false
        } else {
            false
        }
    }

    /// Update timeline state (advance in play mode) and request repaint for smooth animation.
    /// CRITICAL: Without request_repaint(), UI only updates on user input (mouse/keyboard).
    pub fn update(&mut self, ctx: &egui::Context) {
        if self.auto_advance() {
            ctx.request_repaint();
        }
    }
}
