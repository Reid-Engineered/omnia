//! End-to-end simulation verification of every modelled part in `Catalog::builtin()` under
//! RIS-C (`SD3`, `PINV3`).
//!
//! Exercises every built-in `Model` and `Subckt` binding across all 25 component families,
//! asserting clean parsing, finite operating-point convergence, and sensible electrical polarity
//! or transfer behaviour.

use std::collections::BTreeSet;

use omnia_doc::EmbeddedSimBinding;
use omnia_parts::{Catalog, PartQuery, SimClassification};

#[test]
fn sd3_every_builtin_model_and_subckt_converges_in_risc_c() {
    let catalog = Catalog::builtin();
    let all = catalog.search(&PartQuery::default());
    assert!(
        all.len() >= 600,
        "expected >= 600 built-in catalog parts, got {}",
        all.len()
    );

    let mut verified_count = 0usize;
    let mut behavioural_count = 0usize;
    let mut approximate_count = 0usize;
    let mut schematic_only_count = 0usize;
    let mut tested_models = 0usize;
    let mut unique_decks = BTreeSet::new();

    for summary in &all {
        match summary.sim_classification {
            SimClassification::Verified => verified_count += 1,
            SimClassification::Behavioural => behavioural_count += 1,
            SimClassification::Approximate => approximate_count += 1,
            SimClassification::SchematicOnly => schematic_only_count += 1,
        }
        let def = catalog
            .to_embedded(&summary.source_id)
            .unwrap_or_else(|e| panic!("embed {}: {e}", summary.source_id));

        let (prefix, entry, terminals, spice) = match &def.sim {
            EmbeddedSimBinding::None | EmbeddedSimBinding::Primitive { .. } => continue,
            EmbeddedSimBinding::Model {
                spice_prefix,
                entry,
                terminals,
                spice,
                ..
            } => (
                *spice_prefix,
                entry.as_ref(),
                terminals.as_slice(),
                spice.as_ref(),
            ),
            EmbeddedSimBinding::Subckt {
                entry,
                terminals,
                spice,
                ..
            } => ('X', entry.as_ref(), terminals.as_slice(), spice.as_ref()),
        };

        tested_models += 1;
        // Deduplicate by (symbol, prefix, entry, spice) so identical family decks aren't
        // redundantly solved 40 times while every distinct model/subckt + pin binding is proved.
        let key = (
            summary.symbol_name.to_string(),
            prefix,
            entry.to_owned(),
            spice.to_owned(),
        );
        if !unique_decks.insert(key) {
            continue;
        }

        let deck = build_op_harness(
            &summary.source_id,
            &summary.symbol_name,
            prefix,
            entry,
            terminals.len(),
            spice,
        );
        let output = risc_c::run_str(&deck).unwrap_or_else(|e| {
            panic!(
                "RIS-C failed for {} ({entry} on {}): {e}\n--- DECK ---\n{deck}",
                summary.source_id, summary.symbol_name
            )
        });
        let op = output
            .operating_point()
            .unwrap_or_else(|| panic!("no OP result for {}", summary.source_id));
        let vout = op
            .get(&output.circuit, "v(out)")
            .unwrap_or_else(|| panic!("missing v(out) for {}", summary.source_id));
        assert!(
            vout.is_finite(),
            "{} ({entry}) produced non-finite v(out)={vout}",
            summary.source_id
        );
        check_sanity(&summary.source_id, &summary.symbol_name, entry, vout);
    }

    assert!(
        verified_count + behavioural_count + approximate_count >= 500,
        "expected >= 500 simulatable parts (verified={verified_count}, behavioural={behavioural_count}, approximate={approximate_count})"
    );
    assert!(
        schematic_only_count >= 60,
        "expected >= 60 schematic-only parts"
    );
    assert!(tested_models >= 490, "expected >= 490 model/subckt parts");
    assert!(
        unique_decks.len() >= 150,
        "expected >= 150 distinct SPICE decks tested"
    );
}

