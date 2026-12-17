//! C2.4 Circuit question set and deterministic CI proxy (`context-plan.md` section 10,
//! `CB11`, `CB12`, `CD10`, `CD14`, `CK9`, `CINV9`, `CQ6`).

mod oracle;
mod proxy;
mod questions;
mod sheets;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use omnia_circuit::{CheckQuery, Circuit, Journal, ViewSpec};
use omnia_symbols::SymbolLibrary;
use serde::Serialize;

use crate::{
    proxy::{
        AnswerAssertion, CB11_DEFAULT_BUDGET, CallPlan, CallStep, ProxyFailure, Question,
        QuestionFamily, QuestionRun, RecordedCall, check_cb11_limits, run_question,
    },
    questions::{build_generated_questions, build_hand_built_questions},
    sheets::{
        BENCH_SEED, GeneratedScale, HandBuiltSheet, SheetKind, build_all_hand_built_sheets,
        generate_bench_sheet, sheet_fingerprint,
    },
};

struct BuiltSheet {
    doc: omnia_doc::Doc,
    circuit: Circuit,
    journal: Journal,
}

impl BuiltSheet {
    fn from_doc(doc: omnia_doc::Doc, symbols: &SymbolLibrary) -> Self {
        let circuit = Circuit::build(&doc, symbols);
        let journal = Journal::open(&circuit, &doc);
        Self {
            doc,
            circuit,
            journal,
        }
    }
}

struct FullSuite {
    symbols: Arc<SymbolLibrary>,
    hand_built_meta: Vec<(&'static str, &'static str)>,
    hand_built: Vec<BuiltSheet>,
    hand_built_questions: Vec<(usize, Question)>,
    generated: BTreeMap<GeneratedScale, BuiltSheet>,
    generated_questions: BTreeMap<GeneratedScale, Vec<Question>>,
}

impl FullSuite {
    fn build() -> Self {
        let symbols = SymbolLibrary::builtin();
        let raw_hb: Vec<HandBuiltSheet> = build_all_hand_built_sheets(&symbols);
        let hand_built_questions = build_hand_built_questions(&raw_hb, &symbols);
        let mut hand_built_meta = Vec::with_capacity(raw_hb.len());
        let mut hand_built = Vec::with_capacity(raw_hb.len());
        for s in raw_hb {
            hand_built_meta.push((s.id, s.description));
            hand_built.push(BuiltSheet::from_doc(s.doc, &symbols));
        }

        let mut generated = BTreeMap::new();
        let mut generated_questions = BTreeMap::new();
        for scale in [
            GeneratedScale::Parts100,
            GeneratedScale::Parts1k,
            GeneratedScale::Parts10k,
        ] {
            let doc = generate_bench_sheet(scale, BENCH_SEED);
            let qs = build_generated_questions(scale, &doc, &symbols);
            generated.insert(scale, BuiltSheet::from_doc(doc, &symbols));
            generated_questions.insert(scale, qs);
        }

        Self {
            symbols,
            hand_built_meta,
            hand_built,
            hand_built_questions,
            generated,
            generated_questions,
        }
    }

    fn run_all(&self) -> Vec<QuestionRun> {
        let mut runs = Vec::new();
        for (sheet_idx, q) in &self.hand_built_questions {
            let s = &self.hand_built[*sheet_idx];
            let run = run_question(
                q,
                &s.doc,
                &s.circuit,
                &s.journal,
                &self.symbols,
                CB11_DEFAULT_BUDGET,
            )
            .unwrap_or_else(|e| panic!("hand-built question {} failed: {e:?}", q.id));
            runs.push(run);
        }
        for (scale, qs) in &self.generated_questions {
            let s = &self.generated[scale];
            for q in qs {
                let run = run_question(
                    q,
                    &s.doc,
                    &s.circuit,
                    &s.journal,
                    &self.symbols,
                    CB11_DEFAULT_BUDGET,
                )
                .unwrap_or_else(|e| panic!("generated question {} failed: {e:?}", q.id));
                runs.push(run);
            }
        }
        runs
    }
}

