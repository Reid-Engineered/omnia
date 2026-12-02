//! Binary framed IPC protocol over stdio between `omnia-sim-ngspice` and `omnia-ngspice-worker`
//! (`SD5`, `SK12`).
//!
//! Frame layout (all integers and `f64` little-endian):
//! `[tag: u8][payload_len: u32][payload: payload_len bytes]`
//!
//! Pre-allocation payload and count bounds prevent unbounded memory allocation on malformed or
//! truncated frames.

use std::io::{self, Read, Write};

/// Maximum encoded payload length for a single IPC frame (32 MiB).
pub const MAX_FRAME_BYTES: u32 = 32 * 1024 * 1024;
/// Maximum raw scalar channels requested from the worker (up to 64 differential probes = 128).
pub const MAX_RAW_CHANNELS: u16 = 128;
/// Maximum points buffered in a single streaming `SampleBatch`.
pub const MAX_BATCH_POINTS: u32 = 16_384;
/// Maximum items allowed in a single string-list field (e.g., netlist lines).
pub const MAX_STR_LIST_ITEMS: usize = 65_536;
/// Maximum diagnostic lines attached to a worker error frame.
pub const MAX_ERROR_DETAIL_LINES: usize = 128;
/// Maximum byte length of `Response::Error.message` on the wire.
pub const MAX_ERROR_MESSAGE_BYTES: usize = 4096;
/// Maximum byte length of a single diagnostic line in `Response::Error.detail_lines`.
pub const MAX_ERROR_DETAIL_LINE_BYTES: usize = 1024;

pub const TAG_PING: u8 = 0x01;
pub const TAG_RUN_OP: u8 = 0x02;
pub const TAG_RUN_DC: u8 = 0x03;
pub const TAG_RUN_AC: u8 = 0x04;
pub const TAG_RUN_TRAN: u8 = 0x05;
pub const TAG_PAUSE: u8 = 0x06;
pub const TAG_RESUME: u8 = 0x07;
pub const TAG_CANCEL: u8 = 0x08;
pub const TAG_SHUTDOWN: u8 = 0x09;

pub const TAG_READY: u8 = 0x81;
pub const TAG_OP_RESULT: u8 = 0x82;
pub const TAG_DC_RESULT: u8 = 0x83;
pub const TAG_AC_RESULT: u8 = 0x84;
pub const TAG_SAMPLE_BATCH: u8 = 0x85;
pub const TAG_PAUSED: u8 = 0x86;
pub const TAG_RESUMED: u8 = 0x87;
pub const TAG_RUN_DONE: u8 = 0x88;
pub const TAG_CANCELLED: u8 = 0x89;
pub const TAG_ERROR: u8 = 0x8A;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WorkerErrorKind {
    Init = 1,
    MissingSignal = 2,
    Solver = 3,
    Protocol = 4,
}

impl WorkerErrorKind {
    fn from_u8(v: u8) -> io::Result<Self> {
        match v {
            1 => Ok(Self::Init),
            2 => Ok(Self::MissingSignal),
            3 => Ok(Self::Solver),
            4 => Ok(Self::Protocol),
            other => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown worker error kind {other}"),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    Ping,
    RunOp {
        probes: Vec<String>,
        netlist: Vec<String>,
    },
    RunDc {
        probes: Vec<String>,
        netlist: Vec<String>,
    },
    RunAc {
        probes: Vec<String>,
        netlist: Vec<String>,
    },
    RunTran {
        probes: Vec<String>,
        netlist: Vec<String>,
        batch_size: u32,
    },
    Pause,
    Resume,
    Cancel,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Response {
    Ready,
    OpResult {
        values: Vec<f64>,
    },
    /// Each point has `1 + channels` `f64` values: `[axis, ch0, ch1, ...]`.
    DcResult {
        channels: u16,
        points: u32,
        data: Vec<f64>,
    },
    /// Each point has `1 + 2 * channels` `f64` values: `[freq_hz, ch0_re, ch0_im, ...]`.
    AcResult {
        channels: u16,
        points: u32,
        data: Vec<f64>,
    },
    /// Streaming transient batch. Each point has `1 + channels` `f64` values: `[t, ch0, ...]`.
    SampleBatch {
        channels: u16,
        points: u32,
        data: Vec<f64>,
    },
    Paused {
        sim_time_s: f64,
    },
    Resumed,
    RunDone {
        total_points: u64,
    },
    Cancelled {
        total_points: u64,
    },
    Error {
        kind: WorkerErrorKind,
        message: String,
        detail_lines: Vec<String>,
    },
}

fn write_raw_frame(w: &mut impl Write, tag: u8, payload: &[u8]) -> io::Result<()> {
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame too large"))?;
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame exceeds MAX_FRAME_BYTES",
        ));
    }
    let mut hdr = [0u8; 5];
    hdr[0] = tag;
    hdr[1..5].copy_from_slice(&len.to_le_bytes());
    w.write_all(&hdr)?;
    if !payload.is_empty() {
        w.write_all(payload)?;
    }
    Ok(())
}

