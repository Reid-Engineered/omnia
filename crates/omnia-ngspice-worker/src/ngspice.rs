//! Dynamic FFI loader for replaceable `libngspice` (`libngspice-0.dll` / `libngspice.so` /
//! `libngspice.dylib`) matching `src/include/ngspice/sharedspice.h` from ngspice 47
//! (`sim-plan.md` `SD5`, `SD12`, `SD13`, `SINV7`).
//!
//! Safety & concurrency invariants:
//! - `libngspice` keeps process-global C state, so `ACTIVE_INSTANCE` enforces a single live
//!   `NgspiceLib` per process (`InstanceGuard` refuses any second load until cleanly dropped).
//! - `NgspiceLib` is `!Sync` and requires `&mut self` for all FFI calls, preventing concurrent
//!   FFI entry across threads.
//! - `Drop` stops and waits for any active background solver thread (`bg_halt` + wait) and
//!   detaches callbacks. Because ngspice invokes `cb_bg_thread_running` before its solver
//!   thread returns (and spawns detached pthreads on Unix), `Drop` unloads `libloading::Library`,
//!   frees `CallbackState`, and releases `ACTIVE_INSTANCE` only when no background solver thread
//!   was ever started; otherwise it pins them for the process lifetime so no background thread
//!   can execute unloaded code or touch freed callback state.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::marker::PhantomData;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use libloading::Library;
use omnia_sim_ngspice::protocol::WorkerErrorKind;

static ACTIVE_INSTANCE: AtomicBool = AtomicBool::new(false);

const MAX_DIAG_LINES: usize = 64;

/// RAII token enforcing at most one active `libngspice` instance per process.
#[derive(Debug)]
struct InstanceGuard {
    _private: (),
}

impl InstanceGuard {
    fn acquire() -> Result<Self, NgspiceError> {
        ACTIVE_INSTANCE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self { _private: () })
            .map_err(|_| {
                NgspiceError::init(
                    "libngspice is already loaded in this process (exclusive singleton guard)",
                )
            })
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        ACTIVE_INSTANCE.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone)]
pub struct NgspiceError {
    pub kind: WorkerErrorKind,
    pub message: String,
    pub detail_lines: Vec<String>,
}

impl NgspiceError {
    pub fn init(message: impl Into<String>) -> Self {
        Self {
            kind: WorkerErrorKind::Init,
            message: message.into(),
            detail_lines: Vec::new(),
        }
    }

    pub fn missing_signal(name: impl Into<String>) -> Self {
        Self {
            kind: WorkerErrorKind::MissingSignal,
            message: name.into(),
            detail_lines: Vec::new(),
        }
    }

