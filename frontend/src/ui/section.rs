use eframe::egui;

/// Shared frame style for Section header and body blocks (SQL Builder, SQL Results, Summary).
fn frame_style() -> egui::Frame {
    egui::Frame::none()
        .fill(egui::Color32::from_rgb(22, 25, 30))
        .inner_margin(12.0)
        .rounding(4.0)
        .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(40, 45, 50)))
}

const TITLE_COLOR: egui::Color32 = egui::Color32::from_rgb(255, 140, 0);

pub struct Section;

impl Section {
    /// Returns the shared frame style (for reuse or custom layout).
    pub fn frame_style() -> egui::Frame {
        frame_style()
    }

    /// Draws a header block: one row with title (left) and optional extra widgets (right).
    pub fn show_header(
        ui: &mut egui::Ui,
        title: impl ToString,
        header_extra: impl FnOnce(&mut egui::Ui),
    ) -> egui::Response {
        frame_style()
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(egui::RichText::new(title.to_string()).color(TITLE_COLOR));
                    ui.add_space(12.0);
                    header_extra(ui);
                })
            })
            .response
    }

    /// Draws a body block. If `fill_height`, allocates remaining height and draws the frame inside.
    pub fn show_body(
        ui: &mut egui::Ui,
        fill_height: bool,
        body: impl FnOnce(&mut egui::Ui),
    ) -> egui::Response {
        if fill_height {
            let avail_w = ui.available_width();
            let avail_h = ui.available_height();
            ui.allocate_ui_with_layout(
                egui::vec2(avail_w, avail_h),
                egui::Layout::top_down(egui::Align::Min),
                |ui| frame_style().show(ui, body),
            )
            .response
        } else {
            frame_style().show(ui, body).response
        }
    }
}
