//! E0.3 Spike ES1: minimal `wasmtime` Component Model host (Cranelift only, minimal features).

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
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

/// Identifies the exact engine configuration and `wasmtime` version used to serialize `.cwasm`
/// cache entries so deserialization never loads a mismatched artifact.
pub const ENGINE_CONFIG_TAG: &str = "omnia-e03-wasmtime-51.0.0-cranelift-cm-nan-epoch-1m";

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

// ---------------------------------------------------------------------------
// Verified `.cwasm` cache (RFC 2104 HMAC-SHA-256 + zero-TOCTOU deserialization)
// ---------------------------------------------------------------------------

/// Authenticated in-memory `.cwasm` bytes verified via RFC 2104 HMAC-SHA-256 against the
/// per-campaign CSPRNG token, `current_exe` SHA-256, and [`ENGINE_CONFIG_TAG`].
pub struct VerifiedCwasmBytes {
    bytes: Vec<u8>,
}

impl VerifiedCwasmBytes {
    /// Returns the authenticated `.cwasm` bytes length.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Deserializes the exact authenticated in-memory bytes directly via `Component::deserialize`
    /// without ever reopening a filesystem path (zero TOCTOU on both Windows and Linux).
    pub fn deserialize(&self, engine: &Engine) -> Result<Component> {
        // SAFETY: `self.bytes` was read once into private memory and authenticated via RFC 2104
        // HMAC-SHA-256 keyed by the per-campaign CSPRNG token over `(current_exe_sha256,
        // ENGINE_CONFIG_TAG, filename, bytes)`. `Component::deserialize` copies these verified
        // bytes into `wasmtime`'s private executable mapping with no external backing file.
        unsafe { Component::deserialize(engine, &self.bytes) }
    }
}

/// An authenticated `.cwasm` file backed by an OS-enforced immutable descriptor for
/// `Component::deserialize_file`:
/// - On Windows: a read-only regular file held open with `FILE_SHARE_READ` only (blocking all
///   concurrent writes, deletes, and renames at the OS kernel level for the mapping's lifetime).
/// - On Linux: an anonymous `memfd` populated from the exact verified in-memory bytes and sealed
///   with `F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_SEAL`, opened via `/proc/self/fd/N`
///   so `Component::deserialize_file` never reopens a mutable filesystem path.
pub struct LockedVerifiedCwasm {
    path: PathBuf,
    lock_file: File,
}

/// A file-deserialized [`Component`] paired with the OS handle that keeps its backing file
/// immutable for the full lifetime of `wasmtime`'s memory mapping.
pub struct VerifiedComponent {
    pub component: Component,
    _lock_file: File,
}

impl LockedVerifiedCwasm {
    /// Deserializes the verified, OS-immutable `.cwasm` backing file into `engine`.
    pub fn deserialize(self, engine: &Engine) -> Result<VerifiedComponent> {
        // SAFETY:
        // 1. Provenance: the exact bytes in this handle were authenticated via RFC 2104
        //    HMAC-SHA-256 keyed by the per-campaign CSPRNG token over `(current_exe_sha256,
        //    ENGINE_CONFIG_TAG, filename, bytes)`.
        // 2. Immutability & zero path-reopen TOCTOU:
        //    - On Windows, `self.lock_file` holds `FILE_SHARE_READ` only (no write/delete share)
        //      from before reading/verifying the bytes through the full lifetime of
        //      `VerifiedComponent`, preventing any modification, deletion, or rename of the file.
        //    - On Linux, `self.lock_file` is an anonymous `memfd` populated from the exact
        //      verified in-memory bytes and permanently sealed (`F_SEAL_SHRINK | F_SEAL_GROW |
        //      F_SEAL_WRITE | F_SEAL_SEAL`), and `self.path` is `/proc/self/fd/<fd>`.
        let component = unsafe { Component::deserialize_file(engine, &self.path) }?;
        Ok(VerifiedComponent {
            component,
            _lock_file: self.lock_file,
        })
    }
}

