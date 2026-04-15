//! Live market stream (WebSocket for UI updates).

pub mod ring_buffer;
pub mod ws;

pub use ring_buffer::LiveFeedHub;

/// Opt-in live ingest and `/api/market-data/live/*` API.
/// Truthy: `1`, `true`, `yes`, `on` (ASCII, case-insensitive). Unset or any other value: disabled.
pub fn market_data_live_enabled() -> bool {
    std::env::var("MARKET_DATA_LIVE_ENABLED")
        .map(|v| {
            let t = v.trim().to_ascii_lowercase();
            matches!(t.as_str(), "1" | "true" | "yes" | "on")
        })
        .unwrap_or(false)
}
