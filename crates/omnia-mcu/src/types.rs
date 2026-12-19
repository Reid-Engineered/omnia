//! Canonical MCU constants and contract types (`MCD1`–`MCD4`, `MCK1`, `MCK2`, `MCINV1`,
//! `MCINV2`, `MCQ1`–`MCQ3`, `HF1`).

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fmt,
};

use omnia_circuit::CircuitKey;
use omnia_doc::{DocLineage, PartId, SymbolId};
use sha2::{Digest, Sha256};

// ---------------------------------------------------------------------------
// MCK1 · Firmware image limits and defaults
// ---------------------------------------------------------------------------

/// `MCK1`: maximum accepted Intel HEX input size (256 KiB).
pub const MAX_HEX_INPUT_BYTES: usize = 256 * 1024;
/// `MCK1`: ATmega328P flash memory size (32 KiB).
pub const FLASH_SIZE_BYTES: usize = 32 * 1024;
/// `MCK1`: gap-fill byte for unwritten flash locations.
pub const FLASH_GAP_FILL: u8 = 0xFF;
/// `MCK1`: byte length of the SHA-256 digest of the normalized flash image.
pub const FLASH_DIGEST_BYTES: usize = 32;

// ---------------------------------------------------------------------------
// MCK2 · Execution, trace and worker IPC caps (approved at HF1, 2026-12-18)
// ---------------------------------------------------------------------------

/// `MCK2` / `MCQ1`: ideal fixed CPU clock frequency (1 MHz).
pub const DEFAULT_CLOCK_HZ: u64 = 1_000_000;
/// `MCK2`: default run duration in CPU cycles (100 cycles = 100 µs at 1 MHz).
pub const DEFAULT_MAX_CYCLES: u64 = 100;
/// `MCK2`: hard upper bound on CPU cycles per run (10,000,000 cycles).
pub const MAX_CYCLES: u64 = 10_000_000;
/// `MCK2`: hard upper bound on recorded pin changes per run (100,000 changes).
pub const MAX_TRACE_CHANGES: usize = 100_000;
/// `MCK2` (HF1): maximum worker IPC request payload size (64 KiB).
pub const MAX_IPC_REQUEST_BYTES: usize = 64 * 1024;
/// `MCK2` (HF1): maximum worker IPC reply payload size (2 MiB).
pub const MAX_IPC_REPLY_BYTES: usize = 2 * 1024 * 1024;
/// `MCK2` (HF1): fixed binary trace row size (`u64` cycle + `u32` net key + `u8` pin + `u8` state).
pub const TRACE_ROW_BYTES: usize = 14;
/// `MCK2`: maximum cycle interval between cooperative cancellation checks.
pub const CANCEL_CHECK_INTERVAL_CYCLES: u64 = 1_024;

// ---------------------------------------------------------------------------
// MCD1 / MCD4 / HF1 · Target profile constants
// ---------------------------------------------------------------------------

/// Canonical profile identifier for the 28-pin DIP ATmega328P at fixed 1 MHz (`MCD1`, `MCQ1`).
pub const ATMEGA328P_DIP28_PROFILE_ID: &str = "atmega328p-dip28-1mhz-v1";
/// Generic catalog key proposed for the 28-pin DIP microcontroller (`MCD1`).
pub const ATMEGA328P_CATALOG_KEY: &str = "mcu-8-dip28";
/// Physical pin count of the DIP-28 package (`MCD1`).
pub const DIP28_PIN_COUNT: u8 = 28;
/// Initial stack pointer (`RAMEND`) required at reset on ATmega328P (`HF1` condition 3).
pub const ATMEGA328P_RAMEND: u16 = 0x08FF;
/// Ideal supply rail voltage in millivolts required on `VCC` and `AVCC` (`MCD4`).
pub const SUPPLY_VOLTAGE_MV: u32 = 5_000;

// ---------------------------------------------------------------------------
// Address types (MCK1: distinct flash byte address vs AVR PC word address)
// ---------------------------------------------------------------------------

/// Errors produced when constructing or converting AVR flash/PC addresses (`MCK1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddressError {
    /// Flash byte address is outside `0..FLASH_SIZE_BYTES`.
    ByteOutOfRange { addr: u32 },
    /// AVR program-counter word address is outside `0..(FLASH_SIZE_BYTES / 2)`.
    WordOutOfRange { word: u16 },
    /// Byte address is odd and cannot be converted losslessly to a 16-bit word PC.
    UnalignedByteAddress { addr: u32 },
    /// Address arithmetic overflowed.
    Overflow,
}

impl fmt::Display for AddressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ByteOutOfRange { addr } => write!(
                f,
                "flash byte address 0x{addr:04X} is out of range (max 0x{:04X})",
                FLASH_SIZE_BYTES - 1
            ),
            Self::WordOutOfRange { word } => write!(
                f,
                "AVR PC word address 0x{word:04X} is out of range (max 0x{:04X})",
                (FLASH_SIZE_BYTES / 2) - 1
            ),
            Self::UnalignedByteAddress { addr } => {
                write!(
                    f,
                    "flash byte address 0x{addr:04X} is not 16-bit word-aligned"
                )
            }
            Self::Overflow => f.write_str("flash address arithmetic overflow"),
        }
    }
}

impl std::error::Error for AddressError {}

/// Byte offset inside the 32 KiB ATmega328P flash space (`0..0x8000`).
///
/// Intentionally distinct from [`AvrPcWordAddr`] (`MCK1`): no `From` conversion exists in either
/// direction so byte and word addresses cannot be conflated silently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FlashByteAddr(u32);