    pub fn solver(message: impl Into<String>, detail_lines: Vec<String>) -> Self {
        Self {
            kind: WorkerErrorKind::Solver,
            message: message.into(),
            detail_lines,
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct NgComplex {
    cx_real: f64,
    cx_imag: f64,
}

#[repr(C)]
#[derive(Debug)]
struct VectorInfo {
    v_name: *mut c_char,
    v_type: c_int,
    v_flags: i16,
    v_realdata: *mut f64,
    v_compdata: *mut NgComplex,
    v_length: c_int,
}

#[repr(C)]
#[derive(Debug)]
struct VecValues {
    name: *mut c_char,
    creal: f64,
    cimag: f64,
    is_scale: bool,
    is_complex: bool,
}

#[repr(C)]
#[derive(Debug)]
struct VecValuesAll {
    veccount: c_int,
    vecindex: c_int,
    vecsa: *mut *mut VecValues,
}

#[repr(C)]
#[derive(Debug)]
struct VecInfo {
    number: c_int,
    vecname: *mut c_char,
    is_real: bool,
    pdvec: *mut c_void,
    pdvecscale: *mut c_void,
}

#[repr(C)]
#[derive(Debug)]
struct VecInfoAll {
    name: *mut c_char,
    title: *mut c_char,
    date: *mut c_char,
    r#type: *mut c_char,
    veccount: c_int,
    vecs: *mut *mut VecInfo,
}

type SendCharFn = unsafe extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
type SendStatFn = unsafe extern "C" fn(*mut c_char, c_int, *mut c_void) -> c_int;
type ControlledExitFn = unsafe extern "C" fn(c_int, bool, bool, c_int, *mut c_void) -> c_int;
type SendDataFn = unsafe extern "C" fn(*mut VecValuesAll, c_int, c_int, *mut c_void) -> c_int;
type SendInitDataFn = unsafe extern "C" fn(*mut VecInfoAll, c_int, *mut c_void) -> c_int;
type BgThreadRunningFn = unsafe extern "C" fn(bool, c_int, *mut c_void) -> c_int;

type NgSpiceInitFn = unsafe extern "C" fn(
    Option<SendCharFn>,
    Option<SendStatFn>,
    Option<ControlledExitFn>,
    Option<SendDataFn>,
    Option<SendInitDataFn>,
    Option<BgThreadRunningFn>,
    *mut c_void,
) -> c_int;
type NgSpiceCommandFn = unsafe extern "C" fn(*mut c_char) -> c_int;
type NgSpiceCircFn = unsafe extern "C" fn(*mut *mut c_char) -> c_int;
type NgSpiceRunningFn = unsafe extern "C" fn() -> bool;
type NgGetVecInfoFn = unsafe extern "C" fn(*mut c_char) -> *mut VectorInfo;

/// Callback sink invoked on every accepted transient point inside `SendData`.
pub trait SampleSink: Send {
    fn on_point(&mut self, t: f64, values: &[f64]);
    fn flush(&mut self);
}

/// Thread-safe wakeup trigger allowing the stdin control thread to signal `Pause`, `Resume`, or
/// `Cancel` to the single `NgspiceLib` owner thread without touching `libngspice` FFI.
#[derive(Clone)]
pub struct BgWakeup {
    inner: Arc<(Mutex<WakeState>, Condvar)>,
}

struct WakeState {
    bg_started: bool,
    bg_finished: bool,
    pause_requested: bool,
    resume_requested: bool,
    cancel_requested: bool,
    missing_probe_detected: bool,
}

impl BgWakeup {
    fn new() -> Self {
        Self {
            inner: Arc::new((
                Mutex::new(WakeState {
                    bg_started: false,
                    bg_finished: true,
                    pause_requested: false,
                    resume_requested: false,
                    cancel_requested: false,
                    missing_probe_detected: false,
                }),
                Condvar::new(),
            )),
        }
    }

    /// Prepares the run lifecycle flags without wiping any early `pause_requested` or
    /// `cancel_requested` that the stdin control thread already delivered before `bg_run`.
    fn prepare_for_run(&self) {
        if let Ok(mut g) = self.inner.0.lock() {
            g.bg_started = false;
            g.bg_finished = false;
            g.missing_probe_detected = false;
        }
    }

    /// Clears per-run control requests after a run finishes cleanly.
    fn clear_after_run(&self) {
        if let Ok(mut g) = self.inner.0.lock() {
            g.bg_started = false;
            g.bg_finished = true;
            g.pause_requested = false;
            g.resume_requested = false;
            g.cancel_requested = false;
            g.missing_probe_detected = false;
        }
    }

    fn mark_bg_started(&self) {
        if let Ok(mut g) = self.inner.0.lock()
            && !g.bg_started
        {
            g.bg_started = true;
            self.inner.1.notify_all();
        }
    }

    fn mark_bg_finished(&self) {
        if let Ok(mut g) = self.inner.0.lock() {
            g.bg_finished = true;
            self.inner.1.notify_all();
        }
    }

    fn mark_missing_probe(&self) {
        if let Ok(mut g) = self.inner.0.lock() {
            g.missing_probe_detected = true;
            self.inner.1.notify_all();
        }
    }

    pub fn request_pause(&self) {
        if let Ok(mut g) = self.inner.0.lock() {
            g.pause_requested = true;
            g.resume_requested = false;
            self.inner.1.notify_all();
        }
    }

    pub fn request_resume(&self) {
        if let Ok(mut g) = self.inner.0.lock() {
            g.pause_requested = false;
            g.resume_requested = true;
            self.inner.1.notify_all();
        }
    }

    pub fn request_cancel(&self) {
        if let Ok(mut g) = self.inner.0.lock() {
            g.cancel_requested = true;
            g.pause_requested = false;
            self.inner.1.notify_all();
        }
    }
}

struct CallbackState {
    detached: AtomicBool,
    bg_ever_started: AtomicBool,
    wakeup: BgWakeup,
    inner: Mutex<CallbackInner>,
}

struct CallbackInner {
    streaming_active: bool,
    requested_probes: Vec<String>,
    scale_idx: Option<usize>,
    scale_vec_name: Option<String>,
    probe_indices: Vec<usize>,
    missing_probe: Option<String>,
    scratch_vals: Vec<f64>,
    sink: Option<Box<dyn SampleSink>>,
    total_points: u64,
    last_sim_time_s: f64,
    last_error: Option<String>,
    error_lines: Vec<String>,
    stdout_tail: Vec<String>,
}

impl CallbackInner {
    fn new() -> Self {
        Self {
            streaming_active: false,
            requested_probes: Vec::new(),
            scale_idx: None,
            scale_vec_name: None,
            probe_indices: Vec::new(),
            missing_probe: None,
            scratch_vals: Vec::new(),
            sink: None,
            total_points: 0,
            last_sim_time_s: 0.0,
            last_error: None,
            error_lines: Vec::new(),
            stdout_tail: Vec::new(),
        }
    }

    fn clear_diagnostics(&mut self) {
        self.last_error = None;
        self.error_lines.clear();
        self.stdout_tail.clear();
        self.scale_vec_name = None;
        self.missing_probe = None;
    }

    /// Returns captured stderr / diagnostic lines only (excluding unrelated stdout banners so
    /// `SD13` attribution does not blame unrelated devices or nodes).
    fn error_diagnostics(&self) -> Vec<String> {
        if !self.error_lines.is_empty() {
            self.error_lines.clone()
        } else {
            self.stdout_tail.clone()
        }
    }
}

fn normalize_probe(name: &str) -> String {
    let trimmed = name.trim().to_ascii_lowercase();
    if let Some(inner) = trimmed.strip_prefix("v(").and_then(|s| s.strip_suffix(')')) {
        inner.trim().to_owned()
    } else {
        trimmed
    }
}

/// Returns true only for fatal ngspice solver errors, never for homotopy progress warnings such
/// as `"Warning: Dynamic gmin stepping failed"` or `"Warning: singular matrix"` when ngspice
/// subsequently converges via gmin/source stepping.
fn is_fatal_error_line(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    if lower.starts_with("warning:") || lower.starts_with("note:") {
        return false;
    }
    if lower.contains("dynamic gmin stepping failed")
        || lower.contains("true gmin stepping failed")
        || lower.contains("source stepping failed")
        || lower.contains("direct newton iteration failed")
    {
        return false;
    }
    lower.starts_with("error")
        || lower.contains("fatal")
        || lower.contains("simulation(s) aborted")
        || lower.contains("simulation aborted")
        || lower.contains("timestep too small")
        || lower.contains("time step too small")
        || lower.contains("controlled exit")
        || lower.contains("unable to find definition")
        || (lower.contains("doanalyses:")
            && (lower.contains("no convergence")
                || lower.contains("singular matrix")
                || lower.contains("failed")
                || lower.contains("aborted")))
}

/// Returns true for genuine solver-failure diagnostics (used to distinguish a missing plot caused
/// by a solver abort from a missing probe vector on a valid plot).
fn is_solver_failure_diagnostic(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    is_fatal_error_line(text)
        || lower.contains("singular matrix")
        || lower.contains("check node")
        || lower.contains("no dc path")
        || lower.contains("no convergence")
        || lower.contains("failed to converge")
        || lower.contains("operating point failed")
        || lower.contains("dc solution failed")
}

/// Returns true for any diagnostic/warning/error line worth keeping in `error_lines` so that if
/// the run actually fails (missing plot or fatal error), `SD13` can attribute the offending nodes.
fn is_diagnostic_line(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    is_solver_failure_diagnostic(text) || lower.starts_with("warning:")
}

unsafe extern "C" fn cb_send_char(msg: *mut c_char, _ident: c_int, userdata: *mut c_void) -> c_int {
    if msg.is_null() || userdata.is_null() {
        return 0;
    }
    let state = unsafe { &*(userdata as *const CallbackState) };
    if state.detached.load(Ordering::Acquire) {
        return 0;
    }
    let text = unsafe { CStr::from_ptr(msg) }.to_string_lossy();
    if let Ok(mut guard) = state.inner.lock() {
        let trimmed = text
            .strip_prefix("stderr ")
            .or_else(|| text.strip_prefix("stdout "))
            .unwrap_or(&text)
            .trim();
        let is_stderr = text.starts_with("stderr ");
        if !trimmed.is_empty() && (is_stderr || is_diagnostic_line(trimmed)) {
            if is_fatal_error_line(trimmed) {
                guard.last_error = Some(trimmed.to_owned());
            }
            if guard.error_lines.len() >= MAX_DIAG_LINES {
                guard.error_lines.remove(0);
            }
            guard.error_lines.push(trimmed.to_owned());
        }
        if !trimmed.is_empty() {
            if guard.stdout_tail.len() >= MAX_DIAG_LINES {
                guard.stdout_tail.remove(0);
            }
            guard.stdout_tail.push(trimmed.to_owned());
        }
    }
    0
}

unsafe extern "C" fn cb_send_stat(
    _msg: *mut c_char,
    _ident: c_int,
    _userdata: *mut c_void,
) -> c_int {
    0
}

unsafe extern "C" fn cb_controlled_exit(
    status: c_int,
    _immediate: bool,
    quit_exit: bool,
    _ident: c_int,
    userdata: *mut c_void,
) -> c_int {
    if !userdata.is_null() {
        let state = unsafe { &*(userdata as *const CallbackState) };
        if state.detached.load(Ordering::Acquire) {
            return status;
        }
        if let Ok(mut guard) = state.inner.lock()
            && !quit_exit
        {
            let msg = format!("ngspice controlled exit status={status}");
            guard.last_error = Some(msg.clone());
            if guard.error_lines.len() < MAX_DIAG_LINES {
                guard.error_lines.push(msg);
            }
        }
        state.wakeup.mark_bg_finished();
    }
    status
}

unsafe extern "C" fn cb_send_init_data(
    info: *mut VecInfoAll,
    _ident: c_int,
    userdata: *mut c_void,
) -> c_int {
    if info.is_null() || userdata.is_null() {
        return 0;
    }
    let state = unsafe { &*(userdata as *const CallbackState) };
    if state.detached.load(Ordering::Acquire) {
        return 0;
    }
    let info_ref = unsafe { &*info };
    let count = info_ref.veccount.max(0) as usize;
    let vecs_ptr = info_ref.vecs;
    if vecs_ptr.is_null() {
        return 0;
    }

    let mut names = Vec::with_capacity(count);
    let mut scale_idx_by_ptr: Option<usize> = None;
    for i in 0..count {
        let vp = unsafe { *vecs_ptr.add(i) };
        if vp.is_null() {
            names.push(String::new());
        } else {
            let vref = unsafe { &*vp };
            if !vref.pdvec.is_null() && vref.pdvec == vref.pdvecscale {
                scale_idx_by_ptr = Some(i);
            }
            let s = if vref.vecname.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(vref.vecname) }
                    .to_string_lossy()
                    .to_ascii_lowercase()
            };
            names.push(s);
        }
    }

    let mut detected_missing = false;
    if let Ok(mut guard) = state.inner.lock() {
        let scale_idx = scale_idx_by_ptr
            .or_else(|| {
                names.iter().position(|n| {
                    matches!(n.as_str(), "time" | "frequency" | "v-sweep" | "i-sweep")
                })
            })
            .or((!names.is_empty()).then_some(0));
        guard.scale_idx = scale_idx;
        guard.scale_vec_name = scale_idx.and_then(|i| names.get(i).cloned());

        if guard.streaming_active {
            guard.probe_indices.clear();
            guard.missing_probe = None;
            let requested = guard.requested_probes.clone();
            for probe in &requested {
                let norm = normalize_probe(probe);
                let found = names
                    .iter()
                    .position(|n| n == &norm || normalize_probe(n) == norm);
                if let Some(idx) = found {
                    guard.probe_indices.push(idx);
                } else {
                    guard.missing_probe = Some(probe.clone());
                    detected_missing = true;
                    break;
                }
            }
            let n = guard.probe_indices.len();
            guard.scratch_vals.resize(n, 0.0);
        }
    }
    if detected_missing {
        state.wakeup.mark_missing_probe();
    }
    0
}

unsafe extern "C" fn cb_send_data(
    data: *mut VecValuesAll,
    count: c_int,
    _ident: c_int,
    userdata: *mut c_void,
) -> c_int {
    if data.is_null() || userdata.is_null() || count <= 0 {
        return 0;
    }
    let state = unsafe { &*(userdata as *const CallbackState) };
    if state.detached.load(Ordering::Acquire) {
        return 0;
    }
    let all = unsafe { &*data };
    let veccount = all.veccount.max(0) as usize;
    if all.vecsa.is_null() || veccount == 0 {
        return 0;
    }
    if let Ok(mut guard) = state.inner.lock() {
        if !guard.streaming_active || guard.missing_probe.is_some() {
            return 0;
        }
        let scale_idx = guard.scale_idx.unwrap_or(0);
        if scale_idx >= veccount {
            return 0;
        }
        let t_ptr = unsafe { *all.vecsa.add(scale_idx) };
        if t_ptr.is_null() {
            return 0;
        }
        let t = unsafe { (*t_ptr).creal };

        let n_probes = guard.probe_indices.len();
        if n_probes != guard.requested_probes.len() {
            return 0;
        }
        for p in 0..n_probes {
            let idx = guard.probe_indices[p];
            if idx >= veccount {
                return 0;
            }
            let vp = unsafe { *all.vecsa.add(idx) };
            if vp.is_null() {
                return 0;
            }
            guard.scratch_vals[p] = unsafe { (*vp).creal };
        }
        guard.last_sim_time_s = t;
        guard.total_points += 1;

        if let Some(mut sink) = guard.sink.take() {
            sink.on_point(t, &guard.scratch_vals);
            guard.sink = Some(sink);
        }
    }
    state.wakeup.mark_bg_started();
    0
}

unsafe extern "C" fn cb_bg_thread_running(
    not_running: bool,
    _ident: c_int,
    userdata: *mut c_void,
) -> c_int {
    if !userdata.is_null() {
        let state = unsafe { &*(userdata as *const CallbackState) };
        state.bg_ever_started.store(true, Ordering::Release);
        if not_running {
            state.wakeup.mark_bg_finished();
        } else {
            state.wakeup.mark_bg_started();
        }
    }
    0
}

fn may_spawn_ngspice_thread(cmd: &str) -> bool {
    cmd.split([';', '\n', '\r']).any(|stmt| {
        stmt.split_whitespace().next().is_some_and(|tok| {
            let lower = tok.to_ascii_lowercase();
            (lower.starts_with("bg_") && !matches!(lower.as_str(), "bg_halt" | "bg_pstop"))
                || matches!(lower.as_str(), "controlswait" | "source")
        })
    })
}

fn netlist_has_control_block(lines: &[String]) -> bool {
    lines.iter().any(|line| {
        line.trim_start()
            .to_ascii_lowercase()
            .starts_with(".control")
    })
}

pub struct DcData {
    pub channels: u16,
    pub points: u32,
    pub data: Vec<f64>,
}

pub struct AcData {
    pub channels: u16,
    pub points: u32,
    pub data: Vec<f64>,
}

pub struct TranRunStats {
    pub total_points: u64,
    pub halted_by_cancel: bool,
}

/// Exclusive process-global handle to dynamically loaded `libngspice`.
pub struct NgspiceLib {
    lib: Option<Library>,
    fn_command: NgSpiceCommandFn,
    fn_circ: NgSpiceCircFn,
    fn_running: NgSpiceRunningFn,
    fn_get_vec_info: NgGetVecInfoFn,
    state: Option<Box<CallbackState>>,
    bg_active: bool,
    bg_ever_started: bool,
    guard: Option<InstanceGuard>,
    _not_sync: PhantomData<std::cell::Cell<()>>,
}

/// Opens the replaceable `libngspice` (`SD12`, LGPLv2.1 s.6).
///
/// On Windows the library is opened by absolute path with `LOAD_WITH_ALTERED_SEARCH_PATH`, so the
/// DLLs it imports (the exempt MinGW runtimes) resolve from the library's own directory before
/// the worker's directory: a replacement library in another directory uses the runtime DLLs
/// beside it, not the bundled ones beside `omnia-ngspice-worker.exe` (`docs/release-plan.md`).
///
/// The absolute path is required: `LOAD_WITH_ALTERED_SEARCH_PATH` with a relative path has
/// undefined search behaviour, so a path that cannot be made absolute is an error.
///
/// # Safety
///
/// Runs the library's initialisation routines, as [`Library::new`] does.
unsafe fn open_library(path: &Path) -> Result<Library, String> {
    #[cfg(windows)]
    {
        use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library as WinLibrary};
        let absolute =
            std::path::absolute(path).map_err(|e| format!("cannot make the path absolute: {e}"))?;
        // SAFETY: forwarded to the caller (same contract as `Library::new`).
        unsafe { WinLibrary::load_with_flags(&absolute, LOAD_WITH_ALTERED_SEARCH_PATH) }
            .map(Library::from)
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        // SAFETY: forwarded to the caller.
        unsafe { Library::new(path) }.map_err(|e| e.to_string())
    }
}

