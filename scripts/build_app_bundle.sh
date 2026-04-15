#!/usr/bin/env bash
# Собирает macOS .app: оба бинарника в Contents/MacOS/, минимальный Info.plist.
# Запуск: из корня репо — workspaces/market-data/scripts/build_app_bundle.sh
# Или: cd workspaces/market-data && ./scripts/build_app_bundle.sh

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
MARKET_DATA_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
PROJECT_ROOT="$(cd "$MARKET_DATA_DIR/../.." && pwd)"
APP_NAME="Market Data Explorer"
APP_BUNDLE="$MARKET_DATA_DIR/$APP_NAME.app"
CONTENTS="$APP_BUNDLE/Contents"
MACOS="$CONTENTS/MacOS"

echo "📦 Building $APP_NAME.app"
echo "   Project root: $PROJECT_ROOT"
echo "   Output: $APP_BUNDLE"
echo ""

# DuckDB env для сборки (как в run.sh)
export DUCKDB_LIB_DIR="${DUCKDB_LIB_DIR:-}"
export DUCKDB_INCLUDE_DIR="${DUCKDB_INCLUDE_DIR:-}"
if [ -z "$DUCKDB_LIB_DIR" ]; then
    DUCKDB_PREFIX=$(brew --prefix duckdb 2>/dev/null || true)
    if [ -n "$DUCKDB_PREFIX" ] && [ -f "$DUCKDB_PREFIX/lib/libduckdb.dylib" ]; then
        export DUCKDB_LIB_DIR="$DUCKDB_PREFIX/lib"
        export DUCKDB_INCLUDE_DIR="$DUCKDB_PREFIX/include"
    else
        export DUCKDB_DOWNLOAD_LIB=1
    fi
fi

echo "📦 Building backend (release)..."
cd "$PROJECT_ROOT/workspaces/market-data/backend"
cargo build --release
echo ""

echo "📦 Building frontend (release)..."
cd "$PROJECT_ROOT/workspaces/market-data/frontend"
cargo build --release
echo ""

rm -rf "$APP_BUNDLE"
mkdir -p "$MACOS"

cp "$PROJECT_ROOT/workspaces/market-data/backend/target/release/market-data-backend" "$MACOS/"
cp "$PROJECT_ROOT/workspaces/market-data/frontend/target/release/market-data-explorer" "$MACOS/"

cat > "$CONTENTS/Info.plist" << 'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.jitro.market-data-explorer</string>
    <key>CFBundleName</key>
    <string>Market Data Explorer</string>
    <key>CFBundleDisplayName</key>
    <string>Market Data Explorer</string>
    <key>CFBundleExecutable</key>
    <string>market-data-explorer</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0.0</string>
    <key>CFBundleVersion</key>
    <string>1</string>
    <key>LSMinimumSystemVersion</key>
    <string>10.15</string>
</dict>
</plist>
PLIST

echo "✅ Created $APP_BUNDLE"
echo ""
echo "Запуск: open \"$APP_BUNDLE\""
echo "Данные: задайте MARKET_DATA_ARCHIVE_PATH или MARKET_DATA_DB_PATH перед открытием (или в окружении)."
echo "   Например: export MARKET_DATA_ARCHIVE_PATH=/path/to/archive && open \"$APP_BUNDLE\""
