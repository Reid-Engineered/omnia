//! `omnia-sim-ngspice`: isolated worker-process `SimEngine` adapter over dynamically loaded
//! `libngspice` (`sim-plan.md` `SD1`, `SD2`, `SD5`, `SD12`, `SD13`, `SK2`, `SK11`, `SINV1`,
//! `SINV5`, `SINV7`).

mod engine;
mod error;
pub mod protocol;

pub use engine::{NgspiceConfig, NgspiceEngine, RELEASE_BUNDLE_SUBDIR, pid_is_alive};
pub use error::{WorkerErrorContext, map_worker_error};
