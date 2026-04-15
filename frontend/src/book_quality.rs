//! Качество книги и разрывы котировок: приоритеты флагов, сглаживание спуфа, сводка по окну.
//!
//! Разрыв по времени между свечами — это **не** dirty book; в UI подписи различаются.

use crate::models::Candle;
use crate::time_display::parse_utc;
use eframe::egui;

/// Порог разрыва котировок между соседними свечами (секунды). Должен совпадать с полосами «No data» на графике.
pub const QUOTE_GAP_THRESHOLD_SECS: i64 = 4 * 3600;

/// Окно сглаживания спуфа: если в последних K барах был флаг — показываем (max-pool, снижает мерцание).
pub const SPOOF_SMOOTH_WINDOW: usize = 4;

/// Минимальная длина непрерывного dirty для фона полосы событий.
pub const DIRTY_RUN_MIN_BARS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BookQualityKind {
    DirtyBook,
    QuoteGap,
    SpoofSuspect,
}

impl BookQualityKind {
    pub fn short_label_ru(&self) -> &'static str {
        match self {
            BookQualityKind::DirtyBook => "dirty",
            BookQualityKind::QuoteGap => "разрыв",
            BookQualityKind::SpoofSuspect => "спуф",
        }
    }

    pub fn tooltip_ru(&self) -> &'static str {
        match self {
            BookQualityKind::DirtyBook => "Нестабильный стакан (dirty book)",
            BookQualityKind::QuoteGap => {
                "Разрыв котировок: долгий интервал без данных между бакетами"
            }
            BookQualityKind::SpoofSuspect => "Подозрение на спуфинг (эвристика, шумная)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct BookQualityWindowSummary {
    /// Множитель яркости микропанелей (OFI, pressure, iceberg).
    pub panel_trust: f32,
    pub primary: Option<BookQualityKind>,
    /// Сколько типов проблем в окне минус первичный (0..2).
    pub secondary_count: u8,
    pub has_dirty: bool,
    pub has_quote_gap: bool,
    pub has_spoof_smoothed: bool,
}

impl Default for BookQualityWindowSummary {
    fn default() -> Self {
        Self {
            panel_trust: 1.0,
            primary: None,
            secondary_count: 0,
            has_dirty: false,
            has_quote_gap: false,
            has_spoof_smoothed: false,
        }
    }
}

fn raw_spoof(c: &Candle) -> bool {
    c.depth_snapshot
        .as_ref()
        .map(|s| s.spoofed_bid.unwrap_or(false) || s.spoofed_ask.unwrap_or(false))
        .unwrap_or(false)
}

fn raw_dirty(c: &Candle) -> bool {
    c.depth_snapshot
        .as_ref()
        .map(|s| s.is_dirty_book.unwrap_or(false))
        .unwrap_or(false)
}

/// Max-pool по окну: снижает мерцание спуф-флагов.
pub fn spoof_smoothed(candles: &[Candle], window: usize) -> Vec<bool> {
    let w = window.max(1);
    let raw: Vec<bool> = candles.iter().map(raw_spoof).collect();
    let n = raw.len();
    let mut out = vec![false; n];
    for i in 0..n {
        let start = i.saturating_sub(w - 1);
        out[i] = raw[start..=i].iter().any(|&x| x);
    }
    out
}

/// Разрыв котировок перед свечой `i` (между i-1 и i).
pub fn quote_gap_before(candles: &[Candle]) -> Vec<bool> {
    let n = candles.len();
    let mut g = vec![false; n];
    for i in 1..n {
        let t0 = parse_utc(candles[i - 1].time.as_str()).map(|t| t.timestamp());
        let t1 = parse_utc(candles[i].time.as_str()).map(|t| t.timestamp());
        if let (Some(a), Some(b)) = (t0, t1) {
            if b - a > QUOTE_GAP_THRESHOLD_SECS {
                g[i] = true;
            }
        }
    }
    g
}

