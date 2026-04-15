//! WebSocket client for JITRO admin ops alerts (`/ws/alerts`).

use crate::app::AppMessage;
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

fn parse_alert_text(s: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(s) {
        if let Some(t) = v.get("text").and_then(|x| x.as_str()) {
            return t.to_string();
        }
    }
    s.to_string()
}

fn normalize_ops_alerts_url(url: &str) -> String {
    let u = url.trim();
    if u.starts_with("http://") {
        u.replacen("http://", "ws://", 1)
    } else if u.starts_with("https://") {
        u.replacen("https://", "wss://", 1)
    } else {
        u.to_string()
    }
}

pub async fn run_loop(url_in: String, tx: UnboundedSender<AppMessage>, run: Arc<AtomicBool>) {
    let url = normalize_ops_alerts_url(&url_in);
    if url != url_in.trim() {
        tracing::info!(
            "ops alerts URL normalized: {:?} -> {:?}",
            url_in.trim(),
            url
        );
    }
    tracing::info!("ops alerts connecting to {}", url);
    let mut backoff_secs: u64 = 1;
    while run.load(Ordering::Relaxed) {
        match connect_async(&url).await {
            Ok((mut ws, _)) => {
                backoff_secs = 1;
                tracing::info!("ops alerts WebSocket connected to {}", url);
                while run.load(Ordering::Relaxed) {
                    match ws.next().await {
                        Some(Ok(Message::Text(t))) => {
                            let body = parse_alert_text(&t);
                            let _ = tx.send(AppMessage::OpsAlert(body));
                        }
                        Some(Ok(Message::Ping(p))) => {
                            let _ = ws.send(Message::Pong(p)).await;
                        }
                        Some(Ok(Message::Close(_))) | None => break,
                        Some(Err(e)) => {
                            tracing::warn!("ops alerts WebSocket read error: {}", e);
                            break;
                        }
                        Some(Ok(_)) => {}
                    }
                }
            }
            Err(e) => {
                tracing::warn!("ops alerts WebSocket connect {} failed: {}", url, e);
            }
        }
        if !run.load(Ordering::Relaxed) {
            break;
        }
        tokio::time::sleep(tokio::time::Duration::from_secs(backoff_secs.min(60))).await;
        backoff_secs = (backoff_secs * 2).min(60);
    }
}
