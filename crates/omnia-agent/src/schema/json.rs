//! The hand-written JSON Schema module (mcp-plan.md section 9.5, AQ3, AINV11).
//!
//! Every schema is written by hand here, mirroring the serde shape of its DTO; the tests in
//! `schema/tests.rs` check that every serialized DTO validates against its schema and that the
//! files committed under `crates/omnia-agent/schema/` equal [`schema_files`].
//!
//! Output is deterministic: object keys are printed sorted by this module's own printer, so the
//! bytes do not depend on whether a build enables `serde_json`'s `preserve_order` feature.
//! Dialect: JSON Schema 2020-12.
//!
//! Files: `request` and `response` (every available operation), and per available operation
//! `<op>.params` (its `params` object in the request envelope), `<op>.arguments` (its MCP tool
//! arguments, the `inputSchema`: the params plus `idempotency_key` where section 11.2 allows it)
//! and `<op>.response` (its envelope, the MCP `outputSchema`). Operations whose milestone has
//! not been delivered ([`crate::OpSpec::available`]) get no committed file, but their schemas
//! are still generated in memory for the decoders.
//!
//! Ranges the codecs hold are in the schemas: id patterns spell `0..=u32::MAX` (items) and
//! `0..=u64::MAX` (documents, jobs) exactly, every `u64` has its maximum, and bounds corners lie
//! inside K1. Corner ordering is the one shape rule only the decoder checks (section 9.1).

use std::{collections::BTreeMap, sync::OnceLock};

use serde_json::{Value, json};

use crate::{
    EditOpName, ErrorCode, MAX_OPERATIONS, MAX_PAGE_SIZE, OpName, SCHEMA,
    catalog::spec,
    schema::{ORIENT_NAMES, TEXT_FIELD_NAMES, THEME_NAMES, validate::decimal_up_to},
};

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

/// Collects named definitions for one schema file.
struct Gen {
    defs: BTreeMap<&'static str, Value>,
}

type Build = fn(&mut Gen) -> Value;

impl Gen {
    fn new() -> Self {
        Self {
            defs: BTreeMap::new(),
        }
    }

    /// A `$ref` to definition `name`, built once per file. Recursion sees the placeholder.
    fn r(&mut self, name: &'static str, build: Build) -> Value {
        if !self.defs.contains_key(name) {
            self.defs.insert(name, Value::Null);
            let body = build(self);
            self.defs.insert(name, body);
        }
        json!({ "$ref": format!("#/$defs/{name}") })
    }

    /// A complete file: `root` with the dialect, the title and the collected definitions.
    fn finish(self, mut root: Value, title: &str) -> Value {
        let map = root.as_object_mut().expect("schema roots are objects");
        map.insert("$schema".into(), DIALECT.into());
        map.insert("title".into(), title.into());
        if !self.defs.is_empty() {
            let defs = self
                .defs
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect();
            map.insert("$defs".into(), Value::Object(defs));
        }
        root
    }
}

// ---- building blocks -----------------------------------------------------------------------

fn string() -> Value {
    json!({ "type": "string" })
}

fn boolean() -> Value {
    json!({ "type": "boolean" })
}

fn uint(max: u64) -> Value {
    json!({ "type": "integer", "minimum": 0, "maximum": max })
}

fn u64_() -> Value {
    uint(u64::MAX)
}

fn u32_() -> Value {
    uint(u32::MAX.into())
}

fn i32_() -> Value {
    json!({ "type": "integer", "minimum": i32::MIN, "maximum": i32::MAX })
}

fn array(items: Value) -> Value {
    json!({ "type": "array", "items": items })
}

fn enum_of<'a>(names: impl IntoIterator<Item = &'a str>) -> Value {
    let names: Vec<&str> = names.into_iter().collect();
    json!({ "type": "string", "enum": names })
}

fn konst(v: impl Into<Value>) -> Value {
    json!({ "const": v.into() })
}

/// A closed object: `required` fields first in the list, all fields in `props`.
fn obj(props: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let mut out = json!({
        "type": "object",
        "properties": props.into_iter().map(|(k, v)| (k.to_owned(), v)).collect::<serde_json::Map<_, _>>(),
        "additionalProperties": false,
    });
    if !required.is_empty() {
        out["required"] = json!(required);
    }
    out
}

fn described(mut schema: Value, text: &str) -> Value {
    schema["description"] = text.into();
    schema
}

fn one_of(alternatives: Vec<Value>) -> Value {
    json!({ "oneOf": alternatives })
}

/// One alternative of [`tagged`]: tag value, properties, required properties.
type Variant<'a> = (&'a str, Vec<(&'a str, Value)>, &'a [&'a str]);

/// An internally tagged union: each alternative is `obj` plus `tag: const`.
fn tagged(tag: &str, variants: Vec<Variant<'_>>) -> Value {
    one_of(
        variants
            .into_iter()
            .map(|(name, mut props, required)| {
                props.insert(0, (tag, konst(name)));
                let mut req = vec![tag];
                req.extend_from_slice(required);
                obj(props, &req)
            })
            .collect(),
    )
}

/// A string `<prefix><n>` with `n` in canonical decimal, `0..=max`.
fn id_pattern(prefix: &str, max: u64, what: &str) -> Value {
    let pattern = format!("^{prefix}{}$", decimal_up_to(max));
    described(json!({ "type": "string", "pattern": pattern }), what)
}

const ITEM_MAX: u64 = u32::MAX as u64;

// ---- codecs --------------------------------------------------------------------------------

fn part_ref(_: &mut Gen) -> Value {
    id_pattern("part:", ITEM_MAX, "A part id, 0-based (AQ5).")
}

fn wire_ref(_: &mut Gen) -> Value {
    id_pattern("wire:", ITEM_MAX, "A wire id, 0-based (AQ5).")
}

fn label_ref(_: &mut Gen) -> Value {
    id_pattern("label:", ITEM_MAX, "A label id, 0-based (AQ5).")
}

fn item_ref(_: &mut Gen) -> Value {
    id_pattern("(part|wire|label):", ITEM_MAX, "An item id, 0-based (AQ5).")
}

fn doc_id(_: &mut Gen) -> Value {
    id_pattern(
        "d",
        u64::MAX,
        "A document id, never reused within a session.",
    )
}

fn job_id(_: &mut Gen) -> Value {
    id_pattern("j", u64::MAX, "A job id.")
}

fn preview_id(_: &mut Gen) -> Value {
    described(
        json!({ "type": "string", "pattern": "^pv-[0-9a-f]{16}$" }),
        "A 64-bit preview hash (section 11.3); not a security token.",
    )
}

fn point(_: &mut Gen) -> Value {
    described(
        json!({
            "type": "array",
            "prefixItems": [i32_(), i32_()],
            "items": false,
            "minItems": 2,
            "maxItems": 2,
        }),
        "[x, y] in integer nanometres (AK8).",
    )
}

fn sheet_point(_: &mut Gen) -> Value {
    let limit = omnia_doc::SHEET_LIMIT_NM;
    let coord = json!({ "type": "integer", "minimum": -limit, "maximum": limit });
    described(
        json!({
            "type": "array",
            "prefixItems": [coord.clone(), coord],
            "items": false,
            "minItems": 2,
            "maxItems": 2,
        }),
        "[x, y] in integer nanometres inside the K1 sheet limits.",
    )
}

fn bounds(g: &mut Gen) -> Value {
    let p = g.r("SheetPoint", sheet_point);
    described(
        obj(vec![("min", p.clone()), ("max", p)], &["min", "max"]),
        "An axis-aligned rectangle inside the sheet limits. The decoder also requires \
         min <= max on both axes (mcp-plan.md section 9.1).",
    )
}

fn orient(_: &mut Gen) -> Value {
    described(enum_of(ORIENT_NAMES), "An orientation (AD12).")
}

fn text_field(_: &mut Gen) -> Value {
    enum_of(TEXT_FIELD_NAMES)
}

// ---- requests ------------------------------------------------------------------------------

fn no_args(_: &mut Gen) -> Value {
    obj(vec![], &[])
}

fn open_args(_: &mut Gen) -> Value {
    obj(vec![("path", string())], &["path"])
}

fn approval_echo(_: &mut Gen) -> Value {
    obj(
        vec![("approval_id", string()), ("effect_digest", string())],
        &["approval_id", "effect_digest"],
    )
}

fn close_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("discard_unsaved", boolean()),
            ("approval", g.r("ApprovalEcho", approval_echo)),
        ],
        &["doc_id"],
    )
}

fn page_limit() -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": MAX_PAGE_SIZE })
}

fn inspect_args(g: &mut Gen) -> Value {
    let include = json!({
        "type": "array",
        "items": enum_of(["summary", "items", "nets"]),
        "minItems": 1,
        "uniqueItems": true,
    });
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("include", include),
            ("area", g.r("Bounds", bounds)),
            ("cursor", string()),
            ("limit", page_limit()),
        ],
        &["doc_id", "include"],
    )
}

