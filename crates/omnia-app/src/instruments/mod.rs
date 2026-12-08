//! Instruments strip and floating frames (U1.7, U4.1, S3.3).

pub mod layer;
pub mod scope;
pub mod strip;

pub use layer::InstrumentLayer;
pub use scope::OscilloscopeView;
pub use strip::InstrumentStrip;