fn read_raw_frame(r: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<Option<u8>> {
    let mut hdr = [0u8; 5];
    match r.read_exact(&mut hdr) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let tag = hdr[0];
    let len = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]);
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame length {len} exceeds limit {MAX_FRAME_BYTES}"),
        ));
    }
    buf.resize(len as usize, 0);
    if len > 0 {
        r.read_exact(buf)?;
    }
    Ok(Some(tag))
}

fn encode_str(out: &mut Vec<u8>, s: &str) {
    let b = s.as_bytes();
    out.extend_from_slice(&(b.len() as u32).to_le_bytes());
    out.extend_from_slice(b);
}

fn decode_str(input: &[u8], pos: &mut usize) -> io::Result<String> {
    let len = read_u32(input, pos)? as usize;
    if len > input.len().saturating_sub(*pos) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated string in frame",
        ));
    }
    let s = std::str::from_utf8(&input[*pos..*pos + len])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    *pos += len;
    Ok(s.to_owned())
}

fn encode_str_list(out: &mut Vec<u8>, items: &[String]) {
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for s in items {
        encode_str(out, s);
    }
}

fn decode_str_list(input: &[u8], pos: &mut usize, max_items: usize) -> io::Result<Vec<String>> {
    let count = read_u32(input, pos)? as usize;
    let remaining = input.len().saturating_sub(*pos);
    let min_bytes = count
        .checked_mul(4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "string list count overflow"))?;
    if count > max_items || min_bytes > remaining {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "string list count {count} exceeds bounds (max {max_items}, remaining {remaining} bytes)"
            ),
        ));
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(decode_str(input, pos)?);
    }
    Ok(out)
}

fn read_u8(input: &[u8], pos: &mut usize) -> io::Result<u8> {
    if input.len().saturating_sub(*pos) < 1 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated u8"));
    }
    let v = input[*pos];
    *pos += 1;
    Ok(v)
}

fn read_u16(input: &[u8], pos: &mut usize) -> io::Result<u16> {
    if input.len().saturating_sub(*pos) < 2 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated u16"));
    }
    let v = u16::from_le_bytes([input[*pos], input[*pos + 1]]);
    *pos += 2;
    Ok(v)
}

fn read_u32(input: &[u8], pos: &mut usize) -> io::Result<u32> {
    if input.len().saturating_sub(*pos) < 4 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated u32"));
    }
    let v = u32::from_le_bytes([
        input[*pos],
        input[*pos + 1],
        input[*pos + 2],
        input[*pos + 3],
    ]);
    *pos += 4;
    Ok(v)
}

fn read_u64(input: &[u8], pos: &mut usize) -> io::Result<u64> {
    if input.len().saturating_sub(*pos) < 8 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated u64"));
    }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&input[*pos..*pos + 8]);
    *pos += 8;
    Ok(u64::from_le_bytes(bytes))
}

fn read_f64(input: &[u8], pos: &mut usize) -> io::Result<f64> {
    if input.len().saturating_sub(*pos) < 8 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated f64"));
    }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&input[*pos..*pos + 8]);
    *pos += 8;
    Ok(f64::from_le_bytes(bytes))
}

