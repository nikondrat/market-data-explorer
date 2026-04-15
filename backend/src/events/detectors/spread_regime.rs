//! Детектор `spread_regime_break` из словаря событий v1.

use crate::events::types::EventRecord;

const MIN_BASELINE_POINTS: usize = 2;
const STD_EPS: f64 = 1e-9;

/// Baseline — среднее и СКО по всем предыдущим точкам (включая текущий индекс не входит в baseline).
/// Событие: `spread[i] > mean(baseline) + k_sigma * std(baseline)`.
pub fn detect_spread_regime_breaks(
    ticker: &str,
    spreads: &[f64],
    time_ms: &[i64],
    k_sigma: f64,
) -> Vec<EventRecord> {
    if spreads.len() != time_ms.len() || spreads.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for i in MIN_BASELINE_POINTS..spreads.len() {
        let baseline = &spreads[..i];
        let n = baseline.len() as f64;
        let mean = baseline.iter().sum::<f64>() / n;
        let var = baseline.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n;
        let std = var.sqrt().max(STD_EPS);
        let current = spreads[i];
        if current <= mean + k_sigma * std {
            continue;
        }
        let z_score = (current - mean) / std;
        out.push(EventRecord {
            event_type: "spread_regime_break".to_string(),
            time_ms: time_ms[i],
            duration_ms: None,
            ticker: ticker.to_string(),
            attributes: serde_json::json!({
                "spread_bps": current,
                "baseline_mean": mean,
                "z_score": z_score,
                "session_phase": "unknown",
            }),
            event_schema_version: 1,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_when_spread_exceeds_baseline_plus_k_sigma() {
        let spreads = vec![10.0, 10.0, 10.0, 40.0];
        let events = detect_spread_regime_breaks(
            "SBER",
            &spreads,
            &[1000, 2000, 3000, 4000],
            1.0,
        );
        assert!(!events.is_empty());
        assert_eq!(events[0].event_type, "spread_regime_break");
    }
}
