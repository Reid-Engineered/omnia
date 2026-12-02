//! Asynchronous simulation interface over immutable circuit snapshots.

use std::sync::Arc;

use crate::{Analysis, CircuitIr, ProbeSpec, SampleRingProducer, SimError, SimResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EngineKind {
    Ngspice,
    RisC,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SimState {
    Idle,
    Running {
        sim_time_s: f64,
        progress: Option<f32>,
    },
    Paused {
        sim_time_s: f64,
    },
    Completed,
    Failed(SimError),
}

/// Starts work off the caller's thread using a read-only snapshot (SINV3).
pub trait SimEngine: Send + Sync {
    fn kind(&self) -> EngineKind;

    /// For live transient runs, ring index matches probe index. An empty ring list
    /// disables streaming.
    fn start(
        &self,
        ir: Arc<CircuitIr>,
        analysis: Analysis,
        probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<Box<dyn SimRunHandle>, SimError>;
}

pub trait SimRunHandle: Send {
    fn state(&self) -> SimState;
    fn pause(&self) -> Result<(), SimError>;
    fn resume(&self) -> Result<(), SimError>;
    fn cancel(&self);

    /// Waits for completion on the calling thread.
    fn wait(self: Box<Self>) -> Result<SimResult, SimError>;
}
