//! Live simulation in the app (Milestone S3, `SD11`): the [`SimController`] state machine
//! behind the toolbar Run controls and the status-bar ERC indicator.
//!
//! Simulation never runs on the GPUI UI thread (`SINV1`, `D8`): the controller forks the
//! document, runs ERC and lowering on the background executor, and only mirrors state
//! (phase, sim time, ERC summary) back into `CommandState` and [`ErcBar`]. Toolbar or
//! status updates therefore never repaint `SheetView` (`UB3`).

pub mod controller;
pub mod erc_bar;

pub use controller::{SimController, SimEvent, SimPhase};
pub use erc_bar::{ErcBar, ErcBarEvent, ErcSummary};