impl NgspiceLib {
    /// Dynamically load `libngspice` and initialize callbacks.
    pub fn load(path: &Path) -> Result<Self, NgspiceError> {
        let guard = InstanceGuard::acquire()?;

        // SAFETY: Loading a configured replaceable `libngspice` shared library (`SD12`).
        let lib = unsafe { open_library(path) }
            .map_err(|e| NgspiceError::init(format!("failed to load {}: {e}", path.display())))?;

        unsafe {
            let fn_init: NgSpiceInitFn = *lib
                .get::<NgSpiceInitFn>(b"ngSpice_Init\0")
                .map_err(|e| NgspiceError::init(format!("missing ngSpice_Init: {e}")))?;
            let fn_command: NgSpiceCommandFn =
                *lib.get::<NgSpiceCommandFn>(b"ngSpice_Command\0")
                    .map_err(|e| NgspiceError::init(format!("missing ngSpice_Command: {e}")))?;
            let fn_circ: NgSpiceCircFn = *lib
                .get::<NgSpiceCircFn>(b"ngSpice_Circ\0")
                .map_err(|e| NgspiceError::init(format!("missing ngSpice_Circ: {e}")))?;
            let fn_running: NgSpiceRunningFn =
                *lib.get::<NgSpiceRunningFn>(b"ngSpice_running\0")
                    .map_err(|e| NgspiceError::init(format!("missing ngSpice_running: {e}")))?;
            let fn_get_vec_info: NgGetVecInfoFn =
                *lib.get::<NgGetVecInfoFn>(b"ngGet_Vec_Info\0")
                    .map_err(|e| NgspiceError::init(format!("missing ngGet_Vec_Info: {e}")))?;

            let state = Box::new(CallbackState {
                detached: AtomicBool::new(false),
                bg_ever_started: AtomicBool::new(false),
                wakeup: BgWakeup::new(),
                inner: Mutex::new(CallbackInner::new()),
            });

            // Note (S0.3 quirk #2): Do NOT call `ngSpice_nospinit()` before `ngSpice_Init()` on
            // Windows MinGW builds using Win32 threads (upstream `sharedspice.c` uses `allocMutex`
            // before `ngSpice_Init` initializes it).
            let ud = (&*state) as *const CallbackState as *mut c_void;
            let rc = fn_init(
                Some(cb_send_char),
                Some(cb_send_stat),
                Some(cb_controlled_exit),
                Some(cb_send_data),
                Some(cb_send_init_data),
                Some(cb_bg_thread_running),
                ud,
            );
            if rc != 0 {
                return Err(NgspiceError::init(format!("ngSpice_Init returned {rc}")));
            }

            Ok(Self {
                lib: Some(lib),
                fn_command,
                fn_circ,
                fn_running,
                fn_get_vec_info,
                state: Some(state),
                bg_active: false,
                bg_ever_started: false,
                guard: Some(guard),
                _not_sync: PhantomData,
            })
        }
    }

