//! Universal Pattern Scanner screen UI.

use super::{AppMessage, AppScreen, MarketDataExplorer};
use crate::scanner_model::{
    conditions_to_sql, ConditionLogic, ConditionMetric, ConditionOp, ConditionRhs, PatternCondition,
};
use crate::time_display::parse_utc;
use crate::ui::results_table::CellValue;
use crate::ui::{
    icon_button, icon_button_enabled, Section, COPY, FILE_CODE as CODE, LIGHTBULB, PLAY, PLUS,
    TRASH, XMARK,
};
use eframe::egui;

const LEFT_PANEL_W: f32 = 380.0;

pub fn show(app: &mut super::MarketDataExplorer, ctx: &egui::Context, ui: &mut egui::Ui) {
    // Help popup
    if app.scanner_show_help {
        show_help_popup(ctx, &mut app.scanner_show_help);
    }

    // Derive current WHERE clause
    let where_clause = if app.scanner_sql_mode_raw {
        app.scanner_raw_where.clone()
    } else {
        if app.scanner_sequence.stages.len() > 1 {
            // Sequence mode handled in launch_scan directly
            "SEQUENCE_MODE".to_string()
        } else {
            conditions_to_sql(
                &app.scanner_sequence
                    .stages
                    .get(0)
                    .map(|s| s.conditions.as_slice())
                    .unwrap_or(&[]),
            )
        }
    };

    // Generated Lua strategy popup
    if app.scanner_lua_popup.is_some() {
        show_lua_popup(ctx, &mut app.scanner_lua_popup);
    }

    ui.vertical(|ui| {
        // ── Header ────────────────────────────────────────────
        Section::show_header(ui, "🔍 Pattern Scanner", |ui| {
            let can_run = !app.scanner_loading
                && (!where_clause.trim().is_empty() || app.scanner_sequence.stages.len() > 1);
            if icon_button_enabled(ui, PLAY, "Run scan", can_run).clicked() {
                launch_scan(app, ctx, where_clause.clone());
            }
            if app.scanner_loading {
                ui.spinner();
            }

            ui.separator();
            if icon_button(ui, CODE, "Generate Lua Strategy").clicked() {
                let sequence = app.scanner_sequence.clone();
                let tickers = if app.scanner_tickers.trim().is_empty() {
                    None
                } else {
                    Some(app.scanner_tickers.clone())
                };
                let client = app.backend_client.clone();
                let tx = app.message_tx.clone();
                let ctx_clone = ui.ctx().clone();

                app.runtime.spawn(async move {
                    match client.generate_lua(&sequence, tickers.as_deref()).await {
                        Ok(lua) => {
                            let _ = tx.send(super::AppMessage::ScannerLuaReady(lua));
                        }
                        Err(e) => {
                            let _ = tx.send(super::AppMessage::ScannerError(format!(
                                "Lua generation failed: {}",
                                e
                            )));
                        }
                    }
                    ctx_clone.request_repaint();
                });
            }

            let copy_text = if app.scanner_sql_mode_raw {
                app.scanner_raw_where.clone()
            } else {
                app.scanner_sql_buffer.clone()
            };
            if icon_button_enabled(
                ui,
                COPY,
                "Copy SQL to clipboard",
                !copy_text.trim().is_empty(),
            )
            .clicked()
            {
                ui.output_mut(|o| o.copied_text = copy_text);
            }
            if icon_button(ui, LIGHTBULB, "Help: available metrics and syntax").clicked() {
                app.scanner_show_help = true;
            }
            if icon_button(ui, TRASH, "Clear conditions").clicked() {
                app.scanner_sequence.stages.clear();
                app.scanner_sequence
                    .stages
                    .push(crate::scanner_model::PatternStage::default());
                app.scanner_raw_where.clear();
                app.scanner_results_table = None;
                app.scanner_generated_sql = None;
                app.scanner_sql_buffer.clear();
                app.scanner_sql_user_edited = false;
                app.scanner_error = None;
            }
        });

        // ── Body ──────────────────────────────────────────────
        Section::show_body(ui, true, |ui| {
            let total_w = ui.available_width();
            let left_w = LEFT_PANEL_W
                .min(total_w * 0.40)
                .min(total_w - 320.0)
                .max(200.0);

            ui.horizontal_top(|ui| {
                // ── LEFT: controls ───────────────────────────
                ui.allocate_ui_with_layout(
                    egui::vec2(left_w, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("scanner_left")
                            .show(ui, |ui| {
                                show_left_panel(app, ui);
                            });
                    },
                );

                ui.separator();

                // ── RIGHT: results table ─────────────────────
                ui.vertical(|ui| {
                    show_results_panel(app, ctx, ui);
                });
            });
        });
    });
}