fn query_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("area", g.r("Bounds", bounds)),
            ("mode", enum_of(["envelope", "within", "touching"])),
            ("cursor", string()),
            ("limit", page_limit()),
        ],
        &["doc_id", "area", "mode"],
    )
}

fn nets_args(g: &mut Gen) -> Value {
    let mut s = obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("at", g.r("Point", point)),
            ("wire", g.r("WireRef", wire_ref)),
        ],
        &["doc_id"],
    );
    s["not"] = json!({ "required": ["at", "wire"] });
    s
}

fn edit_op(g: &mut Gen) -> Value {
    let p = g.r("Point", point);
    let o = g.r("Orient", orient);
    let item = g.r("ItemRef", item_ref);
    let items = array(item.clone());
    let wire = json!({
        "type": "array",
        "prefixItems": [p.clone(), p.clone()],
        "items": false,
        "minItems": 2,
        "maxItems": 2,
    });
    let variants = EditOpName::ALL
        .iter()
        .map(|&op| -> Variant<'_> {
            match op {
                EditOpName::PlacePart => (
                    op.as_str(),
                    vec![
                        ("symbol", string()),
                        ("at", p.clone()),
                        ("orient", o.clone()),
                        ("designator", string()),
                        ("value", string()),
                    ],
                    &["symbol", "at", "orient", "designator", "value"],
                ),
                EditOpName::AddWires => (
                    op.as_str(),
                    vec![("wires", array(wire.clone()))],
                    &["wires"],
                ),
                EditOpName::AddLabel => (
                    op.as_str(),
                    vec![("at", p.clone()), ("text", string())],
                    &["at", "text"],
                ),
                EditOpName::Move => (
                    op.as_str(),
                    vec![
                        ("items", items.clone()),
                        ("delta", p.clone()),
                        ("invert_follow", boolean()),
                    ],
                    &["items", "delta"],
                ),
                EditOpName::Reorient => (
                    op.as_str(),
                    vec![
                        ("items", items.clone()),
                        ("pivot", p.clone()),
                        ("by", o.clone()),
                        ("invert_follow", boolean()),
                    ],
                    &["items", "pivot", "by"],
                ),
                EditOpName::Delete => (
                    op.as_str(),
                    vec![("items", items.clone()), ("with_wires", boolean())],
                    &["items"],
                ),
                EditOpName::SetText => (
                    op.as_str(),
                    vec![
                        ("item", item.clone()),
                        ("field", text_field(g)),
                        ("text", string()),
                    ],
                    &["item", "field", "text"],
                ),
            }
        })
        .collect();
    tagged("op", variants)
}

fn operations(g: &mut Gen) -> Value {
    json!({
        "type": "array",
        "items": g.r("EditOp", edit_op),
        "minItems": 1,
        "maxItems": MAX_OPERATIONS,
    })
}

fn edit_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("expected_revision", u64_()),
            ("operations", operations(g)),
            ("circuit", g.r("CircuitArgs", circuit_args)),
        ],
        &["doc_id", "expected_revision", "operations"],
    )
}

fn validate_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("expected_revision", u64_()),
            ("operations", operations(g)),
        ],
        &["doc_id", "expected_revision", "operations"],
    )
}

fn apply_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("expected_revision", u64_()),
            ("operations", operations(g)),
            ("preview_id", g.r("PreviewId", preview_id)),
            ("circuit", g.r("CircuitArgs", circuit_args)),
        ],
        &["doc_id", "expected_revision", "operations"],
    )
}

fn circuit_args(_: &mut Gen) -> Value {
    obj(
        vec![
            ("format", enum_of(["lines", "json"])),
            (
                "budget",
                uint(u64::try_from(omnia_circuit::MAX_BUDGET_BYTES).unwrap_or(u64::MAX)),
            ),
        ],
        &[],
    )
}

fn rev_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("expected_revision", u64_()),
        ],
        &["doc_id", "expected_revision"],
    )
}

fn save_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("path", string()),
            ("approval", g.r("ApprovalEcho", approval_echo)),
        ],
        &["doc_id"],
    )
}

fn key_args(_: &mut Gen) -> Value {
    obj(vec![("idempotency_key", string())], &["idempotency_key"])
}

fn axis(_: &mut Gen) -> Value {
    described(
        enum_of(["horizontal", "vertical"]),
        "Preferred first-leg orientation for L-routes (WD4).",
    )
}

fn non_neg_i32() -> Value {
    json!({ "type": "integer", "minimum": 0, "maximum": i32::MAX })
}

fn pos_i32() -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": i32::MAX })
}

fn route_args(g: &mut Gen) -> Value {
    let p = g.r("Point", point);
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("from", p.clone()),
            ("to", p),
            ("first_leg", g.r("Axis", axis)),
        ],
        &["doc_id", "from", "to"],
    )
}

fn snap_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("at", g.r("SheetPoint", sheet_point)),
            ("radius", non_neg_i32()),
            ("grid", pos_i32()),
        ],
        &["doc_id", "at", "radius"],
    )
}

fn hit_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("at", g.r("SheetPoint", sheet_point)),
            ("tolerance", non_neg_i32()),
        ],
        &["doc_id", "at", "tolerance"],
    )
}

fn theme_name(_: &mut Gen) -> Value {
    described(
        enum_of(THEME_NAMES),
        "Theme name for SVG rendering (A2.4, INV6).",
    )
}

fn render_svg_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("area", g.r("Bounds", bounds)),
            ("theme", g.r("ThemeName", theme_name)),
        ],
        &["doc_id", "theme"],
    )
}

fn job_args(g: &mut Gen) -> Value {
    obj(vec![("job_id", g.r("JobId", job_id))], &["job_id"])
}

fn finite_num(_: &mut Gen) -> Value {
    described(
        json!({ "type": "number" }),
        "A finite IEEE-754 number; NaN/Inf rejected, -0.0 normalised to 0.0 (SD14).",
    )
}

fn sim_analysis(g: &mut Gen) -> Value {
    let n = g.r("FiniteNum", finite_num);
    tagged(
        "kind",
        vec![
            ("op", vec![], &[]),
            (
                "tran",
                vec![
                    ("step_s", n.clone()),
                    ("stop_s", n.clone()),
                    ("start_s", n.clone()),
                    ("max_step_s", n.clone()),
                    ("uic", boolean()),
                ],
                &["step_s", "stop_s"],
            ),
            (
                "ac",
                vec![
                    ("sweep", enum_of(["dec", "oct", "lin"])),
                    ("points", u32_()),
                    ("f_start_hz", n.clone()),
                    ("f_stop_hz", n.clone()),
                ],
                &["sweep", "points", "f_start_hz", "f_stop_hz"],
            ),
            (
                "dc",
                vec![
                    ("source", g.r("PartRef", part_ref)),
                    ("start", n.clone()),
                    ("stop", n.clone()),
                    ("step", n),
                ],
                &["source", "start", "stop", "step"],
            ),
        ],
    )
}

fn engine_name(_: &mut Gen) -> Value {
    enum_of(["ngspice", "risc"])
}

fn measure_name(_: &mut Gen) -> Value {
    enum_of([
        "vpp",
        "vrms",
        "vavg",
        "vmin",
        "vmax",
        "freq",
        "duty",
        "rise_time",
        "fall_time",
        "bandwidth_3db",
        "phase_margin",
    ])
}

fn sim_probe(g: &mut Gen) -> Value {
    tagged(
        "kind",
        vec![
            (
                "net_voltage",
                vec![("name", string()), ("net", string())],
                &["name", "net"],
            ),
            (
                "net_key_voltage",
                vec![("name", string()), ("net", g.r("NetKey", net_key))],
                &["name", "net"],
            ),
            (
                "diff_voltage",
                vec![("name", string()), ("pos", string()), ("neg", string())],
                &["name", "pos", "neg"],
            ),
            (
                "branch_current",
                vec![("name", string()), ("part", g.r("PartRef", part_ref))],
                &["name", "part"],
            ),
        ],
    )
}

fn sim_erc_args(g: &mut Gen) -> Value {
    obj(vec![("doc_id", g.r("DocId", doc_id))], &["doc_id"])
}

fn sim_run_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("engine", g.r("EngineName", engine_name)),
            ("analysis", g.r("SimAnalysis", sim_analysis)),
            ("probes", array(g.r("SimProbe", sim_probe))),
        ],
        &["doc_id", "analysis"],
    )
}

fn sim_results_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("sim_run_id", g.r("JobId", job_id)),
            ("signal", string()),
            ("cursor", string()),
            ("limit", page_limit()),
            (
                "stride",
                json!({ "type": "integer", "minimum": 1, "maximum": u32::MAX }),
            ),
        ],
        &["doc_id", "sim_run_id"],
    )
}

fn sim_measure_args(g: &mut Gen) -> Value {
    let n = g.r("FiniteNum", finite_num);
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            ("sim_run_id", g.r("JobId", job_id)),
            ("signal", string()),
            ("measures", array(g.r("MeasureName", measure_name))),
            ("t_start", n.clone()),
            ("t_stop", n),
        ],
        &["doc_id", "sim_run_id", "signal", "measures"],
    )
}

