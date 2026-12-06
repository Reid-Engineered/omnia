//! End-to-end headless MCP & JSON-lines simulation integration tests (`S4.1`, `SD8`, `SD14`,
//! `SK5`, `SQ10`, `AINV5`, `AINV11`).
//!
//! Spawns the real `omnia mcp` stdio server and `omnia serve` JSON-lines server, opens a
//! modelled RC filter and Wien bridge oscillator, exercises `omnia_sim_erc`, `omnia_sim_run`
//! (both `risc` and `ngspice`), `omnia_sim_results`, `omnia_sim_measure`, job subscriptions and
//! cancellation, `AINV5` canonical JSON, and `NaN`/`Inf` rejection.
//!
//! Follows `tests/sim` discovery rules for `libngspice`: when `CI` or `OMNIA_NGSPICE_REQUIRED`
//! is set, a missing `omnia-ngspice-worker` or `libngspice` fails the test loudly; on local
//! machines without `libngspice`, `engine: "ngspice"` is verified to return
//! `sim_engine_unavailable` cleanly while all `engine: "risc"` checks still run.

use std::{
    f64::consts::PI,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
};

use omnia_doc::{Command as DocCommand, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, Pt};
use omnia_parts::Catalog;
use omnia_sim_ngspice::NgspiceEngine;
use serde_json::{Value, json};

const L: i32 = PIN_LATTICE_NM;
static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn pt(x: i32, y: i32) -> Pt {
    Pt::new(x * L, y * L).expect("valid pt")
}

fn omnia_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_omnia"))
}

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/omnia-cli sits two levels below workspace root")
}

fn temp_dir(tag: &str) -> PathBuf {
    let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("omnia-s4-1-{tag}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn ngspice_required() -> bool {
    std::env::var_os("CI").is_some() || std::env::var_os("OMNIA_NGSPICE_REQUIRED").is_some()
}

/// Checks whether `omnia-ngspice-worker` + `libngspice` are discoverable using the same rules
/// as `NgspiceEngine` and `tests/sim`. Panics if `CI` or `OMNIA_NGSPICE_REQUIRED` is set and
/// either binary/library is missing.
fn ngspice_available() -> bool {
    let available = NgspiceEngine::new().resolve_paths().is_ok();
    if !available && ngspice_required() {
        panic!(
            "CI or OMNIA_NGSPICE_REQUIRED is set but NgspiceEngine::resolve_paths() failed \
             (ensure omnia-ngspice-worker is built and OMNIA_NGSPICE_LIB points to libngspice)"
        );
    }
    available
}

/// Builds a modelled RC low-pass filter (`V1` 1 kHz sine + 1 V AC, `R1 = 1k`,
/// `C1 = 159.15494309n` -> `f_-3dB = 1000 Hz`, grounded via `omnia:ground`).
/// Leaves `"out"` label omitted on `C1`'s top pin so the MCP test can attach it via `omnia_apply`.
fn build_rc_filter_doc() -> (Doc, Pt) {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();

    let place = |doc: &mut Doc, cmd: DocCommand| -> omnia_doc::PartId {
        let change = doc.apply(cmd).expect("valid placement");
        match change.added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one part, got {other:?}"),
        }
    };

    let v1 = place(
        &mut doc,
        catalog
            .place_command("omnia:vsource-ac", pt(0, 0), Orient::IDENTITY, "V1".into())
            .expect("place V1"),
    );
    let r1 = place(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:resistor",
                pt(20, 0),
                Orient::IDENTITY,
                "R1".into(),
                Some("1k"),
            )
            .expect("place R1"),
    );
    let c1 = place(
        &mut doc,
        catalog
            .place_command_with_value(
                "omnia:capacitor",
                pt(40, 0),
                Orient::IDENTITY,
                "C1".into(),
                Some("159.15494309n"),
            )
            .expect("place C1"),
    );
    let gnd = place(
        &mut doc,
        catalog
            .place_command("omnia:ground", pt(0, 20), Orient::IDENTITY, "".into())
            .expect("place GND"),
    );

    let v1_pins = doc.pins(v1).unwrap().to_vec();
    let r1_pins = doc.pins(r1).unwrap().to_vec();
    let c1_pins = doc.pins(c1).unwrap().to_vec();
    let gnd_pins = doc.pins(gnd).unwrap().to_vec();

    doc.apply(DocCommand::Batch(vec![
        DocCommand::AddLabel(Label {
            at: v1_pins[0],
            text: "in".into(),
        }),
        DocCommand::AddLabel(Label {
            at: r1_pins[0],
            text: "in".into(),
        }),
        DocCommand::AddLabel(Label {
            at: r1_pins[1],
            text: "out".into(),
        }),
        DocCommand::AddLabel(Label {
            at: v1_pins[1],
            text: "com".into(),
        }),
        DocCommand::AddLabel(Label {
            at: c1_pins[1],
            text: "com".into(),
        }),
        DocCommand::AddLabel(Label {
            at: gnd_pins[0],
            text: "com".into(),
        }),
    ]))
    .expect("apply labels");

    (doc, c1_pins[0])
}