impl FlashByteAddr {
    /// Validates and constructs a flash byte address in `0..FLASH_SIZE_BYTES`.
    pub const fn new(addr: u32) -> Result<Self, AddressError> {
        if (addr as usize) < FLASH_SIZE_BYTES {
            Ok(Self(addr))
        } else {
            Err(AddressError::ByteOutOfRange { addr })
        }
    }

    /// Raw byte address.
    #[inline]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// Converts an even flash byte address to an AVR word program counter.
    pub const fn to_pc_word(self) -> Result<AvrPcWordAddr, AddressError> {
        if !self.0.is_multiple_of(2) {
            return Err(AddressError::UnalignedByteAddress { addr: self.0 });
        }
        Ok(AvrPcWordAddr((self.0 / 2) as u16))
    }

    /// Checked addition within the flash byte address space.
    pub const fn checked_add(self, delta: u32) -> Result<Self, AddressError> {
        match self.0.checked_add(delta) {
            Some(next) => Self::new(next),
            None => Err(AddressError::Overflow),
        }
    }
}

impl fmt::Display for FlashByteAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "flash:0x{:04X}", self.0)
    }
}

/// 16-bit word address used by the AVR program counter (`0..0x4000`).
///
/// Intentionally distinct from [`FlashByteAddr`] (`MCK1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AvrPcWordAddr(u16);

impl AvrPcWordAddr {
    /// Validates and constructs an AVR word PC address in `0..(FLASH_SIZE_BYTES / 2)`.
    pub const fn new(word: u16) -> Result<Self, AddressError> {
        if (word as usize) * 2 < FLASH_SIZE_BYTES {
            Ok(Self(word))
        } else {
            Err(AddressError::WordOutOfRange { word })
        }
    }

    /// Raw word address.
    #[inline]
    pub const fn raw(self) -> u16 {
        self.0
    }

    /// Converts this word PC address to its starting flash byte address (`word * 2`).
    #[inline]
    pub const fn to_byte_addr(self) -> FlashByteAddr {
        FlashByteAddr((self.0 as u32) * 2)
    }
}

impl fmt::Display for AvrPcWordAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pc:0x{:04X}", self.0)
    }
}

// ---------------------------------------------------------------------------
// Flash digest & normalized image (MCK1)
// ---------------------------------------------------------------------------

/// SHA-256 digest of a normalized [`FLASH_SIZE_BYTES`] flash image (`MCK1`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FlashDigest(pub [u8; FLASH_DIGEST_BYTES]);

impl FlashDigest {
    /// Computes the SHA-256 digest of `bytes`.
    pub fn of_bytes(bytes: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let digest = hasher.finalize();
        let mut out = [0u8; FLASH_DIGEST_BYTES];
        out.copy_from_slice(&digest);
        Self(out)
    }

    /// Returns the raw digest bytes.
    #[inline]
    pub const fn as_bytes(&self) -> &[u8; FLASH_DIGEST_BYTES] {
        &self.0
    }

    /// Formats the digest as 64 lowercase hexadecimal characters.
    pub fn to_hex_lower(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(FLASH_DIGEST_BYTES * 2);
        for &b in &self.0 {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
        out
    }
}

impl fmt::Debug for FlashDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FlashDigest({})", self.to_hex_lower())
    }
}

impl fmt::Display for FlashDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex_lower())
    }
}

/// Errors produced when building a normalized [`FlashImage`] directly from raw bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlashImageError {
    /// Input exceeds [`FLASH_SIZE_BYTES`].
    ExceedsFlashSize { len: usize, limit: usize },
}

impl fmt::Display for FlashImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExceedsFlashSize { len, limit } => {
                write!(f, "flash image size {len} exceeds {limit} bytes")
            }
        }
    }
}

impl std::error::Error for FlashImageError {}

/// Normalized, gap-filled (`0xFF`) ATmega328P flash image with its SHA-256 digest (`MCK1`).
#[derive(Clone, PartialEq, Eq)]
pub struct FlashImage {
    bytes: Box<[u8; FLASH_SIZE_BYTES]>,
    digest: FlashDigest,
}

impl FlashImage {
    /// Constructs a normalized flash image from an exact 32 KiB buffer.
    pub fn from_exact_bytes(bytes: Box<[u8; FLASH_SIZE_BYTES]>) -> Self {
        let digest = FlashDigest::of_bytes(bytes.as_slice());
        Self { bytes, digest }
    }

    /// Constructs a normalized flash image from a slice up to [`FLASH_SIZE_BYTES`], filling
    /// remaining bytes with [`FLASH_GAP_FILL`] (`0xFF`).
    pub fn from_padded_bytes(src: &[u8]) -> Result<Self, FlashImageError> {
        if src.len() > FLASH_SIZE_BYTES {
            return Err(FlashImageError::ExceedsFlashSize {
                len: src.len(),
                limit: FLASH_SIZE_BYTES,
            });
        }
        let mut buf = vec![FLASH_GAP_FILL; FLASH_SIZE_BYTES];
        buf[..src.len()].copy_from_slice(src);
        let bytes: Box<[u8; FLASH_SIZE_BYTES]> = buf
            .into_boxed_slice()
            .try_into()
            .expect("length is exactly FLASH_SIZE_BYTES");
        Ok(Self::from_exact_bytes(bytes))
    }

    /// Returns a blank image filled with [`FLASH_GAP_FILL`] (`0xFF`).
    pub fn blank() -> Self {
        Self::from_padded_bytes(&[]).expect("empty slice fits in flash")
    }

    /// Normalized 32 KiB flash contents.
    #[inline]
    pub fn as_bytes(&self) -> &[u8; FLASH_SIZE_BYTES] {
        &self.bytes
    }