pub fn validate_batch_size(batch_size: u32) -> io::Result<u32> {
    if batch_size == 0 || batch_size > MAX_BATCH_POINTS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("batch_size {batch_size} outside valid range 1..={MAX_BATCH_POINTS}"),
        ));
    }
    Ok(batch_size)
}

fn encode_probe_netlist(
    out: &mut Vec<u8>,
    probes: &[String],
    netlist: &[String],
) -> io::Result<()> {
    if probes.len() > MAX_RAW_CHANNELS as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "probes exceed MAX_RAW_CHANNELS",
        ));
    }
    if netlist.len() > MAX_STR_LIST_ITEMS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "netlist exceeds MAX_STR_LIST_ITEMS",
        ));
    }
    encode_str_list(out, probes);
    encode_str_list(out, netlist);
    Ok(())
}

pub fn write_request(w: &mut impl Write, req: &Request) -> io::Result<()> {
    let mut payload = Vec::new();
    match req {
        Request::Ping => write_raw_frame(w, TAG_PING, &[])?,
        Request::RunOp { probes, netlist } => {
            encode_probe_netlist(&mut payload, probes, netlist)?;
            write_raw_frame(w, TAG_RUN_OP, &payload)?;
        }
        Request::RunDc { probes, netlist } => {
            encode_probe_netlist(&mut payload, probes, netlist)?;
            write_raw_frame(w, TAG_RUN_DC, &payload)?;
        }
        Request::RunAc { probes, netlist } => {
            encode_probe_netlist(&mut payload, probes, netlist)?;
            write_raw_frame(w, TAG_RUN_AC, &payload)?;
        }
        Request::RunTran {
            probes,
            netlist,
            batch_size,
        } => {
            validate_batch_size(*batch_size)?;
            payload.extend_from_slice(&batch_size.to_le_bytes());
            encode_probe_netlist(&mut payload, probes, netlist)?;
            write_raw_frame(w, TAG_RUN_TRAN, &payload)?;
        }
        Request::Pause => write_raw_frame(w, TAG_PAUSE, &[])?,
        Request::Resume => write_raw_frame(w, TAG_RESUME, &[])?,
        Request::Cancel => write_raw_frame(w, TAG_CANCEL, &[])?,
        Request::Shutdown => write_raw_frame(w, TAG_SHUTDOWN, &[])?,
    }
    w.flush()
}

pub fn read_request(r: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<Option<Request>> {
    let Some(tag) = read_raw_frame(r, buf)? else {
        return Ok(None);
    };
    let mut pos = 0;
    let req = match tag {
        TAG_PING => Request::Ping,
        TAG_RUN_OP => {
            let probes = decode_str_list(buf, &mut pos, MAX_RAW_CHANNELS as usize)?;
            let netlist = decode_str_list(buf, &mut pos, MAX_STR_LIST_ITEMS)?;
            Request::RunOp { probes, netlist }
        }
        TAG_RUN_DC => {
            let probes = decode_str_list(buf, &mut pos, MAX_RAW_CHANNELS as usize)?;
            let netlist = decode_str_list(buf, &mut pos, MAX_STR_LIST_ITEMS)?;
            Request::RunDc { probes, netlist }
        }
        TAG_RUN_AC => {
            let probes = decode_str_list(buf, &mut pos, MAX_RAW_CHANNELS as usize)?;
            let netlist = decode_str_list(buf, &mut pos, MAX_STR_LIST_ITEMS)?;
            Request::RunAc { probes, netlist }
        }
        TAG_RUN_TRAN => {
            let batch_size = validate_batch_size(read_u32(buf, &mut pos)?)?;
            let probes = decode_str_list(buf, &mut pos, MAX_RAW_CHANNELS as usize)?;
            let netlist = decode_str_list(buf, &mut pos, MAX_STR_LIST_ITEMS)?;
            Request::RunTran {
                probes,
                netlist,
                batch_size,
            }
        }
        TAG_PAUSE => Request::Pause,
        TAG_RESUME => Request::Resume,
        TAG_CANCEL => Request::Cancel,
        TAG_SHUTDOWN => Request::Shutdown,
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown request tag 0x{other:02x}"),
            ));
        }
    };
    Ok(Some(req))
}