fn show_left_panel(app: &mut super::MarketDataExplorer, ui: &mut egui::Ui) {
    ui.add_space(4.0);

    ui.label(
        egui::RichText::new("Время и якоря сканера — UTC. МСК = UTC+3.")
            .small()
            .weak(),
    );
    ui.add_space(4.0);

    // Tickers
    ui.label("Tickers (comma-separated, empty = all liquid):");
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut app.scanner_tickers)
                .hint_text("SBER,LKOH,GAZP …")
                .desired_width(ui.available_width() - 90.0),
        );
        let active = app.ticker_panel.active_ticker.clone();
        let btn = ui.add_enabled(active.is_some(), egui::Button::new("← active"));
        if btn
            .on_hover_text("Fill from active Explorer ticker")
            .clicked()
        {
            if let Some(t) = active {
                app.scanner_tickers = t;
            }
        }
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label("MAE/MFE horizon:");
            ui.add(
                egui::TextEdit::singleline(&mut app.scanner_horizon_min)
                    .desired_width(60.0)
                    .hint_text("min"),
            );
        });
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.label("Min liquidity (RUB):");
            ui.add(
                egui::TextEdit::singleline(&mut app.scanner_min_liquidity)
                    .desired_width(100.0)
                    .hint_text("1000000"),
            );
        });
    });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label("MFE anchor:");
        egui::ComboBox::from_id_salt("scanner_mfe_anchor")
            .selected_text(app.scanner_mfe_anchor.label())
            .show_ui(ui, |ui| {
                for m in crate::scanner_model::MfeAnchorMode::all() {
                    ui.selectable_value(&mut app.scanner_mfe_anchor, *m, m.label());
                }
            });
        ui.label(
            egui::RichText::new("опорная цена для MFE/MAE")
                .small()
                .weak(),
        );
    });

    ui.add_space(10.0);
    ui.separator();
    ui.add_space(6.0);

    // Mode toggle: Blocks vs Raw SQL
    ui.horizontal(|ui| {
            if ui.selectable_label(!app.scanner_sql_mode_raw, "Blocks").clicked() {
                app.scanner_sql_mode_raw = false;
            }
            if ui.selectable_label(app.scanner_sql_mode_raw, "Raw SQL").clicked() {
                if !app.scanner_sql_mode_raw {
                    let conds = app
                        .scanner_sequence
                        .stages
                        .get(0)
                        .map(|s| s.conditions.as_slice())
                        .unwrap_or(&[]);
                    app.scanner_raw_where = conditions_to_sql(conds);
                }
                app.scanner_sql_mode_raw = true;
            }

            ui.add_space(20.0);
            if !app.scanner_sql_mode_raw && !app.scanner_sequence.stages.is_empty() {
                if ui.button("🪞 Mirror (Long ↔ Short)").on_hover_text("Invert operators and signs for directional metrics").clicked() {
                    for stage in &mut app.scanner_sequence.stages {
                        for c in &mut stage.conditions {
                            c.mirror();
                        }
                    }
                }
                if ui.button("Spring narrowing").on_hover_text(
                    "Пресет: фазы относительно avg_spread_1m; фаза B — OFI к avg_ofi_1m.",
                ).clicked() {
                    app.scanner_sequence = crate::scanner_model::spring_narrowing_preset();
                    app.scanner_sql_user_edited = false;
                    app.scanner_generated_sql = None;
                }
                if ui.button("Narrow vs median 30m").on_hover_text(
                    "Пресет: фазы относительно median_spread_30m (скользящая медиана спреда, 30 min); фаза B — OFI к avg_ofi_1m.",
                ).clicked() {
                    app.scanner_sequence = crate::scanner_model::narrow_spread_median_preset();
                    app.scanner_sql_user_edited = false;
                    app.scanner_generated_sql = None;
                }
            }
        });

    ui.add_space(6.0);

    if app.scanner_sql_mode_raw {
        show_raw_sql_editor(app, ui);
    } else {
        show_sequence_builder(app, ui);

        ui.add_space(10.0);
        // Auto-sync buffer from blocks (single-stage) or last server SQL (sequence), unless user edited manually.
        if !app.scanner_sql_user_edited {
            if app.scanner_sequence.stages.len() == 1 {
                let conds = app
                    .scanner_sequence
                    .stages
                    .get(0)
                    .map(|s| s.conditions.as_slice())
                    .unwrap_or(&[]);
                app.scanner_sql_buffer = conditions_to_sql(conds);
            } else if let Some(ref g) = app.scanner_generated_sql {
                app.scanner_sql_buffer = g.clone();
            } else {
                app.scanner_sql_buffer.clear();
            }
        }

        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("SQL (edit or copy):").weak());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let can_sync = app.scanner_sequence.stages.len() == 1
                    || app.scanner_generated_sql.is_some();
                if ui
                    .add_enabled(
                        can_sync,
                        egui::Button::new("↺ Sync from blocks"),
                    )
                    .on_hover_text(
                        "Overwrite text from current blocks (1 stage) or last Run result (sequence).",
                    )
                    .clicked()
                {
                    if app.scanner_sequence.stages.len() == 1 {
                        let conds = app
                            .scanner_sequence
                            .stages
                            .get(0)
                            .map(|s| s.conditions.as_slice())
                            .unwrap_or(&[]);
                        app.scanner_sql_buffer = conditions_to_sql(conds);
                    } else if let Some(ref g) = app.scanner_generated_sql {
                        app.scanner_sql_buffer = g.clone();
                    }
                    app.scanner_sql_user_edited = false;
                }
            });
        });
        let hint = if app.scanner_sequence.stages.len() > 1 && app.scanner_generated_sql.is_none() {
            "Run ▶ to load full sequence SQL from server…"
        } else {
            ""
        };
        let mut te = egui::TextEdit::multiline(&mut app.scanner_sql_buffer)
            .desired_width(ui.available_width())
            .desired_rows(8)
            .font(egui::TextStyle::Monospace);
        if !hint.is_empty() {
            te = te.hint_text(hint);
        }
        let out = ui.add(te);
        if out.changed() {
            app.scanner_sql_user_edited = true;
        }
        ui.label(
            egui::RichText::new(
                "Run uses blocks above; edited SQL is for review / copy to DuckDB.",
            )
            .small()
            .weak(),
        );
    }

    ui.add_space(8.0);
    if let Some(ref err) = app.scanner_error.clone() {
        ui.colored_label(egui::Color32::RED, err);
    }
}