/// Proves the local `100`, `1k`, and `10k` sheet generators match `crates/omnia-bench/src/generate.rs`
/// item-for-item via their frozen 64-bit FNV-1a fingerprints (`PD11`).
#[test]
fn generated_sheets_match_bench_fingerprints() {
    for scale in [
        GeneratedScale::Parts100,
        GeneratedScale::Parts1k,
        GeneratedScale::Parts10k,
    ] {
        let doc = generate_bench_sheet(scale, BENCH_SEED);
        let (expected_parts, expected_wires) = scale.counts();
        assert_eq!(doc.parts().count(), expected_parts);
        assert_eq!(doc.wires().count(), expected_wires);
        let actual = sheet_fingerprint(&doc);
        assert_eq!(
            actual,
            scale.expected_fingerprint(),
            "{:?} fingerprint mismatch: got {actual:#018x}, expected {:#018x}",
            scale,
            scale.expected_fingerprint()
        );
    }
}

/// Verifies complete coverage across all 7 question families, all 20 hand-built sheets, and all
/// 3 generated scales (`100`, `1k`, `10k`), with unique question ids.
#[test]
fn question_set_covers_all_seven_families_and_all_sheets() {
    let suite = FullSuite::build();
    assert_eq!(
        suite.hand_built_meta.len(),
        20,
        "section 10 specifies ~20 hand-built circuits"
    );

    let mut seen_ids = BTreeSet::new();
    let mut families_seen = BTreeSet::new();
    let mut hb_sheets_covered = BTreeSet::new();
    let mut gen_families: BTreeMap<GeneratedScale, BTreeSet<QuestionFamily>> = BTreeMap::new();

    for (idx, q) in &suite.hand_built_questions {
        assert!(
            seen_ids.insert(q.id.clone()),
            "duplicate question id: {}",
            q.id
        );
        families_seen.insert(q.family);
        hb_sheets_covered.insert(*idx);
    }
    for (scale, qs) in &suite.generated_questions {
        for q in qs {
            assert!(
                seen_ids.insert(q.id.clone()),
                "duplicate question id: {}",
                q.id
            );
            families_seen.insert(q.family);
            gen_families.entry(*scale).or_default().insert(q.family);
        }
    }

    for family in QuestionFamily::ALL {
        assert!(
            families_seen.contains(&family),
            "question set missing family {family:?}"
        );
    }
    assert_eq!(
        hb_sheets_covered.len(),
        suite.hand_built_meta.len(),
        "every hand-built circuit must have at least one question"
    );
    for scale in [
        GeneratedScale::Parts100,
        GeneratedScale::Parts1k,
        GeneratedScale::Parts10k,
    ] {
        let covered = gen_families.get(&scale).expect("scale covered");
        for family in QuestionFamily::ALL {
            assert!(
                covered.contains(&family),
                "{scale:?} missing question family {family:?}"
            );
        }
    }
}

/// Primary C2.4 CI proxy gate: every question in the question set passes its independent oracle
/// assertions within `CB11` (<= 12,288 B per channel) and `CB12` call-count limits.
#[test]
fn ci_proxy_passes_all_questions_within_cb11_and_cb12() {
    const EXPECTED_TOTAL_QUESTIONS: usize = 77;
    const EXPECTED_TOTAL_CALLS: usize = 79;
    const EXPECTED_FAMILY_COUNTS: [(QuestionFamily, usize); 7] = [
        (QuestionFamily::Orientation, 13),
        (QuestionFamily::Attribute, 11),
        (QuestionFamily::NodeIncidence, 11),
        (QuestionFamily::TerminalNeighbours, 11),
        (QuestionFamily::Equivalence, 10),
        (QuestionFamily::Absence, 10),
        (QuestionFamily::EditVerification, 11),
    ];

    let suite = FullSuite::build();
    let runs = suite.run_all();
    assert_eq!(
        runs.len(),
        EXPECTED_TOTAL_QUESTIONS,
        "expected exactly {EXPECTED_TOTAL_QUESTIONS} questions, got {}",
        runs.len()
    );
    let total_calls: usize = runs.iter().map(|r| r.calls.len()).sum();
    assert_eq!(
        total_calls, EXPECTED_TOTAL_CALLS,
        "expected exactly {EXPECTED_TOTAL_CALLS} rendered calls, got {total_calls}"
    );
    let mut family_counts: BTreeMap<QuestionFamily, usize> = BTreeMap::new();
    for run in &runs {
        *family_counts.entry(run.family).or_default() += 1;
    }
    for (family, expected) in EXPECTED_FAMILY_COUNTS {
        let actual = family_counts.get(&family).copied().unwrap_or(0);
        assert_eq!(
            actual, expected,
            "family {family:?} count mismatch: expected {expected}, got {actual}"
        );
    }

    for run in &runs {
        assert!(
            run.extra_calls <= run.family.cb12_max_calls(),
            "{} violated CB12: {} > {}",
            run.question_id,
            run.extra_calls,
            run.family.cb12_max_calls()
        );
        assert!(
            !run.calls.is_empty(),
            "{} must record at least one response payload",
            run.question_id
        );
        for (i, call) in run.calls.iter().enumerate() {
            assert!(
                call.lines_bytes <= CB11_DEFAULT_BUDGET,
                "{} call {i} lines bytes {} > {}",
                run.question_id,
                call.lines_bytes,
                CB11_DEFAULT_BUDGET
            );
            assert!(
                call.lines_json_channel_bytes <= CB11_DEFAULT_BUDGET,
                "{} call {i} json channel bytes {} > {}",
                run.question_id,
                call.lines_json_channel_bytes,
                CB11_DEFAULT_BUDGET
            );
            assert!(
                call.json_rows_bytes <= CB11_DEFAULT_BUDGET,
                "{} call {i} json rows bytes {} > {}",
                run.question_id,
                call.json_rows_bytes,
                CB11_DEFAULT_BUDGET
            );
        }
    }
}