fn erc_diagnostic(g: &mut Gen) -> Value {
    obj(
        vec![
            ("severity", enum_of(["error", "warning", "info"])),
            (
                "code",
                enum_of([
                    "ERC001", "ERC002", "ERC003", "ERC004", "ERC005", "ERC006", "ERC008", "ERC009",
                    "ERC010",
                ]),
            ),
            ("parts", array(g.r("PartRef", part_ref))),
            ("pin", u32_()),
            ("nets", array(g.r("NetKey", net_key))),
            ("probe", string()),
            ("requested_net", string()),
            ("message", string()),
            ("hint", string()),
        ],
        &["severity", "code", "parts", "message"],
    )
}

fn sim_erc_result(g: &mut Gen) -> Value {
    obj(
        vec![
            ("diagnostics", array(g.r("ErcDiagnostic", erc_diagnostic))),
            ("blocks_run", boolean()),
        ],
        &["diagnostics", "blocks_run"],
    )
}

fn sim_op_entry(g: &mut Gen) -> Value {
    obj(
        vec![
            ("signal", string()),
            ("value", g.r("FiniteNum", finite_num)),
        ],
        &["signal", "value"],
    )
}

fn sim_sample(g: &mut Gen) -> Value {
    let n = g.r("FiniteNum", finite_num);
    obj(vec![("x", n.clone()), ("y", n)], &["x", "y"])
}

fn sim_ac_sample(g: &mut Gen) -> Value {
    let n = g.r("FiniteNum", finite_num);
    obj(
        vec![
            ("hz", n.clone()),
            ("magnitude", n.clone()),
            ("phase_deg", n),
        ],
        &["hz", "magnitude", "phase_deg"],
    )
}

fn sim_results_result(g: &mut Gen) -> Value {
    obj(
        vec![
            ("sim_run_id", g.r("JobId", job_id)),
            ("engine", g.r("EngineName", engine_name)),
            (
                "kind",
                enum_of(["operating_point", "dc", "transient", "ac"]),
            ),
            ("signals", array(string())),
            ("signal", string()),
            ("operating_point", array(g.r("SimOpEntry", sim_op_entry))),
            ("samples", array(g.r("SimSample", sim_sample))),
            ("ac_samples", array(g.r("SimAcSample", sim_ac_sample))),
            ("total", u64_()),
            ("next_cursor", string()),
        ],
        &["sim_run_id", "engine", "kind", "signals", "total"],
    )
}

fn sim_measure_entry(g: &mut Gen) -> Value {
    obj(
        vec![
            ("name", g.r("MeasureName", measure_name)),
            ("value", g.r("FiniteNum", finite_num)),
        ],
        &["name"],
    )
}

fn sim_measure_result(g: &mut Gen) -> Value {
    obj(
        vec![
            ("sim_run_id", g.r("JobId", job_id)),
            ("signal", string()),
            ("measures", array(g.r("SimMeasureEntry", sim_measure_entry))),
        ],
        &["sim_run_id", "signal", "measures"],
    )
}

fn check_view_args(_: &mut Gen) -> Value {
    one_of(vec![
        obj(vec![("pin", string()), ("net", string())], &["pin", "net"]),
        obj(vec![("a", string()), ("b", string())], &["a", "b"]),
    ])
}

fn context_view_spec(g: &mut Gen) -> Value {
    one_of(vec![
        obj(
            vec![("outline", obj(vec![("limit", u32_())], &[]))],
            &["outline"],
        ),
        obj(vec![("cursor", string())], &["cursor"]),
        obj(
            vec![(
                "focus",
                obj(
                    vec![
                        ("at", string()),
                        (
                            "depth",
                            json!({
                                "type": "integer",
                                "minimum": 1,
                                "maximum": omnia_circuit::MAX_FOCUS_DEPTH
                            }),
                        ),
                    ],
                    &["at"],
                ),
            )],
            &["focus"],
        ),
        obj(
            vec![("net", obj(vec![("name", string())], &["name"]))],
            &["net"],
        ),
        obj(
            vec![("since", obj(vec![("revision", u64_())], &["revision"]))],
            &["since"],
        ),
        obj(
            vec![(
                "findings",
                obj(vec![("tier", uint(3)), ("handle", string())], &[]),
            )],
            &["findings"],
        ),
        obj(
            vec![(
                "path",
                obj(vec![("from", string()), ("to", string())], &["from", "to"]),
            )],
            &["path"],
        ),
        obj(
            vec![("check", g.r("CheckViewArgs", check_view_args))],
            &["check"],
        ),
        obj(
            vec![(
                "text",
                obj(vec![("of", string()), ("cursor", string())], &["of"]),
            )],
            &["text"],
        ),
    ])
}

fn context_args(g: &mut Gen) -> Value {
    obj(
        vec![
            ("doc_id", g.r("DocId", doc_id)),
            (
                "views",
                json!({
                    "type": "array",
                    "items": g.r("ContextViewSpec", context_view_spec),
                    "minItems": 0,
                    "maxItems": omnia_circuit::MAX_VIEWS_PER_REQUEST,
                }),
            ),
            (
                "budget",
                uint(u64::try_from(omnia_circuit::MAX_BUDGET_BYTES).unwrap_or(u64::MAX)),
            ),
            ("format", enum_of(["lines", "json"])),
        ],
        &["doc_id", "views"],
    )
}

fn context_net_kind() -> Value {
    enum_of(["signal", "power", "ground"])
}

fn context_text_truncation(_: &mut Gen) -> Value {
    obj(
        vec![
            ("field", string()),
            ("handle", string()),
            ("total_bytes", u64_()),
            ("preview_bytes", u64_()),
            ("omitted_bytes", u64_()),
        ],
        &[
            "field",
            "handle",
            "total_bytes",
            "preview_bytes",
            "omitted_bytes",
        ],
    )
}

fn context_pin_net(g: &mut Gen) -> Value {
    obj(
        vec![
            ("pin", string()),
            ("index", u32_()),
            ("net", string()),
            ("net_key", string()),
            (
                "text_handles",
                array(g.r("ContextTextTruncation", context_text_truncation)),
            ),
        ],
        &["pin", "index", "net", "net_key"],
    )
}

fn context_net_member(g: &mut Gen) -> Value {
    obj(
        vec![
            ("handle", string()),
            ("part", string()),
            ("designator", string()),
            ("pin", string()),
            ("index", u32_()),
            (
                "text_handles",
                array(g.r("ContextTextTruncation", context_text_truncation)),
            ),
        ],
        &["handle", "part", "designator", "pin", "index"],
    )
}

fn push_frag_part_of(props: &mut Vec<(&str, Value)>, key_field: bool) {
    if key_field {
        props.push(("key", string()));
    }
    props.push(("part", u32_()));
    props.push(("of", u32_()));
}

fn push_prefix_part_of<'a>(props: &mut Vec<(&'a str, Value)>, part: &'a str, of: &'a str) {
    props.push((part, u32_()));
    props.push((of, u32_()));
}

fn context_part_row_props(g: &mut Gen) -> Vec<(&'static str, Value)> {
    vec![
        ("kind", konst("part")),
        ("id", string()),
        ("key", string()),
        ("part", u32_()),
        ("of", u32_()),
        ("designator", string()),
        ("symbol", string()),
        ("value", string()),
        ("pins", array(g.r("ContextPinNet", context_pin_net))),
        (
            "text_handles",
            array(g.r("ContextTextTruncation", context_text_truncation)),
        ),
    ]
}

fn context_part_row(g: &mut Gen) -> Value {
    obj(
        context_part_row_props(g),
        &["kind", "id", "designator", "symbol", "value", "pins"],
    )
}

fn context_net_row(g: &mut Gen) -> Value {
    let mut props = vec![("kind", konst("net")), ("key", string())];
    push_frag_part_of(&mut props, false);
    props.extend([
        ("name", string()),
        ("net_kind", context_net_kind()),
        ("pins", u64_()),
        ("hub", boolean()),
        ("ground_reference", boolean()),
        ("aliases", array(string())),
        (
            "members",
            array(g.r("ContextNetMember", context_net_member)),
        ),
        (
            "text_handles",
            array(g.r("ContextTextTruncation", context_text_truncation)),
        ),
    ]);
    obj(
        props,
        &[
            "kind",
            "key",
            "name",
            "net_kind",
            "pins",
            "hub",
            "ground_reference",
            "members",
        ],
    )
}

