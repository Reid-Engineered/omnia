//! SD3 / PINV3. Exercise actual catalog decks at modest forward bias.
//! These are checks of generic behavior, not manufacturer specifications.
use omnia_doc::EmbeddedSimBinding;
use omnia_parts::{Catalog, PartQuery};

#[test]
fn sd3_discrete_variants_have_correct_polarity_and_gain() {
    let catalog = Catalog::builtin();
    let mut counts = [0; 3];
    for part in catalog.search(&PartQuery::default()) {
        if !part.source_id.starts_with("omnia:lp-") {
            continue;
        }
        let def = catalog.to_embedded(&part.source_id).unwrap();
        let EmbeddedSimBinding::Model {
            spice_prefix,
            entry,
            terminals,
            spice,
            ..
        } = &def.sim
        else {
            panic!("{} missing model", part.name);
        };
        let pins: Vec<_> = terminals
            .iter()
            .map(|&i| def.pins[usize::from(i)].name.as_ref())
            .collect();
        let (circuit, expected) = match part.symbol_name.as_ref() {
            "Diode-COM-Standard-Pkg-KA" => {
                counts[0] += 1;
                assert_eq!(*spice_prefix, 'D');
                assert_eq!(pins, ["a", "k"]);
                (format!("I1 0 out 10m\nD1 out 0 {entry}"), 0.55..0.8)
            }
            symbol => {
                assert_eq!(*spice_prefix, 'Q');
                assert_eq!(pins, ["c", "b", "e"]);
                let sign = match symbol {
                    "Transistor-COM-BJT-NPN" => {
                        counts[1] += 1;
                        1
                    }
                    "Transistor-COM-BJT-PNP" => {
                        counts[2] += 1;
                        -1
                    }
                    _ => panic!("unexpected symbol {symbol}"),
                };
                // 1 uA of base drive and a 1k load give 1 mV per unit of current gain.
                let range = match part
                    .name
                    .split_whitespace()
                    .next()
                    .unwrap()
                    .chars()
                    .last()
                    .unwrap()
                {
                    'A' => 0.14..0.18,
                    'B' => 0.26..0.32,
                    'C' => 0.47..0.56,
                    _ => panic!("unknown gain group {}", part.name),
                };
                (
                    format!(
                        "V1 rail 0 {}\nI1 0 b {sign}u\nR1 rail c 1k\nQ1 c b 0 {entry}\nE1 out 0 rail c {sign}",
                        sign * 5
                    ),
                    range,
                )
            }
        };
        let deck = format!("SD3 discrete\n{spice}\n{circuit}\n.op\n.end\n");
        let output = risc_c::run_str(&deck).unwrap();
        let value = output
            .operating_point()
            .unwrap()
            .get(&output.circuit, "v(out)")
            .unwrap();
        assert!(expected.contains(&value), "{}: {value} V", part.name);
    }
    assert_eq!(counts, [8, 6, 12]);
}
