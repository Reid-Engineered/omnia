//! E0.3 Spike ES1: minimal `wasmtime` Component Model host (Cranelift only, minimal features).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use wasmtime::component::{Component, Linker, bindgen};
use wasmtime::{Config, Engine, Result, Store, StoreLimits, StoreLimitsBuilder, Trap};

bindgen!({
    path: "wit/spike.wit",
    world: "spike-plugin",
});

/// Host state attached to each plugin `Store`.
pub struct HostState {
    pub revision: u64,
    pub part_count: u32,
    pub host_calls: u64,
    pub limits: StoreLimits,
}

impl HostState {
    pub fn new(revision: u64, part_count: u32) -> Self {
        // EK5 defaults: 64 MiB linear memory cap, 10,000 table elements cap.
        let limits = StoreLimitsBuilder::new()
            .memory_size(64 * 1024 * 1024)
            .table_elements(10_000)
            .build();
        Self {
            revision,
            part_count,
            host_calls: 0,
            limits,
        }
    }
}

impl omnia::spike::doc_read::Host for HostState {
    fn revision(&mut self) -> u64 {
        self.host_calls += 1;
        self.revision
    }

    fn part_count(&mut self) -> u32 {
        self.host_calls += 1;
        self.part_count
    }
}

/// Build the `wasmtime` engine configured for Omnia Level 1 plugins (`ED12`, `EK5`).
pub fn build_engine() -> Result<Engine> {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.epoch_interruption(true);
    config.cranelift_nan_canonicalization(true);
    // Keep stack bounded per EK5 (1 MiB).
    config.max_wasm_stack(1024 * 1024);
    Engine::new(&config)
}

pub fn build_linker(engine: &Engine) -> Result<Linker<HostState>> {
    let mut linker = Linker::new(engine);
    SpikePlugin::add_to_linker::<_, wasmtime::component::HasSelf<_>>(&mut linker, |s| s)?;
    Ok(linker)
}

pub fn new_store(engine: &Engine, revision: u64, part_count: u32) -> Store<HostState> {
    let mut store = Store::new(engine, HostState::new(revision, part_count));
    store.limiter(|s| &mut s.limits);
    store
}

pub fn compile_component(engine: &Engine, wasm_bytes: &[u8]) -> Result<Component> {
    Component::new(engine, wasm_bytes)
}

/// Returns true if an error from a Wasm call is an epoch interruption trap (`EK5`, `EB9`).
pub fn is_epoch_interrupt(err: &wasmtime::Error) -> bool {
    err.downcast_ref::<Trap>()
        .is_some_and(|trap| *trap == Trap::Interrupt)
}

/// Appends a valid WebAssembly custom section (`id = 0x00`) to a component binary so each
/// simulated plugin in the 5-instance RSS probe has distinct component bytes and its own
/// compiled native artifact.
pub fn variant_component_bytes(base: &[u8], tag: &str) -> Vec<u8> {
    let section_name = b"omnia.spike.plugin";
    let payload = tag.as_bytes();
    let mut body = Vec::with_capacity(1 + section_name.len() + payload.len());
    push_leb_u32(&mut body, section_name.len() as u32);
    body.extend_from_slice(section_name);
    body.extend_from_slice(payload);

    let mut out = Vec::with_capacity(base.len() + 1 + 5 + body.len());
    out.extend_from_slice(base);
    out.push(0x00); // custom section id
    push_leb_u32(&mut out, body.len() as u32);
    out.extend_from_slice(&body);
    out
}

