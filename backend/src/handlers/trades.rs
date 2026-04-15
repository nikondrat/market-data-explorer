//! Historical trade tape from `market_data` raw Parquet (`msg_type = 'T'`).

use crate::bridge_line::{parse_record_message, BridgeEvent};
use crate::error::{AppError, Result};
use duckdb::Connection;
use rust_decimal::prelude::ToPrimitive;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static TRADE_TAPE_HAS_EX_TS_COL: OnceLock<bool> = OnceLock::new();

fn market_data_has_trade_exchange_ms(conn: &Connection) -> bool {
    conn.prepare("SELECT trade_exchange_ms FROM market_data LIMIT 1")
        .is_ok()
}

fn duckdb_quote_path(p: &Path) -> String {
    format!(
        "'{}'",
        p.display()
            .to_string()
            .replace('\\', "\\\\")
            .replace('\'', "''")
    )
}

fn read_parquet_list_sql(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| duckdb_quote_path(p))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn raw_parquet_files_for_utc_window(
    archive: &Path,
    t_from_ms: i64,
    t_to_ms: i64,
) -> Vec<PathBuf> {
    let raw = archive.join("raw");
    if !raw.is_dir() || t_to_ms <= t_from_ms {
        return Vec::new();
    }
    let Some(from_dt) = chrono::DateTime::from_timestamp_millis(t_from_ms) else {
        return Vec::new();
    };
    let end_ms = t_to_ms.saturating_sub(1);
    let Some(to_dt) = chrono::DateTime::from_timestamp_millis(end_ms) else {
        return Vec::new();
    };
    let mut d = from_dt.date_naive();
    let end_d = to_dt.date_naive();
    let mut out = Vec::new();
    while d <= end_d {
        let ymd = d.format("%Y-%m-%d").to_string();
        let p1 = raw.join(format!("{ymd}.parquet"));
        let p2 = raw.join(format!("market_data_{ymd}.parquet"));
        if p1.is_file() {
            out.push(p1);
        } else if p2.is_file() {
            out.push(p2);
        }
        let Some(next) = d.succ_opt() else {
            break;
        };
        d = next;
    }
    out
}

fn sql_scoped_read_ex_ts(paths: &[PathBuf], fetch_cap: usize) -> String {
    let list = read_parquet_list_sql(paths);
    format!(
        r#"SELECT payload
FROM read_parquet([{list}], hive_partitioning=true, filename=true, union_by_name=true)
WHERE ticker = ?
  AND trim(CAST(msg_type AS VARCHAR)) = 'T'
  AND trade_exchange_ms IS NOT NULL
  AND try_cast(trade_exchange_ms AS BIGINT) >= ?
  AND try_cast(trade_exchange_ms AS BIGINT) < ?
ORDER BY try_cast(trade_exchange_ms AS BIGINT) DESC
LIMIT {fetch_cap}"#,
        list = list,
        fetch_cap = fetch_cap,
    )
}

fn sql_scoped_read_split_part(paths: &[PathBuf], fetch_cap: usize) -> String {
    let list = read_parquet_list_sql(paths);
    format!(
        r#"SELECT payload FROM (
  SELECT
    payload,
    try_cast(split_part(payload, ':', 5) AS BIGINT) AS ex_ts
  FROM read_parquet([{list}], hive_partitioning=true, filename=true, union_by_name=true)
  WHERE ticker = ?
    AND trim(CAST(msg_type AS VARCHAR)) = 'T'
) AS t
WHERE ex_ts IS NOT NULL
  AND ex_ts >= ?
  AND ex_ts < ?
ORDER BY ex_ts DESC
LIMIT {fetch_cap}"#,
        list = list,
        fetch_cap = fetch_cap,
    )
}

fn sql_view_ex_ts(fetch_cap: usize) -> String {
    format!(
        r#"SELECT payload
FROM market_data
WHERE ticker = ?
  AND trim(CAST(msg_type AS VARCHAR)) = 'T'
  AND trade_exchange_ms IS NOT NULL
  AND try_cast(trade_exchange_ms AS BIGINT) >= ?
  AND try_cast(trade_exchange_ms AS BIGINT) < ?
ORDER BY try_cast(trade_exchange_ms AS BIGINT) DESC
LIMIT {fetch_cap}"#,
        fetch_cap = fetch_cap,
    )
}

