//! Complete question catalog for C2.4 (`context-plan.md` section 10).
//!
//! Covers all 7 question families across:
//! - All 20 hand-built circuits (`hb01`..`hb20`)
//! - All 3 generated benchmark sheets (`gen_100`, `gen_1k`, `gen_10k`)
//!
//! Every expected answer is computed independently by [`DocOracle`] directly from `&Doc` and
//! `&SymbolLibrary` (checking the 20 hand-built reference circuits against [`DocOracle`], pending
//! owner verification at `HC3`).

use std::sync::Arc;

use omnia_circuit::{CheckQuery, Circuit, Journal, ViewSpec};
use omnia_doc::{
    Command, Doc, ItemId, Orient, ParamValue, Params, Part, PlaceDef, TextField, parse_value,
};
use omnia_symbols::SymbolLibrary;

use crate::{
    oracle::{DocOracle, effective_value},
    proxy::{AnswerAssertion, CallPlan, CallStep, Question, QuestionFamily},
    sheets::{GeneratedScale, HandBuiltSheet, SheetKind, def_capacitor, pt},
};

fn sym_name(symbols: &SymbolLibrary, doc: &Doc, part_id: omnia_doc::PartId) -> String {
    let sym = doc.part(part_id).expect("part exists").symbol;
    symbols.get(sym).name.to_owned()
}

fn pin_handle(part_id: omnia_doc::PartId, pin_idx: usize) -> String {
    format!("part:{}#{pin_idx}", part_id.0)
}

fn part_handle(part_id: omnia_doc::PartId) -> String {
    format!("part:{}", part_id.0)
}

