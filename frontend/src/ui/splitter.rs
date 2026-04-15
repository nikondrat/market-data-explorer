use eframe::egui;

pub struct ResizableSplitter {
    pub split_ratio: f32,
    min_left: f32,
    max_left: f32,
    handle_hovered: bool,
    /// When set, left panel width is clamped to at least this many pixels.
    min_left_px: Option<f32>,
    /// When set, right panel width is clamped to at least this many pixels.
    min_right_px: Option<f32>,
}

impl ResizableSplitter {
    pub fn new(initial_ratio: f32) -> Self {
        Self {
            split_ratio: initial_ratio.clamp(0.35, 0.8),
            min_left: 0.35,
            max_left: 0.8,
            handle_hovered: false,
            min_left_px: None,
            min_right_px: None,
        }
    }

    /// Splitter with explicit minimum widths in pixels (e.g. for Prompt Lab: 400 left, 300 right).
    pub fn with_min_px(initial_ratio: f32, min_left_px: f32, min_right_px: f32) -> Self {
        Self {
            split_ratio: initial_ratio.clamp(0.0, 1.0),
            min_left: 0.0,
            max_left: 1.0,
            handle_hovered: false,
            min_left_px: Some(min_left_px),
            min_right_px: Some(min_right_px),
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        left: impl FnOnce(&mut egui::Ui),
        right: impl FnOnce(&mut egui::Ui),
    ) {
        let total = ui.available_width();
        let handle_w = 8.0;
        let min_right_fallback = 200.0;
        let (left_w, right_w) =
            if let (Some(min_l), Some(min_r)) = (self.min_left_px, self.min_right_px) {
                let left_w = (total * self.split_ratio)
                    .max(min_l)
                    .min(total - handle_w - min_r);
                let right_w = total - left_w - handle_w;
                (left_w, right_w)
            } else {
                let left_w = (total * self.split_ratio)
                    .max(200.0)
                    .min(total - min_right_fallback - handle_w);
                let right_w = total - left_w - handle_w;
                (left_w, right_w)
            };
        let alloc_h = ui.available_height();
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(left_w, alloc_h),
                egui::Layout::top_down(egui::Align::Min),
                left,
            );

            let handle_rect =
                egui::Rect::from_min_size(ui.cursor().min, egui::vec2(handle_w, alloc_h));
            let resp = ui.allocate_rect(handle_rect, egui::Sense::drag());
            self.handle_hovered = resp.hovered();
            if resp.dragged() {
                if let Some(pos) = ui.ctx().pointer_latest_pos() {
                    let pos_x = pos.x;
                    let r = if let (Some(min_l), Some(min_r)) =
                        (self.min_left_px, self.min_right_px)
                    {
                        ((pos_x - ui.min_rect().min.x) / total)
                            .clamp(min_l / total, (total - handle_w - min_r) / total)
                    } else {
                        ((pos_x - ui.min_rect().min.x) / total).clamp(self.min_left, self.max_left)
                    };
                    self.split_ratio = r;
                }
            }
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            ui.painter().rect_filled(
                handle_rect,
                2.0,
                if self.handle_hovered {
                    egui::Color32::from_rgb(255, 140, 0)
                } else {
                    egui::Color32::from_rgb(50, 55, 65)
                },
            );

            ui.allocate_ui_with_layout(
                egui::vec2(right_w, alloc_h),
                egui::Layout::top_down(egui::Align::Min),
                right,
            );
        });
    }

    /// Returns (left_width, right_width) for the given total width. Handle width is 8px.
    pub fn widths(&self, total: f32) -> (f32, f32) {
        let handle_w = 8.0;
        let min_right_fallback = 200.0;
        let (left_w, right_w) =
            if let (Some(min_l), Some(min_r)) = (self.min_left_px, self.min_right_px) {
                let left_w = (total * self.split_ratio)
                    .max(min_l)
                    .min(total - handle_w - min_r);
                let right_w = total - left_w - handle_w;
                (left_w, right_w)
            } else {
                let left_w = (total * self.split_ratio)
                    .max(200.0)
                    .min(total - min_right_fallback - handle_w);
                let right_w = total - left_w - handle_w;
                (left_w, right_w)
            };
        (left_w, right_w)
    }

    /// Allocates and draws the resize handle, updates split_ratio on drag. Call between left and right panels.
    /// `total_width` is the full width of the horizontal area (left + handle + right).
    pub fn draw_handle(&mut self, ui: &mut egui::Ui, total_width: f32, alloc_h: f32) {
        let handle_w = 8.0;
        let handle_rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(handle_w, alloc_h));
        let resp = ui.allocate_rect(handle_rect, egui::Sense::drag());
        self.handle_hovered = resp.hovered();
        if resp.dragged() {
            if let Some(pos) = ui.ctx().pointer_latest_pos() {
                let pos_x = pos.x;
                let r = if let (Some(min_l), Some(min_r)) = (self.min_left_px, self.min_right_px) {
                    ((pos_x - ui.min_rect().min.x) / total_width).clamp(
                        min_l / total_width,
                        (total_width - handle_w - min_r) / total_width,
                    )
                } else {
                    ((pos_x - ui.min_rect().min.x) / total_width)
                        .clamp(self.min_left, self.max_left)
                };
                self.split_ratio = r;
            }
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        ui.painter().rect_filled(
            handle_rect,
            2.0,
            if self.handle_hovered {
                egui::Color32::from_rgb(255, 140, 0)
            } else {
                egui::Color32::from_rgb(50, 55, 65)
            },
        );
    }
}
