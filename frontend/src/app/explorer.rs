//! Explorer screen: ticker panel, timeline, candles, orderbook.

use super::corr_peers_panel;
use super::{messages, AppMessage};
use crate::animation::AnimationState;
use crate::models::{parse_data_as_market_points, Candle};
use crate::time_display::display_timezone_from_config;
use crate::ui::viewport_screenshot;
use crate::ui::{
    icon_button, trades_tape_panel, CandleChart, TickerPanelAction, CAMERA, FILE_CODE, PLAY,
};
use eframe::egui;
use std::cell::Cell;

/// Draw the Explorer screen: left ticker panel, central orderbook + chart + timeline.
pub fn show(app: &mut super::MarketDataExplorer, ctx: &egui::Context) {
    if app.explorer_replay_editor_open {
        egui::Window::new("Lua — реплей Explorer")
            .open(&mut app.explorer_replay_editor_open)
            .default_size(egui::vec2(520.0, 420.0))
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("Скрипт хранится в памяти до перезапуска приложения.")
                        .small()
                        .weak(),
                );
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut app.explorer_replay_lua)
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .desired_rows(22),
                    );
                });
            });
    }

    if app.explorer_replay_result_open {
        egui::Window::new("Результат реплея")
            .open(&mut app.explorer_replay_result_open)
            .default_size(egui::vec2(580.0, 440.0))
            .collapsible(false)
            .show(ctx, |ui| {
                if let Some(ref err) = app.replay_error {
                    ui.colored_label(
                        egui::Color32::from_rgb(240, 100, 100),
                        format!("Ошибка: {}", err),
                    );
                } else {
                    let ok = app.replay_last_success;
                    let (status, color) = if ok {
                        (
                            "Реплей завершён успешно",
                            egui::Color32::from_rgb(120, 200, 140),
                        )
                    } else {
                        (
                            "Реплей завершён (success=false; см. отчёт ниже)",
                            egui::Color32::from_rgb(240, 180, 100),
                        )
                    };
                    ui.colored_label(color, status);
                    ui.label(format!(
                        "Сегментов позиций на графике: {}",
                        app.replay_position_segments.len()
                    ));
                    if let Some(ref out) = app.replay_stdout {
                        if !out.trim().is_empty() {
                            ui.add_space(8.0);
                            ui.label(egui::RichText::new("Текстовый отчёт").strong());
                            ui.add_space(4.0);
                            egui::ScrollArea::vertical()
                                .max_height(340.0)
                                .id_salt("explorer_replay_report")
                                .show(ui, |ui| {
                                    ui.monospace(out);
                                });
                        } else {
                            ui.label(egui::RichText::new("(Пустой stdout)").weak().italics());
                        }
                    }
                }
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new("Закрыть — крестик на заголовке окна.")
                        .small()
                        .weak(),
                );
            });
    }

    // Left Ticker Panel — only on Explorer
    if app.show_ticker_panel {
        egui::SidePanel::left("ticker_panel")
                .exact_width(280.0)
                .resizable(false)
                .show(ctx, |ui| {
                // Use try_read to avoid block_on in UI thread
                let available = app.available_tickers.try_read()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                let ticker_metadata = app.ticker_metadata.try_read()
                    .map(|g| g.clone())
                    .unwrap_or_default();

                let action = app.ticker_panel.show(ui, &available, &ticker_metadata);
                
                match action {
                    TickerPanelAction::LoadData => {
                        let tickers = app.ticker_panel.selected_tickers().to_vec();
                        if !tickers.is_empty() {
                            app.ticker_panel.set_loaded_tickers(tickers.clone());
                            let client = app.backend_client.clone();
                            let status_handle = app.status.clone();
                            let coverage_dates = app.coverage_dates.clone();
                            let ctx = ctx.clone();
                            let tx = app.message_tx.clone();
                            let first = tickers[0].clone();
                            let init_interval_secs = app.candle_interval_secs;
                            let runtime = app.runtime.clone();
                            let runtime_inner = runtime.clone();

                            runtime.spawn(async move {
                                *status_handle.write().await = format!("Loading {} tickers (overview+viewport)...", tickers.len());
                                ctx.request_repaint();

                                // First ticker: overview then viewport window (no 100k query)
                                eprintln!("[LoadData] requesting overview+window for ticker={} (partial load)", first);
                                match client.get_overview(&first, "overview1000x").await {
                                    Ok(overview) => {
                                        let points = parse_data_as_market_points(&overview.data);
                                        eprintln!("[LoadData] overview received: overview_points={} total_raw_points={}", points.len(), overview.total_raw_points);
                                        // Derive candle anchor from overview's last point — guaranteed to have data.
                                        let anchor_ms_from_overview = points.last()
                                            .and_then(|p| p.time.as_deref())
                                            .and_then(crate::time_display::parse_utc)
                                            .map(|dt| dt.timestamp_millis());
                                        let _ = tx.send(AppMessage::OverviewLoaded(
                                            first.clone(),
                                            points,
                                            overview.total_raw_points,
                                        ));
                                        if let Ok(cov) = client.get_coverage().await {
                                            *coverage_dates.write().await = Some(cov.dates);
                                        }
                                        let window_size = 10_000_usize;
                                        match client.get_window_auto(&first, 0, window_size, None).await {
                                            Ok((window_points, ws, we)) => {
                                                eprintln!("[LoadData] window received: viewport_points={} range=[{}, {})", window_points.len(), ws, we);
                                                let _ = tx.send(AppMessage::ViewportLoaded(
                                                    first.clone(),
                                                    window_points,
                                                    ws,
                                                    we,
                                                    None,
                                                ));
                                            }
                                            Err(e) => {
                                                eprintln!("[LoadData] get_window failed: {}", e);
                                            }
                                        }
                                        // Anchor from overview last point; fall back to Utc::now() only if missing.
                                        let anchor_ms = anchor_ms_from_overview
                                            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
                                        let runtime2 = runtime_inner.clone();
                                        runtime2.spawn(async move {
                                            match client.get_candles_bin(&first, init_interval_secs, anchor_ms, 100, 0).await {
                                                Ok(resp) => {
                                                    let candles = resp.candles.iter()
                                                        .map(crate::models::candle_from_candle_row)
                                                        .collect();
                                                    let _ = tx.send(AppMessage::ServerCandlesLoaded {
                                                        ticker: first,
                                                        candles,
                                                        interval_secs: init_interval_secs,
                                                        anchor_ms,
                                                        gen: 0,
                                                    });
                                                }
                                                Err(e) => {
                                                    eprintln!("[InitCandles] server candles failed: {}", e);
                                                }
                                            }
                                        });
                                    }
                                    Err(e) => {
                                        *status_handle.write().await = format!("❌ {}: {}", first, e);
                                    }
                                }
                                *status_handle.write().await = format!("✅ Loaded {} tickers", tickers.len());
                                ctx.request_repaint();
                            });
                        }
                    }
                    TickerPanelAction::ClearData => {
                        app.clear_corr_peers_session();
                        app.clear_metrics_baseline_session();
                        app.timeline_state = None;
                        app.viewport_request_pending = false;
                        app.preload_request_pending = false;
                        app.candle_ctrl = None;
                        app.candle_ctrl_lod = None;
                        if let Some(h) = app.instrument_snapshot_task.take() {
                            h.abort();
                        }
                        app.instrument_snapshot_applies_to = None;
                        app.instrument_snapshot_row = None;
                        app.instrument_snapshot_inflight_for = None;
                        messages::reset_timeline_ui_log_mode();
                        let data_map = app.ticker_data.clone();
                        app.runtime.spawn(async move {
                            data_map.write().await.clear();
                        });
                    }
                    TickerPanelAction::SwitchTicker(_ticker) => {
                        app.clear_corr_peers_session();
                        app.clear_metrics_baseline_session();
                        app.stop_live_feed();
                        app.depth_orderbook_cache = None;
                        app.orderbook_animation = None;
                        app.metrics_cache.shadow_tracker.reset();
                        app.candle_ctrl = None;
                        app.candle_ctrl_lod = None;
                        app.ruler_state = None;
                        if let Some(h) = app.instrument_snapshot_task.take() {
                            h.abort();
                        }
                        app.instrument_snapshot_applies_to = None;
                        app.instrument_snapshot_row = None;
                        app.instrument_snapshot_inflight_for = None;
                    }
                    TickerPanelAction::None => {}
                }
            });
    }

    // Get active ticker data (or virtual timeline viewport)
    let (data, active_ticker) = app.runtime.block_on(async {
        let active = app.ticker_panel.active_ticker.clone();
        if let Some(ticker) = &active {
            if let Some(ref ts) = app.timeline_state {
                if ts.ticker == *ticker {
                    return (ts.viewport_data.clone(), active);
                }
            }
            let data_map = app.ticker_data.read().await;
            let data = data_map.get(ticker).cloned().unwrap_or_default();
            (data, active)
        } else {
            (Vec::new(), None)
        }
    });

    // Снимок инструмента (lot_size для ленты) — GET /api/market-data/instruments/:ticker
    if let Some(t) = active_ticker.as_deref() {
        let up_to_date = app.instrument_snapshot_applies_to.as_deref() == Some(t);
        if !up_to_date {
            let fetch_in_progress_for_t = app.instrument_snapshot_task.is_some()
                && app.instrument_snapshot_inflight_for.as_deref() == Some(t);
            if !fetch_in_progress_for_t {
                if let Some(h) = app.instrument_snapshot_task.take() {
                    h.abort();
                }
                app.instrument_snapshot_inflight_for = None;
                app.instrument_snapshot_gen = app.instrument_snapshot_gen.saturating_add(1);
                let gen = app.instrument_snapshot_gen;
                app.instrument_snapshot_inflight_for = Some(t.to_string());
                let client = app.backend_client.clone();
                let tx = app.message_tx.clone();
                let ticker = t.to_string();
                app.instrument_snapshot_task = Some(app.runtime.spawn(async move {
                    let row = client.get_instrument_snapshot(&ticker).await.ok().flatten();
                    let _ = tx.send(AppMessage::InstrumentSnapshotReady { gen, ticker, row });
                }));
                ctx.request_repaint();
            }
        }
    } else {
        if let Some(h) = app.instrument_snapshot_task.take() {
            h.abort();
        }
        app.instrument_snapshot_applies_to = None;
        app.instrument_snapshot_row = None;
        app.instrument_snapshot_inflight_for = None;
    }

    // Explorer: when user switched to another loaded ticker, load its overview+viewport on demand (no 100k query)
    let loaded = app.ticker_panel.selected_tickers().to_vec();
    if let Some(ref active) = active_ticker {
        let need_load = match &app.timeline_state {
            None => loaded.contains(active),
            Some(ts) => ts.ticker != *active && loaded.contains(active),
        };
        if need_load && app.loading_ticker_for_timeline.as_deref() != Some(active.as_str()) {
            app.loading_ticker_for_timeline = Some(active.clone());
            let client = app.backend_client.clone();
            let tx = app.message_tx.clone();
            let ticker = active.clone();
            let status_handle = app.status.clone();
            let ctx_clone = ctx.clone();
            let switch_interval_secs = app.candle_interval_secs;
            app.runtime.spawn(async move {
                    *status_handle.write().await = format!("Loading {}...", ticker);
                    ctx_clone.request_repaint();
                    if let Ok(overview) = client.get_overview(&ticker, "overview1000x").await {
                        let points = parse_data_as_market_points(&overview.data);
                        eprintln!("[LoadData] overview (switch ticker) received: ticker={} overview_points={} total_raw_points={}", ticker, points.len(), overview.total_raw_points);
                        // Derive candle anchor from overview's last point — guaranteed to have data.
                        let anchor_ms = points.last()
                            .and_then(|p| p.time.as_deref())
                            .and_then(crate::time_display::parse_utc)
                            .map(|dt| dt.timestamp_millis())
                            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
                        let _ = tx.send(AppMessage::OverviewLoaded(
                            ticker.clone(),
                            points,
                            overview.total_raw_points,
                        ));
                        let window_size = 10_000_usize;
                        if let Ok((wp, ws, we)) = client.get_window_auto(&ticker, 0, window_size, None).await {
                            eprintln!("[LoadData] window (switch ticker) received: ticker={} viewport_points={} range=[{}, {})", ticker, wp.len(), ws, we);
                            let _ = tx.send(AppMessage::ViewportLoaded(
                                ticker.clone(),
                                wp,
                                ws,
                                we,
                                None,
                            ));
                        } else {
                            let _ = tx.send(AppMessage::ViewportLoadFailed(ticker.clone()));
                        }
                        // gen=0: ServerCandlesLoaded is processed after OverviewLoaded creates ts with gen=0.
                        let gen = 0;
                        match client.get_candles_bin(&ticker, switch_interval_secs, anchor_ms, 100, 0).await {
                            Ok(resp) => {
                                let candles = resp.candles.iter()
                                    .map(crate::models::candle_from_candle_row)
                                    .collect();
                                let _ = tx.send(AppMessage::ServerCandlesLoaded {
                                    ticker,
                                    candles,
                                    interval_secs: switch_interval_secs,
                                    anchor_ms,
                                    gen,
                                });
                            }
                            Err(e) => {
                                eprintln!("[InitCandles] switch ticker candles failed: {}", e);
                            }
                        }
                    } else {
                        let _ = tx.send(AppMessage::ViewportLoadFailed(ticker));
                    }
                });
        }
    }

    let total_points = if let Some(ref ts) = app.timeline_state {
        if active_ticker.as_deref() == Some(ts.ticker.as_str()) {
            ts.total_raw_points
        } else {
            data.len()
        }
    } else {
        data.len()
    };
    app.timeline.set_total_points(total_points);

    let mut in_next_ctrl_anchor: Option<i64> = None;
    if let Some(ref mut ts) = app.timeline_state {
        if active_ticker.as_deref() == Some(ts.ticker.as_str()) {
            let raw_idx = app
                .timeline
                .current_index()
                .min(ts.total_raw_points.saturating_sub(1));
            const PRELOAD_MARGIN: usize = 1000;

            let in_next = ts.next_viewport_end_index > 0
                && raw_idx >= ts.next_viewport_start_index
                && raw_idx < ts.next_viewport_end_index;
            if in_next {
                let anchor_ms = ts.current_anchor_ms();
                in_next_ctrl_anchor = Some(anchor_ms); // will call ctrl.load() after ts borrow ends
                let points = std::mem::take(&mut ts.next_viewport_data);
                let (start_index, end_index) =
                    (ts.next_viewport_start_index, ts.next_viewport_end_index);
                ts.viewport_data = points.clone();
                ts.viewport_start_index = start_index;
                ts.viewport_end_index = end_index;
                ts.next_viewport_start_index = 0;
                ts.next_viewport_end_index = 0;
                ts.current_index_global = raw_idx;
                app.timeline.set_current_index(raw_idx);
                let ticker = ts.ticker.clone();
                let tx = app.message_tx.clone();
                let interval_secs = app.candle_interval_secs;
                app.runtime.spawn(async move {
                    let candles = tokio::task::spawn_blocking(move || {
                        Candle::from_market_data_points(&points, interval_secs as i64)
                    })
                    .await
                    .unwrap_or_default();
                    let _ = tx.send(AppMessage::ViewportCandlesReady(
                        ticker,
                        candles,
                        start_index,
                        end_index,
                    ));
                });
            } else {
                ts.current_index_global = raw_idx;
                let need_viewport = !ts.is_index_in_viewport(raw_idx);
                if need_viewport && !ts.viewport_loading && !app.viewport_request_pending {
                    app.viewport_request_pending = true;
                    ts.viewport_loading = true;
                    let center = raw_idx;
                    let total = ts.total_raw_points;
                    let ticker = ts.ticker.clone();
                    let client = app.backend_client.clone();
                    let tx = app.message_tx.clone();
                    const VOLATILITY_THRESHOLD: f64 = 0.5;
                    let vol = ts.volatility_at_raw_index(raw_idx);
                    let window_half = if vol > VOLATILITY_THRESHOLD {
                        7500_usize
                    } else {
                        5000_usize
                    };
                    let start = center.saturating_sub(window_half);
                    let end = (center + window_half).min(total);
                    let anchor = ts.anchor_time_for_start(start);
                    eprintln!("[Viewport] scheduling load for {} around index {} (window [{}, {}), vol={:.4})", ticker, center, start, end, vol);
                    app.runtime.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        match client
                            .get_window_auto(&ticker, start, end, anchor.as_deref())
                            .await
                        {
                            Ok((points, rs, re)) => {
                                let _ = tx
                                    .send(AppMessage::ViewportLoaded(ticker, points, rs, re, None));
                            }
                            Err(e) => {
                                eprintln!("[Viewport] load failed: {}", e);
                                let _ = tx.send(AppMessage::ViewportLoadFailed(ticker));
                            }
                        }
                    });
                }
            }

            let is_playing = app.timeline.is_playing();
            if is_playing
                && ts.viewport_end_index > 0
                && ts.current_index_global >= ts.viewport_end_index.saturating_sub(PRELOAD_MARGIN)
                && ts.next_viewport_end_index == 0
                && !ts.preload_loading
                && !app.preload_request_pending
            {
                app.preload_request_pending = true;
                ts.preload_loading = true;
                let center = ts.viewport_end_index;
                let total = ts.total_raw_points;
                let ticker = ts.ticker.clone();
                let client = app.backend_client.clone();
                let tx = app.message_tx.clone();
                let window_half = 5000_usize;
                let start = center.saturating_sub(window_half);
                let end = (center + window_half).min(total);
                let anchor = ts.anchor_time_for_start(start);
                eprintln!(
                    "[Viewport] preload next window for {} around index {} (window [{}, {}))",
                    ticker, center, start, end
                );
                app.runtime.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    match client
                        .get_window_auto(&ticker, start, end, anchor.as_deref())
                        .await
                    {
                        Ok((points, rs, re)) => {
                            let _ =
                                tx.send(AppMessage::ViewportPreloadLoaded(ticker, points, rs, re));
                        }
                        Err(e) => {
                            eprintln!("[Viewport] preload failed: {}", e);
                            let _ = tx.send(AppMessage::ViewportLoadFailed(ticker));
                        }
                    }
                });
            }
        }
    }

    let timeline_idx = app.timeline.current_index();

    let current_point = if let Some(ref ts) = app.timeline_state {
        if active_ticker.as_deref() == Some(ts.ticker.as_str()) {
            ts.current_point().cloned()
        } else {
            data.get(timeline_idx).cloned()
        }
    } else {
        data.get(timeline_idx).cloned()
    };

    // Inspect mode: display_point follows the last visible candle on the chart.
    // Priority: inspect_candle_snapshot (direct depth_snapshot from the chart, 1-frame lag)
    // falls back to viewport data lookup by time index.
    let inspect_display_idx = app
        .inspect_data_index
        .unwrap_or(timeline_idx)
        .min(data.len().saturating_sub(1));
    // Clone snapshot to release the borrow on `app` before the UI closure.
    let inspect_snapshot_local: Option<crate::models::MarketDataPoint> = app
        .inspect_candle_snapshot
        .clone()
        .or_else(|| data.get(inspect_display_idx).cloned());
    let inspect_display_point: Option<&crate::models::MarketDataPoint> =
        inspect_snapshot_local.as_ref();
    let live_overlay_clone = if app.live_mode {
        app.live_overlay.clone()
    } else {
        None
    };

    // Pre-calculate sanitized/normalized orderbook for both components (chart & panel).
    // Priority: embedded L2 on inspect point → viewport row at candle time → GET /candles/l2 cache.
    let inspect_time_str = inspect_display_point.and_then(|p| p.time.as_deref());
    let raw_ob_by_time = inspect_time_str
        .and_then(|t| super::MarketDataExplorer::find_data_index_for_time(&data, t))
        .and_then(|idx| data.get(idx))
        .and_then(|p| p.orderbook.as_ref());
    let raw_ob_by_index = app
        .inspect_data_index
        .and_then(|idx| data.get(idx))
        .and_then(|p| p.orderbook.as_ref());
    let raw_inspect_ob = raw_ob_by_time.or(raw_ob_by_index);
    let inspected_ob: Option<crate::models::OrderBookLevels> = inspect_display_point
        .and_then(|p| p.orderbook.as_ref())
        .or(raw_inspect_ob)
        .filter(|ob| !ob.bids.is_empty() || !ob.asks.is_empty())
        .map(|ob| {
            let mut ob = ob.clone();
            crate::models::sanitize_orderbook(&mut ob);
            crate::models::normalize_orderbook(ob)
        });

    // Ensure we always have some orderbook data for the panel
    let panel_point = inspect_snapshot_local
        .as_ref()
        .or(live_overlay_clone.as_ref())
        .or(current_point.as_ref());

    let chart_tape_busy_prev = app.chart_tape_viewport_busy;

    // Trade tape: same temporal anchor as orderbook — one candle bucket at the chart’s right edge
    // (`inspect_candle_snapshot` / center), including drill-down (not the whole drill range).
    let tape_interval_secs = app
        .candle_ctrl_lod
        .as_ref()
        .filter(|lod| active_ticker.as_deref() == Some(lod.ticker()))
        .map(|c| c.active_tf())
        .unwrap_or(app.candle_interval_secs);

    let mut tape_window_bounds: Option<(i64, i64)> = None;
    let mut tape_caption: &str = "Сделки по окну viewport (таймлайн).";

    if let Some(lod) = app.candle_ctrl_lod.as_ref() {
        if active_ticker.as_deref() == Some(lod.ticker()) {
            // Right-edge candle time (prev. frame), same as header/strip — NOT center (pan would thrash keys).
            let tape_time_str = app
                .tape_anchor_candle_time
                .as_deref()
                .or_else(|| {
                    app.inspect_candle_snapshot
                        .as_ref()
                        .and_then(|p| p.time.as_deref())
                })
                .or_else(|| {
                    inspect_snapshot_local
                        .as_ref()
                        .and_then(|p| p.time.as_deref())
                });
            if let Some(ms) = tape_time_str
                .and_then(|s| crate::time_display::parse_utc(s))
                .map(|dt| dt.timestamp_millis())
            {
                if let Some(bounds) =
                    crate::tape_window::tape_bucket_bounds_ms(ms, tape_interval_secs)
                {
                    tape_window_bounds = Some(bounds);
                    tape_caption = "Сделки за текущий бакет свечи (как стакан).";
                }
            }
        }
    }

    if tape_window_bounds.is_none() && !data.is_empty() {
        tape_window_bounds = crate::tape_window::tape_fetch_bounds_ms(
            &data,
            inspect_display_idx,
            tape_interval_secs,
        );
        if tape_window_bounds.is_some() {
            tape_caption = "Сделки по окну viewport (таймлайн).";
        }
    }

    let micro_panels =
        crate::tape_window::explorer_microstructure_panels_visible(tape_interval_secs);
    if !micro_panels {
        if let Some(h) = app.tape_fetch_task.take() {
            h.abort();
        }
        if app.tape_desired_key.is_some() || app.tape_loading || !app.tape_trades.is_empty() {
            app.tape_desired_key = None;
            app.tape_loading = false;
            app.tape_trades.clear();
            app.tape_error = None;
            app.tape_selected_time_ms = None;
            app.tape_highlight_price = None;
            app.tape_hover_price = None;
        }
        app.tape_quiet_key = None;
        app.tape_quiet_since = None;
    }
    let show_ob_panel = app.show_orderbook_depth_panel;
    let show_tape_panel = app.show_trades_panel && micro_panels;
    if !show_tape_panel {
        app.tape_hover_price = None;
    }

    if chart_tape_busy_prev {
        if let Some(h) = app.tape_fetch_task.take() {
            h.abort();
        }
        app.tape_quiet_key = None;
        app.tape_quiet_since = None;
        app.tape_desired_key = None;
        app.tape_loading = false;
    }

    if let Some(ref point) = current_point {
        app.metrics_cache
            .update(timeline_idx, point, active_ticker.as_deref());
    }

    const TAPE_FETCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);

    if show_tape_panel && !chart_tape_busy_prev {
        if let Some(ticker) = active_ticker.as_deref() {
            if let Some((from_ms, to_ms)) = tape_window_bounds {
                let key = (ticker.to_string(), from_ms, to_ms);
                if app.tape_desired_key.as_ref() != Some(&key) {
                    let now = std::time::Instant::now();
                    if app.tape_quiet_key.as_ref() != Some(&key) {
                        app.tape_quiet_key = Some(key.clone());
                        app.tape_quiet_since = Some(now);
                    }
                    let quiet_ok = app
                        .tape_quiet_since
                        .is_some_and(|t| now.duration_since(t) >= TAPE_FETCH_DEBOUNCE);
                    if quiet_ok {
                        if let Some(h) = app.tape_fetch_task.take() {
                            h.abort();
                        }
                        app.tape_desired_key = Some(key.clone());
                        app.tape_fetch_gen = app.tape_fetch_gen.saturating_add(1);
                        let gen = app.tape_fetch_gen;
                        app.tape_trades.clear();
                        app.tape_error = None;
                        app.tape_selected_time_ms = None;
                        app.tape_highlight_price = None;
                        app.tape_hover_price = None;
                        app.tape_loading = true;
                        let client = app.backend_client.clone();
                        let tx = app.message_tx.clone();
                        let t = ticker.to_string();
                        let handle = app.runtime.spawn(async move {
                            let lim = crate::tape_window::tape_fetch_limit_for_range_ms(
                                to_ms.saturating_sub(from_ms),
                            );
                            let res = client.get_trades(&t, from_ms, to_ms, lim).await;
                            match res {
                                Ok(r) => {
                                    let _ = tx.send(AppMessage::TapeTradesReady {
                                        gen,
                                        trades: r.trades,
                                        source_available: r.source_available,
                                        error: r.error,
                                    });
                                }
                                Err(e) => {
                                    let _ = tx.send(AppMessage::TapeTradesReady {
                                        gen,
                                        trades: vec![],
                                        source_available: false,
                                        error: Some(e.to_string()),
                                    });
                                }
                            }
                        });
                        app.tape_fetch_task = Some(handle);
                        ctx.request_repaint();
                    } else {
                        ctx.request_repaint();
                    }
                }
            } else {
                app.tape_quiet_key = None;
                app.tape_quiet_since = None;
            }
        }
    }

    const METRICS_BASELINE_DAYS: u32 = 30;
    if let Some(ticker) = active_ticker.as_deref() {
        if let Some((from_ms, _to_ms)) = tape_window_bounds {
            let key = (ticker.to_string(), from_ms, tape_interval_secs);
            let matches_resp = app.metrics_baseline.as_ref().is_some_and(|b| {
                b.ticker == key.0 && b.bucket_start_ms == key.1 && b.interval_secs == key.2
            });
            let inflight_ok = app.metrics_baseline_inflight.as_ref() == Some(&key);
            if !matches_resp && !inflight_ok {
                if let Some(h) = app.metrics_baseline_task.take() {
                    h.abort();
                }
                app.metrics_baseline_gen = app.metrics_baseline_gen.saturating_add(1);
                let gen = app.metrics_baseline_gen;
                app.metrics_baseline_inflight = Some(key.clone());
                let client = app.backend_client.clone();
                let tx = app.message_tx.clone();
                let (t, bms, iv) = key.clone();
                app.metrics_baseline_task = Some(app.runtime.spawn(async move {
                    let result = client
                        .get_metrics_baseline(&t, bms, iv, METRICS_BASELINE_DAYS)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AppMessage::MetricsBaselineReady { gen, result });
                }));
                ctx.request_repaint();
            }
        } else if app.metrics_baseline.is_some() || app.metrics_baseline_inflight.is_some() {
            app.clear_metrics_baseline_session();
        }
    } else if app.metrics_baseline.is_some() || app.metrics_baseline_inflight.is_some() {
        app.clear_metrics_baseline_session();
    }

    let orderbook_point = if app.live_mode {
        live_overlay_clone.as_ref().or(current_point.as_ref())
    } else {
        current_point.as_ref()
    };

    if app.orderbook_animation.is_none() {
        if let Some(ref point) = orderbook_point {
            if let Some(ref ob) = point.orderbook {
                let mut normalized = ob.clone();
                normalized.sanitize();
                let normalized = normalized.normalize();
                let normalized_rc = std::rc::Rc::new(normalized);
                app.last_known_orderbook = Some(std::rc::Rc::clone(&normalized_rc));
                app.orderbook_animation = Some(AnimationState::new(normalized_rc));
                app.prev_timeline_idx = timeline_idx;
            }
        }
    }

    let _prev_timeline_idx = app.prev_timeline_idx;
    app.prev_timeline_idx = timeline_idx;

    if let Some(ref point) = orderbook_point {
        if let Some(ref ob) = point.orderbook {
            let mut clean = ob.clone();
            clean.sanitize();
            let clean = clean.normalize();
            let clean_rc = std::rc::Rc::new(clean);

            let is_different = app
                .orderbook_animation
                .as_ref()
                .map(|anim| anim.target() != clean_rc.as_ref())
                .unwrap_or(true);

            if is_different {
                app.last_known_orderbook = Some(std::rc::Rc::clone(&clean_rc));
                if let Some(ref mut anim) = app.orderbook_animation {
                    anim.start(clean_rc);
                } else {
                    app.orderbook_animation = Some(AnimationState::new(clean_rc));
                }
            }
        }
    }

    // When the chart supplies L2 on the inspected candle, drive the butterfly animation from it
    // (timeline point may lag or lack book in virtual mode).
    if !app.live_mode {
        if let Some(ref ob) = inspected_ob {
            let mut clean = ob.clone();
            clean.sanitize();
            let clean = clean.normalize();
            let clean_rc = std::rc::Rc::new(clean);
            let is_different = app
                .orderbook_animation
                .as_ref()
                .map(|anim| anim.target() != clean_rc.as_ref())
                .unwrap_or(true);
            if is_different {
                app.last_known_orderbook = Some(std::rc::Rc::clone(&clean_rc));
                if let Some(ref mut anim) = app.orderbook_animation {
                    anim.start(clean_rc);
                } else {
                    app.orderbook_animation = Some(AnimationState::new(clean_rc));
                }
            }
        }
    }

    // Apply ctrl.load() triggered from in_next viewport swap (needs ts borrow released first).
    if let Some(anchor) = in_next_ctrl_anchor {
        if let Some(ctrl) = app.candle_ctrl.as_mut() {
            ctrl.load(anchor);
        }
        if let Some(ticker) = active_ticker.as_deref() {
            let interval = app.candle_interval_secs;
            let ctrl_lod = app.ensure_candle_ctrl_lod(ticker, interval);
            ctrl_lod.update_viewport(anchor, 100);
        }
    }

    egui::CentralPanel::default().show(ctx, |ui| {
                if let Some(ref msg) = app.viewport_screenshot_toast_message {
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(msg)
                                .color(egui::Color32::from_rgb(120, 200, 145))
                                .size(12.0),
                        );
                    });
                    ui.add_space(2.0);
                }
                // Explorer: orderbook + chart + timeline only (no splitter)
                let virtual_mode_empty = active_ticker.is_some()
                    && data.is_empty()
                    && app.timeline_state.as_ref().map(|ts| ts.ticker == active_ticker.as_deref().unwrap_or_default()).unwrap_or(false);
                if data.is_empty() && !virtual_mode_empty {
                    app.chart_tape_viewport_busy = false;
                    ui.centered_and_justified(|ui| {
                        ui.label("No data loaded");
                    });
                    return;
                }
                {
                    let mode = if data.is_empty() && !virtual_mode_empty { 0 }
                        else if virtual_mode_empty { 1 }
                        else { 2 };
                    if unsafe { messages::TIMELINE_UI_LOG_MODE != mode } {
                        unsafe { messages::TIMELINE_UI_LOG_MODE = mode; }
                        let msg = match mode {
                            0 => "UI: no data loaded".to_string(),
                            1 => "UI: virtual timeline — move timeline to load detail".to_string(),
                            2 => format!("UI: showing viewport ({} points)", data.len()),
                            _ => unreachable!(),
                        };
                        eprintln!("[Timeline] {}", msg);
                    }
                }

                if crate::config::LIVE_FEED_UI_ENABLED {
                    ui.horizontal(|ui| {
                        let mut live = app.live_mode;
                        if ui.checkbox(&mut live, "Live (WebSocket)").changed() {
                            if live {
                                if let Some(t) = active_ticker.clone() {
                                    app.start_live_feed(t, ctx);
                                }
                            } else {
                                app.stop_live_feed();
                            }
                        }
                        if app.live_mode && app.live_overlay.is_none() {
                            ui.label(
                                egui::RichText::new(
                                    "нет событий для этого тикера (проверьте watchlist радара; стакан только по снимкам L2)",
                                )
                                .weak()
                                .size(11.0),
                            );
                        }
                    });
                }

                let panel_height = ui.available_height();
                ui.horizontal(|ui| {
                    let total_width = ui.available_width();
                    if show_ob_panel {
                        let orderbook_width = (total_width * 0.16)
                            .max(160.0)
                            .min(total_width * 0.26);
                        ui.allocate_ui_with_layout(
                            egui::vec2(orderbook_width, panel_height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_max_width(orderbook_width);
                                let display_mode =
                                    display_timezone_from_config(app.config.display_timezone.as_deref());
                                let orderbook_snapshot_time = inspect_snapshot_local
                                    .as_ref()
                                    .and_then(|p| p.time.as_deref())
                                    .or_else(|| panel_point.and_then(|p| p.time.as_deref()));
                                let ob_shot = std::cell::Cell::new(false);
                                let ob_scope = ui.scope(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            app.orderbook_depth_panel.render_title(
                                                ui,
                                                orderbook_snapshot_time,
                                                &display_mode,
                                            );
                                        });
                                        if icon_button(ui, CAMERA, "Стакан глубины — в буфер обмена").clicked() {
                                            ob_shot.set(true);
                                        }
                                    });
                                    let tape_price_for_ob = app
                                        .tape_hover_price
                                        .or(app.tape_highlight_price);
                                    app.orderbook_depth_panel.show_body(
                                        ui,
                                        panel_point,
                                        &app.metrics_cache,
                                        app.orderbook_animation.as_ref(),
                                        inspected_ob.as_ref(),
                                        &display_mode,
                                        tape_price_for_ob,
                                    );
                                });
                                if ob_shot.get() {
                                    app.queue_viewport_screenshot(ctx, ob_scope.response.rect);
                                }
                            },
                        );
                    }
                    if show_tape_panel {
                        if let Some((tf, tt)) = tape_window_bounds {
                            // Узкая колонка под моноширинные строки ленты (без пустоты справа от B/S).
                            let tape_w = (total_width * 0.20)
                                .max(248.0)
                                .min(336.0);
                            let tape_shot = Cell::new(false);
                            let tape_ticker = active_ticker.as_deref().unwrap_or("");
                            let tape_mid = panel_point.and_then(|p| p.mid_price);
                            let tape_time = panel_point.and_then(|p| p.time.as_deref());
                            let tape_lot = app.effective_lot_size_for_ticker(tape_ticker);
                            let tape_registry = app.instrument_snapshot_applies_to.as_deref()
                                == Some(tape_ticker)
                                && app.instrument_snapshot_row.is_some();
                            let tape_scope = ui.scope(|ui| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(tape_w, panel_height),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_max_width(tape_w);
                                        let display_mode = display_timezone_from_config(
                                            app.config.display_timezone.as_deref(),
                                        );
                                        trades_tape_panel::show_trades_tape_column(
                                            ui,
                                            app,
                                            &data,
                                            tf,
                                            tt,
                                            &display_mode,
                                            tape_caption,
                                            &tape_shot,
                                            tape_ticker,
                                            tape_mid,
                                            tape_time,
                                            tape_lot,
                                            tape_registry,
                                        );
                                    },
                                );
                            });
                            if tape_shot.get() {
                                app.queue_viewport_screenshot(ctx, tape_scope.response.rect);
                            }
                        }
                    }
                    if app.show_correlation_peers_panel {
                        let peers_w = (total_width * 0.18).max(200.0).min(300.0);
                        corr_peers_panel::show_column(
                            ui,
                            app,
                            ctx,
                            peers_w,
                            panel_height,
                            active_ticker.as_deref(),
                        );
                    }
                    let chart_col_w = ui.available_width();
                    ui.allocate_ui_with_layout(
                        egui::vec2(chart_col_w, panel_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                        let display_mode = display_timezone_from_config(app.config.display_timezone.as_deref());
                        if virtual_mode_empty {
                            app.chart_tape_viewport_busy = false;
                            ui.centered_and_justified(|ui| {
                                ui.label("Move timeline to load detail for this range");
                            });
                        } else {
                        let is_playing = app.timeline.is_playing();
                        let (data_index, global_index_for_click) = if let Some(ref ts) = app.timeline_state {
                            if active_ticker.as_deref() == Some(ts.ticker.as_str()) && !data.is_empty() {
                                let local = ts.current_index_global.saturating_sub(ts.viewport_start_index);
                                let idx = local.min(data.len().saturating_sub(1));
                                (idx, Some(ts.viewport_start_index))
                            } else {
                                let idx = app.timeline.current_index().min(data.len().saturating_sub(1));
                                (idx, None)
                            }
                        } else {
                            let idx = app.timeline.current_index().min(data.len().saturating_sub(1));
                            (idx, None)
                        };
                        let current_point_time = data.get(data_index).and_then(|p| p.time.as_deref());
                        let current_idx = data_index;
                        let total_points = data.len();

                        // Poll the candle controller for this ticker+interval.
                        let ctrl_anchor_ms = app.timeline_state.as_ref()
                            .filter(|ts| active_ticker.as_deref() == Some(ts.ticker.as_str()))
                            .map(|ts| ts.current_anchor_ms())
                            .unwrap_or_else(|| chrono::Utc::now().timestamp_millis());
                        if let Some(ticker) = active_ticker.as_deref() {
                            let interval = app.candle_interval_secs;
                            let _ = ctrl_anchor_ms; // anchor used only for initial load (via ServerCandlesLoaded)
                            let ctrl = app.ensure_candle_ctrl(ticker, interval);
                            ctrl.poll();
                            // Poll LOD controller to process incoming segments before rendering
                            let ctrl_lod = app.ensure_candle_ctrl_lod(ticker, interval);
                            ctrl_lod.poll();
                        }

                        let chart_loading = app.timeline_state.as_ref().map(|ts| {
                            active_ticker.as_deref() == Some(ts.ticker.as_str())
                                && ts.viewport_loading
                        }).unwrap_or(false);

                        // Polling: refresh last 3 candles every 60 seconds via controller.
                        let should_poll = app.last_candle_poll
                            .map(|t| t.elapsed() > std::time::Duration::from_secs(60))
                            .unwrap_or(false);
                        if should_poll {
                            app.last_candle_poll = Some(std::time::Instant::now());
                            if let Some(ctrl) = app.candle_ctrl.as_ref() {
                                let anchor = ctrl.current_anchor_ms();
                                ctrl.refresh_recent(anchor, 3);
                            }
                            if let Some(ctrl) = app.candle_ctrl_lod.as_mut() {
                                let arc = ctrl.candles();
                                let anchor_lod = arc.last()
                                    .and_then(|c| crate::ui::candle_chart::parse_time_to_utc(&c.time))
                                    .map(|t| t.timestamp_millis())
                                    .unwrap_or(0);
                                ctrl.refresh_recent(anchor_lod, 3);
                            }
                        }

                        // Fetch candles from LOD controller; fall back to empty when no ticker.
                        let ctrl_candles: Vec<Candle> = app.candle_ctrl_lod.as_ref()
                            .filter(|_| active_ticker.is_some())
                            .map(|c| (*c.candles()).clone())
                            .unwrap_or_default();
                        let ctrl_forming: Option<Candle> = app.candle_ctrl_lod.as_ref()
                            .and_then(|c| c.forming_candle().cloned());
                        let ctrl_interval = app.candle_ctrl_lod.as_ref()
                            .map(|c| c.active_tf())
                            .unwrap_or(app.candle_interval_secs);

                        let (candles_for_chart, forming_for_chart): (Vec<Candle>, Option<Candle>) =
                            if is_playing {
                                if let Some(ref ts) = app.timeline_state {
                                    if active_ticker.as_deref() == Some(ts.ticker.as_str()) {
                                        if let Some(ctime) = current_point_time {
                                            if let Some(dt) = crate::time_display::parse_utc(ctime) {
                                                let current_ms = dt.timestamp_millis();
                                                match crate::app::helpers::build_forming_candle_for_playback(
                                                    &ctrl_candles,
                                                    &ts.viewport_data,
                                                    current_ms,
                                                    ctrl_interval,
                                                ) {
                                                    Some(partial) => {
                                                        let truncated = ctrl_candles
                                                            .get(..ctrl_candles.len().saturating_sub(1))
                                                            .unwrap_or(&[]);
                                                        (truncated.to_vec(), Some(partial))
                                                    }
                                                    None => (ctrl_candles, ctrl_forming),
                                                }
                                            } else {
                                                (ctrl_candles, ctrl_forming)
                                            }
                                        } else {
                                            (ctrl_candles, ctrl_forming)
                                        }
                                    } else {
                                        (Vec::new(), None)
                                    }
                                } else {
                                    (Vec::new(), None)
                                }
                            } else if active_ticker.is_some() {
                                let mut forming = ctrl_forming;
                                if app.live_mode && !ctrl_candles.is_empty() {
                                    if let Some(ref b) = app.realtime_candle {
                                        forming = b.current().or(forming);
                                    }
                                    if forming.is_none() {
                                        forming = crate::app::helpers::build_partial_candle_with_live(
                                            &ctrl_candles,
                                            &data,
                                            live_overlay_clone.as_ref(),
                                            active_ticker.as_deref(),
                                            ctrl_interval,
                                        );
                                    }
                                }
                                (ctrl_candles, forming)
                            } else {
                                (Vec::new(), None)
                            };

                        let (older_loading, no_more_older, newer_loading, no_more_newer) =
                            app.candle_ctrl_lod.as_ref()
                                .filter(|_| active_ticker.is_some())
                                .map(|c| (c.older_loading(), c.no_more_older(), c.newer_loading(), c.no_more_newer()))
                                .unwrap_or((false, false, false, false));

                        let chart_point = data.get(data_index);
                        let _ = chart_point;
                        // updated each frame from chart_layout.last_visible_candle_time).
                        let display_point = inspect_display_point;
                        let display_point_time = display_point.and_then(|p| p.time.as_deref());
                        let display_mid_price = display_point.and_then(|p| p.mid_price);

                        // Use pre-calculated inspected orderbook for the chart overlay.
                        // When panned with no L2 for that candle, suppress live-animation fallback.
                        let orderbook_for_chart = inspected_ob.as_ref()
                            .or_else(|| app.orderbook_animation.as_ref().map(|anim| anim.target()));

                        let replay_ticker = active_ticker.clone();
                        let ctx_replay = ctx.clone();
                        let mut replay_bar = |ui: &mut egui::Ui, visible_candles: &[Candle]| {
                            if icon_button(ui, PLAY, "Запуск").clicked() {
                                if app.explorer_replay_lua.trim().is_empty() {
                                    return;
                                }
                                let Some(ticker) = replay_ticker.clone() else {
                                    return;
                                };
                                let (Some(first_c), Some(last_c)) = (visible_candles.first(), visible_candles.last()) else {
                                    return;
                                };
                                let Some(t0) = crate::ui::candle_chart::parse_time_to_utc(&first_c.time) else {
                                    return;
                                };
                                let Some(t1) = crate::ui::candle_chart::parse_time_to_utc(&last_c.time) else {
                                    return;
                                };
                                let start_date = t0.format("%Y-%m-%d %H:%M:%S").to_string();
                                let end_date = t1.format("%Y-%m-%d %H:%M:%S").to_string();
                                app.replay_started_from_explorer = true;
                                app.replay_loading = true;
                                app.replay_error = None;
                                app.replay_stdout = None;
                                app.replay_position_segments.clear();
                                let script = app.explorer_replay_lua.clone();
                                let client = app.backend_client.clone();
                                let tx = app.message_tx.clone();
                                let ctx_r = ctx_replay.clone();
                                let rt = app.runtime.clone();
                                rt.spawn(async move {
                                    let res = client
                                        .execute_replay(script, Some(ticker), Some(start_date), Some(end_date))
                                        .await;
                                    let _ = tx.send(match res {
                                        Ok(resp) => AppMessage::ReplayReady(
                                            resp.stdout,
                                            resp.success,
                                            resp.position_segments,
                                        ),
                                        Err(e) => AppMessage::ReplayError(e.to_string()),
                                    });
                                    ctx_r.request_repaint();
                                });
                            }
                            if icon_button(ui, FILE_CODE, "Редактировать скрипт").clicked() {
                                app.explorer_replay_editor_open = true;
                            }
                            if app.replay_loading {
                                ui.spinner();
                            }
                        };

                        if let Some(seek_ms) = app.pending_chart_seek_trade_ms {
                            if !candles_for_chart.is_empty() {
                                let tk = active_ticker.as_deref().unwrap_or("");
                                let state_id =
                                    egui::Id::new(("candle_chart_state", tk));
                                let mut applied = false;
                                ctx.data_mut(|d| {
                                    let mut state = d
                                        .get_temp::<crate::ui::candle_chart::CandleChartState>(
                                            state_id,
                                        )
                                        .unwrap_or_default();
                                    if let Some(pan) =
                                        crate::ui::candle_chart::pan_offset_for_trade_time_ms(
                                            &candles_for_chart,
                                            state.visible_count,
                                            seek_ms,
                                        )
                                    {
                                        state.pan_offset_candles = pan;
                                        state.pan_accumulator = 0.0;
                                        state.right_whitespace_px = 0.0;
                                        d.insert_temp(state_id, state);
                                        applied = true;
                                    }
                                });
                                if applied {
                                    app.pending_chart_seek_trade_ms = None;
                                }
                            }
                        }

                        let metrics_baseline_for_chart = app.metrics_baseline.as_ref().filter(|b| {
                            active_ticker.as_deref() == Some(b.ticker.as_str())
                                && tape_window_bounds
                                    .map(|(lo, _)| {
                                        lo == b.bucket_start_ms && tape_interval_secs == b.interval_secs
                                    })
                                    .unwrap_or(false)
                        });

                        let tape_price_for_chart = app
                            .tape_hover_price
                            .or(app.tape_highlight_price);
                        let chart_layout = CandleChart::show(
                            ui, &candles_for_chart, is_playing, display_point_time, current_idx, total_points,
                            active_ticker.as_deref(),
                            None,
                            orderbook_for_chart,
                            tape_price_for_chart,
                            &app.metrics_cache, &display_mode, chart_loading,
                            display_mid_price,
                            display_point,
                            &mut app.ruler_state,
                            ctrl_interval,
                            app.candle_ctrl_lod.as_ref().map(|c| c.drill_stack()).unwrap_or(&[]),
                            forming_for_chart.as_ref(),
                            older_loading,
                            no_more_older,
                            newer_loading,
                            no_more_newer,
                            Some(&mut replay_bar),
                            metrics_baseline_for_chart,
                        );

                        if !candles_for_chart.is_empty() {
                            app.explorer_peers_last_candles = candles_for_chart.clone();
                            app.explorer_peers_last_visible =
                                chart_layout.visible_candles_range.clone();
                            app.explorer_peers_last_interval_secs = ctrl_interval;
                        }

                        if chart_layout.screenshot_header_requested {
                            if let Some(r) = chart_layout.explorer_header_screenshot_rect {
                                app.queue_viewport_screenshot(ctx, r);
                            }
                        }

                        // Update inspect_data_index from chart for next frame (1-frame lag, imperceptible).
                        if let Some(ref t) = chart_layout.last_visible_candle_time {
                            app.inspect_data_index = super::MarketDataExplorer::find_data_index_for_time(&data, t)
                                .map(|i| i.min(data.len().saturating_sub(1)));
                        }
                        // Always update inspect_candle_snapshot (direct depth_snapshot from chart).
                        app.inspect_candle_snapshot = chart_layout.last_visible_candle_snapshot.clone();
                        app.tape_anchor_candle_time = chart_layout.last_visible_candle_time.clone();
                        // Track pan state so upstream panels know whether to suppress live animation.
                        app.chart_is_panned = chart_layout.is_panned;
                        app.chart_tape_viewport_busy = chart_layout.viewport_chart_user_busy;
                        if let Some(ref t) = chart_layout.current_center_time {
                            app.current_chart_center_time = Some(t.clone());
                        }

                        // Feed viewport back to LOD controller; poll always to drain channel.
                        // update_viewport only when we have a real center (chart non-empty).
                        if let Some(ctrl) = app.candle_ctrl_lod.as_mut() {
                            if chart_layout.viewport_center_ms != 0 {
                                ctrl.update_viewport(chart_layout.viewport_center_ms, chart_layout.visible_count);
                            }
                            ctrl.poll();
                        }
                        if let Some(clicked_candle_time) = chart_layout.clicked_time {
                            if let Some(new_local_idx) = super::MarketDataExplorer::find_data_index_for_time(&data, &clicked_candle_time) {
                                let new_global = global_index_for_click
                                    .map(|start| start + new_local_idx)
                                    .unwrap_or(new_local_idx);
                                app.timeline.set_current_index(new_global);
                            }
                        }
                        if let Some(new_secs) = chart_layout.requested_interval {
                            if ctrl_interval != new_secs {
                                app.ruler_state = None;
                                app.candle_interval_secs = new_secs;
                                app.realtime_candle = None;
                                if let Some(ctrl) = app.candle_ctrl.as_mut() {
                                    let anchor = ctrl.current_anchor_ms();
                                    ctrl.change_tf(new_secs, anchor);
                                }
                                if let Some(ctrl) = app.candle_ctrl_lod.as_mut() {
                                    ctrl.set_base_tf(new_secs);
                                }
                            }
                        }
                        // Helper: reset chart pan state via egui temp storage
                        let reset_chart_pan = |ctx: &egui::Context, ticker: Option<&str>| {
                            let chart_state_id = egui::Id::new(("candle_chart_state", ticker.unwrap_or("")));
                            ctx.data_mut(|d| {
                                if let Some(mut s) = d.get_temp::<crate::ui::candle_chart::CandleChartState>(chart_state_id) {
                                    s.reset_pan();
                                    d.insert_temp(chart_state_id, s);
                                }
                            });
                        };

                        // --- DRILL BACK ---
                        if chart_layout.drill_back {
                            if let Some(ctrl) = app.candle_ctrl.as_mut() {
                                ctrl.drill_back();
                                app.candle_interval_secs = ctrl.interval_secs;
                            }
                            if let Some(ctrl) = app.candle_ctrl_lod.as_mut() {
                                ctrl.drill_back();
                                app.candle_interval_secs = ctrl.active_tf();
                            }
                            app.ruler_state = None;
                            reset_chart_pan(ui.ctx(), active_ticker.as_deref());
                        }

                        // --- DRILL TO LEVEL ---
                        if let Some(target_level) = chart_layout.drill_to_level {
                            if let Some(ctrl) = app.candle_ctrl.as_mut() {
                                ctrl.drill_to_level(target_level);
                                app.candle_interval_secs = ctrl.interval_secs;
                            }
                            if let Some(ctrl) = app.candle_ctrl_lod.as_mut() {
                                ctrl.drill_to_level(target_level);
                                app.candle_interval_secs = ctrl.active_tf();
                            }
                            app.ruler_state = None;
                            reset_chart_pan(ui.ctx(), active_ticker.as_deref());
                        }

                        // --- DRILL DOWN (range) ---
                        if let Some((range_start_ms, range_end_ms)) = chart_layout.drill_down_range {
                            let next_tf = app.candle_ctrl.as_ref()
                                .and_then(|c| crate::ui::CandleChart::drilldown_tf(c.interval_secs))
                                .or_else(|| app.candle_ctrl_lod.as_ref()
                                    .and_then(|c| crate::ui::CandleChart::drilldown_tf(c.active_tf())));
                            if let Some(next_tf) = next_tf {
                                app.ruler_state = None;
                                reset_chart_pan(ui.ctx(), active_ticker.as_deref());
                                if let Some(ctrl) = app.candle_ctrl.as_mut() {
                                    ctrl.drill_down(range_start_ms, range_end_ms, next_tf);
                                    app.candle_interval_secs = ctrl.interval_secs;
                                }
                                if let Some(ctrl) = app.candle_ctrl_lod.as_mut() {
                                    ctrl.drill_down(range_start_ms, range_end_ms, next_tf);
                                    app.candle_interval_secs = ctrl.active_tf();
                                }
                            }
                        }

                        // --- SCANNER CONDITION SUGGESTION from selected candles ---
                        if let Some(times_ms) = chart_layout.scanner_example_times_ms {
                            if let Some(ticker) = active_ticker.clone() {
                                let start_ms = *times_ms.iter().min().unwrap();
                                let end_ms = *times_ms.iter().max().unwrap();
                                
                                if app.pattern_extraction_entry.is_none() {
                                    // Step 1: Entry zone selected
                                    app.pattern_extraction_entry = Some((start_ms, end_ms));
                                    app.pattern_extraction_status = Some("Вход зафиксирован. Теперь выделите зону Выхода (Cmd+Shift+Drag)".to_string());
                                    tracing::info!("[Explorer] Pattern Extraction: Entry selected [{}, {}]", start_ms, end_ms);
                                } else if app.pattern_extraction_exit.is_none() {
                                    // Step 2: Exit zone selected
                                    app.pattern_extraction_exit = Some((start_ms, end_ms));
                                    app.pattern_extraction_status = Some("Экстракция паттерна...".to_string());
                                    tracing::info!("[Explorer] Pattern Extraction: Exit selected [{}, {}]", start_ms, end_ms);
                                    
                                    let entry = app.pattern_extraction_entry.unwrap();
                                    let exit = app.pattern_extraction_exit.unwrap();
                                    
                                    let client = app.backend_client.clone();
                                    let tx = app.message_tx.clone();
                                    let ctx_clone = ui.ctx().clone();
                                    
                                    app.runtime.spawn(async move {
                                        eprintln!("[Explorer] >>> Requesting extract_pattern from backend...");
                                        match client.extract_pattern(&ticker, entry.0, entry.1, Some(exit.0), Some(exit.1)).await {
                                            Ok(sequence) => {
                                                eprintln!("[Explorer] >>> Pattern extracted successfully, sending ScannerSequenceSuggestReady");
                                                let _ = tx.send(super::AppMessage::ScannerSequenceSuggestReady(sequence));
                                            }
                                            Err(e) => {
                                                eprintln!("[Explorer] >>> Extract pattern FAILED: {}", e);
                                                let _ = tx.send(super::AppMessage::ScannerError(
                                                    format!("Extract pattern failed: {}", e)
                                                ));
                                            }
                                        }
                                        ctx_clone.request_repaint();
                                    });
                                    
                                    // Reset state after spawning (selection cleared visually)
                                    app.pattern_extraction_entry = None;
                                    app.pattern_extraction_exit = None;
                                }
                            }
                        }

                        // Display pattern extraction status if active
                        if let Some(ref status) = app.pattern_extraction_status {
                            ui.vertical_centered(|ui| {
                                let rect = ui.allocate_space(egui::vec2(ui.available_width(), 30.0)).1;
                                let painter = ui.painter();
                                painter.rect_filled(rect, 4.0, egui::Color32::from_black_alpha(150));
                                painter.text(
                                    rect.center(),
                                    egui::Align2::CENTER_CENTER,
                                    status,
                                    egui::FontId::proportional(14.0),
                                    egui::Color32::from_rgb(255, 140, 0),
                                );
                            });
                            
                            // Clear status if no entry is pending (meaning we just finished or haven't started)
                            if app.pattern_extraction_entry.is_none() && app.pattern_extraction_exit.is_none() {
                                // Keep status for a bit or clear immediately
                                // app.pattern_extraction_status = None;
                            }
                        }

                        // --- LAZY LOAD: fetch older candles when approaching the left edge ---
                        if let Some(before_ms) = chart_layout.fetch_older_before_ms {
                            eprintln!(
                                "[Explorer] fetch_older_before_ms={} → candle_ctrl ONLY (LOD uses update_viewport)",
                                before_ms
                            );
                            if let Some(ctrl) = app.candle_ctrl.as_mut() {
                                ctrl.fetch_older(before_ms);
                            }
                        }

                        // --- LAZY LOAD RIGHT: fetch newer candles when approaching the right edge ---
                        if let Some(after_ms) = chart_layout.fetch_newer_after_ms {
                            eprintln!(
                                "[Explorer] fetch_newer_after_ms={} → candle_ctrl ONLY (LOD uses update_viewport)",
                                after_ms
                            );
                            if let Some(ctrl) = app.candle_ctrl.as_mut() {
                                ctrl.fetch_newer(after_ms);
                            }
                        }

                        let strips_below_chart = ui.scope(|ui| {
                            ui.add_space(2.0);
                            let visible_candles_sub = candles_for_chart
                                .get(chart_layout.visible_candles_range.clone())
                                .unwrap_or(&[]);

                            if !app.replay_position_segments.is_empty() && !visible_candles_sub.is_empty() {
                                CandleChart::render_replay_timeline_strips(
                                    ui,
                                    visible_candles_sub,
                                    &app.replay_position_segments,
                                    chart_layout.effective_pitch,
                                    chart_layout.start_x,
                                );
                                ui.add_space(2.0);
                            }

                            #[cfg(not(feature = "archived_micro_charts"))]
                            {
                                let bq_win = crate::book_quality::window_summary(visible_candles_sub);
                                ui.add_space(2.0);
                                if let Some(clicked_time) =
                                    crate::ui::pressure_viewport::render_pressure_score_strip(
                                        ui,
                                        visible_candles_sub,
                                        chart_layout.effective_pitch,
                                        chart_layout.start_x,
                                        chart_layout.effective_candle_width,
                                        &display_mode,
                                        ctrl_interval,
                                        bq_win.panel_trust,
                                    )
                                {
                                    if let Some(new_local_idx) =
                                        super::MarketDataExplorer::find_data_index_for_time(&data, &clicked_time)
                                    {
                                        let new_global = global_index_for_click
                                            .map(|start| start + new_local_idx)
                                            .unwrap_or(new_local_idx);
                                        app.timeline.set_current_index(new_global);
                                    }
                                }
                            }

                            #[cfg(feature = "archived_micro_charts")]
                            {
                                let bq_win = crate::book_quality::window_summary(visible_candles_sub);

                                if let Some(clicked_time) =
                                    crate::archived_micro_charts::MicrostructurePanels::render_event_strip(
                                        ui,
                                        visible_candles_sub,
                                        chart_layout.effective_pitch,
                                        chart_layout.start_x,
                                        chart_layout.effective_candle_width,
                                    )
                                {
                                    if let Some(new_local_idx) =
                                        super::MarketDataExplorer::find_data_index_for_time(&data, &clicked_time)
                                    {
                                        let new_global = global_index_for_click
                                            .map(|start| start + new_local_idx)
                                            .unwrap_or(new_local_idx);
                                        app.timeline.set_current_index(new_global);
                                    }
                                }

                                ui.add_space(2.0);
                                if let Some(clicked_time) =
                                    crate::archived_micro_charts::MicrostructurePanels::render_iceberg_panel(
                                        ui,
                                        visible_candles_sub,
                                        chart_layout.effective_pitch,
                                        chart_layout.start_x,
                                        chart_layout.effective_candle_width,
                                        &display_mode,
                                        bq_win.panel_trust,
                                    )
                                {
                                    if let Some(new_local_idx) =
                                        super::MarketDataExplorer::find_data_index_for_time(&data, &clicked_time)
                                    {
                                        let new_global = global_index_for_click
                                            .map(|start| start + new_local_idx)
                                            .unwrap_or(new_local_idx);
                                        app.timeline.set_current_index(new_global);
                                    }
                                }

                                if let Some(clicked_time) = crate::archived_micro_charts::MicrostructurePanels::show(
                                    ui,
                                    visible_candles_sub,
                                    chart_layout.effective_pitch,
                                    chart_layout.start_x,
                                    chart_layout.effective_candle_width,
                                    &display_mode,
                                    ctrl_interval,
                                    bq_win.panel_trust,
                                ) {
                                    if let Some(new_local_idx) =
                                        super::MarketDataExplorer::find_data_index_for_time(&data, &clicked_time)
                                    {
                                        let new_global = global_index_for_click
                                            .map(|start| start + new_local_idx)
                                            .unwrap_or(new_local_idx);
                                        app.timeline.set_current_index(new_global);
                                    }
                                }
                                ui.add_space(4.0);
                                if let Some(ref snap) = chart_layout.last_visible_candle_snapshot {
                                    let candle_for_scenario = chart_layout
                                        .last_visible_candle_time
                                        .as_ref()
                                        .and_then(|t| visible_candles_sub.iter().find(|c| c.time == *t));
                                    let wp =
                                        crate::archived_micro_charts::collect_window_pressures(visible_candles_sub);
                                    let ev = crate::archived_micro_charts::evaluate_scenarios(
                                        snap,
                                        candle_for_scenario,
                                        &wp,
                                        bq_win.panel_trust,
                                    );
                                    crate::archived_micro_charts::render_scenario_bar(ui, &ev, Some(&bq_win));
                                }
                            }
                        });
                        let chart_plus_strips = viewport_screenshot::union_rect(
                            chart_layout.explorer_chart_body_screenshot_rect,
                            Some(strips_below_chart.response.rect),
                        );
                        ui.horizontal(|ui| {
                            if icon_button(
                                ui,
                                CAMERA,
                                "График (свечи, оверлей стакана) и полосы под графиком — в буфер",
                            )
                            .clicked()
                            {
                                if let Some(r) = chart_plus_strips
                                    .or(chart_layout.explorer_chart_body_screenshot_rect)
                                {
                                    app.queue_viewport_screenshot(ctx, r);
                                }
                            }
                        });

                        ui.add_space(12.0);
                        }
                        let time_index = if let Some(ref ts) = app.timeline_state {
                            if active_ticker.as_deref() == Some(ts.ticker.as_str()) && !data.is_empty() {
                                let local_idx = ts.current_index_global.saturating_sub(ts.viewport_start_index);
                                local_idx.min(data.len().saturating_sub(1))
                            } else {
                                app.timeline.current_index().min(data.len().saturating_sub(1))
                            }
                        } else {
                            app.timeline.current_index().min(data.len().saturating_sub(1))
                        };
                        let (rs, re, ct) = super::MarketDataExplorer::timeline_time_display(
                            &data,
                            time_index,
                            virtual_mode_empty,
                            app.timeline_state.as_ref().map(|ts| !ts.is_index_in_viewport(ts.current_index_global)).unwrap_or(false),
                            app.timeline_state.as_ref(),
                        );
                        let range_start = rs.as_deref();
                        let range_end = re.as_deref();
                        let current_time = ct.as_deref();
                        let coverage_guard = app.runtime.block_on(app.coverage_dates.read());
                        let coverage_dates = coverage_guard.as_deref();
                        let timeline_changed = app.timeline.show(ui, app.current_chart_center_time.as_deref().or(current_time), range_start, range_end, &display_mode, coverage_dates);
                        if timeline_changed {
                            ctx.request_repaint();
                        }
                    });
                });
        });
}
