//! Icon button widget and Font Awesome Unicode codepoints.

use eframe::egui;

// Font Awesome 6 Solid Unicode codepoints
pub const COPY: char = '\u{f0c5}'; // fa-copy
pub const SAVE: char = '\u{f0c7}'; // fa-save
pub const FOLDER_OPEN: char = '\u{f07b}'; // fa-folder-open
pub const PLAY: char = '\u{f04b}'; // fa-play
pub const TRASH: char = '\u{f1f8}'; // fa-trash-alt
pub const WAND_MAGIC: char = '\u{f72b}'; // fa-wand-magic-sparkles
pub const FILE_CODE: char = '\u{f1c9}'; // fa-file-code
pub const CAMERA: char = '\u{f030}'; // fa-camera
pub const TABLE: char = '\u{f0ce}'; // fa-table
pub const ARROW_RIGHT: char = '\u{f061}'; // fa-arrow-right (substitute into)
pub const PAUSE: char = '\u{f04c}'; // fa-pause
pub const BACKWARD_STEP: char = '\u{f048}'; // fa-backward-step
pub const FORWARD_STEP: char = '\u{f051}'; // fa-forward-step
pub const HEART_PULSE: char = '\u{f21e}'; // fa-heart-pulse
pub const LIST: char = '\u{f03a}'; // fa-list
pub const TAPE: char = '\u{f543}'; // fa-receipt (trade tape)
pub const CHART_LINE: char = '\u{f080}'; // fa-chart-line (correlation peers)
pub const LIGHTBULB: char = '\u{f0eb}'; // fa-lightbulb
pub const XMARK: char = '\u{f00d}'; // fa-xmark (close/remove)
pub const CHEVRON_DOWN: char = '\u{f078}'; // fa-chevron-down (min/filter)
pub const PLUS: char = '\u{f067}'; // fa-plus
pub const MINUS: char = '\u{f068}'; // fa-minus

const ICON_BUTTON_SIZE: f32 = 28.0;

/// Renders a fixed-size icon button and returns the response (use `.clicked()` for action).
/// When `enabled` is false, the button is grayed out and does not respond to clicks.
pub fn icon_button(ui: &mut egui::Ui, icon: char, tooltip: &str) -> egui::Response {
    icon_button_enabled(ui, icon, tooltip, true)
}

/// Like `icon_button` but with explicit enabled state.
pub fn icon_button_enabled(
    ui: &mut egui::Ui,
    icon: char,
    tooltip: &str,
    enabled: bool,
) -> egui::Response {
    let size = egui::vec2(ICON_BUTTON_SIZE, ICON_BUTTON_SIZE);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    if ui.is_rect_visible(rect) {
        let visuals = if enabled {
            ui.style().interact(&response)
        } else {
            ui.visuals().noninteractive()
        };
        ui.painter().rect_filled(rect, 2.0, visuals.bg_fill);
        let font_id = egui::FontId::new(14.0, egui::FontFamily::Name("fa_icons".into()));
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            icon.to_string(),
            font_id,
            visuals.text_color(),
        );
    }
    response.on_hover_text(tooltip)
}

/// Same visual style as icon_button but full width and text label (e.g. "Load data").
pub fn wide_button(ui: &mut egui::Ui, label: &str, tooltip: &str) -> egui::Response {
    let w = ui.available_width().max(1.0);
    let size = egui::vec2(w, ICON_BUTTON_SIZE);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect_filled(rect, 2.0, visuals.bg_fill);
        let font_id = egui::FontId::new(13.0, egui::FontFamily::Proportional);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label.to_string(),
            font_id,
            visuals.text_color(),
        );
    }
    response.on_hover_text(tooltip)
}

/// Same visual style as icon_button but with a text label (for step buttons, short labels).
/// Height 28px; width 40px to fit labels like "-100".
pub fn compact_button(ui: &mut egui::Ui, label: &str, tooltip: &str) -> egui::Response {
    const W: f32 = 40.0;
    let size = egui::vec2(W, ICON_BUTTON_SIZE);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect_filled(rect, 2.0, visuals.bg_fill);
        let font_id = egui::FontId::new(12.0, egui::FontFamily::Proportional);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label.to_string(),
            font_id,
            visuals.text_color(),
        );
    }
    response.on_hover_text(tooltip)
}

/// Numeric field in the same visual style as compact_button (no spinner arrows).
/// Drag horizontally to change value in steps of `step`; display shows value + suffix (e.g. " RUB").
pub fn compact_drag_value(
    ui: &mut egui::Ui,
    value: &mut f64,
    step: f64,
    range: std::ops::RangeInclusive<f64>,
    suffix: &str,
) -> egui::Response {
    const W: f32 = 88.0;
    let size = egui::vec2(W, ICON_BUTTON_SIZE);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click_and_drag());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect_filled(rect, 2.0, visuals.bg_fill);
        let label = format!("{}{}", format_compact_drag(*value), suffix);
        let font_id = egui::FontId::new(12.0, egui::FontFamily::Proportional);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label,
            font_id,
            visuals.text_color(),
        );
    }
    let delta = response.drag_delta();
    if step > 0.0 && delta.x != 0.0 {
        let step_count = (delta.x / 8.0).abs().ceil() as i32; // примерно 1 шаг на 8 пикселей
        let sign = if delta.x > 0.0 { 1.0 } else { -1.0 };
        let new_val = *value + sign * step_count as f64 * step;
        *value = new_val.clamp(*range.start(), *range.end());
        *value = (*value / step).round() * step; // привязка к шагу
        *value = (*value).clamp(*range.start(), *range.end());
    }
    response
}

fn format_compact_drag(v: f64) -> String {
    if v >= 1_000_000.0 {
        format!("{:.2}M", v / 1_000_000.0)
    } else if v >= 1_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else {
        format!("{:.0}", v)
    }
}

/// Dropdown trigger in the same visual style as compact_button/icon_button (rect + text).
/// Use for menu_button or ComboBox: draws the trigger, returns response; you handle menu/combo content elsewhere.
pub fn dropdown_trigger(ui: &mut egui::Ui, label: &str, width: f32) -> egui::Response {
    let w = width.max(40.0);
    let size = egui::vec2(w, ICON_BUTTON_SIZE);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        ui.painter().rect_filled(rect, 2.0, visuals.bg_fill);
        let font_id = egui::FontId::new(12.0, egui::FontFamily::Proportional);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            label.to_string(),
            font_id,
            visuals.text_color(),
        );
    }
    response
}