fn context_focus_row(g: &mut Gen) -> Value {
    let mut part_props = vec![("row_type", konst("part"))];
    part_props.extend(context_part_row_props(g));

    let mut net_props = vec![
        ("row_type", konst("net")),
        ("kind", konst("net")),
        ("key", string()),
    ];
    push_frag_part_of(&mut net_props, false);
    net_props.extend([
        ("name", string()),
        ("net_kind", context_net_kind()),
        ("pins", u64_()),
        ("hub", boolean()),
        ("ground_reference", boolean()),
        ("summary", string()),
        (
            "members",
            array(g.r("ContextNetMember", context_net_member)),
        ),
        ("members_truncated", boolean()),
        (
            "text_handles",
            array(g.r("ContextTextTruncation", context_text_truncation)),
        ),
    ]);

    one_of(vec![
        obj(
            part_props,
            &[
                "row_type",
                "kind",
                "id",
                "designator",
                "symbol",
                "value",
                "pins",
            ],
        ),
        obj(
            net_props,
            &[
                "row_type",
                "kind",
                "key",
                "name",
                "net_kind",
                "pins",
                "hub",
                "ground_reference",
                "summary",
            ],
        ),
    ])
}

fn context_path_step(g: &mut Gen) -> Value {
    let mut part_props = vec![("path_role", konst("part"))];
    part_props.extend(context_part_row_props(g));

    let net_props = vec![
        ("path_role", konst("net")),
        ("kind", konst("net")),
        ("key", string()),
        ("name", string()),
        ("net_kind", context_net_kind()),
        ("pins", u64_()),
        ("hub", boolean()),
    ];

    one_of(vec![
        obj(
            part_props,
            &[
                "path_role",
                "kind",
                "id",
                "designator",
                "symbol",
                "value",
                "pins",
            ],
        ),
        obj(
            net_props,
            &[
                "path_role",
                "kind",
                "key",
                "name",
                "net_kind",
                "pins",
                "hub",
            ],
        ),
    ])
}

fn context_net_endpoint(_: &mut Gen) -> Value {
    let mut props = vec![("key", string())];
    push_prefix_part_of(&mut props, "key_part", "key_of");
    props.push(("name", string()));
    push_prefix_part_of(&mut props, "name_part", "name_of");
    obj(props, &["key", "name"])
}

fn context_since_row(g: &mut Gen) -> Value {
    let ep = g.r("ContextNetEndpoint", context_net_endpoint);
    let th_schema = array(g.r("ContextTextTruncation", context_text_truncation));
    let th = || th_schema.clone();
    let nullable_str = || one_of(vec![string(), json!({ "type": "null" })]);

    let mut split_props = Vec::new();
    push_frag_part_of(&mut split_props, true);
    split_props.push(("from", ep.clone()));
    push_prefix_part_of(&mut split_props, "from_part", "from_of");
    split_props.push(("to", array(ep.clone())));
    push_prefix_part_of(&mut split_props, "endpoint_part", "endpoint_of");
    split_props.push(("text_handles", th()));

    let mut merge_props = Vec::new();
    push_frag_part_of(&mut merge_props, true);
    merge_props.push(("from", array(ep.clone())));
    push_prefix_part_of(&mut merge_props, "endpoint_part", "endpoint_of");
    merge_props.push(("to", ep.clone()));
    push_prefix_part_of(&mut merge_props, "to_part", "to_of");
    merge_props.push(("text_handles", th()));

    let mut rename_props = Vec::new();
    push_frag_part_of(&mut rename_props, true);
    rename_props.push(("from", ep.clone()));
    rename_props.push(("to", ep.clone()));
    rename_props.push(("text_handles", th()));

    let mut move_props = Vec::new();
    push_frag_part_of(&mut move_props, true);
    move_props.push(("member", string()));
    push_prefix_part_of(&mut move_props, "member_part", "member_of");
    move_props.push(("from", ep.clone()));
    move_props.push(("to", ep.clone()));
    move_props.push(("text_handles", th()));

    let mut value_props = vec![("key", string())];
    push_prefix_part_of(&mut value_props, "frag_part", "frag_of");
    value_props.extend([("part", string()), ("designator", string())]);
    push_prefix_part_of(&mut value_props, "designator_part", "designator_of");
    value_props.push(("from", string()));
    push_prefix_part_of(&mut value_props, "from_part", "from_of");
    value_props.push(("to", string()));
    push_prefix_part_of(&mut value_props, "to_part", "to_of");
    value_props.push(("text_handles", th()));

    let mut param_props = vec![("key", string())];
    push_prefix_part_of(&mut param_props, "frag_part", "frag_of");
    param_props.extend([("part", string()), ("designator", string())]);
    push_prefix_part_of(&mut param_props, "designator_part", "designator_of");
    param_props.push(("name", string()));
    push_prefix_part_of(&mut param_props, "name_part", "name_of");
    param_props.push(("from", nullable_str()));
    push_prefix_part_of(&mut param_props, "from_part", "from_of");
    param_props.push(("to", nullable_str()));
    push_prefix_part_of(&mut param_props, "to_part", "to_of");
    param_props.push(("text_handles", th()));

    let mut def_props = vec![("key", string())];
    push_prefix_part_of(&mut def_props, "frag_part", "frag_of");
    def_props.extend([("part", string()), ("designator", string())]);
    push_prefix_part_of(&mut def_props, "designator_part", "designator_of");
    def_props.push(("from_source_id", string()));
    push_prefix_part_of(&mut def_props, "from_part", "from_of");
    def_props.push(("to_source_id", string()));
    push_prefix_part_of(&mut def_props, "to_part", "to_of");

    let mut designator_props = vec![("key", string())];
    push_prefix_part_of(&mut designator_props, "frag_part", "frag_of");
    designator_props.push(("part", string()));
    designator_props.push(("from", string()));
    push_prefix_part_of(&mut designator_props, "from_part", "from_of");
    designator_props.push(("to", string()));
    push_prefix_part_of(&mut designator_props, "to_part", "to_of");
    designator_props.push(("text_handles", th()));

    let mut label_props = Vec::new();
    push_frag_part_of(&mut label_props, true);
    label_props.push(("label", string()));
    label_props.push(("from", string()));
    push_prefix_part_of(&mut label_props, "from_part", "from_of");
    label_props.push(("to", string()));
    push_prefix_part_of(&mut label_props, "to_part", "to_of");
    label_props.push(("text_handles", th()));

    let mut add_part_props = vec![("key", string())];
    push_prefix_part_of(&mut add_part_props, "frag_part", "frag_of");
    add_part_props.extend([("part", string()), ("designator", string())]);
    push_prefix_part_of(&mut add_part_props, "designator_part", "designator_of");
    add_part_props.push(("value", string()));
    push_prefix_part_of(&mut add_part_props, "value_part", "value_of");
    add_part_props.push(("text_handles", th()));

    let mut remove_part_props = vec![("key", string())];
    push_prefix_part_of(&mut remove_part_props, "frag_part", "frag_of");
    remove_part_props.extend([("part", string()), ("designator", string())]);
    push_prefix_part_of(&mut remove_part_props, "designator_part", "designator_of");
    remove_part_props.push(("value", string()));
    push_prefix_part_of(&mut remove_part_props, "value_part", "value_of");

    let mut add_label_props = Vec::new();
    push_frag_part_of(&mut add_label_props, true);
    add_label_props.extend([("label", string()), ("text", string())]);
    push_prefix_part_of(&mut add_label_props, "text_part", "text_of");
    add_label_props.push(("net", ep.clone()));
    add_label_props.push(("text_handles", th()));

    let mut remove_label_props = Vec::new();
    push_frag_part_of(&mut remove_label_props, true);
    remove_label_props.extend([("label", string()), ("text", string())]);
    push_prefix_part_of(&mut remove_label_props, "text_part", "text_of");
    remove_label_props.push(("net", ep));

    let mut since_finding_props = vec![("added", boolean())];
    push_frag_part_of(&mut since_finding_props, true);
    since_finding_props.push(("id", string()));
    push_prefix_part_of(&mut since_finding_props, "id_part", "id_of");
    since_finding_props.push(("handles", array(string())));
    push_prefix_part_of(&mut since_finding_props, "handle_part", "handle_of");

    tagged(
        "kind",
        vec![
            (
                "truncated",
                vec![
                    ("message", string()),
                    ("requested", u64_()),
                    ("base", u64_()),
                    ("current", u64_()),
                ],
                &["message", "requested", "base", "current"],
            ),
            ("split", split_props, &["from", "to"]),
            ("merge", merge_props, &["from", "to"]),
            ("rename", rename_props, &["from", "to"]),
            ("move", move_props, &["member", "from", "to"]),
            ("value", value_props, &["part", "designator", "from", "to"]),
            (
                "param",
                param_props,
                &["part", "designator", "name", "from", "to"],
            ),
            (
                "def",
                def_props,
                &["part", "designator", "from_source_id", "to_source_id"],
            ),
            ("designator", designator_props, &["part", "from", "to"]),
            ("label", label_props, &["label", "from", "to"]),
            ("add_part", add_part_props, &["part", "designator", "value"]),
            (
                "remove_part",
                remove_part_props,
                &["part", "designator", "value"],
            ),
            ("add_label", add_label_props, &["label", "text"]),
            ("remove_label", remove_label_props, &["label", "text"]),
            ("finding", since_finding_props, &["added", "id", "handles"]),
        ],
    )
}