/// Creates a brand-new private cache directory `dir` (failing if it already exists), compiles
/// `count` distinct component variants, writes read-only `plugin-{idx}.cwasm` files, and writes a
/// read-only `manifest.v1` authenticating each entry with RFC 2104 HMAC-SHA-256 keyed by `token`.
pub fn write_verified_cache(
    dir: &Path,
    engine: &Engine,
    base_wasm: &[u8],
    count: usize,
    token: &str,
) -> std::result::Result<Vec<usize>, String> {
    if token.len() < 16 {
        return Err("cache token must be at least 16 characters".to_string());
    }
    // Atomic non-recursive create: refuses pre-existing directories or symlinks.
    fs::create_dir(dir).map_err(|e| format!("refusing to use cache dir {}: {e}", dir.display()))?;
    set_private_dir_permissions(dir)?;

    let exe_hash = current_exe_sha256()?;
    let mut sizes = Vec::with_capacity(count);
    let mut manifest = format!("v1\nexe={exe_hash}\nengine={ENGINE_CONFIG_TAG}\n");

    for idx in 0..count {
        let filename = format!("plugin-{idx}.cwasm");
        let wasm = variant_component_bytes(base_wasm, &format!("plugin-{idx}"));
        let comp = compile_component(engine, &wasm)
            .map_err(|e| format!("compile variant {idx} failed: {e}"))?;
        let bytes = comp
            .serialize()
            .map_err(|e| format!("serialize variant {idx} failed: {e}"))?;
        let path = dir.join(&filename);
        fs::write(&path, &bytes).map_err(|e| format!("write {} failed: {e}", path.display()))?;
        set_readonly_file_permissions(&path)?;
        let mac = cache_entry_hmac(token, &exe_hash, &filename, &bytes);
        manifest.push_str(&format!("{filename} {} {mac}\n", bytes.len()));
        sizes.push(bytes.len());
    }

    let manifest_path = dir.join("manifest.v1");
    fs::write(&manifest_path, manifest.as_bytes())
        .map_err(|e| format!("write manifest {} failed: {e}", manifest_path.display()))?;
    set_readonly_file_permissions(&manifest_path)?;
    Ok(sizes)
}

struct VerifiedEntry {
    #[cfg(windows)]
    path: PathBuf,
    lock_file: File,
    bytes: Vec<u8>,
}

fn read_and_authenticate_entry(
    dir: &Path,
    filename: &str,
    token: &str,
) -> std::result::Result<VerifiedEntry, String> {
    if token.len() < 16 {
        return Err("cache token must be at least 16 characters".to_string());
    }
    if filename.is_empty()
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains("..")
    {
        return Err(format!("invalid cache filename: {filename}"));
    }

    let dir_meta =
        fs::symlink_metadata(dir).map_err(|e| format!("stat cache dir {}: {e}", dir.display()))?;
    if !dir_meta.file_type().is_dir() || dir_meta.file_type().is_symlink() {
        return Err(format!(
            "cache dir {} is not a real directory",
            dir.display()
        ));
    }
    verify_private_dir_permissions(dir, &dir_meta)?;

    let manifest_path = dir.join("manifest.v1");
    let manifest_meta = fs::symlink_metadata(&manifest_path)
        .map_err(|e| format!("stat manifest {}: {e}", manifest_path.display()))?;
    if !manifest_meta.file_type().is_file() || !manifest_meta.permissions().readonly() {
        return Err(format!(
            "manifest {} must be a read-only regular file",
            manifest_path.display()
        ));
    }
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("read manifest {}: {e}", manifest_path.display()))?;

    let mut lines = manifest_text.lines();
    if lines.next() != Some("v1") {
        return Err("manifest header mismatch".to_string());
    }
    let expected_exe = lines
        .next()
        .and_then(|l| l.strip_prefix("exe="))
        .ok_or_else(|| "manifest missing exe hash".to_string())?;
    let expected_engine = lines
        .next()
        .and_then(|l| l.strip_prefix("engine="))
        .ok_or_else(|| "manifest missing engine tag".to_string())?;

    let actual_exe = current_exe_sha256()?;
    if actual_exe != expected_exe {
        return Err(format!(
            "cache provenance mismatch: executable SHA-256 {actual_exe} != manifest {expected_exe}"
        ));
    }
    if expected_engine != ENGINE_CONFIG_TAG {
        return Err(format!(
            "cache engine mismatch: {expected_engine} != {ENGINE_CONFIG_TAG}"
        ));
    }

    let mut entry_spec: Option<(usize, &str)> = None;
    for line in lines {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 3 && parts[0] == filename {
            let len: usize = parts[1]
                .parse()
                .map_err(|_| format!("invalid byte length in manifest for {filename}"))?;
            entry_spec = Some((len, parts[2]));
            break;
        }
    }
    let (expected_len, expected_mac) =
        entry_spec.ok_or_else(|| format!("manifest has no entry for {filename}"))?;

    let path = dir.join(filename);
    let link_meta =
        fs::symlink_metadata(&path).map_err(|e| format!("stat {}: {e}", path.display()))?;
    if !link_meta.file_type().is_file() || link_meta.file_type().is_symlink() {
        return Err(format!("{} is not a regular file", path.display()));
    }

    let mut lock_file = open_immutable_read(&path)?;
    let meta = lock_file
        .metadata()
        .map_err(|e| format!("fstat {}: {e}", path.display()))?;
    if !meta.permissions().readonly() {
        return Err(format!("{} must be read-only", path.display()));
    }
    if meta.len() as usize != expected_len {
        return Err(format!(
            "{} length mismatch: {} != expected {}",
            path.display(),
            meta.len(),
            expected_len
        ));
    }

    let mut bytes = Vec::with_capacity(expected_len);
    lock_file
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    if bytes.len() != expected_len {
        return Err(format!(
            "{} short read: {} != expected {}",
            path.display(),
            bytes.len(),
            expected_len
        ));
    }

    let actual_mac = cache_entry_hmac(token, &actual_exe, filename, &bytes);
    if !constant_time_eq(actual_mac.as_bytes(), expected_mac.as_bytes()) {
        return Err(format!(
            "cache HMAC-SHA-256 verification failed for {} (tampered or wrong campaign token)",
            path.display()
        ));
    }

    Ok(VerifiedEntry {
        #[cfg(windows)]
        path,
        lock_file,
        bytes,
    })
}

