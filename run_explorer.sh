#!/usr/bin/env bash
# Сборка и запуск Explorer: демо-DuckDB из SQL, backend рядом с frontend, GUI.
# Не требует jitro/monorepo и parquet archive (в отличие от scripts/internal в корне jitro).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
cd "$ROOT"

info() { echo -e "\033[0;32m[INFO]\033[0m $1"; }

ARCHIVE_ROOT="$ROOT/archive"
# Реальные parquet (calculated_metrics) — приоритет; иначе синтетический DuckDB из SQL.
if [[ -n "$(find "$ARCHIVE_ROOT/calculated_metrics" -name '*.parquet' -print -quit 2>/dev/null)" ]]; then
  info "Данные: parquet archive ($ARCHIVE_ROOT)"
  export MARKET_DATA_ARCHIVE_PATH="$ARCHIVE_ROOT"
  unset MARKET_DATA_DB_PATH || true
else
  DEMO_DB="$ARCHIVE_ROOT/market_data_demo.duckdb"
  if [[ ! -f "$DEMO_DB" ]]; then
    info "Демо-база отсутствует — создаём из scripts/create_demo_db.sql"
    "$ROOT/scripts/build_demo_db.sh" "$DEMO_DB"
  fi
  export MARKET_DATA_DB_PATH="$DEMO_DB"
  unset MARKET_DATA_ARCHIVE_PATH || true
fi

if DUCKDB_PREFIX=$(brew --prefix duckdb 2>/dev/null); then
  export DUCKDB_LIB_DIR="${DUCKDB_LIB_DIR:-$DUCKDB_PREFIX/lib}"
  export DUCKDB_INCLUDE_DIR="${DUCKDB_INCLUDE_DIR:-$DUCKDB_PREFIX/include}"
fi

info "Сборка backend и frontend..."
cargo build --manifest-path "$ROOT/backend/Cargo.toml"
cargo build --manifest-path "$ROOT/frontend/Cargo.toml"

cp "$ROOT/backend/target/debug/market-data-backend" "$ROOT/frontend/target/debug/"

lsof -ti:8001 | xargs kill -9 2>/dev/null || true

info "Запуск Market Data Explorer..."
cd "$ROOT/frontend"
exec cargo run
