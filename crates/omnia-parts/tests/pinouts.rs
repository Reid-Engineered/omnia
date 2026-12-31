//! Checks every built-in part against an independent table of datasheet pinouts (`PD5`, `PINV3`).

use std::collections::BTreeSet;

use omnia_parts::{Catalog, PartQuery};

#[path = "support/pinouts.rs"]
mod pinouts;

/// Parts with three or more pins, or a cathode, that stand for no single numbered package: generic devices,
/// controlled sources, instruments, transformers, connectors, switches and the relays whose
/// maker prints no terminal numbers.
const NO_PACKAGE_NUMBERS: &str = "diode-signal bjt-npn-gp bjt-pnp-gp mosfet-nmos-enh mosfet-pmos-enh \
    opamp-generic opamp-gp opamp-jfet optocoupler-npn potentiometer vccs vcvs xfmr-1-1 xfmr-1-2 \
    xfmr-2-1 xfmr-4-1 xfmr-10-1 xfmr-19-1 xfmr-audio-600 xfmr-ct-10-1 xfmr-ct-20-1 hdr-1x4 \
    jst-xh-4pin term-4pin sw-spdt-a sw-spdt-b sw-slide-spdt relay-spst-5v relay-spst-12v \
    srd-05vdc-sl-c srd-12vdc-sl-c";

fn catalog_pins(catalog: &Catalog, source_id: &str) -> Vec<(String, String)> {
    let def = catalog.to_embedded(source_id).unwrap();
    let mut pins: Vec<_> = def
        .pins
        .iter()
        .map(|pin| (pin.number.to_string(), pin.name.replace(' ', "_")))
        .collect();
    pins.sort();
    pins
}

#[test]
fn pinv3_named_devices_carry_their_datasheet_pinout() {
    let catalog = Catalog::builtin();
    let mut seen = BTreeSet::new();
    for (package, _, ids) in pinouts::PINOUTS {
        for id in ids.split_whitespace() {
            assert!(seen.insert(id), "{id} is listed twice");
            let mut expected: Vec<_> = pinouts::pinout(id)
                .unwrap()
                .into_iter()
                .map(|(number, function)| (number.to_owned(), function.to_owned()))
                .collect();
            expected.sort();
            assert_eq!(
                catalog_pins(&catalog, &format!("omnia:{id}")),
                expected,
                "{id} ({package})"
            );
        }
    }
}

/// Makers order the leads of TO-92 transistors differently, so each of those parts says which pin
/// is which in the description the browser shows.
#[test]
fn pinv3_to92_transistors_name_their_lead_order() {
    let catalog = Catalog::builtin();
    let mut checked = 0;
    for (package, _, ids) in pinouts::PINOUTS {
        for id in ids.split_whitespace() {
            let def = catalog.to_embedded(&format!("omnia:{id}")).unwrap();
            let discrete = matches!(&*def.category, "Transistors" | "Thyristors") || id == "tl431";
            let other_package = ["(TO-18)", "(TO-126)"]
                .iter()
                .any(|package| def.description.contains(package));
            if !package.contains("TO-92") || !discrete || other_package {
                continue;
            }
            let leads: Vec<_> = catalog_pins(&catalog, &format!("omnia:{id}"))
                .into_iter()
                .map(|(number, name)| format!("{name}={number}"))
                .collect();
            let order = format!("Package pins {}", leads.join(", "));
            assert!(
                def.description.contains(&order)
                    && def
                        .description
                        .contains("; other makers may order the leads differently"),
                "{id} ({package}): {}",
                def.description
            );
            // Makers disagree most about JFETs, so those also say whose numbering this is.
            assert!(
                !def.description.contains("JFET") || def.description.contains(" as numbered by "),
                "{id}: {}",
                def.description
            );
            checked += 1;
        }
    }
    assert!(checked > 0);
}

/// A new part cannot skip the table: anything with three pins, a cathode or a package-specific
/// symbol is either in it, from the LibrePCB import (CBE transistors, and diodes with their cathode
/// on pin 1), or listed as having no numbering.
#[test]
fn pinv3_every_multi_lead_part_has_a_recorded_pinout() {
    let catalog = Catalog::builtin();
    let exempt: BTreeSet<_> = NO_PACKAGE_NUMBERS.split_whitespace().collect();
    let mut used = BTreeSet::new();
    for part in catalog.search(&PartQuery::default()) {
        let id = part.source_id.strip_prefix("omnia:").unwrap();
        let pins = catalog_pins(&catalog, &part.source_id);
        let polarised = pins.iter().any(|(_, name)| name == "k");
        if pins.len() < 3 && !polarised && !part.symbol_name.contains("-Pkg-") {
            continue;
        }
        if exempt.contains(id) {
            assert!(
                pinouts::pinout(id).is_none(),
                "{id} is both listed and exempt"
            );
            used.insert(id.to_owned());
        } else if id.starts_with("lp-") {
            let pin = |number: &str, name: &str| (number.to_owned(), name.to_owned());
            if polarised {
                assert_eq!(pins, [pin("1", "k"), pin("2", "a")], "{id}");
            } else {
                assert_eq!(pins, [pin("1", "c"), pin("2", "b"), pin("3", "e")], "{id}");
            }
        } else {
            assert!(
                pinouts::pinout(id).is_some(),
                "{id} has no recorded pinout; add it from its datasheet"
            );
        }
    }
    assert_eq!(
        used.len(),
        exempt.len(),
        "an exempt part is gone from the catalog"
    );
}
