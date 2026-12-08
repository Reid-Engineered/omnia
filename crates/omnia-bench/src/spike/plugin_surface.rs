//! Spike ES2 (E0.4): GPUI Level 2 out-of-process sidecar shared-memory BGRA8 ring benchmark.
//!
//! Spawns a mock out-of-process sidecar from this bench binary (`--sidecar`), exchanges framed
//! control messages over OS IPC (UDS on Linux, named pipes on Windows) authenticated with a
//! per-launch 256-bit CSPRNG bearer token passed over inherited stdin (`EK10`), transfers
//! 1280x800 animated BGRA8 frames through a triple-buffered shared-memory ring (`ED4`, `EK10`),
//! and composites them via GPUI's standard `Window::paint_image` + `Window::drop_image` path
//! above a cached 1k `SheetView` (`UB3`).
//!
//! Modes:
//! - `stream`: 60 Hz sidecar streaming + real GPUI pointer/key input round-trip measurement (`EB6`, `UB3`).
//! - `soak`: sustained 60 s 60 Hz upload stability test sampling private/working-set RSS and heap (`EB8`).
//! - `idle`: live connected sidecar submitting zero damage over 10 s (`UB4`: 0 frames drawn).
//! - `baseline`: identical window layout with a static pre-uploaded 1280x800 image (for `EB6` delta).

use super::SpikeError;
use crate::alloc::{self, AllocCounts, not_ours, ours};
use crate::generate::StressSheet;
use crate::harness::{
    environment, memory_metrics, register_sheet_fonts, run_app, watchdog, window_options,
};
use crate::scene::{STRESS_SEED, Sheet};
use crate::stats::{self, Summary, round};
use crate::sys;
use crate::trace::FrameTrace;
use gpui::{
    App, Bounds, Context, Corners, Element, ElementId, Entity, FocusHandle, FrameDurationSnapshot,
    GlobalElementId, InspectorElementId, IntoElement, KeyDownEvent, Keystroke, LayoutId, Modifiers,
    MouseMoveEvent, Pixels, PlatformInput, Render, RenderImage, Style, StyleRefinement, Window,
    canvas, div, point, prelude::*, px, relative, size,
};
use image::{Frame, RgbaImage};
use omnia_canvas::sheet::{SheetDocument, SheetPaintScope};
use omnia_canvas::{Camera, SheetView};
use omnia_doc::Pt;
use omnia_theme::GRAPHITE;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::io::{self, Read, Write};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::task::{Context as TaskContext, Poll, Waker};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const SHM_MAGIC: [u8; 8] = *b"OMNES2\0\0";
const SHM_VERSION: u32 = 1;
const RING_SLOTS: usize = 3;
const HEADER_SIZE: usize = 4096;
const PAGE_SIZE: usize = 4096;
const MAX_FRAME_DIM: u32 = 8192; // EK10
const MAX_CONTROL_FRAME_BYTES: usize = 4 * 1024 * 1024; // EK10
const TOKEN_LEN: usize = 32; // EK10: 256-bit bearer token
const HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(3_000); // EK10
const HEARTBEAT_INTERVAL: Duration = Duration::from_millis(2_000); // EK10
const DEFAULT_SURFACE_SIZE: (u32, u32) = (1280, 800);
const DEFAULT_WINDOW_SIZE: (f32, f32) = (1536.0, 864.0);
const SHEET: Sheet = Sheet::Stress(StressSheet::Parts1k);

const MSG_HELLO: u8 = 1;
const MSG_FRAME_READY: u8 = 2;
const MSG_HEARTBEAT: u8 = 3;
const MSG_HELLO_ACK: u8 = 10;
const MSG_SET_MODE: u8 = 11;
const MSG_FRAME_ACK: u8 = 12;
const MSG_INPUT_EVENT: u8 = 13;
const MSG_SHUTDOWN: u8 = 14;

const INPUT_POINTER_MOVE: u8 = 1;
const INPUT_KEY_DOWN: u8 = 2;

// ---- CLI configuration ----------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Stream,
    Soak,
    Idle,
    Baseline,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Soak => "soak",
            Self::Idle => "idle",
            Self::Baseline => "baseline",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AtlasMode {
    /// Pins a 1x1 transparent keeper image into the 1280x1024 polychrome atlas page so
    /// `drop_image(prev)` deallocates the tile without destroying/recreating the GPU texture.
    Keeper,
    /// Drops the previous frame without a keeper so GPUI destroys and recreates the atlas texture.
    Recreate,
}

impl AtlasMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Keeper => "keeper",
            Self::Recreate => "recreate",
        }
    }
}

#[derive(Clone, Debug)]
struct HostConfig {
    mode: Mode,
    atlas_mode: AtlasMode,
    frames: u32,
    warmup: u32,
    hz: u32,
    seconds: f64,
    settle_ms: u64,
    surface: (u32, u32),
    size: (f32, f32),
    json_path: Option<String>,
}

#[derive(Clone, Debug)]
struct SidecarConfig {
    ipc_addr: String,
    shm_name: String,
    width: u32,
    height: u32,
}

enum CommandMode {
    Host(HostConfig),
    Sidecar(SidecarConfig),
}

fn parse_u32_pair(text: &str, min: u32, max: u32, flag: &str) -> Result<(u32, u32), String> {
    let (w, h) = text
        .split_once('x')
        .ok_or_else(|| format!("--{flag} must look like 1280x800"))?;
    let parse = |v: &str| {
        v.parse::<u32>()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| format!("--{flag}: `{v}` must be in {min}..={max}"))
    };
    Ok((parse(w)?, parse(h)?))
}

fn parse_args(args: Vec<String>) -> Result<CommandMode, SpikeError> {
    let usage = |m: String| SpikeError::Usage(format!("spike plugin-surface: {m}"));
    if args.iter().any(|a| a == "--sidecar") {
        let mut ipc_addr = None;
        let mut shm_name = None;
        let mut width = DEFAULT_SURFACE_SIZE.0;
        let mut height = DEFAULT_SURFACE_SIZE.1;
        let mut iter = args.into_iter();
        while let Some(arg) = iter.next() {
            let mut val = |name: &str| {
                iter.next()
                    .ok_or_else(|| usage(format!("--{name} needs a value")))
            };
            match arg.as_str() {
                "--sidecar" => {}
                "--ipc" => ipc_addr = Some(val("ipc")?),
                "--shm" => shm_name = Some(val("shm")?),
                "--width" => {
                    let raw = val("width")?;
                    width = raw
                        .parse::<u32>()
                        .ok()
                        .filter(|n| (16..=MAX_FRAME_DIM).contains(n))
                        .ok_or_else(|| usage(format!("--width: invalid `{raw}`")))?;
                }
                "--height" => {
                    let raw = val("height")?;
                    height = raw
                        .parse::<u32>()
                        .ok()
                        .filter(|n| (16..=MAX_FRAME_DIM).contains(n))
                        .ok_or_else(|| usage(format!("--height: invalid `{raw}`")))?;
                }
                other => return Err(usage(format!("unexpected sidecar argument `{other}`"))),
            }
        }
        return Ok(CommandMode::Sidecar(SidecarConfig {
            ipc_addr: ipc_addr.ok_or_else(|| usage("--sidecar requires --ipc".into()))?,
            shm_name: shm_name.ok_or_else(|| usage("--sidecar requires --shm".into()))?,
            width,
            height,
        }));
    }

    let mut mode = Mode::Stream;
    let mut atlas_mode = AtlasMode::Recreate;
    let mut frames = 600_u32;
    let mut warmup = 60_u32;
    let mut hz: Option<u32> = None;
    let mut seconds: Option<f64> = None;
    let mut settle_ms = 1_000_u64;
    let mut surface = DEFAULT_SURFACE_SIZE;
    let mut size = DEFAULT_WINDOW_SIZE;
    let mut json_path = None;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let mut val = |name: &str| {
            iter.next()
                .ok_or_else(|| usage(format!("--{name} needs a value")))
        };
        match arg.as_str() {
            "--mode" => {
                let raw = val("mode")?;
                mode = match raw.as_str() {
                    "stream" => Mode::Stream,
                    "soak" => Mode::Soak,
                    "idle" => Mode::Idle,
                    "baseline" => Mode::Baseline,
                    _ => {
                        return Err(usage(format!(
                            "--mode: expected stream|soak|idle|baseline, got `{raw}`"
                        )));
                    }
                };
            }
            "--atlas-mode" => {
                let raw = val("atlas-mode")?;
                atlas_mode = match raw.as_str() {
                    "keeper" => AtlasMode::Keeper,
                    "recreate" => AtlasMode::Recreate,
                    _ => {
                        return Err(usage(format!(
                            "--atlas-mode: expected keeper|recreate, got `{raw}`"
                        )));
                    }
                };
            }
            "--frames" => {
                let raw = val("frames")?;
                frames = raw
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=36_000).contains(n))
                    .ok_or_else(|| usage(format!("--frames: invalid `{raw}`")))?;
            }
            "--warmup" => {
                let raw = val("warmup")?;
                warmup = raw
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (2..=3_600).contains(n))
                    .ok_or_else(|| usage(format!("--warmup: invalid `{raw}`")))?;
            }
            "--hz" => {
                let raw = val("hz")?;
                let parsed = raw
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n <= 240)
                    .ok_or_else(|| usage(format!("--hz: invalid `{raw}`")))?;
                hz = Some(parsed);
            }
            "--seconds" => {
                let raw = val("seconds")?;
                let parsed = raw
                    .parse::<f64>()
                    .ok()
                    .filter(|s| s.is_finite() && *s > 0.0 && *s <= 600.0)
                    .ok_or_else(|| usage(format!("--seconds: invalid `{raw}`")))?;
                seconds = Some(parsed);
            }
            "--settle-ms" => {
                let raw = val("settle-ms")?;
                settle_ms = raw
                    .parse::<u64>()
                    .ok()
                    .filter(|ms| *ms <= 60_000)
                    .ok_or_else(|| usage(format!("--settle-ms: invalid `{raw}`")))?;
            }
            "--surface" => {
                surface = parse_u32_pair(&val("surface")?, 64, MAX_FRAME_DIM, "surface")
                    .map_err(usage)?;
            }
            "--size" => {
                let (w, h) = parse_u32_pair(&val("size")?, 320, 16_384, "size").map_err(usage)?;
                size = (w as f32, h as f32);
            }
            "--json" => json_path = Some(val("json")?),
            other => return Err(usage(format!("unexpected argument `{other}`"))),
        }
    }

    let seconds = seconds.unwrap_or(match mode {
        Mode::Soak => 60.0,
        Mode::Idle => 10.0,
        Mode::Stream | Mode::Baseline => 0.0,
    });
    let hz = hz.unwrap_or(match mode {
        Mode::Soak => 60,
        Mode::Stream | Mode::Baseline | Mode::Idle => 0,
    });
    if (size.0 as u32) < surface.0 || (size.1 as u32) < surface.1 {
        return Err(usage(format!(
            "window --size {}x{} must be at least --surface {}x{}",
            size.0 as u32, size.1 as u32, surface.0, surface.1
        )));
    }
    Ok(CommandMode::Host(HostConfig {
        mode,
        atlas_mode,
        frames,
        warmup,
        hz,
        seconds,
        settle_ms,
        surface,
        size,
        json_path,
    }))
}

pub fn main(args: Vec<String>) -> Result<(), SpikeError> {
    match parse_args(args)? {
        CommandMode::Sidecar(cfg) => run_sidecar(cfg).map_err(SpikeError::Run),
        CommandMode::Host(cfg) => {
            let report = match cfg.mode {
                Mode::Idle => run_idle(cfg.clone()),
                Mode::Stream | Mode::Soak | Mode::Baseline => run_framed(cfg.clone()),
            }
            .map_err(SpikeError::Run)?;
            let text = serde_json::to_string_pretty(&report).expect("report serialises");
            println!("{text}");
            if let Some(path) = cfg.json_path {
                std::fs::write(&path, format!("{text}\n"))
                    .map_err(|e| SpikeError::Run(format!("write {path}: {e}")))?;
                eprintln!("bench: wrote {path}");
            }
            Ok(())
        }
    }
}

// ---- Protocol framing & auth (EK10) ---------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum SidecarMsg {
    Hello {
        token: [u8; TOKEN_LEN],
    },
    FrameReady {
        frame_seq: u64,
        slot: u8,
        width: u32,
        height: u32,
        echo_input_seq: u64,
        produced_ns: u64,
    },
    Heartbeat {
        seq: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum HostMsg {
    HelloAck {
        accepted: bool,
    },
    SetMode {
        streaming: bool,
    },
    FrameAck {
        slot: u8,
        frame_seq: u64,
    },
    InputEvent {
        input_seq: u64,
        kind: u8,
        x: f32,
        y: f32,
        key_code: u32,
    },
    Shutdown,
}

fn write_raw_frame(w: &mut impl Write, tag: u8, payload: &[u8]) -> io::Result<()> {
    let total = 1 + payload.len();
    if total > MAX_CONTROL_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "control frame exceeds EK10 4 MiB limit",
        ));
    }
    let len_bytes = (total as u32).to_le_bytes();
    w.write_all(&len_bytes)?;
    w.write_all(&[tag])?;
    if !payload.is_empty() {
        w.write_all(payload)?;
    }
    w.flush()
}

fn read_raw_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut len_bytes = [0u8; 4];
    r.read_exact(&mut len_bytes)?;
    let total = u32::from_le_bytes(len_bytes) as usize;
    if total == 0 || total > MAX_CONTROL_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid control frame length {total}"),
        ));
    }
    let mut buf = vec![0u8; total];
    r.read_exact(&mut buf)?;
    let tag = buf[0];
    buf.remove(0);
    Ok((tag, buf))
}

fn write_sidecar_msg(w: &mut impl Write, msg: &SidecarMsg) -> io::Result<()> {
    match *msg {
        SidecarMsg::Hello { token } => write_raw_frame(w, MSG_HELLO, &token),
        SidecarMsg::FrameReady {
            frame_seq,
            slot,
            width,
            height,
            echo_input_seq,
            produced_ns,
        } => {
            let mut p = [0u8; 33];
            p[0..8].copy_from_slice(&frame_seq.to_le_bytes());
            p[8] = slot;
            p[9..13].copy_from_slice(&width.to_le_bytes());
            p[13..17].copy_from_slice(&height.to_le_bytes());
            p[17..25].copy_from_slice(&echo_input_seq.to_le_bytes());
            p[25..33].copy_from_slice(&produced_ns.to_le_bytes());
            write_raw_frame(w, MSG_FRAME_READY, &p)
        }
        SidecarMsg::Heartbeat { seq } => write_raw_frame(w, MSG_HEARTBEAT, &seq.to_le_bytes()),
    }
}

fn read_sidecar_msg(r: &mut impl Read) -> io::Result<SidecarMsg> {
    let (tag, p) = read_raw_frame(r)?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed sidecar frame");
    match tag {
        MSG_HELLO if p.len() == TOKEN_LEN => {
            let mut token = [0u8; TOKEN_LEN];
            token.copy_from_slice(&p);
            Ok(SidecarMsg::Hello { token })
        }
        MSG_FRAME_READY if p.len() == 33 => Ok(SidecarMsg::FrameReady {
            frame_seq: u64::from_le_bytes(p[0..8].try_into().map_err(|_| bad())?),
            slot: p[8],
            width: u32::from_le_bytes(p[9..13].try_into().map_err(|_| bad())?),
            height: u32::from_le_bytes(p[13..17].try_into().map_err(|_| bad())?),
            echo_input_seq: u64::from_le_bytes(p[17..25].try_into().map_err(|_| bad())?),
            produced_ns: u64::from_le_bytes(p[25..33].try_into().map_err(|_| bad())?),
        }),
        MSG_HEARTBEAT if p.len() == 8 => Ok(SidecarMsg::Heartbeat {
            seq: u64::from_le_bytes(p[0..8].try_into().map_err(|_| bad())?),
        }),
        _ => Err(bad()),
    }
}