fn write_matrix_frame(
    w: &mut impl Write,
    tag: u8,
    channels: u16,
    points: u32,
    scalars_per_channel: usize,
    data: &[f64],
    scratch: &mut Vec<u8>,
) -> io::Result<()> {
    if channels > MAX_RAW_CHANNELS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "channel count exceeds MAX_RAW_CHANNELS",
        ));
    }
    let stride = 1usize + (channels as usize) * scalars_per_channel;
    let expected = (points as usize)
        .checked_mul(stride)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "matrix size overflow"))?;
    if data.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "matrix data length mismatch",
        ));
    }
    let payload_bytes = 6usize
        .checked_add(expected.checked_mul(8).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "matrix byte size overflow")
        })?)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "matrix byte size overflow"))?;
    if payload_bytes > MAX_FRAME_BYTES as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "matrix frame exceeds MAX_FRAME_BYTES",
        ));
    }
    scratch.clear();
    scratch.reserve(payload_bytes);
    scratch.extend_from_slice(&channels.to_le_bytes());
    scratch.extend_from_slice(&points.to_le_bytes());
    for &v in data {
        scratch.extend_from_slice(&v.to_le_bytes());
    }
    write_raw_frame(w, tag, scratch)
}

fn read_matrix_payload(
    buf: &[u8],
    pos: &mut usize,
    scalars_per_channel: usize,
    max_points: Option<u32>,
) -> io::Result<(u16, u32, Vec<f64>)> {
    let channels = read_u16(buf, pos)?;
    let points = read_u32(buf, pos)?;
    if channels > MAX_RAW_CHANNELS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("channel count {channels} exceeds MAX_RAW_CHANNELS ({MAX_RAW_CHANNELS})"),
        ));
    }
    if let Some(limit) = max_points
        && points > limit
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("point count {points} exceeds limit {limit}"),
        ));
    }
    let stride = 1usize + (channels as usize) * scalars_per_channel;
    let expected = (points as usize)
        .checked_mul(stride)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "matrix count overflow"))?;
    let required_bytes = expected
        .checked_mul(8)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "matrix byte overflow"))?;
    let remaining = buf.len().saturating_sub(*pos);
    if required_bytes != remaining || required_bytes > MAX_FRAME_BYTES as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "matrix payload mismatch: declared {required_bytes} bytes, frame has {remaining} bytes"
            ),
        ));
    }
    let mut data = Vec::with_capacity(expected);
    for _ in 0..expected {
        data.push(read_f64(buf, pos)?);
    }
    Ok((channels, points, data))
}

/// Zero-allocation helper to stream a `SampleBatch` directly from a caller-owned byte buffer.
pub fn write_sample_batch_raw(
    w: &mut impl Write,
    channels: u16,
    points: u32,
    samples_f64: &[f64],
    scratch: &mut Vec<u8>,
) -> io::Result<()> {
    if points > MAX_BATCH_POINTS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "sample batch exceeds MAX_BATCH_POINTS",
        ));
    }
    write_matrix_frame(
        w,
        TAG_SAMPLE_BATCH,
        channels,
        points,
        1,
        samples_f64,
        scratch,
    )
}

/// Truncates `s` to at most `max_bytes` on a valid UTF-8 character boundary.
fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Computes the maximum number of matrix rows that fit in one `DcResult` (`scalars_per_channel=1`)
/// or `AcResult` (`scalars_per_channel=2`) frame within `MAX_FRAME_BYTES`.
pub fn max_matrix_points_per_frame(channels: u16, scalars_per_channel: usize) -> usize {
    let stride = 1usize + (channels as usize) * scalars_per_channel;
    let row_bytes = stride.saturating_mul(8);
    let budget = (MAX_FRAME_BYTES as usize).saturating_sub(64);
    (budget / row_bytes).max(1)
}

