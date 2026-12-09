//! Curated v1 example circuits shipped in release archives (`examples/circuits/`,
//! `docs/release-plan.md`, ROADMAP.md stage 5).
//!
//! Every pull request checks that each shipped example:
//! - stays byte-identical to the fixture it is curated from (`STC-lin-01`, `STC-wien-01` live
//!   fixture) or to the public `Catalog::builtin()` builder below (RC low-pass), so an example
//!   cannot drift from the circuits the simulation gates validated;
//! - opens through `omnia serve` (the loader refuses broken part-definition or symbol
//!   references) with zero ERC diagnostics (`SD8`);
//! - simulates on `RIS-C`, and on `ngspice` when it is available (required under `CI` or
//!   `OMNIA_NGSPICE_REQUIRED`, as in `sim_mcp.rs`), to the same closed-form or reference values
//!   and tolerances the existing tests use for these circuits.
//!
//! `scripts/release_smoke.py` repeats the simulation checks against the packaged binaries in a
//! release archive; keep its `EXAMPLES` table in step with `EXAMPLES` here.

use std::{
    f64::consts::PI,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use omnia_doc::{Command as DocCommand, Doc, ItemId, Label, Orient, PIN_LATTICE_NM, Pt, Wire};
use omnia_parts::Catalog;
use omnia_sim_ngspice::NgspiceEngine;
use serde_json::{Value, json};

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crates/omnia-cli sits two levels below workspace root")
}

fn examples_dir() -> PathBuf {
    workspace_root().join("examples/circuits")
}

fn lf(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec())
        .expect("UTF-8 example")
        .replace("\r\n", "\n")
}

fn read_lf(path: &Path) -> String {
    lf(&fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())))
}

fn pt_nm(x: i32, y: i32) -> Pt {
    Pt::new(x, y).expect("valid pt")
}

/// RC low-pass example: `V1` AC source (1 V AC), `R1 = 1k`, `C1 = 159.15494309n`, so
/// `f_-3dB = 1 kHz` exactly as the `S4.1` RC filter in `sim_mcp.rs`, drawn with wires and the
/// `IN` / `OUT` net labels a user probes.
fn build_rc_lowpass() -> Doc {
    let catalog = Catalog::builtin();
    let mut doc = Doc::new();
    let mut place = |cmd: DocCommand| match doc.apply(cmd).expect("valid placement").added[..] {
        [ItemId::Part(id)] => id,
        ref other => panic!("expected one part, got {other:?}"),
    };
    let v1 = place(
        catalog
            .place_command(
                "omnia:vsource-ac",
                pt_nm(-25_400_000, 0),
                Orient::IDENTITY,
                "V1".into(),
            )
            .expect("place V1"),
    );
    let r1 = place(
        catalog
            .place_command_with_value(
                "omnia:resistor",
                pt_nm(-5_080_000, 0),
                Orient::IDENTITY,
                "R1".into(),
                Some("1k"),
            )
            .expect("place R1"),
    );
    let c1 = place(
        catalog
            .place_command_with_value(
                "omnia:capacitor",
                pt_nm(15_240_000, 0),
                Orient::IDENTITY,
                "C1".into(),
                Some("159.15494309n"),
            )
            .expect("place C1"),
    );
    let gnd_out = place(
        catalog
            .place_command(
                "omnia:ground",
                pt_nm(25_400_000, 7_620_000),
                Orient::IDENTITY,
                "".into(),
            )
            .expect("place output ground"),
    );
    let gnd_in = place(
        catalog
            .place_command(
                "omnia:ground",
                pt_nm(-35_560_000, 7_620_000),
                Orient::IDENTITY,
                "".into(),
            )
            .expect("place input ground"),
    );

    let pins = |id| doc.pins(id).expect("part pins").to_vec();
    let (v1p, r1p, c1p) = (pins(v1), pins(r1), pins(c1));
    let (go, gi) = (pins(gnd_out)[0], pins(gnd_in)[0]);
    // Each source pin pair is ordered as the part definition lists it; join V1's terminal on
    // the R1 side to R1, and the other to the input ground.
    let near = |a: Pt, b: [Pt; 2]| {
        let d = |p: Pt| {
            (i64::from(p.x) - i64::from(a.x)).abs() + (i64::from(p.y) - i64::from(a.y)).abs()
        };
        if d(b[0]) <= d(b[1]) {
            (b[0], b[1])
        } else {
            (b[1], b[0])
        }
    };
    let (v1_out, v1_ret) = near(r1p[0], [v1p[0], v1p[1]]);
    let (c1_top, c1_ret) = near(r1p[1], [c1p[0], c1p[1]]);
    let corner = |a: Pt, b: Pt| Pt::new(a.x, b.y).expect("valid corner");
    let mut wires = vec![
        Wire {
            a: v1_out,
            b: r1p[0],
        },
        Wire {
            a: r1p[1],
            b: c1_top,
        },
        Wire {
            a: v1_ret,
            b: corner(v1_ret, gi),
        },
        Wire {
            a: c1_ret,
            b: corner(c1_ret, go),
        },
    ];
    for (from, ground) in [(v1_ret, gi), (c1_ret, go)] {
        let c = corner(from, ground);
        if c != ground {
            wires.push(Wire { a: c, b: ground });
        }
    }
    wires.retain(|w| w.a != w.b);
    doc.apply(DocCommand::AddWires(wires)).expect("add wires");
    let mid = |a: Pt, b: Pt| Pt::new((a.x + b.x) / 2, a.y).expect("valid midpoint");
    for (at, text) in [(mid(v1_out, r1p[0]), "IN"), (mid(r1p[1], c1_top), "OUT")] {
        let at = Pt::new(
            at.x / PIN_LATTICE_NM * PIN_LATTICE_NM,
            at.y / PIN_LATTICE_NM * PIN_LATTICE_NM,
        )
        .expect("valid label point");
        doc.apply(DocCommand::AddLabel(Label {
            at,
            text: text.into(),
        }))
        .expect("add label");
    }
    doc
}