    /// SHA-256 digest of [`Self::as_bytes`].
    #[inline]
    pub const fn digest(&self) -> FlashDigest {
        self.digest
    }

    /// Reads one byte at a validated flash byte address.
    #[inline]
    pub fn byte_at(&self, addr: FlashByteAddr) -> u8 {
        self.bytes[addr.raw() as usize]
    }

    /// Reads one little-endian 16-bit AVR instruction word at a validated PC word address.
    #[inline]
    pub fn word_at(&self, pc: AvrPcWordAddr) -> u16 {
        let base = pc.to_byte_addr().raw() as usize;
        u16::from_le_bytes([self.bytes[base], self.bytes[base + 1]])
    }
}

impl fmt::Debug for FlashImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FlashImage")
            .field("size", &FLASH_SIZE_BYTES)
            .field("digest", &self.digest)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// MCD1 · Profile and ATmega328P DIP-28 pin identity
// ---------------------------------------------------------------------------

/// Validation error for [`PhysicalPin`] or [`PortPin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinError {
    /// Physical pin number is outside `1..=DIP28_PIN_COUNT`.
    InvalidPhysicalPin(u8),
    /// Port bit index is outside `0..=7`.
    InvalidPortBit(u8),
}

impl fmt::Display for PinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPhysicalPin(pin) => {
                write!(f, "physical pin {pin} is outside 1..={DIP28_PIN_COUNT}")
            }
            Self::InvalidPortBit(bit) => write!(f, "AVR port bit {bit} is outside 0..=7"),
        }
    }
}

impl std::error::Error for PinError {}

/// Physical package pin number on the ATmega328P DIP-28 (`1..=28`, `MCD1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PhysicalPin(u8);

impl PhysicalPin {
    /// Validates and constructs a DIP-28 physical pin in `1..=28`.
    pub const fn new(pin: u8) -> Result<Self, PinError> {
        if pin >= 1 && pin <= DIP28_PIN_COUNT {
            Ok(Self(pin))
        } else {
            Err(PinError::InvalidPhysicalPin(pin))
        }
    }

    /// Raw 1-based physical pin number (`1..=28`).
    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }
}

impl fmt::Display for PhysicalPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pin {}", self.0)
    }
}

/// ATmega328P digital I/O port letter (`MCD1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum AvrPort {
    Pb = 0,
    Pc = 1,
    Pd = 2,
}

impl AvrPort {
    /// Encodes the port to its wire byte.
    #[inline]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a port wire byte.
    #[inline]
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Pb),
            1 => Some(Self::Pc),
            2 => Some(Self::Pd),
            _ => None,
        }
    }
}

impl fmt::Display for AvrPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pb => "PB",
            Self::Pc => "PC",
            Self::Pd => "PD",
        })
    }
}

/// Port and bit address (`PB0`..`PB7`, `PC0`..`PC6`, `PD0`..`PD7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PortPin {
    pub port: AvrPort,
    bit: u8,
}

impl PortPin {
    /// Validates and constructs a port/bit coordinate with `bit <= 7`.
    pub const fn new(port: AvrPort, bit: u8) -> Result<Self, PinError> {
        if bit <= 7 {
            Ok(Self { port, bit })
        } else {
            Err(PinError::InvalidPortBit(bit))
        }
    }

    /// Bit position within the 8-bit port (`0..=7`).
    #[inline]
    pub const fn bit(self) -> u8 {
        self.bit
    }
}

impl fmt::Display for PortPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.port, self.bit)
    }
}

/// Static electrical role in the embedded part definition (`MCD1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StaticPinRole {
    Input,
    Bidir,
    Power,
    Ground,
    PassiveRef,
}

/// Role enforced by the digital preview preflight (`MCD1`, `MCD4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PreviewPinMode {
    Gpio,
    ResetInput,
    Power,
    Ground,
    ReservedClock,
    UnusedRef,
}

/// One row of the canonical ATmega328P DIP-28 pin table (`MCD1`, DS40002061B).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dip28PinSpec {
    pub physical: PhysicalPin,
    pub label: &'static str,
    pub port_pin: Option<PortPin>,
    pub static_role: StaticPinRole,
    pub preview_mode: PreviewPinMode,
}

const fn spec(
    pin: u8,
    label: &'static str,
    port_pin: Option<(AvrPort, u8)>,
    static_role: StaticPinRole,
    preview_mode: PreviewPinMode,
) -> Dip28PinSpec {
    let port_pin = match port_pin {
        Some((port, bit)) => Some(PortPin { port, bit }),
        None => None,
    };
    Dip28PinSpec {
        physical: PhysicalPin(pin),
        label,
        port_pin,
        static_role,
        preview_mode,
    }
}

