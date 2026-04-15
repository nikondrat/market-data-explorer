pub mod hf_engine;
pub mod data_loader;
pub mod market_recorder;
pub mod metrics_from_raw;
pub mod instrument;
pub mod book_detectors;
pub mod anchor_tracker;
pub mod anchor_sizing;

pub use anchor_sizing::{
    anchor_band_edges, apply_liquidity_anchor_sizing, cum_visible_qty_lots_to_level,
    fillable_lots_cap, iceberg_refilled_lots_est_min, lots_cap_from_rub_capacity,
    qty_to_lots_floor, sizing_confidence, visible_qty_lots_at_center, SizingConfidenceParams,
};

pub use anchor_tracker::{
    ANCHOR_SCHEMA_VERSION, AnchorSide, AnchorState, AnchorTouchKind, AnchorTracker,
    AnchorTrackerConfig, BookQualityFlags, EvidenceCounts, LiquidityAnchor,
    LiquidityAnchorSnapshotRow, LiquidityInstrumentClass, SizingConfidence,
    SNAPSHOT_LIQUIDITY_ANCHORS_TOP_K, liquidity_anchors_determinism_digest,
    observations_merge_same_anchor, stable_anchor_id,
};

pub use book_detectors::{
    BookSnapshot, TradeEvent, IcebergConfig, IcebergState, IcebergOutput,
    iceberg_step, SpoofingState, SpoofingOutput, spoofing_step,
};

pub use hf_engine::HFEngine;
pub use data_loader::{RustCandleLoader, CandleData, DataLoaderError};
pub use market_recorder::{
    MarketRecorder, MarketDataRow, MarketRecorderError, PrecomputedMetricsRow,
    load_market_data_from_archive, load_all_metrics_from_archive,
    list_tickers_in_range_from_archive,
    MarketDataSource, MarketDataSourceKind, ArchiveMarketSource,
};
pub use metrics_from_raw::{MetricsRow, CandleRow, load_metrics, load_metrics_overview, filter_rows, METRICS_ROW_COLUMNS};
pub use instrument::{
    Instrument, InstrumentRegistry, InstrumentType, RelationshipType,
    ensure_instruments_db, load_tickers_by_preset, write_instruments_to_db,
};