/// Masks `c1_<base64url>` cursor tokens, which embed the per-`Doc` monotonic `DocLineage`
/// counter (`CD18`), so two independent from-scratch `Doc` builds can be compared byte-for-byte
/// across every non-lineage byte.
fn mask_cursor_tokens(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"c1_")
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && bytes
                .get(i + 3)
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
        {
            out.push_str("c1_<LINEAGE_BOUND>");
            i += 3;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
        } else {
            let ch = s[i..].chars().next().expect("valid utf-8 boundary");
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Proves byte-identical determinism both across repeated runs on one built suite and across two
/// independent from-scratch suite builds (`CD15`, `CINV3`).
#[test]
fn ci_proxy_is_byte_deterministic() {
    let suite_a = FullSuite::build();
    let run_a1 = suite_a.run_all();
    let run_a2 = suite_a.run_all();
    assert_eq!(run_a1.len(), run_a2.len());
    for (a, b) in run_a1.iter().zip(run_a2.iter()) {
        assert_eq!(a.question_id, b.question_id);
        assert_eq!(a.extra_calls, b.extra_calls);
        assert_eq!(a.calls.len(), b.calls.len());
        for (ca, cb) in a.calls.iter().zip(b.calls.iter()) {
            assert_eq!(
                ca.lines_text, cb.lines_text,
                "non-deterministic lines/1 output for {}",
                a.question_id
            );
            assert_eq!(
                ca.structured_lines_json, cb.structured_lines_json,
                "non-deterministic structuredContent output for {}",
                a.question_id
            );
            assert_eq!(
                ca.json_rows_text, cb.json_rows_text,
                "non-deterministic Format::Json output for {}",
                a.question_id
            );
        }
    }

    let suite_b = FullSuite::build();
    let run_b = suite_b.run_all();
    assert_eq!(run_a1.len(), run_b.len());
    for (a, b) in run_a1.iter().zip(run_b.iter()) {
        assert_eq!(a.question_id, b.question_id);
        assert_eq!(a.extra_calls, b.extra_calls);
        assert_eq!(a.calls.len(), b.calls.len());
        for (ca, cb) in a.calls.iter().zip(b.calls.iter()) {
            assert_eq!(ca.elided, cb.elided);
            assert_eq!(ca.lines_bytes, cb.lines_bytes);
            assert_eq!(ca.json_rows_bytes, cb.json_rows_bytes);
            assert_eq!(
                mask_cursor_tokens(&ca.lines_text),
                mask_cursor_tokens(&cb.lines_text),
                "non-deterministic lines/1 output across rebuilds for {}",
                a.question_id
            );
            assert_eq!(
                mask_cursor_tokens(&ca.structured_lines_json),
                mask_cursor_tokens(&cb.structured_lines_json),
                "non-deterministic structuredContent across rebuilds for {}",
                a.question_id
            );
            assert_eq!(
                mask_cursor_tokens(&ca.json_rows_text),
                mask_cursor_tokens(&cb.json_rows_text),
                "non-deterministic Format::Json across rebuilds for {}",
                a.question_id
            );
        }
    }
}

/// Negative controls proving the CI proxy rejects:
/// 1. Missing or wrong answer tokens
/// 2. Swapped `match=yes`/`match=no` across two checks in a single call
/// 3. Unexpected findings, missing `findings` view, or elided `findings` caught by `AbsentFinding`
/// 4. Over-budget responses (`CB11`) on every channel (including serialized `structured_lines_json`)
/// 5. Call plans exceeding `CB12` (Orientation > 1, local family > 2, EditVerification > 0)
#[test]
fn ci_proxy_negative_controls() {
    let symbols = SymbolLibrary::builtin();
    let hand_built = build_all_hand_built_sheets(&symbols);
    let find_hb = |id: &str| {
        BuiltSheet::from_doc(
            hand_built
                .iter()
                .find(|s| s.id == id)
                .unwrap_or_else(|| panic!("{id} exists"))
                .doc
                .fork(),
            &symbols,
        )
    };
    let divider = find_hb("hb01_voltage_divider");

    // 1. Missing/wrong answer token is rejected.
    let wrong_val_q = Question {
        id: "neg_wrong_value".to_owned(),
        family: QuestionFamily::Attribute,
        sheet_name: "hb01_voltage_divider".to_owned(),
        sheet_kind: SheetKind::HandBuilt,
        prompt: "Negative control: wrong expected value".to_owned(),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
            at: "R2".to_owned(),
            depth: Some(1),
        }])]),
        assertions: vec![AnswerAssertion::PartAttribute {
            designator: "R2".to_owned(),
            symbol: None,
            value: "999M".to_owned(),
        }],
    };
    let err = run_question(
        &wrong_val_q,
        &divider.doc,
        &divider.circuit,
        &divider.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("wrong value must fail proxy");
    assert!(
        matches!(err, ProxyFailure::MissingAnswer { .. }),
        "expected MissingAnswer, got {err:?}"
    );

    // 2. Swapping match=yes and match=no across two checks in one call must fail.
    let cascade = find_hb("hb06_opamp_follower_cascade");
    let pid = |des: &str| {
        cascade
            .doc
            .parts()
            .find(|(_, p)| p.designator.as_ref() == des)
            .map(|(id, _)| id.0)
            .expect("part exists")
    };
    let u1_id = pid("U1");
    let u2_id = pid("U2");
    let r1_casc_id = pid("R1");
    let swapped_equiv_q = Question {
        id: "neg_swapped_check_match".to_owned(),
        family: QuestionFamily::Equivalence,
        sheet_name: "hb06_opamp_follower_cascade".to_owned(),
        sheet_kind: SheetKind::HandBuilt,
        prompt: "Negative control: swapped match=yes/no across two checks in one call".to_owned(),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![
            ViewSpec::Check(CheckQuery::ShareNet {
                a: "U1.OUT".to_owned(),
                b: "R1.1".to_owned(),
            }),
            ViewSpec::Check(CheckQuery::ShareNet {
                a: "U1.IN+".to_owned(),
                b: "U2.OUT".to_owned(),
            }),
        ])]),
        assertions: vec![
            AnswerAssertion::CheckHeader {
                matched: false,
                mode: Some("share_net"),
                left: format!("part:{u1_id}#2"),
                right: format!("part:{r1_casc_id}#0"),
            },
            AnswerAssertion::CheckHeader {
                matched: true,
                mode: Some("share_net"),
                left: format!("part:{u1_id}#0"),
                right: format!("part:{u2_id}#2"),
            },
        ],
    };
    let err = run_question(
        &swapped_equiv_q,
        &cascade.doc,
        &cascade.circuit,
        &cascade.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("swapped match=yes/no across two checks must fail proxy");
    assert!(matches!(err, ProxyFailure::MissingAnswer { .. }));

    // 3a. AbsentFinding rejects when the forbidden finding actually exists.
    let audit = find_hb("hb11_unconnected_pins_audit");
    let r1_id = audit
        .doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "R1")
        .map(|(id, _)| id)
        .expect("R1 exists");
    let bad_absent_q = Question {
        id: "neg_absent_finding".to_owned(),
        family: QuestionFamily::Absence,
        sheet_name: "hb11_unconnected_pins_audit".to_owned(),
        sheet_kind: SheetKind::HandBuilt,
        prompt: "Negative control: falsely asserting R1.2 is not unconnected".to_owned(),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
            tier: Some(0),
            handle: None,
        }])]),
        assertions: vec![AnswerAssertion::AbsentFinding {
            id: "pin.unconnected",
            forbidden_handle: format!("part:{}#1", r1_id.0),
        }],
    };
    let err = run_question(
        &bad_absent_q,
        &audit.doc,
        &audit.circuit,
        &audit.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("false AbsentFinding must fail proxy");
    assert!(matches!(err, ProxyFailure::MissingAnswer { .. }));

    // 3b. AbsentFinding rejects when no findings view was actually rendered.
    let absent_no_findings_view = Question {
        id: "neg_absent_no_findings_view".to_owned(),
        family: QuestionFamily::Absence,
        sheet_name: "hb01_voltage_divider".to_owned(),
        sheet_kind: SheetKind::HandBuilt,
        prompt: "Negative control: AbsentFinding without rendering a findings view".to_owned(),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Outline {
            limit: None,
        }])]),
        assertions: vec![AnswerAssertion::AbsentFinding {
            id: "pin.unconnected",
            forbidden_handle: "part:999#0".to_owned(),
        }],
    };
    let err = run_question(
        &absent_no_findings_view,
        &divider.doc,
        &divider.circuit,
        &divider.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("AbsentFinding without findings view must fail proxy");
    assert!(matches!(err, ProxyFailure::MissingAnswer { .. }));

    // 3c. AbsentFinding rejects when the findings view has an elision record.
    let gen_1k = BuiltSheet::from_doc(
        generate_bench_sheet(GeneratedScale::Parts1k, BENCH_SEED),
        &symbols,
    );
    let absent_elided = Question {
        id: "neg_absent_elided".to_owned(),
        family: QuestionFamily::Absence,
        sheet_name: "gen_1k".to_owned(),
        sheet_kind: SheetKind::Generated1k,
        prompt: "Negative control: AbsentFinding on an elided findings view".to_owned(),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
            tier: Some(0),
            handle: None,
        }])]),
        assertions: vec![AnswerAssertion::AbsentFinding {
            id: "pin.unconnected",
            forbidden_handle: "part:999999#0".to_owned(),
        }],
    };
    let err = run_question(
        &absent_elided,
        &gen_1k.doc,
        &gen_1k.circuit,
        &gen_1k.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("AbsentFinding on elided findings view must fail proxy");
    assert!(matches!(err, ProxyFailure::MissingAnswer { .. }));

    // 3d. ExactFindingSet rejects when an extra finding exists that was omitted from expected.
    let incomplete_exact_set = Question {
        id: "neg_exact_finding_set_extra".to_owned(),
        family: QuestionFamily::Absence,
        sheet_name: "hb11_unconnected_pins_audit".to_owned(),
        sheet_kind: SheetKind::HandBuilt,
        prompt: "Negative control: ExactFindingSet missing one of three unconnected pins"
            .to_owned(),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
            tier: Some(0),
            handle: None,
        }])]),
        assertions: vec![AnswerAssertion::ExactFindingSet {
            id: "pin.unconnected",
            expected_handle_sets: vec![vec![format!("part:{}#1", r1_id.0)]],
        }],
    };
    let err = run_question(
        &incomplete_exact_set,
        &audit.doc,
        &audit.circuit,
        &audit.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("incomplete ExactFindingSet must fail proxy");
    assert!(matches!(err, ProxyFailure::MissingAnswer { .. }));

    // 4. CB11 budget guard rejects over-budget payloads on every channel, including raw
    //    serialized `structured_lines_json.len()` even if `lines_json_channel_bytes` is small.
    for (channel_idx, expected_channel) in [
        (0, "lines/1"),
        (1, "structuredContent(lines)"),
        (2, "json(rows)"),
        (3, "structuredContent(lines)"),
    ] {
        let synthetic = RecordedCall {
            lines_text: String::new(),
            lines_bytes: if channel_idx == 0 {
                CB11_DEFAULT_BUDGET + 1
            } else {
                100
            },
            lines_json_channel_bytes: if channel_idx == 1 {
                CB11_DEFAULT_BUDGET + 1
            } else {
                100
            },
            structured_lines_json: if channel_idx == 3 {
                "x".repeat(CB11_DEFAULT_BUDGET + 1)
            } else {
                String::new()
            },
            json_rows_text: String::new(),
            json_rows_bytes: if channel_idx == 2 {
                CB11_DEFAULT_BUDGET + 1
            } else {
                100
            },
            elided: false,
        };
        let err = check_cb11_limits("neg_budget", 0, &synthetic, CB11_DEFAULT_BUDGET)
            .expect_err("over-budget payload must fail");
        assert_eq!(
            err,
            ProxyFailure::BudgetExceeded {
                question_id: "neg_budget".to_owned(),
                call_index: 0,
                channel: expected_channel,
                bytes: CB11_DEFAULT_BUDGET + 1,
                limit: CB11_DEFAULT_BUDGET,
            }
        );
    }

    // 5. CB12 call-count guard rejects Orientation > 1, local family > 2, and EditVerification > 0.
    let orient_2_calls = Question {
        id: "neg_cb12_orient".to_owned(),
        family: QuestionFamily::Orientation,
        sheet_name: "hb01_voltage_divider".to_owned(),
        sheet_kind: SheetKind::HandBuilt,
        prompt: "Negative control: orientation taking 2 calls".to_owned(),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![]), CallStep::Static(vec![])]),
        assertions: vec![],
    };
    let err = run_question(
        &orient_2_calls,
        &divider.doc,
        &divider.circuit,
        &divider.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("orientation with 2 calls must fail CB12");
    assert!(matches!(
        err,
        ProxyFailure::CallCountExceeded {
            actual_calls: 2,
            limit: 1,
            ..
        }
    ));

    let local_3_calls = Question {
        id: "neg_cb12_local".to_owned(),
        family: QuestionFamily::Attribute,
        sheet_name: "hb01_voltage_divider".to_owned(),
        sheet_kind: SheetKind::HandBuilt,
        prompt: "Negative control: attribute taking 3 calls".to_owned(),
        plan: CallPlan::ContextCalls(vec![
            CallStep::Static(vec![]),
            CallStep::Static(vec![]),
            CallStep::Static(vec![]),
        ]),
        assertions: vec![],
    };
    let err = run_question(
        &local_3_calls,
        &divider.doc,
        &divider.circuit,
        &divider.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("local family with 3 calls must fail CB12");
    assert!(matches!(
        err,
        ProxyFailure::CallCountExceeded {
            actual_calls: 3,
            limit: 2,
            ..
        }
    ));

    let edit_1_extra_call = Question {
        id: "neg_cb12_edit".to_owned(),
        family: QuestionFamily::EditVerification,
        sheet_name: "hb01_voltage_divider".to_owned(),
        sheet_kind: SheetKind::HandBuilt,
        prompt: "Negative control: edit verification using 1 extra context call".to_owned(),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![])]),
        assertions: vec![],
    };
    let err = run_question(
        &edit_1_extra_call,
        &divider.doc,
        &divider.circuit,
        &divider.journal,
        &symbols,
        CB11_DEFAULT_BUDGET,
    )
    .expect_err("edit verification with 1 extra call must fail CB12");
    assert!(matches!(
        err,
        ProxyFailure::CallCountExceeded {
            actual_calls: 1,
            limit: 0,
            ..
        }
    ));
}

