//! Intel HEX firmware image loader contract (`MC2.1`, `MCD2`, `MCK1`, `MCTC2`).
//!
//! `MC1.0` defines only the error contract, trait boundary and a stub entry point that returns
//! [`ImageError::NotImplemented`]. `MC2.1` owns the full Intel HEX implementation and tests.

use std::fmt;

use crate::types::{FLASH_SIZE_BYTES, FlashByteAddr, FlashImage, MAX_HEX_INPUT_BYTES};

/// Errors returned by Intel HEX validation and loading (`MCD2`, `MCK1`, `MCTC2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageError {
    /// Input text exceeds [`MAX_HEX_INPUT_BYTES`] (256 KiB).
    InputTooLarge { bytes: usize, limit: usize },
    /// Malformed syntax on a specific 1-based line.
    InvalidSyntax { line: usize, reason: String },
    /// Declared record byte count does not match line length.
    InvalidRecordLength {
        line: usize,
        expected: usize,
        got: usize,
    },
    /// Record checksum mismatch.
    InvalidChecksum { line: usize, expected: u8, got: u8 },
    /// Unsupported Intel HEX record type.
    UnsupportedRecordType { line: usize, record_type: u8 },
    /// Record appeared after the EOF (`0x01`) record.
    RecordAfterEof { line: usize },
    /// Input ended without an EOF (`0x01`) record.
    MissingEof,
    /// Record address computation overflowed 32-bit byte address space.
    AddressOverflow { line: usize },
    /// Data record targets bytes outside `0..FLASH_SIZE_BYTES` (32 KiB).
    OutOfRange {
        line: usize,
        start_byte_addr: u32,
        len: usize,
        flash_size: usize,
    },
    /// Two data records write to the same flash byte address.
    Overlap {
        line: usize,
        byte_addr: FlashByteAddr,
    },
    /// Normalized image does not contain a reset vector at byte address `0x0000..0x0002`.
    MissingResetVector,
    /// Stub placeholder until `MC2.1` implements the Intel HEX loader.
    NotImplemented,
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InputTooLarge { bytes, limit } => {
                write!(
                    f,
                    "HEX input size {bytes} exceeds MCK1 limit of {limit} bytes"
                )
            }
            Self::InvalidSyntax { line, reason } => write!(f, "line {line}: {reason}"),
            Self::InvalidRecordLength {
                line,
                expected,
                got,
            } => write!(
                f,
                "line {line}: invalid record length (expected {expected} bytes, got {got})"
            ),
            Self::InvalidChecksum {
                line,
                expected,
                got,
            } => write!(
                f,
                "line {line}: checksum mismatch (expected 0x{expected:02X}, got 0x{got:02X})"
            ),
            Self::UnsupportedRecordType { line, record_type } => {
                write!(
                    f,
                    "line {line}: unsupported HEX record type 0x{record_type:02X}"
                )
            }
            Self::RecordAfterEof { line } => {
                write!(f, "line {line}: unexpected record after EOF")
            }
            Self::MissingEof => f.write_str("missing Intel HEX EOF record"),
            Self::AddressOverflow { line } => {
                write!(f, "line {line}: flash byte address overflow")
            }
            Self::OutOfRange {
                line,
                start_byte_addr,
                len,
                flash_size,
            } => write!(
                f,
                "line {line}: write of {len} byte(s) at flash byte address 0x{start_byte_addr:04X} exceeds {flash_size}-byte flash"
            ),
            Self::Overlap { line, byte_addr } => {
                write!(f, "line {line}: overlapping write at {byte_addr}")
            }
            Self::MissingResetVector => {
                f.write_str("missing reset vector at flash byte address 0x0000..0x0002")
            }
            Self::NotImplemented => {
                f.write_str("Intel HEX loader is not implemented yet (scheduled in MC2.1)")
            }
        }
    }
}

impl std::error::Error for ImageError {}

/// Contract trait implemented by the `MC2.1` Intel HEX loader.
pub trait HexImageLoader {
    /// Parses, validates and normalizes Intel HEX text into a gap-filled [`FlashImage`].
    fn load_intel_hex(&self, input: &str) -> Result<FlashImage, ImageError>;
}

/// Validates and loads an Intel HEX firmware image.
///
/// Stub in `MC1.0`: always returns [`ImageError::NotImplemented`] (implemented by `MC2.1`).
/// Checks [`MAX_HEX_INPUT_BYTES`] and [`FLASH_SIZE_BYTES`] contract references so callers handle
/// bounded errors explicitly.
pub fn load_intel_hex(input: &str) -> Result<FlashImage, ImageError> {
    if input.len() > MAX_HEX_INPUT_BYTES {
        return Err(ImageError::InputTooLarge {
            bytes: input.len(),
            limit: MAX_HEX_INPUT_BYTES,
        });
    }
    let _ = FLASH_SIZE_BYTES;
    Err(ImageError::NotImplemented)
}
