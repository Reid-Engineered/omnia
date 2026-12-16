//! `omnia_context` over MCP stdio (`C2.3`, `CD10`, `CQ3`, `CB11`, `CINV11`, `CTC-mcp-01`).
//!
//! Spawns the real `omnia mcp` server, so each run is a fresh process and document lineages
//! (which seed cursor bytes) start from the same counter. The exact transcripts therefore live
//! beside this file in `context-transcripts/`, not in `transcripts/`, whose fixtures run
//! in-process beside other tests and so cannot hold cursors.
//!
//! Every test runs the three pinned protocol revisions (`AK1`): `2025-06-18` and `2025-11-25`
//! (handshake era) and `2026-07-28` (stateless era).

use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    thread,
};

use omnia_agent::{OpName, Response};
use serde_json::{Value, json};

/// `CB11`: bytes per channel by default.
const DEFAULT_CHANNEL_BYTES: usize = 12_288;
/// `CB11`: the hard ceiling per channel.
const MAX_CHANNEL_BYTES: usize = 32_768;
const RESISTOR: &str = "Resistor-IEEE-Standard";

#[derive(Clone, Copy, Debug)]
enum Era {
    Handshake(&'static str),
    Stateless,
}

const ERAS: [Era; 3] = [
    Era::Handshake("2025-06-18"),
    Era::Handshake("2025-11-25"),
    Era::Stateless,
];

/// The tool order of `tools/list`, fixed by the catalog (`CD9`, `AINV11`).
const TOOL_ORDER: [&str; 26] = [
    "omnia_capabilities",
    "omnia_new",
    "omnia_open",
    "omnia_close",
    "omnia_inspect",
    "omnia_query",
    "omnia_nets",
    "omnia_validate",
    "omnia_preview",
    "omnia_apply",
    "omnia_apply_job",
    "omnia_undo",
    "omnia_redo",
    "omnia_save",
    "omnia_request_status",
    "omnia_route",
    "omnia_snap",
    "omnia_hit",
    "omnia_render_svg",
    "omnia_job_status",
    "omnia_job_cancel",
    "omnia_sim_erc",
    "omnia_sim_run",
    "omnia_sim_results",
    "omnia_sim_measure",
    "omnia_context",
];

fn transcripts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/context-transcripts")
}

/// Runs `omnia mcp` over `input` and returns stdout, asserting a clean exit and empty stderr.
fn run_mcp(input: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_omnia"))
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn omnia mcp");
    let mut stdin = child.stdin.take().expect("stdin");
    let bytes = input.as_bytes().to_vec();
    // Feed stdin from a thread so a full stdout pipe cannot deadlock a large request.
    let feeder = thread::spawn(move || {
        stdin.write_all(&bytes).expect("write stdin");
    });
    let mut stdout = String::new();
    child
        .stdout
        .take()
        .expect("stdout")
        .read_to_string(&mut stdout)
        .expect("read stdout");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("stderr")
        .read_to_string(&mut stderr)
        .expect("read stderr");
    feeder.join().expect("feeder");
    let status = child.wait().expect("wait");
    assert!(status.success(), "omnia mcp failed: {stderr}");
    assert!(stderr.is_empty(), "stderr must stay empty: {stderr}");
    stdout
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}
    })
}

/// One scripted session: every message the client sends, in order.
struct Script {
    era: Era,
    next_id: u64,
    lines: Vec<Value>,
}

impl Script {
    fn new(era: Era) -> Self {
        let mut lines = Vec::new();
        if let Era::Handshake(version) = era {
            lines.push(json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {
                    "protocolVersion": version, "capabilities": {},
                    "clientInfo": {"name": "omnia-context-test", "version": "1.0.0"}
                }
            }));
            lines.push(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        }
        Self {
            era,
            next_id: 1,
            lines,
        }
    }

    /// Queues a request and returns its id.
    fn request(&mut self, method: &str, mut params: Value) -> u64 {
        self.next_id += 1;
        if matches!(self.era, Era::Stateless) {
            params
                .as_object_mut()
                .expect("params object")
                .insert("_meta".into(), meta());
        }
        self.lines.push(json!({
            "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params
        }));
        self.next_id
    }

    fn call(&mut self, tool: &str, arguments: Value) -> u64 {
        self.request("tools/call", json!({"name": tool, "arguments": arguments}))
    }

    fn input(&self) -> String {
        self.lines.iter().map(|l| format!("{l}\n")).collect()
    }

    /// Runs the script and returns the responses (those carrying an `id`) by id.
    fn run(&self) -> Replies {
        let stdout = run_mcp(&self.input());
        let mut replies = Vec::new();
        let mut notifications = Vec::new();
        for line in stdout.lines() {
            let v: Value = serde_json::from_str(line).expect("stdout line is JSON");
            if v.get("id").is_some() {
                replies.push(v);
            } else {
                notifications.push(v);
            }
        }
        Replies {
            replies,
            notifications,
        }
    }
}

