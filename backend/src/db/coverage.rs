//! Data coverage: list of dates that have data in the archive (for gaps awareness).

use std::path::Path;
use crate::error::Result;

/// Scan `archive_path/calculated_metrics/*.parquet` and return sorted list of dates (YYYY-MM-DD).
/// Missing directory or no files => empty vec (no error).
/// If empty and raw/ exists, see get_coverage_from_raw (used in get_coverage_parquet fallback).
pub fn get_coverage_parquet(archive_path: &Path) -> Result<Vec<String>> {
    let dir = archive_path.join("calculated_metrics");
    let mut dates = if dir.exists() && dir.is_dir() {
        let mut d: Vec<String> = std::fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.ends_with(".parquet") {
                    let stem = name.strip_suffix(".parquet").unwrap_or(&name);
                    if stem.len() == 10 && stem.chars().filter(|c| *c == '-').count() == 2 {
                        return Some(stem.to_string());
                    }
                }
                None
            })
            .collect();
        d.sort();
        d.dedup();
        d
    } else {
        Vec::new()
    };
    if dates.is_empty() && archive_path.join("raw").exists() {
        dates = get_coverage_from_raw(archive_path)?;
    }
    Ok(dates)
}

/// Scan `archive_path/raw/*.parquet` and return sorted list of dates (YYYY-MM-DD).
/// Used when calculated_metrics/ is missing (raw-only archive).
pub fn get_coverage_from_raw(archive_path: &Path) -> Result<Vec<String>> {
    let raw_dir = archive_path.join("raw");
    if !raw_dir.exists() || !raw_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut dates: Vec<String> = std::fs::read_dir(raw_dir)?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".parquet") {
                let stem = name.strip_suffix(".parquet").unwrap_or(&name);
                if stem.len() == 10 && stem.chars().filter(|c| *c == '-').count() == 2 {
                    return Some(stem.to_string());
                }
            }
            None
        })
        .collect();
    dates.sort();
    dates.dedup();
    Ok(dates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_get_coverage_parquet_missing_dir() {
        let p = PathBuf::from("/nonexistent/archive");
        let r = get_coverage_parquet(&p).unwrap();
        assert!(r.is_empty());
    }
}