/// Builds all hand-built questions across `hb01`..`hb20`, cross-checking every hand-built oracle
/// answer against `DocOracle`.
pub fn build_hand_built_questions(
    sheets: &[HandBuiltSheet],
    symbols: &SymbolLibrary,
) -> Vec<(usize, Question)> {
    let mut out: Vec<(usize, Question)> = Vec::new();

    let by_id = |id: &str| -> (usize, &HandBuiltSheet, DocOracle) {
        let idx = sheets
            .iter()
            .position(|s| s.id == id)
            .unwrap_or_else(|| panic!("missing hand-built sheet {id}"));
        let sheet = &sheets[idx];
        let oracle = DocOracle::build(&sheet.doc, symbols);
        (idx, sheet, oracle)
    };

    // -------------------------------------------------------------------------
    // hb01_voltage_divider
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb01_voltage_divider");
        let r1 = oracle.unique_part("R1");
        let r2 = oracle.unique_part("R2");
        assert_eq!(effective_value(&sheet.doc, r2), "4.7k");

        // Q01: Orientation — rails & counts
        out.push((
            idx,
            Question {
                id: "hb01_orient_rails".to_owned(),
                family: QuestionFamily::Orientation,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt:
                    "What rails exist in the voltage divider and how many parts are on the sheet?"
                        .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![])]),
                assertions: vec![
                    AnswerAssertion::HeaderToken {
                        view: "summary",
                        token: format!("parts={}", oracle.part_count),
                    },
                    AnswerAssertion::NetRecord {
                        name: "GND".to_owned(),
                        kind: Some("ground"),
                        pins: Some(3),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "VIN".to_owned(),
                        kind: Some("power"),
                        pins: Some(2),
                        hub: Some(true),
                    },
                ],
            },
        ));

        // Q02: Attribute — R2 value
        out.push((
            idx,
            Question {
                id: "hb01_attr_r2".to_owned(),
                family: QuestionFamily::Attribute,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What is R2's value?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "R2".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![AnswerAssertion::PartAttribute {
                    designator: "R2".to_owned(),
                    symbol: Some(sym_name(symbols, &sheet.doc, r2)),
                    value: effective_value(&sheet.doc, r2),
                }],
            },
        ));

        // Q03: Node incidence — R1 pin 2's net (VOUT)
        let (vout_name, others) = oracle.other_members_on_pin_net(&sheet.doc, r1, 1);
        assert_eq!(vout_name, "VOUT");
        assert_eq!(others.len(), 1);
        out.push((
            idx,
            Question {
                id: "hb01_inc_r1_p2".to_owned(),
                family: QuestionFamily::NodeIncidence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What else is on R1 pin 2's net?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "R1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![
                    AnswerAssertion::PartPinOnNet {
                        designator: "R1".to_owned(),
                        pin: "2".to_owned(),
                        net: vout_name.clone(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(vout_name),
                        designator: others[0].designator.clone(),
                        pin: others[0].pin_line_label.clone(),
                    },
                ],
            },
        ));

        // Q04: Equivalence — R1.2 and R2.1 share VOUT
        let (same, shared_name) = oracle.pins_share_net(&sheet.doc, (r1, 1), (r2, 0));
        assert!(same);
        out.push((
            idx,
            Question {
                id: "hb01_equiv_r1_r2".to_owned(),
                family: QuestionFamily::Equivalence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Are R1.2 and R2.1 on the same net?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Check(
                    CheckQuery::ShareNet {
                        a: "R1.2".to_owned(),
                        b: "R2.1".to_owned(),
                    },
                )])]),
                assertions: vec![
                    AnswerAssertion::CheckHeader {
                        matched: true,
                        mode: Some("share_net"),
                        left: pin_handle(r1, 1),
                        right: pin_handle(r2, 0),
                    },
                    AnswerAssertion::NetRecord {
                        name: shared_name.unwrap(),
                        kind: Some("signal"),
                        pins: Some(2),
                        hub: Some(false),
                    },
                ],
            },
        ));

        // Q05: Edit verification — SetParam R1 resistance 10k -> 22k (0 extra calls)
        out.push((
            idx,
            Question {
                id: "hb01_edit_set_param_r1".to_owned(),
                family: QuestionFamily::EditVerification,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt:
                    "After changing R1's resistance parameter to 22k, what changed in the circuit?"
                        .to_owned(),
                plan: CallPlan::EditDelta(edit_hb01_set_param_r1),
                assertions: vec![
                    AnswerAssertion::EventLine {
                        kind: "param",
                        required_tokens: vec![
                            "R1".to_owned(),
                            "resistance".to_owned(),
                            "->".to_owned(),
                            "22k".to_owned(),
                        ],
                    },
                    AnswerAssertion::EventLine {
                        kind: "value",
                        required_tokens: vec!["R1".to_owned(), "10k".to_owned(), "22k".to_owned()],
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb02_rc_lowpass
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb02_rc_lowpass");
        let r1 = oracle.unique_part("R1");
        let c1 = oracle.unique_part("C1");

        out.push((
            idx,
            Question {
                id: "hb02_attr_c1".to_owned(),
                family: QuestionFamily::Attribute,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What is C1's capacitance value?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "C1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![AnswerAssertion::PartAttribute {
                    designator: "C1".to_owned(),
                    symbol: Some(sym_name(symbols, &sheet.doc, c1)),
                    value: effective_value(&sheet.doc, c1),
                }],
            },
        ));

        let (filt_name, others) = oracle.other_members_on_pin_net(&sheet.doc, r1, 1);
        assert_eq!(filt_name, "FILT");
        let mut inc_asserts = vec![AnswerAssertion::NetRecord {
            name: filt_name.clone(),
            kind: Some("signal"),
            pins: Some(3),
            hub: Some(false),
        }];
        for m in &others {
            inc_asserts.push(AnswerAssertion::MemberPin {
                net: Some(filt_name.clone()),
                designator: m.designator.clone(),
                pin: m.pin_line_label.clone(),
            });
        }
        out.push((
            idx,
            Question {
                id: "hb02_inc_filt".to_owned(),
                family: QuestionFamily::NodeIncidence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What else is on R1 pin 2's net (FILT)?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "R1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: inc_asserts,
            },
        ));

        // Edit verification: bridge VIN (2+ pins) and FILT (3+ pins) -> E merge
        out.push((
            idx,
            Question {
                id: "hb02_edit_merge_vin_filt".to_owned(),
                family: QuestionFamily::EditVerification,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "After shorting R1.1 (VIN) to R1.2 (FILT) with a jumper wire, what changed in the circuit?".to_owned(),
                plan: CallPlan::EditDelta(edit_hb02_merge_vin_filt),
                assertions: vec![AnswerAssertion::EventLine {
                    kind: "merge",
                    required_tokens: vec!["FILT".to_owned(), "VIN".to_owned()],
                }],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb03_lc_bandpass
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb03_lc_bandpass");
        let l1 = oracle.unique_part("L1");
        let l2 = oracle.unique_part("L2");
        let r1 = oracle.unique_part("R1");

        out.push((
            idx,
            Question {
                id: "hb03_attr_l2".to_owned(),
                family: QuestionFamily::Attribute,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What is L2's inductance?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "L2".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![AnswerAssertion::PartAttribute {
                    designator: "L2".to_owned(),
                    symbol: None,
                    value: effective_value(&sheet.doc, l2),
                }],
            },
        ));

        let (mid_name, others) = oracle.other_members_on_pin_net(&sheet.doc, l1, 1);
        assert_eq!(mid_name, "LC_MID");
        let mut mid_asserts = vec![AnswerAssertion::NetRecord {
            name: mid_name.clone(),
            kind: Some("signal"),
            pins: Some(3),
            hub: Some(false),
        }];
        for m in &others {
            mid_asserts.push(AnswerAssertion::MemberPin {
                net: Some(mid_name.clone()),
                designator: m.designator.clone(),
                pin: m.pin_line_label.clone(),
            });
        }
        out.push((
            idx,
            Question {
                id: "hb03_inc_lc_mid".to_owned(),
                family: QuestionFamily::NodeIncidence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What connects to net LC_MID?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Net {
                    name: "LC_MID".to_owned(),
                }])]),
                assertions: mid_asserts,
            },
        ));

        let (same, _) = oracle.pins_share_net(&sheet.doc, (l1, 0), (r1, 0));
        assert!(!same);
        out.push((
            idx,
            Question {
                id: "hb03_equiv_in_out_disjoint".to_owned(),
                family: QuestionFamily::Equivalence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Are L1.1 and R1.1 on the same net?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Check(
                    CheckQuery::ShareNet {
                        a: "L1.1".to_owned(),
                        b: "R1.1".to_owned(),
                    },
                )])]),
                assertions: vec![AnswerAssertion::CheckHeader {
                    matched: false,
                    mode: Some("share_net"),
                    left: pin_handle(l1, 0),
                    right: pin_handle(r1, 0),
                }],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb04_opamp_inverting
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb04_opamp_inverting");
        let u1 = oracle.unique_part("U1");
        let r1 = oracle.unique_part("R1");
        let r2 = oracle.unique_part("R2");

        // Orientation: rails VCC, VEE, GND
        out.push((
            idx,
            Question {
                id: "hb04_orient_dual_supply".to_owned(),
                family: QuestionFamily::Orientation,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What supply and ground rails exist in the inverting op-amp stage?"
                    .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![])]),
                assertions: vec![
                    AnswerAssertion::NetRecord {
                        name: "VCC".to_owned(),
                        kind: Some("power"),
                        pins: Some(2),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "VEE".to_owned(),
                        kind: Some("power"),
                        pins: Some(2),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "GND".to_owned(),
                        kind: Some("ground"),
                        pins: Some(3),
                        hub: Some(true),
                    },
                ],
            },
        ));

        // Attribute: R2 feedback resistor value
        out.push((
            idx,
            Question {
                id: "hb04_attr_r2".to_owned(),
                family: QuestionFamily::Attribute,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What is feedback resistor R2's value?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "R2".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![AnswerAssertion::PartAttribute {
                    designator: "R2".to_owned(),
                    symbol: None,
                    value: effective_value(&sheet.doc, r2),
                }],
            },
        ));

        // Node incidence: SUM node via R1.2
        let (sum_name, sum_others) = oracle.other_members_on_pin_net(&sheet.doc, r1, 1);
        assert_eq!(sum_name, "SUM");
        let mut sum_asserts = vec![AnswerAssertion::PartPinOnNet {
            designator: "R1".to_owned(),
            pin: "2".to_owned(),
            net: sum_name.clone(),
        }];
        for m in &sum_others {
            sum_asserts.push(AnswerAssertion::MemberPin {
                net: Some(sum_name.clone()),
                designator: m.designator.clone(),
                pin: m.pin_line_label.clone(),
            });
        }
        out.push((
            idx,
            Question {
                id: "hb04_inc_sum".to_owned(),
                family: QuestionFamily::NodeIncidence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What else is on R1 pin 2's summing node?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "R1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: sum_asserts,
            },
        ));

        // Terminal neighbours: U1.OUT (pin index 2) -> R2, R3
        let (out_net, out_nb) = oracle.neighbour_parts_of_pin(&sheet.doc, u1, 2);
        assert_eq!(out_net, "VOUT");
        assert!(out_nb.contains("R2") && out_nb.contains("R3"));
        out.push((
            idx,
            Question {
                id: "hb04_nb_u1_out".to_owned(),
                family: QuestionFamily::TerminalNeighbours,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which parts share a net with U1 pin OUT?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "U1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![
                    AnswerAssertion::PartPinOnNet {
                        designator: "U1".to_owned(),
                        pin: "OUT".to_owned(),
                        net: out_net.clone(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(out_net.clone()),
                        designator: "R2".to_owned(),
                        pin: "2".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(out_net),
                        designator: "R3".to_owned(),
                        pin: "1".to_owned(),
                    },
                ],
            },
        ));

        // Absence: scoped findings on U1.IN- shows zero findings (cleanly connected)
        out.push((
            idx,
            Question {
                id: "hb04_abs_u1_clean".to_owned(),
                family: QuestionFamily::Absence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Is U1.IN- unconnected or raising any findings?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
                    tier: None,
                    handle: Some("U1.IN-".to_owned()),
                }])]),
                assertions: vec![AnswerAssertion::HeaderToken {
                    view: "findings",
                    token: "total=0".to_owned(),
                }],
            },
        ));

        // Edit verification: rename R3 -> R9
        out.push((
            idx,
            Question {
                id: "hb04_edit_rename_r3".to_owned(),
                family: QuestionFamily::EditVerification,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "After renaming R3 to R9, what changed in the circuit?".to_owned(),
                plan: CallPlan::EditDelta(edit_hb04_rename_r3_to_r9),
                assertions: vec![AnswerAssertion::EventLine {
                    kind: "designator",
                    required_tokens: vec!["R3".to_owned(), "R9".to_owned()],
                }],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb05_opamp_noninverting
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb05_opamp_noninverting");
        let u1 = oracle.unique_part("U1");
        let c1 = oracle.unique_part("C1");

        // Terminal neighbours of U1.IN- (pin index 1) -> R1, R2
        let (fb_net, fb_nb) = oracle.neighbour_parts_of_pin(&sheet.doc, u1, 1);
        assert_eq!(fb_net, "FB");
        assert!(fb_nb.contains("R1") && fb_nb.contains("R2"));
        out.push((
            idx,
            Question {
                id: "hb05_nb_u1_in_minus".to_owned(),
                family: QuestionFamily::TerminalNeighbours,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which parts share a net with U1.IN-?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "U1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![
                    AnswerAssertion::MemberPin {
                        net: Some(fb_net.clone()),
                        designator: "R1".to_owned(),
                        pin: "1".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(fb_net),
                        designator: "R2".to_owned(),
                        pin: "1".to_owned(),
                    },
                ],
            },
        ));

        // Equivalence: PinOnNet C1.1 on VCC
        let c1_net = oracle
            .net_name(oracle.pin_net(&sheet.doc, c1, 0))
            .to_owned();
        assert_eq!(c1_net, "VCC");
        out.push((
            idx,
            Question {
                id: "hb05_equiv_c1_on_vcc".to_owned(),
                family: QuestionFamily::Equivalence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Is decoupling capacitor C1 pin 1 on rail VCC?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Check(
                    CheckQuery::PinOnNet {
                        pin: "C1.1".to_owned(),
                        net: "VCC".to_owned(),
                    },
                )])]),
                assertions: vec![
                    AnswerAssertion::CheckHeader {
                        matched: true,
                        mode: Some("pin_on_net"),
                        left: pin_handle(c1, 0),
                        right: oracle.net_key(oracle.pin_net(&sheet.doc, c1, 0)).to_owned(),
                    },
                    AnswerAssertion::NetRecord {
                        name: "VCC".to_owned(),
                        kind: Some("power"),
                        pins: Some(3),
                        hub: Some(true),
                    },
                ],
            },
        ));

        // Edit verification: add a new part C2 (10u) -> E add
        out.push((
            idx,
            Question {
                id: "hb05_edit_add_c2".to_owned(),
                family: QuestionFamily::EditVerification,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "After placing a new bulk capacitor C2, what changed in the circuit?"
                    .to_owned(),
                plan: CallPlan::EditDelta(edit_hb05_add_c2),
                assertions: vec![AnswerAssertion::EventLine {
                    kind: "add",
                    required_tokens: vec!["C2".to_owned()],
                }],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb06_opamp_follower_cascade
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb06_opamp_follower_cascade");
        let u1 = oracle.unique_part("U1");
        let u2 = oracle.unique_part("U2");
        let r1 = oracle.unique_part("R1");

        // Terminal neighbours: U2.IN- (pin index 1) shares SUM2 with R1, R2, C1
        let (sum2, nb) = oracle.neighbour_parts_of_pin(&sheet.doc, u2, 1);
        assert_eq!(sum2, "SUM2");
        assert!(nb.contains("R1") && nb.contains("R2") && nb.contains("C1"));
        out.push((
            idx,
            Question {
                id: "hb06_nb_u2_in_minus".to_owned(),
                family: QuestionFamily::TerminalNeighbours,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which parts share a net with U2.IN-?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "U2".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![
                    AnswerAssertion::MemberPin {
                        net: Some(sum2.clone()),
                        designator: "R1".to_owned(),
                        pin: "2".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(sum2.clone()),
                        designator: "R2".to_owned(),
                        pin: "1".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(sum2),
                        designator: "C1".to_owned(),
                        pin: "1".to_owned(),
                    },
                ],
            },
        ));

        // Equivalence: composite 1-call check for U1.OUT vs R1.1 (yes) and U1.IN+ vs U2.OUT (no)
        let (same_ab, buf_net) = oracle.pins_share_net(&sheet.doc, (u1, 2), (r1, 0));
        let (same_cd, _) = oracle.pins_share_net(&sheet.doc, (u1, 0), (u2, 2));
        assert!(same_ab && !same_cd);
        out.push((
            idx,
            Question {
                id: "hb06_equiv_cascade_pair".to_owned(),
                family: QuestionFamily::Equivalence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Are U1.OUT and R1.1 on the same net, and are U1.IN+ and U2.OUT on the same net?".to_owned(),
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
                        matched: true,
                        mode: Some("share_net"),
                        left: pin_handle(u1, 2),
                        right: pin_handle(r1, 0),
                    },
                    AnswerAssertion::CheckHeader {
                        matched: false,
                        mode: Some("share_net"),
                        left: pin_handle(u1, 0),
                        right: pin_handle(u2, 2),
                    },
                    AnswerAssertion::NetRecord {
                        name: buf_net.unwrap(),
                        kind: Some("signal"),
                        pins: Some(3),
                        hub: Some(false),
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb07_channel_array_4ch
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb07_channel_array_4ch");
        let r2 = oracle.unique_part("R2");
        let (ch2_net, ch2_others) = oracle.other_members_on_pin_net(&sheet.doc, r2, 1);
        assert_eq!(ch2_net, "CH2_FILT");

        let mut ch2_asserts = vec![AnswerAssertion::NetRecord {
            name: ch2_net.clone(),
            kind: Some("signal"),
            pins: Some(3),
            hub: Some(false),
        }];
        for m in &ch2_others {
            ch2_asserts.push(AnswerAssertion::MemberPin {
                net: Some(ch2_net.clone()),
                designator: m.designator.clone(),
                pin: m.pin_line_label.clone(),
            });
        }
        out.push((
            idx,
            Question {
                id: "hb07_inc_ch2_filt".to_owned(),
                family: QuestionFamily::NodeIncidence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What connects to channel 2 filter node CH2_FILT?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Net {
                    name: "CH2_FILT".to_owned(),
                }])]),
                assertions: ch2_asserts,
            },
        ));

        // Edit verification: delete C4 -> E remove
        out.push((
            idx,
            Question {
                id: "hb07_edit_remove_c4".to_owned(),
                family: QuestionFamily::EditVerification,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "After removing C4 from channel 4, what changed in the circuit?".to_owned(),
                plan: CallPlan::EditDelta(edit_hb07_remove_c4),
                assertions: vec![AnswerAssertion::EventLine {
                    kind: "remove",
                    required_tokens: vec!["C4".to_owned()],
                }],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb08_channel_array_8ch_mismatch
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb08_channel_array_8ch_mismatch");
        let r4 = oracle.unique_part("R4");
        let r5 = oracle.unique_part("R5");
        assert_eq!(effective_value(&sheet.doc, r4), "10k");
        assert_eq!(effective_value(&sheet.doc, r5), "4.7k");

        // Attribute: compare R4 and R5 in 1 composite call
        out.push((
            idx,
            Question {
                id: "hb08_attr_r4_vs_r5".to_owned(),
                family: QuestionFamily::Attribute,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What are the values of R4 and mismatched channel resistor R5?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![
                    ViewSpec::Focus {
                        at: "R4".to_owned(),
                        depth: Some(1),
                    },
                    ViewSpec::Focus {
                        at: "R5".to_owned(),
                        depth: Some(1),
                    },
                ])]),
                assertions: vec![
                    AnswerAssertion::PartAttribute {
                        designator: "R4".to_owned(),
                        symbol: None,
                        value: "10k".to_owned(),
                    },
                    AnswerAssertion::PartAttribute {
                        designator: "R5".to_owned(),
                        symbol: None,
                        value: "4.7k".to_owned(),
                    },
                ],
            },
        ));

        // Terminal neighbours of R5.2 -> C5
        let (tap5, nb) = oracle.neighbour_parts_of_pin(&sheet.doc, r5, 1);
        assert_eq!(tap5, "TAP5");
        assert!(nb.contains("C5"));
        out.push((
            idx,
            Question {
                id: "hb08_nb_r5_p2".to_owned(),
                family: QuestionFamily::TerminalNeighbours,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which part shares a net with R5 pin 2?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "R5".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![AnswerAssertion::MemberPin {
                    net: Some(tap5),
                    designator: "C5".to_owned(),
                    pin: "1".to_owned(),
                }],
            },
        ));

        // Edit verification: edit R5 then undo -> consolidated delta is empty (`events=0`)
        out.push((
            idx,
            Question {
                id: "hb08_edit_then_undo_noop".to_owned(),
                family: QuestionFamily::EditVerification,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt:
                    "After changing R5 and immediately undoing it, what is the net circuit change?"
                        .to_owned(),
                plan: CallPlan::EditDelta(edit_hb08_value_then_undo),
                assertions: vec![AnswerAssertion::HeaderToken {
                    view: "since",
                    token: "events=0".to_owned(),
                }],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb09_dual_rail_regulator_tree
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb09_dual_rail_regulator_tree");

        // Orientation 1: summary lists all 4 rails (VBUS, V5V, V3V3, GND) in 1 call
        assert_eq!(oracle.rails.len(), 4);
        out.push((
            idx,
            Question {
                id: "hb09_orient_rails_summary".to_owned(),
                family: QuestionFamily::Orientation,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What rails exist on the power tree sheet?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![])]),
                assertions: vec![
                    AnswerAssertion::NetRecord {
                        name: "VBUS".to_owned(),
                        kind: Some("power"),
                        pins: Some(2),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "V5V".to_owned(),
                        kind: Some("power"),
                        pins: Some(4),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "V3V3".to_owned(),
                        kind: Some("power"),
                        pins: Some(4),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "GND".to_owned(),
                        kind: Some("ground"),
                        pins: Some(5),
                        hub: Some(true),
                    },
                ],
            },
        ));

        // Orientation 2: outline answers "what feeds each rail?" in 1 call
        out.push((
            idx,
            Question {
                id: "hb09_orient_rail_feeders".to_owned(),
                family: QuestionFamily::Orientation,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What rails exist, and what feeds them?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Outline {
                    limit: Some(64),
                }])]),
                assertions: vec![
                    AnswerAssertion::PartPinOnNet {
                        designator: "V1".to_owned(),
                        pin: "+".to_owned(),
                        net: "VBUS".to_owned(),
                    },
                    AnswerAssertion::PartPinOnNet {
                        designator: "L1".to_owned(),
                        pin: "1".to_owned(),
                        net: "VBUS".to_owned(),
                    },
                    AnswerAssertion::PartPinOnNet {
                        designator: "L1".to_owned(),
                        pin: "2".to_owned(),
                        net: "V5V".to_owned(),
                    },
                    AnswerAssertion::PartPinOnNet {
                        designator: "R1".to_owned(),
                        pin: "1".to_owned(),
                        net: "V5V".to_owned(),
                    },
                    AnswerAssertion::PartPinOnNet {
                        designator: "R1".to_owned(),
                        pin: "2".to_owned(),
                        net: "V3V3".to_owned(),
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb10_decoupling_hub_36pins (CK7 > 32 pin hubs; 2-call hub follow)
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb10_decoupling_hub_36pins");

        // Orientation: both VCC and GND are 36-pin hubs
        out.push((
            idx,
            Question {
                id: "hb10_orient_hubs".to_owned(),
                family: QuestionFamily::Orientation,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What hub rails exist on the decoupling array sheet?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![])]),
                assertions: vec![
                    AnswerAssertion::HeaderToken {
                        view: "summary",
                        token: format!("parts={}", oracle.part_count),
                    },
                    AnswerAssertion::NetRecord {
                        name: "VCC".to_owned(),
                        kind: Some("power"),
                        pins: Some(36),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "GND".to_owned(),
                        kind: Some("ground"),
                        pins: Some(36),
                        hub: Some(true),
                    },
                ],
            },
        ));

        // Node incidence (2 calls): focus R1 discovers hub handle net:"VCC", then net lists members
        out.push((
            idx,
            Question {
                id: "hb10_inc_r1_hub_vcc".to_owned(),
                family: QuestionFamily::NodeIncidence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What else is on R1 pin 1's 36-pin hub net?".to_owned(),
                plan: CallPlan::ContextCalls(vec![
                    CallStep::Static(vec![ViewSpec::Focus {
                        at: "R1".to_owned(),
                        depth: Some(1),
                    }]),
                    CallStep::FollowNetOfPin {
                        part_designator: "R1".to_owned(),
                        pin_label: "1".to_owned(),
                    },
                ]),
                assertions: vec![
                    AnswerAssertion::NetRecord {
                        name: "VCC".to_owned(),
                        kind: Some("power"),
                        pins: Some(36),
                        hub: Some(true),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some("VCC".to_owned()),
                        designator: "C1".to_owned(),
                        pin: "1".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some("VCC".to_owned()),
                        designator: "C20".to_owned(),
                        pin: "1".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some("VCC".to_owned()),
                        designator: "R15".to_owned(),
                        pin: "1".to_owned(),
                    },
                ],
            },
        ));

        // Terminal neighbours (2 calls): focus C1 discovers hub handle net:"GND", then net lists members
        out.push((
            idx,
            Question {
                id: "hb10_nb_c1_hub_gnd".to_owned(),
                family: QuestionFamily::TerminalNeighbours,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which parts share the GND hub with C1 pin 2?".to_owned(),
                plan: CallPlan::ContextCalls(vec![
                    CallStep::Static(vec![ViewSpec::Focus {
                        at: "C1".to_owned(),
                        depth: Some(1),
                    }]),
                    CallStep::FollowNetOfPin {
                        part_designator: "C1".to_owned(),
                        pin_label: "2".to_owned(),
                    },
                ]),
                assertions: vec![
                    AnswerAssertion::MemberPin {
                        net: Some("GND".to_owned()),
                        designator: "GND1".to_owned(),
                        pin: "1".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some("GND".to_owned()),
                        designator: "R1".to_owned(),
                        pin: "2".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some("GND".to_owned()),
                        designator: "C20".to_owned(),
                        pin: "2".to_owned(),
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb11_unconnected_pins_audit
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb11_unconnected_pins_audit");
        let u1 = oracle.unique_part("U1");
        let u2 = oracle.unique_part("U2");
        let r1 = oracle.unique_part("R1");
        let d1 = oracle.unique_part("D1");

        // Verify oracle finds exactly U1.IN-, R1.2, D1.2 (and NOT U2.NC!)
        assert_eq!(oracle.unconnected_pins.len(), 3);
        let expected_unconnected: Vec<Vec<String>> = oracle
            .unconnected_pins
            .iter()
            .map(|p| vec![pin_handle(p.part_id, p.pin_idx as usize)])
            .collect();
        assert!(expected_unconnected.contains(&vec![pin_handle(u1, 1)]));
        assert!(expected_unconnected.contains(&vec![pin_handle(r1, 1)]));
        assert!(expected_unconnected.contains(&vec![pin_handle(d1, 1)]));

        out.push((
            idx,
            Question {
                id: "hb11_abs_unconnected_pins".to_owned(),
                family: QuestionFamily::Absence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which pins are unconnected on this sheet (excluding dedicated NC pins)?"
                    .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
                    tier: Some(0),
                    handle: None,
                }])]),
                assertions: vec![
                    AnswerAssertion::ExactFindingSet {
                        id: "pin.unconnected",
                        expected_handle_sets: expected_unconnected,
                    },
                    AnswerAssertion::AbsentFinding {
                        id: "pin.unconnected",
                        forbidden_handle: pin_handle(u2, 2),
                    },
                ],
            },
        ));

        // Edit verification: connect floating R1.2 to GND -> E move
        out.push((
            idx,
            Question {
                id: "hb11_edit_connect_r1_to_gnd".to_owned(),
                family: QuestionFamily::EditVerification,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "After connecting floating R1.2 to GND, what changed in the circuit?"
                    .to_owned(),
                plan: CallPlan::EditDelta(edit_hb11_tie_r1_to_gnd),
                assertions: vec![AnswerAssertion::EventLine {
                    kind: "move",
                    required_tokens: vec![
                        "R1.2".to_owned(),
                        "N(R1.2)".to_owned(),
                        "GND".to_owned(),
                    ],
                }],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb12_missing_ground_name_only
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb12_missing_ground_name_only");
        assert!(!oracle.has_declared_ground);
        let r1 = oracle.unique_part("R1");

        out.push((
            idx,
            Question {
                id: "hb12_abs_missing_ground".to_owned(),
                family: QuestionFamily::Absence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Does this circuit have a declared ground reference?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
                    tier: Some(0),
                    handle: None,
                }])]),
                assertions: vec![
                    AnswerAssertion::FindingLine {
                        id: "ground.missing",
                        required_handles: vec![part_handle(r1)],
                    },
                    AnswerAssertion::FindingLine {
                        id: "ground.name_only",
                        required_handles: vec!["net:\"GND\"".to_owned()],
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb13_zero_label_reference
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb13_zero_label_reference");
        assert!(oracle.has_declared_ground);
        let r2 = oracle.unique_part("R2");
        let u1 = oracle.unique_part("U1");

        out.push((
            idx,
            Question {
                id: "hb13_orient_zero_and_agnd".to_owned(),
                family: QuestionFamily::Orientation,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What ground and power rails exist on the zero-label reference sheet?"
                    .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![])]),
                assertions: vec![
                    AnswerAssertion::NetRecord {
                        name: "0".to_owned(),
                        kind: Some("ground"),
                        pins: Some(1),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "AGND".to_owned(),
                        kind: Some("ground"),
                        pins: Some(2),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "VCC".to_owned(),
                        kind: Some("power"),
                        pins: Some(2),
                        hub: Some(true),
                    },
                ],
            },
        ));

        let (r2_on_zero, _) = (
            oracle.net_name(oracle.pin_net(&sheet.doc, r2, 1)) == "0",
            (),
        );
        let (u1_on_zero, _) = (
            oracle.net_name(oracle.pin_net(&sheet.doc, u1, 1)) == "0",
            (),
        );
        assert!(r2_on_zero && !u1_on_zero);
        out.push((
            idx,
            Question {
                id: "hb13_equiv_zero_ref".to_owned(),
                family: QuestionFamily::Equivalence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Is R2.2 on net 0, and is U1.AGND on net 0?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![
                    ViewSpec::Check(CheckQuery::PinOnNet {
                        pin: "R2.2".to_owned(),
                        net: "0".to_owned(),
                    }),
                    ViewSpec::Check(CheckQuery::PinOnNet {
                        pin: "U1.AGND".to_owned(),
                        net: "0".to_owned(),
                    }),
                ])]),
                assertions: vec![
                    AnswerAssertion::CheckHeader {
                        matched: true,
                        mode: Some("pin_on_net"),
                        left: pin_handle(r2, 1),
                        right: "net:\"0\"".to_owned(),
                    },
                    AnswerAssertion::CheckHeader {
                        matched: false,
                        mode: Some("pin_on_net"),
                        left: pin_handle(u1, 1),
                        right: "net:\"0\"".to_owned(),
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb14_duplicate_and_blank_designators
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb14_duplicate_and_blank_designators");
        let r3_ids = oracle.parts_by_des.get("R3").expect("two R3 parts");
        assert_eq!(r3_ids.len(), 2);
        let blank_ids = oracle.parts_by_des.get("  ").expect("blank resistor");
        assert_eq!(blank_ids.len(), 1);

        // Attribute via typed handles `part:<id>` (disambiguating duplicate R3)
        out.push((
            idx,
            Question {
                id: "hb14_attr_disambig_r3".to_owned(),
                family: QuestionFamily::Attribute,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What are the values of the two parts both designated R3?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![
                    ViewSpec::Focus {
                        at: part_handle(r3_ids[0]),
                        depth: Some(1),
                    },
                    ViewSpec::Focus {
                        at: part_handle(r3_ids[1]),
                        depth: Some(1),
                    },
                ])]),
                assertions: vec![
                    AnswerAssertion::PartAttribute {
                        designator: "R3".to_owned(),
                        symbol: None,
                        value: effective_value(&sheet.doc, r3_ids[0]),
                    },
                    AnswerAssertion::PartAttribute {
                        designator: "R3".to_owned(),
                        symbol: None,
                        value: effective_value(&sheet.doc, r3_ids[1]),
                    },
                ],
            },
        ));

        // Absence: designator.duplicate + designator.blank
        out.push((
            idx,
            Question {
                id: "hb14_abs_dup_and_blank".to_owned(),
                family: QuestionFamily::Absence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which parts have duplicate or missing designators?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
                    tier: Some(0),
                    handle: None,
                }])]),
                assertions: vec![
                    AnswerAssertion::FindingLine {
                        id: "designator.duplicate",
                        required_handles: vec![part_handle(r3_ids[0]), part_handle(r3_ids[1])],
                    },
                    AnswerAssertion::FindingLine {
                        id: "designator.blank",
                        required_handles: vec![part_handle(blank_ids[0])],
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb15_multiple_and_case_labels
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb15_multiple_and_case_labels");

        // Node incidence + alias on V3V3 / VCC
        out.push((
            idx,
            Question {
                id: "hb15_inc_v3v3_aliases".to_owned(),
                family: QuestionFamily::NodeIncidence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What pins and candidate aliases are on the V3V3 net?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Net {
                    name: "V3V3".to_owned(),
                }])]),
                assertions: vec![
                    AnswerAssertion::NetRecord {
                        name: "V3V3".to_owned(),
                        kind: Some("power"),
                        pins: Some(2),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetAlias {
                        net: "V3V3".to_owned(),
                        alias: "VCC".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some("V3V3".to_owned()),
                        designator: "R1".to_owned(),
                        pin: "1".to_owned(),
                    },
                ],
            },
        ));

        // Absence: names.multiple, names.case, label.dangling, net.no_pins
        let label_handle = |text: &str| -> String {
            sheet
                .doc
                .labels()
                .find(|(_, l)| l.text.as_ref() == text)
                .map(|(id, _)| format!("label:{}", id.0))
                .unwrap_or_else(|| panic!("label {text} exists"))
        };
        let wire_island_handle = sheet
            .doc
            .wires()
            .filter_map(|(wid, _)| {
                let nid = sheet.doc.net_of(wid)?;
                oracle
                    .net_pins
                    .get(&nid)
                    .is_none_or(Vec::is_empty)
                    .then(|| oracle.net_key(nid).to_owned())
            })
            .next()
            .expect("bare wire island exists");
        out.push((
            idx,
            Question {
                id: "hb15_abs_label_and_wire_findings".to_owned(),
                family: QuestionFamily::Absence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt:
                    "Are there conflicting net names, dangling labels, or pinless wire islands?"
                        .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
                    tier: Some(0),
                    handle: None,
                }])]),
                assertions: vec![
                    AnswerAssertion::FindingLine {
                        id: "names.multiple",
                        required_handles: vec![label_handle("V3V3"), label_handle("VCC")],
                    },
                    AnswerAssertion::FindingLine {
                        id: "names.case",
                        required_handles: vec![label_handle("CLK"), label_handle("clk")],
                    },
                    AnswerAssertion::FindingLine {
                        id: "label.dangling",
                        required_handles: vec![label_handle("SPARE")],
                    },
                    AnswerAssertion::FindingLine {
                        id: "net.no_pins",
                        required_handles: vec![wire_island_handle],
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb16_tier1_role_conflicts
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb16_tier1_role_conflicts");
        let u3 = oracle.unique_part("U3");

        out.push((
            idx,
            Question {
                id: "hb16_abs_tier1_roles".to_owned(),
                family: QuestionFamily::Absence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Are there any undriven inputs, output conflicts, or wired NC pins?"
                    .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
                    tier: Some(1),
                    handle: None,
                }])]),
                assertions: vec![
                    AnswerAssertion::FindingLine {
                        id: "output.conflict",
                        required_handles: vec!["net:\"BUS\"".to_owned()],
                    },
                    AnswerAssertion::FindingLine {
                        id: "input.undriven",
                        required_handles: vec!["net:\"FLOAT_IN\"".to_owned()],
                    },
                    AnswerAssertion::FindingLine {
                        id: "pin.no_connect_wired",
                        required_handles: vec![pin_handle(u3, 2)],
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb17_bjt_common_emitter
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb17_bjt_common_emitter");
        let q1 = oracle.unique_part("Q1");
        let r3 = oracle.unique_part("R3");

        // Orientation: full outline of BJT amplifier in 1 call
        out.push((
            idx,
            Question {
                id: "hb17_orient_outline".to_owned(),
                family: QuestionFamily::Orientation,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Give an orientation overview of the common-emitter BJT amplifier."
                    .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Outline {
                    limit: Some(64),
                }])]),
                assertions: vec![
                    AnswerAssertion::HeaderToken {
                        view: "outline",
                        token: format!("parts={}", oracle.part_count),
                    },
                    AnswerAssertion::PartPinOnNet {
                        designator: "Q1".to_owned(),
                        pin: "C".to_owned(),
                        net: "COLL".to_owned(),
                    },
                    AnswerAssertion::PartPinOnNet {
                        designator: "Q1".to_owned(),
                        pin: "B".to_owned(),
                        net: "BASE".to_owned(),
                    },
                    AnswerAssertion::PartPinOnNet {
                        designator: "Q1".to_owned(),
                        pin: "E".to_owned(),
                        net: "EMIT".to_owned(),
                    },
                ],
            },
        ));

        // Attribute: Q1 and R3 values
        out.push((
            idx,
            Question {
                id: "hb17_attr_q1_r3".to_owned(),
                family: QuestionFamily::Attribute,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What are the values of transistor Q1 and collector resistor R3?"
                    .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![
                    ViewSpec::Focus {
                        at: "Q1".to_owned(),
                        depth: Some(1),
                    },
                    ViewSpec::Focus {
                        at: "R3".to_owned(),
                        depth: Some(1),
                    },
                ])]),
                assertions: vec![
                    AnswerAssertion::PartAttribute {
                        designator: "Q1".to_owned(),
                        symbol: None,
                        value: effective_value(&sheet.doc, q1),
                    },
                    AnswerAssertion::PartAttribute {
                        designator: "R3".to_owned(),
                        symbol: None,
                        value: effective_value(&sheet.doc, r3),
                    },
                ],
            },
        ));

        // Terminal neighbours of Q1.B (pin index 1) -> C1, R1, R2
        let (base_net, nb) = oracle.neighbour_parts_of_pin(&sheet.doc, q1, 1);
        assert_eq!(base_net, "BASE");
        assert!(nb.contains("C1") && nb.contains("R1") && nb.contains("R2"));
        out.push((
            idx,
            Question {
                id: "hb17_nb_q1_base".to_owned(),
                family: QuestionFamily::TerminalNeighbours,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which parts share a net with Q1 base?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "Q1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![
                    AnswerAssertion::MemberPin {
                        net: Some(base_net.clone()),
                        designator: "C1".to_owned(),
                        pin: "2".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(base_net.clone()),
                        designator: "R1".to_owned(),
                        pin: "2".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(base_net),
                        designator: "R2".to_owned(),
                        pin: "1".to_owned(),
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb18_mosfet_hbridge_half
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb18_mosfet_hbridge_half");
        let q1 = oracle.unique_part("Q1");

        // Orientation: rails VBUS, GND and top non-hub net SW
        out.push((
            idx,
            Question {
                id: "hb18_orient_hbridge".to_owned(),
                family: QuestionFamily::Orientation,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What rails and major non-hub switch node exist in the half-bridge stage?"
                    .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![])]),
                assertions: vec![
                    AnswerAssertion::NetRecord {
                        name: "VBUS".to_owned(),
                        kind: Some("power"),
                        pins: Some(3),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "GND".to_owned(),
                        kind: Some("ground"),
                        pins: Some(3),
                        hub: Some(true),
                    },
                    AnswerAssertion::NetRecord {
                        name: "SW".to_owned(),
                        kind: Some("signal"),
                        pins: Some(5),
                        hub: Some(false),
                    },
                ],
            },
        ));

        // Terminal neighbours of Q1.S (pin index 2 -> SW): Q2, C1, D1, D2
        let (sw_net, nb) = oracle.neighbour_parts_of_pin(&sheet.doc, q1, 2);
        assert_eq!(sw_net, "SW");
        assert!(nb.contains("Q2") && nb.contains("C1") && nb.contains("D1") && nb.contains("D2"));
        out.push((
            idx,
            Question {
                id: "hb18_nb_q1_source".to_owned(),
                family: QuestionFamily::TerminalNeighbours,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which parts share the switch node with Q1 source?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "Q1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![
                    AnswerAssertion::MemberPin {
                        net: Some(sw_net.clone()),
                        designator: "Q2".to_owned(),
                        pin: "D".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(sw_net.clone()),
                        designator: "C1".to_owned(),
                        pin: "2".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(sw_net.clone()),
                        designator: "D1".to_owned(),
                        pin: "1".to_owned(),
                    },
                    AnswerAssertion::MemberPin {
                        net: Some(sw_net),
                        designator: "D2".to_owned(),
                        pin: "2".to_owned(),
                    },
                ],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb19_opto_isolated_stage
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb19_opto_isolated_stage");
        let u1 = oracle.unique_part("U1");
        let r1 = oracle.unique_part("R1");
        let r2 = oracle.unique_part("R2");

        // Terminal neighbours of U1.C (pin index 3) -> R2
        let (out_net, nb) = oracle.neighbour_parts_of_pin(&sheet.doc, u1, 3);
        assert_eq!(out_net, "OUT_MCU");
        assert!(nb.contains("R2"));
        out.push((
            idx,
            Question {
                id: "hb19_nb_u1_collector".to_owned(),
                family: QuestionFamily::TerminalNeighbours,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Which part shares a net with optocoupler collector U1.C?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "U1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: vec![AnswerAssertion::MemberPin {
                    net: Some(out_net),
                    designator: "R2".to_owned(),
                    pin: "2".to_owned(),
                }],
            },
        ));

        // Equivalence across galvanic isolation barrier -> no
        let (same, _) = oracle.pins_share_net(&sheet.doc, (r1, 1), (r2, 1));
        assert!(!same);
        out.push((
            idx,
            Question {
                id: "hb19_equiv_isolated_no".to_owned(),
                family: QuestionFamily::Equivalence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Are primary-side R1.2 and MCU-side R2.2 on the same net?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Check(
                    CheckQuery::ShareNet {
                        a: "R1.2".to_owned(),
                        b: "R2.2".to_owned(),
                    },
                )])]),
                assertions: vec![AnswerAssertion::CheckHeader {
                    matched: false,
                    mode: Some("share_net"),
                    left: pin_handle(r1, 1),
                    right: pin_handle(r2, 1),
                }],
            },
        ));
    }

    // -------------------------------------------------------------------------
    // hb20_special_names_and_unlabelled
    // -------------------------------------------------------------------------
    {
        let (idx, sheet, oracle) = by_id("hb20_special_names_and_unlabelled");
        let j1 = oracle.unique_part("J1");
        let r1 = oracle.unique_part("R1");
        let u1 = oracle.unique_part("U1");

        // Attribute: CK9-quoted values ("4.7 k" and "2-pin hdr")
        out.push((
            idx,
            Question {
                id: "hb20_attr_quoted_values".to_owned(),
                family: QuestionFamily::Attribute,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What are the values of J1 and R1 (which contain spaces/punctuation)?"
                    .to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![
                    ViewSpec::Focus {
                        at: "J1".to_owned(),
                        depth: Some(1),
                    },
                    ViewSpec::Focus {
                        at: "R1".to_owned(),
                        depth: Some(1),
                    },
                ])]),
                assertions: vec![
                    AnswerAssertion::PartAttribute {
                        designator: "J1".to_owned(),
                        symbol: None,
                        value: effective_value(&sheet.doc, j1),
                    },
                    AnswerAssertion::PartAttribute {
                        designator: "R1".to_owned(),
                        symbol: None,
                        value: effective_value(&sheet.doc, r1),
                    },
                ],
            },
        ));

        // Node incidence on unlabelled anchor net N(J1.2) via R1.1
        let (unlabelled_name, others) = oracle.other_members_on_pin_net(&sheet.doc, r1, 0);
        assert_eq!(unlabelled_name, "N(J1.2)");
        let mut inc_asserts = vec![AnswerAssertion::NetRecord {
            name: unlabelled_name.clone(),
            kind: Some("signal"),
            pins: Some(3),
            hub: Some(false),
        }];
        for m in &others {
            inc_asserts.push(AnswerAssertion::MemberPin {
                net: Some(unlabelled_name.clone()),
                designator: m.designator.clone(),
                pin: m.pin_line_label.clone(),
            });
        }
        out.push((
            idx,
            Question {
                id: "hb20_inc_unlabelled_anchor".to_owned(),
                family: QuestionFamily::NodeIncidence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "What else is on R1 pin 1's unlabelled net?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                    at: "R1".to_owned(),
                    depth: Some(1),
                }])]),
                assertions: inc_asserts,
            },
        ));

        // Equivalence: J1.2 and U1.IN+ share N(J1.2)
        let (same, shared) = oracle.pins_share_net(&sheet.doc, (j1, 1), (u1, 0));
        assert!(same);
        out.push((
            idx,
            Question {
                id: "hb20_equiv_j1_u1_unlabelled".to_owned(),
                family: QuestionFamily::Equivalence,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt: "Are J1.2 and U1.IN+ on the same net?".to_owned(),
                plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Check(
                    CheckQuery::ShareNet {
                        a: "J1.2".to_owned(),
                        b: "U1.IN+".to_owned(),
                    },
                )])]),
                assertions: vec![
                    AnswerAssertion::CheckHeader {
                        matched: true,
                        mode: Some("share_net"),
                        left: pin_handle(j1, 1),
                        right: pin_handle(u1, 0),
                    },
                    AnswerAssertion::NetRecord {
                        name: shared.unwrap(),
                        kind: Some("signal"),
                        pins: Some(3),
                        hub: Some(false),
                    },
                ],
            },
        ));

        // Edit verification: delete wire separating J1.2 from R1.1 + U1.IN+ -> E split
        out.push((
            idx,
            Question {
                id: "hb20_edit_split_unlabelled".to_owned(),
                family: QuestionFamily::EditVerification,
                sheet_name: sheet.id.to_owned(),
                sheet_kind: SheetKind::HandBuilt,
                prompt:
                    "After deleting the wire between J1.2 and R1.1, what changed in the circuit?"
                        .to_owned(),
                plan: CallPlan::EditDelta(edit_hb20_split_unlabelled),
                assertions: vec![AnswerAssertion::EventLine {
                    kind: "split",
                    required_tokens: vec!["N(J1.2)".to_owned(), "N(R1.1)".to_owned()],
                }],
            },
        ));
    }

    out
}