struct Replies {
    replies: Vec<Value>,
    notifications: Vec<Value>,
}

impl Replies {
    fn get(&self, id: u64) -> &Value {
        self.replies
            .iter()
            .find(|r| r["id"] == json!(id))
            .unwrap_or_else(|| panic!("no reply for id {id}"))
    }

    fn result(&self, id: u64) -> &Value {
        let r = self.get(id);
        assert!(r.get("error").is_none(), "protocol error for {id}: {r}");
        &r["result"]
    }
}

fn place(at: i64, designator: &str, value: &str) -> Value {
    place_at(at, 0, designator, value)
}

fn place_at(x: i64, y: i64, designator: &str, value: &str) -> Value {
    json!({
        "op": "place_part", "symbol": RESISTOR, "at": [x, y], "orient": "identity",
        "designator": designator, "value": value
    })
}

/// `CD10`: a successful `lines` response puts the compact lines in both channels; everything
/// else keeps the serialized JSON text. Returns the structured envelope.
fn check_channels(result: &Value, expect_lines: bool) -> Value {
    let structured = result["structuredContent"].clone();
    let text = result["content"][0]["text"].as_str().expect("text block");
    assert_eq!(result["content"].as_array().map(Vec::len), Some(1));
    assert_eq!(result["content"][0]["type"], json!("text"));
    let is_error = result.get("isError") == Some(&json!(true));
    if is_error {
        assert!(structured.get("error").is_some(), "{structured}");
        let parsed: Value = serde_json::from_str(text).expect("error text is JSON");
        assert_eq!(parsed, structured, "errors keep the JSON text copy (CD10)");
    } else if expect_lines {
        let mut joined = Vec::new();
        for view in structured["result"]["views"].as_array().expect("views") {
            assert!(view.get("rows").is_none(), "lines format has no rows");
            for line in view["lines"].as_array().expect("lines") {
                let line = line.as_str().expect("line text");
                assert!(
                    !line.contains('\n'),
                    "a line holds no raw newline: {line:?}"
                );
                joined.push(line.to_owned());
            }
        }
        assert_eq!(text, joined.join("\n"), "text block is the lines joined");
        // The structured envelope validates against the `omnia_context` outputSchema (the
        // `context.response` schema), as every pinned revision requires.
        Response::from_value(OpName::Context, structured.clone())
            .unwrap_or_else(|e| panic!("structuredContent violates the outputSchema: {e}"));
    } else {
        let parsed: Value = serde_json::from_str(text).expect("json text copy");
        assert_eq!(parsed, structured, "json format keeps the JSON text copy");
        Response::from_value(OpName::Context, structured.clone())
            .unwrap_or_else(|e| panic!("structuredContent violates the outputSchema: {e}"));
    }
    // CB11: each channel on its own, in serialized form.
    assert!(
        text.len() <= DEFAULT_CHANNEL_BYTES,
        "text channel {} bytes",
        text.len()
    );
    assert!(
        structured.to_string().len() <= DEFAULT_CHANNEL_BYTES,
        "structured channel {} bytes",
        structured.to_string().len()
    );
    structured
}

fn error_code(structured: &Value) -> &str {
    structured["error"]["code"].as_str().expect("error code")
}

