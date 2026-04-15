mod animation;
mod app;
#[cfg(feature = "archived_micro_charts")]
mod archived_micro_charts;
mod backend_process;
mod book_quality;
mod candle_controller;
mod client;
mod config;
mod formatting;
mod lod_stream_controller;
mod models;
mod notifications;
mod ops_alerts;
mod project;
mod quant_metrics;
mod realtime_candle;
mod research_db;
mod scanner_model;
mod tape_window;
mod time_display;
mod timeline_state;
mod ui;

use app::MarketDataExplorer;
use backend_process::BackendProcess;

/// Polls /api/health until backend responds with status "online" or timeout expires.
/// Returns true if backend became ready, false if timed out.
fn wait_for_backend(timeout_secs: u64) -> bool {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(500))
        .build()
        .expect("failed to build reqwest blocking client");

    println!(
        "[MarketDataExplorer] Waiting for backend (up to {}s)...",
        timeout_secs
    );
    while Instant::now() < deadline {
        match client.get("http://127.0.0.1:8001/api/health").send() {
            Ok(resp) if resp.status().is_success() => {
                let ready = resp
                    .json::<serde_json::Value>()
                    .ok()
                    .and_then(|j| {
                        j.get("status")
                            .and_then(|s| s.as_str())
                            .map(|s| s == "online")
                    })
                    .unwrap_or(true);
                if ready {
                    println!("[MarketDataExplorer] Backend ready");
                    return true;
                }
                // status == "initializing" — continue polling
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    println!(
        "[MarketDataExplorer] Backend not ready after {}s, proceeding anyway",
        timeout_secs
    );
    false
}

fn main() -> Result<(), eframe::Error> {
    // Запускаем backend автоматически
    let backend = BackendProcess::start();

    match backend {
        Ok(mut backend_proc) => {
            wait_for_backend(30);

            let options = eframe::NativeOptions {
                viewport: egui::ViewportBuilder::default()
                    .with_inner_size([1280.0, 720.0])
                    .with_min_inner_size([1024.0, 640.0])
                    .with_title("Market Data Explorer"),
                ..Default::default()
            };

            let result = eframe::run_native(
                "Market Data Explorer",
                options,
                Box::new(|cc| {
                    let mut fonts = egui::FontDefinitions::default();
                    fonts.font_data.insert(
                        "fa_icons".to_owned(),
                        egui::FontData::from_static(include_bytes!("../assets/fa-solid-900.ttf")),
                    );
                    fonts.families.insert(
                        egui::FontFamily::Name("fa_icons".into()),
                        vec!["fa_icons".to_owned()],
                    );
                    cc.egui_ctx.set_fonts(fonts);
                    Ok(Box::new(MarketDataExplorer::default()))
                }),
            );

            // Backend остановится автоматически при drop
            backend_proc.stop();

            result
        }
        Err(e) => {
            eprintln!("❌ Failed to start backend: {}", e);
            eprintln!("\nPlease ensure:");
            eprintln!("  1. Backend is built: cd workspaces/market-data/backend && cargo build");
            eprintln!("  2. Database exists at: archive/market_data_20260220_174139.duckdb");
            std::process::exit(1);
        }
    }
}