/// Builds all 7 question families for one generated benchmark sheet (`100`, `1k`, or `10k`),
/// deriving every target and answer directly from [`DocOracle`].
pub fn build_generated_questions(
    scale: GeneratedScale,
    doc: &Doc,
    symbols: &SymbolLibrary,
) -> Vec<Question> {
    let oracle = DocOracle::build(doc, symbols);
    let sname = scale.sheet_name();
    let skind = scale.sheet_kind();
    let mut qs = Vec::new();

    // 1. Orientation (1 call: summary)
    let mut orient_asserts = vec![
        AnswerAssertion::HeaderToken {
            view: "summary",
            token: format!("parts={}", oracle.part_count),
        },
        AnswerAssertion::HeaderToken {
            view: "summary",
            token: format!("pins={}", oracle.pin_count),
        },
        AnswerAssertion::HeaderToken {
            view: "summary",
            token: format!("nets={}", oracle.net_count),
        },
        AnswerAssertion::HeaderToken {
            view: "summary",
            token: format!("rails={}", oracle.rails.len()),
        },
    ];
    if scale == GeneratedScale::Parts10k {
        orient_asserts.push(AnswerAssertion::HasElision);
    }
    qs.push(Question {
        id: format!("{sname}_orient_summary"),
        family: QuestionFamily::Orientation,
        sheet_name: sname.to_owned(),
        sheet_kind: skind,
        prompt: format!("Orient on {sname}: what are the sheet counts and rails?"),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![])]),
        assertions: orient_asserts,
    });

    if matches!(scale, GeneratedScale::Parts1k | GeneratedScale::Parts10k) {
        let u1_pid = oracle.unique_part("U1");
        qs.push(Question {
            id: format!("{sname}_orient_outline_paged"),
            family: QuestionFamily::Orientation,
            sheet_name: sname.to_owned(),
            sheet_kind: skind,
            prompt: format!("Read the first CB11-budgeted outline page of {sname}."),
            plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Outline {
                limit: None,
            }])]),
            assertions: vec![
                AnswerAssertion::HeaderToken {
                    view: "outline",
                    token: format!("parts={}", oracle.part_count),
                },
                AnswerAssertion::PartAttribute {
                    designator: "U1".to_owned(),
                    symbol: Some(sym_name(symbols, doc, u1_pid)),
                    value: effective_value(doc, u1_pid),
                },
                AnswerAssertion::HasElision,
            ],
        });
    }

    // 2. Attribute (1 call: midpoint part)
    let attr_idx = oracle.part_count / 2;
    let attr_des = format!("U{attr_idx}");
    let attr_pid = oracle.unique_part(&attr_des);
    let attr_val = effective_value(doc, attr_pid);
    let attr_sym = sym_name(symbols, doc, attr_pid);
    qs.push(Question {
        id: format!("{sname}_attr_{attr_des}"),
        family: QuestionFamily::Attribute,
        sheet_name: sname.to_owned(),
        sheet_kind: skind,
        prompt: format!("What is {attr_des}'s value and symbol on {sname}?"),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
            at: attr_des.clone(),
            depth: Some(1),
        }])]),
        assertions: vec![AnswerAssertion::PartAttribute {
            designator: attr_des,
            symbol: Some(attr_sym),
            value: attr_val,
        }],
    });

    // Pick a multi-pin net if present on this generated sheet, otherwise a real pin net.
    if let Some((_nid, net_name, members)) = oracle.largest_multi_pin_net() {
        let first = &members[0];
        let second = &members[1];
        let is_hub = members.len() > 32 || oracle.rails.iter().any(|r| r.name == net_name);

        // 3. Node incidence (1 call if non-hub, 2 calls if hub)
        let inc_plan = if is_hub {
            vec![
                CallStep::Static(vec![ViewSpec::Focus {
                    at: first.designator.clone(),
                    depth: Some(1),
                }]),
                CallStep::FollowNetOfPin {
                    part_designator: first.designator.clone(),
                    pin_label: first.pin_line_label.clone(),
                },
            ]
        } else {
            vec![CallStep::Static(vec![ViewSpec::Focus {
                at: first.designator.clone(),
                depth: Some(1),
            }])]
        };
        let mut inc_asserts = vec![AnswerAssertion::NetRecord {
            name: net_name.clone(),
            kind: None,
            pins: Some(members.len()),
            hub: Some(is_hub),
        }];
        for m in members.iter().skip(1).take(8) {
            inc_asserts.push(AnswerAssertion::MemberPin {
                net: Some(net_name.clone()),
                designator: m.designator.clone(),
                pin: m.pin_line_label.clone(),
            });
        }
        qs.push(Question {
            id: format!("{sname}_inc_largest_net"),
            family: QuestionFamily::NodeIncidence,
            sheet_name: sname.to_owned(),
            sheet_kind: skind,
            prompt: format!(
                "What else is on {}.{}'s net ({net_name}) on {sname}?",
                first.designator, first.pin_line_label
            ),
            plan: CallPlan::ContextCalls(inc_plan),
            assertions: inc_asserts,
        });

        // 4. Terminal neighbours (1 or 2 calls)
        let nb_plan = if is_hub {
            vec![
                CallStep::Static(vec![ViewSpec::Focus {
                    at: second.designator.clone(),
                    depth: Some(1),
                }]),
                CallStep::FollowNetOfPin {
                    part_designator: second.designator.clone(),
                    pin_label: second.pin_line_label.clone(),
                },
            ]
        } else {
            vec![CallStep::Static(vec![ViewSpec::Focus {
                at: second.designator.clone(),
                depth: Some(1),
            }])]
        };
        qs.push(Question {
            id: format!("{sname}_nb_largest_net"),
            family: QuestionFamily::TerminalNeighbours,
            sheet_name: sname.to_owned(),
            sheet_kind: skind,
            prompt: format!(
                "Which parts share a net with {}.{} on {sname}?",
                second.designator, second.pin_line_label
            ),
            plan: CallPlan::ContextCalls(nb_plan),
            assertions: vec![AnswerAssertion::MemberPin {
                net: Some(net_name.clone()),
                designator: first.designator.clone(),
                pin: first.pin_line_label.clone(),
            }],
        });

        // 5. Equivalence (1 call: yes pair on multi-pin net + no pair with another part)
        let disjoint = oracle
            .unconnected_pins
            .iter()
            .find(|p| p.part_id != first.part_id && p.part_id != second.part_id)
            .expect("generated sheet has unconnected pin");
        let a_ref = format!("{}.{}", first.designator, first.pin_line_label);
        let b_ref = format!("{}.{}", second.designator, second.pin_line_label);
        let c_ref = format!("{}.{}", disjoint.designator, disjoint.pin_line_label);
        qs.push(Question {
            id: format!("{sname}_equiv_pair"),
            family: QuestionFamily::Equivalence,
            sheet_name: sname.to_owned(),
            sheet_kind: skind,
            prompt: format!(
                "Are {a_ref} and {b_ref} on the same net, and are {a_ref} and {c_ref} on the same net?"
            ),
            plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![
                ViewSpec::Check(CheckQuery::ShareNet {
                    a: a_ref.clone(),
                    b: b_ref,
                }),
                ViewSpec::Check(CheckQuery::ShareNet { a: a_ref, b: c_ref }),
            ])]),
            assertions: vec![
                AnswerAssertion::CheckHeader {
                    matched: true,
                    mode: Some("share_net"),
                    left: pin_handle(first.part_id, first.pin_idx as usize),
                    right: pin_handle(second.part_id, second.pin_idx as usize),
                },
                AnswerAssertion::CheckHeader {
                    matched: false,
                    mode: Some("share_net"),
                    left: pin_handle(first.part_id, first.pin_idx as usize),
                    right: pin_handle(disjoint.part_id, disjoint.pin_idx as usize),
                },
                AnswerAssertion::NetRecord {
                    name: net_name,
                    kind: None,
                    pins: Some(members.len()),
                    hub: Some(is_hub),
                },
            ],
        });
    } else {
        // Fallback when a small generated scale has only single-pin nets: verify single-pin
        // incidence, zero external neighbours, and PinOnNet / ShareNet equivalence.
        let p0 = oracle.unique_part("U1");
        let p1 = oracle.unique_part("U2");
        let n0 = oracle.net_name(oracle.pin_net(doc, p0, 0)).to_owned();
        let (_, pin0_lbl) = crate::oracle::pin_labels(doc, symbols, p0, doc.part(p0).unwrap(), 0);
        let (_, pin1_lbl) = crate::oracle::pin_labels(doc, symbols, p1, doc.part(p1).unwrap(), 0);

        qs.push(Question {
            id: format!("{sname}_inc_u1_p0"),
            family: QuestionFamily::NodeIncidence,
            sheet_name: sname.to_owned(),
            sheet_kind: skind,
            prompt: format!("What is on U1.{pin0_lbl}'s net on {sname}?"),
            plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                at: "U1".to_owned(),
                depth: Some(1),
            }])]),
            assertions: vec![
                AnswerAssertion::PartPinOnNet {
                    designator: "U1".to_owned(),
                    pin: pin0_lbl.clone(),
                    net: n0.clone(),
                },
                AnswerAssertion::NetRecord {
                    name: n0.clone(),
                    kind: None,
                    pins: Some(1),
                    hub: None,
                },
            ],
        });

        qs.push(Question {
            id: format!("{sname}_nb_u1_p0"),
            family: QuestionFamily::TerminalNeighbours,
            sheet_name: sname.to_owned(),
            sheet_kind: skind,
            prompt: format!("What is the neighbourhood around U1 on {sname}?"),
            plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Focus {
                at: "U1".to_owned(),
                depth: Some(1),
            }])]),
            assertions: vec![AnswerAssertion::PartPinOnNet {
                designator: "U1".to_owned(),
                pin: pin0_lbl.clone(),
                net: n0.clone(),
            }],
        });

        qs.push(Question {
            id: format!("{sname}_equiv_u1_u2"),
            family: QuestionFamily::Equivalence,
            sheet_name: sname.to_owned(),
            sheet_kind: skind,
            prompt: format!(
                "Is U1.{pin0_lbl} on {n0}, and do U1.{pin0_lbl} and U2.{pin1_lbl} share a net?"
            ),
            plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![
                ViewSpec::Check(CheckQuery::PinOnNet {
                    pin: format!("U1.{pin0_lbl}"),
                    net: n0.clone(),
                }),
                ViewSpec::Check(CheckQuery::ShareNet {
                    a: format!("U1.{pin0_lbl}"),
                    b: format!("U2.{pin1_lbl}"),
                }),
            ])]),
            assertions: vec![
                AnswerAssertion::CheckHeader {
                    matched: true,
                    mode: Some("pin_on_net"),
                    left: pin_handle(p0, 0),
                    right: oracle.net_key(oracle.pin_net(doc, p0, 0)).to_owned(),
                },
                AnswerAssertion::CheckHeader {
                    matched: false,
                    mode: Some("share_net"),
                    left: pin_handle(p0, 0),
                    right: pin_handle(p1, 0),
                },
            ],
        });
    }

    // 6. Absence (1 call: scoped unconnected pin check; plus unscoped paged check on 10k)
    let unc = oracle
        .unconnected_pins
        .first()
        .expect("generated sheet has unconnected pin");
    let unc_pin_ref = format!("{}.{}", unc.designator, unc.pin_line_label);
    qs.push(Question {
        id: format!("{sname}_abs_unconnected_scoped"),
        family: QuestionFamily::Absence,
        sheet_name: sname.to_owned(),
        sheet_kind: skind,
        prompt: format!("Is pin {unc_pin_ref} unconnected on {sname}?"),
        plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
            tier: Some(0),
            handle: Some(unc_pin_ref),
        }])]),
        assertions: vec![AnswerAssertion::FindingLine {
            id: "pin.unconnected",
            required_handles: vec![pin_handle(unc.part_id, unc.pin_idx as usize)],
        }],
    });

    if scale == GeneratedScale::Parts10k {
        let first_single_pin_net = oracle
            .unconnected_pins
            .iter()
            .min_by(|a, b| {
                let na = oracle.net_name(oracle.pin_net(doc, a.part_id, a.pin_idx as usize));
                let nb = oracle.net_name(oracle.pin_net(doc, b.part_id, b.pin_idx as usize));
                omnia_circuit::cmp_natural(na, nb)
            })
            .expect("10k sheet has single-pin nets");
        let first_single_pin_net_handle = oracle
            .net_key(oracle.pin_net(
                doc,
                first_single_pin_net.part_id,
                first_single_pin_net.pin_idx as usize,
            ))
            .to_owned();
        qs.push(Question {
            id: "gen_10k_abs_sheet_findings_paged".to_owned(),
            family: QuestionFamily::Absence,
            sheet_name: sname.to_owned(),
            sheet_kind: skind,
            prompt: "List the first page of Tier 0 absence findings on the 10k sheet within CB11."
                .to_owned(),
            plan: CallPlan::ContextCalls(vec![CallStep::Static(vec![ViewSpec::Findings {
                tier: Some(0),
                handle: None,
            }])]),
            assertions: vec![
                AnswerAssertion::FindingLine {
                    id: "net.single_pin",
                    required_handles: vec![first_single_pin_net_handle],
                },
                AnswerAssertion::HasElision,
            ],
        });
    }

    // 7. Edit verification (0 extra calls: change U1's value to 4k7)
    let u1_pid = oracle.unique_part("U1");
    let u1_old = effective_value(doc, u1_pid);
    qs.push(Question {
        id: format!("{sname}_edit_value_u1"),
        family: QuestionFamily::EditVerification,
        sheet_name: sname.to_owned(),
        sheet_kind: skind,
        prompt: format!(
            "After changing U1's value to 4k7 on {sname}, what changed in the circuit?"
        ),
        plan: CallPlan::EditDelta(edit_gen_u1_value_4k7),
        assertions: vec![AnswerAssertion::EventLine {
            kind: "value",
            required_tokens: vec!["U1".to_owned(), u1_old, "4k7".to_owned()],
        }],
    });

    qs
}