/// Complete ATmega328P DIP-28 pin mapping in increasing physical pin order `1..=28` (`MCD1`).
pub const ATMEGA328P_DIP28_PINS: [Dip28PinSpec; DIP28_PIN_COUNT as usize] = [
    spec(
        1,
        "PC6 / RESET",
        Some((AvrPort::Pc, 6)),
        StaticPinRole::Input,
        PreviewPinMode::ResetInput,
    ),
    spec(
        2,
        "PD0",
        Some((AvrPort::Pd, 0)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        3,
        "PD1",
        Some((AvrPort::Pd, 1)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        4,
        "PD2",
        Some((AvrPort::Pd, 2)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        5,
        "PD3",
        Some((AvrPort::Pd, 3)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        6,
        "PD4",
        Some((AvrPort::Pd, 4)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(7, "VCC", None, StaticPinRole::Power, PreviewPinMode::Power),
    spec(
        8,
        "GND",
        None,
        StaticPinRole::Ground,
        PreviewPinMode::Ground,
    ),
    spec(
        9,
        "PB6 / XTAL1",
        Some((AvrPort::Pb, 6)),
        StaticPinRole::Bidir,
        PreviewPinMode::ReservedClock,
    ),
    spec(
        10,
        "PB7 / XTAL2",
        Some((AvrPort::Pb, 7)),
        StaticPinRole::Bidir,
        PreviewPinMode::ReservedClock,
    ),
    spec(
        11,
        "PD5",
        Some((AvrPort::Pd, 5)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        12,
        "PD6",
        Some((AvrPort::Pd, 6)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        13,
        "PD7",
        Some((AvrPort::Pd, 7)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        14,
        "PB0",
        Some((AvrPort::Pb, 0)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        15,
        "PB1",
        Some((AvrPort::Pb, 1)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        16,
        "PB2",
        Some((AvrPort::Pb, 2)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        17,
        "PB3",
        Some((AvrPort::Pb, 3)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        18,
        "PB4",
        Some((AvrPort::Pb, 4)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        19,
        "PB5",
        Some((AvrPort::Pb, 5)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        20,
        "AVCC",
        None,
        StaticPinRole::Power,
        PreviewPinMode::Power,
    ),
    spec(
        21,
        "AREF",
        None,
        StaticPinRole::PassiveRef,
        PreviewPinMode::UnusedRef,
    ),
    spec(
        22,
        "GND",
        None,
        StaticPinRole::Ground,
        PreviewPinMode::Ground,
    ),
    spec(
        23,
        "PC0",
        Some((AvrPort::Pc, 0)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        24,
        "PC1",
        Some((AvrPort::Pc, 1)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        25,
        "PC2",
        Some((AvrPort::Pc, 2)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        26,
        "PC3",
        Some((AvrPort::Pc, 3)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        27,
        "PC4",
        Some((AvrPort::Pc, 4)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
    spec(
        28,
        "PC5",
        Some((AvrPort::Pc, 5)),
        StaticPinRole::Bidir,
        PreviewPinMode::Gpio,
    ),
];

/// Looks up the canonical DIP-28 specification for a validated physical pin.
#[inline]
pub const fn dip28_pin_spec(pin: PhysicalPin) -> &'static Dip28PinSpec {
    &ATMEGA328P_DIP28_PINS[(pin.0 - 1) as usize]
}

/// Looks up the DIP-28 physical pin associated with a port/bit pair, if present on the package.
pub const fn dip28_pin_for_port(port_pin: PortPin) -> Option<PhysicalPin> {
    let mut i = 0;
    while i < ATMEGA328P_DIP28_PINS.len() {
        if let Some(pp) = ATMEGA328P_DIP28_PINS[i].port_pin
            && pp.port as u8 == port_pin.port as u8
            && pp.bit == port_pin.bit
        {
            return Some(ATMEGA328P_DIP28_PINS[i].physical);
        }
        i += 1;
    }
    None
}

/// Reference to a reviewed MCU profile, symbol and canonical definition hash (`MCD1`, `MCINV1`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct McuProfileRef {
    pub profile_id: String,
    pub symbol: SymbolId,
    pub canonical_def_hash: [u8; FLASH_DIGEST_BYTES],
}

impl McuProfileRef {
    /// Builds a profile reference for the approved ATmega328P DIP-28 profile.
    pub fn atmega328p_dip28(
        symbol: SymbolId,
        canonical_def_hash: [u8; FLASH_DIGEST_BYTES],
    ) -> Self {
        Self {
            profile_id: ATMEGA328P_DIP28_PROFILE_ID.to_owned(),
            symbol,
            canonical_def_hash,
        }
    }
}

// ---------------------------------------------------------------------------
// MCD4 / MCINV2 · Digital drives, resolved levels and net/pin topology
// ---------------------------------------------------------------------------

/// Active electrical drive placed onto a digital net by one pin (`MCD4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum DigitalDrive {
    HighZ = 0,
    WeakPullUp = 1,
    StrongLow = 2,
    StrongHigh = 3,
}

/// Resolved digital state of a net (`MCD4`, `MCINV2`).
///
/// The `#[repr(u8)]` encoding is the exact 1-byte `state` field inside the 14-byte `MCK2` binary
/// trace row. Digital levels stay strictly distinct from analog voltages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum DigitalLevel {
    Low = 0,
    High = 1,
    WeakHigh = 2,
    HighZ = 3,
    ConflictX = 4,
}

impl DigitalLevel {
    /// Wire byte used in the 14-byte `MCK2` trace row.
    #[inline]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a wire byte from the 14-byte `MCK2` trace row.
    #[inline]
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Low),
            1 => Some(Self::High),
            2 => Some(Self::WeakHigh),
            3 => Some(Self::HighZ),
            4 => Some(Self::ConflictX),
            _ => None,
        }
    }
}

/// Order-independent net resolution matching the `MCD4` truth table (`MCINV2`).
pub fn resolve_net_level(drives: impl IntoIterator<Item = DigitalDrive>) -> DigitalLevel {
    let mut strong_low = false;
    let mut strong_high = false;
    let mut weak_high = false;
    for drive in drives {
        match drive {
            DigitalDrive::HighZ => {}
            DigitalDrive::WeakPullUp => weak_high = true,
            DigitalDrive::StrongLow => strong_low = true,
            DigitalDrive::StrongHigh => strong_high = true,
        }
    }
    match (strong_low, strong_high, weak_high) {
        (true, true, _) => DigitalLevel::ConflictX,
        (true, false, _) => DigitalLevel::Low,
        (false, true, _) => DigitalLevel::High,
        (false, false, true) => DigitalLevel::WeakHigh,
        (false, false, false) => DigitalLevel::HighZ,
    }
}

/// Compact, stable numeric net key used in the 14-byte `MCK2` binary trace row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DigitalNetKey(pub u32);

/// One endpoint attached to a [`DigitalNet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NetPinEndpoint {
    pub instance: PartId,
    pub pin: PhysicalPin,
    pub port_pin: Option<PortPin>,
    pub mode: PreviewPinMode,
}

/// One validated digital net inside an immutable [`DigitalTopology`] snapshot (`MCD4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigitalNet {
    pub key: DigitalNetKey,
    pub circuit_key: CircuitKey,
    pub name: String,
    pub is_ground: bool,
    pub is_vcc_5v: bool,
    pub endpoints: Vec<NetPinEndpoint>,
}

/// Pin-to-net binding entry for the MCU instance inside [`DigitalTopology`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PinBinding {
    pub pin: PhysicalPin,
    pub net: DigitalNetKey,
    pub port_pin: Option<PortPin>,
    pub mode: PreviewPinMode,
}

/// Immutable, validated digital topology sent into a bounded MCU run (`MCD3`, `MCD4`, `MCINV1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigitalTopology {
    pub instance: PartId,
    pub designator: String,
    pub profile: McuProfileRef,
    pub pins: Vec<PinBinding>,
    pub nets: Vec<DigitalNet>,
}

// ---------------------------------------------------------------------------
// MCINV1 · Run identity and metadata
// ---------------------------------------------------------------------------

/// Unique run identifier used to correlate events and discard stale replies (`MCK2`, `MCINV1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunId(pub u64);

/// Exact `(lineage, revision)` document state bound to a run (`MCINV1`, `CD18`).
///
/// Kept on the host side only; the worker receives no project path or document mutation interface
/// (`MCD3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DocSnapshotRef {
    pub lineage: DocLineage,
    pub revision: u64,
}

/// Provenance recorded alongside every MCU run result (`MCINV1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunMetadata {
    pub run_id: RunId,
    pub snapshot: DocSnapshotRef,
    pub profile: McuProfileRef,
    /// Core version reported by the worker's `Ready` reply (`MCD3`, `MCINV1`).
    pub core_version: String,
    pub clock_hz: u64,
    pub initial_sp: u16,
    pub flash_digest: FlashDigest,
    pub stop_reason: StopReason,
}

// ---------------------------------------------------------------------------
// MCD3 / MCK2 · Bounded run request and validation
// ---------------------------------------------------------------------------

/// Trace capture selection and per-run change cap (`MCK2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceSelection {
    pub net_keys: Vec<DigitalNetKey>,
    pub pins: Vec<PhysicalPin>,
    pub max_changes: usize,
}

impl TraceSelection {
    /// Returns a trace selection capped at [`MAX_TRACE_CHANGES`].
    pub fn bounded(net_keys: Vec<DigitalNetKey>, pins: Vec<PhysicalPin>) -> Self {
        Self {
            net_keys,
            pins,
            max_changes: MAX_TRACE_CHANGES,
        }
    }
}

/// Bounded run request describing a single execution from reset (`MCD3`, `MCK1`, `MCK2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McuRunRequest {
    pub run_id: RunId,
    pub clock_hz: u64,
    pub max_cycles: u64,
    pub cancel_check_interval_cycles: u64,
    pub topology: DigitalTopology,
    pub image: FlashImage,
    pub trace: TraceSelection,
}

/// Validation failure returned by [`McuRunRequest::validate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestValidationError {
    /// Profile identifier is empty or not approved for this target.
    UnsupportedProfile { profile_id: String },
    /// Clock frequency does not match the `MCQ1` fixed 1 MHz clock.
    UnsupportedClockHz { got: u64, expected: u64 },
    /// Cycle limit must be in `1..=MAX_CYCLES`.
    InvalidCycleLimit { got: u64, max: u64 },
    /// Cancellation check interval must be in `1..=CANCEL_CHECK_INTERVAL_CYCLES`.
    InvalidCancelInterval { got: u64, max: u64 },
    /// Requested trace cap exceeds `MAX_TRACE_CHANGES`.
    TraceLimitTooHigh { got: usize, max: usize },
    /// More than `DIP28_PIN_COUNT` nets in topology.
    TooManyNets { count: usize, max: usize },
    /// A digital net is marked both ground and +5 V supply.
    ConflictingNetRail { net: DigitalNetKey },
    /// Duplicate physical pin binding in topology.
    DuplicatePinBinding { pin: PhysicalPin },
    /// More than `DIP28_PIN_COUNT` pin bindings in topology.
    TooManyPinBindings { count: usize, max: usize },
    /// Pin binding `port_pin` or `mode` does not match the canonical DIP-28 table.
    PinSpecMismatch { pin: PhysicalPin },
    /// Duplicate net key in topology.
    DuplicateNetKey { net: DigitalNetKey },
    /// A pin binding references a net key missing from `topology.nets`.
    UnknownPinNet {
        pin: PhysicalPin,
        net: DigitalNetKey,
    },
    /// A net endpoint references an instance other than `topology.instance`.
    ForeignEndpointInstance {
        net: DigitalNetKey,
        instance: PartId,
        expected: PartId,
    },
    /// A net endpoint's `port_pin` or `mode` does not match the canonical DIP-28 table.
    EndpointSpecMismatch {
        net: DigitalNetKey,
        pin: PhysicalPin,
    },
    /// A net endpoint does not match a `PinBinding` targeting that same net.
    EndpointBindingMismatch {
        net: DigitalNetKey,
        pin: PhysicalPin,
    },
    /// Duplicate `(instance, pin)` endpoint on the same digital net.
    DuplicateNetEndpoint {
        net: DigitalNetKey,
        instance: PartId,
        pin: PhysicalPin,
    },
    /// Trace selection references a net key missing from `topology.nets`.
    UnknownTraceNet { net: DigitalNetKey },
    /// Duplicate net key in `trace.net_keys`.
    DuplicateTraceNet { net: DigitalNetKey },
    /// More than `DIP28_PIN_COUNT` pins in `trace.pins`.
    TooManyTracePins { count: usize, max: usize },
    /// Duplicate physical pin in `trace.pins`.
    DuplicateTracePin { pin: PhysicalPin },
    /// Trace selection references a physical pin missing from `topology.pins`.
    UnknownTracePin { pin: PhysicalPin },
}

impl fmt::Display for RequestValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedProfile { profile_id } => {
                write!(f, "unsupported MCU profile '{profile_id}'")
            }
            Self::UnsupportedClockHz { got, expected } => {
                write!(f, "unsupported clock {got} Hz (expected {expected} Hz)")
            }
            Self::InvalidCycleLimit { got, max } => {
                write!(f, "cycle limit {got} must be in 1..={max}")
            }
            Self::InvalidCancelInterval { got, max } => {
                write!(f, "cancel check interval {got} must be in 1..={max}")
            }
            Self::TraceLimitTooHigh { got, max } => {
                write!(f, "trace limit {got} exceeds {max} changes")
            }
            Self::TooManyNets { count, max } => {
                write!(f, "topology has {count} digital nets (max {max})")
            }
            Self::ConflictingNetRail { net } => {
                write!(
                    f,
                    "digital net {} cannot be both ground and +5 V supply",
                    net.0
                )
            }
            Self::DuplicatePinBinding { pin } => {
                write!(f, "duplicate pin binding for {pin}")
            }
            Self::TooManyPinBindings { count, max } => {
                write!(f, "topology has {count} pin bindings (max {max})")
            }
            Self::PinSpecMismatch { pin } => {
                write!(
                    f,
                    "pin binding for {pin} does not match ATmega328P DIP-28 specification"
                )
            }
            Self::DuplicateNetKey { net } => {
                write!(f, "duplicate digital net key {}", net.0)
            }
            Self::UnknownPinNet { pin, net } => {
                write!(f, "{pin} references unknown net key {}", net.0)
            }
            Self::ForeignEndpointInstance {
                net,
                instance,
                expected,
            } => write!(
                f,
                "digital net {} endpoint references part {} (expected part {})",
                net.0, instance.0, expected.0
            ),
            Self::EndpointSpecMismatch { net, pin } => write!(
                f,
                "digital net {} endpoint for {pin} does not match ATmega328P DIP-28 specification",
                net.0
            ),
            Self::EndpointBindingMismatch { net, pin } => write!(
                f,
                "digital net {} endpoint for {pin} does not match pin bindings",
                net.0
            ),
            Self::DuplicateNetEndpoint { net, instance, pin } => write!(
                f,
                "digital net {} has duplicate endpoint (part {}, {pin})",
                net.0, instance.0
            ),
            Self::UnknownTraceNet { net } => {
                write!(f, "trace selection references unknown net key {}", net.0)
            }
            Self::DuplicateTraceNet { net } => {
                write!(f, "duplicate net key {} in trace selection", net.0)
            }
            Self::TooManyTracePins { count, max } => {
                write!(f, "trace selection has {count} pins (max {max})")
            }
            Self::DuplicateTracePin { pin } => {
                write!(f, "duplicate {pin} in trace selection")
            }
            Self::UnknownTracePin { pin } => {
                write!(f, "trace selection references unbound {pin}")
            }
        }
    }
}

impl std::error::Error for RequestValidationError {}

impl McuRunRequest {
    /// Builds a request using the `MCK2` defaults (`DEFAULT_CLOCK_HZ`, `DEFAULT_MAX_CYCLES`,
    /// `CANCEL_CHECK_INTERVAL_CYCLES`).
    pub fn default_for(
        run_id: RunId,
        topology: DigitalTopology,
        image: FlashImage,
        trace: TraceSelection,
    ) -> Self {
        Self {
            run_id,
            clock_hz: DEFAULT_CLOCK_HZ,
            max_cycles: DEFAULT_MAX_CYCLES,
            cancel_check_interval_cycles: CANCEL_CHECK_INTERVAL_CYCLES,
            topology,
            image,
            trace,
        }
    }

    /// Checks every `MCK1`, `MCK2`, `MCQ1` and structural topology bound on this request.
    pub fn validate(&self) -> Result<(), RequestValidationError> {
        if self.topology.profile.profile_id != ATMEGA328P_DIP28_PROFILE_ID {
            return Err(RequestValidationError::UnsupportedProfile {
                profile_id: self.topology.profile.profile_id.clone(),
            });
        }
        if self.clock_hz != DEFAULT_CLOCK_HZ {
            return Err(RequestValidationError::UnsupportedClockHz {
                got: self.clock_hz,
                expected: DEFAULT_CLOCK_HZ,
            });
        }
        if self.max_cycles == 0 || self.max_cycles > MAX_CYCLES {
            return Err(RequestValidationError::InvalidCycleLimit {
                got: self.max_cycles,
                max: MAX_CYCLES,
            });
        }
        if self.cancel_check_interval_cycles == 0
            || self.cancel_check_interval_cycles > CANCEL_CHECK_INTERVAL_CYCLES
        {
            return Err(RequestValidationError::InvalidCancelInterval {
                got: self.cancel_check_interval_cycles,
                max: CANCEL_CHECK_INTERVAL_CYCLES,
            });
        }
        if self.trace.max_changes > MAX_TRACE_CHANGES {
            return Err(RequestValidationError::TraceLimitTooHigh {
                got: self.trace.max_changes,
                max: MAX_TRACE_CHANGES,
            });
        }
        if self.topology.nets.len() > DIP28_PIN_COUNT as usize {
            return Err(RequestValidationError::TooManyNets {
                count: self.topology.nets.len(),
                max: DIP28_PIN_COUNT as usize,
            });
        }
        if self.topology.pins.len() > DIP28_PIN_COUNT as usize {
            return Err(RequestValidationError::TooManyPinBindings {
                count: self.topology.pins.len(),
                max: DIP28_PIN_COUNT as usize,
            });
        }

        let mut net_keys = BTreeSet::new();
        for net in &self.topology.nets {
            if net.is_ground && net.is_vcc_5v {
                return Err(RequestValidationError::ConflictingNetRail { net: net.key });
            }
            if !net_keys.insert(net.key) {
                return Err(RequestValidationError::DuplicateNetKey { net: net.key });
            }
        }

        let mut pin_bindings: BTreeMap<PhysicalPin, DigitalNetKey> = BTreeMap::new();
        for binding in &self.topology.pins {
            let expected = dip28_pin_spec(binding.pin);
            if binding.port_pin != expected.port_pin || binding.mode != expected.preview_mode {
                return Err(RequestValidationError::PinSpecMismatch { pin: binding.pin });
            }
            if pin_bindings.insert(binding.pin, binding.net).is_some() {
                return Err(RequestValidationError::DuplicatePinBinding { pin: binding.pin });
            }
            if !net_keys.contains(&binding.net) {
                return Err(RequestValidationError::UnknownPinNet {
                    pin: binding.pin,
                    net: binding.net,
                });
            }
        }

        for net in &self.topology.nets {
            let mut seen_endpoints = BTreeSet::new();
            for ep in &net.endpoints {
                if ep.instance != self.topology.instance {
                    return Err(RequestValidationError::ForeignEndpointInstance {
                        net: net.key,
                        instance: ep.instance,
                        expected: self.topology.instance,
                    });
                }
                let expected = dip28_pin_spec(ep.pin);
                if ep.port_pin != expected.port_pin || ep.mode != expected.preview_mode {
                    return Err(RequestValidationError::EndpointSpecMismatch {
                        net: net.key,
                        pin: ep.pin,
                    });
                }
                if pin_bindings.get(&ep.pin) != Some(&net.key) {
                    return Err(RequestValidationError::EndpointBindingMismatch {
                        net: net.key,
                        pin: ep.pin,
                    });
                }
                if !seen_endpoints.insert((ep.instance, ep.pin)) {
                    return Err(RequestValidationError::DuplicateNetEndpoint {
                        net: net.key,
                        instance: ep.instance,
                        pin: ep.pin,
                    });
                }
            }
        }

        let mut seen_trace_nets = BTreeSet::new();
        for &net in &self.trace.net_keys {
            if !seen_trace_nets.insert(net) {
                return Err(RequestValidationError::DuplicateTraceNet { net });
            }
            if !net_keys.contains(&net) {
                return Err(RequestValidationError::UnknownTraceNet { net });
            }
        }

        if self.trace.pins.len() > DIP28_PIN_COUNT as usize {
            return Err(RequestValidationError::TooManyTracePins {
                count: self.trace.pins.len(),
                max: DIP28_PIN_COUNT as usize,
            });
        }
        let mut seen_trace_pins = BTreeSet::new();
        for &pin in &self.trace.pins {
            if !seen_trace_pins.insert(pin) {
                return Err(RequestValidationError::DuplicateTracePin { pin });
            }
            if !pin_bindings.contains_key(&pin) {
                return Err(RequestValidationError::UnknownTracePin { pin });
            }
        }

        Ok(())
    }
}

// ---------------------------------------------------------------------------
// MCK2 / MCINV2 · Binary trace row, events, stop reasons and typed faults
// ---------------------------------------------------------------------------

/// Errors decoding a 14-byte binary [`TraceRow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceRowError {
    InvalidPhysicalPin(u8),
    InvalidDigitalLevel(u8),
}

impl fmt::Display for TraceRowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPhysicalPin(pin) => write!(f, "invalid trace row pin {pin}"),
            Self::InvalidDigitalLevel(state) => write!(f, "invalid trace row state {state}"),
        }
    }
}