fn build_op_harness(
    source_id: &str,
    symbol: &str,
    prefix: char,
    entry: &str,
    arity: usize,
    spice: &str,
) -> String {
    let body = match (symbol, arity) {
        ("Diode-COM-Zener", 2) => {
            if entry.starts_with("OM_TVS_BI") {
                format!("V1 in 0 30\nR1 in out 1k\n{prefix}1 out 0 {entry}")
            } else {
                // Reverse-bias Zener / uni-TVS with 40 V through 1 kOhm
                format!("V1 in 0 40\nR1 in out 1k\n{prefix}1 0 out {entry}")
            }
        }
        (
            "Diode-COM-Standard"
            | "Diode-COM-Shottky"
            | "Diode-COM-LED"
            | "Diode-COM-Photodiode"
            | "Diode-COM-Varicap",
            2,
        ) => {
            format!("I1 0 out 10m\n{prefix}1 out 0 {entry}")
        }
        (
            "Transistor-COM-BJT-NPN"
            | "Transistor-COM-Darlington-NPN"
            | "Transistor-COM-Phototransitor",
            3,
        ) => {
            format!(
                "V1 vcc 0 5\nR1 vcc out 1k\nV2 b 0 1.5\nRb b nb 100k\n{prefix}1 out nb 0 {entry}"
            )
        }
        ("Transistor-COM-BJT-PNP" | "Transistor-COM-Darlington-PNP", 3) => {
            format!(
                "V1 vcc 0 5\nR1 out 0 1k\nV2 b 0 3.0\nRb b nb 100k\n{prefix}1 out nb vcc {entry}"
            )
        }
        ("Transistor-COM-MOSFET-N-Enhancement" | "Transistor-Omnia-JFET-N", 3) => {
            format!("V1 vcc 0 5\nR1 vcc out 1k\nV2 g 0 4\n{prefix}1 out g 0 {entry}")
        }
        ("Transistor-COM-MOSFET-P-Enhancement" | "Transistor-Omnia-JFET-P", 3) => {
            format!("V1 vcc 0 5\nR1 out 0 1k\nV2 g 0 1\n{prefix}1 out g vcc {entry}")
        }
        ("Thyristor-Omnia-SCR" | "Thyristor-Omnia-TRIAC", 3) => {
            format!("V1 vcc 0 12\nR1 vcc out 100\nV2 g 0 3\nRg g ng 1k\n{prefix}1 out 0 ng {entry}")
        }
        ("IC-COM-OpAmp", 5) => {
            // Unity-gain voltage follower at Vin = 2.0 V
            format!(
                "Vp vcc 0 15\nVn vee 0 -15\nVin inp 0 2.0\n{prefix}1 inp out vcc vee out {entry}\nRload out 0 10k"
            )
        }
        ("IC-COM-Comparator", 3) => {
            format!(
                "Vpu vcc 0 5\nRpu vcc out 10k\nVp inp 0 3.0\nVn inn 0 1.0\n{prefix}1 inp inn out {entry}"
            )
        }
        ("Regulator-Omnia-3Pin", 3) => {
            if entry.contains("NEG") {
                format!("Vin in 0 -20\n{prefix}1 in 0 out {entry}\nRload out 0 1k")
            } else if entry == "OM_REG_ADJ_POS" {
                format!("Vin in 0 12\n{prefix}1 in adj out {entry}\nR1 out adj 240\nR2 adj 0 720")
            } else if entry == "OM_TL431" {
                format!("Vin in 0 10\nRs in out 1k\n{prefix}1 out out 0 {entry}")
            } else {
                format!("Vin in 0 30\n{prefix}1 in 0 out {entry}\nRload out 0 1k")
            }
        }
        ("IC-Omnia-Switcher", 4) => {
            if entry.contains("ADJ") {
                format!(
                    "Vin in 0 15\n{prefix}1 in 0 out fb {entry}\nR1 out fb 3k\nR2 fb 0 1k\nRload out 0 100"
                )
            } else {
                format!("Vin in 0 20\n{prefix}1 in 0 out out {entry}\nRload out 0 100")
            }
        }
        ("IC-Omnia-Timer555", 8) => {
            // Pins: gnd trig out rst ctrl thr dis vcc
            format!(
                "Vcc vcc 0 5\nVtr trig 0 0.5\nVth thr 0 1.0\n{prefix}1 0 trig out vcc ctrl thr dis vcc {entry}\nRload out 0 1k\nRdis vcc dis 10k\nCctrl ctrl 0 10n"
            )
        }
        (
            "IC-COM-Logic-AND" | "IC-COM-Logic-OR" | "IC-COM-Logic-NAND" | "IC-COM-Logic-NOR"
            | "IC-COM-Logic-XOR" | "IC-COM-Logic-XNOR",
            3,
        ) => {
            format!("Va a 0 5\nVb b 0 0\n{prefix}1 a b out {entry}\nRload out 0 100k")
        }
        ("IC-COM-Logic-Inverter" | "IC-COM-Logic-Buffer" | "IC-COM-Schmitt-Inverted", 2) => {
            format!("Va a 0 5\n{prefix}1 a out {entry}\nRload out 0 100k")
        }
        ("IC-COM-FlipFlop-ClockedD", 4) => {
            format!(
                "Vd d 0 5\nVclk clk 0 5\n{prefix}1 d clk out qn {entry}\nR1 out 0 100k\nR2 qn 0 100k"
            )
        }
        ("Optocoupler-Omnia-NPN", 4) => {
            format!(
                "Vin a 0 5\nRled a led 330\nVcc vcc 0 5\nRc vcc out 1k\n{prefix}1 led 0 0 out {entry}"
            )
        }
        ("Sensor-Omnia-3Pin", 3) => {
            format!("Vcc vcc 0 5\n{prefix}1 vcc out 0 {entry}\nRload out 0 100k")
        }
        ("Switch-COM-SPDT", 3) => {
            format!("Vin in 0 5\n{prefix}1 in out nc {entry}\nR1 out 0 1k\nR2 nc 0 1k")
        }
        ("Relay-IEEE-SPST-NO", 4) => {
            format!("Vcoil c1 0 12\nVload vl 0 5\nRload vl out 100\n{prefix}1 c1 0 out 0 {entry}")
        }
        ("Relay-IEEE-SPDT", 5) => {
            format!(
                "Vcoil c1 0 24\nVload vl 0 5\nRload vl out 100\n{prefix}1 c1 0 out nc 0 {entry}\nRnc nc 0 1k"
            )
        }
        ("Transformer-COM-Standard", 4) => {
            format!("Vin in 0 5\nR1 in p1 10\n{prefix}1 p1 0 out 0 {entry}\nRload out 0 1k")
        }
        ("Transformer-COM-Center", 5) => {
            format!(
                "Vin in 0 5\nR1 in p1 10\n{prefix}1 p1 0 out 0 s2 {entry}\nRload1 out 0 1k\nRload2 s2 0 1k"
            )
        }
        ("IC-Omnia-Driver", 6) => {
            format!(
                "Vcc vcc 0 12\nVi1 i1 0 5\nVi2 i2 0 0\n{prefix}1 i1 i2 vcc 0 out out2 {entry}\nR1 out 0 1k\nR2 out2 0 1k"
            )
        }
        (
            "Source-COM-Battery-Single" | "Source-COM-Battery-Multiple" | "Source-COM-Photovoltaic",
            2,
        ) => {
            format!("{prefix}1 out 0 {entry}\nRload out 0 100")
        }
        (_, 2) => {
            format!("Vin in 0 5\nR1 in out 1k\n{prefix}1 out 0 {entry}")
        }
        _ => panic!("unhandled harness for {source_id} ({symbol}, arity={arity})"),
    };
    format!("SD3 catalog verify {source_id}\n{spice}\n{body}\n.op\n.end\n")
}