fn context_finding_row(_: &mut Gen) -> Value {
    let mut props = vec![("kind", konst("finding"))];
    push_frag_part_of(&mut props, true);
    props.push(("id", string()));
    push_prefix_part_of(&mut props, "id_part", "id_of");
    props.extend([
        ("tier", uint(u8::MAX.into())),
        ("severity", enum_of(["error", "warning", "info"])),
        ("evidence", string()),
        ("handles", array(string())),
    ]);
    push_prefix_part_of(&mut props, "handle_part", "handle_of");
    obj(
        props,
        &["kind", "id", "tier", "severity", "evidence", "handles"],
    )
}

fn context_check_net_evidence(_: &mut Gen) -> Value {
    obj(
        vec![
            ("role", string()),
            ("name", string()),
            ("key", string()),
            ("net_kind", context_net_kind()),
            ("pins", u64_()),
            ("hub", boolean()),
        ],
        &["role", "name", "key", "net_kind", "pins", "hub"],
    )
}

fn context_check_row(g: &mut Gen) -> Value {
    let mut props = vec![("kind", konst("check"))];
    push_frag_part_of(&mut props, true);
    props.extend([
        ("mode", enum_of(["pin_on_net", "share_net"])),
        ("matched", boolean()),
        ("left", string()),
        ("right", string()),
        (
            "evidence_nets",
            array(g.r("ContextCheckNetEvidence", context_check_net_evidence)),
        ),
    ]);
    obj(
        props,
        &["kind", "mode", "matched", "left", "right", "evidence_nets"],
    )
}

fn context_summary_row(_: &mut Gen) -> Value {
    tagged(
        "kind",
        vec![
            (
                "rail",
                vec![
                    ("name", string()),
                    ("key", string()),
                    ("net_kind", context_net_kind()),
                    ("pins", u64_()),
                    ("hub", boolean()),
                    ("ground_reference", boolean()),
                ],
                &["name", "key", "net_kind", "pins", "hub", "ground_reference"],
            ),
            (
                "top_net",
                vec![
                    ("name", string()),
                    ("key", string()),
                    ("net_kind", context_net_kind()),
                    ("pins", u64_()),
                    ("hub", boolean()),
                ],
                &["name", "key", "net_kind", "pins", "hub"],
            ),
            (
                "finding_summary",
                vec![
                    ("tier0", u64_()),
                    ("tier1", u64_()),
                    ("tier2", u64_()),
                    ("tier3", u64_()),
                    ("total", u64_()),
                ],
                &["tier0", "tier1", "tier2", "tier3", "total"],
            ),
        ],
    )
}

fn context_text_row(_: &mut Gen) -> Value {
    obj(
        vec![
            ("kind", konst("text")),
            ("handle", string()),
            ("offset", u64_()),
            ("total_bytes", u64_()),
            ("text", string()),
        ],
        &["kind", "handle", "offset", "total_bytes", "text"],
    )
}

fn context_view_row(g: &mut Gen) -> Value {
    one_of(vec![
        g.r("ContextFocusRow", context_focus_row),
        g.r("ContextPathStep", context_path_step),
        g.r("ContextPartRow", context_part_row),
        g.r("ContextNetRow", context_net_row),
        g.r("ContextSinceRow", context_since_row),
        g.r("ContextFindingRow", context_finding_row),
        g.r("ContextCheckRow", context_check_row),
        g.r("ContextSummaryRow", context_summary_row),
        g.r("ContextTextRow", context_text_row),
    ])
}

fn context_view_counts(_: &mut Gen) -> Value {
    obj(
        vec![
            ("total", u64_()),
            ("shown", u64_()),
            ("parts", u64_()),
            ("pins", u64_()),
            ("nets", u64_()),
            ("hubs", u64_()),
            ("rails", u64_()),
            ("events", u64_()),
            ("hops", u64_()),
            ("found", u64_()),
            ("matched", u64_()),
            ("depth", uint(u8::MAX.into())),
            ("tier0", u64_()),
            ("tier1", u64_()),
            ("tier2", u64_()),
            ("tier3", u64_()),
            ("truncated", u64_()),
        ],
        &[],
    )
}

fn context_elided_info(_: &mut Gen) -> Value {
    obj(
        vec![("count", u64_()), ("next", string())],
        &["count", "next"],
    )
}

fn context_rendered_view(g: &mut Gen) -> Value {
    obj(
        vec![
            (
                "view",
                enum_of([
                    "summary", "outline", "net", "focus", "since", "findings", "path", "check",
                    "text",
                ]),
            ),
            ("revision", u64_()),
            ("counts", g.r("ContextViewCounts", context_view_counts)),
            ("elided", g.r("ContextElidedInfo", context_elided_info)),
            ("lines", array(string())),
            ("rows", array(g.r("ContextViewRow", context_view_row))),
        ],
        &["view", "revision", "counts"],
    )
}

fn context_result(g: &mut Gen) -> Value {
    obj(
        vec![(
            "views",
            array(g.r("ContextRenderedView", context_rendered_view)),
        )],
        &["views"],
    )
}

/// The params definition of `op`. Exhaustive, with no wildcard arm.
const fn params_def(op: OpName) -> (&'static str, Build) {
    match op {
        OpName::Capabilities | OpName::New => ("NoArgs", no_args),
        OpName::Open => ("OpenArgs", open_args),
        OpName::Close => ("CloseArgs", close_args),
        OpName::Inspect => ("InspectArgs", inspect_args),
        OpName::Query => ("QueryArgs", query_args),
        OpName::Nets => ("NetsArgs", nets_args),
        OpName::Preview => ("EditArgs", edit_args),
        OpName::Validate | OpName::ApplyJob => ("ValidateArgs", validate_args),
        OpName::Apply => ("ApplyArgs", apply_args),
        OpName::Undo | OpName::Redo => ("RevArgs", rev_args),
        OpName::Save => ("SaveArgs", save_args),
        OpName::RequestStatus => ("KeyArgs", key_args),
        OpName::Route => ("RouteArgs", route_args),
        OpName::Snap => ("SnapArgs", snap_args),
        OpName::Hit => ("HitArgs", hit_args),
        OpName::RenderSvg => ("RenderSvgArgs", render_svg_args),
        OpName::JobStatus | OpName::JobCancel => ("JobArgs", job_args),
        OpName::SimErc => ("SimErcArgs", sim_erc_args),
        OpName::SimRun => ("SimRunArgs", sim_run_args),
        OpName::SimResults => ("SimResultsArgs", sim_results_args),
        OpName::SimMeasure => ("SimMeasureArgs", sim_measure_args),
        OpName::Context => ("ContextArgs", context_args),
    }
}

fn request(g: &mut Gen) -> Value {
    let alternatives = OpName::ALL
        .iter()
        .filter(|&&op| spec(op).available)
        .map(|&op| {
            let (name, build) = params_def(op);
            let mut props = vec![("op", konst(op.as_str())), ("params", g.r(name, build))];
            if spec(op).idempotency_key {
                props.push(("idempotency_key", string()));
            }
            obj(props, &["op", "params"])
        })
        .collect();
    let mut s = one_of(alternatives);
    s["type"] = "object".into();
    s
}

// ---- errors --------------------------------------------------------------------------------

fn blocker(g: &mut Gen) -> Value {
    let w = g.r("WireRef", wire_ref);
    tagged(
        "kind",
        vec![
            (
                "pin",
                vec![("part", g.r("PartRef", part_ref)), ("pin", u32_())],
                &["part", "pin"],
            ),
            ("body", vec![("part", g.r("PartRef", part_ref))], &["part"]),
            ("wire_end", vec![("wire", w.clone())], &["wire"]),
            ("wire_body", vec![("wire", w.clone())], &["wire"]),
            (
                "label",
                vec![("label", g.r("LabelRef", label_ref))],
                &["label"],
            ),
            ("overlap", vec![("wire", w)], &["wire"]),
            ("sheet", vec![], &[]),
        ],
    )
}