fn push_leb_u32(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

/// RAII background epoch ticker (`EK5`: 10 ms default granularity). Stops and joins cleanly on drop.
pub struct EpochTicker {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl EpochTicker {
    pub fn start(engine: Engine, tick_ms: u64) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let interval = Duration::from_millis(tick_ms);
        let handle = thread::Builder::new()
            .name("omnia-wasm-epoch-ticker".to_string())
            .spawn(move || {
                let start = std::time::Instant::now();
                let mut emitted_ticks: u64 = 0;
                while !stop_flag.load(Ordering::Relaxed) {
                    let next_tick = emitted_ticks + 1;
                    let target = start + interval.saturating_mul(next_tick as u32);
                    let now = std::time::Instant::now();
                    if target > now {
                        thread::sleep(target - now);
                    }
                    if stop_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let elapsed_ticks = (std::time::Instant::now().duration_since(start).as_millis()
                        as u64)
                        / tick_ms;
                    let advance = elapsed_ticks.saturating_sub(emitted_ticks).max(1);
                    for _ in 0..advance {
                        engine.increment_epoch();
                    }
                    emitted_ticks += advance;
                }
            })
            .expect("spawn epoch ticker thread");
        Self {
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for EpochTicker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Process memory snapshot in bytes (`EB8`).
#[derive(Debug, Clone, Copy)]
pub struct ProcessMemory {
    /// Physical resident set size (Windows `WorkingSetSize` / Linux `VmRSS`).
    pub rss_bytes: u64,
    /// Peak resident set size (Windows `PeakWorkingSetSize` / Linux `VmHWM`).
    pub peak_rss_bytes: u64,
    /// Private committed bytes (Windows `PrivateUsage` / Linux `RssAnon`).
    pub private_bytes: u64,
}

#[cfg(windows)]
pub fn process_memory() -> ProcessMemory {
    use std::ffi::c_void;
    use std::mem::size_of;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        PageFaultCount: u32,
        PeakWorkingSetSize: usize,
        WorkingSetSize: usize,
        QuotaPeakPagedPoolUsage: usize,
        QuotaPagedPoolUsage: usize,
        QuotaPeakNonPagedPoolUsage: usize,
        QuotaNonPagedPoolUsage: usize,
        PagefileUsage: usize,
        PeakPagefileUsage: usize,
        PrivateUsage: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            ppsmem_counters: *mut ProcessMemoryCountersEx,
            cb: u32,
        ) -> i32;
    }

    let mut counters = ProcessMemoryCountersEx {
        cb: size_of::<ProcessMemoryCountersEx>() as u32,
        PageFaultCount: 0,
        PeakWorkingSetSize: 0,
        WorkingSetSize: 0,
        QuotaPeakPagedPoolUsage: 0,
        QuotaPagedPoolUsage: 0,
        QuotaPeakNonPagedPoolUsage: 0,
        QuotaNonPagedPoolUsage: 0,
        PagefileUsage: 0,
        PeakPagefileUsage: 0,
        PrivateUsage: 0,
    };

    // SAFETY: `counters` is validly initialized with its exact struct size and `GetCurrentProcess`
    // returns the pseudo-handle for the current process.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            size_of::<ProcessMemoryCountersEx>() as u32,
        )
    };
    assert!(ok != 0, "K32GetProcessMemoryInfo failed");

    ProcessMemory {
        rss_bytes: counters.WorkingSetSize as u64,
        peak_rss_bytes: counters.PeakWorkingSetSize as u64,
        private_bytes: counters.PrivateUsage as u64,
    }
}

#[cfg(target_os = "linux")]
pub fn process_memory() -> ProcessMemory {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let parse_kb = |key: &str| -> u64 {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix(key) {
                if let Some(num) = rest.split_whitespace().next() {
                    if let Ok(kb) = num.parse::<u64>() {
                        return kb * 1024;
                    }
                }
            }
        }
        0
    };
    ProcessMemory {
        rss_bytes: parse_kb("VmRSS:"),
        peak_rss_bytes: parse_kb("VmHWM:"),
        private_bytes: parse_kb("RssAnon:"),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn process_memory() -> ProcessMemory {
    ProcessMemory {
        rss_bytes: 0,
        peak_rss_bytes: 0,
        private_bytes: 0,
    }
}
