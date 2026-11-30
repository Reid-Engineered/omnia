use std::fs;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use omnia_e03_spike::{
    EpochTicker, SpikePlugin, build_engine, build_linker, compile_component, hmac_sha256_hex,
    is_epoch_interrupt, new_store, parse_proc_status, process_memory, read_verified_cwasm_bytes,
    sha256_hex, variant_component_bytes, verify_and_lock_cwasm, write_verified_cache,
};

const GUEST_WASM: &[u8] = include_bytes!("../guest/spike-plugin.wasm");

fn unique_temp_dir(label: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    std::env::temp_dir().join(format!("omnia-e03-{label}-{}-{nanos}", std::process::id()))
}

fn make_writable(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mut perms = meta.permissions();
            perms.set_mode(0o600);
            let _ = fs::set_permissions(path, perms);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetFileAttributesW(lp_file_name: *const u16, dw_file_attributes: u32) -> i32;
        }
        const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        wide.push(0);
        // SAFETY: `wide` is NUL-terminated UTF-16 valid for the duration of the call.
        unsafe {
            SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_NORMAL);
        }
    }
}

fn force_remove_dir(path: &std::path::Path) {
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            make_writable(&entry.path());
        }
    }
    let _ = fs::remove_dir_all(path);
}

#[test]
fn sha256_and_hmac_sha256_match_standard_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // RFC 4231 Test Case 1 (20-byte key of 0x0b, message "Hi There")
    assert_eq!(
        hmac_sha256_hex(&[0x0b; 20], b"Hi There"),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
    // RFC 4231 Test Case 2 (key "Jefe", message "what do ya want for nothing?")
    assert_eq!(
        hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
    // RFC 4231 Test Case 6 (131-byte key > 64-byte SHA-256 block size)
    assert_eq!(
        hmac_sha256_hex(
            &[0xaa; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        ),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
}

#[test]
fn wit_component_roundtrip_and_determinism() {
    let engine = build_engine().expect("build engine");
    let linker = build_linker(&engine).expect("build linker");
    let component = compile_component(&engine, GUEST_WASM).expect("compile component");

    let mut store = new_store(&engine, 0x0123_4567_89ab_cdef, 1024);
    store.set_epoch_deadline(1_000);
    let instance = SpikePlugin::instantiate(&mut store, &component, &linker).expect("instantiate");

    let out1 = instance
        .call_run_command(&mut store, "example.omnia.erc", "{\"sheet\":\"1k\"}")
        .expect("wasm call 1")
        .expect("ok result 1");
    let out2 = instance
        .call_run_command(&mut store, "example.omnia.erc", "{\"sheet\":\"1k\"}")
        .expect("wasm call 2")
        .expect("ok result 2");

    assert_eq!(out1, out2, "repeated calls must be byte-identical (ED12)");
    assert!(
        out1.starts_with("{\"ok\":true,\"rev\":0123456789abcdef,\"n\":00000400,\"c\":"),
        "unexpected reply: {out1}"
    );
    assert_eq!(store.data().host_calls, 4, "2 host imports per call");
}

#[test]
fn verified_precompiled_cache_roundtrip_and_tamper_refusal() {
    let engine = build_engine().expect("build engine");
    let linker = build_linker(&engine).expect("build linker");
    let token = "test-campaign-token-0123456789abcdef";
    let dir = unique_temp_dir("cache");

    let sizes = write_verified_cache(&dir, &engine, GUEST_WASM, 1, token).expect("write cache");
    assert_eq!(sizes.len(), 1);
    assert!(sizes[0] > 0);

    // Refuses overwriting an already-existing cache directory.
    assert!(write_verified_cache(&dir, &engine, GUEST_WASM, 1, token).is_err());

    // Refuses path traversal or wrong campaign token.
    assert!(read_verified_cwasm_bytes(&dir, "../plugin-0.cwasm", token).is_err());
    assert!(
        read_verified_cwasm_bytes(&dir, "plugin-0.cwasm", "wrong-campaign-token-0123456789")
            .is_err()
    );
    assert!(verify_and_lock_cwasm(&dir, "../plugin-0.cwasm", token).is_err());
    assert!(
        verify_and_lock_cwasm(&dir, "plugin-0.cwasm", "wrong-campaign-token-0123456789").is_err()
    );

    // Happy path 1: in-memory verified bytes (`Component::deserialize`).
    let verified_bytes =
        read_verified_cwasm_bytes(&dir, "plugin-0.cwasm", token).expect("read verified bytes");
    let mem_comp = verified_bytes
        .deserialize(&engine)
        .expect("deserialize verified bytes");
    let mut mem_store = new_store(&engine, 42, 7);
    mem_store.set_epoch_deadline(1_000);
    let mem_inst =
        SpikePlugin::instantiate(&mut mem_store, &mem_comp, &linker).expect("instantiate mem");
    let mem_out = mem_inst
        .call_run_command(&mut mem_store, "cmd", "{}")
        .expect("call mem")
        .expect("ok mem");
    assert!(mem_out.contains("\"rev\":000000000000002a"));

    // Happy path 2: OS-locked / sealed-memfd file (`Component::deserialize_file`).
    let locked = verify_and_lock_cwasm(&dir, "plugin-0.cwasm", token).expect("verify & lock");
    let verified = locked.deserialize(&engine).expect("deserialize verified");
    let mut store = new_store(&engine, 42, 7);
    store.set_epoch_deadline(1_000);
    let instance =
        SpikePlugin::instantiate(&mut store, &verified.component, &linker).expect("instantiate");
    let out = instance
        .call_run_command(&mut store, "cmd", "{}")
        .expect("call")
        .expect("ok");
    assert_eq!(out, mem_out);
    assert!(out.contains("\"n\":00000007"));
    drop(store);
    drop(verified);

    // Tamper with a single byte and re-mark read-only: verification MUST fail.
    let cwasm_path = dir.join("plugin-0.cwasm");
    make_writable(&cwasm_path);
    let mut tampered = fs::read(&cwasm_path).unwrap();
    tampered[0] ^= 0xff;
    fs::write(&cwasm_path, &tampered).unwrap();
    // Writable file is also refused before HMAC check.
    assert!(read_verified_cwasm_bytes(&dir, "plugin-0.cwasm", token).is_err());
    assert!(verify_and_lock_cwasm(&dir, "plugin-0.cwasm", token).is_err());
    let mut ro = fs::metadata(&cwasm_path).unwrap().permissions();
    ro.set_readonly(true);
    fs::set_permissions(&cwasm_path, ro).unwrap();
    assert!(read_verified_cwasm_bytes(&dir, "plugin-0.cwasm", token).is_err());
    assert!(verify_and_lock_cwasm(&dir, "plugin-0.cwasm", token).is_err());

    force_remove_dir(&dir);
}

#[test]
fn epoch_interruption_aborts_infinite_loop_and_recovers() {
    let engine = build_engine().expect("build engine");
    let linker = build_linker(&engine).expect("build linker");
    let component = compile_component(&engine, GUEST_WASM).expect("compile component");

    // EK5: 10 ms epoch tick granularity.
    let _ticker = EpochTicker::start(engine.clone(), 10);

    let mut store = new_store(&engine, 1, 1);
    store.set_epoch_deadline(2);
    let instance = SpikePlugin::instantiate(&mut store, &component, &linker).expect("instantiate");

    let start = Instant::now();
    let err = instance
        .call_spin_forever(&mut store)
        .expect_err("infinite loop must trap on epoch deadline");
    let elapsed = start.elapsed();

    assert!(
        is_epoch_interrupt(&err),
        "expected Trap::Interrupt, got: {err:?}"
    );
    assert!(
        elapsed < Duration::from_millis(250),
        "abort took {elapsed:?}, expected < 250 ms (EK5/EB9)"
    );

    // Drop the faulted store (ED13) and verify a fresh instance on the same Engine works cleanly.
    drop(store);
    let mut fresh_store = new_store(&engine, 99, 5);
    fresh_store.set_epoch_deadline(100);
    let fresh =
        SpikePlugin::instantiate(&mut fresh_store, &component, &linker).expect("fresh instantiate");
    let reply = fresh
        .call_run_command(&mut fresh_store, "post-recovery", "{}")
        .expect("post-recovery call")
        .expect("ok");
    assert!(reply.contains("\"rev\":0000000000000063"));
}

#[test]
fn five_distinct_components_load_and_report_memory() {
    let engine = build_engine().expect("build engine");
    let linker = build_linker(&engine).expect("build linker");

    let mut stores = Vec::with_capacity(5);
    for idx in 0..5u32 {
        let bytes = variant_component_bytes(GUEST_WASM, &format!("plugin-{idx}"));
        let component = compile_component(&engine, &bytes).expect("compile variant");
        let mut store = new_store(&engine, u64::from(idx + 1), idx * 10);
        store.set_epoch_deadline(1_000);
        let instance =
            SpikePlugin::instantiate(&mut store, &component, &linker).expect("instantiate variant");
        let reply = instance
            .call_run_command(&mut store, "ping", "{}")
            .expect("call")
            .expect("ok");
        assert!(reply.starts_with("{\"ok\":true,"));
        stores.push((component, store));
    }

    let mem = process_memory().expect("process_memory must succeed");
    assert!(mem.rss_bytes > 0, "process RSS must be non-zero");
    #[cfg(windows)]
    {
        assert!(mem.private_bytes.is_some());
        assert!(mem.rss_anon_bytes.is_none());
    }
    #[cfg(target_os = "linux")]
    {
        assert!(mem.private_bytes.is_none());
        assert!(mem.rss_anon_bytes.is_some());
    }
    drop(stores);
}

#[test]
fn store_limits_enforce_memory_cap() {
    let engine = build_engine().expect("build engine");
    let linker = build_linker(&engine).expect("build linker");
    let component = compile_component(&engine, GUEST_WASM).expect("compile component");

    // Tighter than 1 Wasm linear memory page (64 KiB) -> instantiation must be refused (EK5).
    let mut store = wasmtime::Store::new(
        &engine,
        omnia_e03_spike::HostState {
            revision: 1,
            part_count: 1,
            host_calls: 0,
            limits: wasmtime::StoreLimitsBuilder::new()
                .memory_size(32 * 1024)
                .build(),
        },
    );
    store.limiter(|s| &mut s.limits);
    store.set_epoch_deadline(100);

    let err = SpikePlugin::instantiate(&mut store, &component, &linker)
        .err()
        .expect("32 KiB memory cap must reject 64 KiB component memory");
    let msg = format!("{err:#}");
    assert!(
        msg.to_lowercase().contains("memory") || msg.to_lowercase().contains("limit"),
        "unexpected error: {msg}"
    );
}

#[test]
fn linux_proc_status_parser_extracts_rss_anon_and_refuses_missing_or_zero_counters() {
    let sample = "\
Name:\tspike_bench
VmPeak:\t   123456 kB
VmHWM:\t     6400 kB
VmRSS:\t     5120 kB
RssAnon:\t     1024 kB
RssFile:\t     4096 kB
";
    let parsed = parse_proc_status(sample).expect("valid /proc/self/status");
    assert_eq!(parsed.rss_bytes, 5120 * 1024);
    assert_eq!(parsed.peak_rss_bytes, 6400 * 1024);
    assert_eq!(parsed.private_bytes, None);
    assert_eq!(parsed.rss_anon_bytes, Some(1024 * 1024));

    // Missing RssAnon -> error (never silent zero).
    assert!(parse_proc_status("VmHWM: 100 kB\nVmRSS: 100 kB\n").is_err());
    // Empty content -> error.
    assert!(parse_proc_status("").is_err());
    // Zero VmRSS -> error.
    assert!(parse_proc_status("VmHWM: 100 kB\nVmRSS: 0 kB\nRssAnon: 50 kB\n").is_err());
    // Zero RssAnon with positive VmRSS/VmHWM -> error (fail closed).
    assert!(parse_proc_status("VmHWM: 100 kB\nVmRSS: 100 kB\nRssAnon: 0 kB\n").is_err());
}
