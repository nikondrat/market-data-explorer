use crate::client::backend::MetricsBaselineResponse;
use crate::formatting::format_number;
use crate::models::{Candle, MarketDataPoint};
use crate::quant_metrics::{toxicity_level_from_proxy, MetricsCache, ToxicityLevel};
use crate::ui::pressure_viewport::{
    causal_pressure_z, pressure_score_series, viewport_stat_window_bars,
};
use eframe::egui;

pub enum MetricsRenderMode {
    /// Компактная полоска над графиком: LIQ/MICRO/TECH/ANOM в `horizontal_wrapped` + тултипы.
    HeaderStrip,
    /// Hover tooltip with Grid layout. No nested help popups.
    Tooltip,
}

const SIZE: f32 = 11.0;
const SEP: &str = " · ";
const LABEL_DIM: egui::Color32 = egui::Color32::from_rgb(120, 130, 145);

fn baseline_z(b: Option<&MetricsBaselineResponse>, metric: &str) -> Option<f64> {
    b?.metrics.get(metric).and_then(|e| e.zscore)
}

fn z_badge_color(z: f64) -> egui::Color32 {
    let a = z.abs();
    if a >= 3.0 {
        egui::Color32::from_rgb(255, 80, 80)
    } else if a >= 2.0 {
        egui::Color32::from_rgb(255, 180, 80)
    } else {
        egui::Color32::from_rgb(110, 125, 145)
    }
}

fn sep_label(ui: &mut egui::Ui) {
    ui.label(
        egui::RichText::new(SEP)
            .color(egui::Color32::from_rgb(70, 75, 85))
            .size(SIZE),
    );
}

fn section_label(ui: &mut egui::Ui, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .color(LABEL_DIM)
            .size(SIZE - 0.5)
            .strong(),
    );
}

/// Attaches a structured Russian-language help popup to any widget response.
/// Only called in HeaderStrip mode — Tooltip mode uses a Grid layout instead.
fn help(
    response: egui::Response,
    title: &str,
    body: &str,
    tips: &[(&str, &str)],
) -> egui::Response {
    response.on_hover_ui(|ui| {
        ui.set_max_width(310.0);
        ui.label(
            egui::RichText::new(title)
                .color(egui::Color32::from_rgb(255, 200, 80))
                .size(12.0)
                .strong(),
        );
        ui.add_space(3.0);
        ui.label(
            egui::RichText::new(body)
                .color(egui::Color32::from_rgb(200, 205, 215))
                .size(11.0),
        );
        if !tips.is_empty() {
            ui.add_space(5.0);
            ui.separator();
            ui.label(
                egui::RichText::new("Как использовать:")
                    .color(LABEL_DIM)
                    .size(10.5)
                    .italics(),
            );
            ui.add_space(2.0);
            for (condition, action) in tips {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format!("▸ {}", condition))
                            .color(egui::Color32::from_rgb(100, 200, 130))
                            .size(10.5),
                    );
                    ui.label(
                        egui::RichText::new(format!("→ {}", action))
                            .color(egui::Color32::from_rgb(170, 180, 190))
                            .size(10.5),
                    );
                });
            }
        }
    })
}

/// Section header line for Tooltip mode.
fn tt_section(ui: &mut egui::Ui, title: &str, color: egui::Color32) {
    ui.add_space(5.0);
    ui.label(
        egui::RichText::new(format!("── {} ──────────────────", title))
            .color(color)
            .size(SIZE - 0.5)
            .strong(),
    );
    ui.add_space(1.0);
}

pub fn render_market_metrics(
    ui: &mut egui::Ui,
    point: Option<&MarketDataPoint>,
    cache: Option<&MetricsCache>,
    mode: &MetricsRenderMode,
    // Видимые свечи, индекс наведённой, шаг свечи (сек) — для причинного z pressure_score в тултипе.
    pressure_tooltip: Option<(&[Candle], usize, u32)>,
    // Архивный baseline (30d до дня бакета); z только если совпадает с текущим бакетом на графике.
    baseline: Option<&MetricsBaselineResponse>,
) {
    render_liquidity_section(ui, point, cache, mode, baseline);
    render_microstructure_section(ui, point, cache, mode, pressure_tooltip, baseline);
    render_technicals_section(ui, point, mode);
    render_anomalies_section(ui, point, mode);
    if matches!(mode, MetricsRenderMode::Tooltip) {
        render_shadows_section(ui, point, cache);
    }
}

// ── LIQUIDITY ─────────────────────────────────────────────────────────────────