pub fn write_response(w: &mut impl Write, resp: &Response) -> io::Result<()> {
    let mut payload = Vec::new();
    match resp {
        Response::Ready => write_raw_frame(w, TAG_READY, &[])?,
        Response::OpResult { values } => {
            if values.len() > MAX_RAW_CHANNELS as usize {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "op values exceed MAX_RAW_CHANNELS",
                ));
            }
            payload.extend_from_slice(&(values.len() as u32).to_le_bytes());
            for &v in values {
                payload.extend_from_slice(&v.to_le_bytes());
            }
            write_raw_frame(w, TAG_OP_RESULT, &payload)?;
        }
        Response::DcResult {
            channels,
            points,
            data,
        } => {
            write_matrix_frame(w, TAG_DC_RESULT, *channels, *points, 1, data, &mut payload)?;
        }
        Response::AcResult {
            channels,
            points,
            data,
        } => {
            write_matrix_frame(w, TAG_AC_RESULT, *channels, *points, 2, data, &mut payload)?;
        }
        Response::SampleBatch {
            channels,
            points,
            data,
        } => {
            write_sample_batch_raw(w, *channels, *points, data, &mut payload)?;
        }
        Response::Paused { sim_time_s } => {
            write_raw_frame(w, TAG_PAUSED, &sim_time_s.to_le_bytes())?;
        }
        Response::Resumed => write_raw_frame(w, TAG_RESUMED, &[])?,
        Response::RunDone { total_points } => {
            write_raw_frame(w, TAG_RUN_DONE, &total_points.to_le_bytes())?;
        }
        Response::Cancelled { total_points } => {
            write_raw_frame(w, TAG_CANCELLED, &total_points.to_le_bytes())?;
        }
        Response::Error {
            kind,
            message,
            detail_lines,
        } => {
            payload.push(*kind as u8);
            encode_str(
                &mut payload,
                truncate_utf8(message, MAX_ERROR_MESSAGE_BYTES),
            );
            let clamped = &detail_lines[..detail_lines.len().min(MAX_ERROR_DETAIL_LINES)];
            payload.extend_from_slice(&(clamped.len() as u32).to_le_bytes());
            for line in clamped {
                encode_str(
                    &mut payload,
                    truncate_utf8(line, MAX_ERROR_DETAIL_LINE_BYTES),
                );
            }
            write_raw_frame(w, TAG_ERROR, &payload)?;
        }
    }
    w.flush()
}

