//! In-memory ring buffer for live market events per ticker.

use dashmap::DashMap;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// Thread-safe hub: bounded deque per ticker + broadcast fan-out for WebSocket subscribers.
#[derive(Clone)]
pub struct LiveFeedHub {
    inner: Arc<LiveFeedInner>,
}

struct LiveFeedInner {
    cap: usize,
    buffers: DashMap<String, Mutex<VecDeque<Value>>>,
    seq: AtomicU64,
    tx: broadcast::Sender<LiveBroadcast>,
}

/// Sent to WebSocket subscribers after each push.
#[derive(Debug, Clone)]
pub struct LiveBroadcast {
    pub seq: u64,
    pub ticker: String,
    pub payload: Value,
}

impl LiveFeedHub {
    pub fn new(cap: usize) -> Self {
        let (tx, _rx) = broadcast::channel(4096);
        Self {
            inner: Arc::new(LiveFeedInner {
                cap: cap.max(1),
                buffers: DashMap::new(),
                seq: AtomicU64::new(0),
                tx,
            }),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LiveBroadcast> {
        self.inner.tx.subscribe()
    }

    /// Append JSON event for ticker; drops oldest when over capacity. Returns monotonic seq.
    pub fn push_json(&self, ticker: &str, mut value: Value) -> u64 {
        let seq = self.inner.seq.fetch_add(1, Ordering::Relaxed) + 1;
        match &mut value {
            Value::Object(obj) => {
                obj.insert("seq".to_string(), serde_json::json!(seq));
            }
            _ => {}
        }
        let ticker = ticker.to_string();
        {
            let entry = self
                .inner
                .buffers
                .entry(ticker.clone())
                .or_insert_with(|| Mutex::new(VecDeque::with_capacity(self.inner.cap)));
            let mut q = entry.lock().expect("live buffer mutex");
            if q.len() >= self.inner.cap {
                q.pop_front();
            }
            q.push_back(value.clone());
        }
        let _ = self.inner.tx.send(LiveBroadcast {
            seq,
            ticker: ticker.clone(),
            payload: value,
        });
        seq
    }

    /// Snapshot of buffered events for ticker (oldest → newest).
    pub fn snapshot(&self, ticker: &str) -> Vec<Value> {
        self.inner
            .buffers
            .get(ticker)
            .map(|e| {
                let q = e.lock().expect("live buffer mutex");
                q.iter().cloned().collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_trims_and_keeps_order() {
        let hub = LiveFeedHub::new(3);
        hub.push_json("SBER", serde_json::json!({"k": 1}));
        hub.push_json("SBER", serde_json::json!({"k": 2}));
        hub.push_json("SBER", serde_json::json!({"k": 3}));
        hub.push_json("SBER", serde_json::json!({"k": 4}));
        let s = hub.snapshot("SBER");
        assert_eq!(s.len(), 3);
        assert_eq!(s[0]["k"], 2);
        assert_eq!(s[2]["k"], 4);
    }

    #[test]
    fn two_tickers_independent() {
        let hub = LiveFeedHub::new(10);
        hub.push_json("A", serde_json::json!({"t": "a"}));
        hub.push_json("B", serde_json::json!({"t": "b"}));
        assert_eq!(hub.snapshot("A").len(), 1);
        assert_eq!(hub.snapshot("B").len(), 1);
    }
}
