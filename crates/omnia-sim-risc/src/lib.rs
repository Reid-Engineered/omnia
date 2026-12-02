//! GPUI-free `SimEngine` adapter over the pinned `risc-c` pure-Rust SPICE engine (`S1.5`,
//! `SD1`, `SD2`, `SD6`, `SD13`, `SINV1`, `SINV5`, `SINV7`).

pub mod engine;
pub mod error;

pub use engine::RiscEngine;
pub use error::{map_core_error, map_run_error};
