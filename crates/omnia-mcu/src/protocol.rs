//! Bounded worker IPC framing contract (`MC2.0`, `MCD3`, `MCK2`, `HF1`).
//!
//! `MC1.0` defines only the version constant, message enums, error types, trait boundary and stub
//! codec functions that return [`ProtocolError::NotImplemented`]. `MC2.0` owns the wire codec and
//! frame-boundary tests; `MC2.2` owns worker process launch and peer checks.

use std::fmt;

use crate::types::{
    AvrPort, MAX_IPC_REPLY_BYTES, MAX_IPC_REQUEST_BYTES, McuFault, McuRunRequest, RunId,
    StopReason, TraceRow,
};

/// Wire protocol version for host ↔ worker IPC (`MCD3`, `MCK2`).
pub const PROTOCOL_VERSION: u16 = 1;

/// Host → worker messages (`MCD3`, `MCK2`).
///
/// Carries no project paths or document mutation API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerRequest {
    StartRun(Box<McuRunRequest>),
    Pause { run_id: RunId },
    Resume { run_id: RunId },
    Cancel { run_id: RunId },
    Shutdown,
}

/// Worker → host replies (`MCD3`, `MCK2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerReply {
    Ready {
        protocol_version: u16,
        core_version: String,
    },
    TraceBatch {
        run_id: RunId,
        rows: Vec<TraceRow>,
    },
    InputDiagnostic {
        run_id: RunId,
        port: AvrPort,
        mask: u8,
        cycle: u64,
    },
    Paused {
        run_id: RunId,
        cycle: u64,
    },
    Resumed {
        run_id: RunId,
        cycle: u64,
    },
    Finished {
        run_id: RunId,
        cycles: u64,
        stop_reason: StopReason,
    },
    Fault {
        run_id: RunId,
        fault: McuFault,
    },
    Cancelled {
        run_id: RunId,
        cycle: u64,
    },
}

/// Errors returned by bounded worker IPC framing (`MC2.0`, `MCK2`).
#[derive(Debug)]
pub enum ProtocolError {
    /// Frame carries an unsupported protocol version.
    UnsupportedVersion { got: u16, expected: u16 },
    /// Request frame exceeds [`MAX_IPC_REQUEST_BYTES`] (64 KiB).
    RequestTooLarge { len: usize, limit: usize },
    /// Reply frame exceeds [`MAX_IPC_REPLY_BYTES`] (2 MiB).
    ReplyTooLarge { len: usize, limit: usize },
    /// Declared frame or field length is invalid.
    MalformedLength { message: String },
    /// Input ended before the full frame could be decoded.
    TruncatedFrame,
    /// Unknown message tag byte.
    InvalidTag(u8),
    /// Frame payload violated message or type invariants.
    InvalidPayload { message: String },
    /// Underlying I/O error.
    Io(std::io::Error),
    /// Stub placeholder until `MC2.0` implements the wire codec.
    NotImplemented,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion { got, expected } => {
                write!(
                    f,
                    "unsupported protocol version {got} (expected {expected})"
                )
            }
            Self::RequestTooLarge { len, limit } => {
                write!(f, "IPC request size {len} exceeds limit of {limit} bytes")
            }
            Self::ReplyTooLarge { len, limit } => {
                write!(f, "IPC reply size {len} exceeds limit of {limit} bytes")
            }
            Self::MalformedLength { message } => write!(f, "malformed IPC length: {message}"),
            Self::TruncatedFrame => f.write_str("truncated IPC frame"),
            Self::InvalidTag(tag) => write!(f, "invalid IPC message tag 0x{tag:02X}"),
            Self::InvalidPayload { message } => write!(f, "invalid IPC payload: {message}"),
            Self::Io(err) => write!(f, "IPC I/O error: {err}"),
            Self::NotImplemented => {
                f.write_str("worker IPC codec is not implemented yet (scheduled in MC2.0)")
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

/// Contract trait implemented by the `MC2.0` bounded binary IPC codec.
pub trait ProtocolCodec {
    fn encode_request(
        &self,
        request: &WorkerRequest,
        out: &mut Vec<u8>,
    ) -> Result<(), ProtocolError>;
    fn decode_request(&self, bytes: &[u8]) -> Result<WorkerRequest, ProtocolError>;
    fn encode_reply(&self, reply: &WorkerReply, out: &mut Vec<u8>) -> Result<(), ProtocolError>;
    fn decode_reply(&self, bytes: &[u8]) -> Result<WorkerReply, ProtocolError>;
}

/// Encodes a [`WorkerRequest`] within [`MAX_IPC_REQUEST_BYTES`].
///
/// Stub in `MC1.0`: always returns [`ProtocolError::NotImplemented`] (implemented by `MC2.0`).
pub fn encode_request(_request: &WorkerRequest, _out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    Err(ProtocolError::NotImplemented)
}

/// Decodes a [`WorkerRequest`] rejecting frames larger than [`MAX_IPC_REQUEST_BYTES`] before
/// allocation.
///
/// Stub in `MC1.0`: returns [`ProtocolError::RequestTooLarge`] when oversized and otherwise
/// [`ProtocolError::NotImplemented`] (implemented by `MC2.0`).
pub fn decode_request(bytes: &[u8]) -> Result<WorkerRequest, ProtocolError> {
    if bytes.len() > MAX_IPC_REQUEST_BYTES {
        return Err(ProtocolError::RequestTooLarge {
            len: bytes.len(),
            limit: MAX_IPC_REQUEST_BYTES,
        });
    }
    Err(ProtocolError::NotImplemented)
}

/// Encodes a [`WorkerReply`] within [`MAX_IPC_REPLY_BYTES`].
///
/// Stub in `MC1.0`: always returns [`ProtocolError::NotImplemented`] (implemented by `MC2.0`).
pub fn encode_reply(_reply: &WorkerReply, _out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    Err(ProtocolError::NotImplemented)
}

/// Decodes a [`WorkerReply`] rejecting frames larger than [`MAX_IPC_REPLY_BYTES`] before
/// allocation.
///
/// Stub in `MC1.0`: returns [`ProtocolError::ReplyTooLarge`] when oversized and otherwise
/// [`ProtocolError::NotImplemented`] (implemented by `MC2.0`).
pub fn decode_reply(bytes: &[u8]) -> Result<WorkerReply, ProtocolError> {
    if bytes.len() > MAX_IPC_REPLY_BYTES {
        return Err(ProtocolError::ReplyTooLarge {
            len: bytes.len(),
            limit: MAX_IPC_REPLY_BYTES,
        });
    }
    Err(ProtocolError::NotImplemented)
}