fn show_sequence_builder(app: &mut MarketDataExplorer, ui: &mut egui::Ui) {
    let mut remove_stage = None;
    let mut move_up = None;
    let mut move_down = None;
    let n_stages = app.scanner_sequence.stages.len();

    for (idx, stage) in app.scanner_sequence.stages.iter_mut().enumerate() {
        ui.push_id(format!("stage_{}", idx), |ui| {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("Stage {}", idx + 1)).strong());
                    ui.add(egui::TextEdit::singleline(&mut stage.label).desired_width(100.0));

                    if idx > 0 {
                        ui.separator();
                        ui.label("Wait up to:");
                        ui.add(
                            egui::DragValue::new(&mut stage.max_wait_min)
                                .suffix(" min")
                                .range(1..=60),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("🗑").on_hover_text("Remove this stage").clicked() {
                            remove_stage = Some(idx);
                        }
                        if idx > 0 {
                            if ui.button("⬆").clicked() {
                                move_up = Some(idx);
                            }
                        }
                        if idx < n_stages - 1 {
                            if ui.button("⬇").clicked() {
                                move_down = Some(idx);
                            }
                        }
                    });
                });
                ui.add_space(4.0);

                show_condition_rows(&mut stage.conditions, ui);
            });
        });
        ui.add_space(8.0);
    }

    if let Some(idx) = remove_stage {
        app.scanner_sequence.stages.remove(idx);
    }
    if let Some(idx) = move_up {
        app.scanner_sequence.stages.swap(idx, idx - 1);
    }
    if let Some(idx) = move_down {
        app.scanner_sequence.stages.swap(idx, idx + 1);
    }

    ui.horizontal(|ui| {
        if ui.button("➕ Add NEXT Stage (Sequence)").clicked() {
            app.scanner_sequence
                .stages
                .push(crate::scanner_model::PatternStage {
                    label: format!("Stage {}", app.scanner_sequence.stages.len() + 1),
                    ..Default::default()
                });
        }
    });
}

