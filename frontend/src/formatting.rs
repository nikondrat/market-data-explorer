/// Formatting utilities for numbers and text in the UI
use eframe::egui;

/// Цвет текста, контрастный к фону (чёрный на светлом, белый на тёмном).
pub fn text_color_for_background(bg_color: egui::Color32) -> egui::Color32 {
    let luminance =
        0.299 * bg_color.r() as f32 + 0.587 * bg_color.g() as f32 + 0.114 * bg_color.b() as f32;
    if luminance > 128.0 {
        egui::Color32::BLACK
    } else {
        egui::Color32::WHITE
    }
}

/// Тёмный цвет текста для полей ввода на светлом фоне.
pub const INPUT_TEXT_COLOR: egui::Color32 = egui::Color32::from_rgb(28, 28, 32);

/// Светлый цвет текста для полей ввода на тёмном фоне (читаемость в dark theme).
pub const INPUT_TEXT_COLOR_DARK: egui::Color32 = egui::Color32::from_rgb(220, 220, 220);

/// Цвет текста в полях ввода по контрасту с фоном виджета (не только тема).
#[inline]
pub fn input_text_color_for_widget(ui: &egui::Ui) -> egui::Color32 {
    text_color_for_background(ui.visuals().widgets.inactive.weak_bg_fill)
}

/// Цвет текста в полях ввода в зависимости от темы: светлый фон → тёмный текст, тёмный фон → светлый текст.
#[inline]
pub fn input_text_color_for_theme(dark_mode: bool) -> egui::Color32 {
    if dark_mode {
        INPUT_TEXT_COLOR_DARK
    } else {
        INPUT_TEXT_COLOR
    }
}

/// Format large numbers with thousands separators (e.g., 1000000 -> 1,000,000)
pub fn format_number(value: f64) -> String {
    if value.abs() < 0.01 {
        return "0".to_string();
    }

    let is_negative = value < 0.0;
    let abs_value = value.abs();

    // For very large numbers, use compact format (K, M, B)
    if abs_value >= 1_000_000_000.0 {
        return format!(
            "{}{:.2}B",
            if is_negative { "-" } else { "" },
            abs_value / 1_000_000_000.0
        );
    } else if abs_value >= 1_000_000.0 {
        return format!(
            "{}{:.2}M",
            if is_negative { "-" } else { "" },
            abs_value / 1_000_000.0
        );
    } else if abs_value >= 10_000.0 {
        return format!(
            "{}{:.1}K",
            if is_negative { "-" } else { "" },
            abs_value / 1_000.0
        );
    }

    // For smaller numbers, use comma separator
    let integer_part = abs_value.trunc() as i64;
    let decimal_part = abs_value.fract();

    // Format integer part with commas
    let integer_str = format_integer_with_commas(integer_part);

    // Add decimal part if significant
    if decimal_part > 0.01 {
        let decimal_digits = if abs_value < 10.0 { 2 } else { 1 };
        format!(
            "{}{}.{:0width$}",
            if is_negative { "-" } else { "" },
            integer_str,
            (decimal_part * 10_f64.powi(decimal_digits as i32)).round() as u32,
            width = decimal_digits
        )
    } else {
        format!("{}{}", if is_negative { "-" } else { "" }, integer_str)
    }
}

/// Format integer with comma separators
fn format_integer_with_commas(mut n: i64) -> String {
    if n == 0 {
        return "0".to_string();
    }

    let mut result = String::new();
    let mut count = 0;

    while n > 0 {
        if count > 0 && count % 3 == 0 {
            result.insert(0, ',');
        }
        result.insert(0, char::from_digit((n % 10) as u32, 10).unwrap());
        n /= 10;
        count += 1;
    }

    result
}

/// Краткий формат суммы в ₽ для колонки ленты (узкая ширина).
pub fn format_compact_rub_notional(v: f64) -> String {
    if !v.is_finite() || v < 0.0 {
        return "—".to_string();
    }
    let v = v.abs();
    if v >= 1_000_000_000.0 {
        format!("{:.1}B", v / 1_000_000_000.0)
    } else if v >= 1_000_000.0 {
        format!("{:.1}M", v / 1_000_000.0)
    } else if v >= 10_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else {
        format!("{:.0}", v)
    }
}

/// Format price with appropriate precision (e.g., 115825.50)
pub fn format_price(price: f64) -> String {
    if price >= 1000.0 {
        let integer_part = price.trunc() as i64;
        let decimal_part = ((price.fract() * 100.0).round() as i64).abs();
        format!(
            "{}.{:02}",
            format_integer_with_commas(integer_part),
            decimal_part
        )
    } else if price >= 100.0 {
        format!("{:.2}", price)
    } else if price >= 10.0 {
        format!("{:.2}", price)
    } else {
        format!("{:.4}", price)
    }
}

/// Format percentage (e.g., 0.59 -> 59%)
pub fn format_percentage(value: f64) -> String {
    format!("{:.0}%", value * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_number() {
        assert_eq!(format_number(1_000_000.0), "1.00M");
        assert_eq!(format_number(15_000.0), "15.0K");
        assert_eq!(format_number(1_234.0), "1,234");
        // 123.45 с одним знаком после запятой округляется до 123.5
        assert_eq!(format_number(123.45), "123.5");
    }

    #[test]
    fn test_format_price() {
        assert_eq!(format_price(115825.50), "115,825.50");
        assert_eq!(format_price(99.99), "99.99");
    }
}