impl std::error::Error for TraceRowError {}

/// Single recorded digital transition (`MCK2`, `MCINV2`).
///
/// Wire encoding is exactly [`TRACE_ROW_BYTES`] (14 bytes), little-endian:
/// `cycle: u64` (0..8), `net_key: u32` (8..12), `pin: u8` (12), `state: u8` (13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TraceRow {
    pub cycle: u64,
    pub net_key: DigitalNetKey,
    pub pin: PhysicalPin,
    pub state: DigitalLevel,
}

impl TraceRow {
    /// Encodes this trace row into its fixed 14-byte little-endian layout.
    pub const fn to_le_bytes(self) -> [u8; TRACE_ROW_BYTES] {
        let c = self.cycle.to_le_bytes();
        let n = self.net_key.0.to_le_bytes();
        [
            c[0],
            c[1],
            c[2],
            c[3],
            c[4],
            c[5],
            c[6],
            c[7],
            n[0],
            n[1],
            n[2],
            n[3],
            self.pin.0,
            self.state.to_u8(),
        ]
    }

    /// Decodes and validates a fixed 14-byte little-endian trace row.
    pub const fn from_le_bytes(bytes: [u8; TRACE_ROW_BYTES]) -> Result<Self, TraceRowError> {
        let cycle = u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        let net_key = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let pin = match PhysicalPin::new(bytes[12]) {
            Ok(pin) => pin,
            Err(_) => return Err(TraceRowError::InvalidPhysicalPin(bytes[12])),
        };
        let state = match DigitalLevel::from_u8(bytes[13]) {
            Some(state) => state,
            None => return Err(TraceRowError::InvalidDigitalLevel(bytes[13])),
        };
        Ok(Self {
            cycle,
            net_key: DigitalNetKey(net_key),
            pin,
            state,
        })
    }
}