/// Extracts the canonical `STC-lin-01` RON (`STC_LIN_01_RON`) from the S4.3 self-test source.
fn stc_lin_01_ron() -> String {
    let src = read_lf(&workspace_root().join("crates/omnia-app/src/sim/selftest.rs"));
    let start_tag = "const STC_LIN_01_RON: &str = r#\"";
    let start = src.find(start_tag).expect("STC_LIN_01_RON in selftest.rs") + start_tag.len();
    let len = src[start..].find("\"#;").expect("end of STC_LIN_01_RON");
    src[start..start + len].to_owned()
}

#[test]
fn release_examples_match_their_validated_sources() {
    let dir = examples_dir();
    let built = lf(&build_rc_lowpass()
        .save_to_bytes()
        .expect("save RC low-pass"));
    let committed = read_lf(&dir.join("rc-lowpass.omnia"));
    if built != committed {
        let out = std::env::temp_dir().join(format!("rc-lowpass-{}.omnia", std::process::id()));
        fs::write(&out, &built).expect("write built example");
        panic!(
            "examples/circuits/rc-lowpass.omnia differs from the Catalog builder; the built file \
             is at {} (copy it over the example if the builder change is intended)",
            out.display()
        );
    }
    assert_eq!(
        read_lf(&dir.join("resistor-bridge.omnia")),
        stc_lin_01_ron(),
        "resistor-bridge.omnia must equal STC-lin-01 (crates/omnia-app/src/sim/selftest.rs)"
    );
    assert_eq!(
        read_lf(&dir.join("wien-bridge-oscillator.omnia")),
        read_lf(&workspace_root().join("tests/golden/sim/wien-oscillator-live.ron")),
        "wien-bridge-oscillator.omnia must equal tests/golden/sim/wien-oscillator-live.ron"
    );
}