/// Свеча входит в серию dirty длиной ≥ `DIRTY_RUN_MIN_BARS`.
pub fn dirty_long_run_mask(candles: &[Candle]) -> Vec<bool> {
    let dirty: Vec<bool> = candles.iter().map(raw_dirty).collect();
    let n = dirty.len();
    let mut out = vec![false; n];
    let mut i = 0;
    while i < n {
        if !dirty[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < n && dirty[i] {
            i += 1;
        }
        if i - start >= DIRTY_RUN_MIN_BARS {
            for k in start..i {
                out[k] = true;
            }
        }
    }
    out
}

/// Сводка по видимому окну: приоритет dirty_book > quote_gap > spoof.
pub fn window_summary(candles: &[Candle]) -> BookQualityWindowSummary {
    if candles.is_empty() {
        return BookQualityWindowSummary::default();
    }
    let spoof_s = spoof_smoothed(candles, SPOOF_SMOOTH_WINDOW);
    let gap_b = quote_gap_before(candles);
    let has_dirty = candles.iter().any(raw_dirty);
    let has_quote_gap = gap_b.iter().any(|&x| x);
    let has_spoof_smoothed = spoof_s.iter().any(|&x| x);

    let mut kinds = 0u8;
    if has_dirty {
        kinds += 1;
    }
    if has_quote_gap {
        kinds += 1;
    }
    if has_spoof_smoothed {
        kinds += 1;
    }

    let primary = if has_dirty {
        Some(BookQualityKind::DirtyBook)
    } else if has_quote_gap {
        Some(BookQualityKind::QuoteGap)
    } else if has_spoof_smoothed {
        Some(BookQualityKind::SpoofSuspect)
    } else {
        None
    };

    let secondary_count = kinds.saturating_sub(if primary.is_some() { 1 } else { 0 });

    let panel_trust = if has_dirty {
        0.52
    } else if has_quote_gap {
        0.68
    } else if has_spoof_smoothed {
        0.82
    } else {
        1.0
    };

    BookQualityWindowSummary {
        panel_trust,
        primary,
        secondary_count,
        has_dirty,
        has_quote_gap,
        has_spoof_smoothed,
    }
}

/// Строка отладочной таблицы (объединённые интервалы одного типа).
#[derive(Clone, Debug)]
pub struct BookQualityDebugRow {
    pub start_time: String,
    pub end_time: String,
    pub kind: BookQualityKind,
}

/// Таблица интервалов для режима отладки (по уже видимому срезу свечей).
pub fn debug_interval_table(candles: &[Candle]) -> Vec<BookQualityDebugRow> {
    if candles.is_empty() {
        return Vec::new();
    }
    let spoof_s = spoof_smoothed(candles, SPOOF_SMOOTH_WINDOW);
    let gap_b = quote_gap_before(candles);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Cell {
        None,
        Dirty,
        Gap,
        Spoof,
    }

    let n = candles.len();
    let mut cells = vec![Cell::None; n];
    for i in 0..n {
        let dirty = raw_dirty(&candles[i]);
        let gap = gap_b.get(i).copied().unwrap_or(false);
        let spoof = spoof_s.get(i).copied().unwrap_or(false);
        let kind = if dirty {
            Cell::Dirty
        } else if gap {
            Cell::Gap
        } else if spoof {
            Cell::Spoof
        } else {
            Cell::None
        };
        cells[i] = kind;
    }

    let map_cell = |c: Cell| -> Option<BookQualityKind> {
        match c {
            Cell::Dirty => Some(BookQualityKind::DirtyBook),
            Cell::Gap => Some(BookQualityKind::QuoteGap),
            Cell::Spoof => Some(BookQualityKind::SpoofSuspect),
            Cell::None => None,
        }
    };

    let mut rows = Vec::new();
    let mut i = 0;
    while i < n {
        if cells[i] == Cell::None {
            i += 1;
            continue;
        }
        let k = cells[i];
        let start = i;
        while i < n && cells[i] == k {
            i += 1;
        }
        if let Some(kind) = map_cell(k) {
            rows.push(BookQualityDebugRow {
                start_time: candles[start].time.clone(),
                end_time: candles[i - 1].time.clone(),
                kind,
            });
        }
    }
    rows
}

/// Значок в углу области графика + краткий тултип.
pub fn paint_corner_badge(
    painter: &egui::Painter,
    chart_rect: egui::Rect,
    summary: &BookQualityWindowSummary,
) {
    let Some(ref primary) = summary.primary else {
        return;
    };

    let (glyph, color) = match primary {
        BookQualityKind::DirtyBook => ("✕", egui::Color32::from_rgb(120, 120, 120)),
        BookQualityKind::QuoteGap => ("‖", egui::Color32::from_rgb(140, 160, 200)),
        BookQualityKind::SpoofSuspect => ("⚡", egui::Color32::from_rgb(255, 215, 0)),
    };

    let pad = 6.0_f32;
    let pos = chart_rect.right_top() + egui::vec2(-pad, pad);
    let badge_rect =
        egui::Rect::from_center_size(pos + egui::vec2(-14.0, 10.0), egui::vec2(28.0, 20.0));
    painter.rect_filled(
        badge_rect,
        4.0,
        egui::Color32::from_rgba_unmultiplied(24, 26, 32, 220),
    );
    painter.rect_stroke(
        badge_rect,
        4.0,
        egui::Stroke::new(1.0, color.gamma_multiply(0.85)),
    );
    painter.text(
        badge_rect.center(),
        egui::Align2::CENTER_CENTER,
        glyph,
        egui::FontId::proportional(14.0),
        color,
    );
    if summary.secondary_count > 0 {
        let extra = format!("+{}", summary.secondary_count);
        painter.text(
            badge_rect.right_bottom() + egui::vec2(2.0, 2.0),
            egui::Align2::LEFT_TOP,
            extra,
            egui::FontId::proportional(9.0),
            egui::Color32::from_rgb(160, 165, 175),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::MarketDataPoint;

    fn candle(time: &str, dirty: bool, spoof: bool) -> Candle {
        Candle {
            time: time.to_string(),
            open: 100.0,
            high: 101.0,
            low: 99.0,
            close: 100.5,
            volume: 1.0,
            ofi_sum: 0.0,
            buy_vol_sum: 0.0,
            sell_vol_sum: 0.0,
            avg_spread_bps: 1.0,
            depth_snapshot: Some(MarketDataPoint {
                time: Some(time.to_string()),
                spoofed_bid: Some(spoof),
                spoofed_ask: Some(false),
                is_dirty_book: Some(dirty),
                ..Default::default()
            }),
            is_closed: true,
        }
    }

    #[test]
    fn spoof_smoothed_max_pool_extends() {
        let c: Vec<Candle> = vec![
            candle("2020-01-01T10:00:00Z", false, false),
            candle("2020-01-01T10:05:00Z", false, true),
            candle("2020-01-01T10:10:00Z", false, false),
            candle("2020-01-01T10:15:00Z", false, false),
        ];
        let s = spoof_smoothed(&c, 4);
        assert!(s[1]);
        assert!(s[2]);
        assert!(s[3]);
    }

    #[test]
    fn window_summary_priority_dirty_over_gap() {
        let mut c = vec![candle("2020-01-01T10:00:00Z", false, false)];
        let t0 = "2020-01-02T10:00:00Z";
        c.push(candle(t0, true, false));
        let sum = window_summary(&c);
        assert_eq!(sum.primary, Some(BookQualityKind::DirtyBook));
        assert!(sum.has_dirty);
    }

    #[test]
    fn quote_gap_detected() {
        let c = vec![
            candle("2020-01-01T10:00:00Z", false, false),
            candle("2020-01-05T10:00:00Z", false, false),
        ];
        let g = quote_gap_before(&c);
        assert!(!g[0]);
        assert!(g[1]);
        let sum = window_summary(&c);
        assert!(sum.has_quote_gap);
        assert_eq!(sum.primary, Some(BookQualityKind::QuoteGap));
    }
}