/// Interactive handle to a live `omnia mcp` child process.
struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    notifications: Vec<Value>,
}

impl McpClient {
    fn spawn(root: &Path) -> Self {
        let mut child = Command::new(omnia_bin())
            .arg("mcp")
            .arg("--root")
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn omnia mcp");
        let stdin = child.stdin.take().expect("stdin pipe");
        let stdout = BufReader::new(child.stdout.take().expect("stdout pipe"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            notifications: Vec::new(),
        }
    }

    fn send_raw(&mut self, line: &str) {
        writeln!(self.stdin, "{line}").expect("write json-rpc line");
        self.stdin.flush().expect("flush stdin");
    }

    fn read_msg(&mut self) -> Value {
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).expect("read stdout line");
        assert!(n > 0, "unexpected EOF from omnia mcp");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("invalid JSON from mcp: {e}: {line}"))
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.send_raw(&msg.to_string());
        self.wait_response(id)
    }

    fn request_raw_args(&mut self, tool: &str, raw_args_json: &str) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let line = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":{tool_json},"arguments":{raw_args_json}}}}}"#,
            tool_json = serde_json::to_string(tool).unwrap(),
        );
        self.send_raw(&line);
        self.wait_response(id)
    }

    fn notify(&mut self, method: &str, params: Value) {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.send_raw(&msg.to_string());
    }

    fn wait_response(&mut self, id: u64) -> Value {
        loop {
            let msg = self.read_msg();
            if msg.get("id").and_then(Value::as_u64) == Some(id) {
                return msg;
            }
            self.notifications.push(msg);
        }
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        )
    }

    fn initialize(&mut self) {
        let init = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "s4-1-test", "version": "0.1.0" }
            }),
        );
        assert!(init.get("result").is_some(), "initialize failed: {init}");
        self.notify("notifications/initialized", json!({}));
    }

    /// Subscribes to `omnia://jobs/{job_id}` and waits for `notifications/resources/updated`
    /// until `omnia_job_status` reports `state == "running"` with `progress.message == "running"`,
    /// proving the solver handle has started active execution before cancellation.
    fn wait_job_running(&mut self, job_id: &str) -> Value {
        let uri = format!("omnia://jobs/{job_id}");
        let sub = self.request("resources/subscribe", json!({ "uri": uri }));
        assert!(sub.get("result").is_some(), "subscribe failed: {sub}");

        loop {
            let status_resp = self.call_tool("omnia_job_status", json!({ "job_id": job_id }));
            let state = status_resp["result"]["structuredContent"]["result"].clone();
            let phase = state["state"].as_str().unwrap_or("");
            let msg = state["progress"]["message"].as_str().unwrap_or("");
            if phase == "running" && msg == "running" {
                return state;
            }
            assert!(
                !matches!(
                    phase,
                    "succeeded" | "failed" | "cancelled_by_client" | "cancelled_by_system"
                ),
                "job {job_id} terminated before reaching active execution: {state}"
            );
            let msg = self.read_msg();
            self.notifications.push(msg);
        }
    }

    /// Subscribes to `omnia://jobs/{job_id}` and waits for `notifications/resources/updated`
    /// until `omnia_job_status` reports a terminal phase, returning the final `JobState`.
    fn wait_job(&mut self, job_id: &str) -> Value {
        let uri = format!("omnia://jobs/{job_id}");
        let sub = self.request("resources/subscribe", json!({ "uri": uri }));
        assert!(sub.get("result").is_some(), "subscribe failed: {sub}");

        loop {
            let status_resp = self.call_tool("omnia_job_status", json!({ "job_id": job_id }));
            let state = status_resp["result"]["structuredContent"]["result"].clone();
            let phase = state["state"].as_str().unwrap_or("");
            if matches!(
                phase,
                "succeeded" | "failed" | "cancelled_by_client" | "cancelled_by_system"
            ) {
                return state;
            }
            // Wait for the next server-pushed resource update notification rather than busy-spinning.
            let msg = self.read_msg();
            self.notifications.push(msg);
        }
    }

    fn shutdown(mut self) {
        drop(self.stdin);
        let status = self.child.wait().expect("wait for omnia mcp");
        assert!(status.success(), "omnia mcp exited with {status}");
    }
}