fn render_liquidity_section(
    ui: &mut egui::Ui,
    point: Option<&MarketDataPoint>,
    cache: Option<&MetricsCache>,
    mode: &MetricsRenderMode,
    baseline: Option<&MetricsBaselineResponse>,
) {
    let spread = point.and_then(|p| p.spread_bps);
    let est_slip = point
        .and_then(|p| p.expected_slippage_bps)
        .or_else(|| spread.map(|s| s / 2.0 + 2.0));
    let is_slip_measured = point.and_then(|p| p.expected_slippage_bps).is_some();
    let bid_cap = point.and_then(|p| p.bid_capacity_rub).unwrap_or(0.0);
    let ask_cap = point.and_then(|p| p.ask_capacity_rub).unwrap_or(0.0);
    let total_cap = if bid_cap > 0.0 || ask_cap > 0.0 {
        bid_cap + ask_cap
    } else {
        point.and_then(|p| p.total_capacity_rub).unwrap_or(0.0)
    };
    let depth = point.and_then(|p| p.depth_50_bps);
    let cwap = cache.and_then(|c| c.vwap);

    if spread.is_none() && total_cap == 0.0 && cwap.is_none() {
        return;
    }

    let cap_tier = |c: f64| -> (&str, egui::Color32) {
        if c > 5_000_000.0 {
            ("[HIGH]", egui::Color32::from_rgb(100, 255, 100))
        } else if c > 1_000_000.0 {
            ("[MED]", egui::Color32::from_rgb(255, 200, 100))
        } else {
            ("[LOW]", egui::Color32::from_rgb(255, 100, 100))
        }
    };
    let slip_color = |sl: f64| -> egui::Color32 {
        if sl <= 2.0 {
            egui::Color32::from_rgb(0, 200, 100)
        } else if sl <= 5.0 {
            egui::Color32::from_rgb(255, 165, 0)
        } else {
            egui::Color32::from_rgb(220, 60, 60)
        }
    };

    match mode {
        MetricsRenderMode::HeaderStrip => {
            ui.horizontal_wrapped(|ui| {
                section_label(ui, "LIQ ·");

                if let Some(s) = spread {
                    ui.horizontal(|ui| {
                        help(
                            ui.label(egui::RichText::new(format!("Spread: {:.2}bps", s)).color(egui::Color32::WHITE).size(SIZE)),
                            "Спред (Bid-Ask)",
                            "Разница между лучшей ценой покупки и продажи. Прямая стоимость вхождения в рынок маркет-ордером.",
                            &[
                                ("<3bps — отличная ликвидность", "входи маркетом смело"),
                                ("3–10bps — нормальная", "допустимо маркет-ордером"),
                                (">10bps — широкий спред", "используй только лимитный ордер"),
                            ],
                        );
                        if let Some(z) = baseline_z(baseline, "spread_bps") {
                            ui.label(
                                egui::RichText::new(format!("{:+.1}σ", z))
                                    .color(z_badge_color(z))
                                    .size(SIZE - 1.0),
                            );
                        }
                    });
                    sep_label(ui);
                }

                if let Some(sl) = est_slip {
                    let pfx = if is_slip_measured { "" } else { "~" };
                    ui.horizontal(|ui| {
                        help(
                            ui.label(egui::RichText::new(format!("Slip: {}{:.2}bps", pfx, sl)).color(slip_color(sl)).size(SIZE)),
                            "Ожидаемое проскальзывание",
                            "Оценка насколько твой маркет-ордер сдвинет цену при исполнении. Учитывает реальную глубину стакана.",
                            &[
                                ("<2bps", "вход без проблем"),
                                ("2–5bps", "умеренное — рассмотри лимитный"),
                                (">5bps", "большое — только лимит или уменьши объём"),
                            ],
                        );
                        if let Some(z) = baseline_z(baseline, "expected_slippage_bps") {
                            ui.label(
                                egui::RichText::new(format!("{:+.1}σ", z))
                                    .color(z_badge_color(z))
                                    .size(SIZE - 1.0),
                            );
                        }
                    });
                    sep_label(ui);
                }

                if total_cap > 0.0 {
                    let (tier, tc) = cap_tier(total_cap);
                    help(
                        ui.label(egui::RichText::new(format!("Cap: {}", format_number(total_cap))).color(egui::Color32::WHITE).size(SIZE)),
                        "Ёмкость ликвидности (капитал в стакане)",
                        "Суммарный объём ордеров в рублях на bid+ask в пределах 50 bps от цены. Показывает, какой объём можно войти без существенного влияния на цену.",
                        &[
                            ("HIGH >5M ₽", "торгуй любым разумным объёмом"),
                            ("MED 1–5M ₽", "ограничь размер позиции"),
                            ("LOW <1M ₽", "только малые позиции"),
                        ],
                    );
                    ui.label(egui::RichText::new(tier).color(tc).size(SIZE));
                    sep_label(ui);

                    if bid_cap > 0.0 || ask_cap > 0.0 {
                        let bid_pct = bid_cap / total_cap * 100.0;
                        let ask_pct = 100.0 - bid_pct;
                        help(
                            ui.label(egui::RichText::new(format!("Bid: {:.1}%", bid_pct)).color(egui::Color32::from_rgb(100, 220, 100)).size(SIZE)),
                            "Распределение ликвидности (Bid%)",
                            "Доля общего объёма стакана на стороне покупателей. Перекос показывает кто сейчас 'держит' рынок.",
                            &[
                                ("Bid >65%", "покупатели защищают уровень — вероятен рост"),
                                ("Ask >65%", "продавцы давят — вероятен откат"),
                            ],
                        );
                        help(
                            ui.label(egui::RichText::new(format!("Ask: {:.1}%", ask_pct)).color(egui::Color32::from_rgb(220, 100, 100)).size(SIZE)),
                            "Распределение ликвидности (Ask%)",
                            "Доля общего объёма стакана на стороне продавцов.",
                            &[
                                ("Ask >65%", "продавцы доминируют — осторожно с лонгом"),
                                ("Bid >65%", "покупатели доминируют — рынок поддерживается"),
                            ],
                        );
                        if let Some(z) = baseline_z(baseline, "bid_capacity_share") {
                            ui.label(
                                egui::RichText::new(format!(" sh{:+.1}σ", z))
                                    .color(z_badge_color(z))
                                    .size(SIZE - 1.0),
                            );
                        }
                        sep_label(ui);
                    }
                }

                if let Some(d) = depth {
                    ui.horizontal(|ui| {
                        help(
                            ui.label(egui::RichText::new(format!("d50: {}", format_number(d))).color(egui::Color32::from_rgb(150, 160, 170)).size(SIZE)),
                            "Глубина стакана в 50 bps",
                            "Суммарный объём ордеров в пределах 0.5% от текущей цены с обеих сторон. Маркер 'плотности' рынка.",
                            &[
                                ("Низкое d50", "крупный ордер резко сдвинет цену — высокое проскальзывание"),
                                ("Высокое d50", "рынок стабилен, цена 'тяжёлая', пробои реже"),
                            ],
                        );
                        if let Some(z) = baseline_z(baseline, "depth_50_bps") {
                            ui.label(
                                egui::RichText::new(format!("{:+.1}σ", z))
                                    .color(z_badge_color(z))
                                    .size(SIZE - 1.0),
                            );
                        }
                    });
                    sep_label(ui);
                }

                if let Some(cw) = cwap {
                    help(
                        ui.label(egui::RichText::new(format!("CWAP: {:.2}", cw)).color(egui::Color32::from_rgb(180, 180, 255)).size(SIZE)),
                        "CWAP (Накопленная VWAP)",
                        "Средневзвешенная по объёму цена за текущую торговую сессию. Служит уровнем притяжения — цена часто возвращается к CWAP.",
                        &[
                            ("Цена выше CWAP", "покупатели контролируют сессию"),
                            ("Цена ниже CWAP", "продавцы контролируют сессию"),
                            ("Цена у CWAP", "зона равновесия — жди выбора направления"),
                        ],
                    );
                }
            });
        }

        MetricsRenderMode::Tooltip => {
            tt_section(ui, "LIQ", egui::Color32::from_rgb(100, 180, 255));
            egui::Grid::new("liq_grid")
                .num_columns(2)
                .spacing(egui::vec2(10.0, 2.5))
                .min_col_width(60.0)
                .show(ui, |ui| {
                    if let Some(s) = spread {
                        ui.label(egui::RichText::new("Spread").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:.2} bps", s))
                                .color(egui::Color32::WHITE)
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if let Some(sl) = est_slip {
                        let pfx = if is_slip_measured { "" } else { "~" };
                        ui.label(egui::RichText::new("Slip").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{}{:.2} bps", pfx, sl))
                                .color(slip_color(sl))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if total_cap > 0.0 {
                        let (tier, tc) = cap_tier(total_cap);
                        ui.label(egui::RichText::new("Cap").color(LABEL_DIM).size(SIZE));
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format_number(total_cap))
                                    .color(egui::Color32::WHITE)
                                    .size(SIZE),
                            );
                            ui.label(egui::RichText::new(tier).color(tc).size(SIZE));
                        });
                        ui.end_row();
                        if bid_cap > 0.0 || ask_cap > 0.0 {
                            let bid_pct = bid_cap / total_cap * 100.0;
                            ui.label(egui::RichText::new("Bid/Ask").color(LABEL_DIM).size(SIZE));
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.1}% / {:.1}%",
                                    bid_pct,
                                    100.0 - bid_pct
                                ))
                                .color(egui::Color32::from_rgb(180, 200, 180))
                                .size(SIZE),
                            );
                            ui.end_row();
                        }
                    }
                    if let Some(d) = depth {
                        ui.label(egui::RichText::new("d50").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format_number(d))
                                .color(egui::Color32::from_rgb(150, 160, 170))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if let Some(cw) = cwap {
                        ui.label(egui::RichText::new("CWAP").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:.2}", cw))
                                .color(egui::Color32::from_rgb(180, 180, 255))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                });
        }
    }
}

// ── MICROSTRUCTURE ────────────────────────────────────────────────────────────