#[derive(Serialize)]
struct DumpCallRecord<'a> {
    question_id: &'a str,
    family: &'a str,
    sheet_name: &'a str,
    sheet_kind: &'a str,
    prompt: &'a str,
    extra_calls: usize,
    call_index: usize,
    elided: bool,
    lines_bytes: usize,
    lines_json_channel_bytes: usize,
    json_rows_bytes: usize,
    lines_text: &'a str,
    structured_lines_json: &'a str,
    json_rows_text: &'a str,
}

/// Explicit measurement dump (`CQ6`, `CB11` 4 bytes/token hypothesis): emits one JSONL record per
/// rendered call across the entire question set to stdout. Ignored in normal CI test runs; invoked
/// via `cargo test --release -p omnia-circuit --test questions dump_question_responses_jsonl -- --ignored --nocapture`.
#[test]
#[ignore]
fn dump_question_responses_jsonl() {
    let suite = FullSuite::build();
    let runs = suite.run_all();
    for run in &runs {
        for (idx, call) in run.calls.iter().enumerate() {
            let rec = DumpCallRecord {
                question_id: &run.question_id,
                family: run.family.as_str(),
                sheet_name: &run.sheet_name,
                sheet_kind: run.sheet_kind.as_str(),
                prompt: &run.prompt,
                extra_calls: run.extra_calls,
                call_index: idx,
                elided: call.elided,
                lines_bytes: call.lines_bytes,
                lines_json_channel_bytes: call.lines_json_channel_bytes,
                json_rows_bytes: call.json_rows_bytes,
                lines_text: &call.lines_text,
                structured_lines_json: &call.structured_lines_json,
                json_rows_text: &call.json_rows_text,
            };
            println!(
                "C24_JSONL:{}",
                serde_json::to_string(&rec).expect("dump record serializes")
            );
        }
    }
}