pub fn read_response(r: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<Option<Response>> {
    let Some(tag) = read_raw_frame(r, buf)? else {
        return Ok(None);
    };
    let mut pos = 0;
    let resp = match tag {
        TAG_READY => Response::Ready,
        TAG_OP_RESULT => {
            let count = read_u32(buf, &mut pos)? as usize;
            let remaining = buf.len().saturating_sub(pos);
            let required_bytes = count.checked_mul(8).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "op result count overflow")
            })?;
            if count > MAX_RAW_CHANNELS as usize
                || required_bytes != remaining
                || required_bytes > MAX_FRAME_BYTES as usize
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "op result count {count} ({required_bytes} bytes) invalid for payload ({remaining} bytes)"
                    ),
                ));
            }
            let mut values = Vec::with_capacity(count);
            for _ in 0..count {
                values.push(read_f64(buf, &mut pos)?);
            }
            Response::OpResult { values }
        }
        TAG_DC_RESULT => {
            let (channels, points, data) = read_matrix_payload(buf, &mut pos, 1, None)?;
            Response::DcResult {
                channels,
                points,
                data,
            }
        }
        TAG_AC_RESULT => {
            let (channels, points, data) = read_matrix_payload(buf, &mut pos, 2, None)?;
            Response::AcResult {
                channels,
                points,
                data,
            }
        }
        TAG_SAMPLE_BATCH => {
            let (channels, points, data) =
                read_matrix_payload(buf, &mut pos, 1, Some(MAX_BATCH_POINTS))?;
            Response::SampleBatch {
                channels,
                points,
                data,
            }
        }
        TAG_PAUSED => Response::Paused {
            sim_time_s: read_f64(buf, &mut pos)?,
        },
        TAG_RESUMED => Response::Resumed,
        TAG_RUN_DONE => Response::RunDone {
            total_points: read_u64(buf, &mut pos)?,
        },
        TAG_CANCELLED => Response::Cancelled {
            total_points: read_u64(buf, &mut pos)?,
        },
        TAG_ERROR => {
            let kind = WorkerErrorKind::from_u8(read_u8(buf, &mut pos)?)?;
            let message = decode_str(buf, &mut pos)?;
            let detail_lines = decode_str_list(buf, &mut pos, MAX_ERROR_DETAIL_LINES)?;
            Response::Error {
                kind,
                message,
                detail_lines,
            }
        }
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unknown response tag 0x{other:02x}"),
            ));
        }
    };
    Ok(Some(resp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn request_and_response_round_trip() {
        let requests = vec![
            Request::Ping,
            Request::RunOp {
                probes: vec!["n1".into(), "v1#branch".into()],
                netlist: vec!["* test".into(), ".op".into(), ".end".into()],
            },
            Request::RunDc {
                probes: vec!["n1".into()],
                netlist: vec!["* dc".into(), ".dc V1 0 5 1".into(), ".end".into()],
            },
            Request::RunAc {
                probes: vec!["n2".into()],
                netlist: vec!["* ac".into(), ".ac dec 10 10 1e5".into(), ".end".into()],
            },
            Request::RunTran {
                probes: vec!["n1".into()],
                netlist: vec!["* tran".into(), ".tran 1e-6 1e-3".into(), ".end".into()],
                batch_size: 128,
            },
            Request::Pause,
            Request::Resume,
            Request::Cancel,
            Request::Shutdown,
        ];
        let mut wire = Vec::new();
        for req in &requests {
            write_request(&mut wire, req).unwrap();
        }
        let mut cur = Cursor::new(wire);
        let mut buf = Vec::new();
        for expected in &requests {
            let got = read_request(&mut cur, &mut buf).unwrap().unwrap();
            assert_eq!(&got, expected);
        }
        assert_eq!(read_request(&mut cur, &mut buf).unwrap(), None);

        let responses = vec![
            Response::Ready,
            Response::OpResult {
                values: vec![3.333, -0.005],
            },
            Response::DcResult {
                channels: 1,
                points: 2,
                data: vec![0.0, 0.0, 5.0, 2.5],
            },
            Response::AcResult {
                channels: 1,
                points: 2,
                data: vec![100.0, 0.9, -0.1, 1000.0, 0.5, -0.5],
            },
            Response::SampleBatch {
                channels: 2,
                points: 1,
                data: vec![1e-4, 1.0, 2.0],
            },
            Response::Paused { sim_time_s: 0.005 },
            Response::Resumed,
            Response::RunDone { total_points: 42 },
            Response::Cancelled { total_points: 7 },
            Response::Error {
                kind: WorkerErrorKind::MissingSignal,
                message: "v(n99)".into(),
                detail_lines: vec!["stderr: no such vector".into()],
            },
        ];
        let mut rwire = Vec::new();
        for resp in &responses {
            write_response(&mut rwire, resp).unwrap();
        }
        let mut rcur = Cursor::new(rwire);
        for expected in &responses {
            let got = read_response(&mut rcur, &mut buf).unwrap().unwrap();
            assert_eq!(&got, expected);
        }
        assert_eq!(read_response(&mut rcur, &mut buf).unwrap(), None);
    }

    #[test]
    fn rejects_oversized_counts_without_allocation() {
        let mut buf = Vec::new();
        // Fake OpResult claiming 1_000_000 values in a 4-byte payload.
        let mut bad = vec![TAG_OP_RESULT];
        bad.extend_from_slice(&4u32.to_le_bytes());
        bad.extend_from_slice(&1_000_000u32.to_le_bytes());
        let mut cur = Cursor::new(bad);
        assert!(read_response(&mut cur, &mut buf).is_err());

        // Fake SampleBatch claiming MAX_BATCH_POINTS + 1 points.
        let mut bad_batch = vec![TAG_SAMPLE_BATCH];
        bad_batch.extend_from_slice(&6u32.to_le_bytes());
        bad_batch.extend_from_slice(&1u16.to_le_bytes());
        bad_batch.extend_from_slice(&(MAX_BATCH_POINTS + 1).to_le_bytes());
        let mut cur = Cursor::new(bad_batch);
        assert!(read_response(&mut cur, &mut buf).is_err());
    }

    #[test]
    fn multi_frame_dc_and_ac_chunking_round_trips() {
        // Verify max_matrix_points_per_frame stays strictly within MAX_FRAME_BYTES even for wide
        // channel counts, and that multiple DC/AC chunks round-trip cleanly before RunDone.
        let dc_cap = max_matrix_points_per_frame(MAX_RAW_CHANNELS, 1);
        assert!(dc_cap >= 1);
        let dc_row_bytes = (1usize + MAX_RAW_CHANNELS as usize) * 8;
        assert!(6 + dc_cap * dc_row_bytes <= MAX_FRAME_BYTES as usize);

        let ac_cap = max_matrix_points_per_frame(MAX_RAW_CHANNELS, 2);
        assert!(ac_cap >= 1);
        let ac_row_bytes = (1usize + 2 * MAX_RAW_CHANNELS as usize) * 8;
        assert!(6 + ac_cap * ac_row_bytes <= MAX_FRAME_BYTES as usize);

        let chunks = vec![
            Response::DcResult {
                channels: 2,
                points: 2,
                data: vec![0.0, 1.0, 2.0, 1.0, 1.5, 2.5],
            },
            Response::DcResult {
                channels: 2,
                points: 1,
                data: vec![2.0, 2.0, 3.0],
            },
            Response::RunDone { total_points: 3 },
            Response::AcResult {
                channels: 1,
                points: 1,
                data: vec![10.0, 1.0, 0.0],
            },
            Response::AcResult {
                channels: 1,
                points: 1,
                data: vec![100.0, 0.5, -0.5],
            },
            Response::RunDone { total_points: 2 },
        ];
        let mut wire = Vec::new();
        for resp in &chunks {
            write_response(&mut wire, resp).unwrap();
        }
        let mut cur = Cursor::new(wire);
        let mut buf = Vec::new();
        for expected in &chunks {
            let got = read_response(&mut cur, &mut buf).unwrap().unwrap();
            assert_eq!(&got, expected);
        }
        assert_eq!(read_response(&mut cur, &mut buf).unwrap(), None);
    }

    #[test]
    fn error_frame_truncates_utf8_safely() {
        // Multi-byte UTF-8 characters repeated past MAX_ERROR_MESSAGE_BYTES and
        // MAX_ERROR_DETAIL_LINE_BYTES.
        let long_msg = "⚡".repeat(2000); // 6000 bytes (3-byte UTF-8)
        let long_line = "Ω".repeat(1000); // 2000 bytes (2-byte UTF-8)
        let details: Vec<String> = (0..200).map(|_| long_line.clone()).collect();
        let resp = Response::Error {
            kind: WorkerErrorKind::Solver,
            message: long_msg,
            detail_lines: details,
        };
        let mut wire = Vec::new();
        write_response(&mut wire, &resp).unwrap();
        let mut cur = Cursor::new(wire);
        let mut buf = Vec::new();
        let decoded = read_response(&mut cur, &mut buf).unwrap().unwrap();
        match decoded {
            Response::Error {
                kind,
                message,
                detail_lines,
            } => {
                assert_eq!(kind, WorkerErrorKind::Solver);
                assert!(message.len() <= MAX_ERROR_MESSAGE_BYTES);
                assert!(!message.is_empty());
                assert!(detail_lines.len() <= MAX_ERROR_DETAIL_LINES);
                for line in &detail_lines {
                    assert!(line.len() <= MAX_ERROR_DETAIL_LINE_BYTES);
                    assert!(!line.is_empty());
                }
            }
            other => panic!("expected Error frame, got {other:?}"),
        }
    }
}