fn write_host_msg(w: &mut impl Write, msg: &HostMsg) -> io::Result<()> {
    match *msg {
        HostMsg::HelloAck { accepted } => write_raw_frame(w, MSG_HELLO_ACK, &[u8::from(accepted)]),
        HostMsg::SetMode { streaming } => write_raw_frame(w, MSG_SET_MODE, &[u8::from(streaming)]),
        HostMsg::FrameAck { slot, frame_seq } => {
            let mut p = [0u8; 9];
            p[0] = slot;
            p[1..9].copy_from_slice(&frame_seq.to_le_bytes());
            write_raw_frame(w, MSG_FRAME_ACK, &p)
        }
        HostMsg::InputEvent {
            input_seq,
            kind,
            x,
            y,
            key_code,
        } => {
            let mut p = [0u8; 21];
            p[0..8].copy_from_slice(&input_seq.to_le_bytes());
            p[8] = kind;
            p[9..13].copy_from_slice(&x.to_le_bytes());
            p[13..17].copy_from_slice(&y.to_le_bytes());
            p[17..21].copy_from_slice(&key_code.to_le_bytes());
            write_raw_frame(w, MSG_INPUT_EVENT, &p)
        }
        HostMsg::Shutdown => write_raw_frame(w, MSG_SHUTDOWN, &[]),
    }
}

fn read_host_msg(r: &mut impl Read) -> io::Result<HostMsg> {
    let (tag, p) = read_raw_frame(r)?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed host frame");
    match tag {
        MSG_HELLO_ACK if p.len() == 1 => Ok(HostMsg::HelloAck {
            accepted: p[0] != 0,
        }),
        MSG_SET_MODE if p.len() == 1 => Ok(HostMsg::SetMode {
            streaming: p[0] != 0,
        }),
        MSG_FRAME_ACK if p.len() == 9 => Ok(HostMsg::FrameAck {
            slot: p[0],
            frame_seq: u64::from_le_bytes(p[1..9].try_into().map_err(|_| bad())?),
        }),
        MSG_INPUT_EVENT if p.len() == 21 => Ok(HostMsg::InputEvent {
            input_seq: u64::from_le_bytes(p[0..8].try_into().map_err(|_| bad())?),
            kind: p[8],
            x: f32::from_le_bytes(p[9..13].try_into().map_err(|_| bad())?),
            y: f32::from_le_bytes(p[13..17].try_into().map_err(|_| bad())?),
            key_code: u32::from_le_bytes(p[17..21].try_into().map_err(|_| bad())?),
        }),
        MSG_SHUTDOWN if p.is_empty() => Ok(HostMsg::Shutdown),
        _ => Err(bad()),
    }
}

