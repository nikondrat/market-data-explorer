# ==============================================================================
# Jitro Market Data Backend - Dockerfile
# ==============================================================================

FROM rust:1.88-slim AS builder
WORKDIR /app

# Install build dependencies
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    libzmq3-dev \
    cmake \
    g++ \
    curl \
    unzip \
    liblua5.4-dev \
    python3-dev \
    && curl -L https://github.com/duckdb/duckdb/releases/download/v1.4.0/libduckdb-linux-amd64.zip -o /tmp/libduckdb.zip \
    && unzip -j /tmp/libduckdb.zip libduckdb.so -d /usr/local/lib/ \
    && curl -L https://raw.githubusercontent.com/duckdb/duckdb/v1.4.0/src/include/duckdb.h -o /usr/local/include/duckdb.h \
    && ldconfig \
    && mkdir -p /usr/local/lib/pkgconfig \
    && echo "prefix=/usr/local\nexec_prefix=\${prefix}\nlibdir=\${exec_prefix}/lib\nincludedir=\${prefix}/include\n\nName: duckdb\nDescription: DuckDB database engine\nVersion: 1.4.0\nLibs: -L\${libdir} -lduckdb\nCflags: -I\${includedir}" > /usr/local/lib/pkgconfig/duckdb.pc \
    && rm /tmp/libduckdb.zip \
    && rm -rf /var/lib/apt/lists/*

# Copy source code
COPY ./rust ./rust
COPY ./workspaces/market-data ./workspaces/market-data
COPY ./workspaces/radar ./workspaces/radar
COPY ./workspaces/shared ./workspaces/shared

# Build optimization flags
ENV CARGO_BUILD_JOBS=4
ENV RUSTFLAGS="-C target-cpu=x86-64-v3"
ENV DUCKDB_LIB_DIR=/usr/local/lib

# Build market-data-backend
# Unique cache target to avoid lock contention during parallel build
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/workspace/market-data-target \
    cd workspaces/market-data/backend && \
    CARGO_TARGET_DIR=/workspace/market-data-target \
    cargo build --release --bin market-data-backend && \
    strip /workspace/market-data-target/release/market-data-backend && \
    cp /workspace/market-data-target/release/market-data-backend /app/market-data-backend

# Stage 2: Runtime
FROM debian:bookworm-slim
WORKDIR /app

RUN apt-get update && apt-get install -y \
    libssl3 \
    libzmq5 \
    liblua5.4-0 \
    ca-certificates \
    curl \
    unzip \
    python3 \
    rsync \
    && curl -L https://github.com/duckdb/duckdb/releases/download/v1.4.0/duckdb_cli-linux-amd64.zip -o duckdb.zip \
    && unzip duckdb.zip -d /usr/local/bin \
    && rm duckdb.zip \
    && apt-get purge -y curl unzip \
    && apt-get autoremove -y \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /usr/local/lib/libduckdb.so /usr/local/lib/
RUN ldconfig

COPY --from=builder /app/market-data-backend .

RUN mkdir -p /data /data/archive

ENV SERVER_HOST=0.0.0.0
ENV SERVER_PORT=8001
ENV MARKET_DATA_JITRO_ROOT=/app
EXPOSE 8001
CMD ["./market-data-backend"]
