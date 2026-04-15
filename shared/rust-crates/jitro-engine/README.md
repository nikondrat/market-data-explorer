# jitro-engine

Shared engine primitives for jitro (book detectors, liquidity anchors, etc.).

## Liquidity anchors — persistence and data window (SP-02)

### Delivery choice: **B2** (offline pipeline / OLAP materialization)

**Rationale:** Matches the product spec: multi-day UI and strategy replay need the same historical anchor series. **B1** (in-memory / spike only) does not retain history across days for the chart. **B3** (live anchor service) adds operational complexity around restarts and consistency without replacing the need for reproducible offline materialization for backtest and audits.

Intermediate **B1** remains valid only as a short spike before the pipeline exists; it is **not** the first-ship persistence model for multi-day visualization.

### B2 row shape (columns 1:1 with serializable `LiquidityAnchor` + pipeline metadata)

Store enums as strings using the same `snake_case` names as `serde` on the Rust types (`instrument_class`, `side`, `state`, `sizing_confidence`). Nested `EvidenceCounts` is flattened into three scalar columns.

| Column | Type (logical) | Source |
|--------|----------------|--------|
| `anchor_id` | UUID | `LiquidityAnchor.anchor_id` |
| `ticker` | string | `LiquidityAnchor.ticker` |
| `instrument_class` | string | `LiquidityAnchor.instrument_class` |
| `anchor_schema_version` | u32 | `LiquidityAnchor.anchor_schema_version` |
| `price_center` | f64 | `LiquidityAnchor.price_center` |
| `price_half_width_ticks` | u32 | `LiquidityAnchor.price_half_width_ticks` |
| `side` | string | `LiquidityAnchor.side` |
| `first_seen_utc` | timestamp UTC | `LiquidityAnchor.first_seen_utc` |
| `last_touch_utc` | timestamp UTC | `LiquidityAnchor.last_touch_utc` |
| `score` | f64 | `LiquidityAnchor.score` |
| `state` | string | `LiquidityAnchor.state` |
| `wall_confirmations` | u32 | `LiquidityAnchor.evidence_counts.wall_confirmations` |
| `refill_cycles` | u32 | `LiquidityAnchor.evidence_counts.refill_cycles` |
| `price_rejection_count` | u32 | `LiquidityAnchor.evidence_counts.price_rejection_count` |
| `visible_qty_lots_at_center` | u64 | `LiquidityAnchor.visible_qty_lots_at_center` |
| `cum_visible_qty_lots_to_level` | u64 | `LiquidityAnchor.cum_visible_qty_lots_to_level` |
| `iceberg_refilled_lots_est_min` | u64 | `LiquidityAnchor.iceberg_refilled_lots_est_min` |
| `fillable_lots_cap` | u64 | `LiquidityAnchor.fillable_lots_cap` |
| `sizing_confidence` | string | `LiquidityAnchor.sizing_confidence` |
| `short_fillable_applicable` | bool | `LiquidityAnchor.short_fillable_applicable` |
| `ts_event_utc` | timestamp UTC | Event time of this row in the stream / aggregation bucket (causal time for the snapshot; not a replacement for `first_seen_utc` / `last_touch_utc`). |
| `run_id` | UUID or string | Idempotent pipeline run identifier (see below). |
| `pipeline_version` | string | Version of the market-data / anchor materialization job (e.g. git SHA or semver). |

### Idempotency

A re-run with the **same inputs** and the **same** `pipeline_version` and `anchor_schema_version` must produce the **same** logical result set.

**Dedup / primary key for materialized fact rows:** `(run_id, ticker, anchor_id, ts_event_utc)`.

`run_id` should be **deterministic** from the input manifest (input dataset identity + time range + config hash) together with `pipeline_version` and `anchor_schema_version`, so a repeated job either no-ops or overwrites identical rows. Loads should use `MERGE` / `INSERT … ON CONFLICT` / partition replace semantics appropriate to the warehouse (DuckDB / Parquet layout in `workspaces/market-data/backend` — implement in the pipeline step, not in this crate).

### API limits (design for SP-06; enforce there)

Default caps for the **anchors** HTTP API (tunable per deployment):

| Parameter | Proposed default | Notes |
|-----------|------------------|--------|
| `max_window_ms` | `604_800_000` (7 days) | Maximum `t1 - t0` for a single request. Stricter SLA (e.g. 3 days) is a product choice. |
| `max_anchors_per_response` | `10_000` | Hard ceiling on rows returned; combine with server-side top-K by `score` / time bucketing. |

**Privacy / load:** The anchors endpoint must **not** return raw 100 ms (or dense) **L2 book slices** over a multi-day window in the **same** response as anchor rows. Multi-day context is **aggregates and anchor DTOs only**; full book replay stays server-side or narrow live windows only.

### B1 scope note

If a deployment ships **only B1** (no materialized store), **multi-day anchor history in the UI is out of scope** until **B2** (or equivalent storage) exists.