fn show_condition_rows(
    conditions: &mut Vec<crate::scanner_model::PatternCondition>,
    ui: &mut egui::Ui,
) {
    let mut to_remove: Option<usize> = None;

    for i in 0..conditions.len() {
        let c = &mut conditions[i];

        ui.push_id(i, |ui| {
            ui.horizontal(|ui| {
                // Logic connector (AND/OR) for all but first row
                if i > 0 {
                    let logic_label = match c.logic {
                        ConditionLogic::And => "AND",
                        ConditionLogic::Or => "OR",
                    };
                    egui::ComboBox::from_id_salt(format!("logic_{}", i))
                        .selected_text(logic_label)
                        .width(52.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut c.logic, ConditionLogic::And, "AND");
                            ui.selectable_value(&mut c.logic, ConditionLogic::Or, "OR");
                        });
                } else {
                    ui.add_space(56.0);
                }

                // Metric selector
                let m_label = c.metric.label();
                egui::ComboBox::from_id_salt(format!("metric_{}", i))
                    .selected_text(m_label)
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for m in ConditionMetric::all() {
                            ui.selectable_value(&mut c.metric, m.clone(), m.label());
                        }
                    });

                // Operator selector
                let op_label = c.op.label();
                egui::ComboBox::from_id_salt(format!("op_{}", i))
                    .selected_text(op_label)
                    .width(36.0)
                    .show_ui(ui, |ui| {
                        for op in ConditionOp::all() {
                            ui.selectable_value(&mut c.op, op.clone(), op.label());
                        }
                    });

                // RHS type selector
                let rhs_type_label = c.rhs.rhs_type_label();
                egui::ComboBox::from_id_salt(format!("rhs_type_{}", i))
                    .selected_text(rhs_type_label)
                    .width(90.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(matches!(c.rhs, ConditionRhs::Constant(_)), "const")
                            .clicked()
                        {
                            c.rhs = ConditionRhs::Constant(0.0);
                        }
                        if ui
                            .selectable_label(matches!(c.rhs, ConditionRhs::Column(_)), "col")
                            .clicked()
                        {
                            c.rhs = ConditionRhs::Column(ConditionMetric::AvgSpread1m);
                        }
                        if ui
                            .selectable_label(
                                matches!(c.rhs, ConditionRhs::Scaled { .. }),
                                "factor × col",
                            )
                            .clicked()
                        {
                            c.rhs = ConditionRhs::Scaled {
                                factor: 1.0,
                                metric: ConditionMetric::AvgSpread1m,
                            };
                        }
                        if ui
                            .selectable_label(matches!(c.rhs, ConditionRhs::Raw(_)), "raw SQL")
                            .clicked()
                        {
                            c.rhs = ConditionRhs::Raw(String::new());
                        }
                    });

                // RHS value(s)
                show_rhs_input(ui, &mut c.rhs, i);

                // Remove button
                if icon_button(ui, XMARK, "Remove condition").clicked() {
                    to_remove = Some(i);
                }
            });
        });
    }

    if let Some(idx) = to_remove {
        conditions.remove(idx);
    }

    ui.add_space(4.0);
    if icon_button(ui, PLUS, "Add condition").clicked() {
        conditions.push(PatternCondition::default());
    }
}

fn show_rhs_input(ui: &mut egui::Ui, rhs: &mut ConditionRhs, id: usize) {
    match rhs {
        ConditionRhs::Constant(v) => {
            let mut s = format!("{}", v);
            if ui
                .add(egui::TextEdit::singleline(&mut s).desired_width(70.0))
                .changed()
            {
                if let Ok(parsed) = s.parse::<f64>() {
                    *v = parsed;
                }
            }
        }
        ConditionRhs::Column(m) => {
            egui::ComboBox::from_id_salt(format!("rhs_col_{}", id))
                .selected_text(m.label())
                .width(120.0)
                .show_ui(ui, |ui| {
                    for metric in ConditionMetric::all() {
                        ui.selectable_value(m, metric.clone(), metric.label());
                    }
                });
        }
        ConditionRhs::Scaled { factor, metric } => {
            let mut fs = format!("{}", factor);
            if ui
                .add(egui::TextEdit::singleline(&mut fs).desired_width(50.0))
                .changed()
            {
                if let Ok(p) = fs.parse::<f64>() {
                    *factor = p;
                }
            }
            ui.label("×");
            egui::ComboBox::from_id_salt(format!("rhs_scaled_col_{}", id))
                .selected_text(metric.label())
                .width(120.0)
                .show_ui(ui, |ui| {
                    for m in ConditionMetric::all() {
                        ui.selectable_value(metric, m.clone(), m.label());
                    }
                });
        }
        ConditionRhs::Raw(s) => {
            ui.add(
                egui::TextEdit::singleline(s)
                    .desired_width(160.0)
                    .hint_text("SQL expr"),
            );
        }
    }
}

