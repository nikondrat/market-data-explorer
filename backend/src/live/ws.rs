//! WebSocket `/api/market-data/live/ws` — stream live events for one ticker from `LiveFeedHub`.

use crate::AppState;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use serde::Deserialize;
use tokio::sync::broadcast::error::RecvError;

#[derive(Debug, Deserialize)]
pub struct LiveWsParams {
    pub ticker: String,
}

/// One WebSocket per connection; client subscribes to `ticker` and receives JSON frames
/// `{ "kind": "...", "seq": n, ... }` matching `LiveFeedHub` broadcast.
pub async fn live_ws_handler(
    Query(params): Query<LiveWsParams>,
    State(state): State<AppState>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    if !state.live_feed_enabled {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "live feed disabled (set MARKET_DATA_LIVE_ENABLED=1 on server)",
        )
            .into_response();
    }
    let hub = state.live.clone();
    let ticker = params.ticker;
    ws.on_upgrade(move |socket| handle_live_socket(socket, hub, ticker))
        .into_response()
}

async fn handle_live_socket(
    mut socket: WebSocket,
    hub: crate::live::LiveFeedHub,
    ticker: String,
) {
    let mut rx = hub.subscribe();
    let ticker_filter = ticker.clone();

    // Send snapshot first so client can hydrate UI
    for row in hub.snapshot(&ticker_filter) {
        let text = match serde_json::to_string(&row) {
            Ok(s) => s,
            Err(_) => continue,
        };
        if socket.send(Message::Text(text)).await.is_err() {
            return;
        }
    }

    loop {
        match rx.recv().await {
            Ok(b) if b.ticker == ticker_filter => {
                let text = match serde_json::to_string(&b.payload) {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                if socket.send(Message::Text(text)).await.is_err() {
                    break;
                }
            }
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => break,
        }
    }
}
