//! Live simulation in the app (Milestone S3, `SD11`): the [`SimController`] state machine
//! behind the toolbar Run controls and the status-bar ERC indicator.
//!
//! Simulation never runs on the GPUI UI thread (`SINV1`, `D8`): the controller takes a
//! read-only document snapshot on the UI thread, then runs analysis selection, circuit
//! building, ERC, lowering, engine startup, `pause()`, and handle reaping on the
//! background executor, mirroring only lightweight state (phase, sim time, ERC summary)
//! back into `CommandState` and [`ErcBar`]. Toolbar or status updates therefore never
//! repaint `SheetView` (`UB3`).

pub mod controller;
pub mod erc_bar;
pub mod results_panel;
pub mod selftest;

pub use controller::{
    InstrumentBindings, InstrumentPort, ScopeStreamChannels, SimController, SimEvent, SimFailure,
    SimPhase, primary_instrument_part,
};
pub use erc_bar::{ErcBar, ErcBarEvent, ErcIssue, ErcSummary, erc_issues};
pub use results_panel::{
    AcSeries, MeasurementKind, MeasurementRow, OpLevel, PlotKind, PlotModel, RealSeries,
    ResultsPanel, ResultsPanelEvent, ResultsSyncPatch, ResultsTab, compute_measurements,
    export_csv,
};
pub use selftest::{SelfTestOverride, SelfTestStatus, run_selftest, run_selftest_with_engine};