fn render_microstructure_section(
    ui: &mut egui::Ui,
    point: Option<&MarketDataPoint>,
    cache: Option<&MetricsCache>,
    mode: &MetricsRenderMode,
    pressure_tooltip: Option<(&[Candle], usize, u32)>,
    baseline: Option<&MetricsBaselineResponse>,
) {
    let has_press_sc = point.and_then(|p| p.pressure_score).is_some();
    let has_imb = point.and_then(|p| p.imbalance_top1).is_some();
    let has_pressure = has_press_sc || has_imb;
    let has_vpin = point.and_then(|p| p.vpin).is_some();
    let has_tox = point
        .and_then(|p| p.toxicity_proxy.or(p.toxicity_instant))
        .is_some()
        || cache.is_some();
    let has_ofi =
        matches!(mode, MetricsRenderMode::HeaderStrip) && point.and_then(|p| p.ofi).is_some();
    let has_obi_vel = point
        .and_then(|p| p.obi_velocity.or(p.depth_velocity))
        .is_some();
    let has_sym = point.and_then(|p| p.symmetry_ratio).is_some();
    let has_top_l1 = point
        .map(|p| p.top_bid_qty.is_some() || p.top_ask_qty.is_some())
        .unwrap_or(false)
        || cache
            .map(|c| c.order_stats.top_bid_qty > 0.0 || c.order_stats.top_ask_qty > 0.0)
            .unwrap_or(false);
    let has_mean_lot = point
        .map(|p| p.avg_bid_size.is_some() || p.avg_ask_size.is_some())
        .unwrap_or(false)
        || cache
            .map(|c| c.order_stats.avg_bid_size > 0.0 || c.order_stats.avg_ask_size > 0.0)
            .unwrap_or(false);

    if !has_pressure
        && !has_vpin
        && !has_tox
        && !has_ofi
        && !has_obi_vel
        && !has_sym
        && !has_top_l1
        && !has_mean_lot
    {
        return;
    }

    match mode {
        MetricsRenderMode::HeaderStrip => {
            ui.horizontal_wrapped(|ui| {
                section_label(ui, "MICRO ·");

                if let Some(p) = point {
                    if let Some(ps_val) = p.pressure_score {
                        let (tag, color) = if ps_val > 0.55 {
                            ("HIGH", egui::Color32::from_rgb(0, 200, 100))
                        } else if ps_val < 0.45 {
                            ("LOW", egui::Color32::from_rgb(220, 60, 60))
                        } else {
                            ("MID", egui::Color32::from_rgb(150, 150, 150))
                        };
                        ui.horizontal(|ui| {
                            help(
                                ui.label(egui::RichText::new(format!("Pscr: [{} {:.2}]", tag, ps_val)).color(color).size(SIZE)),
                                "Pressure score — агрессия/поток в бакете",
                                "Оценка давления со стороны инициаторов (масштаб зависит от пайплайна: часто доля 0…1 или 0…100). Это контекст ленты, не вероятность исхода сделки и не гарантированное направление следующего бара.",
                                &[
                                    ("Выше типичного для окна (см. z в тултипе свечи)", "сильнее агрессия с одной стороны"),
                                    ("Сравнение тикеров без калибровки", "не использовать напрямую"),
                                ],
                            );
                            if let Some(z) = baseline_z(baseline, "pressure_score") {
                                ui.label(
                                    egui::RichText::new(format!("{:+.1}σ", z))
                                        .color(z_badge_color(z))
                                        .size(SIZE - 1.0),
                                );
                            }
                        });
                        sep_label(ui);
                    }

                    if let Some(imb) = p.imbalance_top1 {
                        let (tag, color) = if imb > 0.15 {
                            ("BID+", egui::Color32::from_rgb(0, 200, 100))
                        } else if imb < -0.15 {
                            ("ASK+", egui::Color32::from_rgb(220, 60, 60))
                        } else {
                            ("~0", egui::Color32::from_rgb(150, 150, 150))
                        };
                        ui.horizontal(|ui| {
                            help(
                                ui.label(egui::RichText::new(format!("Imb1: [{} {:.2}]", tag, imb)).color(color).size(SIZE)),
                                "Imbalance L1 — перекос лучшего уровня стакана",
                                "(bid_qty−ask_qty)/(bid_qty+ask_qty), диапазон −1…+1. Отдельная метрика от pressure_score; при «стене» на одном уровне |imb| часто велик.",
                                &[
                                    ("|imb| мало при крупной стене", "проверь обе стороны L1 или top5"),
                                ],
                            );
                            if let Some(z) = baseline_z(baseline, "imbalance_top1") {
                                ui.label(
                                    egui::RichText::new(format!("{:+.1}σ", z))
                                        .color(z_badge_color(z))
                                        .size(SIZE - 1.0),
                                );
                            }
                        });
                        sep_label(ui);
                    }

                    if let Some(vpin) = p.vpin {
                        let vc = if vpin > 0.7 { egui::Color32::from_rgb(255, 100, 100) }
                            else if vpin > 0.4 { egui::Color32::from_rgb(255, 200, 80) }
                            else { egui::Color32::from_rgb(200, 200, 200) };
                        help(
                            ui.label(egui::RichText::new(format!("VPIN: {:.2}", vpin)).color(vc).size(SIZE)),
                            "VPIN (Вероятность информированной торговли)",
                            "Volume-Synchronized Probability of Informed Trading. Высокий VPIN означает присутствие информированных участников (крупный фонд, инсайдер). Маркетмейкеры расширяют спреды при высоком VPIN.",
                            &[
                                (">0.7", "информированный поток — высокий риск торговать против"),
                                ("0.3–0.7", "нормальная торговля, обычные участники"),
                                ("<0.3", "спокойный рынок, розничная торговля"),
                            ],
                        );
                        sep_label(ui);
                    }

                    let tox_level = toxicity_level_from_proxy(p.toxicity_proxy)
                        .or_else(|| cache.map(|c| c.toxicity));
                    if let Some(tox) = tox_level {
                        let (tox_str, tox_color) = match tox {
                            ToxicityLevel::Clean  => ("[CLN]",  egui::Color32::from_rgb(100, 255, 100)),
                            ToxicityLevel::Low    => ("[LOW]",  egui::Color32::from_rgb(200, 255, 100)),
                            ToxicityLevel::Medium => ("[MED]",  egui::Color32::from_rgb(255, 200, 100)),
                            ToxicityLevel::High   => ("[HIGH]", egui::Color32::from_rgb(255, 100, 100)),
                        };
                        help(
                            ui.label(egui::RichText::new(format!("Tox: {}", tox_str)).color(tox_color).size(SIZE)),
                            "Токсичность потока ордеров",
                            "Показывает насколько агрессивны информированные участники. Высокая токсичность = твои маркет-ордера могут исполниться по плохой цене против умных денег.",
                            &[
                                ("CLN/LOW", "безопасно — торгуй нормально"),
                                ("MED", "присутствуют информированные — уменьши размер позиции"),
                                ("HIGH", "сильный информированный поток — не торгуй против тренда"),
                            ],
                        );
                        sep_label(ui);
                    }

                    if let Some(ti) = p.toxicity_instant {
                        ui.horizontal(|ui| {
                            help(
                                ui.label(egui::RichText::new(format!("ToxInst: {:.2}", ti)).color(egui::Color32::from_rgb(180, 160, 120)).size(SIZE)),
                                "Мгновенная токсичность",
                                "Токсичность на текущем снимке стакана (короткое временное окно). Реагирует быстрее средней токсичности. Всплески сигнализируют о резком изменении информационного потока.",
                                &[
                                    ("Всплеск >0.6", "краткосрочная аномалия — следи за ценой в ближайшие секунды"),
                                    ("Устойчиво >0.7", "информированный поток сохраняется — тренд может ускориться"),
                                ],
                            );
                            if let Some(z) = baseline_z(baseline, "toxicity_instant") {
                                ui.label(
                                    egui::RichText::new(format!("{:+.1}σ", z))
                                        .color(z_badge_color(z))
                                        .size(SIZE - 1.0),
                                );
                            }
                        });
                        sep_label(ui);
                    }

                    if matches!(mode, MetricsRenderMode::HeaderStrip) {
                        if let Some(ofi) = p.ofi {
                            let ofi_color = if ofi > 0.0 { egui::Color32::from_rgb(0, 200, 100) } else { egui::Color32::from_rgb(220, 60, 60) };
                            help(
                                ui.label(egui::RichText::new(format!("OFI: {:+.0}", ofi)).color(ofi_color).size(SIZE)),
                                "OFI (Дисбаланс потока ордеров)",
                                "Order Flow Imbalance — разница между изменениями объёма на лучшем bid и лучшем ask. Лидирующий индикатор: опережает движение цены на 1–2 свечи.",
                                &[
                                    ("Позитивный и растущий", "покупатели агрессивнее — вероятен рост"),
                                    ("Негативный и падающий", "продавцы давят — вероятно снижение"),
                                    ("Резкий разворот OFI", "возможная смена краткосрочного тренда"),
                                ],
                            );
                            sep_label(ui);
                        }
                    }

                    if let Some(v) = p.obi_velocity {
                        help(
                            ui.label(egui::RichText::new(format!("OBIvel: {:+.3}", v)).color(egui::Color32::from_rgb(150, 160, 200)).size(SIZE)),
                            "Скорость OBI (OBI Velocity)",
                            "Скорость изменения дисбаланса стакана (первая производная). Показывает ускорение/замедление давления с одной стороны стакана.",
                            &[
                                ("Резкий скачок вверх", "стакан быстро заполняется бидами — импульс вверх"),
                                ("Резкий скачок вниз", "стакан заполняется асками — импульс вниз"),
                                ("Около нуля", "стабильное состояние стакана"),
                            ],
                        );
                        sep_label(ui);
                    }
                    if let Some(v) = p.depth_velocity {
                        help(
                            ui.label(egui::RichText::new(format!("Dvel: {:+.3}", v)).color(egui::Color32::from_rgb(150, 160, 200)).size(SIZE)),
                            "Скорость глубины стакана (Depth Velocity)",
                            "Скорость изменения суммарного объёма в стакане. Положительная = ликвидность добавляется (стабилизация). Отрицательная = ликвидность изымается (тревожный сигнал).",
                            &[
                                ("Сильно позитивная", "маркетмейкеры добавляют ликвидность — ожидай стабилизацию цены"),
                                ("Сильно негативная", "изъятие ликвидности — возможен резкий ход на пробое"),
                            ],
                        );
                        sep_label(ui);
                    }
                    if let Some(sym) = p.symmetry_ratio {
                        ui.horizontal(|ui| {
                            help(
                                ui.label(egui::RichText::new(format!("Sym: {:.2}", sym)).color(egui::Color32::from_rgb(180, 180, 180)).size(SIZE)),
                                "Симметрия стакана",
                                "Отношение объёма на лучших 5 уровнях bid к 5 уровням ask. 1.0 = полная симметрия. Отклонение показывает перекос в одну сторону.",
                                &[
                                    ("Близко к 1.0", "сбалансированный стакан — боковик или неопределённость"),
                                    ("Сильное отклонение от 1", "односторонний перекос — возможен направленный ход"),
                                ],
                            );
                            if let Some(z) = baseline_z(baseline, "symmetry_ratio") {
                                ui.label(
                                    egui::RichText::new(format!("{:+.1}σ", z))
                                        .color(z_badge_color(z))
                                        .size(SIZE - 1.0),
                                );
                            }
                        });
                        sep_label(ui);
                    }

                    let top_bid = p.top_bid_qty
                        .or_else(|| cache.map(|c| c.order_stats.top_bid_qty).filter(|&v| v > 0.0));
                    let top_ask = p.top_ask_qty
                        .or_else(|| cache.map(|c| c.order_stats.top_ask_qty).filter(|&v| v > 0.0));
                    if let Some(b) = top_bid {
                        ui.horizontal(|ui| {
                            help(
                                ui.label(egui::RichText::new(format!("TopBid: {}", format_number(b))).color(egui::Color32::WHITE).size(SIZE)),
                                "Объём на лучшем bid (L1, top_bid_qty)",
                                "Объём в лотах на одном лучшем уровне покупки — это не среднее по стакану. Соответствует верхней зелёной полосе. Крупный объём часто читают как защиту уровня.",
                                &[
                                    ("Крупный TopBid", "лучший bid держат объёмом — потенциальная поддержка"),
                                    ("TopBid резко упал", "поддержка ослабла — возможен пробой вниз"),
                                ],
                            );
                            if let Some(z) = baseline_z(baseline, "top_bid_qty") {
                                ui.label(
                                    egui::RichText::new(format!("{:+.1}σ", z))
                                        .color(z_badge_color(z))
                                        .size(SIZE - 1.0),
                                );
                            }
                        });
                        sep_label(ui);
                    }
                    if let Some(a) = top_ask {
                        ui.horizontal(|ui| {
                            help(
                                ui.label(egui::RichText::new(format!("TopAsk: {}", format_number(a))).color(egui::Color32::WHITE).size(SIZE)),
                                "Объём на лучшем ask (L1, top_ask_qty)",
                                "Объём в лотах на одном лучшем уровне продажи — не среднее по стакану. Соответствует верхней красной полосе.",
                                &[
                                    ("Крупный TopAsk", "лучший ask держат объёмом — потенциальное сопротивление"),
                                    ("TopAsk резко упал", "сопротивление ослабло — возможен пробой вверх"),
                                ],
                            );
                            if let Some(z) = baseline_z(baseline, "top_ask_qty") {
                                ui.label(
                                    egui::RichText::new(format!("{:+.1}σ", z))
                                        .color(z_badge_color(z))
                                        .size(SIZE - 1.0),
                                );
                            }
                        });
                    }

                    let mean_bid = p.avg_bid_size
                        .filter(|&v| v > 0.0)
                        .or_else(|| cache.and_then(|c| {
                            let v = c.order_stats.avg_bid_size;
                            (v > 0.0).then_some(v)
                        }));
                    let mean_ask = p.avg_ask_size
                        .filter(|&v| v > 0.0)
                        .or_else(|| cache.and_then(|c| {
                            let v = c.order_stats.avg_ask_size;
                            (v > 0.0).then_some(v)
                        }));
                    if let Some(b) = mean_bid {
                        ui.horizontal(|ui| {
                            help(
                                ui.label(egui::RichText::new(format!("AvgBid: {}", format_number(b))).color(egui::Color32::WHITE).size(SIZE)),
                                "Средний лот на bid по уровням снимка",
                                "Среднее арифметическое объёма по всем уровням bid в текущем снимке стакана (сумма лотов / число уровней). Из колонок avg_bid_size при наличии, иначе считается из встроенного стакана. Не совпадает с TopBid.",
                                &[
                                    ("Рост AvgBid при узком спреде", "ликвидность по бидам «размазана» по уровням"),
                                    ("AvgBid ≫ TopBid", "крупные заявки не только на лучшем уровне"),
                                ],
                            );
                            if let Some(z) = baseline_z(baseline, "avg_bid_size") {
                                ui.label(
                                    egui::RichText::new(format!("{:+.1}σ", z))
                                        .color(z_badge_color(z))
                                        .size(SIZE - 1.0),
                                );
                            }
                        });
                        sep_label(ui);
                    }
                    if let Some(a) = mean_ask {
                        ui.horizontal(|ui| {
                            help(
                                ui.label(egui::RichText::new(format!("AvgAsk: {}", format_number(a))).color(egui::Color32::WHITE).size(SIZE)),
                                "Средний лот на ask по уровням снимка",
                                "Среднее арифметическое объёма по всем уровням ask в снимке стакана. Из avg_ask_size или из стакана. Не совпадает с TopAsk.",
                                &[
                                    ("AvgAsk ≫ TopAsk", "объём сосредоточен ниже лучшего ask по уровням"),
                                ],
                            );
                            if let Some(z) = baseline_z(baseline, "avg_ask_size") {
                                ui.label(
                                    egui::RichText::new(format!("{:+.1}σ", z))
                                        .color(z_badge_color(z))
                                        .size(SIZE - 1.0),
                                );
                            }
                        });
                    }
                } else if let Some(c) = cache {
                    let (tox_str, tox_color) = match c.toxicity {
                        ToxicityLevel::Clean  => ("[CLN]",  egui::Color32::from_rgb(100, 255, 100)),
                        ToxicityLevel::Low    => ("[LOW]",  egui::Color32::from_rgb(200, 255, 100)),
                        ToxicityLevel::Medium => ("[MED]",  egui::Color32::from_rgb(255, 200, 100)),
                        ToxicityLevel::High   => ("[HIGH]", egui::Color32::from_rgb(255, 100, 100)),
                    };
                    ui.label(egui::RichText::new(format!("Tox: {}", tox_str)).color(tox_color).size(SIZE));
                }
            });
        }

        MetricsRenderMode::Tooltip => {
            tt_section(ui, "MICRO", egui::Color32::from_rgb(100, 210, 200));
            egui::Grid::new("micro_grid")
                .num_columns(2)
                .spacing(egui::vec2(10.0, 2.5))
                .min_col_width(60.0)
                .show(ui, |ui| {
                    if let Some(p) = point {
                        if let Some(ps_val) = p.pressure_score {
                            let (tag, color) = if ps_val > 0.55 {
                                ("HIGH", egui::Color32::from_rgb(0, 200, 100))
                            } else if ps_val < 0.45 {
                                ("LOW", egui::Color32::from_rgb(220, 60, 60))
                            } else {
                                ("MID", egui::Color32::from_rgb(150, 150, 150))
                            };
                            ui.label(egui::RichText::new("P score").color(LABEL_DIM).size(SIZE));
                            ui.label(
                                egui::RichText::new(format!("[{} {:.4}]", tag, ps_val))
                                    .color(color)
                                    .size(SIZE),
                            );
                            ui.end_row();
                        }
                        if let Some(imb) = p.imbalance_top1 {
                            let (tag, color) = if imb > 0.15 {
                                ("BID+", egui::Color32::from_rgb(0, 200, 100))
                            } else if imb < -0.15 {
                                ("ASK+", egui::Color32::from_rgb(220, 60, 60))
                            } else {
                                ("~0", egui::Color32::from_rgb(150, 150, 150))
                            };
                            ui.label(egui::RichText::new("Imb L1").color(LABEL_DIM).size(SIZE));
                            ui.label(
                                egui::RichText::new(format!("[{} {:.4}]", tag, imb))
                                    .color(color)
                                    .size(SIZE),
                            );
                            ui.end_row();
                        }
                        if let Some(vpin) = p.vpin {
                            let vc = if vpin > 0.7 {
                                egui::Color32::from_rgb(255, 100, 100)
                            } else if vpin > 0.4 {
                                egui::Color32::from_rgb(255, 200, 80)
                            } else {
                                egui::Color32::from_rgb(200, 200, 200)
                            };
                            ui.label(egui::RichText::new("VPIN").color(LABEL_DIM).size(SIZE));
                            ui.label(
                                egui::RichText::new(format!("{:.2}", vpin))
                                    .color(vc)
                                    .size(SIZE),
                            );
                            ui.end_row();
                        }
                        let tox_level = toxicity_level_from_proxy(p.toxicity_proxy)
                            .or_else(|| cache.map(|c| c.toxicity));
                        if let Some(tox) = tox_level {
                            let (ts, tc) = match tox {
                                ToxicityLevel::Clean => {
                                    ("CLN", egui::Color32::from_rgb(100, 255, 100))
                                }
                                ToxicityLevel::Low => {
                                    ("LOW", egui::Color32::from_rgb(200, 255, 100))
                                }
                                ToxicityLevel::Medium => {
                                    ("MED", egui::Color32::from_rgb(255, 200, 100))
                                }
                                ToxicityLevel::High => {
                                    ("HIGH", egui::Color32::from_rgb(255, 100, 100))
                                }
                            };
                            ui.label(egui::RichText::new("Toxicity").color(LABEL_DIM).size(SIZE));
                            let mut val = format!("[{}]", ts);
                            if let Some(ti) = p.toxicity_instant {
                                val.push_str(&format!("  inst: {:.2}", ti));
                            }
                            ui.label(egui::RichText::new(val).color(tc).size(SIZE));
                            ui.end_row();
                        }
                        if let Some(v) = p.obi_velocity {
                            ui.label(egui::RichText::new("OBIvel").color(LABEL_DIM).size(SIZE));
                            ui.label(
                                egui::RichText::new(format!("{:+.3}", v))
                                    .color(egui::Color32::from_rgb(150, 160, 200))
                                    .size(SIZE),
                            );
                            ui.end_row();
                        }
                        if let Some(v) = p.depth_velocity {
                            ui.label(egui::RichText::new("DptVel").color(LABEL_DIM).size(SIZE));
                            let dv_color = if v > 0.0 {
                                egui::Color32::from_rgb(100, 200, 130)
                            } else {
                                egui::Color32::from_rgb(220, 100, 100)
                            };
                            ui.label(
                                egui::RichText::new(format!("{:+.0}", v))
                                    .color(dv_color)
                                    .size(SIZE),
                            );
                            ui.end_row();
                        }
                        if let Some(sym) = p.symmetry_ratio {
                            ui.label(egui::RichText::new("Sym").color(LABEL_DIM).size(SIZE));
                            ui.label(
                                egui::RichText::new(format!("{:.2}", sym))
                                    .color(egui::Color32::from_rgb(180, 180, 180))
                                    .size(SIZE),
                            );
                            ui.end_row();
                        }
                        let top_bid = p.top_bid_qty.or_else(|| {
                            cache
                                .map(|c| c.order_stats.top_bid_qty)
                                .filter(|&v| v > 0.0)
                        });
                        let top_ask = p.top_ask_qty.or_else(|| {
                            cache
                                .map(|c| c.order_stats.top_ask_qty)
                                .filter(|&v| v > 0.0)
                        });
                        if top_bid.is_some() || top_ask.is_some() {
                            ui.label(egui::RichText::new("Top L1").color(LABEL_DIM).size(SIZE));
                            let b = top_bid
                                .map(|v| format_number(v))
                                .unwrap_or_else(|| "—".to_string());
                            let a = top_ask
                                .map(|v| format_number(v))
                                .unwrap_or_else(|| "—".to_string());
                            ui.label(
                                egui::RichText::new(format!("{} / {}", b, a))
                                    .color(egui::Color32::WHITE)
                                    .size(SIZE),
                            );
                            ui.end_row();
                        }
                        let mean_bid = p.avg_bid_size.filter(|&v| v > 0.0).or_else(|| {
                            cache.and_then(|c| {
                                let v = c.order_stats.avg_bid_size;
                                (v > 0.0).then_some(v)
                            })
                        });
                        let mean_ask = p.avg_ask_size.filter(|&v| v > 0.0).or_else(|| {
                            cache.and_then(|c| {
                                let v = c.order_stats.avg_ask_size;
                                (v > 0.0).then_some(v)
                            })
                        });
                        if mean_bid.is_some() || mean_ask.is_some() {
                            ui.label(egui::RichText::new("Avg lot").color(LABEL_DIM).size(SIZE));
                            let b = mean_bid
                                .map(|v| format_number(v))
                                .unwrap_or_else(|| "—".to_string());
                            let a = mean_ask
                                .map(|v| format_number(v))
                                .unwrap_or_else(|| "—".to_string());
                            ui.label(
                                egui::RichText::new(format!("{} / {}", b, a))
                                    .color(egui::Color32::WHITE)
                                    .size(SIZE),
                            );
                            ui.end_row();
                        }
                    } else if let Some(c) = cache {
                        let (ts, tc) = match c.toxicity {
                            ToxicityLevel::Clean => ("CLN", egui::Color32::from_rgb(100, 255, 100)),
                            ToxicityLevel::Low => ("LOW", egui::Color32::from_rgb(200, 255, 100)),
                            ToxicityLevel::Medium => {
                                ("MED", egui::Color32::from_rgb(255, 200, 100))
                            }
                            ToxicityLevel::High => ("HIGH", egui::Color32::from_rgb(255, 100, 100)),
                        };
                        ui.label(egui::RichText::new("Toxicity").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("[{}]", ts))
                                .color(tc)
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                });
            if let Some((candles, idx, iv)) = pressure_tooltip {
                if point.and_then(|p| p.pressure_score).is_some() {
                    let series = pressure_score_series(candles);
                    let w = viewport_stat_window_bars(iv);
                    if let Some(cz) = causal_pressure_z(&series, idx, w) {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new("P score — окно (причинное)")
                                .color(LABEL_DIM)
                                .size(10.0),
                        );
                        let z_txt = if cz.insufficient_history {
                            "z: — · разогрев (<2 прошлых)".to_string()
                        } else if cz.flat_variance {
                            "z: 0 · σ≈0 в окне".to_string()
                        } else if let Some(z) = cz.z {
                            format!(
                                "z {:+.2} · μ={:.4} σ={:.4} n={}",
                                z, cz.mean_prior, cz.std_prior, cz.n_prior
                            )
                        } else {
                            "z: —".to_string()
                        };
                        ui.label(
                            egui::RichText::new(z_txt)
                                .color(egui::Color32::from_rgb(175, 180, 190))
                                .size(10.0),
                        );
                        ui.label(
                            egui::RichText::new(
                                "Без будущих баров; не сравнивать тикеры напрямую.",
                            )
                            .size(9.5)
                            .color(egui::Color32::from_rgb(105, 112, 122)),
                        );
                    }
                }
            }
        }
    }
}