    fn state_ref(&self) -> &CallbackState {
        self.state.as_deref().expect("state live until Drop")
    }

    pub fn wakeup_handle(&self) -> BgWakeup {
        self.state_ref().wakeup.clone()
    }

    fn mark_bg_ever_started(&mut self) {
        self.bg_ever_started = true;
        if let Some(state) = self.state.as_deref() {
            state.bg_ever_started.store(true, Ordering::Release);
        }
    }

    fn command(&mut self, cmd: &str) -> Result<(), NgspiceError> {
        if may_spawn_ngspice_thread(cmd) {
            self.mark_bg_ever_started();
        }
        let cstr = CString::new(cmd)
            .map_err(|e| NgspiceError::solver(format!("invalid command string: {e}"), vec![]))?;
        let rc = unsafe { (self.fn_command)(cstr.as_ptr() as *mut c_char) };
        if self.is_running() {
            self.mark_bg_ever_started();
        }
        if rc != 0 {
            let diags = self.take_diagnostics();
            return Err(NgspiceError::solver(
                format!("ngSpice_Command({cmd:?}) returned {rc}"),
                diags,
            ));
        }
        Ok(())
    }

    pub fn is_running(&self) -> bool {
        unsafe { (self.fn_running)() }
    }

    fn bg_halt(&mut self) -> Result<(), NgspiceError> {
        self.command("bg_halt")
    }