fn sql_view_split_part(fetch_cap: usize) -> String {
    format!(
        r#"SELECT payload FROM (
  SELECT
    payload,
    try_cast(split_part(payload, ':', 5) AS BIGINT) AS ex_ts
  FROM market_data
  WHERE ticker = ?
    AND trim(CAST(msg_type AS VARCHAR)) = 'T'
) AS t
WHERE ex_ts IS NOT NULL
  AND ex_ts >= ?
  AND ex_ts < ?
ORDER BY ex_ts DESC
LIMIT {fetch_cap}"#,
        fetch_cap = fetch_cap,
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct TradeTapeRow {
    pub time_ms: i64,
    pub time: String,
    pub price: f64,
    pub side: i8,
    pub qty: f64,
}

pub fn query_trades_window(
    conn: &Connection,
    archive: Option<&Path>,
    ticker: &str,
    t_from_ms: i64,
    t_to_ms: i64,
    limit: usize,
) -> Result<Vec<TradeTapeRow>> {
    if t_to_ms <= t_from_ms {
        return Ok(Vec::new());
    }
    let lim = limit.min(10_000).max(1);
    let fetch_cap = lim.min(20_000).max(1);

    let scoped_paths: Option<Vec<PathBuf>> =
        archive.map(|a| raw_parquet_files_for_utc_window(a, t_from_ms, t_to_ms));

    let sql: String = if let Some(ref paths) = scoped_paths {
        if paths.is_empty() {
            let use_ex_ts = *TRADE_TAPE_HAS_EX_TS_COL
                .get_or_init(|| market_data_has_trade_exchange_ms(conn));
            if use_ex_ts {
                sql_view_ex_ts(fetch_cap)
            } else {
                sql_view_split_part(fetch_cap)
            }
        } else {
            let sql_try = sql_scoped_read_ex_ts(paths, fetch_cap);
            if conn.prepare(&sql_try).is_ok() {
                sql_try
            } else {
                sql_scoped_read_split_part(paths, fetch_cap)
            }
        }
    } else {
        let use_ex_ts = *TRADE_TAPE_HAS_EX_TS_COL
            .get_or_init(|| market_data_has_trade_exchange_ms(conn));
        if use_ex_ts {
            sql_view_ex_ts(fetch_cap)
        } else {
            sql_view_split_part(fetch_cap)
        }
    };

    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| AppError::Internal(format!("trades query prepare: {}", e)))?;

    let mut rows = stmt
        .query(duckdb::params![ticker, t_from_ms, t_to_ms])
        .map_err(|e| AppError::Internal(format!("trades query: {}", e)))?;

    let mut out = Vec::new();
    while out.len() < lim {
        let row = match rows
            .next()
            .map_err(|e| AppError::Internal(format!("trades row: {}", e)))?
        {
            Some(r) => r,
            None => break,
        };
        let payload: String = row.get(0).unwrap_or_default();
        if let Some(BridgeEvent::Trade {
            price,
            side,
            size,
            time_ms,
            ..
        }) = parse_record_message("T", &payload)
        {
            let time_ms = time_ms.max(0);
            let time = chrono::DateTime::from_timestamp_millis(time_ms)
                .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                .unwrap_or_default();
            out.push(TradeTapeRow {
                time_ms,
                time,
                price: price.to_f64().unwrap_or(0.0),
                side,
                qty: size.to_f64().unwrap_or(0.0),
            });
        }
    }

    out.reverse();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use rust_decimal::prelude::ToPrimitive;
    use std::fs;

    #[test]
    fn parse_trade_payload_roundtrip() {
        let p = "SBER:319.64000000:1:100:1712169900123";
        let ev = parse_record_message("T", p).expect("parse");
        match ev {
            BridgeEvent::Trade {
                price,
                side,
                size,
                time_ms,
                ..
            } => {
                assert_eq!(time_ms, 1712169900123);
                assert_eq!(side, 1);
                assert_eq!(size.to_string(), "100");
                assert!((price.to_f64().unwrap() - 319.64).abs() < 0.01);
            }
            _ => panic!("expected Trade"),
        }
    }

    #[test]
    fn raw_parquet_files_covers_utc_days_in_window() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let raw = tmp.path().join("raw");
        fs::create_dir_all(&raw).unwrap();
        fs::write(raw.join("2024-06-10.parquet"), b"x").unwrap();
        fs::write(raw.join("2024-06-11.parquet"), b"x").unwrap();

        let t0 = chrono::Utc
            .with_ymd_and_hms(2024, 6, 10, 23, 0, 0)
            .single()
            .unwrap();
        let t1 = chrono::Utc
            .with_ymd_and_hms(2024, 6, 11, 1, 0, 0)
            .single()
            .unwrap();
        let from_ms = t0.timestamp_millis();
        let to_ms = t1.timestamp_millis();

        let paths = raw_parquet_files_for_utc_window(tmp.path(), from_ms, to_ms);
        assert_eq!(paths.len(), 2);
        assert!(paths[0].ends_with("2024-06-10.parquet"));
        assert!(paths[1].ends_with("2024-06-11.parquet"));
    }
}