/// One example's documented run and expected value (closed form or the existing test's target).
struct Example {
    file: &'static str,
    analysis: Value,
    probe: (&'static str, &'static str),
    /// `None` reads the operating-point table; `Some((measure, extra params))` runs `sim_measure`.
    measure: Option<(&'static str, Value)>,
    expected: f64,
    /// Relative tolerance for measures; operating points use `SK4` instead.
    tol: f64,
}

fn examples() -> Vec<Example> {
    vec![
        // STC-lin-01: vdiv = 10 V * 2k / 3k within `SK4`, as the S4.3 self-test checks it.
        Example {
            file: "resistor-bridge.omnia",
            analysis: json!({ "kind": "op" }),
            probe: ("vdiv", "vdiv"),
            measure: None,
            expected: 10.0 * 2.0 / 3.0,
            tol: 0.0,
        },
        // S4.1 RC filter: 0.5% on bandwidth_3db at 40 points per decade (sim_mcp.rs).
        Example {
            file: "rc-lowpass.omnia",
            analysis: json!({
                "kind": "ac", "sweep": "dec", "points": 40,
                "f_start_hz": 10.0, "f_stop_hz": 100000.0
            }),
            probe: ("vout", "OUT"),
            measure: Some(("bandwidth_3db", json!({}))),
            expected: 1.0 / (2.0 * PI * 1000.0 * 159.154_943_09e-9),
            tol: 0.005,
        },
        // STC-wien-01: steady-state frequency within 0.5% of the loaded target (wien.rs).
        Example {
            file: "wien-bridge-oscillator.omnia",
            analysis: json!({
                "kind": "tran", "step_s": 20e-6, "stop_s": 40e-3, "start_s": 0.0,
                "max_step_s": 20e-6, "uic": true
            }),
            probe: ("out", "OUT"),
            measure: Some(("freq", json!({ "t_start": 20e-3 }))),
            expected: 1.0 / (2.0 * PI * 10_049.875_621_120_89 * 22e-9),
            tol: 0.005,
        },
    ]
}

/// `SK4` linear tolerance (`sim-plan.md`; `sk4_within_tolerance` in
/// `crates/omnia-app/src/sim/selftest.rs`): `|a - b| <= 1e-7 * max(|a|, |b|) + 1e-12`.
/// Non-finite values never pass, as in the self-test.
fn sk4_within_tolerance(actual: f64, expected: f64) -> bool {
    actual.is_finite()
        && expected.is_finite()
        && (actual - expected).abs() <= 1e-7 * actual.abs().max(expected.abs()) + 1e-12
}

struct Serve {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Serve {
    fn spawn(root: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_omnia"))
            .arg("serve")
            .arg("--root")
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("spawn omnia serve");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        Self {
            child,
            stdin,
            stdout,
            next_id: 0,
        }
    }

    fn ok(&mut self, op: &str, params: Value) -> Value {
        self.next_id += 1;
        let line = json!({ "id": self.next_id, "op": op, "params": params });
        writeln!(self.stdin, "{line}").expect("write request");
        self.stdin.flush().expect("flush request");
        let mut reply = String::new();
        assert!(
            self.stdout.read_line(&mut reply).expect("read reply") > 0,
            "EOF on {op}"
        );
        let reply: Value = serde_json::from_str(&reply).expect("JSON reply");
        assert_eq!(reply["id"], json!(self.next_id));
        assert!(reply.get("error").is_none(), "{op} failed: {reply}");
        reply
    }