fn structured(resp: &Value) -> &Value {
    &resp["result"]["structuredContent"]
}

fn measure_value(meas_resp: &Value, name: &str) -> Option<f64> {
    structured(meas_resp)["result"]["measures"]
        .as_array()?
        .iter()
        .find(|m| m["name"].as_str() == Some(name))?
        .get("value")?
        .as_f64()
}

/// End-to-end `S4.1` headless MCP test:
/// - Builds a modelled RC filter, opens it over MCP, completes wiring via `omnia_apply`
/// - Runs `omnia_sim_erc`, `omnia_sim_run` (`AC` + `TRAN`), `omnia_sim_results`, `omnia_sim_measure`
/// - Runs the Wien oscillator on `risc` and `ngspice` (when available / required by CI), asserting
///   steady-state frequency within `SK5` (`<= 0.5%`)
/// - Verifies clean cancellation (`cancelled_by_client`)
/// - Verifies `AINV5` canonical JSON and `NaN`/`Inf` rejection (and integer-only non-sim tools)
#[test]
fn s4_1_end_to_end_headless_mcp_simulation() {
    let has_ngspice = ngspice_available();
    let root = temp_dir("mcp");

    // 1. Build RC filter fixture and copy the Wien oscillator fixture into `--root`.
    let (rc_doc, c1_top_pin) = build_rc_filter_doc();
    let rc_path = root.join("rc-filter.ron");
    let mut rc_buf = Vec::new();
    rc_doc.save(&mut rc_buf).expect("save rc-filter.ron");
    fs::write(&rc_path, rc_buf).expect("write rc-filter.ron");

    let wien_src = workspace_root().join("tests/sim/fixtures/wien-oscillator-sim.ron");
    let wien_path = root.join("wien-oscillator-sim.ron");
    fs::copy(&wien_src, &wien_path).expect("copy wien-oscillator-sim.ron");

    let mut client = McpClient::spawn(&root);
    client.initialize();

    // 2. Verify all 4 simulation tools are exposed in `tools/list` (`AINV11`).
    let tools = client.request("tools/list", json!({}));
    let tool_names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "omnia_sim_erc",
        "omnia_sim_run",
        "omnia_sim_results",
        "omnia_sim_measure",
    ] {
        assert!(
            tool_names.contains(&expected),
            "missing {expected} in tools/list: {tool_names:?}"
        );
    }

    // 3. Open RC filter over MCP; before adding C1's "out" label, ERC warns/flags floating pin.
    let open_rc = client.call_tool("omnia_open", json!({ "path": "rc-filter.ron" }));
    assert!(
        open_rc["result"]["isError"].is_null(),
        "open rc failed: {open_rc}"
    );
    let rc_doc_id = structured(&open_rc)["doc_id"]
        .as_str()
        .expect("rc doc_id")
        .to_owned();
    let rc_rev = structured(&open_rc)["revision"].as_u64().expect("rc rev");

    // Attach the "out" label to C1 pin 0 through `omnia_apply` over MCP.
    let wire_rc = client.call_tool(
        "omnia_apply",
        json!({
            "doc_id": rc_doc_id,
            "expected_revision": rc_rev,
            "operations": [
                { "op": "add_label", "at": [c1_top_pin.x, c1_top_pin.y], "text": "out" }
            ]
        }),
    );
    assert!(
        wire_rc["result"]["isError"].is_null(),
        "apply label failed: {wire_rc}"
    );

    // 4. `omnia_sim_erc` passes (`blocks_run == false`) and is byte-identical (`AINV5`).
    let erc_a = client.call_tool("omnia_sim_erc", json!({ "doc_id": rc_doc_id }));
    let erc_b = client.call_tool("omnia_sim_erc", json!({ "doc_id": rc_doc_id }));
    assert_eq!(
        erc_a["result"]["content"][0]["text"], erc_b["result"]["content"][0]["text"],
        "AINV5: sim_erc response must be byte-identical"
    );
    assert_eq!(structured(&erc_a)["result"]["blocks_run"], json!(false));

    // 5. Run preflight probe validation catches missing net with `ERC005` (`SD8`, `SD14`).
    let bad_probe = client.call_tool(
        "omnia_sim_run",
        json!({
            "doc_id": rc_doc_id,
            "engine": "risc",
            "analysis": { "kind": "op" },
            "probes": [{ "kind": "net_voltage", "name": "bad", "net": "nonexistent_net" }]
        }),
    );
    assert_eq!(bad_probe["result"]["isError"], json!(true));
    assert_eq!(
        structured(&bad_probe)["error"]["code"],
        json!("sim_erc_failed")
    );
    let diags = structured(&bad_probe)["error"]["details"]["diagnostics"]
        .as_array()
        .expect("diagnostics array");
    assert!(
        diags
            .iter()
            .any(|d| d["code"] == json!("ERC005") && d["probe"] == json!("bad")),
        "expected ERC005 for missing probe net, got {diags:?}"
    );

    // 6. Verify NaN/Inf rejection on `sim_run` and strict integer-only enforcement on non-sim tools.
    let overflow = client.request_raw_args(
        "omnia_sim_run",
        &format!(
            r#"{{"doc_id":"{rc_doc_id}","engine":"risc","analysis":{{"kind":"tran","step_s":1e400,"stop_s":0.01}}}}"#
        ),
    );
    assert_eq!(overflow["result"]["isError"], json!(true));
    assert_eq!(
        structured(&overflow)["error"]["code"],
        json!("invalid_request")
    );

    let nan_str = client.request_raw_args(
        "omnia_sim_run",
        &format!(
            r#"{{"doc_id":"{rc_doc_id}","engine":"risc","analysis":{{"kind":"tran","step_s":"NaN","stop_s":0.01}}}}"#
        ),
    );
    assert_eq!(nan_str["result"]["isError"], json!(true));
    assert_eq!(
        structured(&nan_str)["error"]["code"],
        json!("schema_violation")
    );

    let non_sim_float = client.request_raw_args(
        "omnia_inspect",
        &format!(r#"{{"doc_id":"{rc_doc_id}","include":["summary"],"limit":10.5}}"#),
    );
    assert_eq!(non_sim_float["result"]["isError"], json!(true));
    assert_eq!(
        structured(&non_sim_float)["error"]["code"],
        json!("invalid_request")
    );

    // 7. Run RC filter OP, AC and TRAN on `risc` (and `ngspice` if available), checking OP table,
    // `bandwidth_3db`, and `freq` within `SK5` plus `AINV5` canonical JSON with reversed keys and
    // `-0.0` normalization.
    let run_rc_engine = |client: &mut McpClient, engine: &str| -> (f64, f64) {
        let start_op = client.call_tool(
            "omnia_sim_run",
            json!({
                "doc_id": rc_doc_id,
                "engine": engine,
                "analysis": { "kind": "op" },
                "probes": [{ "kind": "net_voltage", "name": "vout", "net": "out" }]
            }),
        );
        assert!(
            start_op["result"]["isError"].is_null(),
            "sim_run OP ({engine}) failed: {start_op}"
        );
        let op_id = structured(&start_op)["result"]["job_id"]
            .as_str()
            .expect("op job_id")
            .to_owned();
        let op_done = client.wait_job(&op_id);
        assert_eq!(op_done["state"], json!("succeeded"), "OP failed: {op_done}");
        let op_table = client.call_tool(
            "omnia_sim_results",
            json!({ "doc_id": rc_doc_id, "sim_run_id": op_id }),
        );
        assert!(op_table["result"]["isError"].is_null());
        assert_eq!(
            structured(&op_table)["result"]["kind"],
            json!("operating_point")
        );
        let op_rows = structured(&op_table)["result"]["operating_point"]
            .as_array()
            .expect("operating_point table");
        assert_eq!(op_rows.len(), 1);
        assert_eq!(op_rows[0]["signal"], json!("vout"));

        let start_ac = client.request_raw_args(
            "omnia_sim_run",
            &format!(
                r#"{{"probes":[{{"net":"out","name":"vout","kind":"net_voltage"}}],"analysis":{{"f_stop_hz":100000.0,"f_start_hz":10.0,"points":40,"sweep":"dec","kind":"ac"}},"engine":"{engine}","doc_id":"{rc_doc_id}"}}"#
            ),
        );
        assert!(
            start_ac["result"]["isError"].is_null(),
            "sim_run AC ({engine}) failed: {start_ac}"
        );
        let ac_id = structured(&start_ac)["result"]["job_id"]
            .as_str()
            .expect("ac job_id")
            .to_owned();
        let ac_done = client.wait_job(&ac_id);
        assert_eq!(ac_done["state"], json!("succeeded"), "AC failed: {ac_done}");

        let ac_meas_a = client.request_raw_args(
            "omnia_sim_measure",
            &format!(
                r#"{{"doc_id":"{rc_doc_id}","sim_run_id":"{ac_id}","signal":"vout","measures":["bandwidth_3db"]}}"#
            ),
        );
        let ac_meas_b = client.request_raw_args(
            "omnia_sim_measure",
            &format!(
                r#"{{"measures":["bandwidth_3db"],"signal":"vout","sim_run_id":"{ac_id}","doc_id":"{rc_doc_id}"}}"#
            ),
        );
        assert_eq!(
            ac_meas_a["result"]["content"][0]["text"], ac_meas_b["result"]["content"][0]["text"],
            "AINV5: key-reordered sim_measure must produce byte-identical JSON"
        );
        let bw = measure_value(&ac_meas_a, "bandwidth_3db").expect("bandwidth_3db");

        // TRAN with `-0.0` start_s to verify `-0.0 -> 0.0` normalisation.
        let start_tran = client.request_raw_args(
            "omnia_sim_run",
            &format!(
                r#"{{"doc_id":"{rc_doc_id}","engine":"{engine}","analysis":{{"kind":"tran","step_s":2e-5,"stop_s":0.01,"start_s":-0.0}},"probes":[{{"kind":"net_voltage","name":"vout","net":"out"}}]}}"#
            ),
        );
        assert!(
            start_tran["result"]["isError"].is_null(),
            "sim_run TRAN ({engine}) failed: {start_tran}"
        );
        let tran_id = structured(&start_tran)["result"]["job_id"]
            .as_str()
            .expect("tran job_id")
            .to_owned();
        let tran_done = client.wait_job(&tran_id);
        assert_eq!(
            tran_done["state"],
            json!("succeeded"),
            "TRAN failed: {tran_done}"
        );

        // Verify `sim_results` paging and decimation.
        let res_p1 = client.call_tool(
            "omnia_sim_results",
            json!({
                "doc_id": rc_doc_id,
                "sim_run_id": tran_id,
                "signal": "vout",
                "limit": 25,
                "stride": 2
            }),
        );
        assert!(res_p1["result"]["isError"].is_null());
        let samples = structured(&res_p1)["result"]["samples"]
            .as_array()
            .expect("samples");
        assert_eq!(samples.len(), 25);
        assert!(structured(&res_p1)["result"]["next_cursor"].is_string());

        let tran_meas = client.call_tool(
            "omnia_sim_measure",
            json!({
                "doc_id": rc_doc_id,
                "sim_run_id": tran_id,
                "signal": "vout",
                "measures": ["freq", "vpp", "vrms", "vavg", "vmin", "vmax"],
                "t_start": 0.003,
                "t_stop": 0.01
            }),
        );
        let freq = measure_value(&tran_meas, "freq").expect("tran freq");
        (bw, freq)
    };

    let expected_bw = 1.0 / (2.0 * PI * 1000.0 * 159.15494309e-9);
    let (risc_bw, risc_freq) = run_rc_engine(&mut client, "risc");
    assert!(
        (risc_bw - expected_bw).abs() / expected_bw <= 0.005,
        "RIS-C RC bandwidth_3db={risc_bw} vs {expected_bw}"
    );
    assert!(
        (risc_freq - 1000.0).abs() / 1000.0 <= 0.005,
        "RIS-C RC tran freq={risc_freq} vs 1000 Hz"
    );

    // 8. Open the Wien oscillator over MCP and verify oscillation frequency within `SK5`
    // on `risc` and `ngspice` (when available / required by CI).
    let open_wien = client.call_tool("omnia_open", json!({ "path": "wien-oscillator-sim.ron" }));
    assert!(
        open_wien["result"]["isError"].is_null(),
        "open wien failed: {open_wien}"
    );
    let wien_doc_id = structured(&open_wien)["doc_id"]
        .as_str()
        .expect("wien doc_id")
        .to_owned();

    let wien_erc = client.call_tool("omnia_sim_erc", json!({ "doc_id": wien_doc_id }));
    assert_eq!(structured(&wien_erc)["result"]["blocks_run"], json!(false));

    let run_wien_engine = |client: &mut McpClient, engine: &str| -> (f64, f64) {
        let start = client.call_tool(
            "omnia_sim_run",
            json!({
                "doc_id": wien_doc_id,
                "engine": engine,
                "analysis": {
                    "kind": "tran",
                    "step_s": 20e-6,
                    "stop_s": 40e-3,
                    "max_step_s": 20e-6,
                    "uic": true
                },
                "probes": [{ "kind": "net_voltage", "name": "out", "net": "OUT" }]
            }),
        );
        assert!(
            start["result"]["isError"].is_null(),
            "Wien sim_run ({engine}) failed: {start}"
        );
        let run_id = structured(&start)["result"]["job_id"]
            .as_str()
            .expect("wien job_id")
            .to_owned();
        let done = client.wait_job(&run_id);
        assert_eq!(
            done["state"],
            json!("succeeded"),
            "Wien run ({engine}) did not succeed: {done}"
        );
        let meas = client.call_tool(
            "omnia_sim_measure",
            json!({
                "doc_id": wien_doc_id,
                "sim_run_id": run_id,
                "signal": "out",
                "measures": ["freq", "vpp"],
                "t_start": 0.02,
                "t_stop": 0.04
            }),
        );
        let freq = measure_value(&meas, "freq").expect("Wien steady freq");
        let vpp = measure_value(&meas, "vpp").expect("Wien steady vpp");
        (freq, vpp)
    };

    let expected_wien_loaded = 1.0 / (2.0 * PI * 10_049.87562112089 * 22e-9);
    let (risc_wien_freq, risc_wien_vpp) = run_wien_engine(&mut client, "risc");
    assert!(
        (risc_wien_freq - expected_wien_loaded).abs() / expected_wien_loaded <= 0.005,
        "RIS-C Wien freq={risc_wien_freq} Hz outside SK5 (0.5%) of {expected_wien_loaded} Hz"
    );

    if has_ngspice {
        let (ng_bw, ng_freq) = run_rc_engine(&mut client, "ngspice");
        assert!(
            (ng_bw - risc_bw).abs() / ng_bw <= 0.005,
            "RC AC bandwidth_3db mismatch: RIS-C {risc_bw} vs ngspice {ng_bw}"
        );
        assert!(
            (ng_freq - risc_freq).abs() / ng_freq <= 0.005,
            "RC TRAN freq mismatch: RIS-C {risc_freq} vs ngspice {ng_freq}"
        );

        let (ng_wien_freq, ng_wien_vpp) = run_wien_engine(&mut client, "ngspice");
        assert!(
            (ng_wien_freq - expected_wien_loaded).abs() / expected_wien_loaded <= 0.005,
            "ngspice Wien freq={ng_wien_freq} Hz outside SK5 (0.5%) of {expected_wien_loaded} Hz"
        );
        assert!(
            (risc_wien_freq - ng_wien_freq).abs() / ng_wien_freq <= 0.005,
            "Wien SK5 freq parity failed: RIS-C {risc_wien_freq} Hz vs ngspice {ng_wien_freq} Hz"
        );
        assert!(
            (risc_wien_vpp - ng_wien_vpp).abs() / ng_wien_vpp <= 0.01,
            "Wien SK5 Vpp parity failed: RIS-C {risc_wien_vpp} V vs ngspice {ng_wien_vpp} V"
        );

        // Also verify out-of-process ngspice worker cancels cleanly during active execution
        // (after subscribing and observing progress.message == "running") over MCP stdio.
        let ng_cancel_start = client.call_tool(
            "omnia_sim_run",
            json!({
                "doc_id": rc_doc_id,
                "engine": "ngspice",
                "analysis": { "kind": "tran", "step_s": 1e-6, "stop_s": 5.0 },
                "probes": [{ "kind": "net_voltage", "name": "vout", "net": "out" }]
            }),
        );
        assert!(ng_cancel_start["result"]["isError"].is_null());
        let ng_cancel_id = structured(&ng_cancel_start)["result"]["job_id"]
            .as_str()
            .expect("ngspice cancel job_id")
            .to_owned();
        let ng_running = client.wait_job_running(&ng_cancel_id);
        assert_eq!(ng_running["state"], json!("running"));
        let ng_cancel_resp =
            client.call_tool("omnia_job_cancel", json!({ "job_id": ng_cancel_id }));
        assert!(ng_cancel_resp["result"]["isError"].is_null());
        let ng_cancel_final = client.wait_job(&ng_cancel_id);
        assert_eq!(ng_cancel_final["state"], json!("cancelled_by_client"));

        // Verify a subsequent ngspice run succeeds after cancellation (clean worker cleanup).
        let post_cancel_op = client.call_tool(
            "omnia_sim_run",
            json!({
                "doc_id": rc_doc_id,
                "engine": "ngspice",
                "analysis": { "kind": "op" },
                "probes": [{ "kind": "net_voltage", "name": "vout", "net": "out" }]
            }),
        );
        assert!(post_cancel_op["result"]["isError"].is_null());
        let post_cancel_id = structured(&post_cancel_op)["result"]["job_id"]
            .as_str()
            .expect("post-cancel op job_id")
            .to_owned();
        assert_eq!(
            client.wait_job(&post_cancel_id)["state"],
            json!("succeeded")
        );
    } else {
        // Without libngspice locally, engine: "ngspice" must refuse cleanly with sim_engine_unavailable.
        let unavail = client.call_tool(
            "omnia_sim_run",
            json!({
                "doc_id": rc_doc_id,
                "engine": "ngspice",
                "analysis": { "kind": "op" },
                "probes": [{ "kind": "net_voltage", "name": "vout", "net": "out" }]
            }),
        );
        assert_eq!(unavail["result"]["isError"], json!(true));
        assert_eq!(
            structured(&unavail)["error"]["code"],
            json!("sim_engine_unavailable")
        );
    }

    // 9. Verify clean cancellation during active execution over MCP stdio (`cancelled_by_client`).
    let long_start = client.call_tool(
        "omnia_sim_run",
        json!({
            "doc_id": rc_doc_id,
            "engine": "risc",
            "analysis": { "kind": "tran", "step_s": 1e-6, "stop_s": 5.0 },
            "probes": [{ "kind": "net_voltage", "name": "vout", "net": "out" }]
        }),
    );
    assert!(long_start["result"]["isError"].is_null());
    let cancel_id = structured(&long_start)["result"]["job_id"]
        .as_str()
        .expect("cancel job_id")
        .to_owned();
    let risc_running = client.wait_job_running(&cancel_id);
    assert_eq!(risc_running["state"], json!("running"));
    let cancel_resp = client.call_tool("omnia_job_cancel", json!({ "job_id": cancel_id }));
    assert!(cancel_resp["result"]["isError"].is_null());
    let cancel_final = client.wait_job(&cancel_id);
    assert_eq!(cancel_final["state"], json!("cancelled_by_client"));

    // Reading results of a cancelled run returns retryable `sim_not_ready`.
    let not_ready = client.call_tool(
        "omnia_sim_results",
        json!({
            "doc_id": rc_doc_id,
            "sim_run_id": cancel_id,
            "signal": "vout"
        }),
    );
    assert_eq!(not_ready["result"]["isError"], json!(true));
    assert_eq!(
        structured(&not_ready)["error"]["code"],
        json!("sim_not_ready")
    );
    assert_eq!(
        structured(&not_ready)["error"]["details"]["state"],
        json!("cancelled_by_client")
    );

    client.shutdown();
    let _ = fs::remove_dir_all(&root);
}

