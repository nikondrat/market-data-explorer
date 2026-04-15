//! Обрезка полноэкранного скриншота viewport (egui `Event::Screenshot`) и запись RGBA в буфер обмена.

use std::sync::Arc;

use eframe::egui::{self, ColorImage};

/// Объединение двух прямоугольников в экранных координатах (points).
pub fn union_rect(a: Option<egui::Rect>, b: Option<egui::Rect>) -> Option<egui::Rect> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.union(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// Вырезает подпрямоугольник `crop_points` (координаты egui в points) из полного кадра в пикселях.
pub fn crop_viewport_image(
    full: &ColorImage,
    crop_points: egui::Rect,
    pixels_per_point: f32,
) -> Option<ColorImage> {
    let [fw, fh] = full.size;
    if fw == 0 || fh == 0 {
        return None;
    }
    let ppp = pixels_per_point.max(0.5);
    let min_x = (crop_points.min.x * ppp).floor();
    let min_y = (crop_points.min.y * ppp).floor();
    let max_x = (crop_points.max.x * ppp).ceil();
    let max_y = (crop_points.max.y * ppp).ceil();

    let x0 = min_x.max(0.0) as usize;
    let y0 = min_y.max(0.0) as usize;
    let x1 = max_x.min(fw as f32).max(0.0) as usize;
    let y1 = max_y.min(fh as f32).max(0.0) as usize;

    let w = x1.saturating_sub(x0).max(1);
    let h = y1.saturating_sub(y0).max(1);
    if x0 >= fw || y0 >= fh {
        return None;
    }
    let w = w.min(fw - x0);
    let h = h.min(fh - y0);

    let mut pixels = Vec::with_capacity(w * h);
    let src = &full.pixels;
    for row in 0..h {
        let src_row = (y0 + row) * fw + x0;
        pixels.extend_from_slice(&src[src_row..src_row + w]);
    }
    Some(ColorImage {
        size: [w, h],
        pixels,
    })
}

fn color_image_to_clipboard_rgba(image: &ColorImage) -> Result<(), String> {
    let w = image.size[0];
    let h = image.size[1];
    let mut bytes = Vec::with_capacity(w * h * 4);
    for p in &image.pixels {
        let [r, g, b, a] = p.to_srgba_unmultiplied();
        bytes.extend_from_slice(&[r, g, b, a]);
    }
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_image(arboard::ImageData {
        width: w,
        height: h,
        bytes: std::borrow::Cow::Owned(bytes),
    })
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Обрезка и запись в системный буфер обмена как изображение.
pub fn crop_and_copy_clipboard(
    full: &Arc<ColorImage>,
    crop_points: egui::Rect,
    pixels_per_point: f32,
) -> Result<(), String> {
    let cropped =
        crop_viewport_image(full.as_ref(), crop_points, pixels_per_point).ok_or_else(|| {
            "не удалось вырезать область (пустой кадр или неверные границы)".to_string()
        })?;
    if cropped.size[0] < 2 || cropped.size[1] < 2 {
        return Err("область скриншота слишком мала".to_string());
    }
    color_image_to_clipboard_rgba(&cropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Color32;

    #[test]
    fn crop_viewport_image_clamps_and_extracts() {
        let mut pixels = vec![Color32::BLACK; 10 * 8];
        pixels[5 * 10 + 3] = Color32::RED;
        let full = ColorImage {
            size: [10, 8],
            pixels,
        };
        let r = egui::Rect::from_min_max(egui::pos2(0.2, 0.1), egui::pos2(0.5, 0.25));
        let cropped = crop_viewport_image(&full, r, 10.0).expect("crop");
        assert_eq!(cropped.size, [3, 2]);
    }
}