// ---------------------------------------------------------------------------------------------
// Deterministic edit actions for `EditVerification` (`CD14`, `CB12`: 0 extra calls)
// ---------------------------------------------------------------------------------------------

fn edit_hb01_set_param_r1(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let r1 = doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "R1")
        .map(|(id, _)| id)
        .expect("R1 exists");
    let val = ParamValue::Real {
        raw: Arc::from("22k"),
        value: parse_value("22k", Some("ohm")).expect("22k parses"),
    };
    let change = doc
        .apply(Command::SetParam {
            part: r1,
            name: Arc::from("resistance"),
            value: Some(val),
        })
        .expect("SetParam succeeds");
    journal.update(circuit, doc, symbols, &change);
    rev_before
}

fn edit_hb02_merge_vin_filt(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let r1 = doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "R1")
        .map(|(id, _)| id)
        .expect("R1 exists");
    let pins = doc.pins(r1).expect("R1 pins");
    let (a, b) = (pins[0], pins[1]);
    let change = doc
        .apply(Command::AddWires(vec![omnia_doc::Wire { a, b }]))
        .expect("AddWires bridging VIN and FILT succeeds");
    journal.update(circuit, doc, symbols, &change);
    rev_before
}

fn edit_hb04_rename_r3_to_r9(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let r3 = doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "R3")
        .map(|(id, _)| id)
        .expect("R3 exists");
    let change = doc
        .apply(Command::SetText {
            item: ItemId::Part(r3),
            field: TextField::Designator,
            text: Arc::from("R9"),
        })
        .expect("SetText Designator succeeds");
    journal.update(circuit, doc, symbols, &change);
    rev_before
}