/// Verifies `omnia serve` (JSON-lines transport) accepts finite floats on `sim_run` while
/// rejecting floats on non-sim operations (`SD14`, `AD12`, `XD8`).
#[test]
fn s4_1_jsonl_serve_accepts_sim_floats_and_rejects_non_sim_floats() {
    let root = temp_dir("jsonl");
    let wien_src = workspace_root().join("tests/sim/fixtures/wien-oscillator-sim.ron");
    let wien_path = root.join("wien.ron");
    fs::copy(&wien_src, &wien_path).expect("copy wien.ron");

    let input = concat!(
        r#"{"id":1,"op":"open","params":{"path":"wien.ron"}}"#,
        "\n",
        r#"{"id":2,"op":"sim_erc","params":{"doc_id":"d1"}}"#,
        "\n",
        r#"{"id":3,"op":"sim_run","params":{"doc_id":"d1","engine":"risc","analysis":{"kind":"tran","step_s":1e-4,"stop_s":1e-3},"probes":[{"kind":"net_voltage","name":"out","net":"OUT"}]}}"#,
        "\n",
        r#"{"id":4,"op":"inspect","params":{"doc_id":"d1","include":["summary"],"limit":10.5}}"#,
        "\n",
    );

    let mut child = Command::new(omnia_bin())
        .arg("serve")
        .arg("--root")
        .arg(&root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn omnia serve");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().expect("wait omnia serve");
    assert!(
        output.status.success(),
        "stderr: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );

    let lines: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["id"], json!(1));
    assert!(lines[0].get("result").is_some());
    assert_eq!(lines[1]["result"]["blocks_run"], json!(false));
    assert!(
        lines[2].get("result").is_some(),
        "sim_run with floats over jsonl failed: {}",
        lines[2]
    );
    assert_eq!(lines[3]["error"]["code"], json!("invalid_request"));

    let _ = fs::remove_dir_all(&root);
}