/// Reads `<dir>/<filename>` once, authenticates it with RFC 2104 HMAC-SHA-256, and returns the
/// exact verified in-memory bytes for `Component::deserialize` (zero TOCTOU on Windows and Linux).
pub fn read_verified_cwasm_bytes(
    dir: &Path,
    filename: &str,
    token: &str,
) -> std::result::Result<VerifiedCwasmBytes, String> {
    let entry = read_and_authenticate_entry(dir, filename, token)?;
    Ok(VerifiedCwasmBytes { bytes: entry.bytes })
}

/// Authenticates `<dir>/<filename>` with RFC 2104 HMAC-SHA-256 and returns an OS-enforced
/// immutable backing handle for `Component::deserialize_file`:
/// - Windows: keeps the `FILE_SHARE_READ`-only handle open across `deserialize_file`.
/// - Linux: copies the exact verified bytes into a sealed anonymous `memfd` (`F_SEAL_SHRINK |
///   F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_SEAL`) and exposes `/proc/self/fd/<fd>`.
pub fn verify_and_lock_cwasm(
    dir: &Path,
    filename: &str,
    token: &str,
) -> std::result::Result<LockedVerifiedCwasm, String> {
    let entry = read_and_authenticate_entry(dir, filename, token)?;

    #[cfg(windows)]
    {
        Ok(LockedVerifiedCwasm {
            path: entry.path,
            lock_file: entry.lock_file,
        })
    }

    #[cfg(target_os = "linux")]
    {
        drop(entry.lock_file);
        create_sealed_memfd(&entry.bytes)
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = entry;
        Err(
            "verified deserialize_file locking is only implemented on Windows and Linux"
                .to_string(),
        )
    }
}