/// `CTC-mcp-01`: exact transcripts in every revision, plus the channel checks on each reply.
#[test]
fn c2_3_ctc_mcp_01_exact_transcripts_in_every_revision() {
    let dir = transcripts_dir();
    let bless = std::env::var_os("OMNIA_BLESS_TRANSCRIPTS").is_some();
    let mut seen_codes = Vec::new();
    for name in [
        "context-handshake-2025-06-18",
        "context-handshake-2025-11-25",
        "context-stateless",
    ] {
        let input = fs::read_to_string(dir.join(format!("{name}.in.jsonl")))
            .unwrap_or_else(|e| panic!("read {name}.in.jsonl: {e}"))
            .replace("\r\n", "\n");
        let stdout = run_mcp(&input);
        let out_path = dir.join(format!("{name}.out.jsonl"));
        if bless {
            fs::write(&out_path, &stdout).expect("write blessed transcript");
        } else {
            let expected = fs::read_to_string(&out_path)
                .unwrap_or_else(|e| panic!("read {name}.out.jsonl: {e}"))
                .replace("\r\n", "\n");
            assert_eq!(
                stdout, expected,
                "transcript `{name}` drifted; run OMNIA_BLESS_TRANSCRIPTS=1 if intentional"
            );
        }

        // Semantic checks on every `omnia_context` reply, whatever the bytes say.
        let requests: Vec<Value> = input
            .lines()
            .map(|l| serde_json::from_str(l).expect("fixture line"))
            .collect();
        let replies: Vec<Value> = stdout
            .lines()
            .map(|l| serde_json::from_str(l).expect("stdout line"))
            .collect();
        let mut contexts = 0;
        for req in &requests {
            let is_context = req["method"] == json!("tools/call")
                && req["params"]["name"] == json!("omnia_context");
            if !is_context {
                continue;
            }
            contexts += 1;
            let reply = replies
                .iter()
                .find(|r| r["id"] == req["id"])
                .unwrap_or_else(|| panic!("{name}: no reply to {}", req["id"]));
            let format_is_json = req["params"]["arguments"]["format"] == json!("json");
            let structured = check_channels(&reply["result"], !format_is_json);
            if structured.get("error").is_some() {
                seen_codes.push(error_code(&structured).to_owned());
            }
        }
        assert_eq!(contexts, 7, "{name}: seven omnia_context calls");
    }
    // One request per CK12 error code, in each of the three revisions.
    for code in ["ambiguous_handle", "unknown_revision", "stale_cursor"] {
        assert_eq!(
            seen_codes.iter().filter(|c| *c == code).count(),
            3,
            "`{code}` once per revision, got {seen_codes:?}"
        );
    }
}

/// `CD9`: the tool list is in a fixed order in every revision, and `omnia_context` carries one
/// to five worked examples that decode as arguments.
#[test]
fn c2_3_tool_list_order_is_fixed_and_examples_decode() {
    for era in ERAS {
        let mut script = Script::new(era);
        let id = script.request("tools/list", json!({}));
        let replies = script.run();
        let tools = replies.result(id)["tools"].as_array().expect("tools");
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, TOOL_ORDER, "{era:?}");

        let tool = tools
            .iter()
            .find(|t| t["name"] == json!("omnia_context"))
            .expect("omnia_context is listed");
        assert_eq!(tool["annotations"]["readOnlyHint"], json!(true));
        assert_eq!(tool["annotations"]["idempotentHint"], json!(true));
        assert_eq!(tool["annotations"]["destructiveHint"], json!(false));
        assert!(tool["outputSchema"].is_object());
        let description = tool["description"].as_str().expect("description");
        let examples: Vec<&str> = description
            .lines()
            .filter_map(|l| l.strip_prefix("- "))
            .filter_map(|l| l.split_once(": {").map(|(_, rest)| rest))
            .collect();
        assert!((1..=5).contains(&examples.len()), "{era:?}: {examples:?}");
        for rest in examples {
            let arguments = format!("{{{rest}");
            omnia_agent::Request::from_arguments(OpName::Context, arguments.as_bytes())
                .unwrap_or_else(|e| panic!("example does not decode: {arguments}: {e}"));
        }
    }
}

/// A live `omnia mcp` process driven request by request, so a test can feed a cursor from one
/// reply into the next request.
struct Live {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    script: Script,
}

