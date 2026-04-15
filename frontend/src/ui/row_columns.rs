//! Row layout with a fixed-width left column that does not expand (column | column | …).

use eframe::egui;

/// Draw a horizontal row: left column with strict `left_width`, remaining space for the right content.
/// Use this when the left column content (e.g. ScrollArea + text fields) would otherwise
/// report a large min_size and take over the row.
pub fn row_with_fixed_left(
    ui: &mut egui::Ui,
    left_width: f32,
    row_height: f32,
    left_contents: impl FnOnce(&mut egui::Ui),
    right_contents: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal(|ui| {
        // Left column: allocate and constrain so it never expands
        ui.allocate_ui_with_layout(
            egui::vec2(left_width, row_height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_max_width(left_width);
                left_contents(ui);
            },
        );
        // Right: remaining width
        let right_w = ui.available_width();
        if right_w > 0.0 {
            ui.allocate_ui_with_layout(
                egui::vec2(right_w, row_height),
                egui::Layout::top_down(egui::Align::Min),
                right_contents,
            );
        }
    });
}