#[cfg(target_os = "linux")]
fn create_sealed_memfd(bytes: &[u8]) -> std::result::Result<LockedVerifiedCwasm, String> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::fd::{AsRawFd, FromRawFd};

    const MFD_CLOEXEC: u32 = 0x0001;
    const MFD_ALLOW_SEALING: u32 = 0x0002;
    const F_ADD_SEALS: i32 = 1033;
    const F_SEAL_SEAL: i32 = 0x0001;
    const F_SEAL_SHRINK: i32 = 0x0002;
    const F_SEAL_GROW: i32 = 0x0004;
    const F_SEAL_WRITE: i32 = 0x0008;

    unsafe extern "C" {
        fn memfd_create(name: *const std::ffi::c_char, flags: u32) -> i32;
        fn fcntl(fd: i32, cmd: i32, ...) -> i32;
    }

    let name = c"omnia-e03-cwasm";
    // SAFETY: `name` is a valid NUL-terminated C string.
    let fd = unsafe { memfd_create(name.as_ptr(), MFD_CLOEXEC | MFD_ALLOW_SEALING) };
    if fd < 0 {
        return Err(format!(
            "memfd_create failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `fd` is a newly created, owned file descriptor.
    let mut file = unsafe { File::from_raw_fd(fd) };
    file.write_all(bytes)
        .map_err(|e| format!("write sealed memfd failed: {e}"))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek sealed memfd failed: {e}"))?;

    let seals = F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE | F_SEAL_SEAL;
    // SAFETY: `file` owns a valid `memfd` created with `MFD_ALLOW_SEALING`.
    let rc = unsafe { fcntl(file.as_raw_fd(), F_ADD_SEALS, seals) };
    if rc < 0 {
        return Err(format!(
            "fcntl(F_ADD_SEALS) failed: {}",
            std::io::Error::last_os_error()
        ));
    }

    let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
    Ok(LockedVerifiedCwasm {
        path,
        lock_file: file,
    })
}

fn open_immutable_read(path: &Path) -> std::result::Result<File, String> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ (0x1) only: permits `Component::deserialize_file` to map read-only while
        // preventing any process from opening the file for writing, renaming, or deletion.
        opts.share_mode(1);
    }
    opts.open(path)
        .map_err(|e| format!("open {} read-only locked: {e}", path.display()))
}

fn set_private_dir_permissions(dir: &Path) -> std::result::Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("chmod 700 {}: {e}", dir.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
    Ok(())
}

fn verify_private_dir_permissions(
    dir: &Path,
    meta: &fs::Metadata,
) -> std::result::Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o022 != 0 {
            return Err(format!(
                "cache dir {} is group/world-writable (mode {:o})",
                dir.display(),
                mode
            ));
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (dir, meta);
    }
    Ok(())
}

fn set_readonly_file_permissions(path: &Path) -> std::result::Result<(), String> {
    let mut perms = fs::metadata(path)
        .map_err(|e| format!("metadata {}: {e}", path.display()))?
        .permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(0o444);
    }
    #[cfg(not(unix))]
    {
        perms.set_readonly(true);
    }
    fs::set_permissions(path, perms).map_err(|e| format!("set read-only {}: {e}", path.display()))
}

fn current_exe_sha256() -> std::result::Result<String, String> {
    static EXE_HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    if let Some(h) = EXE_HASH.get() {
        return Ok(h.clone());
    }
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let bytes = fs::read(&exe).map_err(|e| format!("read {}: {e}", exe.display()))?;
    let h = sha256_hex(&bytes);
    let _ = EXE_HASH.set(h.clone());
    Ok(h)
}

fn cache_entry_hmac(token: &str, exe_hash: &str, filename: &str, cwasm_bytes: &[u8]) -> String {
    let mut msg = Vec::with_capacity(
        exe_hash.len() + ENGINE_CONFIG_TAG.len() + filename.len() + cwasm_bytes.len() + 3,
    );
    msg.extend_from_slice(exe_hash.as_bytes());
    msg.push(0);
    msg.extend_from_slice(ENGINE_CONFIG_TAG.as_bytes());
    msg.push(0);
    msg.extend_from_slice(filename.as_bytes());
    msg.push(0);
    msg.extend_from_slice(cwasm_bytes);
    hmac_sha256_hex(token.as_bytes(), &msg)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Self-contained RFC 2104 HMAC-SHA-256 (keeps `spike/Cargo.toml` free of extra dependencies).
pub fn hmac_sha256_hex(key: &[u8], msg: &[u8]) -> String {
    const BLOCK_SIZE: usize = 64;
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = sha256_raw(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(BLOCK_SIZE + msg.len());
    for b in key_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(msg);
    let inner_digest = sha256_raw(&inner);

    let mut outer = [0u8; BLOCK_SIZE + 32];
    for (dst, b) in outer[..BLOCK_SIZE].iter_mut().zip(key_block) {
        *dst = b ^ 0x5c;
    }
    outer[BLOCK_SIZE..].copy_from_slice(&inner_digest);
    bytes_to_hex(&sha256_raw(&outer))
}

/// Self-contained FIPS 180-4 SHA-256 returning lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    bytes_to_hex(&sha256_raw(data))
}

fn sha256_raw(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        hex.push(HEX[(byte >> 4) as usize] as char);
        hex.push(HEX[(byte & 0xf) as usize] as char);
    }
    hex
}