fn show_raw_sql_editor(app: &mut super::MarketDataExplorer, ui: &mut egui::Ui) {
    ui.label(egui::RichText::new("WHERE clause (no WHERE keyword):").weak());
    ui.add(
        egui::TextEdit::multiline(&mut app.scanner_raw_where)
            .desired_width(ui.available_width())
            .desired_rows(6)
            .hint_text("spread_bps < 0.4 * avg_spread_1m\nAND avg_spread_1m > 1.3 * ticker_avg")
            .font(egui::TextStyle::Monospace),
    );
}

fn show_results_panel(app: &mut super::MarketDataExplorer, ctx: &egui::Context, ui: &mut egui::Ui) {
    if let Some((ref mut table, ms)) = app.scanner_results_table {
        // --- Aggregate Stats Header ---
        let rows = table.rows();
        if !rows.is_empty() {
            let mut sum_mfe_long = 0.0;
            let mut sum_mfe_short = 0.0;
            let mut hits_long = 0;
            let mut hits_short = 0;
            let n = rows.len() as f64;

            let mfe_long_idx = table.columns().iter().position(|c| c.name == "mfe_long");
            let mfe_short_idx = table.columns().iter().position(|c| c.name == "mfe_short");

            if let (Some(li), Some(si)) = (mfe_long_idx, mfe_short_idx) {
                // WinRate = % of events where favorable move > MIN_WIN_PCT (to exclude noise)
                const MIN_WIN_PCT: f64 = 0.05; // 5 bps = meaningful move after costs

                for row in rows {
                    let val_long = match row[li] {
                        CellValue::Float(v) => Some(v),
                        CellValue::Integer(v) => Some(v as f64),
                        _ => None,
                    };
                    if let Some(v) = val_long {
                        sum_mfe_long += v;
                        if v > MIN_WIN_PCT {
                            hits_long += 1;
                        }
                    }

                    let val_short = match row[si] {
                        CellValue::Float(v) => Some(v),
                        CellValue::Integer(v) => Some(v as f64),
                        _ => None,
                    };
                    if let Some(v) = val_short {
                        sum_mfe_short += v;
                        if v > MIN_WIN_PCT {
                            hits_short += 1;
                        }
                    }
                }

                ui.horizontal(|ui| {
                    ui.group(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new("LONG STATS")
                                    .strong()
                                    .color(egui::Color32::from_rgb(0, 200, 100)),
                            );
                            ui.label(format!(
                                "WinRate >{:.0}bps: {:.1}%",
                                MIN_WIN_PCT * 100.0,
                                (hits_long as f64 / n * 100.0)
                            ));
                            ui.label(format!("Avg MFE: {:.3}%", sum_mfe_long / n));
                        });
                    });
                    ui.add_space(8.0);
                    ui.group(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new("SHORT STATS")
                                    .strong()
                                    .color(egui::Color32::from_rgb(220, 60, 60)),
                            );
                            ui.label(format!(
                                "WinRate >{:.0}bps: {:.1}%",
                                MIN_WIN_PCT * 100.0,
                                (hits_short as f64 / n * 100.0)
                            ));
                            ui.label(format!("Avg MFE: {:.3}%", sum_mfe_short / n));
                        });
                    });
                    ui.add_space(20.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new(format!("Events: {}", rows.len())).weak());
                        ui.label(egui::RichText::new(format!("Time: {} ms", ms)).weak());
                    });
                });
                ui.add_space(8.0);
            }
        }

        let mut jump_ticker = None;
        let mut jump_time = None;

        table.show_with_click(ui, ms, |row| {
            let mut t_idx = None;
            let mut time_idx = None;
            for (i, cell) in row.iter().enumerate() {
                match cell {
                    CellValue::String(s)
                        if s.len() <= 6
                            && s.chars().all(|c| c.is_uppercase() || c.is_numeric()) =>
                    {
                        t_idx = Some(i);
                    }
                    CellValue::Timestamp(_) => {
                        time_idx = Some(i);
                    }
                    CellValue::String(s) if s.contains('-') && s.contains(':') => {
                        if time_idx.is_none() {
                            time_idx = Some(i);
                        }
                    }
                    _ => {}
                }
            }
            if let (Some(ti), Some(tt)) = (t_idx, time_idx) {
                if let CellValue::String(ticker) = &row[ti] {
                    jump_ticker = Some(ticker.clone());
                }
                match &row[tt] {
                    CellValue::Timestamp(dt) => {
                        jump_time = Some(*dt);
                    }
                    CellValue::String(ts) => {
                        if let Some(dt) = parse_utc(ts) {
                            jump_time = Some(dt);
                        }
                    }
                    _ => {}
                }
            }
        });

        if let (Some(ticker), Some(time)) = (jump_ticker, jump_time) {
            app.ticker_panel.active_ticker = Some(ticker);
            app.pending_jump_time = Some(time);
            app.current_screen = AppScreen::Explorer;
            ctx.request_repaint();
        }

        ui.add_space(4.0);
        ui.label(egui::RichText::new("Click a row to jump to the event on the chart.").weak());
    } else {
        ui.centered_and_justified(|ui| {
            ui.label(egui::RichText::new("Add conditions and press ▶ Run.").weak());
        });
    }
}