/// The `details` schema of `code`. Exhaustive, with no wildcard arm.
fn details(g: &mut Gen, code: ErrorCode) -> Value {
    let item = |g: &mut Gen| obj(vec![("item", g.r("ItemRef", item_ref))], &["item"]);
    match code {
        ErrorCode::SchemaViolation => obj(vec![("path", string())], &["path"]),
        ErrorCode::LimitExceeded => obj(
            vec![
                (
                    "limit",
                    enum_of([
                        "request_bytes",
                        "file_bytes",
                        "operations",
                        "page_size",
                        "open_documents",
                        "context_views",
                        "context_budget",
                    ]),
                ),
                ("value", u64_()),
            ],
            &["limit", "value"],
        ),
        ErrorCode::MissingItem | ErrorCode::DuplicateItem => item(g),
        ErrorCode::InvalidTextField => obj(
            vec![("item", g.r("ItemRef", item_ref)), ("field", text_field(g))],
            &["item", "field"],
        ),
        ErrorCode::FollowNoRoute => obj(
            vec![
                ("from", g.r("Point", point)),
                ("to", g.r("Point", point)),
                ("blocker", g.r("Blocker", blocker)),
            ],
            &["from", "to", "blocker"],
        ),
        ErrorCode::SegmentBlocked => obj(vec![("blocker", g.r("Blocker", blocker))], &["blocker"]),
        ErrorCode::WireCapture => obj(
            vec![
                ("wire", g.r("WireRef", wire_ref)),
                ("blocker", g.r("Blocker", blocker)),
            ],
            &["wire", "blocker"],
        ),
        ErrorCode::OffLattice => obj(vec![("at", g.r("Point", point))], &["at"]),
        ErrorCode::StaleRevision => obj(
            vec![("expected", u64_()), ("actual", u64_())],
            &["expected", "actual"],
        ),
        ErrorCode::ApprovalRequired => obj(
            vec![
                ("approval_id", string()),
                ("tier", uint(u8::MAX.into())),
                (
                    "effect",
                    enum_of(["edit", "write_file", "overwrite_file", "discard_unsaved"]),
                ),
                ("effect_digest", string()),
            ],
            &["approval_id", "tier", "effect", "effect_digest"],
        ),
        ErrorCode::SimErcFailed => obj(
            vec![("diagnostics", array(g.r("ErcDiagnostic", erc_diagnostic)))],
            &["diagnostics"],
        ),
        ErrorCode::SimEngineUnavailable => obj(
            vec![("engine", g.r("EngineName", engine_name))],
            &["engine"],
        ),
        ErrorCode::SimNotReady => obj(
            vec![
                ("sim_run_id", g.r("JobId", job_id)),
                (
                    "state",
                    enum_of([
                        "queued",
                        "running",
                        "succeeded",
                        "failed",
                        "cancelled_by_client",
                        "cancelled_by_system",
                    ]),
                ),
            ],
            &["sim_run_id", "state"],
        ),
        ErrorCode::SimSignalNotFound => {
            obj(vec![("sim_run_id", g.r("JobId", job_id))], &["sim_run_id"])
        }
        ErrorCode::SimFailed => obj(
            vec![
                (
                    "kind",
                    enum_of([
                        "singular_matrix",
                        "no_convergence",
                        "timestep_too_small",
                        "worker_crashed",
                        "result_cap_reached",
                        "invalid_analysis",
                        "lower_error",
                    ]),
                ),
                ("parts", array(g.r("PartRef", part_ref))),
                ("nets", array(g.r("NetKey", net_key))),
            ],
            &["kind", "parts", "nets"],
        ),
        ErrorCode::UnknownItem => obj(vec![("suggestions", array(string()))], &[]),
        ErrorCode::AmbiguousHandle => obj(
            vec![("candidate_count", u64_()), ("candidates", array(string()))],
            &["candidate_count", "candidates"],
        ),
        ErrorCode::InvalidRequest
        | ErrorCode::UnknownOperation
        | ErrorCode::UnsupportedInMode
        | ErrorCode::ProtocolVersionUnsupported
        | ErrorCode::DocumentNotFound
        | ErrorCode::UnknownSymbol
        | ErrorCode::OutOfBounds
        | ErrorCode::InvalidWire
        | ErrorCode::PreviewMismatch
        | ErrorCode::IdempotencyConflict
        | ErrorCode::UserGestureInProgress
        | ErrorCode::NothingToUndo
        | ErrorCode::NothingToRedo
        | ErrorCode::ApprovalDenied
        | ErrorCode::PathOutsideRoot
        | ErrorCode::FileExists
        | ErrorCode::IoError
        | ErrorCode::UnsupportedFileVersion
        | ErrorCode::Cancelled
        | ErrorCode::JobNotFound
        | ErrorCode::StaleCursor
        | ErrorCode::UnknownRevision
        | ErrorCode::Internal => obj(vec![], &[]),
    }
}

fn error_code(_: &mut Gen) -> Value {
    enum_of(ErrorCode::ALL.iter().map(|c| c.as_str()))
}

fn agent_error(g: &mut Gen) -> Value {
    let mut s = obj(
        vec![
            ("code", g.r("ErrorCode", error_code)),
            ("message", string()),
            ("retryable", boolean()),
            ("details", json!({ "type": "object" })),
            ("hint", string()),
        ],
        &["code", "message", "retryable", "details"],
    );
    let by_code = ErrorCode::ALL
        .iter()
        .map(|&code| {
            json!({
                "properties": {
                    "code": konst(code.as_str()),
                    "retryable": konst(code.retryable()),
                    "details": details(g, code),
                }
            })
        })
        .collect();
    s["oneOf"] = Value::Array(by_code);
    described(s, "A structured error (AD6, section 9.4).")
}

// ---- results -------------------------------------------------------------------------------

fn warning(_: &mut Gen) -> Value {
    obj(
        vec![("code", string()), ("message", string())],
        &["code", "message"],
    )
}

fn doc_info(_: &mut Gen) -> Value {
    obj(vec![("path", string()), ("dirty", boolean())], &["dirty"])
}

fn close_result(_: &mut Gen) -> Value {
    obj(vec![("discarded", boolean())], &["discarded"])
}

fn summary(_: &mut Gen) -> Value {
    obj(
        vec![("parts", u64_()), ("wires", u64_()), ("labels", u64_())],
        &["parts", "wires", "labels"],
    )
}

fn part_body(g: &mut Gen) -> Value {
    obj(
        vec![
            ("symbol", string()),
            ("at", g.r("Point", point)),
            ("orient", g.r("Orient", orient)),
            ("designator", string()),
            ("value", string()),
        ],
        &["symbol", "at", "orient", "designator", "value"],
    )
}

fn wire_body(g: &mut Gen) -> Value {
    let p = g.r("Point", point);
    obj(vec![("a", p.clone()), ("b", p)], &["a", "b"])
}

fn label_body(g: &mut Gen) -> Value {
    obj(
        vec![("at", g.r("Point", point)), ("text", string())],
        &["at", "text"],
    )
}

fn item(g: &mut Gen) -> Value {
    one_of(vec![
        obj(
            vec![
                ("id", g.r("PartRef", part_ref)),
                ("part", g.r("PartBody", part_body)),
            ],
            &["id", "part"],
        ),
        obj(
            vec![
                ("id", g.r("WireRef", wire_ref)),
                ("wire", g.r("WireBody", wire_body)),
            ],
            &["id", "wire"],
        ),
        obj(
            vec![
                ("id", g.r("LabelRef", label_ref)),
                ("label", g.r("LabelBody", label_body)),
            ],
            &["id", "label"],
        ),
    ])
}

fn items_page(g: &mut Gen) -> Value {
    obj(
        vec![
            ("items", array(g.r("Item", item))),
            ("next_cursor", string()),
        ],
        &["items"],
    )
}

fn pin_ref(g: &mut Gen) -> Value {
    obj(
        vec![("part", g.r("PartRef", part_ref)), ("pin", u32_())],
        &["part", "pin"],
    )
}

fn net_key(g: &mut Gen) -> Value {
    described(
        tagged(
            "kind",
            vec![
                (
                    "pin",
                    vec![("part", g.r("PartRef", part_ref)), ("pin", u32_())],
                    &["part", "pin"],
                ),
                ("wire", vec![("wire", g.r("WireRef", wire_ref))], &["wire"]),
                (
                    "label",
                    vec![("label", g.r("LabelRef", label_ref))],
                    &["label"],
                ),
            ],
        ),
        "Lowest pin, else lowest wire, else lowest label (AD8).",
    )
}

fn net(g: &mut Gen) -> Value {
    obj(
        vec![
            ("key", g.r("NetKey", net_key)),
            ("pins", array(g.r("PinRef", pin_ref))),
            ("wires", array(g.r("WireRef", wire_ref))),
            ("labels", array(g.r("LabelRef", label_ref))),
        ],
        &["key", "pins", "wires", "labels"],
    )
}

fn inspect_result(g: &mut Gen) -> Value {
    obj(
        vec![
            ("summary", g.r("Summary", summary)),
            ("items", g.r("ItemsPage", items_page)),
            ("nets", array(g.r("Net", net))),
        ],
        &[],
    )
}

fn nets_result(g: &mut Gen) -> Value {
    obj(vec![("nets", array(g.r("Net", net)))], &["nets"])
}

fn change(g: &mut Gen) -> Value {
    let ids = array(g.r("ItemRef", item_ref));
    obj(
        vec![
            ("revision", u64_()),
            ("dirty", g.r("Bounds", bounds)),
            ("added", ids.clone()),
            ("removed", ids),
            ("nets_changed", boolean()),
        ],
        &["revision", "added", "removed", "nets_changed"],
    )
}

