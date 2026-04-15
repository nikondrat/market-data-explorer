//! Парсинг payload сделок (`T`) в формате `prepare_record_msg` / radar bridge.

use rust_decimal::Decimal;
use std::str::FromStr;

/// Событие из payload записи (без префикса канала).
#[derive(Debug, Clone, PartialEq)]
pub enum BridgeEvent {
    Tick {
        ticker: String,
        bid: Decimal,
        time_ms: i64,
    },
    Trade {
        ticker: String,
        price: Decimal,
        side: i8,
        size: Decimal,
        time_ms: i64,
    },
    OrderBook {
        ticker: String,
        bids_raw: String,
        asks_raw: String,
        time_ms: i64,
    },
}

pub fn parse_record_line(prefix: char, payload: &str) -> Option<BridgeEvent> {
    match prefix {
        'L' => parse_l(payload),
        'T' => parse_t(payload),
        'O' => parse_o(payload),
        _ => None,
    }
}

pub fn parse_record_message(msg_type: &str, payload: &str) -> Option<BridgeEvent> {
    match msg_type {
        "L" => parse_l(payload),
        "T" => parse_t(payload),
        "O" | "L2" | "OB" => parse_o(payload),
        _ => None,
    }
}

fn parse_l(payload: &str) -> Option<BridgeEvent> {
    let p: Vec<&str> = payload.split(':').collect();
    if p.len() < 3 {
        return None;
    }
    Some(BridgeEvent::Tick {
        ticker: p[0].to_string(),
        bid: Decimal::from_str(p[1]).ok()?,
        time_ms: p[2].parse().ok()?,
    })
}

fn parse_t(payload: &str) -> Option<BridgeEvent> {
    let p: Vec<&str> = payload.split(':').collect();
    if p.len() < 5 {
        return None;
    }
    Some(BridgeEvent::Trade {
        ticker: p[0].to_string(),
        price: Decimal::from_str(p[1]).ok()?,
        side: p[2].parse().ok()?,
        size: Decimal::from_str(p[3]).ok()?,
        time_ms: p[4].parse().ok()?,
    })
}

fn parse_o(payload: &str) -> Option<BridgeEvent> {
    let mut it = payload.splitn(4, ':');
    let ticker = it.next()?.to_string();
    let bids_raw = it.next()?.to_string();
    let asks_raw = it.next()?.to_string();
    let time_ms: i64 = it.next()?.parse().ok()?;
    Some(BridgeEvent::OrderBook {
        ticker,
        bids_raw,
        asks_raw,
        time_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::prelude::ToPrimitive;

    #[test]
    fn parse_t_trade() {
        let s = "GAZP:250.12000000:1:100:1700000001000";
        let ev = parse_record_line('T', s).expect("trade");
        match ev {
            BridgeEvent::Trade {
                price,
                side,
                size,
                time_ms,
                ..
            } => {
                assert_eq!(time_ms, 1700000001000);
                assert_eq!(side, 1);
                assert_eq!(size.to_string(), "100");
                assert!((price.to_f64().unwrap() - 250.12).abs() < 0.01);
            }
            _ => panic!("expected Trade"),
        }
    }
}