fn show_help_popup(ctx: &egui::Context, open: &mut bool) {
    egui::Window::new("📖 Pattern Scanner — доступные метрики")
        .open(open)
        .collapsible(false)
        .resizable(true)
        .default_width(480.0)
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(egui::RichText::new("Доступные столбцы в WHERE clause:").strong());
                ui.add_space(4.0);
                let rows: &[(&str, &str)] = &[
                    ("spread_bps", "Бид-аск спред (bps)."),
                    ("avg_spread_30s", "Средний спред за 30 с (окно RANGE)."),
                    ("avg_spread_1m", "Средний спред за 1 мин."),
                    ("avg_spread_5m", "Средний спред за 5 мин."),
                    ("ticker_avg", "Средний спред за всю историю тикера."),
                    ("ofi", "Order Flow Imbalance."),
                    ("avg_ofi_30s", "Средний OFI за 30 с."),
                    ("avg_ofi_1m", "Средний OFI за 1 мин."),
                    ("avg_ofi_5m", "Средний OFI за 5 мин."),
                    ("pressure_score", "Оценка давления (0–1)."),
                    ("avg_pressure_30s", "Среднее давление за 30 с."),
                    ("avg_pressure_1m", "Среднее давление за 1 мин."),
                    ("avg_pressure_5m", "Среднее давление за 5 мин."),
                    ("mid_zscore", "Z-score цены (отклонение от среднего)."),
                    ("toxicity_instant", "Мгновенная токсичность потока."),
                    ("top_bid_qty", "Объём на лучшем bid."),
                    ("top_ask_qty", "Объём на лучшем ask."),
                    (
                        "spoofed_bid",
                        "Спуф bid (в SQL как 0/1, если колонка есть).",
                    ),
                    ("spoofed_ask", "Спуф ask (0/1)."),
                    ("is_dirty_book", "Грязный стакан (0/1)."),
                    ("imbalance_top5", "Дисбаланс объема в топ-5 уровней."),
                    ("vpin", "Volume Probability of Informed Trading."),
                    ("obi_velocity", "Скорость изменения OBI."),
                    ("depth_velocity", "Скорость изменения глубины стакана."),
                    ("rsi_14", "Relative Strength Index (14)."),
                    ("macd_histogram", "MACD Histogram."),
                    ("vol_range_pct", "Волатильность (High-Low) в окне %."),
                    ("symmetry_ratio", "Коэффициент симметрии стакана (bid/ask)."),
                    ("mid_price", "Средняя цена."),
                ];
                egui::Grid::new("help_metrics_grid")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .striped(true)
                    .show(ui, |ui| {
                        for (name, desc) in rows {
                            ui.label(egui::RichText::new(*name).monospace().strong());
                            ui.label(*desc);
                            ui.end_row();
                        }
                    });
                ui.add_space(12.0);
                ui.label(egui::RichText::new("Тип RHS (правая часть условия):").strong());
                ui.add_space(4.0);
                egui::Grid::new("help_rhs_grid")
                    .num_columns(2)
                    .spacing([12.0, 4.0])
                    .striped(true)
                    .show(ui, |ui| {
                        for (t, d) in &[
                            ("const", "Константное число, например: 5.0"),
                            ("col", "Другой столбец, например: avg_spread_1m"),
                            ("factor × col", "Число × столбец: 0.4 × avg_spread_1m"),
                            ("raw SQL", "Произвольное SQL-выражение"),
                        ] {
                            ui.label(egui::RichText::new(*t).monospace().strong());
                            ui.label(*d);
                            ui.end_row();
                        }
                    });
                ui.add_space(12.0);
                ui.label(egui::RichText::new("Примеры:").strong());
                ui.add_space(2.0);
                ui.label(egui::RichText::new("Сужение спреда:").weak());
                ui.code("spread_bps < 0.4 * avg_spread_1m\nAND avg_spread_1m > 1.3 * ticker_avg");
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Давление продавцов + расширенный спред:").weak());
                ui.code("pressure_score < 0.3\nAND spread_bps > 1.5 * avg_spread_1m");
            });
        });
}