fn modified(g: &mut Gen) -> Value {
    let pair = |id: Value, body: Value| {
        obj(
            vec![("id", id), ("before", body.clone()), ("after", body)],
            &["id", "before", "after"],
        )
    };
    one_of(vec![
        pair(g.r("PartRef", part_ref), g.r("PartBody", part_body)),
        pair(g.r("WireRef", wire_ref), g.r("WireBody", wire_body)),
        pair(g.r("LabelRef", label_ref), g.r("LabelBody", label_body)),
    ])
}

fn diff(g: &mut Gen) -> Value {
    let items = array(g.r("Item", item));
    obj(
        vec![
            ("added", items.clone()),
            ("removed", items),
            ("modified", array(g.r("Modified", modified))),
            ("truncated", boolean()),
        ],
        &["added", "removed", "modified", "truncated"],
    )
}

fn validate_result(g: &mut Gen) -> Value {
    obj(
        vec![("base_revision", u64_()), ("change", g.r("Change", change))],
        &["base_revision", "change"],
    )
}

fn preview_result(g: &mut Gen) -> Value {
    obj(
        vec![
            ("preview_id", g.r("PreviewId", preview_id)),
            ("base_revision", u64_()),
            ("change", g.r("Change", change)),
            ("diff", g.r("Diff", diff)),
            ("circuit", g.r("ContextRenderedView", context_rendered_view)),
        ],
        &["preview_id", "base_revision", "change", "diff"],
    )
}

fn edit_result(g: &mut Gen) -> Value {
    obj(
        vec![
            ("change", g.r("Change", change)),
            ("diff", g.r("Diff", diff)),
            ("circuit", g.r("ContextRenderedView", context_rendered_view)),
        ],
        &["change", "diff"],
    )
}

fn change_result(g: &mut Gen) -> Value {
    obj(vec![("change", g.r("Change", change))], &["change"])
}

fn save_result(_: &mut Gen) -> Value {
    obj(
        vec![("path", string()), ("saved_revision", u64_())],
        &["path", "saved_revision"],
    )
}

fn op_name(_: &mut Gen) -> Value {
    enum_of(OpName::ALL.iter().map(|op| op.as_str()))
}

/// `applied` (edits) or `accepted` (job starts) names the stored response operation in `op`.
/// These operations take an idempotency key (section 11.2), and the response is a success of that operation.
fn request_status(g: &mut Gen) -> Value {
    let mut alternatives = vec![obj(vec![("status", konst("not_run"))], &["status"])];
    for &op in OpName::ALL {
        if let Some((name, build)) = success_def(op) {
            alternatives.push(obj(
                vec![
                    (
                        "status",
                        konst(if op == OpName::ApplyJob {
                            "accepted"
                        } else {
                            "applied"
                        }),
                    ),
                    ("op", konst(op.as_str())),
                    ("revision", u64_()),
                    ("response", g.r(name, build)),
                ],
                &["status", "op", "revision", "response"],
            ));
        }
    }
    alternatives.push(obj(
        vec![
            ("status", konst("failed")),
            ("error", g.r("Error", agent_error)),
        ],
        &["status", "error"],
    ));
    one_of(alternatives)
}

fn progress(_: &mut Gen) -> Value {
    obj(
        vec![
            ("completed", u64_()),
            ("total", u64_()),
            ("unit", string()),
            ("message", string()),
        ],
        &["completed", "unit"],
    )
}

fn job_state(g: &mut Gen) -> Value {
    obj(
        vec![
            ("job_id", g.r("JobId", job_id)),
            (
                "state",
                enum_of([
                    "queued",
                    "running",
                    "succeeded",
                    "failed",
                    "cancelled_by_client",
                    "cancelled_by_system",
                ]),
            ),
            ("progress", g.r("Progress", progress)),
            ("error", g.r("Error", agent_error)),
        ],
        &["job_id", "state"],
    )
}

fn catalog(g: &mut Gen) -> Value {
    let strings = array(string());
    let units = obj(
        vec![
            ("grid_nm", u32_()),
            ("pin_lattice_nm", u32_()),
            ("sheet_limit_nm", u32_()),
        ],
        &["grid_nm", "pin_lattice_nm", "sheet_limit_nm"],
    );
    let limits = obj(
        vec![
            ("request_bytes", u64_()),
            ("file_bytes", u64_()),
            ("operations_per_request", u64_()),
            ("default_page_size", u32_()),
            ("max_page_size", u32_()),
            ("idempotency_cache_entries", u32_()),
            ("open_documents", u32_()),
        ],
        &[
            "request_bytes",
            "file_bytes",
            "operations_per_request",
            "default_page_size",
            "max_page_size",
            "idempotency_cache_entries",
            "open_documents",
        ],
    );
    let operation = obj(
        vec![
            ("name", g.r("OpName", op_name)),
            ("tool", string()),
            ("tiers", array(uint(u8::MAX.into()))),
            ("read_only", boolean()),
            ("destructive", boolean()),
            ("idempotent", boolean()),
            ("idempotency_key", boolean()),
            ("params_schema", string()),
            ("arguments_schema", string()),
            ("response_schema", string()),
            ("description", string()),
        ],
        &[
            "name",
            "tool",
            "tiers",
            "read_only",
            "destructive",
            "idempotent",
            "idempotency_key",
            "params_schema",
            "arguments_schema",
            "response_schema",
            "description",
        ],
    );
    let edit_operation = obj(
        vec![
            (
                "name",
                enum_of(EditOpName::ALL.iter().map(|op| op.as_str())),
            ),
            ("command", string()),
            ("description", string()),
        ],
        &["name", "command", "description"],
    );
    let error_code = obj(
        vec![
            ("code", g.r("ErrorCode", error_code)),
            ("retryable", boolean()),
        ],
        &["code", "retryable"],
    );
    obj(
        vec![
            ("protocol_revisions", strings.clone()),
            ("units", units),
            ("limits", limits),
            ("operations", array(operation)),
            ("edit_operations", array(edit_operation)),
            ("orientations", strings.clone()),
            ("text_fields", strings),
            ("error_codes", array(error_code)),
        ],
        &[
            "protocol_revisions",
            "units",
            "limits",
            "operations",
            "edit_operations",
            "orientations",
            "text_fields",
            "error_codes",
        ],
    )
}

fn route_result(g: &mut Gen) -> Value {
    described(
        tagged(
            "status",
            vec![
                (
                    "routed",
                    vec![("wires", array(g.r("WireBody", wire_body)))],
                    &["wires"],
                ),
                (
                    "blocked",
                    vec![("blocker", g.r("Blocker", blocker))],
                    &["blocker"],
                ),
            ],
        ),
        "The planned orthogonal route segments, or the first obstruction on the best candidate (WD4, WINV10).",
    )
}

fn snap_result(g: &mut Gen) -> Value {
    let p = g.r("Point", point);
    let w = g.r("WireRef", wire_ref);
    described(
        tagged(
            "kind",
            vec![
                (
                    "pin",
                    vec![
                        ("part", g.r("PartRef", part_ref)),
                        ("pin", u32_()),
                        ("at", p.clone()),
                    ],
                    &["part", "pin", "at"],
                ),
                (
                    "wire_end",
                    vec![("wire", w.clone()), ("at", p.clone())],
                    &["wire", "at"],
                ),
                ("junction", vec![("at", p.clone())], &["at"]),
                (
                    "wire_body",
                    vec![("wire", w), ("at", p.clone())],
                    &["wire", "at"],
                ),
                ("grid", vec![("at", p)], &["at"]),
            ],
        ),
        "Priority snap target in world nanometres (WD5).",
    )
}

fn hit_target(g: &mut Gen) -> Value {
    obj(
        vec![
            ("item", g.r("ItemRef", item_ref)),
            ("at", g.r("Point", point)),
        ],
        &["item", "at"],
    )
}

fn hit_result(g: &mut Gen) -> Value {
    obj(vec![("hit", g.r("HitTarget", hit_target))], &[])
}

fn render_svg_result(_: &mut Gen) -> Value {
    obj(
        vec![(
            "svg",
            described(string(), "Rendered SVG markup (A2.4, INV6)."),
        )],
        &["svg"],
    )
}

/// The result definition of `op`. Exhaustive, with no wildcard arm.
const fn result_def(op: OpName) -> (&'static str, Build) {
    match op {
        OpName::Capabilities => ("Catalog", catalog),
        OpName::New | OpName::Open => ("DocInfo", doc_info),
        OpName::Close => ("CloseResult", close_result),
        OpName::Inspect => ("InspectResult", inspect_result),
        OpName::Query => ("ItemsPage", items_page),
        OpName::Nets => ("NetsResult", nets_result),
        OpName::Validate => ("ValidateResult", validate_result),
        OpName::Preview => ("PreviewResult", preview_result),
        OpName::Apply => ("EditResult", edit_result),
        OpName::Undo | OpName::Redo => ("ChangeResult", change_result),
        OpName::Save => ("SaveResult", save_result),
        OpName::RequestStatus => ("RequestStatus", request_status),
        OpName::Route => ("RouteResult", route_result),
        OpName::Snap => ("SnapResult", snap_result),
        OpName::Hit => ("HitResult", hit_result),
        OpName::RenderSvg => ("RenderSvgResult", render_svg_result),
        OpName::ApplyJob | OpName::SimRun => ("JobStart", job_state),
        OpName::JobStatus | OpName::JobCancel => ("JobState", job_state),
        OpName::SimErc => ("SimErcResult", sim_erc_result),
        OpName::SimResults => ("SimResultsResult", sim_results_result),
        OpName::SimMeasure => ("SimMeasureResult", sim_measure_result),
        OpName::Context => ("ContextResult", context_result),
    }
}

