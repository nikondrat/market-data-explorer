use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRecord {
    pub event_type: String,
    pub time_ms: i64,
    pub duration_ms: Option<i64>,
    pub ticker: String,
    pub attributes: serde_json::Value,
    pub event_schema_version: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn event_record_serializes_event_schema_version() {
        let e = EventRecord {
            event_type: "spread_regime_break".to_string(),
            time_ms: 1_700_000_000_000,
            duration_ms: None,
            ticker: "SBER".to_string(),
            attributes: serde_json::json!({ "spread_bps": 12.5, "z_score": 3.1 }),
            event_schema_version: 1,
        };
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["event_schema_version"], json!(1));
        assert_eq!(v["event_type"], json!("spread_regime_break"));
    }
}
