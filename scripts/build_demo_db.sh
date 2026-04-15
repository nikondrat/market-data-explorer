#!/usr/bin/env bash
# Собирает archive/market_data_demo.duckdb из scripts/create_demo_db.sql (через CLI DuckDB).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
OUT="${1:-$ROOT/archive/market_data_demo.duckdb}"

if ! command -v duckdb >/dev/null 2>&1; then
  echo "duckdb CLI not found. Install: brew install duckdb" >&2
  exit 1
fi

mkdir -p "$(dirname "$OUT")"
rm -f "$OUT"
duckdb "$OUT" < "$ROOT/scripts/create_demo_db.sql"
echo "Wrote $OUT"
