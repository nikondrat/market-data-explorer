//! Узкий Parquet из `instruments.duckdb` для market-data.
//!
//! ```text
//! cargo run -p jitro-market-data-backend --bin export-instruments-snapshot -- \
//!   /path/to/instruments.duckdb /path/to/instruments_snapshot.parquet
//! ```

use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let src: PathBuf = args
        .next()
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("usage: export-instruments-snapshot <instruments.duckdb> <out.parquet>"))?;
    let dst: PathBuf = args
        .next()
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| anyhow::anyhow!("usage: export-instruments-snapshot <instruments.duckdb> <out.parquet>"))?;

    jitro_market_data_backend::instruments_snapshot::export_instruments_snapshot_parquet(&src, &dst)?;
    println!(
        "wrote {}",
        dst.display()
    );
    Ok(())
}