    fn bg_resume(&mut self) -> Result<(), NgspiceError> {
        self.command("bg_resume")
    }

    fn take_diagnostics(&self) -> Vec<String> {
        self.state_ref()
            .inner
            .lock()
            .map(|g| g.error_diagnostics())
            .unwrap_or_default()
    }

    fn check_fatal_error(&self) -> Result<(), NgspiceError> {
        let guard = self
            .state_ref()
            .inner
            .lock()
            .map_err(|_| NgspiceError::solver("callback lock poisoned", vec![]))?;
        if let Some(err) = &guard.last_error {
            return Err(NgspiceError::solver(err.clone(), guard.error_diagnostics()));
        }
        Ok(())
    }

    /// Called only when a requested vector is absent after `run`: if stderr diagnostics recorded a
    /// solver failure (including singular-matrix or convergence warnings that preceded an aborted
    /// plot), surface that solver error instead of misreporting `MissingSignal`.
    fn check_solver_diagnostics_on_missing_vec(&self) -> Result<(), NgspiceError> {
        let guard = self
            .state_ref()
            .inner
            .lock()
            .map_err(|_| NgspiceError::solver("callback lock poisoned", vec![]))?;
        if let Some(err) = &guard.last_error {
            return Err(NgspiceError::solver(err.clone(), guard.error_diagnostics()));
        }
        if let Some(diag) = guard
            .error_lines
            .iter()
            .rev()
            .find(|l| is_solver_failure_diagnostic(l))
        {
            return Err(NgspiceError::solver(
                diag.clone(),
                guard.error_diagnostics(),
            ));
        }
        Ok(())
    }

    fn reset_circuit(&mut self) {
        let _ = self.command("destroy all");
        let _ = self.command("remcirc");
    }