// ── TECHNICALS ────────────────────────────────────────────────────────────────

fn render_technicals_section(
    ui: &mut egui::Ui,
    point: Option<&MarketDataPoint>,
    mode: &MetricsRenderMode,
) {
    let p = match point {
        Some(p) => p,
        None => return,
    };

    let has_rsi = p.rsi_14.is_some();
    let has_sma = p.sma_20.is_some();
    let has_macd = p.macd_line.or(p.macd_signal).or(p.macd_histogram).is_some();
    let has_bb = p.bb_upper.or(p.bb_middle).or(p.bb_lower).is_some();
    let has_mom = p.momentum_pct.is_some();
    let has_vol = p.volatility_rel.is_some();
    let has_zscore = p.mid_zscore.is_some();
    let has_vr = p.vol_range_pct.is_some();

    if !has_rsi
        && !has_sma
        && !has_macd
        && !has_bb
        && !has_mom
        && !has_vol
        && !has_zscore
        && !has_vr
    {
        return;
    }

    match mode {
        MetricsRenderMode::HeaderStrip => {
            ui.horizontal_wrapped(|ui| {
                section_label(ui, "TECH ·");

                if let Some(rsi) = p.rsi_14 {
                    let rc = if rsi > 70.0 { egui::Color32::from_rgb(220, 60, 60) }
                        else if rsi < 30.0 { egui::Color32::from_rgb(0, 200, 100) }
                        else { egui::Color32::WHITE };
                    help(
                        ui.label(egui::RichText::new(format!("RSI: {:.1}", rsi)).color(rc).size(SIZE)),
                        "RSI — Индекс относительной силы (14 периодов)",
                        "Осциллятор от 0 до 100. Показывает силу тренда и зоны перекупленности/перепроданности. Не торгуй по RSI в изоляции — комбинируй с BB и MACD.",
                        &[
                            ("RSI >70", "перекупленность — рассмотри фиксацию лонга или шорт с подтверждением"),
                            ("RSI <30", "перепроданность — рассмотри лонг"),
                            ("RSI 40–60", "нейтральная зона, сигнала нет"),
                            ("RSI >80 + нисходящий дивергенс", "сильный сигнал разворота вниз"),
                        ],
                    );
                    sep_label(ui);
                }

                if let Some(sma) = p.sma_20 {
                    help(
                        ui.label(egui::RichText::new(format!("SMA20: {:.2}", sma)).color(egui::Color32::from_rgb(150, 200, 255)).size(SIZE)),
                        "SMA 20 — Простая скользящая средняя",
                        "Среднее цены за 20 периодов. Служит динамическим уровнем поддержки/сопротивления. Цена выше SMA20 = бычий краткосрочный тренд.",
                        &[
                            ("Цена коснулась SMA сверху", "тест поддержки — возможная точка входа в лонг"),
                            ("Цена пробила SMA снизу вверх", "смена тренда на бычий — вход после подтверждения"),
                            ("Цена закрылась ниже SMA", "медвежий сигнал — рассмотри выход из лонга"),
                        ],
                    );
                    sep_label(ui);
                }

                if p.macd_line.is_some() || p.macd_signal.is_some() || p.macd_histogram.is_some() {
                    let ml = p.macd_line.unwrap_or(0.0);
                    let ms = p.macd_signal.unwrap_or(0.0);
                    let mh = p.macd_histogram.unwrap_or(0.0);
                    let hc = if mh >= 0.0 { egui::Color32::from_rgb(0, 200, 100) } else { egui::Color32::from_rgb(220, 60, 60) };
                    help(
                        ui.label(egui::RichText::new(format!("MACD: {:+.3}/{:+.3}/", ml, ms)).color(egui::Color32::from_rgb(200, 200, 200)).size(SIZE)),
                        "MACD — Дивергенция скользящих средних",
                        "Показывает импульс тренда через разницу EMA(12) и EMA(26). Формат: MACD / Сигнал / Гистограмма. Гистограмма — самый важный элемент: её рост/падение показывает усиление/ослабление тренда.",
                        &[
                            ("MACD пересёк сигнал снизу вверх", "сигнал покупки"),
                            ("Гистограмма зелёная и растёт", "бычий импульс усиливается — держи лонг"),
                            ("Гистограмма красная и уменьшается", "медвежий импульс слабеет — возможен разворот"),
                            ("Дивергенция цены и MACD", "сильный сигнал разворота"),
                        ],
                    );
                    ui.label(egui::RichText::new(format!("{:+.3}", mh)).color(hc).size(SIZE));
                    sep_label(ui);
                }

                if p.bb_upper.is_some() || p.bb_middle.is_some() || p.bb_lower.is_some() {
                    let bu = p.bb_upper.unwrap_or(0.0);
                    let bm = p.bb_middle.unwrap_or(0.0);
                    let bl = p.bb_lower.unwrap_or(0.0);
                    help(
                        ui.label(egui::RichText::new(format!("BB: {:.2}/{:.2}/{:.2}", bl, bm, bu)).color(egui::Color32::from_rgb(180, 180, 255)).size(SIZE)),
                        "Полосы Боллинджера (20, 2σ)",
                        "Динамические полосы волатильности вокруг SMA20. Формат: нижняя / средняя / верхняя. Цена находится внутри полос 95% времени.",
                        &[
                            ("Цена у верхней полосы", "перекупленность или сильный тренд вверх — осторожно с лонгом"),
                            ("Цена у нижней полосы", "перепроданность или тренд вниз — рассмотри лонг"),
                            ("Полосы сужаются (сквиз)", "флэт — ожидай резкий выход с большим объёмом"),
                            ("Полосы расширяются", "рост волатильности — тренд усиливается"),
                        ],
                    );
                    sep_label(ui);
                }

                if let Some(mom) = p.momentum_pct.filter(|&v| v.abs() > 1e-4) {
                    let mc = if mom > 0.0 { egui::Color32::GREEN } else { egui::Color32::RED };
                    help(
                        ui.label(egui::RichText::new(format!("Mom: {:+.2}%", mom)).color(mc).size(SIZE)),
                        "Моментум цены (%)",
                        "Относительное изменение цены за N периодов. Показывает скорость и ускорение тренда. Положительный и растущий = тренд набирает силу.",
                        &[
                            ("Положительный и растущий", "тренд ускоряется — держи лонг, не закрывай рано"),
                            ("Положительный, но снижается", "тренд замедляется — готовься к выходу"),
                            ("Смена знака", "разворот тренда — точка принятия решения"),
                        ],
                    );
                    sep_label(ui);
                }

                if let Some(vol) = p.volatility_rel.filter(|&v| v > 1e-6) {
                    help(
                        ui.label(egui::RichText::new(format!("Vol: {:.4}", vol)).color(egui::Color32::WHITE).size(SIZE)),
                        "Относительная волатильность",
                        "Нормализованная волатильность относительно исторического среднего. Напрямую влияет на размер стоп-лосса: чем выше волатильность, тем дальше должен быть стоп.",
                        &[
                            ("Высокая волатильность", "уширяй стоп, уменьшай размер позиции"),
                            ("Низкая волатильность", "тайт стоп возможен, но жди пробоя"),
                            ("Резкий рост волатильности", "возможен импульсный ход — будь готов"),
                        ],
                    );
                    sep_label(ui);
                }

                if let Some(z) = p.mid_zscore {
                    let zc = if z.abs() > 2.0 { egui::Color32::from_rgb(255, 180, 50) } else { egui::Color32::from_rgb(160, 160, 160) };
                    help(
                        ui.label(egui::RichText::new(format!("ZScore: {:+.2}", z)).color(zc).size(SIZE)),
                        "Z-Score — Статистическое отклонение цены",
                        "Насколько стандартных отклонений текущая цена отклонилась от скользящего среднего. Основа mean-reversion стратегий.",
                        &[
                            ("|Z| >2.0", "статистически экстремальное отклонение — высокая вероятность возврата к среднему"),
                            ("|Z| 1.0–2.0", "умеренное отклонение — осторожно с позицией против тренда"),
                            ("|Z| <1.0", "цена в норме, нет статистического края"),
                        ],
                    );
                    sep_label(ui);
                }

                if let Some(vr) = p.vol_range_pct {
                    help(
                        ui.label(egui::RichText::new(format!("VRange: {:.2}%", vr)).color(egui::Color32::from_rgb(160, 160, 160)).size(SIZE)),
                        "Диапазон свечи (% от цены)",
                        "High-Low диапазон свечи относительно цены. Аналог ATR для текущего таймфрейма. Используй для расчёта минимального стоп-лосса.",
                        &[
                            ("Высокий VRange", "ставь стоп как минимум на 1.5×VRange от входа"),
                            ("Низкий VRange", "можно тайт стоп, но ожидай расширения при пробое"),
                        ],
                    );
                    sep_label(ui);
                }
            });
        }

        MetricsRenderMode::Tooltip => {
            tt_section(ui, "TECH", egui::Color32::from_rgb(180, 130, 255));
            egui::Grid::new("tech_grid")
                .num_columns(2)
                .spacing(egui::vec2(10.0, 2.5))
                .min_col_width(60.0)
                .show(ui, |ui| {
                    if let Some(rsi) = p.rsi_14 {
                        let rc = if rsi > 70.0 {
                            egui::Color32::from_rgb(220, 60, 60)
                        } else if rsi < 30.0 {
                            egui::Color32::from_rgb(0, 200, 100)
                        } else {
                            egui::Color32::WHITE
                        };
                        ui.label(egui::RichText::new("RSI 14").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:.1}", rsi))
                                .color(rc)
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if let Some(sma) = p.sma_20 {
                        ui.label(egui::RichText::new("SMA 20").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:.2}", sma))
                                .color(egui::Color32::from_rgb(150, 200, 255))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if p.macd_line.is_some()
                        || p.macd_signal.is_some()
                        || p.macd_histogram.is_some()
                    {
                        let ml = p.macd_line.unwrap_or(0.0);
                        let ms = p.macd_signal.unwrap_or(0.0);
                        let mh = p.macd_histogram.unwrap_or(0.0);
                        let hc = if mh >= 0.0 {
                            egui::Color32::from_rgb(0, 200, 100)
                        } else {
                            egui::Color32::from_rgb(220, 60, 60)
                        };
                        ui.label(egui::RichText::new("MACD").color(LABEL_DIM).size(SIZE));
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(format!("{:+.3}/{:+.3}/", ml, ms))
                                    .color(egui::Color32::from_rgb(200, 200, 200))
                                    .size(SIZE),
                            );
                            ui.label(
                                egui::RichText::new(format!("{:+.3}", mh))
                                    .color(hc)
                                    .size(SIZE),
                            );
                        });
                        ui.end_row();
                    }
                    if p.bb_upper.is_some() || p.bb_middle.is_some() || p.bb_lower.is_some() {
                        let bu = p.bb_upper.unwrap_or(0.0);
                        let bm = p.bb_middle.unwrap_or(0.0);
                        let bl = p.bb_lower.unwrap_or(0.0);
                        ui.label(egui::RichText::new("BB").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:.2} / {:.2} / {:.2}", bl, bm, bu))
                                .color(egui::Color32::from_rgb(180, 180, 255))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if let Some(mom) = p.momentum_pct.filter(|&v| v.abs() > 1e-4) {
                        let mc = if mom > 0.0 {
                            egui::Color32::from_rgb(0, 200, 100)
                        } else {
                            egui::Color32::from_rgb(220, 60, 60)
                        };
                        ui.label(egui::RichText::new("Momentum").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:+.2}%", mom))
                                .color(mc)
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if let Some(vol) = p.volatility_rel.filter(|&v| v > 1e-6) {
                        ui.label(
                            egui::RichText::new("Volatility")
                                .color(LABEL_DIM)
                                .size(SIZE),
                        );
                        ui.label(
                            egui::RichText::new(format!("{:.4}", vol))
                                .color(egui::Color32::WHITE)
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if let Some(z) = p.mid_zscore {
                        let zc = if z.abs() > 2.0 {
                            egui::Color32::from_rgb(255, 180, 50)
                        } else {
                            egui::Color32::from_rgb(160, 160, 160)
                        };
                        ui.label(egui::RichText::new("Z-Score").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:+.2}", z))
                                .color(zc)
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if let Some(vr) = p.vol_range_pct {
                        ui.label(egui::RichText::new("VRange").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:.2}%", vr))
                                .color(egui::Color32::from_rgb(160, 160, 160))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                });
        }
    }
}

// ── ANOMALIES ─────────────────────────────────────────────────────────────────

fn render_anomalies_section(
    ui: &mut egui::Ui,
    point: Option<&MarketDataPoint>,
    mode: &MetricsRenderMode,
) {
    let p = match point {
        Some(p) => p,
        None => return,
    };

    let ib = p.iceberg_bid.filter(|&v| v > 0.0);
    let ia = p.iceberg_ask.filter(|&v| v > 0.0);
    let wb = p.large_wall_bid.filter(|&v| v > 0.0);
    let wa = p.large_wall_ask.filter(|&v| v > 0.0);
    let rr = p.iceberg_refill_rate.filter(|&v| v > 0.0);
    let cr = p.iceberg_consume_rate.filter(|&v| v > 0.0);
    let spoof = p.spoofed_bid.unwrap_or(false) || p.spoofed_ask.unwrap_or(false);
    let dirty = p.is_dirty_book.unwrap_or(false);

    if ib.is_none()
        && ia.is_none()
        && wb.is_none()
        && wa.is_none()
        && rr.is_none()
        && !spoof
        && !dirty
    {
        return;
    }

    match mode {
        MetricsRenderMode::HeaderStrip => {
            ui.horizontal_wrapped(|ui| {
                section_label(ui, "ANOM ·");

                if let Some(v) = ib {
                    help(
                        ui.label(egui::RichText::new(format!("🧊 bid@{:.2}", v)).color(egui::Color32::from_rgb(0, 200, 100)).size(SIZE)),
                        "Айсберг-ордер на покупку",
                        "Обнаружен скрытый крупный ордер на покупку. Покупатель скрывает истинный объём, выставляя ордер по частям. Действует как невидимая поддержка.",
                        &[
                            ("Айсберг стабилен несколько минут", "сильная поддержка — рассмотри лонг к уровню"),
                            ("Айсберг исчез", "защита снята — возможен пробой уровня вниз"),
                            ("Айсберг + высокий refill", "очень агрессивная защита — уровень сложно пробить"),
                        ],
                    );
                    sep_label(ui);
                }
                if let Some(v) = ia {
                    help(
                        ui.label(egui::RichText::new(format!("🧊 ask@{:.2}", v)).color(egui::Color32::from_rgb(220, 60, 60)).size(SIZE)),
                        "Айсберг-ордер на продажу",
                        "Обнаружен скрытый крупный ордер на продажу. Продавец агрессивно распродаётся, скрывая объём. Действует как невидимое сопротивление.",
                        &[
                            ("Айсберг стабилен", "сильное сопротивление — избегай покупки выше уровня"),
                            ("Айсберг исчез", "сопротивление снято — возможен пробой вверх"),
                        ],
                    );
                    sep_label(ui);
                }
                if let Some(v) = wb {
                    help(
                        ui.label(egui::RichText::new(format!("■ wall bid@{:.2}", v)).color(egui::Color32::from_rgb(0, 255, 136)).size(SIZE)),
                        "Крупная стена на покупку (Wall Bid)",
                        "Аномально большой ордер в стакане на стороне bid. Действует как 'стена' поддержки — цена часто отскакивает от таких уровней.",
                        &[
                            ("Стена + нет споуфинга", "реальная поддержка — можно торговать с ней"),
                            ("Стена + флаг Spoofing", "ложная стена для манипуляции — не доверяй"),
                            ("Стена исчезла быстро", "спуфинг — ордер использовался для имитации спроса"),
                        ],
                    );
                    sep_label(ui);
                }
                if let Some(v) = wa {
                    help(
                        ui.label(egui::RichText::new(format!("■ wall ask@{:.2}", v)).color(egui::Color32::from_rgb(255, 68, 102)).size(SIZE)),
                        "Крупная стена на продажу (Wall Ask)",
                        "Аномально большой ордер на продажу. Может остановить рост цены и служит уровнем сопротивления.",
                        &[
                            ("Стена + нет споуфинга", "реальное сопротивление — осторожно с лонгом выше"),
                            ("Стена + флаг Spoofing", "манипуляция — не доверяй уровню"),
                        ],
                    );
                    sep_label(ui);
                }
                if let Some(r) = rr {
                    help(
                        ui.label(egui::RichText::new(format!("refill: {:.3}/s", r)).color(egui::Color32::from_rgb(200, 200, 100)).size(SIZE)),
                        "Скорость пополнения айсберга (Refill Rate)",
                        "Сколько лотов в секунду добавляется к айсберг-ордеру. Высокий refill означает очень агрессивную защиту уровня.",
                        &[
                            ("Высокий refill >1/с", "уровень активно и агрессивно защищается — очень сильный уровень"),
                            ("Низкий refill", "айсберг истощается — уровень ослабевает"),
                        ],
                    );
                    sep_label(ui);
                }
                if let Some(c) = cr {
                    help(
                        ui.label(egui::RichText::new(format!("eat: {:.3}/s", c)).color(egui::Color32::from_rgb(200, 200, 100)).size(SIZE)),
                        "Скорость поедания айсберга (Eat Rate)",
                        "Сколько лотов в секунду «съедается» на ценовом уровне айсберга реальными сделками. Сравни с refill чтобы понять — уровень держится или тает.",
                        &[
                            ("eat < refill", "бетон — пополняется быстрее, чем едят. Уровень сложно пробить"),
                            ("eat > refill", "тает — едят быстрее, чем пополняется. Уровень скоро рухнет"),
                            ("eat ≈ refill", "борьба — равновесие, исход неясен. Жди сигнала"),
                        ],
                    );
                    sep_label(ui);
                }
                if spoof {
                    help(
                        ui.label(egui::RichText::new("⚡ spoofing").color(egui::Color32::from_rgb(255, 215, 0)).size(SIZE)),
                        "Обнаружен споуфинг",
                        "Зафиксированы признаки рыночной манипуляции: ордера выставляются в стакан и быстро снимаются для создания ложного давления. Уровни в стакане — ненадёжны.",
                        &[
                            ("Споуфинг активен", "игнорируй текущие уровни в стакане — доверяй только реальным сделкам"),
                            ("Споуфинг + резкое движение", "манипуляция для привлечения ликвидности перед разворотом"),
                        ],
                    );
                    sep_label(ui);
                }
                if dirty {
                    help(
                        ui.label(egui::RichText::new("✕ dirty book").color(egui::Color32::from_rgb(120, 120, 120)).size(SIZE)),
                        "Нестабильный стакан (Dirty Book)",
                        "Обнаружены аномалии в структуре стакана: нулевой спред, перевёрнутый стакан или технические проблемы с данными.",
                        &[
                            ("Dirty book активен", "подтверди любой торговый сигнал через другие источники данных"),
                        ],
                    );
                }
            });
        }

        MetricsRenderMode::Tooltip => {
            tt_section(ui, "ANOM", egui::Color32::from_rgb(255, 180, 60));
            egui::Grid::new("anom_grid")
                .num_columns(2)
                .spacing(egui::vec2(10.0, 2.5))
                .min_col_width(60.0)
                .show(ui, |ui| {
                    if ib.is_some() || ia.is_some() {
                        ui.label(
                            egui::RichText::new("🧊 Iceberg")
                                .color(LABEL_DIM)
                                .size(SIZE),
                        );
                        let ib_str = ib.map(|v| format!("bid@{:.2}", v)).unwrap_or_default();
                        let ia_str = ia.map(|v| format!("ask@{:.2}", v)).unwrap_or_default();
                        let sep = if ib.is_some() && ia.is_some() {
                            "  "
                        } else {
                            ""
                        };
                        ui.horizontal(|ui| {
                            if let Some(v) = ib {
                                ui.label(
                                    egui::RichText::new(format!("bid@{:.2}", v))
                                        .color(egui::Color32::from_rgb(0, 200, 100))
                                        .size(SIZE),
                                );
                            }
                            let _ = (ib_str, ia_str, sep);
                            if let Some(v) = ia {
                                ui.label(
                                    egui::RichText::new(format!("ask@{:.2}", v))
                                        .color(egui::Color32::from_rgb(220, 60, 60))
                                        .size(SIZE),
                                );
                            }
                        });
                        ui.end_row();
                    }
                    if let Some(r) = rr {
                        ui.label(egui::RichText::new("Refill").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:.3} /s", r))
                                .color(egui::Color32::from_rgb(200, 200, 100))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if let Some(c) = cr {
                        ui.label(egui::RichText::new("Eat").color(LABEL_DIM).size(SIZE));
                        ui.label(
                            egui::RichText::new(format!("{:.3} /s", c))
                                .color(egui::Color32::from_rgb(200, 200, 100))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if wb.is_some() || wa.is_some() {
                        ui.label(egui::RichText::new("■ Wall").color(LABEL_DIM).size(SIZE));
                        ui.horizontal(|ui| {
                            if let Some(v) = wb {
                                ui.label(
                                    egui::RichText::new(format!("bid@{:.2}", v))
                                        .color(egui::Color32::from_rgb(0, 255, 136))
                                        .size(SIZE),
                                );
                            }
                            if let Some(v) = wa {
                                ui.label(
                                    egui::RichText::new(format!("ask@{:.2}", v))
                                        .color(egui::Color32::from_rgb(255, 68, 102))
                                        .size(SIZE),
                                );
                            }
                        });
                        ui.end_row();
                    }
                    if spoof {
                        ui.label(
                            egui::RichText::new("⚡ Spoofing")
                                .color(LABEL_DIM)
                                .size(SIZE),
                        );
                        ui.label(
                            egui::RichText::new("обнаружен")
                                .color(egui::Color32::from_rgb(255, 215, 0))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                    if dirty {
                        ui.label(
                            egui::RichText::new("✕ Dirty book")
                                .color(LABEL_DIM)
                                .size(SIZE),
                        );
                        ui.label(
                            egui::RichText::new("нестабильный стакан")
                                .color(egui::Color32::from_rgb(120, 120, 120))
                                .size(SIZE),
                        );
                        ui.end_row();
                    }
                });
        }
    }
}

// ── SHADOWS ───────────────────────────────────────────────────────────────────

fn render_shadows_section(
    ui: &mut egui::Ui,
    point: Option<&MarketDataPoint>,
    cache: Option<&MetricsCache>,
) {
    let cache = match cache {
        Some(c) => c,
        None => return,
    };

    let point_time_ms: Option<i64> = point
        .and_then(|p| p.time.as_deref())
        .and_then(|t| parse_time_to_ms(t));

    let shadows_here: Vec<_> = cache
        .shadow_tracker
        .active_shadows
        .iter()
        .filter(|s| {
            let shadow_ms = parse_time_to_ms(&s.start_time);
            shadow_ms.is_some() && shadow_ms == point_time_ms
        })
        .collect();

    if shadows_here.is_empty() {
        return;
    }

    tt_section(ui, "SHADOWS", egui::Color32::from_rgb(160, 160, 180));
    use crate::quant_metrics::MicroLevelKind;
    egui::Grid::new("shadows_grid")
        .num_columns(2)
        .spacing(egui::vec2(10.0, 2.5))
        .show(ui, |ui| {
            for s in shadows_here {
                let side = if s.side == 1 { "bid" } else { "ask" };
                let kind = match s.level_kind {
                    MicroLevelKind::Iceberg => "айсберг",
                    MicroLevelKind::Wall => "стена",
                };
                let side_color = if s.side == 1 {
                    egui::Color32::from_rgb(0, 200, 100)
                } else {
                    egui::Color32::from_rgb(220, 60, 60)
                };
                let stab = if s.is_stable() {
                    " · устойчивый (эвр.)"
                } else {
                    ""
                };
                ui.label(
                    egui::RichText::new(format!("⚓ {:.2} {} {}{}", s.price, side, kind, stab))
                        .color(side_color)
                        .size(SIZE),
                );
                let conv_str = if s.converted {
                    "↺ исполн. "
                } else {
                    ""
                };
                let corridor = if s.corridor_width() > f64::EPSILON {
                    format!("коридор {:.4} · ", s.corridor_width())
                } else {
                    String::new()
                };
                let mut col2 = format!(
                    "{}{}n={} · {} → {}",
                    conv_str, corridor, s.merged_ticks, &s.start_time, &s.last_time
                );
                if s.sum_refill > f64::EPSILON || s.sum_consume > f64::EPSILON {
                    col2.push('\n');
                    if s.sum_refill > f64::EPSILON {
                        col2.push_str(&format!(
                            "Σ refill≈{:.3}/s (сумма по тикам); ",
                            s.sum_refill
                        ));
                    }
                    if s.sum_consume > f64::EPSILON {
                        col2.push_str(&format!("Σ consume≈{:.3}/s; ", s.sum_consume));
                    }
                    col2.push_str("не интеграл во времени");
                }
                ui.label(
                    egui::RichText::new(col2)
                        .color(egui::Color32::from_rgb(180, 180, 180))
                        .size(SIZE),
                );
                ui.end_row();
            }
        });
}

fn parse_time_to_ms(time_str: &str) -> Option<i64> {
    use chrono::DateTime;
    if let Ok(dt) = DateTime::parse_from_rfc3339(time_str) {
        return Some(dt.timestamp_millis());
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(time_str, "%Y-%m-%d %H:%M:%S") {
        use chrono::TimeZone;
        return Some(chrono::Utc.from_utc_datetime(&naive).timestamp_millis());
    }
    None
}
