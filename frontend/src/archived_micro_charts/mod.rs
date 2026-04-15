//! Слой VPVR, микропанелей (OFI/pressure/ликвидность/VPIN/tox), сценариев и pressure z-score.
//!
//! В стандартной сборке market-data explorer эти модули **не подключаются** к UI.
//! Чтобы вернуть отображение: `cargo build -p jitro-market-data-explorer --features archived_micro_charts`
//! и в коде снова вызвать API из `crate::archived_micro_charts` (см. `explorer.rs`, `candle_chart.rs`).

pub mod microstructure_panels;
pub mod microstructure_scenario;
pub mod vpvr;

pub use microstructure_panels::MicrostructurePanels;
pub use microstructure_scenario::{
    collect_window_pressures, evaluate_scenarios, render_scenario_bar,
};
