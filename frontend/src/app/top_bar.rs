//! Top bar: title, screen tabs, Project menu, status, timezone, Health, Tickers toggle.

use super::{AppMessage, AppScreen};
use crate::config::save_config;
use crate::project::{self as project, ProjectBlocks, ProjectMeta};
use crate::time_display::is_valid_timezone_name;
use crate::ui::{icon_button, CHART_LINE, HEART_PULSE, LIST, TABLE, TAPE};
use eframe::egui;

/// Draw the top bar (panel at top of window).
pub fn show(app: &mut super::MarketDataExplorer, ctx: &egui::Context) {
    egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
        egui::Frame::none()
            .fill(egui::Color32::from_rgb(18, 20, 24))
            .inner_margin(egui::Margin::symmetric(16.0, 10.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(egui::RichText::new("Market Data Explorer")
                        .color(egui::Color32::from_rgb(255, 140, 0))
                        .size(18.0));
                    ui.separator();
                    if ui.selectable_label(app.current_screen == AppScreen::Explorer, "Explorer").clicked() {
                        app.current_screen = AppScreen::Explorer;
                    }
                    if ui.selectable_label(app.current_screen == AppScreen::Scanner, "Scanner").clicked() {
                        app.current_screen = AppScreen::Scanner;
                    }
                    ui.separator();
                    // Project — те же фиксированные светлые тона, что и в глобальной теме
                    let top_bar_btn_bg = egui::Color32::from_rgb(200, 204, 212);
                    let top_bar_btn_hover = egui::Color32::from_rgb(218, 222, 230);
                    let top_bar_text = egui::Color32::from_rgb(28, 30, 36);
                    egui::menu::menu_custom_button(
                        ui,
                        egui::Button::new(egui::RichText::new("Project").color(top_bar_text)).fill(top_bar_btn_bg),
                        |ui| {
                        if ui.button("New…").clicked() {
                            let tx = app.message_tx.clone();
                            ui.close_menu();
                            std::thread::spawn(move || {
                                if let Some(project_path) = rfd::FileDialog::new().set_title("Choose project folder").pick_folder() {
                                    if let Some(data_path) = rfd::FileDialog::new().set_title("Choose data folder (archive with raw/ or calculated_metrics/)").pick_folder() {
                                        let name = project_path.file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_else(|| "New".to_string());
                                        let meta = ProjectMeta {
                                            name: name.clone(),
                                            data_source_path: data_path.clone(),
                                            created_at: None,
                                            updated_at: None,
                                        };
                                        let blocks = ProjectBlocks::default();
                                        if let Err(e) = project::save_project(&project_path, &meta, &blocks) {
                                            let _ = tx.send(AppMessage::Error(format!("New project: {}", e)));
                                        } else {
                                            let _ = tx.send(AppMessage::ProjectLoaded(project_path, meta, blocks));
                                        }
                                    }
                                }
                            });
                        }
                        if ui.button("Open…").clicked() {
                            let tx = app.message_tx.clone();
                            ui.close_menu();
                            std::thread::spawn(move || {
                                if let Some(path) = rfd::FileDialog::new().pick_folder() {
                                    match project::load_project(&path) {
                                        Ok((meta, blocks)) => {
                                            let _ = tx.send(AppMessage::ProjectLoaded(path, meta, blocks));
                                        }
                                        Err(e) => {
                                            let _ = tx.send(AppMessage::Error(format!("Load project: {}", e)));
                                        }
                                    }
                                }
                            });
                        }
                        if ui.button("Save").clicked() {
                            if let Some(ref path) = app.current_project_path {
                                if let Some(ref meta) = app.project_meta {
                                    let mut blocks = app.project_blocks_snapshot.clone();
                                    blocks.query_sql = app.scanner_sql_buffer.clone();
                                    blocks.strategy_lua = app.explorer_replay_lua.clone();
                                    if let Err(e) = project::save_project(path, meta, &blocks) {
                                        let _ = app.message_tx.send(AppMessage::Error(format!("Save: {}", e)));
                                    } else {
                                        app.project_blocks_snapshot = blocks;
                                    }
                                }
                            }
                            ui.close_menu();
                        }
                        if ui.button("Save As…").clicked() {
                            let tx = app.message_tx.clone();
                            let current_meta = app.project_meta.clone();
                            let mut snapshot = app.project_blocks_snapshot.clone();
                            snapshot.query_sql = app.scanner_sql_buffer.clone();
                            snapshot.strategy_lua = app.explorer_replay_lua.clone();
                            ui.close_menu();
                            std::thread::spawn(move || {
                                let (path, meta, blocks) = if let Some(ref meta) = current_meta {
                                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                                        (path, meta.clone(), snapshot.clone())
                                    } else {
                                        return;
                                    }
                                } else {
                                    if let Some(project_path) = rfd::FileDialog::new().set_title("Choose project folder").pick_folder() {
                                        if let Some(data_path) = rfd::FileDialog::new().set_title("Choose data folder (archive with raw/ or calculated_metrics/)").pick_folder() {
                                            let name = project_path.file_name()
                                                .map(|n| n.to_string_lossy().into_owned())
                                                .unwrap_or_else(|| "New".to_string());
                                            let meta = project::ProjectMeta {
                                                name: name.clone(),
                                                data_source_path: data_path,
                                                created_at: None,
                                                updated_at: None,
                                            };
                                            (project_path, meta, snapshot)
                                        } else {
                                            return;
                                        }
                                    } else {
                                        return;
                                    }
                                };
                                if let Err(e) = project::save_project(&path, &meta, &blocks) {
                                    let _ = tx.send(AppMessage::Error(format!("Save As: {}", e)));
                                } else {
                                    let _ = tx.send(AppMessage::ProjectLoaded(path, meta, blocks));
                                }
                            });
                        }
                        ui.separator();
                        for recent in app.config.recent_projects.iter().take(10) {
                            if ui.button(recent.display().to_string()).clicked() {
                                let path = recent.clone();
                                let tx = app.message_tx.clone();
                                ui.close_menu();
                                std::thread::spawn(move || {
                                    if let Ok((meta, blocks)) = project::load_project(&path) {
                                        let _ = tx.send(AppMessage::ProjectLoaded(path, meta, blocks));
                                    }
                                });
                            }
                        }
                        if app.config.recent_projects.is_empty() {
                            ui.label("No recent projects");
                        }
                        ui.separator();
                        if ui.button("Close").clicked() {
                            app.current_project_path = None;
                            app.project_meta = None;
                            app.project_blocks_snapshot = ProjectBlocks::default();
                            ui.close_menu();
                        }
                    });
                    ui.separator();

                    let status = app.runtime.block_on(async {
                        app.status.read().await.clone()
                    });
                    let project_status = match (&app.current_project_path, &app.project_meta) {
                        (Some(_), Some(m)) => format!("{} | {}", m.name, m.data_source_path.display()),
                        (Some(p), None) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "?".to_string()),
                        _ => "No project".to_string(),
                    };
                    ui.label(egui::RichText::new(project_status).color(egui::Color32::from_rgb(120, 160, 200)));
                    ui.separator();
                    ui.label(egui::RichText::new(status).color(egui::Color32::from_rgb(150, 150, 150)));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Timezone (MSK / UTC / Custom) — выравнивание по высоте шапки (28px как иконки) + белый фон
                        let interact_size_prev = ui.spacing().interact_size;
                        ui.style_mut().spacing.interact_size.y = 28.0;
                        let tz_prev_inactive = ui.visuals().widgets.inactive.clone();
                        let tz_prev_hovered = ui.visuals().widgets.hovered.clone();
                        let tz_prev_active = ui.visuals().widgets.active.clone();
                        let tz_prev_open = ui.visuals().widgets.open.clone();
                        ui.visuals_mut().widgets.inactive.bg_fill = top_bar_btn_bg;
                        ui.visuals_mut().widgets.inactive.weak_bg_fill = top_bar_btn_bg;
                        ui.visuals_mut().widgets.inactive.rounding = egui::Rounding::same(2.0);
                        ui.visuals_mut().widgets.inactive.fg_stroke.color = top_bar_text;
                        ui.visuals_mut().widgets.hovered.bg_fill = top_bar_btn_hover;
                        ui.visuals_mut().widgets.hovered.weak_bg_fill = top_bar_btn_hover;
                        ui.visuals_mut().widgets.hovered.rounding = egui::Rounding::same(2.0);
                        ui.visuals_mut().widgets.hovered.fg_stroke.color = top_bar_text;
                        ui.visuals_mut().widgets.active.bg_fill = top_bar_btn_hover;
                        ui.visuals_mut().widgets.active.weak_bg_fill = top_bar_btn_hover;
                        ui.visuals_mut().widgets.active.rounding = egui::Rounding::same(2.0);
                        ui.visuals_mut().widgets.active.fg_stroke.color = top_bar_text;
                        ui.visuals_mut().widgets.open.bg_fill = top_bar_btn_hover;
                        ui.visuals_mut().widgets.open.weak_bg_fill = top_bar_btn_hover;
                        ui.visuals_mut().widgets.open.rounding = egui::Rounding::same(2.0);
                        ui.visuals_mut().widgets.open.fg_stroke.color = top_bar_text;
                        let is_local = app.config.display_timezone.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true)
                            || app.config.display_timezone.is_none();
                        let is_utc = app.config.display_timezone.as_deref() == Some("UTC");
                        let is_custom = !is_local && !is_utc;
                        let mode_label = if is_local { "Time: MSK" } else if is_utc { "Time: UTC" } else { "Time: Custom" };
                        egui::ComboBox::from_id_salt("tz_mode")
                            .selected_text(egui::RichText::new(mode_label).color(top_bar_text))
                            .width(110.0)
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(is_local, "MSK").clicked() {
                                    app.config.display_timezone = None;
                                    ui.close_menu();
                                }
                                if ui.selectable_label(is_utc, "UTC").clicked() {
                                    app.config.display_timezone = Some("UTC".to_string());
                                    ui.close_menu();
                                }
                                if ui.selectable_label(is_custom, "Custom").clicked() {
                                    app.config.display_timezone.get_or_insert_with(|| "Europe/Moscow".to_string());
                                    ui.close_menu();
                                }
                            });
                        ui.visuals_mut().widgets.inactive = tz_prev_inactive;
                        ui.visuals_mut().widgets.hovered = tz_prev_hovered;
                        ui.visuals_mut().widgets.active = tz_prev_active;
                        ui.visuals_mut().widgets.open = tz_prev_open;
                        ui.style_mut().spacing.interact_size = interact_size_prev;
                        if is_custom {
                            let mut custom_tz = app.config.display_timezone.clone().unwrap_or_else(|| "Europe/Moscow".to_string());
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut custom_tz)
                                    .hint_text("e.g. Europe/Moscow")
                                    .desired_width(140.0),
                            );
                            if resp.changed() || resp.lost_focus() {
                                app.config.display_timezone = Some(custom_tz.clone());
                            }
                            if !custom_tz.trim().is_empty() && !is_valid_timezone_name(&custom_tz) {
                                ui.colored_label(egui::Color32::from_rgb(255, 100, 80), "Unknown timezone");
                            }
                        }
                        let r = ui.checkbox(&mut app.config.system_notifications_enabled, "Системные уведомления");
                        if r.changed() {
                            let _ = save_config(&app.config);
                        }
                        let r = ui.checkbox(&mut app.config.ops_alerts_enabled, "Операционные алёрты Radar");
                        if r.changed() {
                            let _ = save_config(&app.config);
                        }
                        ui.separator();

                        if icon_button(ui, HEART_PULSE, "Health").clicked() {
                            let client = app.backend_client.clone();
                            let status_handle = app.status.clone();
                            let ctx = ctx.clone();

                            app.runtime.spawn(async move {
                                match client.health_check().await {
                                    Ok(true) => *status_handle.write().await = "[OK] Backend online".to_string(),
                                    _ => *status_handle.write().await = "[ERR] Backend offline".to_string(),
                                }
                                ctx.request_repaint();
                            });
                        }

                        ui.separator();

                        if app.current_screen == AppScreen::Explorer {
                            if icon_button(ui, LIST, if app.show_ticker_panel { "Hide Tickers" } else { "Tickers" }).clicked() {
                                app.show_ticker_panel = !app.show_ticker_panel;
                            }
                            if icon_button(
                                ui,
                                TABLE,
                                if app.show_orderbook_depth_panel {
                                    "Hide orderbook depth"
                                } else {
                                    "Show orderbook depth"
                                },
                            )
                            .clicked()
                            {
                                app.show_orderbook_depth_panel = !app.show_orderbook_depth_panel;
                            }
                            if icon_button(
                                ui,
                                TAPE,
                                if app.show_trades_panel {
                                    "Hide trade tape"
                                } else {
                                    "Show trade tape"
                                },
                            )
                            .clicked()
                            {
                                app.show_trades_panel = !app.show_trades_panel;
                            }
                            if icon_button(
                                ui,
                                CHART_LINE,
                                if app.show_correlation_peers_panel {
                                    "Скрыть панель пиров по корреляции"
                                } else {
                                    "Показать панель пиров по корреляции"
                                },
                            )
                            .clicked()
                            {
                                app.show_correlation_peers_panel =
                                    !app.show_correlation_peers_panel;
                            }
                        }
                    });
                });
            });
    });
}