fn check_sanity(source_id: &str, symbol: &str, entry: &str, vout: f64) {
    match symbol {
        "IC-COM-OpAmp" => {
            assert!(
                (vout - 2.0).abs() < 0.05,
                "{source_id} ({entry}): unity follower vout={vout} V"
            );
        }
        "Diode-COM-LED" => {
            assert!(
                (1.0..4.0).contains(&vout),
                "{source_id} ({entry}): LED Vf={vout} V out of 1.0..4.0 V"
            );
        }
        "Diode-COM-Shottky" => {
            assert!(
                (0.15..0.65).contains(&vout),
                "{source_id} ({entry}): Schottky Vf={vout} V out of 0.15..0.65 V"
            );
        }
        "Source-COM-Battery-Single" | "Source-COM-Battery-Multiple" => {
            assert!(
                vout > 0.8 && vout < 15.0,
                "{source_id} ({entry}): battery V={vout} V"
            );
        }
        "Regulator-Omnia-3Pin" if entry == "OM_REG_POS_5V" => {
            assert!(
                (vout - 5.0).abs() < 0.15,
                "{source_id}: 5V reg output={vout} V"
            );
        }
        "Regulator-Omnia-3Pin" if entry == "OM_REG_POS_3V3" => {
            assert!(
                (vout - 3.3).abs() < 0.15,
                "{source_id}: 3.3V reg output={vout} V"
            );
        }
        "Regulator-Omnia-3Pin" if entry == "OM_REG_NEG_5V" => {
            assert!(
                (vout + 5.0).abs() < 0.15,
                "{source_id}: -5V reg output={vout} V"
            );
        }
        "Regulator-Omnia-3Pin" if entry == "OM_REG_ADJ_POS" => {
            // R1=240, R2=720 -> Vout = 1.25 * (1 + 720/240) = 5.0 V
            assert!(
                (vout - 5.0).abs() < 0.2,
                "{source_id}: adj reg output={vout} V"
            );
        }
        "IC-COM-Logic-AND" => {
            assert!(
                vout < 0.3,
                "{source_id}: AND(1,0) should be low, got {vout}"
            );
        }
        "IC-COM-Logic-OR" => {
            assert!(
                vout > 2.5,
                "{source_id}: OR(1,0) should be high, got {vout}"
            );
        }
        "IC-COM-Logic-NAND" => {
            assert!(
                vout > 2.5,
                "{source_id}: NAND(1,0) should be high, got {vout}"
            );
        }
        "IC-COM-Logic-NOR" => {
            assert!(
                vout < 0.3,
                "{source_id}: NOR(1,0) should be low, got {vout}"
            );
        }
        "IC-COM-Logic-XOR" => {
            assert!(
                vout > 2.5,
                "{source_id}: XOR(1,0) should be high, got {vout}"
            );
        }
        "IC-COM-Logic-XNOR" => {
            assert!(
                vout < 0.3,
                "{source_id}: XNOR(1,0) should be low, got {vout}"
            );
        }
        "IC-COM-Logic-Inverter" | "IC-COM-Schmitt-Inverted" => {
            assert!(vout < 0.3, "{source_id}: INV(1) should be low, got {vout}");
        }
        "IC-COM-Logic-Buffer" => {
            assert!(vout > 2.5, "{source_id}: BUF(1) should be high, got {vout}");
        }
        "IC-Omnia-Timer555" => {
            assert!(
                vout > 4.0,
                "{source_id}: 555 triggered (trig=0.5V < Vcc/3) should output high, got {vout}"
            );
        }
        _ => {}
    }
}
