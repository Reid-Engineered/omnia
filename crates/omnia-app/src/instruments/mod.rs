//! Instruments strip and floating frames (U1.7, U4.1, S3.3, S3.4).

pub mod bode;
pub mod layer;
pub mod multimeter;
pub mod scope;
pub mod strip;

pub use bode::{
    AcResult, BodeCursorReadout, BodeMarkers, BodePlotterView, BodePoint,
    compute_ac_samples_from_result, compute_transfer_from_result,
};
pub use layer::{InstrumentLayer, InstrumentLayerEvent};
pub use multimeter::{
    FormattedReading, MultimeterEvent, MultimeterInputConfig, MultimeterMode, MultimeterReading,
    MultimeterView, compute_current_reading_from_result, compute_diff_reading_from_result,
    compute_ohmmeter_reading_from_voltage, compute_reading_from_result, format_input_resistance,
};
pub use scope::OscilloscopeView;
pub use strip::InstrumentStrip;
