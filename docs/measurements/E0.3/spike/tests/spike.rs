use std::time::{Duration, Instant};

use omnia_e03_spike::{
    EpochTicker, SpikePlugin, build_engine, build_linker, compile_component, is_epoch_interrupt,
    new_store, process_memory, variant_component_bytes,
};
use wasmtime::component::Component;

const GUEST_WASM: &[u8] = include_bytes!("../guest/spike-plugin.wasm");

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
fn precompiled_cache_roundtrip() {
    let engine = build_engine().expect("build engine");
    let linker = build_linker(&engine).expect("build linker");
    let component = compile_component(&engine, GUEST_WASM).expect("compile component");
    let serialized = component.serialize().expect("serialize .cwasm");
    assert!(!serialized.is_empty());

    let dir = std::env::temp_dir().join(format!("omnia-e03-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir temp");
    let path = dir.join("spike-plugin.cwasm");
    std::fs::write(&path, &serialized).expect("write .cwasm");

    // SAFETY: `path` was just produced by `Component::serialize` using the same engine config.
    let loaded = unsafe { Component::deserialize_file(&engine, &path) }.expect("deserialize file");
    let mut store = new_store(&engine, 42, 7);
    store.set_epoch_deadline(1_000);
    let instance = SpikePlugin::instantiate(&mut store, &loaded, &linker).expect("instantiate");
    let out = instance
        .call_run_command(&mut store, "cmd", "{}")
        .expect("call")
        .expect("ok");
    assert!(out.contains("\"rev\":000000000000002a"));
    assert!(out.contains("\"n\":00000007"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn epoch_interruption_aborts_infinite_loop_and_recovers() {
    let engine = build_engine().expect("build engine");
    let linker = build_linker(&engine).expect("build linker");
    let component = compile_component(&engine, GUEST_WASM).expect("compile component");

    // EK5: 10 ms epoch tick granularity.
    let _ticker = EpochTicker::start(engine.clone(), 10);

    let mut store = new_store(&engine, 1, 1);
    // 2 ticks * 10 ms <= 250 ms interactive hook deadline (EK5 / EB9).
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

    let mem = process_memory();
    assert!(mem.rss_bytes > 0, "process RSS must be non-zero");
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