    fn wait_job(&mut self, job_id: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            let state = self.ok("job_status", json!({ "job_id": job_id }))["result"].clone();
            if matches!(
                state["state"].as_str(),
                Some("succeeded" | "failed" | "cancelled_by_client" | "cancelled_by_system")
            ) {
                return state;
            }
            assert!(Instant::now() < deadline, "job {job_id} timed out: {state}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ngspice_available() -> bool {
    let available = NgspiceEngine::new().resolve_paths().is_ok();
    let required =
        std::env::var_os("CI").is_some() || std::env::var_os("OMNIA_NGSPICE_REQUIRED").is_some();
    assert!(
        available || !required,
        "CI or OMNIA_NGSPICE_REQUIRED is set but omnia-ngspice-worker/libngspice were not found"
    );
    available
}

fn run(serve: &mut Serve, doc_id: &str, ex: &Example, engine: &str) -> f64 {
    let (name, net) = ex.probe;
    let start = serve.ok(
        "sim_run",
        json!({
            "doc_id": doc_id,
            "engine": engine,
            "analysis": ex.analysis,
            "probes": [{ "kind": "net_voltage", "name": name, "net": net }],
        }),
    );
    let job_id = start["result"]["job_id"]
        .as_str()
        .expect("job_id")
        .to_owned();
    let done = serve.wait_job(&job_id);
    assert_eq!(
        done["state"],
        json!("succeeded"),
        "{} [{engine}]: {done}",
        ex.file
    );
    match &ex.measure {
        None => {
            let table = serve.ok(
                "sim_results",
                json!({ "doc_id": doc_id, "sim_run_id": job_id }),
            );
            let rows = table["result"]["operating_point"]
                .as_array()
                .expect("operating_point table");
            let row = rows
                .iter()
                .find(|r| r["signal"] == json!(name))
                .unwrap_or_else(|| panic!("{} [{engine}]: no {name} row", ex.file));
            let value = row["value"].as_f64().expect("numeric value");
            assert!(
                sk4_within_tolerance(value, ex.expected),
                "{} [{engine}]: {name} = {value} V, expected {} V within SK4",
                ex.file,
                ex.expected
            );
            value
        }
        Some((measure, extra)) => {
            let mut params = json!({
                "doc_id": doc_id,
                "sim_run_id": job_id,
                "signal": name,
                "measures": [measure],
            });
            for (k, v) in extra.as_object().expect("extra params object") {
                params[k] = v.clone();
            }
            let measured = serve.ok("sim_measure", params);
            let value = measured["result"]["measures"]
                .as_array()
                .and_then(|ms| ms.iter().find(|m| m["name"] == json!(measure)))
                .and_then(|m| m["value"].as_f64())
                .unwrap_or_else(|| panic!("{} [{engine}]: no {measure}: {measured}", ex.file));
            let err = (value - ex.expected).abs() / ex.expected;
            assert!(
                err <= ex.tol,
                "{} [{engine}]: {measure} = {value}, expected {} within {}%",
                ex.file,
                ex.expected,
                ex.tol * 100.0
            );
            value
        }
    }
}

#[test]
fn release_examples_open_pass_erc_and_simulate() {
    let n = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    let root =
        std::env::temp_dir().join(format!("omnia-release-examples-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create temp root");

    let mut shipped: Vec<String> = fs::read_dir(examples_dir())
        .expect("read examples/circuits")
        .map(|e| {
            e.expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .filter(|name| name.ends_with(".omnia"))
        .collect();
    shipped.sort();
    let examples = examples();
    let mut validated: Vec<String> = examples.iter().map(|e| e.file.to_owned()).collect();
    validated.sort();
    assert_eq!(
        shipped, validated,
        "every shipped example needs a check here and in scripts/release_smoke.py"
    );
    for file in &shipped {
        fs::copy(examples_dir().join(file), root.join(file)).expect("copy example");
    }

    let mut engines = vec!["risc"];
    if ngspice_available() {
        engines.push("ngspice");
    }
    let mut serve = Serve::spawn(&root);
    for ex in &examples {
        let opened = serve.ok("open", json!({ "path": ex.file }));
        let doc_id = opened["doc_id"].as_str().expect("doc_id").to_owned();
        let summary = serve.ok(
            "inspect",
            json!({ "doc_id": doc_id, "include": ["summary"] }),
        );
        assert!(
            summary["result"]["summary"]["parts"].as_u64().unwrap_or(0) > 0,
            "{}: empty document",
            ex.file
        );
        let erc = serve.ok("sim_erc", json!({ "doc_id": doc_id }));
        assert_eq!(
            erc["result"]["diagnostics"],
            json!([]),
            "{}: {erc}",
            ex.file
        );
        assert_eq!(erc["result"]["blocks_run"], json!(false));
        let values: Vec<f64> = engines
            .iter()
            .map(|engine| run(&mut serve, &doc_id, ex, engine))
            .collect();
        if let [risc, ngspice] = values[..]
            && ex.measure.is_some()
        {
            let parity = (risc - ngspice).abs() / ngspice.abs();
            assert!(
                parity <= 0.005,
                "{}: RIS-C/ngspice parity {:.3}% > 0.5%",
                ex.file,
                parity * 100.0
            );
        }
    }
    drop(serve);
    let _ = fs::remove_dir_all(&root);
}