impl Live {
    fn start(era: Era) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_omnia"))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn omnia mcp");
        let stdin = child.stdin.take().expect("stdin");
        let stdout = BufReader::new(child.stdout.take().expect("stdout"));
        let mut live = Self {
            child,
            stdin,
            stdout,
            script: Script::new(era),
        };
        // The handshake preamble, if any: `initialize` has a reply, `initialized` has none.
        let preamble = std::mem::take(&mut live.script.lines);
        for line in preamble {
            live.send(&line);
            if line.get("id").is_some() {
                live.read_reply(&line["id"]);
            }
        }
        live
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").expect("write request");
        self.stdin.flush().expect("flush request");
    }

    /// Reads lines until the reply to `id`, skipping notifications.
    fn read_reply(&mut self, id: &Value) -> Value {
        loop {
            let mut line = String::new();
            let n = self.stdout.read_line(&mut line).expect("read reply");
            assert!(n > 0, "omnia mcp closed stdout before replying to {id}");
            let v: Value = serde_json::from_str(&line).expect("reply is JSON");
            if v.get("id") == Some(id) {
                return v;
            }
        }
    }

    /// Calls a tool and returns its `result`.
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let id = self.script.call(tool, arguments);
        let message = self.script.lines.pop().expect("queued request");
        self.send(&message);
        let reply = self.read_reply(&json!(id));
        assert!(reply.get("error").is_none(), "protocol error: {reply}");
        reply["result"].clone()
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn large_sheet(live: &mut Live, parts: i64) {
    live.call("omnia_new", json!({}));
    let operations: Vec<Value> = (0..parts)
        .map(|i| {
            place_at(
                (i % 20) * 15_240_000,
                (i / 20) * 10_160_000,
                &format!("R{i}"),
                "10k",
            )
        })
        .collect();
    let applied = live.call(
        "omnia_apply",
        json!({"doc_id": "d1", "expected_revision": 0, "operations": operations}),
    );
    assert!(applied.get("isError").is_none(), "{applied}");
}

/// `CB11`, `CINV11`: on a sheet far larger than one page, every page of every view stays within
/// the limit in both channels, following every cursor, and the largest budget stays within
/// 32 KiB per channel.
#[test]
fn c2_3_channels_stay_within_cb11_on_a_large_sheet() {
    const PARTS: i64 = 400;
    for era in ERAS {
        let mut live = Live::start(era);
        large_sheet(&mut live, PARTS);

        let mut result = live.call(
            "omnia_context",
            json!({"doc_id": "d1", "views": [{"outline": {}}]}),
        );
        let mut pages = 0;
        let mut shown = 0;
        loop {
            let structured = check_channels(&result, true);
            pages += 1;
            let view = &structured["result"]["views"][0];
            shown += view["counts"]["shown"].as_u64().expect("shown");
            let Some(next) = view["elided"]["next"].as_str().map(str::to_owned) else {
                break;
            };
            assert!(pages < 200, "paging must end");
            result = live.call(
                "omnia_context",
                json!({"doc_id": "d1", "views": [{"cursor": next}]}),
            );
        }
        assert!(pages > 1, "{era:?}: the sheet needs more than one page");
        assert_eq!(shown, PARTS as u64, "{era:?}: the pages cover every part");

        // The largest budget, in both formats: each channel within 32 KiB, and actually used.
        for (format, expect_lines) in [("lines", true), ("json", false)] {
            let result = live.call(
                "omnia_context",
                json!({
                    "doc_id": "d1", "views": [{"outline": {}}, {"findings": {}}],
                    "budget": 32768, "format": format
                }),
            );
            let text = result["content"][0]["text"].as_str().unwrap();
            let structured = &result["structuredContent"];
            let structured_len = structured.to_string().len();
            assert!(text.len() <= MAX_CHANNEL_BYTES, "text {} bytes", text.len());
            assert!(
                structured_len <= MAX_CHANNEL_BYTES,
                "structured {structured_len} bytes"
            );
            assert!(
                structured_len > DEFAULT_CHANNEL_BYTES,
                "{era:?}/{format}: the larger budget is used"
            );
            if expect_lines {
                let joined: Vec<&str> = structured["result"]["views"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|v| v["lines"].as_array().unwrap())
                    .map(|l| l.as_str().unwrap())
                    .collect();
                assert_eq!(text, joined.join("\n"));
            }
            Response::from_value(OpName::Context, structured.clone()).expect("valid response");
        }

        // Past the ceiling is a bounded limit error, not a larger page.
        let over = live.call(
            "omnia_context",
            json!({"doc_id": "d1", "views": [], "budget": 32769}),
        );
        assert_eq!(over["isError"], json!(true));
        assert_eq!(
            over["structuredContent"]["error"]["code"],
            json!("limit_exceeded")
        );
        check_channels(&over, true);
    }
}