    fn load_circuit(&mut self, lines: &[String]) -> Result<(), NgspiceError> {
        if netlist_has_control_block(lines) {
            self.mark_bg_ever_started();
        }
        let cstrings: Vec<CString> = lines
            .iter()
            .map(|l| {
                CString::new(l.as_str()).map_err(|e| {
                    NgspiceError::solver(format!("nul byte in netlist line: {e}"), vec![])
                })
            })
            .collect::<Result<_, _>>()?;
        let mut ptrs: Vec<*mut c_char> =
            cstrings.iter().map(|s| s.as_ptr() as *mut c_char).collect();
        ptrs.push(std::ptr::null_mut());
        let rc = unsafe { (self.fn_circ)(ptrs.as_mut_ptr()) };
        if rc != 0 {
            let diags = self.take_diagnostics();
            return Err(NgspiceError::solver(
                format!("ngSpice_Circ returned {rc}"),
                diags,
            ));
        }
        Ok(())
    }

    fn get_vec_info(&self, name: &str) -> Result<Option<&VectorInfo>, NgspiceError> {
        let norm = normalize_probe(name);
        let cname = CString::new(norm.as_str())
            .map_err(|_| NgspiceError::missing_signal(name.to_owned()))?;
        let ptr = unsafe { (self.fn_get_vec_info)(cname.as_ptr() as *mut c_char) };
        if ptr.is_null() {
            Ok(None)
        } else {
            Ok(Some(unsafe { &*ptr }))
        }
    }

    fn read_real_vec(&self, name: &str) -> Result<Vec<f64>, NgspiceError> {
        let Some(info) = self.get_vec_info(name)? else {
            self.check_solver_diagnostics_on_missing_vec()?;
            return Err(NgspiceError::missing_signal(name));
        };
        let len = info.v_length;
        if len <= 0 {
            self.check_solver_diagnostics_on_missing_vec()?;
            return Err(NgspiceError::missing_signal(name));
        }
        let n = len as usize;
        if !info.v_realdata.is_null() {
            let slice = unsafe { std::slice::from_raw_parts(info.v_realdata, n) };
            Ok(slice.to_vec())
        } else if !info.v_compdata.is_null() {
            let slice = unsafe { std::slice::from_raw_parts(info.v_compdata, n) };
            Ok(slice.iter().map(|c| c.cx_real).collect())
        } else {
            Err(NgspiceError::missing_signal(name))
        }
    }

    fn read_complex_vec(&self, name: &str) -> Result<Vec<(f64, f64)>, NgspiceError> {
        let Some(info) = self.get_vec_info(name)? else {
            self.check_solver_diagnostics_on_missing_vec()?;
            return Err(NgspiceError::missing_signal(name));
        };
        let len = info.v_length;
        if len <= 0 {
            self.check_solver_diagnostics_on_missing_vec()?;
            return Err(NgspiceError::missing_signal(name));
        }
        let n = len as usize;
        if !info.v_compdata.is_null() {
            let slice = unsafe { std::slice::from_raw_parts(info.v_compdata, n) };
            Ok(slice.iter().map(|c| (c.cx_real, c.cx_imag)).collect())
        } else if !info.v_realdata.is_null() {
            let slice = unsafe { std::slice::from_raw_parts(info.v_realdata, n) };
            Ok(slice.iter().map(|&r| (r, 0.0)).collect())
        } else {
            Err(NgspiceError::missing_signal(name))
        }
    }

    /// Runs a DC operating point (`.op`) and returns one value per requested probe (`SINV7`).
    pub fn run_op(
        &mut self,
        netlist: &[String],
        probes: &[String],
    ) -> Result<Vec<f64>, NgspiceError> {
        self.reset_circuit();
        {
            let mut guard = self
                .state_ref()
                .inner
                .lock()
                .map_err(|_| NgspiceError::solver("callback lock poisoned", vec![]))?;
            guard.streaming_active = false;
            guard.requested_probes.clear();
            guard.sink = None;
            guard.clear_diagnostics();
        }
        self.load_circuit(netlist)?;
        self.command("run")?;
        self.check_fatal_error()?;

        let mut out = Vec::with_capacity(probes.len());
        for p in probes {
            let vals = self.read_real_vec(p)?;
            out.push(vals[0]);
        }
        Ok(out)
    }

    /// Runs a DC sweep (`.dc`) and returns interleaved `[axis, ch0, ch1, ...]` points (`SINV7`).
    pub fn run_dc(
        &mut self,
        netlist: &[String],
        probes: &[String],
    ) -> Result<DcData, NgspiceError> {
        self.reset_circuit();
        {
            let mut guard = self
                .state_ref()
                .inner
                .lock()
                .map_err(|_| NgspiceError::solver("callback lock poisoned", vec![]))?;
            guard.streaming_active = false;
            guard.requested_probes.clear();
            guard.sink = None;
            guard.clear_diagnostics();
        }
        self.load_circuit(netlist)?;
        self.command("run")?;
        self.check_fatal_error()?;

        let scale_name = self
            .state_ref()
            .inner
            .lock()
            .ok()
            .and_then(|g| g.scale_vec_name.clone())
            .unwrap_or_else(|| "v-sweep".to_owned());
        let axis = self
            .read_real_vec(&scale_name)
            .or_else(|_| self.read_real_vec("v-sweep"))
            .or_else(|_| self.read_real_vec("i-sweep"))?;
        let n_pts = axis.len();

        let mut cols = Vec::with_capacity(probes.len());
        for p in probes {
            let col = self.read_real_vec(p)?;
            if col.len() != n_pts {
                return Err(NgspiceError::solver(
                    format!(
                        "DC vector '{p}' length {} != scale length {n_pts}",
                        col.len()
                    ),
                    self.take_diagnostics(),
                ));
            }
            cols.push(col);
        }

        let channels = u16::try_from(probes.len())
            .map_err(|_| NgspiceError::solver("probe count exceeds u16", vec![]))?;
        let points = u32::try_from(n_pts)
            .map_err(|_| NgspiceError::solver("DC point count exceeds u32", vec![]))?;
        let mut data = Vec::with_capacity(n_pts * (1 + probes.len()));
        for i in 0..n_pts {
            data.push(axis[i]);
            for col in &cols {
                data.push(col[i]);
            }
        }
        Ok(DcData {
            channels,
            points,
            data,
        })
    }