// ---------------------------------------------------------------------------
// Process memory probe (`EB8`)
// ---------------------------------------------------------------------------

/// Process memory snapshot in bytes (`EB8`).
///
/// Platform-specific secondary counters are kept in distinct optional fields so Windows private
/// commit (`PrivateUsage`) is never conflated with Linux anonymous resident memory (`RssAnon`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Physical resident set size (Windows `WorkingSetSize` / Linux `VmRSS`).
    pub rss_bytes: u64,
    /// Peak resident set size (Windows `PeakWorkingSetSize` / Linux `VmHWM`).
    pub peak_rss_bytes: u64,
    /// Windows private committed bytes (`PrivateUsage`); `None` on Linux.
    pub private_bytes: Option<u64>,
    /// Linux anonymous resident bytes (`RssAnon`); `None` on Windows.
    pub rss_anon_bytes: Option<u64>,
}

/// Parses Linux `/proc/self/status` memory counters (`VmRSS`, `VmHWM`, `RssAnon`).
/// Fails closed (returns `Err`) if any required counter is missing, unparseable, or zero.
pub fn parse_proc_status(status: &str) -> std::result::Result<ProcessMemory, String> {
    let parse_kb = |key: &str| -> std::result::Result<u64, String> {
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix(key) {
                let mut parts = rest.split_whitespace();
                let num = parts
                    .next()
                    .ok_or_else(|| format!("missing numeric value for {key}"))?;
                let kb: u64 = num
                    .parse()
                    .map_err(|e| format!("invalid integer for {key} ({num}): {e}"))?;
                return kb
                    .checked_mul(1024)
                    .ok_or_else(|| format!("overflow converting {key} to bytes"));
            }
        }
        Err(format!(
            "missing required counter {key} in /proc/self/status"
        ))
    };

    let rss_bytes = parse_kb("VmRSS:")?;
    let peak_rss_bytes = parse_kb("VmHWM:")?;
    let rss_anon_bytes = parse_kb("RssAnon:")?;
    if rss_bytes == 0 || peak_rss_bytes == 0 || rss_anon_bytes == 0 {
        return Err("non-positive VmRSS/VmHWM/RssAnon reported by /proc/self/status".to_string());
    }
    Ok(ProcessMemory {
        rss_bytes,
        peak_rss_bytes,
        private_bytes: None,
        rss_anon_bytes: Some(rss_anon_bytes),
    })
}

#[cfg(windows)]
pub fn process_memory() -> std::result::Result<ProcessMemory, String> {
    use std::ffi::c_void;
    use std::mem::size_of;

    #[repr(C)]
    struct ProcessMemoryCountersEx {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
        private_usage: usize,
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
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
        private_usage: 0,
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
    if ok == 0 {
        return Err("K32GetProcessMemoryInfo returned failure".to_string());
    }
    if counters.working_set_size == 0
        || counters.peak_working_set_size == 0
        || counters.private_usage == 0
    {
        return Err(
            "K32GetProcessMemoryInfo reported zero working set or private usage".to_string(),
        );
    }

    Ok(ProcessMemory {
        rss_bytes: counters.working_set_size as u64,
        peak_rss_bytes: counters.peak_working_set_size as u64,
        private_bytes: Some(counters.private_usage as u64),
        rss_anon_bytes: None,
    })
}

#[cfg(target_os = "linux")]
pub fn process_memory() -> std::result::Result<ProcessMemory, String> {
    let status = fs::read_to_string("/proc/self/status")
        .map_err(|e| format!("failed to read /proc/self/status: {e}"))?;
    parse_proc_status(&status)
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn process_memory() -> std::result::Result<ProcessMemory, String> {
    Err("process_memory() is only supported on Windows and Linux".to_string())
}