/// The `required` list of a successful envelope: a document's result carries `doc_id` and
/// `revision` (AD4).
fn success_required(document: bool) -> Value {
    if document {
        json!(["result", "doc_id", "revision"])
    } else {
        json!(["result"])
    }
}

/// The envelope of section 9.1 with `result` as given.
fn envelope(g: &mut Gen, result: Value, document: bool) -> Value {
    let mut s = obj(
        vec![
            ("schema", konst(SCHEMA)),
            ("doc_id", g.r("DocId", doc_id)),
            ("revision", u64_()),
            ("result", result),
            ("error", g.r("Error", agent_error)),
            ("warnings", array(g.r("Warning", warning))),
        ],
        &["schema", "warnings"],
    );
    // Mutual exclusion holds on its own, whatever a branch requires besides.
    s["not"] = json!({ "required": ["result", "error"] });
    s["oneOf"] = json!([
        { "required": success_required(document) },
        { "required": ["error"] },
    ]);
    s
}

/// The envelope of a successful response to `op`: `result` required, no `error`.
fn success(g: &mut Gen, op: OpName) -> Value {
    let (name, build) = result_def(op);
    obj(
        vec![
            ("schema", konst(SCHEMA)),
            ("doc_id", g.r("DocId", doc_id)),
            ("revision", u64_()),
            ("result", g.r(name, build)),
            ("warnings", array(g.r("Warning", warning))),
        ],
        &["schema", "doc_id", "revision", "result", "warnings"],
    )
}

fn apply_success(g: &mut Gen) -> Value {
    success(g, OpName::Apply)
}

fn apply_job_success(g: &mut Gen) -> Value {
    success(g, OpName::ApplyJob)
}

fn undo_success(g: &mut Gen) -> Value {
    success(g, OpName::Undo)
}

fn redo_success(g: &mut Gen) -> Value {
    success(g, OpName::Redo)
}

fn save_success(g: &mut Gen) -> Value {
    success(g, OpName::Save)
}

/// The stored-success definition of an operation that takes an idempotency key. Exhaustive;
/// a test checks it agrees with `spec(op).idempotency_key`.
const fn success_def(op: OpName) -> Option<(&'static str, Build)> {
    match op {
        OpName::Apply => Some(("ApplySuccess", apply_success)),
        OpName::ApplyJob => Some(("ApplyJobSuccess", apply_job_success)),
        OpName::Undo => Some(("UndoSuccess", undo_success)),
        OpName::Redo => Some(("RedoSuccess", redo_success)),
        OpName::Save => Some(("SaveSuccess", save_success)),
        OpName::Capabilities
        | OpName::New
        | OpName::Open
        | OpName::Close
        | OpName::Inspect
        | OpName::Query
        | OpName::Nets
        | OpName::Validate
        | OpName::Preview
        | OpName::RequestStatus
        | OpName::Route
        | OpName::Snap
        | OpName::Hit
        | OpName::RenderSvg
        | OpName::JobStatus
        | OpName::JobCancel
        | OpName::SimErc
        | OpName::SimRun
        | OpName::SimResults
        | OpName::SimMeasure
        | OpName::Context => None,
    }
}

/// The envelope of any available operation: an error, a document's result with `doc_id` and
/// `revision`, or another result. `anyOf`, because two results may share a shape.
fn response_any(g: &mut Gen) -> Value {
    let mut seen = Vec::new();
    let (mut documents, mut others) = (Vec::new(), Vec::new());
    for &op in OpName::ALL.iter().filter(|&&op| spec(op).available) {
        let (name, build) = result_def(op);
        if !seen.contains(&name) {
            seen.push(name);
            let r = g.r(name, build);
            if spec(op).document {
                documents.push(r);
            } else {
                others.push(r);
            }
        }
    }
    let mut s = obj(
        vec![
            ("schema", konst(SCHEMA)),
            ("doc_id", g.r("DocId", doc_id)),
            ("revision", u64_()),
            ("result", json!(true)),
            ("error", g.r("Error", agent_error)),
            ("warnings", array(g.r("Warning", warning))),
        ],
        &["schema", "warnings"],
    );
    s["not"] = json!({ "required": ["result", "error"] });
    s["anyOf"] = json!([
        { "required": ["error"] },
        { "required": success_required(true), "properties": { "result": { "anyOf": documents } } },
        { "required": success_required(false), "properties": { "result": { "anyOf": others } } },
    ]);
    s
}

// ---- files ---------------------------------------------------------------------------------

/// What one per-operation file describes.
#[derive(Clone, Copy)]
enum Part {
    Params,
    Arguments,
    Response,
}

impl Part {
    const ALL: [Part; 3] = [Part::Params, Part::Arguments, Part::Response];

    const fn suffix(self) -> &'static str {
        match self {
            Part::Params => "params",
            Part::Arguments => "arguments",
            Part::Response => "response",
        }
    }
}

fn op_file(op: OpName, part: Part) -> Value {
    let mut g = Gen::new();
    let root = match part {
        Part::Params => params_def(op).1(&mut g),
        Part::Arguments => {
            let mut root = params_def(op).1(&mut g);
            if spec(op).idempotency_key {
                root["properties"]["idempotency_key"] = string();
            }
            root
        }
        Part::Response => {
            let (name, build) = result_def(op);
            let result = g.r(name, build);
            envelope(&mut g, result, spec(op).document)
        }
    };
    g.finish(root, &format!("{op}.{}", part.suffix()))
}

fn file(title: &str, build: Build) -> Value {
    let mut g = Gen::new();
    let root = build(&mut g);
    g.finish(root, title)
}

/// Every schema, generated once: the published files and those of unavailable operations,
/// each with whether it is published.
fn registry() -> &'static BTreeMap<String, (bool, Value)> {
    static REGISTRY: OnceLock<BTreeMap<String, (bool, Value)>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut files = BTreeMap::new();
        files.insert("request".to_owned(), (true, file("request", request)));
        files.insert(
            "response".to_owned(),
            (true, file("response", response_any)),
        );
        for &op in OpName::ALL {
            for part in Part::ALL {
                let name = format!("{op}.{}", part.suffix());
                files.insert(name, (spec(op).available, op_file(op, part)));
            }
        }
        files
    })
}

/// The schema named `name` as a value, published or not; the decoders validate against it.
pub(crate) fn schema_value(name: &str) -> Option<&'static Value> {
    registry().get(name).map(|(_, v)| v)
}

/// Every published schema file as `(name, JSON text)`, sorted by name: the committed files.
pub fn schema_files() -> Vec<(String, String)> {
    registry()
        .iter()
        .filter(|(_, (published, _))| *published)
        .map(|(name, (_, value))| (name.clone(), to_canonical_json(value)))
        .collect()
}

/// The published JSON Schema named `name` (`request`, `response`, `<op>.params`,
/// `<op>.arguments` or `<op>.response`).
pub fn schema_text(name: &str) -> Option<String> {
    match registry().get(name) {
        Some((true, value)) => Some(to_canonical_json(value)),
        _ => None,
    }
}

/// Pretty JSON with object keys sorted and a final newline, independent of map ordering.
pub fn to_canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, 0, &mut out);
    out.push('\n');
    out
}

fn write_value(value: &Value, indent: usize, out: &mut String) {
    match value {
        Value::Object(map) if !map.is_empty() => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push_str("{\n");
            for (i, key) in keys.iter().enumerate() {
                push_indent(indent + 1, out);
                out.push_str(&serde_json::to_string(key).expect("strings serialize"));
                out.push_str(": ");
                write_value(&map[key.as_str()], indent + 1, out);
                if i + 1 < keys.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            push_indent(indent, out);
            out.push('}');
        }
        Value::Array(items) if !items.is_empty() => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                push_indent(indent + 1, out);
                write_value(item, indent + 1, out);
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            push_indent(indent, out);
            out.push(']');
        }
        Value::Object(_) => out.push_str("{}"),
        Value::Array(_) => out.push_str("[]"),
        scalar => out.push_str(&serde_json::to_string(scalar).expect("scalars serialize")),
    }
}

fn push_indent(level: usize, out: &mut String) {
    for _ in 0..level {
        out.push_str("  ");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `request_status` stores exactly the operations that take an idempotency key (11.2).
    #[test]
    fn stored_successes_are_the_keyed_operations() {
        for &op in OpName::ALL {
            assert_eq!(success_def(op).is_some(), spec(op).idempotency_key, "{op}");
        }
    }
}