    /// Runs an AC frequency sweep (`.ac`) and returns interleaved `[freq_hz, ch0_re, ch0_im, ...]`
    /// points (`SINV7`).
    pub fn run_ac(
        &mut self,
        netlist: &[String],
        probes: &[String],
    ) -> Result<AcData, NgspiceError> {
        self.reset_circuit();
        {
            let mut guard = self
                .state_ref()
                .inner
                .lock()
                .map_err(|_| NgspiceError::solver("callback lock poisoned", vec![]))?;
            guard.streaming_active = false;
            guard.requested_probes.clear();
            guard.sink = None;
            guard.clear_diagnostics();
        }
        self.load_circuit(netlist)?;
        self.command("run")?;
        self.check_fatal_error()?;

        let scale_name = self
            .state_ref()
            .inner
            .lock()
            .ok()
            .and_then(|g| g.scale_vec_name.clone())
            .unwrap_or_else(|| "frequency".to_owned());
        let freqs = self
            .read_real_vec(&scale_name)
            .or_else(|_| self.read_real_vec("frequency"))?;
        let n_pts = freqs.len();

        let mut cols = Vec::with_capacity(probes.len());
        for p in probes {
            let col = self.read_complex_vec(p)?;
            if col.len() != n_pts {
                return Err(NgspiceError::solver(
                    format!(
                        "AC vector '{p}' length {} != frequency length {n_pts}",
                        col.len()
                    ),
                    self.take_diagnostics(),
                ));
            }
            cols.push(col);
        }

        let channels = u16::try_from(probes.len())
            .map_err(|_| NgspiceError::solver("probe count exceeds u16", vec![]))?;
        let points = u32::try_from(n_pts)
            .map_err(|_| NgspiceError::solver("AC point count exceeds u32", vec![]))?;
        let mut data = Vec::with_capacity(n_pts * (1 + 2 * probes.len()));
        for i in 0..n_pts {
            data.push(freqs[i]);
            for col in &cols {
                data.push(col[i].0);
                data.push(col[i].1);
            }
        }
        Ok(AcData {
            channels,
            points,
            data,
        })
    }

    /// Starts a background transient (`bg_run`) streaming accepted points into `sink`.
    pub fn start_tran_bg(
        &mut self,
        netlist: &[String],
        probes: &[String],
        sink: Box<dyn SampleSink>,
    ) -> Result<(), NgspiceError> {
        self.reset_circuit();
        self.state_ref().wakeup.prepare_for_run();
        {
            let mut guard = self
                .state_ref()
                .inner
                .lock()
                .map_err(|_| NgspiceError::solver("callback lock poisoned", vec![]))?;
            guard.streaming_active = true;
            guard.requested_probes = probes.to_vec();
            guard.scale_idx = None;
            guard.probe_indices.clear();
            guard.scratch_vals.clear();
            guard.sink = Some(sink);
            guard.total_points = 0;
            guard.last_sim_time_s = 0.0;
            guard.clear_diagnostics();
        }
        self.load_circuit(netlist)?;
        self.bg_active = true;
        self.mark_bg_ever_started();
        if let Err(e) = self.command("bg_run") {
            self.bg_active = false;
            self.state_ref().wakeup.clear_after_run();
            if let Ok(mut guard) = self.state_ref().inner.lock() {
                guard.streaming_active = false;
                guard.sink = None;
            }
            return Err(e);
        }
        Ok(())
    }

