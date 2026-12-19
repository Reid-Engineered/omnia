//! GPUI-free shared contracts for ATmega328P MCU support (`MC1.0`, `MCD1`–`MCD4`, `MCK1`, `MCK2`,
//! `MCINV1`, `MCINV2`, `SINV1`, `INV12`).
//!
//! This crate defines the canonical profile, pin, flash-image, digital-topology, bounded run
//! request, trace-row, event, stop-reason and fault contracts plus stub module boundaries for
//! parallel implementation by `MC1.2` ([`topology`]), `MC2.0` ([`protocol`]) and `MC2.1`
//! ([`image`]). It contains no executable AVR core (`avr-emulator` belongs to `MC2.2`).

pub mod image;
pub mod protocol;
pub mod topology;
pub mod types;

pub use image::{HexImageLoader, ImageError, load_intel_hex};
pub use protocol::{
    PROTOCOL_VERSION, ProtocolCodec, ProtocolError, WorkerReply, WorkerRequest, decode_reply,
    decode_request, encode_reply, encode_request,
};
pub use topology::{
    TopologyDiagnostic, TopologyError, TopologyIssueKind, TopologyValidator,
    validate_digital_topology,
};
pub use types::{
    ATMEGA328P_CATALOG_KEY, ATMEGA328P_DIP28_PINS, ATMEGA328P_DIP28_PROFILE_ID, ATMEGA328P_RAMEND,
    AddressError, AvrPcWordAddr, AvrPort, CANCEL_CHECK_INTERVAL_CYCLES, DEFAULT_CLOCK_HZ,
    DEFAULT_MAX_CYCLES, DIP28_PIN_COUNT, DigitalDrive, DigitalDriver, DigitalLevel, DigitalNet,
    DigitalNetKey, DigitalTopology, Dip28PinSpec, DocSnapshotRef, FLASH_DIGEST_BYTES,
    FLASH_GAP_FILL, FLASH_SIZE_BYTES, FlashByteAddr, FlashDigest, FlashImage, FlashImageError,
    MAX_CYCLES, MAX_HEX_INPUT_BYTES, MAX_IPC_REPLY_BYTES, MAX_IPC_REQUEST_BYTES, MAX_TRACE_CHANGES,
    McuEvent, McuFault, McuProfileRef, McuRunRequest, McuRunResult, NetPinEndpoint, PhysicalPin,
    PinBinding, PinError, PortPin, PreviewPinMode, RequestValidationError, RunId, RunMetadata,
    SUPPLY_VOLTAGE_MV, StaticPinRole, StopReason, TRACE_ROW_BYTES, TraceRow, TraceRowError,
    TraceSelection, dip28_pin_for_port, dip28_pin_spec, resolve_net_level,
};
