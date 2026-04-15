//! Слой «конфликт / сценарий»: агрегирует pressure, стены, VPIN, токсичность, узкий диапазон.
//! Это **режим микроструктуры по снимку бакета**, не рекомендация к сделке и не оценка P(движение|признак).

use crate::models::{Candle, MarketDataPoint};

/// Версия набора правил; при смене порогов/наборов — инкремент (показ в UI).
pub const SCENARIO_RULES_VERSION: u32 = 1;

/// Пороги v1 — калибровать по выборке MOEX 2024–2025 и по классу ликвидности тикера.
pub mod thresholds {
    /// Модульное давление / дисбаланс (тот же масштаб, что pressure_score / imbalance_top1 в пайплайне).
    pub const PRESSURE_STRONG: f64 = 0.28;
    /// VPIN из calculated_metrics (0..1 в типичных сборках).
    pub const VPIN_ELEVATED: f64 = 0.52;
    /// toxicity_proxy: «выше нормы» (согласовано с грубыми уровнями в quant_metrics).
    pub const TOXICITY_ELEVATED: f64 = 0.55;
    /// Спред, ниже которого считаем рынок «узким» для сценария токсичности.
    pub const SPREAD_TIGHT_BPS: f64 = 14.0;
    /// Расстояние mid — стена (bps), в пределах которого стена считается «у цены».
    pub const WALL_NEAR_BPS: f64 = 22.0;
    /// Диапазон бара (high−low) в bps — «узкий бар».
    pub const NARROW_RANGE_BPS: f64 = 14.0;
    /// Порог относительной глубины (сумма bid+ask в 50 bps): ниже — «тонкая книга» (грубая эвристика).
    pub const DEPTH_50_THIN: f64 = 8_000.0;
    /// Суммарная ёмкость стакана (руб), ниже — доп. признак тонкой ликвидности.
    pub const TOTAL_CAPACITY_THIN_RUB: f64 = 12_000_000.0;
    /// Z-score давления в окне видимых свечей для усиления приоритета «конфликта».
    pub const PRESSURE_Z_STRONG: f64 = 2.0;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScenarioKind {
    FlowVsAskWall,
    FlowVsBidWall,
    ToxicityTightSpread,
    VpinThinLiquidity,
    NarrowRangeActivePressure,
}

#[derive(Debug, Clone)]
pub struct ScenarioHit {
    pub kind: ScenarioKind,
    /// 0 = низкий, 100 = высокий; для сортировки и цвета.
    pub severity: u8,
    pub title: &'static str,
    pub explanation: &'static str,
    pub rationale: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ScenarioEvaluation {
    pub primary: Option<ScenarioHit>,
    pub secondary: Vec<ScenarioHit>,
    pub dirty_book: bool,
    /// Множитель качества видимого окна (1.0 = без ослабления); severity уже масштабирован.
    pub window_panel_trust: f32,
}

impl Default for ScenarioEvaluation {
    fn default() -> Self {
        Self {
            primary: None,
            secondary: Vec::new(),
            dirty_book: false,
            window_panel_trust: 1.0,
        }
    }
}

fn effective_mid(p: &MarketDataPoint) -> Option<f64> {
    p.mid_price
        .or_else(|| match (p.best_bid, p.best_ask) {
            (Some(b), Some(a)) if b.is_finite() && a.is_finite() && b > 0.0 && a > 0.0 => {
                Some((b + a) / 2.0)
            }
            _ => None,
        })
        .filter(|m| m.is_finite() && *m > 0.0)
}

fn distance_bps(mid: f64, level: f64) -> Option<f64> {
    if !mid.is_finite() || !level.is_finite() || mid <= 0.0 || level <= 0.0 {
        return None;
    }
    Some((level - mid).abs() / mid * 10_000.0)
}

fn pressure_value(p: &MarketDataPoint) -> Option<f64> {
    let v = p.pressure_score.or(p.imbalance_top1)?;
    v.is_finite().then_some(v)
}

fn toxicity_proxy_value(p: &MarketDataPoint) -> Option<f64> {
    let v = p.toxicity_proxy?;
    v.is_finite().then_some(v)
}

fn spread_bps(p: &MarketDataPoint) -> Option<f64> {
    let v = p.spread_bps?;
    v.is_finite().then_some(v)
}

fn pressure_z_in_window(pressure: f64, window: &[f64]) -> Option<f64> {
    let vals: Vec<f64> = window.iter().copied().filter(|x| x.is_finite()).collect();
    if vals.len() < 5 {
        return None;
    }
    let n = vals.len() as f64;
    let mean = vals.iter().sum::<f64>() / n;
    let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
    let std = var.sqrt();
    if std < 1e-9 {
        return None;
    }
    Some((pressure - mean) / std)
}

fn narrow_range_bps(c: &Candle) -> Option<f64> {
    let mid = c.close;
    if !mid.is_finite() || mid <= 0.0 {
        return None;
    }
    let span = (c.high - c.low).abs();
    if !span.is_finite() {
        return None;
    }
    Some(span / mid * 10_000.0)
}

fn thin_liquidity(p: &MarketDataPoint) -> bool {
    let depth = p.depth_50_bps.unwrap_or(f64::NAN);
    let cap = p.total_capacity_rub.unwrap_or(f64::NAN);
    let d = depth.is_finite() && depth < thresholds::DEPTH_50_THIN;
    let c = cap.is_finite() && cap > 0.0 && cap < thresholds::TOTAL_CAPACITY_THIN_RUB;
    d || c
}

/// Собирает срабатывания по одному снимку и (опционально) бару + окну давления для z-score.
pub fn evaluate_scenarios(
    point: &MarketDataPoint,
    candle: Option<&Candle>,
    window_pressures: &[f64],
    window_panel_trust: f32,
) -> ScenarioEvaluation {
    let dirty = point.is_dirty_book.unwrap_or(false);
    let wpt = window_panel_trust.clamp(0.35, 1.0);
    let mut hits: Vec<ScenarioHit> = Vec::new();

    let mid = match effective_mid(point) {
        Some(m) => m,
        None => {
            return ScenarioEvaluation {
                primary: None,
                secondary: Vec::new(),
                dirty_book: dirty,
                window_panel_trust: wpt,
            };
        }
    };

    if let Some(pr) = pressure_value(point) {
        let z = pressure_z_in_window(pr, window_pressures).unwrap_or(0.0);
        let z_boost = z.abs() >= thresholds::PRESSURE_Z_STRONG;

        if let Some(wa) = point.large_wall_ask.filter(|&x| x > 0.0) {
            if let Some(d) = distance_bps(mid, wa) {
                if d <= thresholds::WALL_NEAR_BPS && pr >= thresholds::PRESSURE_STRONG {
                    let mut sev: u8 = 72;
                    if z_boost {
                        sev = sev.saturating_add(8).min(100);
                    }
                    hits.push(ScenarioHit {
                        kind: ScenarioKind::FlowVsAskWall,
                        severity: sev,
                        title: "Поток покупок у стены ask",
                        explanation: "Агрессивное давление в снимке при близкой крупной заявке на продажу: конфликт потока и лимитной ликвидности. Не интерпретировать как направление следующего движения.",
                        rationale: vec![
                            format!("pressure/imb ≈ {:.2}", pr),
                            format!("стена ask в {:.1} bps от mid", d),
                        ],
                    });
                }
            }
        }

        if let Some(wb) = point.large_wall_bid.filter(|&x| x > 0.0) {
            if let Some(d) = distance_bps(mid, wb) {
                if d <= thresholds::WALL_NEAR_BPS && pr <= -thresholds::PRESSURE_STRONG {
                    let mut sev: u8 = 72;
                    if z_boost {
                        sev = sev.saturating_add(8).min(100);
                    }
                    hits.push(ScenarioHit {
                        kind: ScenarioKind::FlowVsBidWall,
                        severity: sev,
                        title: "Поток продаж у стены bid",
                        explanation: "Продавцевое давление в снимке при близкой крупной заявке на покупку. Режим стакана, не сигнал входа.",
                        rationale: vec![
                            format!("pressure/imb ≈ {:.2}", pr),
                            format!("стена bid в {:.1} bps от mid", d),
                        ],
                    });
                }
            }
        }

        if let Some(c) = candle {
            if let Some(rb) = narrow_range_bps(c) {
                if rb <= thresholds::NARROW_RANGE_BPS && pr.abs() >= thresholds::PRESSURE_STRONG {
                    hits.push(ScenarioHit {
                        kind: ScenarioKind::NarrowRangeActivePressure,
                        severity: if z_boost { 62 } else { 54 },
                        title: "Узкий бар и заметное давление",
                        explanation: "Малый ценовой диапазон бара при существенном давлении в снимке: сжатие с активным потоком. Требует согласования с качеством книги и ТФ.",
                        rationale: vec![
                            format!("диапазон бара ≈ {:.1} bps", rb),
                            format!("pressure/imb ≈ {:.2}", pr),
                        ],
                    });
                }
            }
        }
    }

    if let (Some(tox), Some(sp)) = (toxicity_proxy_value(point), spread_bps(point)) {
        if tox >= thresholds::TOXICITY_ELEVATED && sp <= thresholds::SPREAD_TIGHT_BPS {
            hits.push(ScenarioHit {
                kind: ScenarioKind::ToxicityTightSpread,
                severity: 68,
                title: "Токсичность при узком спреде",
                explanation: "Повышенный toxicity_proxy при узком спреде: котировки могут быть хрупкими; это оценка режима, не прогноз.",
                rationale: vec![
                    format!("toxicity_proxy ≈ {:.2}", tox),
                    format!("spread ≈ {:.1} bps", sp),
                ],
            });
        }
    }

    if let Some(vpin) = point.vpin.filter(|v| v.is_finite()) {
        if vpin >= thresholds::VPIN_ELEVATED && thin_liquidity(point) {
            let mut rat = vec![format!("VPIN ≈ {:.2}", vpin)];
            if let Some(d) = point.depth_50_bps.filter(|x| x.is_finite()) {
                rat.push(format!("depth_50_bps ≈ {:.0}", d));
            }
            if let Some(c) = point.total_capacity_rub.filter(|x| x.is_finite()) {
                rat.push(format!("total_capacity_rub ≈ {:.0}", c));
            }
            hits.push(ScenarioHit {
                kind: ScenarioKind::VpinThinLiquidity,
                severity: 64,
                title: "Повышенный VPIN при тонкой глубине",
                explanation: "VPIN выше порога при признаках низкой глубины: контекст возможного информированного потока; пороги грубые, калибровать по тикеру.",
                rationale: rat,
            });
        }
    }

    // Убрать дубликаты по kind (берём максимальный severity)
    hits.sort_by(|a, b| b.severity.cmp(&a.severity));
    let mut best: Vec<ScenarioHit> = Vec::new();
    for h in hits {
        if best.iter().any(|x| x.kind == h.kind) {
            continue;
        }
        best.push(h);
    }

    let scale_sev = |mut h: ScenarioHit| -> ScenarioHit {
        let s = ((h.severity as f32 * wpt).round() as i32).clamp(1, 100) as u8;
        h.severity = s;
        h
    };
    let best: Vec<ScenarioHit> = best.into_iter().map(scale_sev).collect();

    let primary = best.first().cloned();
    let secondary: Vec<ScenarioHit> = best.into_iter().skip(1).take(2).collect();

    ScenarioEvaluation {
        primary,
        secondary,
        dirty_book: dirty,
        window_panel_trust: wpt,
    }
}

pub fn collect_window_pressures(candles: &[Candle]) -> Vec<f64> {
    candles
        .iter()
        .filter_map(|c| {
            c.depth_snapshot.as_ref().and_then(|s| {
                s.pressure_score
                    .or(s.imbalance_top1)
                    .filter(|v| v.is_finite())
            })
        })
        .collect()
}

/// Компактная строка под микропанелями: приоритетный сценарий + до двух вторичных; дисклеймер и rules version.
pub fn render_scenario_bar(
    ui: &mut egui::Ui,
    ev: &ScenarioEvaluation,
    window_bq: Option<&crate::book_quality::BookQualityWindowSummary>,
) {
    let Some(ref hit) = ev.primary else {
        let need_window_note = !ev.dirty_book
            && window_bq.is_some_and(|bq| bq.primary.is_some() && bq.panel_trust < 0.995);
        if ev.dirty_book || need_window_note {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Сценарий")
                        .size(10.0)
                        .color(egui::Color32::from_rgb(100, 110, 120)),
                );
                if ev.dirty_book {
                    ui.label(
                        egui::RichText::new(
                            "стакан помечен как ненадёжный — интерпретация ограничена",
                        )
                        .size(10.0)
                        .color(egui::Color32::from_rgb(140, 130, 100)),
                    );
                } else if let Some(bq) = window_bq {
                    if let Some(pk) = bq.primary.as_ref() {
                        ui.label(
                            egui::RichText::new(format!(
                                "окно: {} — микрослой ослаблен (ещё {} типов)",
                                pk.short_label_ru(),
                                bq.secondary_count
                            ))
                            .size(10.0)
                            .color(egui::Color32::from_rgb(130, 135, 145)),
                        );
                    }
                }
                ui.label(
                    egui::RichText::new(format!("· rules v{}", SCENARIO_RULES_VERSION))
                        .size(9.0)
                        .color(egui::Color32::from_rgb(80, 86, 94)),
                );
            });
        }
        return;
    };

    let base_color = if ev.dirty_book {
        egui::Color32::from_rgb(130, 125, 115)
    } else {
        let t = hit.severity as f32 / 100.0;
        egui::Color32::from_rgb(
            (180.0 + 40.0 * t) as u8,
            (120.0 + 30.0 * (1.0 - t)) as u8,
            (90.0 + 20.0 * (1.0 - t)) as u8,
        )
    };

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Сценарий")
                .size(10.0)
                .color(egui::Color32::from_rgb(100, 110, 120)),
        );
        let title = egui::RichText::new(hit.title)
            .size(11.0)
            .color(base_color)
            .strong();
        ui.label(title).on_hover_ui(|ui| {
            ui.set_max_width(420.0);
            ui.label(
                egui::RichText::new(hit.explanation)
                    .size(11.0)
                    .color(egui::Color32::from_rgb(210, 215, 220)),
            );
            ui.add_space(4.0);
            for line in &hit.rationale {
                ui.label(
                    egui::RichText::new(format!("· {}", line))
                        .size(10.0)
                        .color(egui::Color32::from_rgb(160, 170, 180)),
                );
            }
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "Режим микроструктуры по снимку бакета, не рекомендация к сделке. \
                     Не путать условную вероятность движения с частотой срабатывания на истории.",
                )
                .size(10.0)
                .italics()
                .color(egui::Color32::from_rgb(120, 128, 138)),
            );
            if ev.dirty_book {
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(
                        "Стакан в данных помечен как dirty — достоверность сценария ниже.",
                    )
                    .size(10.0)
                    .color(egui::Color32::from_rgb(180, 160, 100)),
                );
            }
        });
        if !ev.secondary.is_empty() {
            let more: String = ev
                .secondary
                .iter()
                .map(|h| h.title.to_string())
                .collect::<Vec<_>>()
                .join("; ");
            ui.label(
                egui::RichText::new(format!("ещё: {}", more))
                    .size(10.0)
                    .color(egui::Color32::from_rgb(130, 138, 148)),
            )
            .on_hover_ui(|ui| {
                ui.set_max_width(380.0);
                for h in &ev.secondary {
                    ui.label(egui::RichText::new(h.title).strong());
                    ui.label(h.explanation);
                    ui.add_space(2.0);
                }
            });
        }
        if ev.window_panel_trust < 0.995 && !ev.dirty_book {
            if let Some(pk) = window_bq.and_then(|bq| bq.primary.as_ref()) {
                ui.label(
                    egui::RichText::new(format!("· окно: {}", pk.short_label_ru()))
                        .size(9.0)
                        .color(egui::Color32::from_rgb(118, 125, 135)),
                );
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(format!("rules v{}", SCENARIO_RULES_VERSION))
                    .size(9.0)
                    .color(egui::Color32::from_rgb(72, 78, 86)),
            );
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point_with_wall_ask(mid: f64, wall: f64, pr: f64) -> MarketDataPoint {
        MarketDataPoint {
            mid_price: Some(mid),
            pressure_score: Some(pr),
            large_wall_ask: Some(wall),
            spread_bps: Some(10.0),
            ..Default::default()
        }
    }

    #[test]
    fn flow_vs_ask_wall_fires_near_wall() {
        let p = point_with_wall_ask(100.0, 100.15, 0.4);
        let w = vec![0.0, 0.05, -0.1, 0.02, 0.03];
        let ev = evaluate_scenarios(&p, None, &w, 1.0);
        assert!(ev.primary.is_some());
        assert_eq!(
            ev.primary.as_ref().unwrap().kind,
            ScenarioKind::FlowVsAskWall
        );
    }

    #[test]
    fn flow_vs_ask_wall_not_fired_when_far() {
        let p = point_with_wall_ask(100.0, 101.0, 0.4);
        let w = vec![0.0, 0.05, -0.1, 0.02, 0.03];
        let ev = evaluate_scenarios(&p, None, &w, 1.0);
        assert!(ev
            .primary
            .as_ref()
            .map(|h| h.kind != ScenarioKind::FlowVsAskWall)
            .unwrap_or(true));
    }

    #[test]
    fn toxicity_tight_spread() {
        let p = MarketDataPoint {
            mid_price: Some(250.0),
            spread_bps: Some(8.0),
            toxicity_proxy: Some(0.72),
            ..Default::default()
        };
        let ev = evaluate_scenarios(&p, None, &[], 1.0);
        assert_eq!(
            ev.primary.as_ref().unwrap().kind,
            ScenarioKind::ToxicityTightSpread
        );
    }

    #[test]
    fn dirty_book_flag_preserved() {
        let mut p = point_with_wall_ask(100.0, 100.15, 0.4);
        p.is_dirty_book = Some(true);
        let w = vec![0.0, 0.05, -0.1, 0.02, 0.03];
        let ev = evaluate_scenarios(&p, None, &w, 1.0);
        assert!(ev.dirty_book);
    }

    #[test]
    fn narrow_range_with_pressure() {
        let p = MarketDataPoint {
            mid_price: Some(300.0),
            pressure_score: Some(0.35),
            ..Default::default()
        };
        let c = Candle {
            time: "t".into(),
            open: 300.0,
            high: 300.03,
            low: 299.98,
            close: 300.01,
            volume: 1.0,
            depth_snapshot: None,
            ..Default::default()
        };
        let ev = evaluate_scenarios(&p, Some(&c), &[0.0, 0.1, 0.0, -0.05, 0.02], 1.0);
        assert!(
            ev.primary
                .as_ref()
                .map(|h| h.kind == ScenarioKind::NarrowRangeActivePressure)
                .unwrap_or(false)
                || ev
                    .secondary
                    .iter()
                    .any(|h| h.kind == ScenarioKind::NarrowRangeActivePressure)
        );
    }

    #[test]
    fn vpin_thin_liquidity_fires() {
        let p = MarketDataPoint {
            mid_price: Some(100.0),
            vpin: Some(0.58),
            depth_50_bps: Some(500.0),
            ..Default::default()
        };
        let ev = evaluate_scenarios(&p, None, &[], 1.0);
        assert_eq!(
            ev.primary.as_ref().unwrap().kind,
            ScenarioKind::VpinThinLiquidity
        );
    }
}