fn show_lua_popup(ctx: &egui::Context, lua_script: &mut Option<String>) {
    let mut open = lua_script.is_some();
    let mut should_close = false;

    egui::Window::new("📜 Generated Lua Strategy")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(600.0)
        .show(ctx, |ui| {
            if let Some(ref mut script) = lua_script {
                ui.vertical(|ui| {
                    ui.label("This strategy is generated from your scanner conditions.");
                    ui.label("It uses LIMIT orders at Bid for entry and realistically checks TP/SL at Bid.");
                    ui.add_space(4.0);
                    
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(script)
                                .desired_width(ui.available_width())
                                .desired_rows(20)
                                .font(egui::TextStyle::Monospace)
                        );
                    });
                    
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("📋 Copy to clipboard").clicked() {
                            ui.output_mut(|o| o.copied_text = script.clone());
                        }
                        if ui.button("Close").clicked() {
                            should_close = true;
                        }
                    });
                });
            }
        });

    if !open || should_close {
        *lua_script = None;
    }
}

fn launch_scan(app: &mut super::MarketDataExplorer, ctx: &egui::Context, where_clause: String) {
    app.scanner_loading = true;
    app.scanner_error = None;
    app.scanner_results_table = None; // Clear previous results before starting new scan

    let tickers = if app.scanner_tickers.trim().is_empty() {
        None
    } else {
        Some(app.scanner_tickers.clone())
    };
    let horizon = app.scanner_horizon_min.parse::<u32>().unwrap_or(10);
    let min_liq = app
        .scanner_min_liquidity
        .parse::<f64>()
        .unwrap_or(1_000_000.0);
    let mfe_anchor = app.scanner_mfe_anchor;
    let client = app.backend_client.clone();
    let tx = app.message_tx.clone();
    let ctx_clone = ctx.clone();

    // Use sequence scanner if multiple stages, else standard scanner
    if !app.scanner_sql_mode_raw && app.scanner_sequence.stages.len() > 1 {
        let sequence = app.scanner_sequence.clone();
        app.runtime.spawn(async move {
            match client
                .get_sequence_scanner(&sequence, tickers, horizon, min_liq, &mfe_anchor)
                .await
            {
                Ok(resp) => {
                    let _ = tx.send(AppMessage::ScannerResult(
                        resp.columns,
                        resp.data,
                        resp.execution_time_ms,
                        resp.generated_sql,
                    ));
                }
                Err(e) => {
                    let _ = tx.send(AppMessage::ScannerError(format!(
                        "Sequence Scanner error: {}",
                        e
                    )));
                }
            }
            ctx_clone.request_repaint();
        });
    } else {
        app.runtime.spawn(async move {
            match client
                .get_scanner(tickers, &where_clause, horizon, min_liq, &mfe_anchor)
                .await
            {
                Ok(resp) => {
                    let _ = tx.send(AppMessage::ScannerResult(
                        resp.columns,
                        resp.data,
                        resp.execution_time_ms,
                        None,
                    ));
                }
                Err(e) => {
                    let _ = tx.send(AppMessage::ScannerError(format!("Scanner error: {}", e)));
                }
            }
            ctx_clone.request_repaint();
        });
    }
}
