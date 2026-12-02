//! Isolated `omnia-ngspice-worker` executable (`SD5`, `SD12`, `SINV5`, `SINV7`).
//!
//! Dynamically loads replaceable `libngspice` exclusively on the main thread (`!Sync`), speaks
//! binary framed IPC on stdin/stdout, executes `OP`/`DC`/`AC`/`TRAN`, streams transient
//! `(t, ch0, ...)` double frames directly from `SendData`, and handles `Pause` (`bg_halt`),
//! `Resume` (`bg_resume`), and `Cancel` through a stdin control thread that wakes the main
//! thread via `BgWakeup`.

mod ngspice;

use std::io::{self, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use omnia_sim_ngspice::protocol::{
    MAX_BATCH_POINTS, MAX_RAW_CHANNELS, Request, Response, WorkerErrorKind,
    max_matrix_points_per_frame, read_request, validate_batch_size, write_response,
    write_sample_batch_raw,
};

use crate::ngspice::{NgspiceError, NgspiceLib, SampleSink};

struct StreamingSink {
    stdout: Arc<Mutex<BufWriter<io::Stdout>>>,
    channels: u16,
    batch_size: usize,
    first_flushed: bool,
    f64_buf: Vec<f64>,
    wire_scratch: Vec<u8>,
    cancelled: Arc<AtomicBool>,
}

impl StreamingSink {
    fn new(
        stdout: Arc<Mutex<BufWriter<io::Stdout>>>,
        channels: u16,
        batch_size: u32,
        cancelled: Arc<AtomicBool>,
    ) -> Result<Self, NgspiceError> {
        if channels > MAX_RAW_CHANNELS {
            return Err(NgspiceError {
                kind: WorkerErrorKind::Protocol,
                message: format!(
                    "channel count {channels} exceeds MAX_RAW_CHANNELS ({MAX_RAW_CHANNELS})"
                ),
                detail_lines: vec![],
            });
        }
        let bs = validate_batch_size(batch_size).map_err(|e| NgspiceError {
            kind: WorkerErrorKind::Protocol,
            message: format!("invalid batch_size ({batch_size}, max {MAX_BATCH_POINTS}): {e}"),
            detail_lines: vec![],
        })? as usize;
        let stride = 1 + channels as usize;
        let f64_cap = bs.checked_mul(stride).ok_or_else(|| NgspiceError {
            kind: WorkerErrorKind::Protocol,
            message: "sample buffer capacity overflow".into(),
            detail_lines: vec![],
        })?;
        let wire_cap = f64_cap
            .checked_mul(8)
            .and_then(|b| b.checked_add(6))
            .ok_or_else(|| NgspiceError {
                kind: WorkerErrorKind::Protocol,
                message: "wire scratch capacity overflow".into(),
                detail_lines: vec![],
            })?;
        Ok(Self {
            stdout,
            channels,
            batch_size: bs,
            first_flushed: false,
            f64_buf: Vec::with_capacity(f64_cap),
            wire_scratch: Vec::with_capacity(wire_cap),
            cancelled,
        })
    }

    fn flush_batch(&mut self, flush_writer: bool) {
        if self.f64_buf.is_empty() {
            return;
        }
        let stride = 1 + self.channels as usize;
        let points = (self.f64_buf.len() / stride) as u32;
        if let Ok(mut out) = self.stdout.lock() {
            let _ = write_sample_batch_raw(
                &mut *out,
                self.channels,
                points,
                &self.f64_buf,
                &mut self.wire_scratch,
            );
            if flush_writer {
                let _ = out.flush();
            }
        }
        self.f64_buf.clear();
    }
}

impl SampleSink for StreamingSink {
    fn on_point(&mut self, t: f64, values: &[f64]) {
        if self.cancelled.load(Ordering::Relaxed) {
            return;
        }
        self.f64_buf.push(t);
        self.f64_buf.extend_from_slice(values);
        let stride = 1 + self.channels as usize;
        let buffered_points = self.f64_buf.len() / stride;
        // Flush the very first point immediately so host sees honest SB3 time-to-first-sample.
        if !self.first_flushed {
            self.first_flushed = true;
            self.flush_batch(true);
        } else if buffered_points >= self.batch_size {
            self.flush_batch(true);
        }
    }

    fn flush(&mut self) {
        if !self.cancelled.load(Ordering::Relaxed) {
            self.flush_batch(true);
        }
    }
}

impl Drop for StreamingSink {
    fn drop(&mut self) {
        if !self.cancelled.load(Ordering::Relaxed) {
            self.flush_batch(true);
        }
    }
}

fn error_response(err: NgspiceError) -> Response {
    Response::Error {
        kind: err.kind,
        message: err.message,
        detail_lines: err.detail_lines,
    }
}

fn parse_lib_arg() -> Result<PathBuf, NgspiceError> {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--lib" {
            let p = args
                .next()
                .ok_or_else(|| NgspiceError::init("--lib requires a path"))?;
            return Ok(PathBuf::from(p));
        }
    }
    for var in ["OMNIA_NGSPICE_LIB", "NGSPICE_LIB"] {
        if let Ok(p) = std::env::var(var) {
            return Ok(PathBuf::from(p));
        }
    }
    Err(NgspiceError::init(
        "usage: omnia-ngspice-worker --lib <path-to-libngspice>",
    ))
}