fn edit_hb05_add_c2(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let def = def_capacitor(symbols, "10u");
    let change = doc
        .apply(Command::PlacePart {
            part: Part {
                symbol: def.symbol,
                at: pt(96, 32),
                orient: Orient::IDENTITY,
                designator: Arc::from("C2"),
                value: Arc::from("10u"),
            },
            local_pins: def.local_pins.clone(),
            local_bounds: def.local_bounds,
            def: PlaceDef::Unmodelled,
            params: Params::new(),
        })
        .expect("PlacePart C2 succeeds");
    journal.update(circuit, doc, symbols, &change);
    rev_before
}

fn edit_hb07_remove_c4(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let c4 = doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "C4")
        .map(|(id, _)| id)
        .expect("C4 exists");
    let change = doc
        .apply(Command::Delete {
            items: vec![ItemId::Part(c4)],
            with_wires: false,
        })
        .expect("Delete C4 succeeds");
    journal.update(circuit, doc, symbols, &change);
    rev_before
}

fn edit_hb08_value_then_undo(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let r5 = doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "R5")
        .map(|(id, _)| id)
        .expect("R5 exists");
    let val = ParamValue::Real {
        raw: Arc::from("10k"),
        value: parse_value("10k", Some("ohm")).expect("10k parses"),
    };
    let c1 = doc
        .apply(Command::SetParam {
            part: r5,
            name: Arc::from("resistance"),
            value: Some(val),
        })
        .expect("SetParam succeeds");
    journal.update(circuit, doc, symbols, &c1);
    let c2 = doc.undo().expect("undo succeeds");
    journal.update(circuit, doc, symbols, &c2);
    rev_before
}