    /// Drives the active `bg_run` to completion, handling `Pause` (`bg_halt`), `Resume`
    /// (`bg_resume`), `Cancel`, and fast-fail on missing probes (`SINV7`).
    pub fn wait_tran_bg_controlled(
        &mut self,
        mut on_paused: impl FnMut(f64),
        mut on_resumed: impl FnMut(),
    ) -> Result<TranRunStats, NgspiceError> {
        let wakeup = self.state_ref().wakeup.clone();
        let mut paused = false;
        let mut cancel_attempted = false;
        let mut halted_by_cancel = false;
        let mut missing_halt_attempted = false;

        loop {
            enum Action {
                Done,
                Pause,
                Resume,
                Cancel,
                MissingHalt,
            }

            let action = {
                let mut g = wakeup
                    .inner
                    .0
                    .lock()
                    .map_err(|_| NgspiceError::solver("wakeup lock poisoned", vec![]))?;
                loop {
                    if g.cancel_requested && !cancel_attempted {
                        break Action::Cancel;
                    }
                    if paused {
                        if g.cancel_requested {
                            break Action::Cancel;
                        }
                        if g.resume_requested {
                            g.resume_requested = false;
                            break Action::Resume;
                        }
                    } else {
                        if g.bg_finished {
                            break Action::Done;
                        }
                        if g.missing_probe_detected && !missing_halt_attempted {
                            break Action::MissingHalt;
                        }
                        // Keep an early `Pause` pending until `ngspice`'s background thread is
                        // actually running (`bg_started` or `is_running()`), avoiding the window
                        // between `bg_run` returning and `fl_exited` clearing.
                        if g.pause_requested && (g.bg_started || self.is_running()) {
                            g.pause_requested = false;
                            break Action::Pause;
                        }
                    }
                    let (next, _) = wakeup
                        .inner
                        .1
                        .wait_timeout(g, Duration::from_millis(5))
                        .map_err(|_| NgspiceError::solver("condvar poisoned", vec![]))?;
                    g = next;
                }
            };

            match action {
                Action::Pause => {
                    if self.is_running() && self.bg_halt().is_ok() {
                        // Flush any buffered samples before reporting `Paused`.
                        let t = if let Ok(mut guard) = self.state_ref().inner.lock() {
                            if let Some(sink) = guard.sink.as_mut() {
                                sink.flush();
                            }
                            guard.last_sim_time_s
                        } else {
                            0.0
                        };
                        paused = true;
                        on_paused(t);
                    }
                }
                Action::Resume => {
                    if let Ok(mut g) = wakeup.inner.0.lock() {
                        g.bg_started = false;
                        g.bg_finished = false;
                    }
                    paused = false;
                    self.bg_resume()?;
                    on_resumed();
                }
                Action::MissingHalt => {
                    missing_halt_attempted = true;
                    if self.is_running() {
                        let _ = self.bg_halt();
                    }
                }
                Action::Cancel => {
                    cancel_attempted = true;
                    if paused {
                        halted_by_cancel = true;
                        break;
                    }
                    let already_finished =
                        wakeup.inner.0.lock().map(|g| g.bg_finished).unwrap_or(true);
                    if !already_finished && self.is_running() && self.bg_halt().is_ok() {
                        halted_by_cancel = true;
                    }
                }
                Action::Done => break,
            }
        }

        let deadline = Instant::now() + Duration::from_secs(2);
        while self.is_running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.bg_active = false;
        self.state_ref().wakeup.clear_after_run();

        let (missing, total_points, last_error, diags) = {
            let mut guard = self
                .state_ref()
                .inner
                .lock()
                .map_err(|_| NgspiceError::solver("callback lock poisoned", vec![]))?;
            guard.streaming_active = false;
            if let Some(sink) = guard.sink.as_mut()
                && !halted_by_cancel
            {
                sink.flush();
            }
            let missing = guard.missing_probe.clone();
            let total_points = guard.total_points;
            let last_error = guard.last_error.clone();
            let diags = guard.error_diagnostics();
            guard.sink = None;
            (missing, total_points, last_error, diags)
        };

        if let Some(m) = missing {
            return Err(NgspiceError::missing_signal(m));
        }
        if !halted_by_cancel && let Some(err) = last_error {
            return Err(NgspiceError::solver(err, diags));
        }
        Ok(TranRunStats {
            total_points,
            halted_by_cancel,
        })
    }
}

impl Drop for NgspiceLib {
    fn drop(&mut self) {
        let mut ever_bg = self.bg_active
            || self.bg_ever_started
            || self
                .state
                .as_deref()
                .is_some_and(|s| s.bg_ever_started.load(Ordering::Acquire))
            || self.is_running();

        if self.bg_active || self.is_running() {
            let _ = self.bg_halt();
            let deadline = Instant::now() + Duration::from_secs(2);
            if let Some(state) = self.state.as_deref() {
                let wakeup = &state.wakeup;
                if let Ok(mut g) = wakeup.inner.0.lock() {
                    while !g.bg_finished && Instant::now() < deadline {
                        let rem = deadline.saturating_duration_since(Instant::now());
                        match wakeup
                            .inner
                            .1
                            .wait_timeout(g, rem.min(Duration::from_millis(5)))
                        {
                            Ok((next, _)) => g = next,
                            Err(_) => break,
                        }
                    }
                }
            }
            while self.is_running() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.bg_active = false;
            ever_bg = true;
        }

        if let Some(state) = self.state.as_deref() {
            state.detached.store(true, Ordering::Release);
            if let Ok(mut guard) = state.inner.lock() {
                guard.streaming_active = false;
                guard.sink = None;
            }
            if state.bg_ever_started.load(Ordering::Acquire) {
                ever_bg = true;
            }
        }

        if ever_bg {
            if let Some(lib) = self.lib.take() {
                std::mem::forget(lib);
            }
            if let Some(state) = self.state.take() {
                std::mem::forget(state);
            }
            if let Some(guard) = self.guard.take() {
                std::mem::forget(guard);
            }
        } else {
            drop(self.lib.take());
            drop(self.state.take());
            drop(self.guard.take());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn homotopy_warnings_are_not_fatal_errors() {
        assert!(!is_fatal_error_line(
            "Warning: Dynamic gmin stepping failed"
        ));
        assert!(!is_fatal_error_line("Warning: True gmin stepping failed"));
        assert!(!is_fatal_error_line("Warning: source stepping failed"));
        assert!(!is_fatal_error_line(
            "Warning: singular matrix: check node n1"
        ));
        assert!(!is_fatal_error_line("Note: Starting dynamic gmin stepping"));
        assert!(is_fatal_error_line("Error: no such device V99"));
        assert!(is_fatal_error_line("Error on line 3: unknown parameter"));
        assert!(is_fatal_error_line("run simulation(s) aborted"));
        assert!(is_fatal_error_line(
            "doAnalyses: TRAN: Timestep too small; time = 1.2e-5, timestep = 1e-18"
        ));
        assert!(is_fatal_error_line(
            "doAnalyses: singular matrix: check node n2"
        ));
    }
}
