//! Instruments strip and floating frames (U1.7, U4.1, S3.3, S3.4).

pub mod bode;
pub mod layer;
pub mod multimeter;
pub mod scope;
pub mod strip;

pub use bode::{AcResult, BodeCursorReadout, BodeMarkers, BodePlotterView, BodePoint};
pub use layer::InstrumentLayer;
pub use multimeter::{FormattedReading, MultimeterMode, MultimeterReading, MultimeterView};
pub use scope::OscilloscopeView;
pub use strip::InstrumentStrip;