fn send_resp(stdout: &Arc<Mutex<BufWriter<io::Stdout>>>, resp: &Response) -> bool {
    stdout
        .lock()
        .map(|mut out| write_response(&mut *out, resp).is_ok())
        .unwrap_or(false)
}

fn main() {
    let stdout = Arc::new(Mutex::new(BufWriter::with_capacity(
        64 * 1024,
        io::stdout(),
    )));

    let lib_path = match parse_lib_arg() {
        Ok(p) => p,
        Err(err) => {
            let _ = send_resp(&stdout, &error_response(err));
            std::process::exit(2);
        }
    };

    let mut ng = match NgspiceLib::load(&lib_path) {
        Ok(lib) => lib,
        Err(err) => {
            let _ = send_resp(&stdout, &error_response(err));
            std::process::exit(3);
        }
    };

    if !send_resp(&stdout, &Response::Ready) {
        return;
    }

    // Stdin reader runs on a helper thread that NEVER touches `libngspice` FFI. Control frames
    // (`Pause`, `Resume`, `Cancel`) wake the main `NgspiceLib` owner thread through `BgWakeup`.
    let (work_tx, work_rx) = std::sync::mpsc::channel::<Request>();
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel_reader = Arc::clone(&cancelled);
    let wakeup = ng.wakeup_handle();

    let stdin_thread = std::thread::spawn(move || {
        let mut stdin = BufReader::new(io::stdin());
        let mut buf = Vec::with_capacity(64 * 1024);
        while let Ok(Some(req)) = read_request(&mut stdin, &mut buf) {
            match req {
                Request::Pause => wakeup.request_pause(),
                Request::Resume => wakeup.request_resume(),
                Request::Cancel => {
                    cancel_reader.store(true, Ordering::SeqCst);
                    wakeup.request_cancel();
                }
                Request::Shutdown => {
                    cancel_reader.store(true, Ordering::SeqCst);
                    wakeup.request_cancel();
                    let _ = work_tx.send(Request::Shutdown);
                    break;
                }
                other => {
                    if work_tx.send(other).is_err() {
                        break;
                    }
                }
            }
        }
        // Host closed stdin: wake any paused/running transient so the worker exits cleanly.
        cancel_reader.store(true, Ordering::SeqCst);
        wakeup.request_cancel();
    });

    while let Ok(req) = work_rx.recv() {
        match req {
            Request::Ping => {
                if !send_resp(&stdout, &Response::Ready) {
                    break;
                }
            }
            Request::RunOp { probes, netlist } => {
                let resp = match ng.run_op(&netlist, &probes) {
                    Ok(values) => Response::OpResult { values },
                    Err(err) => error_response(err),
                };
                if !send_resp(&stdout, &resp) {
                    break;
                }
            }
            Request::RunDc { probes, netlist } => match ng.run_dc(&netlist, &probes) {
                Ok(dc) => {
                    let stride = 1usize + dc.channels as usize;
                    let chunk_pts = max_matrix_points_per_frame(dc.channels, 1);
                    let total = dc.points as usize;
                    let mut sent_ok = true;
                    let mut offset = 0usize;
                    while offset < total {
                        let count = (total - offset).min(chunk_pts);
                        let start = offset * stride;
                        let end = (offset + count) * stride;
                        let resp = Response::DcResult {
                            channels: dc.channels,
                            points: count as u32,
                            data: dc.data[start..end].to_vec(),
                        };
                        if !send_resp(&stdout, &resp) {
                            sent_ok = false;
                            break;
                        }
                        offset += count;
                    }
                    if !sent_ok
                        || !send_resp(
                            &stdout,
                            &Response::RunDone {
                                total_points: dc.points as u64,
                            },
                        )
                    {
                        break;
                    }
                }
                Err(err) => {
                    if !send_resp(&stdout, &error_response(err)) {
                        break;
                    }
                }
            },
            Request::RunAc { probes, netlist } => match ng.run_ac(&netlist, &probes) {
                Ok(ac) => {
                    let stride = 1usize + 2 * (ac.channels as usize);
                    let chunk_pts = max_matrix_points_per_frame(ac.channels, 2);
                    let total = ac.points as usize;
                    let mut sent_ok = true;
                    let mut offset = 0usize;
                    while offset < total {
                        let count = (total - offset).min(chunk_pts);
                        let start = offset * stride;
                        let end = (offset + count) * stride;
                        let resp = Response::AcResult {
                            channels: ac.channels,
                            points: count as u32,
                            data: ac.data[start..end].to_vec(),
                        };
                        if !send_resp(&stdout, &resp) {
                            sent_ok = false;
                            break;
                        }
                        offset += count;
                    }
                    if !sent_ok
                        || !send_resp(
                            &stdout,
                            &Response::RunDone {
                                total_points: ac.points as u64,
                            },
                        )
                    {
                        break;
                    }
                }
                Err(err) => {
                    if !send_resp(&stdout, &error_response(err)) {
                        break;
                    }
                }
            },
            Request::RunTran {
                probes,
                netlist,
                batch_size,
            } => {
                let channels = match u16::try_from(probes.len()) {
                    Ok(c) => c,
                    Err(_) => {
                        let _ = send_resp(
                            &stdout,
                            &error_response(NgspiceError {
                                kind: WorkerErrorKind::Protocol,
                                message: "probe count exceeds u16".into(),
                                detail_lines: vec![],
                            }),
                        );
                        continue;
                    }
                };
                let resp = match StreamingSink::new(
                    Arc::clone(&stdout),
                    channels,
                    batch_size,
                    Arc::clone(&cancelled),
                ) {
                    Ok(sink) => match ng.start_tran_bg(&netlist, &probes, Box::new(sink)) {
                        Ok(()) => {
                            let pause_out = Arc::clone(&stdout);
                            let resume_out = Arc::clone(&stdout);
                            match ng.wait_tran_bg_controlled(
                                move |sim_time_s| {
                                    let _ = send_resp(&pause_out, &Response::Paused { sim_time_s });
                                },
                                move || {
                                    let _ = send_resp(&resume_out, &Response::Resumed);
                                },
                            ) {
                                Ok(stats) => {
                                    if stats.halted_by_cancel {
                                        Response::Cancelled {
                                            total_points: stats.total_points,
                                        }
                                    } else {
                                        Response::RunDone {
                                            total_points: stats.total_points,
                                        }
                                    }
                                }
                                Err(err) => error_response(err),
                            }
                        }
                        Err(err) => error_response(err),
                    },
                    Err(err) => error_response(err),
                };
                cancelled.store(false, Ordering::SeqCst);
                if !send_resp(&stdout, &resp) {
                    break;
                }
            }
            Request::Pause | Request::Resume | Request::Cancel | Request::Shutdown => break,
        }
    }

    drop(ng);
    let _ = stdin_thread.join();
}