#[cfg(any(windows, target_os = "linux", test))]
fn constant_time_eq(a: &[u8; TOKEN_LEN], b: &[u8; TOKEN_LEN]) -> bool {
    a.iter()
        .zip(b.iter())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

fn random_token() -> Result<[u8; TOKEN_LEN], String> {
    os::random_token()
}

fn random_suffix_hex() -> Result<String, String> {
    use std::fmt::Write as _;
    let bytes = random_token()?;
    let mut hex = String::with_capacity(32);
    for b in &bytes[..16] {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

// ---- Shared-memory ring & OS IPC (Windows + Linux) ------------------------------------------

fn ring_layout(width: u32, height: u32) -> Result<(usize, usize, usize), String> {
    if width == 0 || height == 0 || width > MAX_FRAME_DIM || height > MAX_FRAME_DIM {
        return Err(format!(
            "surface dimensions {width}x{height} outside 1..={MAX_FRAME_DIM}"
        ));
    }
    let pixel_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "surface byte size overflow".to_string())?;
    let slot_stride = pixel_bytes
        .checked_add(PAGE_SIZE - 1)
        .map(|n| (n / PAGE_SIZE) * PAGE_SIZE)
        .ok_or_else(|| "slot stride overflow".to_string())?;
    let total_bytes = HEADER_SIZE
        .checked_add(slot_stride.saturating_mul(RING_SLOTS))
        .ok_or_else(|| "shared memory size overflow".to_string())?;
    Ok((pixel_bytes, slot_stride, total_bytes))
}

struct ShmRing {
    inner: os::ShmHandle,
    width: u32,
    height: u32,
    pixel_bytes: usize,
    slot_stride: usize,
    total_bytes: usize,
    name: String,
}

// SAFETY: `ShmRing` holds an OS shared-memory mapping whose pointer remains valid for the
// lifetime of `inner`. Access to individual slots is synchronised by the IPC `FrameReady`/`FrameAck`
// protocol; each process uses `ShmRing` from a single thread at a time.
unsafe impl Send for ShmRing {}

impl ShmRing {
    fn create(name_hint: &str, width: u32, height: u32) -> Result<Self, String> {
        let (pixel_bytes, slot_stride, total_bytes) = ring_layout(width, height)?;
        let (inner, name) = os::ShmHandle::create(name_hint, total_bytes)?;
        let mut ring = Self {
            inner,
            width,
            height,
            pixel_bytes,
            slot_stride,
            total_bytes,
            name,
        };
        ring.write_header();
        Ok(ring)
    }

    fn open(name: &str, width: u32, height: u32) -> Result<Self, String> {
        let (pixel_bytes, slot_stride, total_bytes) = ring_layout(width, height)?;
        let inner = os::ShmHandle::open(name, total_bytes)?;
        let ring = Self {
            inner,
            width,
            height,
            pixel_bytes,
            slot_stride,
            total_bytes,
            name: name.to_string(),
        };
        ring.validate_header()?;
        Ok(ring)
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn unlink_backing_name(&mut self) {
        self.inner.unlink_backing_name();
    }

    fn write_header(&mut self) {
        let mut hdr = [0u8; 28];
        hdr[0..8].copy_from_slice(&SHM_MAGIC);
        hdr[8..12].copy_from_slice(&SHM_VERSION.to_le_bytes());
        hdr[12..16].copy_from_slice(&self.width.to_le_bytes());
        hdr[16..20].copy_from_slice(&self.height.to_le_bytes());
        hdr[20..24].copy_from_slice(&(self.slot_stride as u32).to_le_bytes());
        hdr[24..28].copy_from_slice(&(RING_SLOTS as u32).to_le_bytes());
        // SAFETY: mapping is at least HEADER_SIZE (4096) bytes; copy via raw pointer avoids
        // creating Rust aliasing references into cross-process shared memory.
        unsafe {
            std::ptr::copy_nonoverlapping(hdr.as_ptr(), self.inner.as_ptr(), hdr.len());
        }
        fence(Ordering::Release);
    }

    fn validate_header(&self) -> Result<(), String> {
        fence(Ordering::Acquire);
        let mut hdr = [0u8; 28];
        // SAFETY: mapping is at least HEADER_SIZE (4096) bytes; raw pointer copy avoids
        // creating `&[u8]` references over cross-process shared memory.
        unsafe {
            std::ptr::copy_nonoverlapping(self.inner.as_ptr(), hdr.as_mut_ptr(), hdr.len());
        }
        if hdr[0..8] != SHM_MAGIC {
            return Err("invalid shared-memory magic".into());
        }
        let version = u32::from_le_bytes(hdr[8..12].try_into().unwrap());
        let width = u32::from_le_bytes(hdr[12..16].try_into().unwrap());
        let height = u32::from_le_bytes(hdr[16..20].try_into().unwrap());
        let stride = u32::from_le_bytes(hdr[20..24].try_into().unwrap()) as usize;
        let slots = u32::from_le_bytes(hdr[24..28].try_into().unwrap()) as usize;
        if version != SHM_VERSION
            || width != self.width
            || height != self.height
            || stride != self.slot_stride
            || slots != RING_SLOTS
        {
            return Err(format!(
                "shared-memory header mismatch: got v{version} {width}x{height} stride={stride} slots={slots}"
            ));
        }
        Ok(())
    }

    fn slot_offset(&self, slot: usize) -> Result<usize, String> {
        if slot >= RING_SLOTS {
            return Err(format!("slot {slot} out of range 0..{RING_SLOTS}"));
        }
        let off = HEADER_SIZE + slot * self.slot_stride;
        debug_assert!(off + self.pixel_bytes <= self.total_bytes);
        Ok(off)
    }

    /// Copies one slot out of cross-process shared memory into a newly allocated private buffer
    /// using raw pointers + Acquire fence (never forming `&[u8]` references to SHM).
    fn read_slot_to_vec(&self, slot: usize) -> Result<Vec<u8>, String> {
        let off = self.slot_offset(slot)?;
        fence(Ordering::Acquire);
        let mut out = Vec::with_capacity(self.pixel_bytes);
        // SAFETY: `off + self.pixel_bytes <= self.total_bytes`; `out` has capacity `self.pixel_bytes`
        // and does not overlap with the OS shared-memory mapping.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.inner.as_ptr().add(off),
                out.as_mut_ptr(),
                self.pixel_bytes,
            );
            out.set_len(self.pixel_bytes);
        }
        Ok(out)
    }

    /// Copies a rendered private pixel buffer into one slot of cross-process shared memory using
    /// raw pointers + Release fence (never forming `&mut [u8]` references to SHM).
    fn write_slot_from(&mut self, slot: usize, src: &[u8]) -> Result<(), String> {
        if src.len() != self.pixel_bytes {
            return Err(format!(
                "slot write size mismatch: got {}, expected {}",
                src.len(),
                self.pixel_bytes
            ));
        }
        let off = self.slot_offset(slot)?;
        // SAFETY: `off + self.pixel_bytes <= self.total_bytes`; `src` is a private slice that
        // does not overlap with the OS shared-memory mapping.
        unsafe {
            std::ptr::copy_nonoverlapping(
                src.as_ptr(),
                self.inner.as_ptr().add(off),
                self.pixel_bytes,
            );
        }
        fence(Ordering::Release);
        Ok(())
    }
}

type BoxReader = Box<dyn Read + Send>;
type BoxWriter = Box<dyn Write + Send>;

#[cfg(windows)]
mod os {
    use super::{BoxReader, BoxWriter, TOKEN_LEN, authenticate_host_handshake};
    use std::ffi::c_void;
    use std::io::{self, Read, Write};
    use std::ptr::{null, null_mut};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::Duration;

    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const PAGE_READWRITE: u32 = 0x04;
    const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
    const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;
    const PIPE_ACCESS_OUTBOUND: u32 = 0x0000_0002;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_INFO_CLASS: u32 = 1;
    const SDDL_REVISION_1: u32 = 1;
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;

    #[repr(C)]
    struct SecurityAttributes {
        length: u32,
        security_descriptor: *mut c_void,
        inherit_handle: i32,
    }

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct TokenUser {
        user: SidAndAttributes,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        safe fn GetCurrentProcess() -> *mut c_void;
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
        fn CreateFileMappingW(
            file: *mut c_void,
            attrs: *const c_void,
            protect: u32,
            max_high: u32,
            max_low: u32,
            name: *const u16,
        ) -> *mut c_void;
        fn OpenFileMappingW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
        fn MapViewOfFile(
            mapping: *mut c_void,
            access: u32,
            offset_high: u32,
            offset_low: u32,
            bytes: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(base: *const c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn CreateNamedPipeW(
            name: *const u16,
            open_mode: u32,
            pipe_mode: u32,
            max_instances: u32,
            out_buf: u32,
            in_buf: u32,
            default_timeout: u32,
            security: *const c_void,
        ) -> *mut c_void;
        fn ConnectNamedPipe(pipe: *mut c_void, overlapped: *mut c_void) -> i32;
        fn CancelIoEx(handle: *mut c_void, overlapped: *mut c_void) -> i32;
        fn CreateFileW(
            name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security: *const c_void,
            creation: u32,
            flags: u32,
            template: *mut c_void,
        ) -> *mut c_void;
        fn ReadFile(
            file: *mut c_void,
            buf: *mut u8,
            len: u32,
            read: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn WriteFile(
            file: *mut c_void,
            buf: *const u8,
            len: u32,
            written: *mut u32,
            overlapped: *mut c_void,
        ) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut c_void,
            info_class: u32,
            info: *mut c_void,
            info_len: u32,
            return_len: *mut u32,
        ) -> i32;
        fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_sd: *const u16,
            string_sd_revision: u32,
            sd: *mut *mut c_void,
            sd_size: *mut u32,
        ) -> i32;
    }

    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(alg: *mut c_void, buf: *mut u8, len: u32, flags: u32) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct OwnerSecurityDescriptor {
        sd: *mut c_void,
    }

    impl OwnerSecurityDescriptor {
        /// Builds a protected owner-only DACL (`D:P(A;;GA;;;<current-user-SID>)`, `EK10`).
        fn current_user() -> Result<Self, String> {
            let mut token_raw: *mut c_void = null_mut();
            // SAFETY: querying the current process token with TOKEN_QUERY.
            let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw) };
            if ok == 0 || token_raw.is_null() {
                return Err(format!(
                    "OpenProcessToken failed: {}",
                    io::Error::last_os_error()
                ));
            }
            let _token_guard = RawHandle(token_raw);

            let mut needed = 0u32;
            // SAFETY: probe buffer size for TokenUser.
            let _ = unsafe {
                GetTokenInformation(token_raw, TOKEN_USER_INFO_CLASS, null_mut(), 0, &mut needed)
            };
            let err = unsafe { GetLastError() };
            if needed == 0 || err != ERROR_INSUFFICIENT_BUFFER {
                return Err(format!(
                    "GetTokenInformation(size) failed (Win32 {err}, needed={needed})"
                ));
            }
            // Allocate word-aligned storage so casting to `TokenUser` is properly aligned.
            let words = (needed as usize).div_ceil(size_of::<usize>());
            let mut buf = vec![0usize; words];
            let byte_len = (words * size_of::<usize>()) as u32;
            // SAFETY: `buf` is at least `needed` bytes and pointer-aligned.
            let ok = unsafe {
                GetTokenInformation(
                    token_raw,
                    TOKEN_USER_INFO_CLASS,
                    buf.as_mut_ptr().cast(),
                    byte_len,
                    &mut needed,
                )
            };
            if ok == 0 {
                return Err(format!(
                    "GetTokenInformation(TokenUser) failed: {}",
                    io::Error::last_os_error()
                ));
            }
            // SAFETY: `GetTokenInformation` populated a valid `TokenUser` at the start of `buf`.
            let sid = unsafe { (*(buf.as_ptr() as *const TokenUser)).user.sid };
            let mut sid_ptr: *mut u16 = null_mut();
            // SAFETY: `sid` points into live `buf`; `sid_ptr` is freed via `LocalFree` below.
            let ok = unsafe { ConvertSidToStringSidW(sid, &mut sid_ptr) };
            if ok == 0 || sid_ptr.is_null() {
                return Err(format!(
                    "ConvertSidToStringSidW failed: {}",
                    io::Error::last_os_error()
                ));
            }
            let sid_string = {
                // SAFETY: `ConvertSidToStringSidW` returns a NUL-terminated UTF-16 string.
                let mut len = 0usize;
                unsafe {
                    while *sid_ptr.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(sid_ptr, len);
                    let decoded = String::from_utf16(slice)
                        .map_err(|e| format!("invalid UTF-16 SID string: {e}"));
                    LocalFree(sid_ptr.cast());
                    decoded?
                }
            };

            let sddl = wide(&format!("D:P(A;;GA;;;{sid_string})"));
            let mut sd: *mut c_void = null_mut();
            // SAFETY: `sddl` is a valid NUL-terminated UTF-16 SDDL string; freed in `Drop`.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    null_mut(),
                )
            };
            if ok == 0 || sd.is_null() {
                return Err(format!(
                    "ConvertStringSecurityDescriptorToSecurityDescriptorW failed: {}",
                    io::Error::last_os_error()
                ));
            }
            Ok(Self { sd })
        }

        fn attrs(&self) -> SecurityAttributes {
            SecurityAttributes {
                length: size_of::<SecurityAttributes>() as u32,
                security_descriptor: self.sd,
                inherit_handle: 0,
            }
        }
    }

    impl Drop for OwnerSecurityDescriptor {
        fn drop(&mut self) {
            if !self.sd.is_null() {
                // SAFETY: `self.sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
                unsafe {
                    LocalFree(self.sd);
                }
            }
        }
    }

    pub fn random_token() -> Result<[u8; TOKEN_LEN], String> {
        let mut token = [0u8; TOKEN_LEN];
        // SAFETY: `token` is a live writable 32-byte buffer; system RNG requires null alg.
        let status = unsafe {
            BCryptGenRandom(
                null_mut(),
                token.as_mut_ptr(),
                token.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(format!("BCryptGenRandom failed with NTSTATUS 0x{status:x}"));
        }
        Ok(token)
    }

    pub struct ShmHandle {
        mapping: *mut c_void,
        ptr: *mut u8,
    }

    impl ShmHandle {
        pub fn create(name_hint: &str, total_bytes: usize) -> Result<(Self, String), String> {
            let sd = OwnerSecurityDescriptor::current_user()?;
            let sa = sd.attrs();
            let name = format!("Local\\{name_hint}");
            let name_w = wide(&name);
            let high = ((total_bytes as u64) >> 32) as u32;
            let low = total_bytes as u32;
            // SAFETY: valid null-terminated UTF-16 name, owner-only DACL, pagefile-backed mapping.
            let mapping = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    (&sa as *const SecurityAttributes).cast(),
                    PAGE_READWRITE,
                    high,
                    low,
                    name_w.as_ptr(),
                )
            };
            if mapping.is_null() {
                return Err(format!(
                    "CreateFileMappingW({name}) failed: {}",
                    io::Error::last_os_error()
                ));
            }
            // Refuse pre-existing mappings to prevent local squatter attacks (EK10).
            if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                unsafe { CloseHandle(mapping) };
                return Err(format!(
                    "CreateFileMappingW({name}) refused: mapping already exists"
                ));
            }
            // SAFETY: `mapping` is a live file-mapping handle of size `total_bytes`.
            let ptr = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, total_bytes) };
            if ptr.is_null() {
                let err = io::Error::last_os_error();
                unsafe { CloseHandle(mapping) };
                return Err(format!("MapViewOfFile({name}) failed: {err}"));
            }
            Ok((
                Self {
                    mapping,
                    ptr: ptr.cast(),
                },
                name,
            ))
        }

        pub fn open(name: &str, total_bytes: usize) -> Result<Self, String> {
            let name_w = wide(name);
            // SAFETY: valid null-terminated UTF-16 name.
            let mapping = unsafe { OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name_w.as_ptr()) };
            if mapping.is_null() {
                return Err(format!(
                    "OpenFileMappingW({name}) failed: {}",
                    io::Error::last_os_error()
                ));
            }
            // SAFETY: `mapping` is valid for at least `total_bytes`.
            let ptr = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, total_bytes) };
            if ptr.is_null() {
                let err = io::Error::last_os_error();
                unsafe { CloseHandle(mapping) };
                return Err(format!("MapViewOfFile({name}) failed: {err}"));
            }
            Ok(Self {
                mapping,
                ptr: ptr.cast(),
            })
        }

        pub fn as_ptr(&self) -> *mut u8 {
            self.ptr
        }

        pub fn unlink_backing_name(&mut self) {
            // Windows file mappings are kernel-refcounted and disappear once all handles close.
        }
    }

    impl Drop for ShmHandle {
        fn drop(&mut self) {
            // SAFETY: `ptr` and `mapping` were created by `MapViewOfFile` / `*FileMappingW`.
            unsafe {
                if !self.ptr.is_null() {
                    UnmapViewOfFile(self.ptr.cast());
                }
                if !self.mapping.is_null() {
                    CloseHandle(self.mapping);
                }
            }
        }
    }

    struct RawHandle(*mut c_void);

    // SAFETY: Win32 handles are safely transferred across threads when uniquely owned.
    unsafe impl Send for RawHandle {}

    impl Drop for RawHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: uniquely owned kernel handle.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct HandleSlot {
        raw: Option<*mut c_void>,
        cancelled: bool,
    }

    // SAFETY: Win32 pipe handles are thread-safe kernel handles; access is serialised by `Mutex`.
    unsafe impl Send for HandleSlot {}

    /// Mutex-guarded handle slot so `CancelIoEx` never races with `CloseHandle`.
    struct GuardedHandle(Arc<Mutex<HandleSlot>>);

    impl GuardedHandle {
        fn new(raw: *mut c_void) -> Self {
            Self(Arc::new(Mutex::new(HandleSlot {
                raw: Some(raw),
                cancelled: false,
            })))
        }

        fn clone_canceller(&self) -> Self {
            Self(self.0.clone())
        }

        fn raw_if_active(&self) -> Option<*mut c_void> {
            let guard = self.0.lock().unwrap();
            if guard.cancelled { None } else { guard.raw }
        }

        fn cancel(&self) {
            let mut guard = self.0.lock().unwrap();
            guard.cancelled = true;
            if let Some(h) = guard.raw {
                // SAFETY: Mutex is held across `CancelIoEx`, preventing concurrent `CloseHandle`.
                unsafe {
                    CancelIoEx(h, null_mut());
                }
            }
        }

        fn close(&self) {
            let mut guard = self.0.lock().unwrap();
            if let Some(h) = guard.raw.take()
                && !h.is_null()
                && h != INVALID_HANDLE_VALUE
            {
                // SAFETY: Unique close under mutex; subsequent `cancel`/`close` see `None`.
                unsafe {
                    CloseHandle(h);
                }
            }
        }
    }

    struct PipeHandle(GuardedHandle);

    impl Drop for PipeHandle {
        fn drop(&mut self) {
            self.0.close();
        }
    }

    impl Read for PipeHandle {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(h) = self.0.raw_if_active() else {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pipe cancelled or closed",
                ));
            };
            let mut got = 0u32;
            let len = buf.len().min(u32::MAX as usize) as u32;
            // SAFETY: `buf` is valid for `len` writable bytes; `PipeHandle` owns `h` until `Drop`.
            let ok = unsafe { ReadFile(h, buf.as_mut_ptr(), len, &mut got, null_mut()) };
            if ok == 0 {
                let err = io::Error::last_os_error();
                // Broken pipe on peer shutdown maps to EOF (0 bytes).
                if err.raw_os_error() == Some(109) {
                    return Ok(0);
                }
                return Err(err);
            }
            Ok(got as usize)
        }
    }

    impl Write for PipeHandle {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let Some(h) = self.0.raw_if_active() else {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
            };
            let mut wrote = 0u32;
            let len = buf.len().min(u32::MAX as usize) as u32;
            // SAFETY: `buf` is valid for `len` readable bytes; `PipeHandle` owns `h` until `Drop`.
            let ok = unsafe { WriteFile(h, buf.as_ptr(), len, &mut wrote, null_mut()) };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(wrote as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            // `WriteFile` writes directly into the kernel named-pipe buffer; calling
            // `FlushFileBuffers` on a named pipe blocks until the peer drains every byte.
            Ok(())
        }
    }

    pub struct IpcServer {
        addr: String,
        c2h: Option<PipeHandle>,
        h2c: Option<PipeHandle>,
    }

    impl IpcServer {
        pub fn bind(name_hint: &str) -> Result<Self, String> {
            let sd = OwnerSecurityDescriptor::current_user()?;
            let sa = sd.attrs();
            let base = format!("\\\\.\\pipe\\{name_hint}");
            let c2h_name = wide(&format!("{base}-c2h"));
            let h2c_name = wide(&format!("{base}-h2c"));
            let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
            // SAFETY: valid UTF-16 pipe name, owner-only DACL, local clients only, first instance.
            let c2h = unsafe {
                CreateNamedPipeW(
                    c2h_name.as_ptr(),
                    PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    mode,
                    1,
                    65_536,
                    65_536,
                    0,
                    (&sa as *const SecurityAttributes).cast(),
                )
            };
            if c2h == INVALID_HANDLE_VALUE {
                return Err(format!(
                    "CreateNamedPipeW(c2h) failed: {}",
                    io::Error::last_os_error()
                ));
            }
            let c2h = PipeHandle(GuardedHandle::new(c2h));
            // SAFETY: valid UTF-16 pipe name, owner-only DACL, local clients only, first instance.
            let h2c = unsafe {
                CreateNamedPipeW(
                    h2c_name.as_ptr(),
                    PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    mode,
                    1,
                    65_536,
                    65_536,
                    0,
                    (&sa as *const SecurityAttributes).cast(),
                )
            };
            if h2c == INVALID_HANDLE_VALUE {
                return Err(format!(
                    "CreateNamedPipeW(h2c) failed: {}",
                    io::Error::last_os_error()
                ));
            }
            let h2c = PipeHandle(GuardedHandle::new(h2c));
            Ok(Self {
                addr: base,
                c2h: Some(c2h),
                h2c: Some(h2c),
            })
        }

        pub fn addr(&self) -> &str {
            &self.addr
        }

        /// Accepts the sidecar connection and authenticates the 256-bit `Hello` bearer token
        /// within one bounded `timeout` (`EK10`).
        pub fn accept_authenticated(
            mut self,
            expected_token: &[u8; TOKEN_LEN],
            timeout: Duration,
        ) -> Result<(BoxReader, BoxWriter), String> {
            let mut c2h = self.c2h.take().ok_or("pipe already accepted")?;
            let mut h2c = self.h2c.take().ok_or("pipe already accepted")?;
            let c2h_cancel = c2h.0.clone_canceller();
            let h2c_cancel = h2c.0.clone_canceller();
            let token = *expected_token;
            let (tx, rx) = mpsc::channel();
            let join = thread::Builder::new()
                .name("es2-pipe-accept".into())
                .spawn(move || {
                    let connect = |pipe: &PipeHandle| -> Result<(), String> {
                        let Some(h) = pipe.0.raw_if_active() else {
                            return Err("pipe cancelled before connect".into());
                        };
                        // SAFETY: `pipe` owns `h` until `Drop` and `CancelIoEx` is mutex-guarded.
                        let ok = unsafe { ConnectNamedPipe(h, null_mut()) };
                        if ok == 0 {
                            let code = unsafe { GetLastError() };
                            if code != ERROR_PIPE_CONNECTED {
                                return Err(format!("ConnectNamedPipe failed (Win32 {code})"));
                            }
                        }
                        Ok(())
                    };
                    let res = connect(&c2h)
                        .and_then(|()| connect(&h2c))
                        .and_then(|()| authenticate_host_handshake(&mut c2h, &mut h2c, &token));
                    let _ = tx.send(res.map(|()| (c2h, h2c)));
                })
                .map_err(|e| format!("spawn accept thread: {e}"))?;

            match rx.recv_timeout(timeout) {
                Ok(Ok((c2h, h2c))) => {
                    let _ = join.join();
                    Ok((Box::new(c2h), Box::new(h2c)))
                }
                Ok(Err(err)) => {
                    let _ = join.join();
                    Err(err)
                }
                Err(_) => {
                    // Cancel both pipes repeatedly until the accept thread exits its current
                    // blocking Win32 call; `GuardedHandle` serialises `CancelIoEx` with `CloseHandle`.
                    loop {
                        c2h_cancel.cancel();
                        h2c_cancel.cancel();
                        match rx.recv_timeout(Duration::from_millis(10)) {
                            Ok(_) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => {}
                        }
                    }
                    let _ = join.join();
                    Err(format!("sidecar handshake timed out after {timeout:?}"))
                }
            }
        }
    }

    pub fn ipc_connect(addr: &str) -> Result<(BoxReader, BoxWriter), String> {
        let c2h_w = wide(&format!("{addr}-c2h"));
        let h2c_w = wide(&format!("{addr}-h2c"));
        // SAFETY: opening existing named pipe endpoints created by host before child spawn.
        let writer = unsafe {
            CreateFileW(
                c2h_w.as_ptr(),
                GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if writer == INVALID_HANDLE_VALUE {
            return Err(format!(
                "CreateFileW({addr}-c2h) failed: {}",
                io::Error::last_os_error()
            ));
        }
        let writer = PipeHandle(GuardedHandle::new(writer));
        // SAFETY: opening existing named pipe endpoint.
        let reader = unsafe {
            CreateFileW(
                h2c_w.as_ptr(),
                GENERIC_READ,
                0,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if reader == INVALID_HANDLE_VALUE {
            return Err(format!(
                "CreateFileW({addr}-h2c) failed: {}",
                io::Error::last_os_error()
            ));
        }
        let reader = PipeHandle(GuardedHandle::new(reader));
        Ok((Box::new(reader), Box::new(writer)))
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::{BoxReader, BoxWriter, TOKEN_LEN, authenticate_host_handshake};
    use std::fs::{DirBuilder, File, OpenOptions};
    use std::io::{self, Read};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::thread;
    use std::time::{Duration, Instant};

    pub fn random_token() -> Result<[u8; TOKEN_LEN], String> {
        let mut token = [0u8; TOKEN_LEN];
        let mut f = File::open("/dev/urandom").map_err(|e| format!("open /dev/urandom: {e}"))?;
        f.read_exact(&mut token)
            .map_err(|e| format!("read /dev/urandom: {e}"))?;
        Ok(token)
    }

    /// Returns an owner-only `0700` runtime directory (`$XDG_RUNTIME_DIR/omnia` when available,
    /// otherwise a per-UID `0700` directory under `/dev/shm` or `$TMPDIR`).
    fn runtime_dir() -> Result<PathBuf, String> {
        // SAFETY: `geteuid` is always safe and cannot fail.
        let uid = unsafe { libc::geteuid() };
        let base = if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && Path::new(&dir).is_dir()
        {
            PathBuf::from(dir).join("omnia")
        } else if Path::new("/dev/shm").is_dir() {
            PathBuf::from(format!("/dev/shm/omnia-uid-{uid}"))
        } else {
            std::env::temp_dir().join(format!("omnia-uid-{uid}"))
        };
        match DirBuilder::new().mode(0o700).create(&base) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("create runtime dir {}: {err}", base.display())),
        }
        let meta = std::fs::symlink_metadata(&base)
            .map_err(|e| format!("lstat runtime dir {}: {e}", base.display()))?;
        if !meta.file_type().is_dir() {
            return Err(format!(
                "runtime dir {} is not a real directory",
                base.display()
            ));
        }
        if meta.uid() != uid {
            return Err(format!(
                "runtime dir {} owned by uid {}, expected {uid}",
                base.display(),
                meta.uid()
            ));
        }
        if (meta.mode() & 0o777) != 0o700 {
            std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("chmod 0700 {}: {e}", base.display()))?;
        }
        Ok(base)
    }

    fn verify_peer_uid(stream: &UnixStream) -> Result<(), String> {
        let mut cred = libc::ucred {
            pid: 0,
            uid: u32::MAX,
            gid: u32::MAX,
        };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` and `len` are valid writable out-parameters for `SO_PEERCRED`.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(format!(
                "getsockopt(SO_PEERCRED) failed: {}",
                io::Error::last_os_error()
            ));
        }
        // SAFETY: `geteuid` is always safe.
        let my_uid = unsafe { libc::geteuid() };
        if cred.uid != my_uid {
            return Err(format!(
                "refused peer uid {} (expected host uid {my_uid})",
                cred.uid
            ));
        }
        Ok(())
    }

    pub struct ShmHandle {
        ptr: *mut u8,
        total_bytes: usize,
        _file: File,
        unlink_path: Option<PathBuf>,
    }

    impl ShmHandle {
        pub fn create(name_hint: &str, total_bytes: usize) -> Result<(Self, String), String> {
            let path = runtime_dir()?.join(format!("{name_hint}.shm"));
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)
                .map_err(|e| format!("create shm {}: {e}", path.display()))?;
            if let Err(err) = file.set_len(total_bytes as u64) {
                let _ = std::fs::remove_file(&path);
                return Err(format!("ftruncate shm {}: {err}", path.display()));
            }
            // SAFETY: fd is valid, sized to `total_bytes`, and kept alive by `_file`.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    total_bytes,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                let err = io::Error::last_os_error();
                let _ = std::fs::remove_file(&path);
                return Err(format!("mmap shm {}: {err}", path.display()));
            }
            let name = path.to_string_lossy().into_owned();
            Ok((
                Self {
                    ptr: ptr.cast(),
                    total_bytes,
                    _file: file,
                    unlink_path: Some(path),
                },
                name,
            ))
        }

        pub fn open(name: &str, total_bytes: usize) -> Result<Self, String> {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(name)
                .map_err(|e| format!("open shm {name}: {e}"))?;
            let meta = file
                .metadata()
                .map_err(|e| format!("stat shm {name}: {e}"))?;
            if meta.len() < total_bytes as u64 {
                return Err(format!(
                    "shm {name} too small: {} < {total_bytes}",
                    meta.len()
                ));
            }
            // SAFETY: fd is valid and at least `total_bytes` long.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    total_bytes,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(format!("mmap shm {name}: {}", io::Error::last_os_error()));
            }
            Ok(Self {
                ptr: ptr.cast(),
                total_bytes,
                _file: file,
                unlink_path: None,
            })
        }

        pub fn as_ptr(&self) -> *mut u8 {
            self.ptr
        }

        pub fn unlink_backing_name(&mut self) {
            if let Some(path) = self.unlink_path.take() {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    impl Drop for ShmHandle {
        fn drop(&mut self) {
            // SAFETY: `ptr` was returned by `mmap` with length `total_bytes`.
            unsafe {
                libc::munmap(self.ptr.cast(), self.total_bytes);
            }
            self.unlink_backing_name();
        }
    }

    pub struct IpcServer {
        listener: UnixListener,
        addr: String,
        path: PathBuf,
    }

    impl IpcServer {
        pub fn bind(name_hint: &str) -> Result<Self, String> {
            let path = runtime_dir()?.join(format!("{name_hint}.sock"));
            let _ = std::fs::remove_file(&path);
            let listener = UnixListener::bind(&path)
                .map_err(|e| format!("bind uds {}: {e}", path.display()))?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("chmod uds {}: {e}", path.display()))?;
            let addr = path.to_string_lossy().into_owned();
            Ok(Self {
                listener,
                addr,
                path,
            })
        }

        pub fn addr(&self) -> &str {
            &self.addr
        }

        /// Accepts the sidecar connection, verifies `SO_PEERCRED` UID, and authenticates the
        /// 256-bit `Hello` bearer token within one bounded `timeout` (`EK10`).
        pub fn accept_authenticated(
            self,
            expected_token: &[u8; TOKEN_LEN],
            timeout: Duration,
        ) -> Result<(BoxReader, BoxWriter), String> {
            self.listener
                .set_nonblocking(true)
                .map_err(|e| format!("uds nonblocking: {e}"))?;
            let deadline = Instant::now() + timeout;
            let mut stream = loop {
                match self.listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        if Instant::now() >= deadline {
                            return Err(format!("uds accept timed out after {timeout:?}"));
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(err) => return Err(format!("uds accept: {err}")),
                }
            };
            verify_peer_uid(&stream)?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!("sidecar handshake timed out after {timeout:?}"));
            }
            stream
                .set_nonblocking(false)
                .map_err(|e| format!("uds blocking: {e}"))?;
            stream
                .set_read_timeout(Some(remaining))
                .map_err(|e| format!("uds set_read_timeout: {e}"))?;
            stream
                .set_write_timeout(Some(remaining))
                .map_err(|e| format!("uds set_write_timeout: {e}"))?;
            let mut writer = stream.try_clone().map_err(|e| format!("uds clone: {e}"))?;
            authenticate_host_handshake(&mut stream, &mut writer, expected_token)?;
            stream
                .set_read_timeout(None)
                .map_err(|e| format!("uds clear read timeout: {e}"))?;
            stream
                .set_write_timeout(None)
                .map_err(|e| format!("uds clear write timeout: {e}"))?;
            Ok((Box::new(stream), Box::new(writer)))
        }
    }

    impl Drop for IpcServer {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    pub fn ipc_connect(addr: &str) -> Result<(BoxReader, BoxWriter), String> {
        let stream = UnixStream::connect(addr).map_err(|e| format!("connect uds {addr}: {e}"))?;
        let writer = stream.try_clone().map_err(|e| format!("uds clone: {e}"))?;
        Ok((Box::new(stream), Box::new(writer)))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod os {
    use super::{BoxReader, BoxWriter, TOKEN_LEN};
    use std::time::Duration;

    pub fn random_token() -> Result<[u8; TOKEN_LEN], String> {
        Err("plugin-surface spike is implemented for Windows and Linux only".into())
    }

    pub struct ShmHandle;

    impl ShmHandle {
        pub fn create(_name_hint: &str, _total_bytes: usize) -> Result<(Self, String), String> {
            Err("unsupported OS".into())
        }

        pub fn open(_name: &str, _total_bytes: usize) -> Result<Self, String> {
            Err("unsupported OS".into())
        }

        pub fn as_ptr(&self) -> *mut u8 {
            std::ptr::null_mut()
        }

        pub fn unlink_backing_name(&mut self) {}
    }

    pub struct IpcServer;

    impl IpcServer {
        pub fn bind(_name_hint: &str) -> Result<Self, String> {
            Err("unsupported OS".into())
        }

        pub fn addr(&self) -> &str {
            ""
        }

        pub fn accept_authenticated(
            self,
            _expected_token: &[u8; TOKEN_LEN],
            _timeout: Duration,
        ) -> Result<(BoxReader, BoxWriter), String> {
            Err("unsupported OS".into())
        }
    }

    pub fn ipc_connect(_addr: &str) -> Result<(BoxReader, BoxWriter), String> {
        Err("unsupported OS".into())
    }
}

// ---- Sidecar process (--sidecar) ------------------------------------------------------------

struct SidecarState {
    streaming: bool,
    shutdown: bool,
    slot_busy: [bool; RING_SLOTS],
    pending_credits: u32,
    latest_input_seq: u64,
    cursor_x: f32,
    cursor_y: f32,
    last_key: u32,
}

impl SidecarState {
    fn new() -> Self {
        Self {
            streaming: true,
            shutdown: false,
            slot_busy: [false; RING_SLOTS],
            // Strict 1-in-flight swapchain credit: sidecar produces one frame per FrameAck.
            pending_credits: 1,
            latest_input_seq: 0,
            cursor_x: 100.0,
            cursor_y: 100.0,
            last_key: 0,
        }
    }

    fn take_free_slot(&mut self, hint: usize) -> Option<usize> {
        for offset in 0..RING_SLOTS {
            let idx = (hint + offset) % RING_SLOTS;
            if !self.slot_busy[idx] {
                self.slot_busy[idx] = true;
                return Some(idx);
            }
        }
        None
    }
}

/// Builds a pre-rendered BGRA8 workbench background (grid + subtle vignette) once per sidecar.
fn build_base_frame(width: u32, height: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
    let w = width as usize;
    let h = height as usize;
    for y in 0..h {
        let major_y = y % 64 == 0;
        let minor_y = y % 16 == 0;
        let row = &mut buf[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let major_x = x % 64 == 0;
            let minor_x = x % 16 == 0;
            // BGRA8 pixel format expected by GPUI's DirectX and wgpu polychrome atlases.
            let (b, g, r) = if major_x || major_y {
                (0x3a, 0x35, 0x32)
            } else if minor_x && minor_y {
                (0x4c, 0x46, 0x42)
            } else {
                (0x20, 0x1d, 0x1b)
            };
            let p = x * 4;
            row[p] = b;
            row[p + 1] = g;
            row[p + 2] = r;
            row[p + 3] = 0xff;
        }
    }
    buf
}

#[derive(Clone, Copy)]
struct FramePattern {
    width: u32,
    height: u32,
    frame_seq: u64,
    cursor_x: f32,
    cursor_y: f32,
    key_code: u32,
}

/// Renders one animated BGRA8 frame into `dst`, touching the full 1280x800 buffer every frame.
fn render_animated_bgra8(dst: &mut [u8], base: &[u8], pattern: FramePattern) {
    dst.copy_from_slice(base);
    let w = pattern.width as usize;
    let h = pattern.height as usize;
    // Moving 48 px animated horizontal waveform band across the frame.
    let band_h = 48.min(h);
    let band_y = ((pattern.frame_seq as usize) * 7) % (h.saturating_sub(band_h).max(1));
    let accent_b = 0xeb_u8;
    let accent_g = (0x60 + ((pattern.frame_seq * 3) % 0x70)) as u8;
    let accent_r = (0x2f + ((pattern.frame_seq * 5) % 0x80)) as u8;
    for y in band_y..(band_y + band_h).min(h) {
        let row = &mut dst[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let p = x * 4;
            row[p] = accent_b;
            row[p + 1] = accent_g;
            row[p + 2] = accent_r;
            row[p + 3] = 0xff;
        }
    }
    // Stamp a 24x24 cursor marker reflecting the latest forwarded pointer event.
    let cx = (pattern.cursor_x.clamp(0.0, (w.saturating_sub(1)) as f32)) as usize;
    let cy = (pattern.cursor_y.clamp(0.0, (h.saturating_sub(1)) as f32)) as usize;
    let x0 = cx.saturating_sub(12);
    let x1 = (cx + 12).min(w);
    let y0 = cy.saturating_sub(12);
    let y1 = (cy + 12).min(h);
    let key_tint = ((pattern.key_code * 37) & 0xff) as u8;
    for y in y0..y1 {
        let row = &mut dst[y * w * 4..(y + 1) * w * 4];
        for x in x0..x1 {
            let p = x * 4;
            row[p] = 0xa0;
            row[p + 1] = 0xe8;
            row[p + 2] = key_tint;
            row[p + 3] = 0xff;
        }
    }
}

fn run_sidecar(cfg: SidecarConfig) -> Result<(), String> {
    let mut token = [0u8; TOKEN_LEN];
    io::stdin()
        .read_exact(&mut token)
        .map_err(|e| format!("sidecar read bearer token from stdin: {e}"))?;
    let (reader, writer) = os::ipc_connect(&cfg.ipc_addr)?;
    let shm = ShmRing::open(&cfg.shm_name, cfg.width, cfg.height)?;
    run_sidecar_with_io(token, reader, writer, shm)
}

fn run_sidecar_with_io(
    token: [u8; TOKEN_LEN],
    mut reader: BoxReader,
    mut writer: BoxWriter,
    mut shm: ShmRing,
) -> Result<(), String> {
    write_sidecar_msg(&mut writer, &SidecarMsg::Hello { token })
        .map_err(|e| format!("sidecar send Hello: {e}"))?;
    match read_host_msg(&mut reader).map_err(|e| format!("sidecar read HelloAck: {e}"))? {
        HostMsg::HelloAck { accepted: true } => {}
        HostMsg::HelloAck { accepted: false } => return Err("host rejected bearer token".into()),
        other => return Err(format!("expected HelloAck, got {other:?}")),
    }

    let state = Arc::new((Mutex::new(SidecarState::new()), Condvar::new()));
    let reader_state = state.clone();
    let reader_thread = thread::Builder::new()
        .name("es2-sidecar-rx".into())
        .spawn(move || {
            loop {
                match read_host_msg(&mut reader) {
                    Ok(HostMsg::SetMode { streaming }) => {
                        let (lock, cv) = &*reader_state;
                        let mut st = lock.lock().unwrap();
                        st.streaming = streaming;
                        if streaming && st.pending_credits == 0 {
                            st.pending_credits = 1;
                        }
                        cv.notify_all();
                    }
                    Ok(HostMsg::FrameAck { slot, .. }) => {
                        let (lock, cv) = &*reader_state;
                        let mut st = lock.lock().unwrap();
                        if (slot as usize) < RING_SLOTS {
                            st.slot_busy[slot as usize] = false;
                        }
                        if st.streaming {
                            st.pending_credits = st.pending_credits.saturating_add(1).min(1);
                        }
                        cv.notify_all();
                    }
                    Ok(HostMsg::InputEvent {
                        input_seq,
                        x,
                        y,
                        key_code,
                        ..
                    }) => {
                        let (lock, cv) = &*reader_state;
                        let mut st = lock.lock().unwrap();
                        st.latest_input_seq = input_seq;
                        st.cursor_x = x;
                        st.cursor_y = y;
                        st.last_key = key_code;
                        cv.notify_all();
                    }
                    Ok(HostMsg::Shutdown) | Err(_) => {
                        let (lock, cv) = &*reader_state;
                        lock.lock().unwrap().shutdown = true;
                        cv.notify_all();
                        break;
                    }
                    Ok(HostMsg::HelloAck { .. }) => {}
                }
            }
        })
        .map_err(|e| format!("spawn sidecar reader: {e}"))?;

    let base = build_base_frame(shm.width, shm.height);
    let mut frame_buf = vec![0u8; shm.pixel_bytes];
    let started = Instant::now();
    let mut frame_seq = 0u64;
    let mut next_slot_hint = 0usize;
    let mut heartbeat_seq = 0u64;
    let mut last_heartbeat = Instant::now();

    loop {
        let work = {
            let (lock, cv) = &*state;
            let mut st = lock.lock().unwrap();
            loop {
                if st.shutdown {
                    break None;
                }
                if st.streaming
                    && st.pending_credits > 0
                    && let Some(slot) = st.take_free_slot(next_slot_hint)
                {
                    st.pending_credits -= 1;
                    next_slot_hint = (slot + 1) % RING_SLOTS;
                    break Some((
                        slot,
                        st.latest_input_seq,
                        st.cursor_x,
                        st.cursor_y,
                        st.last_key,
                    ));
                }
                let wait = if !st.streaming {
                    let elapsed = last_heartbeat.elapsed();
                    HEARTBEAT_INTERVAL
                        .saturating_sub(elapsed)
                        .max(Duration::from_millis(5))
                } else {
                    Duration::from_millis(50)
                };
                let (guard, timed_out) = cv.wait_timeout(st, wait).unwrap();
                st = guard;
                if st.shutdown {
                    break None;
                }
                if !st.streaming
                    && (timed_out.timed_out() || last_heartbeat.elapsed() >= HEARTBEAT_INTERVAL)
                {
                    heartbeat_seq += 1;
                    last_heartbeat = Instant::now();
                    drop(st);
                    if write_sidecar_msg(&mut writer, &SidecarMsg::Heartbeat { seq: heartbeat_seq })
                        .is_err()
                    {
                        return Ok(());
                    }
                    st = lock.lock().unwrap();
                }
            }
        };

        let Some((slot, echo_input_seq, cursor_x, cursor_y, key_code)) = work else {
            break;
        };
        frame_seq += 1;
        let width = shm.width;
        let height = shm.height;
        render_animated_bgra8(
            &mut frame_buf,
            &base,
            FramePattern {
                width,
                height,
                frame_seq,
                cursor_x,
                cursor_y,
                key_code,
            },
        );
        shm.write_slot_from(slot, &frame_buf)?;
        let produced_ns = started.elapsed().as_nanos() as u64;
        if write_sidecar_msg(
            &mut writer,
            &SidecarMsg::FrameReady {
                frame_seq,
                slot: slot as u8,
                width,
                height,
                echo_input_seq,
                produced_ns,
            },
        )
        .is_err()
        {
            break;
        }
    }

    drop(writer);
    let _ = reader_thread.join();
    Ok(())
}

// ---- Host-side off-UI-thread sidecar supervisor & mailbox (EINV6) ---------------------------

#[derive(Clone)]
struct IncomingFrame {
    frame_seq: u64,
    slot: u8,
    echo_input_seq: u64,
    image: Arc<RenderImage>,
}

struct WakeState {
    notified: AtomicBool,
    closed: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

impl WakeState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            notified: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            waker: Mutex::new(None),
        })
    }

    fn wake(&self) {
        self.notified.store(true, Ordering::Release);
        if let Some(w) = self.waker.lock().unwrap().take() {
            w.wake();
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(w) = self.waker.lock().unwrap().take() {
            w.wake();
        }
    }

    fn next(self: &Arc<Self>) -> WakeFuture {
        WakeFuture(self.clone())
    }
}

struct WakeFuture(Arc<WakeState>);

impl Future for WakeFuture {
    type Output = bool;

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<bool> {
        if self.0.notified.swap(false, Ordering::AcqRel) {
            return Poll::Ready(true);
        }
        if self.0.closed.load(Ordering::Acquire) {
            return Poll::Ready(false);
        }
        *self.0.waker.lock().unwrap() = Some(cx.waker().clone());
        if self.0.notified.swap(false, Ordering::AcqRel) {
            Poll::Ready(true)
        } else if self.0.closed.load(Ordering::Acquire) {
            Poll::Ready(false)
        } else {
            Poll::Pending
        }
    }
}

#[derive(Clone, Copy)]
struct PendingInput {
    seq: u64,
    kind: u8,
    dispatched_at: Instant,
    dispatched_frame: u32,
}

#[derive(Default)]
struct InputMetrics {
    pending: VecDeque<PendingInput>,
    pointer_ipc_rtt_ms: Vec<f64>,
    key_ipc_rtt_ms: Vec<f64>,
    pointer_present_ms: Vec<f64>,
    key_present_ms: Vec<f64>,
    pointer_present_frames: Vec<u32>,
    key_present_frames: Vec<u32>,
    pointer_sent: u64,
    key_sent: u64,
    ipc_echoed_seq: u64,
}

impl InputMetrics {
    fn record_ipc_echo(&mut self, echo_seq: u64, now: Instant) {
        if echo_seq <= self.ipc_echoed_seq {
            return;
        }
        self.ipc_echoed_seq = echo_seq;
        for entry in &self.pending {
            if entry.seq == echo_seq {
                let rtt_ms = now
                    .saturating_duration_since(entry.dispatched_at)
                    .as_secs_f64()
                    * 1000.0;
                if entry.kind == INPUT_POINTER_MOVE {
                    self.pointer_ipc_rtt_ms.push(rtt_ms);
                } else {
                    self.key_ipc_rtt_ms.push(rtt_ms);
                }
                break;
            }
        }
    }

    fn record_presented(&mut self, echo_seq: u64, present_frame: u32, now: Instant) {
        while let Some(front) = self.pending.front() {
            if front.seq <= echo_seq {
                let entry = self.pending.pop_front().unwrap();
                let ms = now
                    .saturating_duration_since(entry.dispatched_at)
                    .as_secs_f64()
                    * 1000.0;
                let df = present_frame.saturating_sub(entry.dispatched_frame);
                if entry.kind == INPUT_POINTER_MOVE {
                    self.pointer_present_ms.push(ms);
                    self.pointer_present_frames.push(df);
                } else {
                    self.key_present_ms.push(ms);
                    self.key_present_frames.push(df);
                }
            } else {
                break;
            }
        }
    }
}

struct Mailbox {
    latest: Mutex<Option<IncomingFrame>>,
    first_frame: Condvar,
    frames_received: AtomicU64,
    heartbeats_received: AtomicU64,
    shm_copy_ns_sum: AtomicU64,
    shm_copy_count: AtomicU64,
    input_metrics: Mutex<InputMetrics>,
    wake_enabled: AtomicBool,
    wake: Arc<WakeState>,
}

impl Mailbox {
    fn new(wake_enabled: bool) -> Arc<Self> {
        Arc::new(Self {
            latest: Mutex::new(None),
            first_frame: Condvar::new(),
            frames_received: AtomicU64::new(0),
            heartbeats_received: AtomicU64::new(0),
            shm_copy_ns_sum: AtomicU64::new(0),
            shm_copy_count: AtomicU64::new(0),
            input_metrics: Mutex::new(InputMetrics::default()),
            wake_enabled: AtomicBool::new(wake_enabled),
            wake: WakeState::new(),
        })
    }

    fn take_latest(&self) -> Option<IncomingFrame> {
        self.latest.lock().unwrap().take()
    }

    fn wait_for_first(&self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        let mut guard = self.latest.lock().unwrap();
        while guard.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!(
                    "timed out waiting {timeout:?} for first sidecar frame"
                ));
            }
            let (g, _) = self.first_frame.wait_timeout(guard, left).unwrap();
            guard = g;
        }
        Ok(())
    }
}

struct SidecarClient {
    tx: mpsc::Sender<HostMsg>,
    mailbox: Arc<Mailbox>,
    child: Option<Child>,
    reader_join: Option<JoinHandle<()>>,
    writer_join: Option<JoinHandle<()>>,
    next_input_seq: AtomicU64,
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn take(mut self) -> Child {
        self.0.take().expect("child guard already disarmed")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl SidecarClient {
    fn spawn(width: u32, height: u32, wake_ui_on_frame: bool) -> Result<Self, String> {
        let pid = std::process::id();
        let suffix = random_suffix_hex()?;
        let hint = format!("omnia-es2-{pid}-{suffix}");
        let mut shm = ShmRing::create(&hint, width, height)?;
        let server = os::IpcServer::bind(&hint)?;
        let token = random_token()?;

        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let child = Command::new(exe)
            .args([
                "spike",
                "plugin-surface",
                "--sidecar",
                "--ipc",
                server.addr(),
                "--shm",
                shm.name(),
                "--width",
                &width.to_string(),
                "--height",
                &height.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("spawn sidecar: {e}"))?;
        // Ensures the child process is terminated and reaped on any early error below.
        let mut child = ChildGuard(Some(child));

        let Some(mut stdin) = child.0.as_mut().and_then(|c| c.stdin.take()) else {
            return Err("sidecar stdin missing".into());
        };
        stdin
            .write_all(&token)
            .map_err(|e| format!("write bearer token to sidecar stdin: {e}"))?;
        drop(stdin);

        let (reader, mut writer) = server.accept_authenticated(&token, HANDSHAKE_TIMEOUT)?;
        // Both host and sidecar now hold active mappings; unlink Linux backing file early.
        shm.unlink_backing_name();

        let mailbox = Mailbox::new(wake_ui_on_frame);
        let (tx, rx) = mpsc::channel::<HostMsg>();

        let writer_join = thread::Builder::new()
            .name("es2-host-ipc-tx".into())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    let is_shutdown = matches!(msg, HostMsg::Shutdown);
                    if write_host_msg(&mut writer, &msg).is_err() || is_shutdown {
                        break;
                    }
                }
            })
            .map_err(|e| format!("spawn host ipc writer: {e}"))?;

        let rx_mailbox = mailbox.clone();
        let rx_tx = tx.clone();
        let reader_join =
            match thread::Builder::new()
                .name("es2-host-ipc-rx".into())
                .spawn(move || {
                    let mut reader = reader;
                    let shm = shm;
                    loop {
                        match read_sidecar_msg(&mut reader) {
                            Ok(SidecarMsg::FrameReady {
                                frame_seq,
                                slot,
                                width: fw,
                                height: fh,
                                echo_input_seq,
                                ..
                            }) => {
                                if fw != shm.width
                                    || fh != shm.height
                                    || (slot as usize) >= RING_SLOTS
                                {
                                    break;
                                }
                                let copy_start = Instant::now();
                                let Ok(raw) = shm.read_slot_to_vec(slot as usize) else {
                                    break;
                                };
                                let Some(rgba) = RgbaImage::from_raw(fw, fh, raw) else {
                                    break;
                                };
                                let image = Arc::new(RenderImage::new(vec![Frame::new(rgba)]));
                                let copy_ns = copy_start.elapsed().as_nanos() as u64;
                                rx_mailbox
                                    .shm_copy_ns_sum
                                    .fetch_add(copy_ns, Ordering::Relaxed);
                                rx_mailbox.shm_copy_count.fetch_add(1, Ordering::Relaxed);
                                let now = Instant::now();
                                rx_mailbox
                                    .input_metrics
                                    .lock()
                                    .unwrap()
                                    .record_ipc_echo(echo_input_seq, now);

                                let superseded = {
                                    let mut latest = rx_mailbox.latest.lock().unwrap();
                                    let prev = latest.replace(IncomingFrame {
                                        frame_seq,
                                        slot,
                                        echo_input_seq,
                                        image,
                                    });
                                    rx_mailbox.frames_received.fetch_add(1, Ordering::Relaxed);
                                    rx_mailbox.first_frame.notify_all();
                                    prev
                                };
                                // If a previous unread frame was overwritten in the mailbox, release its slot.
                                if let Some(old) = superseded {
                                    let _ = rx_tx.send(HostMsg::FrameAck {
                                        slot: old.slot,
                                        frame_seq: old.frame_seq,
                                    });
                                }
                                if rx_mailbox.wake_enabled.load(Ordering::Acquire) {
                                    rx_mailbox.wake.wake();
                                }
                            }
                            Ok(SidecarMsg::Heartbeat { .. }) => {
                                rx_mailbox
                                    .heartbeats_received
                                    .fetch_add(1, Ordering::Relaxed);
                            }
                            Ok(SidecarMsg::Hello { .. }) | Err(_) => {
                                rx_mailbox.wake.close();
                                break;
                            }
                        }
                    }
                }) {
                Ok(join) => join,
                Err(e) => {
                    drop(tx);
                    let _ = writer_join.join();
                    return Err(format!("spawn host ipc reader: {e}"));
                }
            };

        Ok(Self {
            tx,
            mailbox,
            child: Some(child.take()),
            reader_join: Some(reader_join),
            writer_join: Some(writer_join),
            next_input_seq: AtomicU64::new(0),
        })
    }

    fn send(&self, msg: HostMsg) {
        let _ = self.tx.send(msg);
    }

    fn forward_input(&self, kind: u8, x: f32, y: f32, key_code: u32, frame: u32) -> u64 {
        let seq = self.next_input_seq.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut m = self.mailbox.input_metrics.lock().unwrap();
            if kind == INPUT_POINTER_MOVE {
                m.pointer_sent += 1;
            } else {
                m.key_sent += 1;
            }
            m.pending.push_back(PendingInput {
                seq,
                kind,
                dispatched_at: Instant::now(),
                dispatched_frame: frame,
            });
        }
        self.send(HostMsg::InputEvent {
            input_seq: seq,
            kind,
            x,
            y,
            key_code,
        });
        seq
    }

    fn shutdown(&mut self) {
        self.mailbox.wake.close();
        let _ = self.tx.send(HostMsg::Shutdown);
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        if let Some(join) = self.writer_join.take() {
            let _ = join.join();
        }
        if let Some(join) = self.reader_join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for SidecarClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(any(windows, target_os = "linux", test))]
fn authenticate_host_handshake(
    reader: &mut impl Read,
    writer: &mut impl Write,
    expected_token: &[u8; TOKEN_LEN],
) -> Result<(), String> {
    let msg = read_sidecar_msg(reader).map_err(|e| format!("read sidecar Hello: {e}"))?;
    match msg {
        SidecarMsg::Hello { token } if constant_time_eq(&token, expected_token) => {
            write_host_msg(writer, &HostMsg::HelloAck { accepted: true })
                .map_err(|e| format!("send HelloAck(true): {e}"))?;
            Ok(())
        }
        SidecarMsg::Hello { .. } => {
            let _ = write_host_msg(writer, &HostMsg::HelloAck { accepted: false });
            Err("sidecar bearer token authentication failed".into())
        }
        other => {
            let _ = write_host_msg(writer, &HostMsg::HelloAck { accepted: false });
            Err(format!("expected Hello during handshake, got {other:?}"))
        }
    }
}

// ---- GPUI Sheet + ExternalSurfaceView -------------------------------------------------------

struct SheetAllocScope;

impl SheetPaintScope for SheetAllocScope {
    fn omnia(&self, paint: impl FnOnce()) {
        ours(paint);
    }

    fn gpui(&self, paint: impl FnOnce()) {
        not_ours(paint);
    }
}

struct SheetLayer {
    doc: SheetDocument,
    paints: Rc<Cell<u64>>,
}

impl Render for SheetLayer {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let doc = self.doc.clone();
        let paints = self.paints.clone();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                paints.set(paints.get() + 1);
                let view =
                    SheetView::with_document(Camera::new(Pt::ZERO, 1., bounds), &GRAPHITE, doc);
                window.paint_layer(|window| {
                    view.paint_with_scope(bounds, window, cx, &SheetAllocScope)
                });
            },
        )
        .size_full()
    }
}

fn make_keeper_image() -> Arc<RenderImage> {
    let buf = RgbaImage::from_raw(1, 1, vec![0, 0, 0, 0]).expect("1x1 keeper");
    Arc::new(RenderImage::new(vec![Frame::new(buf)]))
}

fn make_static_surface_image(width: u32, height: u32) -> Arc<RenderImage> {
    let base = build_base_frame(width, height);
    let mut raw = vec![0u8; base.len()];
    render_animated_bgra8(
        &mut raw,
        &base,
        FramePattern {
            width,
            height,
            frame_seq: 1,
            cursor_x: 100.0,
            cursor_y: 100.0,
            key_code: 0,
        },
    );
    let rgba = RgbaImage::from_raw(width, height, raw).expect("static bgra8 image");
    Arc::new(RenderImage::new(vec![Frame::new(rgba)]))
}

struct SurfacePaintState {
    current: Option<Arc<RenderImage>>,
    current_painted: bool,
    retired_to_drop: Vec<Arc<RenderImage>>,
    keeper: Option<Arc<RenderImage>>,
    keeper_pinned: bool,
    atlas_mode: AtlasMode,
    paints: u64,
    last_paint_ms: Option<f64>,
    last_presented_seq: u64,
    last_presented_echo: u64,
    pending_seq: u64,
    pending_echo: u64,
}

struct SurfaceElement {
    state: Rc<RefCell<SurfacePaintState>>,
}

impl Element for SurfaceElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        let layout_id = not_ours(|| window.request_layout(style, [], cx));
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let started = Instant::now();
        let mut st = self.state.borrow_mut();
        st.paints += 1;

        // Drop every previously uploaded atlas entry before uploading the new frame so GPU memory stays bounded.
        for prev in st.retired_to_drop.drain(..) {
            let _ = not_ours(|| window.drop_image(prev));
        }

        if let Some(image) = st.current.clone() {
            not_ours(|| {
                window.paint_layer(|window| {
                    let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
                    // In Keeper mode, insert a 1x1 transparent sentinel immediately after frame 0
                    // so it allocates in the 1280x1024 polychrome page and keeps live_atlas_keys >= 1.
                    if st.atlas_mode == AtlasMode::Keeper && !st.keeper_pinned {
                        let keeper = st.keeper.get_or_insert_with(make_keeper_image).clone();
                        let tiny = Bounds::new(bounds.origin, size(px(1.0), px(1.0)));
                        let _ =
                            window.paint_image(tiny, tiny, Corners::default(), keeper, 0, false);
                        st.keeper_pinned = true;
                    }
                });
            });
            st.current_painted = true;
            st.last_presented_seq = st.pending_seq;
            st.last_presented_echo = st.pending_echo;
        }

        st.last_paint_ms = Some(started.elapsed().as_secs_f64() * 1000.0);
    }
}

struct ExternalSurfaceView {
    focus_handle: FocusHandle,
    paint_state: Rc<RefCell<SurfacePaintState>>,
    client: Option<Arc<SidecarClient>>,
    current_frame: Rc<Cell<u32>>,
    pointer_events_handled: u64,
    key_events_handled: u64,
}

impl ExternalSurfaceView {
    fn new(
        atlas_mode: AtlasMode,
        client: Option<Arc<SidecarClient>>,
        initial_image: Option<Arc<RenderImage>>,
        initial_seq: u64,
        current_frame: Rc<Cell<u32>>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            paint_state: Rc::new(RefCell::new(SurfacePaintState {
                current: initial_image,
                current_painted: false,
                retired_to_drop: Vec::new(),
                keeper: None,
                keeper_pinned: false,
                atlas_mode,
                paints: 0,
                last_paint_ms: None,
                last_presented_seq: 0,
                last_presented_echo: 0,
                pending_seq: initial_seq,
                pending_echo: 0,
            })),
            client,
            current_frame,
            pointer_events_handled: 0,
            key_events_handled: 0,
        }
    }

    fn install_frame(&mut self, incoming: IncomingFrame) {
        let mut st = self.paint_state.borrow_mut();
        if let Some(prev) = st.current.replace(incoming.image)
            && st.current_painted
        {
            st.retired_to_drop.push(prev);
        }
        st.current_painted = false;
        st.pending_seq = incoming.frame_seq;
        st.pending_echo = incoming.echo_input_seq;
    }

    fn paint_count(&self) -> u64 {
        self.paint_state.borrow().paints
    }

    fn take_last_paint_ms(&self) -> Option<f64> {
        self.paint_state.borrow_mut().last_paint_ms.take()
    }

    fn last_presented_echo(&self) -> u64 {
        self.paint_state.borrow().last_presented_echo
    }
}

impl Render for ExternalSurfaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, _| {
                this.pointer_events_handled += 1;
                if let Some(client) = &this.client {
                    let frame = this.current_frame.get();
                    client.forward_input(
                        INPUT_POINTER_MOVE,
                        f32::from(event.position.x),
                        f32::from(event.position.y),
                        0,
                        frame,
                    );
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, _| {
                this.key_events_handled += 1;
                if let Some(client) = &this.client {
                    let frame = this.current_frame.get();
                    let code = event.keystroke.key.bytes().next().map_or(0, u32::from);
                    client.forward_input(INPUT_KEY_DOWN, 320.0, 240.0, code, frame);
                }
            }))
            .child(SurfaceElement {
                state: self.paint_state.clone(),
            })
    }
}

// ---- Framed runner (stream / soak / baseline) -----------------------------------------------

#[derive(Clone, Copy)]
struct MemorySample {
    t_s: f64,
    frames: u32,
    private_mb: f64,
    working_set_mb: f64,
    peak_working_set_mb: f64,
    heap_live_mb: f64,
    heap_peak_mb: f64,
}

impl MemorySample {
    fn capture(t_s: f64, frames: u32) -> Self {
        let mb = |b: u64| round(b as f64 / (1024.0 * 1024.0));
        let mem = sys::memory();
        let (live, peak) = alloc::heap_bytes();
        Self {
            t_s: round(t_s),
            frames,
            private_mb: mem.map_or(0.0, |m| mb(m.private_bytes)),
            working_set_mb: mem.map_or(0.0, |m| mb(m.working_set_bytes)),
            peak_working_set_mb: mem.map_or(0.0, |m| mb(m.peak_working_set_bytes)),
            heap_live_mb: mb(live as u64),
            heap_peak_mb: mb(peak as u64),
        }
    }

    fn to_json(self) -> Value {
        json!({
            "t_s": self.t_s,
            "frames": self.frames,
            "private_mb": self.private_mb,
            "working_set_mb": self.working_set_mb,
            "peak_working_set_mb": self.peak_working_set_mb,
            "heap_live_mb": self.heap_live_mb,
            "heap_peak_mb": self.heap_peak_mb,
        })
    }
}

/// Ordinary least squares slope (units per minute) over `(t_s, y)` pairs.
fn linear_slope_per_min(points: &[(f64, f64)]) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    let n = points.len() as f64;
    let mean_x = points.iter().map(|(x, _)| *x).sum::<f64>() / n;
    let mean_y = points.iter().map(|(_, y)| *y).sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for &(x, y) in points {
        let dx = x - mean_x;
        num += dx * (y - mean_y);
        den += dx * dx;
    }
    if den.abs() < 1e-12 {
        return Some(0.0);
    }
    Some((num / den) * 60.0)
}

fn summarize_rss_timeline(timeline: &[MemorySample]) -> Value {
    let pick_median = |slice: &[MemorySample], f: fn(&MemorySample) -> f64| -> Option<f64> {
        let mut vals: Vec<f64> = slice.iter().map(f).collect();
        Summary::from_samples(&mut vals).map(|s| round(s.p50))
    };
    let n = timeline.len();
    let head = &timeline[..n.min(15)];
    let tail = &timeline[n.saturating_sub(15)..];
    let steady: Vec<&MemorySample> = if timeline.last().is_some_and(|s| s.t_s >= 20.0) {
        timeline.iter().filter(|s| s.t_s >= 10.0).collect()
    } else {
        timeline.iter().collect()
    };
    let priv_pts: Vec<(f64, f64)> = steady.iter().map(|s| (s.t_s, s.private_mb)).collect();
    let ws_pts: Vec<(f64, f64)> = steady.iter().map(|s| (s.t_s, s.working_set_mb)).collect();
    let first_priv = pick_median(head, |s| s.private_mb);
    let last_priv = pick_median(tail, |s| s.private_mb);
    let first_ws = pick_median(head, |s| s.working_set_mb);
    let last_ws = pick_median(tail, |s| s.working_set_mb);
    json!({
        "samples": n,
        "first_window_median_private_mb": first_priv,
        "last_window_median_private_mb": last_priv,
        "drift_private_mb": first_priv.zip(last_priv).map(|(a, b)| round(b - a)),
        "slope_private_mb_per_min": linear_slope_per_min(&priv_pts).map(round),
        "first_window_median_working_set_mb": first_ws,
        "last_window_median_working_set_mb": last_ws,
        "drift_working_set_mb": first_ws.zip(last_ws).map(|(a, b)| round(b - a)),
        "slope_working_set_mb_per_min": linear_slope_per_min(&ws_pts).map(round),
        "max_private_mb": timeline.iter().map(|s| s.private_mb).fold(0.0_f64, f64::max),
        "max_working_set_mb": timeline.iter().map(|s| s.working_set_mb).fold(0.0_f64, f64::max),
        "max_heap_live_mb": timeline.iter().map(|s| s.heap_live_mb).fold(0.0_f64, f64::max),
        "max_heap_peak_mb": timeline.iter().map(|s| s.heap_peak_mb).fold(0.0_f64, f64::max),
    })
}

struct BaselineSnapshot {
    at: Instant,
    frames: FrameDurationSnapshot,
    sheet_paints: u64,
    surface_paints: u64,
    sidecar_frames_rx: u64,
}

type Outcome = Rc<RefCell<Option<Result<Value, String>>>>;

struct FramedDriver {
    config: HostConfig,
    frame: u32,
    measured_frames: u32,
    baseline: Option<BaselineSnapshot>,
    previous_allocs: AllocCounts,
    allocs: Vec<AllocCounts>,
    surface_paint_ms: Vec<f64>,
    empty_mailbox_ticks: u64,
    next_paced_upload: Option<Instant>,
    sheet_paints_at_key_phase_start: Option<u64>,
    memory_timeline: Vec<MemorySample>,
    last_mem_sample: Option<Instant>,
    trace: Option<FrameTrace>,
    #[cfg(feature = "scene-counts")]
    polychrome_textures: std::collections::BTreeSet<(u8, u32)>,
}

struct FramedRunView {
    sheet: Entity<SheetLayer>,
    surface: Entity<ExternalSurfaceView>,
    client: Option<Arc<SidecarClient>>,
    current_frame: Rc<Cell<u32>>,
    driver: FramedDriver,
    outcome: Outcome,
}

enum PendingAction {
    Focus(FocusHandle),
    Dispatch(PlatformInput),
}

impl FramedRunView {
    fn next_input_action(&mut self, frame: u32, cx: &App) -> Option<PendingAction> {
        if self.driver.config.mode != Mode::Stream {
            return None;
        }
        let warmup = self.driver.config.warmup;
        let frames = self.driver.config.frames;
        // Focus surface once early in warm-up and establish pointer modality before baseline.
        if frame == 2 {
            return Some(PendingAction::Focus(
                self.surface.read(cx).focus_handle.clone(),
            ));
        }
        if frame + 2 == warmup {
            return Some(PendingAction::Dispatch(PlatformInput::MouseMove(
                MouseMoveEvent {
                    position: point(px(160.0), px(160.0)),
                    pressed_button: None,
                    modifiers: Modifiers::none(),
                },
            )));
        }
        if frame < warmup {
            return None;
        }
        let m = frame - warmup;
        let half = frames / 2;
        if m == half {
            self.driver.sheet_paints_at_key_phase_start = Some(self.sheet.read(cx).paints.get());
        }
        // Inject 1 real input every 10 measured frames: pointer moves in the first half, keys in the second.
        if m >= 10 && m + 10 < frames && m.is_multiple_of(10) {
            if m < half {
                let x =
                    120.0 + ((m * 13) % (self.driver.config.surface.0.saturating_sub(240))) as f32;
                let y =
                    120.0 + ((m * 7) % (self.driver.config.surface.1.saturating_sub(240))) as f32;
                return Some(PendingAction::Dispatch(PlatformInput::MouseMove(
                    MouseMoveEvent {
                        position: point(px(x), px(y)),
                        pressed_button: None,
                        modifiers: Modifiers::none(),
                    },
                )));
            } else if m > half {
                let key = match (m / 10) % 4 {
                    0 => "a",
                    1 => "b",
                    2 => "c",
                    _ => "d",
                };
                if let Ok(keystroke) = Keystroke::parse(key) {
                    return Some(PendingAction::Dispatch(PlatformInput::KeyDown(
                        KeyDownEvent {
                            keystroke,
                            is_held: false,
                            prefer_character_input: false,
                        },
                    )));
                }
            }
        }
        None
    }

    fn build_report(&mut self, window: &Window, cx: &App) -> Result<Value, String> {
        let driver = &mut self.driver;
        let base = driver.baseline.as_ref().ok_or("missing warm-up baseline")?;
        let end = window.frame_duration_snapshot();
        let draw = stats::delta(
            &end.draw_duration_histogram,
            &base.frames.draw_duration_histogram,
        )
        .ok_or("draw histogram subtraction failed")?;
        let dirty_to_present = stats::delta(
            &end.dirty_to_present_histogram,
            &base.frames.dirty_to_present_histogram,
        )
        .ok_or("dirty-to-present histogram subtraction failed")?;
        let present = stats::delta(
            &end.present_interval_histogram,
            &base.frames.present_interval_histogram,
        )
        .ok_or("present histogram subtraction failed")?;
        let by_refresh: Vec<_> = end
            .by_refresh_interval
            .iter()
            .map(|later| {
                match base
                    .frames
                    .by_refresh_interval
                    .iter()
                    .find(|b| b.refresh_interval == later.refresh_interval)
                {
                    Some(earlier) => later.since(earlier),
                    None => later.clone(),
                }
            })
            .collect();
        let work = stats::merged(by_refresh.iter().map(|c| &c.work))
            .ok_or("missing frame work histogram")?;
        let work_missed: u64 = by_refresh.iter().map(|r| r.missed_refreshes).sum();
        let refresh = window
            .refresh_interval(cx)
            .ok_or("unknown refresh interval")?;
        let over = |ratio| stats::count_over_refreshes(&present, refresh.as_nanos() as u64, ratio);
        let summary_hist = |h| Summary::from_nanos(h).map(|s| s.to_json());
        let alloc_summary = |pick: fn(&AllocCounts) -> u64| {
            let mut vals: Vec<f64> = driver.allocs.iter().map(|a| pick(a) as f64).collect();
            Summary::from_samples(&mut vals).map(|s| s.to_json())
        };
        let mut paint_samples = driver.surface_paint_ms.clone();
        let surface_paint_summary = Summary::from_samples(&mut paint_samples).map(|s| s.to_json());

        let wall_s = base.at.elapsed().as_secs_f64();
        let sheet_paints_end = self.sheet.read(cx).paints.get();
        let surface_paints_end = self.surface.read(cx).paint_count();
        let total_sheet_paints = sheet_paints_end.saturating_sub(base.sheet_paints);
        let sheet_paints_pointer = driver
            .sheet_paints_at_key_phase_start
            .map(|mid| mid.saturating_sub(base.sheet_paints))
            .unwrap_or(total_sheet_paints);
        let sheet_paints_key = driver
            .sheet_paints_at_key_phase_start
            .map(|mid| sheet_paints_end.saturating_sub(mid))
            .unwrap_or(0);
        let surface_paints = surface_paints_end.saturating_sub(base.surface_paints);

        let mut metrics = Map::new();
        memory_metrics(&mut metrics);
        metrics.extend([
            ("frame_ms".into(), json!(summary_hist(&work))),
            ("draw_ms".into(), json!(summary_hist(&draw))),
            (
                "dirty_to_present_ms".into(),
                json!(summary_hist(&dirty_to_present)),
            ),
            ("present_interval_ms".into(), json!(summary_hist(&present))),
            ("surface_paint_ms".into(), json!(surface_paint_summary)),
            ("missed_refreshes".into(), json!(over(1.5))),
            (
                "present_intervals_over_2_5_refreshes".into(),
                json!(over(2.5)),
            ),
            ("work_missed_refreshes".into(), json!(work_missed)),
            ("sheet_paints".into(), json!(total_sheet_paints)),
            (
                "sheet_paints_pointer_phase".into(),
                json!(sheet_paints_pointer),
            ),
            ("sheet_paints_key_phase".into(), json!(sheet_paints_key)),
            ("surface_paints".into(), json!(surface_paints)),
            (
                "allocs_per_frame".into(),
                json!({
                    "ours": alloc_summary(|a| a.ours_allocs),
                    "total": alloc_summary(|a| a.total_allocs),
                }),
            ),
        ]);

        let (sidecar_json, input_json) = if let Some(client) = &self.client {
            let rx_total = client
                .mailbox
                .frames_received
                .load(Ordering::Relaxed)
                .saturating_sub(base.sidecar_frames_rx);
            let copy_count = client.mailbox.shm_copy_count.load(Ordering::Relaxed);
            let copy_ns = client.mailbox.shm_copy_ns_sum.load(Ordering::Relaxed);
            let mean_copy_ms = if copy_count > 0 {
                round((copy_ns as f64 / copy_count as f64) / 1e6)
            } else {
                0.0
            };
            let mut im = client.mailbox.input_metrics.lock().unwrap();
            let summ = |v: &mut Vec<f64>| Summary::from_samples(v).map(|s| s.to_json());
            let frame_summ = |v: &[u32]| {
                let mut f: Vec<f64> = v.iter().map(|&n| f64::from(n)).collect();
                Summary::from_samples(&mut f).map(|s| s.to_json())
            };
            let mut all_present_ms = im.pointer_present_ms.clone();
            all_present_ms.extend_from_slice(&im.key_present_ms);
            let mut all_present_frames = im.pointer_present_frames.clone();
            all_present_frames.extend_from_slice(&im.key_present_frames);
            let input = json!({
                "pointer_sent": im.pointer_sent,
                "key_sent": im.key_sent,
                "pointer_handled": self.surface.read(cx).pointer_events_handled,
                "key_handled": self.surface.read(cx).key_events_handled,
                "pointer_ipc_rtt_ms": summ(&mut im.pointer_ipc_rtt_ms),
                "key_ipc_rtt_ms": summ(&mut im.key_ipc_rtt_ms),
                "pointer_to_present_ms": summ(&mut im.pointer_present_ms),
                "key_to_present_ms": summ(&mut im.key_present_ms),
                "pointer_to_present_frames": frame_summ(&im.pointer_present_frames),
                "key_to_present_frames": frame_summ(&im.key_present_frames),
                "combined_to_present_ms": summ(&mut all_present_ms),
                "combined_to_present_frames": frame_summ(&all_present_frames),
                "max_to_present_frames": all_present_frames.iter().copied().max(),
            });
            let sidecar = json!({
                "frames_received_measured": rx_total,
                "measured_stream_hz": round(surface_paints as f64 / wall_s),
                "empty_mailbox_ticks": driver.empty_mailbox_ticks,
                "mean_shm_to_image_copy_ms": mean_copy_ms,
                "shm_ring_slots": RING_SLOTS,
                "shm_slot_bytes": driver.config.surface.0 as u64 * driver.config.surface.1 as u64 * 4,
            });
            (Some(sidecar), Some(input))
        } else {
            (None, None)
        };

        #[cfg(feature = "scene-counts")]
        let atlas_json = json!({
            "atlas_mode": driver.config.atlas_mode.as_str(),
            "distinct_polychrome_texture_ids": driver.polychrome_textures.len(),
            "polychrome_texture_ids": driver
                .polychrome_textures
                .iter()
                .map(|(k, i)| format!("{k}:{i}"))
                .collect::<Vec<_>>(),
        });
        #[cfg(not(feature = "scene-counts"))]
        let atlas_json = json!({
            "atlas_mode": driver.config.atlas_mode.as_str(),
        });

        let mut report = json!({
            "schema": crate::compare::SCHEMA,
            "kind": "spike-plugin-surface",
            "config": {
                "mode": driver.config.mode.as_str(),
                "atlas_mode": driver.config.atlas_mode.as_str(),
                "frames": driver.config.frames,
                "warmup": driver.config.warmup,
                "hz": driver.config.hz,
                "seconds": driver.config.seconds,
                "surface_px": [driver.config.surface.0, driver.config.surface.1],
                "window_logical": [driver.config.size.0, driver.config.size.1],
                "sheet": SHEET.name(),
                "seed": STRESS_SEED,
                "scene_counts": cfg!(feature = "scene-counts"),
            },
            "environment": environment(window, cx),
            "frames": {
                "drawn": draw.len(),
                "presents": present.len(),
                "work_samples": work.len(),
                "measured_ticks": driver.measured_frames,
                "startup_draws": base
                    .frames
                    .draw_duration_histogram
                    .len()
                    .checked_sub(u64::from(driver.config.warmup)),
                "wall_s": round(wall_s),
            },
            "atlas": atlas_json,
            "sidecar": sidecar_json,
            "input": input_json,
            "metrics": metrics,
            "diagnostic_trace": driver.trace.as_mut().map(FrameTrace::collect),
        });
        if driver.config.mode == Mode::Soak {
            report["rss_stability"] = summarize_rss_timeline(&driver.memory_timeline);
            report["memory_timeline"] = json!(
                driver
                    .memory_timeline
                    .iter()
                    .copied()
                    .map(MemorySample::to_json)
                    .collect::<Vec<_>>()
            );
        }
        Ok(report)
    }
}

impl Render for FramedRunView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let outcome = self.outcome.clone();
        let root = cx.entity();
        window.on_next_frame(move |window, cx| {
            let (report, action, pending_ack) = root.update(cx, |view, root_cx| {
                let frame = view.driver.frame + 1;
                view.driver.frame = frame;
                view.current_frame.set(frame);
                let warmup = view.driver.config.warmup;
                let mode = view.driver.config.mode;

                #[cfg(feature = "scene-counts")]
                if frame > warmup {
                    let scene = window.rendered_scene();
                    for sprite in &scene.polychrome_sprites {
                        view.driver.polychrome_textures.insert((
                            sprite.tile.texture_id.kind as u8,
                            sprite.tile.texture_id.index,
                        ));
                    }
                }

                // Check input echo for the frame that just finished presenting.
                if let Some(client) = &view.client {
                    let presented_echo = view.surface.read(root_cx).last_presented_echo();
                    if presented_echo > 0 {
                        client
                            .mailbox
                            .input_metrics
                            .lock()
                            .unwrap()
                            .record_presented(
                                presented_echo,
                                frame.saturating_sub(1),
                                Instant::now(),
                            );
                    }
                }

                if frame > warmup {
                    view.driver.measured_frames += 1;
                    let allocs = AllocCounts::now().since(view.driver.previous_allocs);
                    ours(|| view.driver.allocs.push(allocs));
                    if let Some(ms) = view.surface.read(root_cx).take_last_paint_ms() {
                        ours(|| view.driver.surface_paint_ms.push(ms));
                    }
                    if mode == Mode::Soak {
                        let should_sample = view
                            .driver
                            .last_mem_sample
                            .is_none_or(|prev| prev.elapsed() >= Duration::from_secs(1));
                        if should_sample {
                            let elapsed_s = view
                                .driver
                                .baseline
                                .as_ref()
                                .map_or(0.0, |b| b.at.elapsed().as_secs_f64());
                            let sample =
                                MemorySample::capture(elapsed_s, view.driver.measured_frames);
                            view.driver.memory_timeline.push(sample);
                            view.driver.last_mem_sample = Some(Instant::now());
                        }
                    }
                } else {
                    let _ = view.surface.read(root_cx).take_last_paint_ms();
                }

                if frame == warmup {
                    let sidecar_rx = view
                        .client
                        .as_ref()
                        .map_or(0, |c| c.mailbox.frames_received.load(Ordering::Relaxed));
                    view.driver.baseline = Some(BaselineSnapshot {
                        at: Instant::now(),
                        frames: window.frame_duration_snapshot(),
                        sheet_paints: view.sheet.read(root_cx).paints.get(),
                        surface_paints: view.surface.read(root_cx).paint_count(),
                        sidecar_frames_rx: sidecar_rx,
                    });
                    if mode == Mode::Soak {
                        view.driver
                            .memory_timeline
                            .push(MemorySample::capture(0.0, 0));
                        view.driver.last_mem_sample = Some(Instant::now());
                    }
                }

                let finished = match mode {
                    Mode::Soak => view.driver.baseline.as_ref().is_some_and(|b| {
                        b.at.elapsed().as_secs_f64() >= view.driver.config.seconds
                    }),
                    Mode::Stream | Mode::Baseline => frame == warmup + view.driver.config.frames,
                    Mode::Idle => true,
                };
                if finished {
                    if mode == Mode::Soak {
                        let elapsed_s = view
                            .driver
                            .baseline
                            .as_ref()
                            .map_or(0.0, |b| b.at.elapsed().as_secs_f64());
                        view.driver.memory_timeline.push(MemorySample::capture(
                            elapsed_s,
                            view.driver.measured_frames,
                        ));
                    }
                    return (Some(view.build_report(window, root_cx)), None, None);
                }

                view.driver.previous_allocs = AllocCounts::now();
                let action = view.next_input_action(frame, root_cx);
                let mut pending_ack = None;

                let upload_due = if view.driver.config.hz > 0 {
                    let target_hz = f64::from(view.driver.config.hz);
                    let display_hz = window
                        .refresh_interval(root_cx)
                        .map_or(60.0, |d| 1.0 / d.as_secs_f64());
                    if display_hz > target_hz + 5.0 {
                        let now = Instant::now();
                        let step = Duration::from_secs_f64(1.0 / target_hz);
                        match view.driver.next_paced_upload {
                            None => {
                                view.driver.next_paced_upload = Some(now + step);
                                true
                            }
                            Some(due) if now >= due => {
                                let mut next = due + step;
                                if next < now {
                                    next = now + step;
                                }
                                view.driver.next_paced_upload = Some(next);
                                true
                            }
                            Some(_) => false,
                        }
                    } else {
                        true
                    }
                } else {
                    true
                };

                if upload_due && let Some(client) = &view.client {
                    if let Some(incoming) = client.mailbox.take_latest() {
                        let slot = incoming.slot;
                        let seq = incoming.frame_seq;
                        view.surface.update(root_cx, |surface, cx| {
                            surface.install_frame(incoming);
                            cx.notify();
                        });
                        pending_ack = Some((client.clone(), slot, seq));
                    } else if frame > warmup {
                        view.driver.empty_mailbox_ticks += 1;
                    }
                }
                // Keep 60 Hz frame demand for the benchmark window; SheetView stays cached (UB3).
                root_cx.notify();
                (None, action, pending_ack)
            });
            if let Some(action) = action {
                match action {
                    PendingAction::Focus(focus) => window.focus(&focus, cx),
                    PendingAction::Dispatch(event) => {
                        let _ = window.dispatch_event(event, cx);
                    }
                }
            }
            // Send FrameAck after any input dispatch so the sidecar sees InputEvent before
            // rendering the next frame into the released slot.
            if let Some((client, slot, frame_seq)) = pending_ack {
                client.send(HostMsg::FrameAck { slot, frame_seq });
            }
            if let Some(report) = report {
                *outcome.borrow_mut() = Some(report);
                cx.quit();
            }
        });

        let (sw, sh) = self.driver.config.surface;
        div()
            .relative()
            .size_full()
            .child(
                self.sheet
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
            .child(
                self.surface.clone().cached(
                    StyleRefinement::default()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .w(px(sw as f32))
                        .h(px(sh as f32)),
                ),
            )
    }
}

fn run_framed(config: HostConfig) -> Result<Value, String> {
    let budget = match config.mode {
        Mode::Soak => Duration::from_secs_f64(config.seconds + 60.0),
        _ => Duration::from_secs(45) + Duration::from_millis(80) * (config.frames + config.warmup),
    };
    watchdog("spike plugin-surface", budget);

    let tracing = std::env::var_os("OMNIA_BENCH_TRACE").is_some();
    let enabled_trace = tracing && gpui::set_trace_enabled(true);
    let doc = crate::generate::generate(StressSheet::Parts1k, STRESS_SEED);

    let (client, first_frame) = if config.mode == Mode::Baseline {
        (None, None)
    } else {
        let client = Arc::new(SidecarClient::spawn(
            config.surface.0,
            config.surface.1,
            false,
        )?);
        client.mailbox.wait_for_first(HANDSHAKE_TIMEOUT)?;
        let first = client
            .mailbox
            .take_latest()
            .ok_or("first sidecar frame missing")?;
        client.send(HostMsg::FrameAck {
            slot: first.slot,
            frame_seq: first.frame_seq,
        });
        (Some(client), Some(first))
    };

    let client_for_app = client.clone();
    let result = run_app("spike plugin-surface", move |cx, outcome| {
        register_sheet_fonts(SHEET, cx)?;
        let doc = cx.new(|_| doc);
        let options = window_options(config.size, cx, true);
        let opened = cx.open_window(options, move |window, cx| {
            #[cfg(not(target_os = "linux"))]
            window.resize(size(px(config.size.0), px(config.size.1)));
            #[cfg(target_os = "linux")]
            let _ = window;
            let trace = tracing.then(|| FrameTrace::new(cx));
            let sheet = cx.new(|_| SheetLayer {
                doc: SheetDocument::new(doc),
                paints: Rc::default(),
            });
            let current_frame = Rc::new(Cell::new(0u32));
            let (init_img, init_seq) = match first_frame {
                Some(f) => (Some(f.image), f.frame_seq),
                None => (
                    Some(make_static_surface_image(
                        config.surface.0,
                        config.surface.1,
                    )),
                    1,
                ),
            };
            let surface = cx.new(|cx| {
                ExternalSurfaceView::new(
                    config.atlas_mode,
                    client_for_app.clone(),
                    init_img,
                    init_seq,
                    current_frame.clone(),
                    cx,
                )
            });
            let alloc_cap = match config.mode {
                Mode::Soak => (config.seconds as usize * 70).max(512),
                _ => config.frames as usize + 16,
            };
            cx.new(|_| FramedRunView {
                sheet,
                surface,
                client: client_for_app,
                current_frame,
                driver: FramedDriver {
                    config,
                    frame: 0,
                    measured_frames: 0,
                    baseline: None,
                    previous_allocs: AllocCounts::now(),
                    allocs: Vec::with_capacity(alloc_cap),
                    surface_paint_ms: Vec::with_capacity(alloc_cap),
                    empty_mailbox_ticks: 0,
                    next_paced_upload: None,
                    sheet_paints_at_key_phase_start: None,
                    memory_timeline: Vec::with_capacity(128),
                    last_mem_sample: None,
                    trace,
                    #[cfg(feature = "scene-counts")]
                    polychrome_textures: Default::default(),
                },
                outcome,
            })
        });
        opened.map_err(|e| format!("open window: {e}"))?;
        cx.activate(true);
        Ok(())
    });

    if let Some(client) = client {
        client.send(HostMsg::Shutdown);
        // Drop strong reference; SidecarClient::drop waits for clean exit.
        drop(client);
    }
    if enabled_trace {
        gpui::set_trace_enabled(false);
    }
    result
}

// ---- Idle runner (UB4: 0 frames drawn when sidecar sends no damage) -------------------------

struct IdleSurfaceRoot {
    sheet: Entity<SheetLayer>,
    surface: Entity<ExternalSurfaceView>,
    surface_size: (u32, u32),
}

impl Render for IdleSurfaceRoot {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let (sw, sh) = self.surface_size;
        div()
            .relative()
            .size_full()
            .child(
                self.sheet
                    .clone()
                    .cached(StyleRefinement::default().size_full()),
            )
            .child(
                self.surface.clone().cached(
                    StyleRefinement::default()
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .w(px(sw as f32))
                        .h(px(sh as f32)),
                ),
            )
    }
}

fn run_idle(config: HostConfig) -> Result<Value, String> {
    let settle = Duration::from_millis(config.settle_ms);
    let measure = Duration::from_secs_f64(config.seconds);
    watchdog(
        "spike plugin-surface idle",
        settle + measure + Duration::from_secs(30),
    );

    let doc = crate::generate::generate(StressSheet::Parts1k, STRESS_SEED);
    let client = Arc::new(SidecarClient::spawn(
        config.surface.0,
        config.surface.1,
        true,
    )?);
    client.mailbox.wait_for_first(HANDSHAKE_TIMEOUT)?;
    let first = client
        .mailbox
        .take_latest()
        .ok_or("first sidecar frame missing")?;
    // Immediately switch sidecar into zero-damage idle mode (keeps IPC + heartbeats alive).
    client.send(HostMsg::SetMode { streaming: false });
    client.send(HostMsg::FrameAck {
        slot: first.slot,
        frame_seq: first.frame_seq,
    });

    let client_for_app = client.clone();
    let result = run_app("spike plugin-surface idle", move |cx, outcome| {
        register_sheet_fonts(SHEET, cx)?;
        let doc = cx.new(|_| doc);
        let options = window_options(config.size, cx, false);
        let mut sheet_out: Option<Entity<SheetLayer>> = None;
        let mut surface_out: Option<Entity<ExternalSurfaceView>> = None;
        let handle = cx
            .open_window(options, |window, cx| {
                #[cfg(not(target_os = "linux"))]
                window.resize(size(px(config.size.0), px(config.size.1)));
                #[cfg(target_os = "linux")]
                let _ = window;
                let sheet = cx.new(|_| SheetLayer {
                    doc: SheetDocument::new(doc),
                    paints: Rc::default(),
                });
                let surface = cx.new(|cx| {
                    ExternalSurfaceView::new(
                        config.atlas_mode,
                        Some(client_for_app.clone()),
                        Some(first.image),
                        first.frame_seq,
                        Rc::new(Cell::new(0)),
                        cx,
                    )
                });
                sheet_out = Some(sheet.clone());
                surface_out = Some(surface.clone());
                cx.new(|_| IdleSurfaceRoot {
                    sheet,
                    surface,
                    surface_size: config.surface,
                })
            })
            .map_err(|e| format!("open window: {e}"))?;
        cx.activate(true);

        let sheet = sheet_out.ok_or("sheet missing")?;
        let surface = surface_out.ok_or("surface missing")?;

        // Event-driven wake task: only wakes GPUI if an actual FrameReady arrives (zero polling).
        let wake_client = client_for_app.clone();
        let wake_surface = surface.clone();
        cx.spawn(async move |cx| {
            while wake_client.mailbox.wake.next().await {
                if let Some(incoming) = wake_client.mailbox.take_latest() {
                    let slot = incoming.slot;
                    let seq = incoming.frame_seq;
                    cx.update(|cx| {
                        wake_surface.update(cx, |s, cx| {
                            s.install_frame(incoming);
                            cx.notify();
                        });
                    });
                    wake_client.send(HostMsg::FrameAck {
                        slot,
                        frame_seq: seq,
                    });
                }
            }
        })
        .detach();

        let window_handle: gpui::AnyWindowHandle = handle.into();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(settle).await;
            let start = cx.update(|cx| {
                cx.update_window(window_handle, |_, window, cx| {
                    (
                        window
                            .frame_duration_snapshot()
                            .draw_duration_histogram
                            .len(),
                        surface.read(cx).paint_count(),
                        sheet.read(cx).paints.get(),
                        client_for_app
                            .mailbox
                            .heartbeats_received
                            .load(Ordering::Relaxed),
                        client_for_app
                            .mailbox
                            .frames_received
                            .load(Ordering::Relaxed),
                        sys::cpu_time(),
                        Instant::now(),
                    )
                })
            });
            cx.background_executor().timer(measure).await;
            let report = cx.update(|cx| {
                let (draws0, surf0, sheet0, hb0, rx0, cpu0, t0) =
                    start.map_err(|e| format!("idle baseline: {e}"))?;
                cx.update_window(window_handle, |_, window, cx| {
                    let draws1 = window
                        .frame_duration_snapshot()
                        .draw_duration_histogram
                        .len();
                    let surf1 = surface.read(cx).paint_count();
                    let sheet1 = sheet.read(cx).paints.get();
                    let hb1 = client_for_app
                        .mailbox
                        .heartbeats_received
                        .load(Ordering::Relaxed);
                    let rx1 = client_for_app
                        .mailbox
                        .frames_received
                        .load(Ordering::Relaxed);
                    let cpu1 = sys::cpu_time();
                    let wall_s = t0.elapsed().as_secs_f64();
                    let cpu_percent = cpu0
                        .zip(cpu1)
                        .map(|(a, b)| round(b.saturating_sub(a).as_secs_f64() / wall_s * 100.0));
                    let mut metrics = Map::new();
                    memory_metrics(&mut metrics);
                    metrics.insert("frames_drawn".into(), json!(draws1.saturating_sub(draws0)));
                    metrics.insert("surface_paints".into(), json!(surf1.saturating_sub(surf0)));
                    metrics.insert("sheet_paints".into(), json!(sheet1.saturating_sub(sheet0)));
                    metrics.insert("cpu_percent".into(), json!(cpu_percent));
                    json!({
                        "schema": crate::compare::SCHEMA,
                        "kind": "spike-plugin-surface-idle",
                        "config": {
                            "mode": "idle",
                            "atlas_mode": config.atlas_mode.as_str(),
                            "seconds": config.seconds,
                            "settle_ms": config.settle_ms,
                            "surface_px": [config.surface.0, config.surface.1],
                            "window_logical": [config.size.0, config.size.1],
                            "sheet": SHEET.name(),
                        },
                        "environment": environment(window, cx),
                        "idle": {
                            "wall_s": round(wall_s),
                            "initial_draws": draws0,
                            "initial_surface_paints": surf0,
                            "initial_sheet_paints": sheet0,
                            "sidecar_frames_during_idle": rx1.saturating_sub(rx0),
                            "sidecar_heartbeats_received": hb1.saturating_sub(hb0),
                        },
                        "metrics": metrics,
                    })
                })
                .map_err(|e| format!("idle finish: {e}"))
            });
            *outcome.borrow_mut() = Some(report);
            cx.update(|cx| cx.quit());
        })
        .detach();
        Ok(())
    });

    client.send(HostMsg::Shutdown);
    drop(client);
    result
}

// ---- Unit tests -----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn ek10_frame_codec_roundtrip_and_oversized_rejection() {
        let token = [0x5a; TOKEN_LEN];
        let sidecar_msgs = [
            SidecarMsg::Hello { token },
            SidecarMsg::FrameReady {
                frame_seq: 42,
                slot: 2,
                width: 1280,
                height: 800,
                echo_input_seq: 9,
                produced_ns: 123_456_789,
            },
            SidecarMsg::Heartbeat { seq: 7 },
        ];
        for msg in &sidecar_msgs {
            let mut buf = Vec::new();
            write_sidecar_msg(&mut buf, msg).unwrap();
            let decoded = read_sidecar_msg(&mut Cursor::new(&buf)).unwrap();
            assert_eq!(&decoded, msg);
        }

        let host_msgs = [
            HostMsg::HelloAck { accepted: true },
            HostMsg::SetMode { streaming: false },
            HostMsg::FrameAck {
                slot: 1,
                frame_seq: 99,
            },
            HostMsg::InputEvent {
                input_seq: 11,
                kind: INPUT_POINTER_MOVE,
                x: 640.5,
                y: 400.25,
                key_code: 65,
            },
            HostMsg::Shutdown,
        ];
        for msg in &host_msgs {
            let mut buf = Vec::new();
            write_host_msg(&mut buf, msg).unwrap();
            let decoded = read_host_msg(&mut Cursor::new(&buf)).unwrap();
            assert_eq!(&decoded, msg);
        }

        // EINV14: reject zero-length and > 4 MiB control frames before allocation.
        let zero_len = 0u32.to_le_bytes();
        assert!(read_raw_frame(&mut Cursor::new(&zero_len)).is_err());
        let huge_len = ((MAX_CONTROL_FRAME_BYTES as u32) + 1).to_le_bytes();
        assert!(read_raw_frame(&mut Cursor::new(&huge_len)).is_err());
    }

    #[test]
    fn ek10_ring_layout_bounds() {
        // Reject oversized dimensions (> EK10 8192x8192) or zero.
        assert!(ring_layout(0, 800).is_err());
        assert!(ring_layout(8193, 800).is_err());
        let (px, stride, total) = ring_layout(1280, 800).unwrap();
        assert_eq!(px, 1280 * 800 * 4);
        assert_eq!(stride % PAGE_SIZE, 0);
        assert_eq!(total, HEADER_SIZE + 3 * stride);
    }

    #[test]
    fn ek10_handshake_auth_in_memory() {
        let token = [0x42; TOKEN_LEN];
        let mut wrong = token;
        wrong[0] ^= 0xff;
        assert!(constant_time_eq(&token, &token));
        assert!(!constant_time_eq(&token, &wrong));

        // Valid bearer token returns Ok and sends HelloAck { accepted: true }.
        let mut hello_ok = Vec::new();
        write_sidecar_msg(&mut hello_ok, &SidecarMsg::Hello { token }).unwrap();
        let mut reply_ok = Vec::new();
        authenticate_host_handshake(&mut Cursor::new(&hello_ok), &mut reply_ok, &token).unwrap();
        assert_eq!(
            read_host_msg(&mut Cursor::new(&reply_ok)).unwrap(),
            HostMsg::HelloAck { accepted: true }
        );

        // Wrong bearer token fails and sends HelloAck { accepted: false } (EINV8, EINV14).
        let mut hello_bad = Vec::new();
        write_sidecar_msg(&mut hello_bad, &SidecarMsg::Hello { token: wrong }).unwrap();
        let mut reply_bad = Vec::new();
        assert!(
            authenticate_host_handshake(&mut Cursor::new(&hello_bad), &mut reply_bad, &token)
                .is_err()
        );
        assert_eq!(
            read_host_msg(&mut Cursor::new(&reply_bad)).unwrap(),
            HostMsg::HelloAck { accepted: false }
        );

        // Non-Hello first message fails and sends HelloAck { accepted: false }.
        let mut not_hello = Vec::new();
        write_sidecar_msg(&mut not_hello, &SidecarMsg::Heartbeat { seq: 1 }).unwrap();
        let mut reply_unexpected = Vec::new();
        assert!(
            authenticate_host_handshake(
                &mut Cursor::new(&not_hello),
                &mut reply_unexpected,
                &token,
            )
            .is_err()
        );
        assert_eq!(
            read_host_msg(&mut Cursor::new(&reply_unexpected)).unwrap(),
            HostMsg::HelloAck { accepted: false }
        );
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    #[test]
    fn ek10_unsupported_os_stubs_fail_cleanly() {
        assert!(random_token().is_err());
        assert!(random_suffix_hex().is_err());
        assert!(ShmRing::create("omnia-es2-unsupported", 64, 32).is_err());
        assert!(os::IpcServer::bind("omnia-es2-unsupported").is_err());
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn ek10_shm_ring_slot_layout_and_bounds() {
        // Reject oversized dimensions (> EK10 8192x8192) or zero.
        assert!(ring_layout(0, 800).is_err());
        assert!(ring_layout(8193, 800).is_err());
        let (px, stride, total) = ring_layout(1280, 800).unwrap();
        assert_eq!(px, 1280 * 800 * 4);
        assert_eq!(stride % PAGE_SIZE, 0);
        assert_eq!(total, HEADER_SIZE + 3 * stride);

        let hint = format!(
            "omnia-es2-test-shm-{}-{}",
            std::process::id(),
            random_suffix_hex().unwrap()
        );
        let mut host = ShmRing::create(&hint, 64, 32).unwrap();
        // Squatter / collision refusal: creating the same SHM name again must fail (EK10).
        assert!(ShmRing::create(&hint, 64, 32).is_err());
        let mut child = ShmRing::open(host.name(), 64, 32).unwrap();
        host.unlink_backing_name();

        for slot in 0..RING_SLOTS {
            let pattern = (slot as u8).wrapping_mul(37).wrapping_add(11);
            let src = vec![pattern; 64 * 32 * 4];
            child.write_slot_from(slot, &src).unwrap();
            let got = host.read_slot_to_vec(slot).unwrap();
            assert_eq!(got.len(), src.len());
            assert!(got.iter().all(|&b| b == pattern));
        }
        assert!(host.read_slot_to_vec(RING_SLOTS).is_err());
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn ek10_ipc_token_auth_accepts_valid_and_rejects_wrong_token() {
        let token = random_token().unwrap();
        let mut wrong = token;
        wrong[0] ^= 0xff;
        assert!(constant_time_eq(&token, &token));
        assert!(!constant_time_eq(&token, &wrong));

        // 1. Unauthenticated / wrong-token client is rejected (EINV8, EINV14).
        let hint_bad = format!(
            "omnia-es2-test-bad-{}-{}",
            std::process::id(),
            random_suffix_hex().unwrap()
        );
        let server = os::IpcServer::bind(&hint_bad).unwrap();
        // First-instance / collision refusal on Windows (`FILE_FLAG_FIRST_PIPE_INSTANCE`).
        #[cfg(windows)]
        assert!(os::IpcServer::bind(&hint_bad).is_err());
        let addr = server.addr().to_string();
        let rogue = thread::spawn(move || {
            let (mut r, mut w) = os::ipc_connect(&addr).unwrap();
            write_sidecar_msg(&mut w, &SidecarMsg::Hello { token: wrong }).unwrap();
            let ack = read_host_msg(&mut r).unwrap();
            assert_eq!(ack, HostMsg::HelloAck { accepted: false });
        });
        assert!(
            server
                .accept_authenticated(&token, HANDSHAKE_TIMEOUT)
                .is_err()
        );
        rogue.join().unwrap();

        // 2. Authenticated sidecar streams frames across all 3 slots, echoes input, and shuts down.
        let hint_ok = format!(
            "omnia-es2-test-ok-{}-{}",
            std::process::id(),
            random_suffix_hex().unwrap()
        );
        let mut host_shm = ShmRing::create(&hint_ok, 64, 64).unwrap();
        let shm_name = host_shm.name().to_string();
        let server = os::IpcServer::bind(&hint_ok).unwrap();
        let addr = server.addr().to_string();
        let sidecar = thread::spawn(move || {
            let (r, w) = os::ipc_connect(&addr).unwrap();
            let shm = ShmRing::open(&shm_name, 64, 64).unwrap();
            run_sidecar_with_io(token, r, w, shm).unwrap();
        });

        let (mut sr, mut sw) = server
            .accept_authenticated(&token, HANDSHAKE_TIMEOUT)
            .unwrap();
        host_shm.unlink_backing_name();

        let mut slots_seen = [false; RING_SLOTS];
        let mut echoed = false;
        for step in 0..9u64 {
            if step == 3 {
                write_host_msg(
                    &mut sw,
                    &HostMsg::InputEvent {
                        input_seq: 77,
                        kind: INPUT_POINTER_MOVE,
                        x: 32.0,
                        y: 32.0,
                        key_code: 0,
                    },
                )
                .unwrap();
            }
            match read_sidecar_msg(&mut sr).unwrap() {
                SidecarMsg::FrameReady {
                    frame_seq,
                    slot,
                    width,
                    height,
                    echo_input_seq,
                    ..
                } => {
                    assert_eq!((width, height), (64, 64));
                    slots_seen[slot as usize] = true;
                    assert_eq!(
                        host_shm.read_slot_to_vec(slot as usize).unwrap().len(),
                        64 * 64 * 4
                    );
                    if echo_input_seq == 77 {
                        echoed = true;
                    }
                    write_host_msg(&mut sw, &HostMsg::FrameAck { slot, frame_seq }).unwrap();
                }
                other => panic!("unexpected message: {other:?}"),
            }
        }
        assert!(slots_seen.iter().all(|&s| s), "all 3 ring slots exercised");
        assert!(echoed, "input_seq echoed by sidecar");

        write_host_msg(&mut sw, &HostMsg::SetMode { streaming: false }).unwrap();
        write_host_msg(&mut sw, &HostMsg::Shutdown).unwrap();
        sidecar.join().unwrap();
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn ek10_handshake_times_out_when_peer_stalls_without_hello() {
        let token = random_token().unwrap();
        let hint = format!(
            "omnia-es2-test-stall-{}-{}",
            std::process::id(),
            random_suffix_hex().unwrap()
        );
        let server = os::IpcServer::bind(&hint).unwrap();
        let addr = server.addr().to_string();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let peer = thread::spawn(move || {
            let _conn = os::ipc_connect(&addr).unwrap();
            // Hold the connection open without sending `Hello` until the host times out.
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
        });

        let timeout = Duration::from_millis(250);
        let started = Instant::now();
        let res = server.accept_authenticated(&token, timeout);
        let elapsed = started.elapsed();

        let _ = release_tx.send(());
        peer.join().unwrap();

        assert!(res.is_err(), "stalled peer must fail handshake timeout");
        assert!(
            elapsed < Duration::from_secs(2),
            "handshake timeout must return promptly, took {elapsed:?}"
        );
    }

    #[test]
    fn es2_rss_slope_calculation_is_exact() {
        let flat = [(10.0, 120.0), (30.0, 120.0), (60.0, 120.0)];
        assert!(linear_slope_per_min(&flat).unwrap().abs() < 1e-9);
        // +0.5 MiB every 30 s == +1.0 MiB/min
        let rising = [(0.0, 100.0), (30.0, 100.5), (60.0, 101.0)];
        assert!((linear_slope_per_min(&rising).unwrap() - 1.0).abs() < 1e-9);
    }
}