fn edit_hb11_tie_r1_to_gnd(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let r1 = doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "R1")
        .map(|(id, _)| id)
        .expect("R1 exists");
    let pos = doc.pins(r1).expect("R1 pins")[1];
    let change = doc
        .apply(Command::AddLabel(omnia_doc::Label {
            at: pos,
            text: Arc::from("GND"),
        }))
        .expect("AddLabel GND succeeds");
    journal.update(circuit, doc, symbols, &change);
    rev_before
}

fn edit_hb20_split_unlabelled(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let j1 = doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "J1")
        .map(|(id, _)| id)
        .expect("J1 exists");
    let j1_p2 = doc.pins(j1).expect("J1 pins")[1];
    let wire_id = doc
        .wires()
        .find(|(_, w)| w.a == j1_p2 || w.b == j1_p2)
        .map(|(id, _)| id)
        .expect("wire touching J1.2 exists");
    let change = doc
        .apply(Command::Delete {
            items: vec![ItemId::Wire(wire_id)],
            with_wires: false,
        })
        .expect("Delete wire succeeds");
    journal.update(circuit, doc, symbols, &change);
    rev_before
}

fn edit_gen_u1_value_4k7(
    doc: &mut Doc,
    circuit: &mut Circuit,
    journal: &mut Journal,
    symbols: &SymbolLibrary,
) -> u64 {
    let rev_before = doc.revision();
    let u1 = doc
        .parts()
        .find(|(_, p)| p.designator.as_ref() == "U1")
        .map(|(id, _)| id)
        .expect("U1 exists");
    let change = doc
        .apply(Command::SetText {
            item: ItemId::Part(u1),
            field: TextField::Value,
            text: Arc::from("4k7"),
        })
        .expect("SetText Value succeeds");
    journal.update(circuit, doc, symbols, &change);
    rev_before
}