impl Ord for TraceRow {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cycle
            .cmp(&other.cycle)
            .then_with(|| self.net_key.cmp(&other.net_key))
            .then_with(|| self.pin.cmp(&other.pin))
            .then_with(|| self.state.cmp(&other.state))
    }
}

impl PartialOrd for TraceRow {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Identifies one pin driving a net during a [`McuFault::Contention`] fault (`MCD4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DigitalDriver {
    pub instance: PartId,
    pub pin: PhysicalPin,
    pub drive: DigitalDrive,
}

/// Typed runtime, limit, cancellation and protocol faults (`MCD3`, `MCD4`, `MCK2`, `HF1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McuFault {
    /// Reserved, unknown or ATmega328P-absent instruction (e.g. `EIJMP`, `EICALL`, `ELPM`, `DES`).
    InvalidOpcode {
        opcode: u16,
        pc: AvrPcWordAddr,
        cycle: u64,
    },
    /// Access to an unmodelled I/O or peripheral register.
    UnsupportedIo {
        addr: u16,
        pc: AvrPcWordAddr,
        cycle: u64,
    },
    /// Attempted write to `CLKPR` or other forbidden clock-change register.
    UnsupportedClockChange {
        addr: u16,
        pc: AvrPcWordAddr,
        cycle: u64,
    },
    /// Data-space access outside ATmega328P bounds.
    DataOutOfBounds {
        addr: u32,
        pc: AvrPcWordAddr,
        cycle: u64,
    },
    /// Opposite strong drives on the same net (`MCD4`).
    Contention {
        net_key: DigitalNetKey,
        driver_a: DigitalDriver,
        driver_b: DigitalDriver,
        cycle: u64,
    },
    /// Port input read sampled one or more floating (`HighZ`) bits (`MCD4`).
    UnresolvedInput { port: AvrPort, mask: u8, cycle: u64 },
    /// Trace change limit reached before completing requested cycles (`MCK2`).
    TraceLimitExceeded {
        recorded: usize,
        limit: usize,
        cycle: u64,
    },
    /// Hard cycle cap exceeded.
    CycleLimitExceeded { cycle: u64, limit: u64 },
    /// Cooperative cancellation observed.
    Cancelled { cycle: u64 },
    /// Worker IPC framing or version violation.
    Protocol { message: String },
    /// Worker process failed to start, crashed, or timed out.
    WorkerUnavailable { message: String },
}

impl fmt::Display for McuFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidOpcode { opcode, pc, cycle } => write!(
                f,
                "invalid or unsupported opcode 0x{opcode:04X} at {pc}, cycle {cycle}"
            ),
            Self::UnsupportedIo { addr, pc, cycle } => write!(
                f,
                "unsupported I/O register access 0x{addr:04X} at {pc}, cycle {cycle}"
            ),
            Self::UnsupportedClockChange { addr, pc, cycle } => write!(
                f,
                "unsupported clock change write to 0x{addr:04X} at {pc}, cycle {cycle}"
            ),
            Self::DataOutOfBounds { addr, pc, cycle } => write!(
                f,
                "data address 0x{addr:04X} out of bounds at {pc}, cycle {cycle}"
            ),
            Self::Contention {
                net_key,
                driver_a,
                driver_b,
                cycle,
            } => write!(
                f,
                "net {} contention between part {} {} ({:?}) and part {} {} ({:?}) at cycle {cycle}",
                net_key.0,
                driver_a.instance.0,
                driver_a.pin,
                driver_a.drive,
                driver_b.instance.0,
                driver_b.pin,
                driver_b.drive,
            ),
            Self::UnresolvedInput { port, mask, cycle } => write!(
                f,
                "unresolved input on {port} (mask 0x{mask:02X}) at cycle {cycle}"
            ),
            Self::TraceLimitExceeded {
                recorded,
                limit,
                cycle,
            } => write!(
                f,
                "trace limit reached ({recorded}/{limit} changes) at cycle {cycle}"
            ),
            Self::CycleLimitExceeded { cycle, limit } => {
                write!(f, "cycle limit exceeded ({cycle}/{limit})")
            }
            Self::Cancelled { cycle } => write!(f, "run cancelled at cycle {cycle}"),
            Self::Protocol { message } => write!(f, "protocol fault: {message}"),
            Self::WorkerUnavailable { message } => write!(f, "worker unavailable: {message}"),
        }
    }
}

impl std::error::Error for McuFault {}

/// Reason a bounded MCU run terminated (`MCINV1`, `MCK2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// Ran through the requested `max_cycles` cleanly.
    CycleLimitReached { cycles: u64 },
    /// Stopped visibly when the trace buffer hit its limit; partial trace is retained.
    TraceLimitReached { recorded: usize, cycle: u64 },
    /// Stopped because cancellation was requested.
    Cancelled { cycle: u64 },
    /// Stopped due to a typed runtime, contention, input, limit or worker fault.
    Fault(McuFault),
}

/// Asynchronous event emitted by a run controller or worker (`MCD3`, `MCK2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McuEvent {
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
}

/// Complete or partial result recorded for a run (`MCINV1`, `MCK2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McuRunResult {
    pub metadata: RunMetadata,
    pub cycles_executed: u64,
    pub trace: Vec<TraceRow>,
}