/// `CK9`, `CD10`: document text with quotes, newlines and non-ASCII is escaped inside the
/// line form, so the joined text block and the structured lines still agree.
#[test]
fn c2_3_escaped_document_text_keeps_both_channels_equal() {
    for era in ERAS {
        let mut script = Script::new(era);
        script.call("omnia_new", json!({}));
        script.call(
            "omnia_apply",
            json!({"doc_id": "d1", "expected_revision": 0, "operations": [
                place(0, "R\"1\n\u{2192}", "a\nb \\ \"c\""),
                place(15_240_000, "R2", "4.7 k")
            ]}),
        );
        let id = script.call(
            "omnia_context",
            json!({"doc_id": "d1", "views": [{"outline": {}}, {"findings": {}}]}),
        );
        let replies = script.run();
        let structured = check_channels(replies.result(id), true);
        let lines = structured["result"]["views"][0]["lines"]
            .as_array()
            .unwrap();
        let part = lines
            .iter()
            .map(|l| l.as_str().unwrap())
            .find(|l| l.starts_with("P "))
            .expect("a part line");
        assert!(part.contains("\\u{a}"), "newline is an escape: {part}");
    }
}

/// `omnia://doc/{doc_id}/context`: the summary view, listed, readable and subscribable in every
/// revision, equal to an empty-`views` `omnia_context` call.
#[test]
fn c2_3_context_resource_is_the_summary_in_every_revision() {
    for era in ERAS {
        let mut script = Script::new(era);
        script.call("omnia_new", json!({}));
        script.call(
            "omnia_apply",
            json!({"doc_id": "d1", "expected_revision": 0, "operations": [
                place(0, "R1", "10k"), place(15_240_000, "R2", "4k7")
            ]}),
        );
        let summary = script.call("omnia_context", json!({"doc_id": "d1", "views": []}));
        let read = script.request("resources/read", json!({"uri": "omnia://doc/d1/context"}));
        let list = script.request("resources/list", json!({}));
        let templates = script.request("resources/templates/list", json!({}));
        let missing = script.request("resources/read", json!({"uri": "omnia://doc/d9/context"}));
        let replies = script.run();

        let text = replies.result(summary)["content"][0]["text"]
            .as_str()
            .unwrap();
        let contents = &replies.result(read)["contents"][0];
        assert_eq!(contents["uri"], json!("omnia://doc/d1/context"));
        assert_eq!(contents["mimeType"], json!("text/plain"));
        assert_eq!(contents["text"].as_str().unwrap(), text, "{era:?}");
        assert!(text.contains("= summary rev=1 parts=2"), "{text}");

        let listed: Vec<&str> = replies.result(list)["resources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["uri"].as_str().unwrap())
            .collect();
        assert!(listed.contains(&"omnia://doc/d1/context"), "{listed:?}");
        let templated: Vec<&str> = replies.result(templates)["resourceTemplates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["uriTemplate"].as_str().unwrap())
            .collect();
        assert!(templated.contains(&"omnia://doc/{doc_id}/context"));
        assert!(replies.get(missing).get("error").is_some());
    }
}

/// `updated` fires on the context resource at every revision change (handshake era; the
/// stateless era's `subscriptions/listen` is covered by the unit tests in `mcp.rs`).
#[test]
fn c2_3_context_resource_updates_on_every_revision_change() {
    for version in ["2025-06-18", "2025-11-25"] {
        let mut script = Script::new(Era::Handshake(version));
        script.call("omnia_new", json!({}));
        script.request(
            "resources/subscribe",
            json!({"uri": "omnia://doc/d1/context"}),
        );
        script.call(
            "omnia_apply",
            json!({"doc_id": "d1", "expected_revision": 0, "operations": [place(0, "R1", "10k")]}),
        );
        let replies = script.run();
        let updated = replies
            .notifications
            .iter()
            .filter(|n| {
                n["method"] == json!("notifications/resources/updated")
                    && n["params"]["uri"] == json!("omnia://doc/d1/context")
            })
            .count();
        assert_eq!(updated, 1, "{version}");
    }
}
