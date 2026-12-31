//! What every modelled part in the built-in catalog must do, as one table that both engines run
//! (`SD3`, `SD5`, `PINV3`, `PINV11`).
//!
//! Each case places the real catalog part in a document, joins its pins to named nets **by
//! package pin number**, lowers the circuit and checks voltages and currents. Numbers come from
//! the datasheet table in `omnia-parts/tests/support/pinouts.rs`, so a wrong pin number, a wrong
//! terminal order in `[sim]` and a wrong model all fail here.
//!
//! A deck has one element per line, in SPICE order, with `0` as ground:
//!
//! ```text
//! V a b volts            I a b amps (through the source from a to b)
//! P a b v1 v2 delay rise fall width period
//! S a b amplitude hertz  R|C|L a b value
//! U function=net ...     the part under test; `-` leaves a pin unconnected
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use omnia_circuit::Circuit;
use omnia_doc::{
    Command, Doc, EmbeddedPartDef, EmbeddedSimBinding, ItemId, Label, Orient, PIN_LATTICE_NM,
    ParamValue, PartId, Pt, parse_value,
};
use omnia_parts::{Catalog, PartQuery};
use omnia_sim::{Analysis, CircuitIr, ProbeSpec, Sample, SimEngine, Trace};
use omnia_symbols::SymbolLibrary;

#[path = "../../../omnia-parts/tests/support/pinouts.rs"]
#[allow(dead_code)] // each test binary uses only part of the shared table
mod pinouts;

pub struct Case {
    pub name: &'static str,
    /// Part id without the `omnia:` prefix.
    pub id: String,
    deck: String,
    /// End of the transient run in seconds; `None` solves the operating point only.
    stop: Option<f64>,
    checks: Vec<Check>,
}

#[derive(Clone, Debug)]
enum Check {
    /// Net voltage at a time.
    V(&'static str, f64, f64, f64),
    /// Current entering the part at the pins with this function, at a time.
    I(&'static str, f64, f64, f64),
    /// Rising crossings of a level after a time.
    Rises(&'static str, f64, f64, usize, usize),
    /// Largest value of a net after a time.
    Peak(&'static str, f64, f64, f64),
    /// A net stays between ground and the net `s`, within a margin, at every sample.
    InsideSupply(&'static str, f64),
    /// Current entering these pins never exceeds this much towards the supply net `s`.
    NeverFeeds(&'static str, f64),
}
use Check::{I, InsideSupply, NeverFeeds, Peak, Rises, V};

fn case(
    out: &mut Vec<Case>,
    name: &'static str,
    ids: &str,
    stop: Option<f64>,
    deck: &str,
    checks: &[Check],
) {
    for id in ids.split_whitespace() {
        out.push(Case {
            name,
            id: id.to_owned(),
            deck: deck.to_owned(),
            stop,
            checks: checks.to_vec(),
        });
    }
}

const MS: f64 = 1e-3;
const US: f64 = 1e-6;

pub fn cases() -> Vec<Case> {
    let mut c = Vec::new();
    diodes(&mut c);
    transistors(&mut c);
    thyristors(&mut c);
    amplifiers(&mut c);
    regulators(&mut c);
    low_supply(&mut c);
    timers(&mut c);
    logic(&mut c);
    optos_and_sensors(&mut c);
    switches_and_relays(&mut c);
    drivers(&mut c);
    passives_and_sources(&mut c);
    audio_and_frequency(&mut c);
    c
}

fn diodes(c: &mut Vec<Case>) {
    let two_lead = "1n4001g 1n4004g 1n4007g s1m 1n5400 1n5401 1n5402 1n5404 1n5406 1n5408 s3m \
        6a10 p600j fr104 fr107 her108 mur120 uf4001 uf4004 uf4007 mur460 uf5408 1n4448 1n914 \
        bav21 diode-signal bas16 bas116 bpw34 bpw41n sfh203";
    let schottky = "1n5817 1n5818 1n5819 mbr140 ss14 ss24 1n5820 1n5821 1n5822 ss34 sb540 sb560 1n5711 \
         bat42 bat43 bat85 bat54";
    for (ids, lo, hi) in [(two_lead, 0.45, 0.95), (schottky, 0.15, 0.5)] {
        case(
            c,
            "forward drop",
            ids,
            None,
            "I 0 x 10m\nU a=x k=0",
            &[V("x", 0.0, lo, hi)],
        );
        case(
            c,
            "reverse blocking",
            ids,
            None,
            "V in 0 10\nR in x 1k\nU a=0 k=x",
            &[V("x", 0.0, 9.0, 10.001)],
        );
    }
    let pair = "V in 0 10\nR in top 1k\nI 0 mid 1m\nU a=0 k=top common=mid";
    case(
        c,
        "series pair",
        "bav99 bav199",
        None,
        // 1 mA into the common pin flows on through the upper diode only.
        pair,
        &[I("a", 0.0, -1e-5, 1e-5), I("k", 0.0, -1.1e-3, -0.9e-3)],
    );
    case(
        c,
        "series pair clamps below ground",
        "bav99 bav199",
        None,
        "V in 0 10\nI mid 0 10m\nU a=0 k=in common=mid",
        &[V("mid", 0.0, -1.0, -0.5), I("a", 0.0, 9.9e-3, 10.1e-3)],
    );
    for (id, lo, hi) in [
        ("led-red-5mm led-0603-red led-0805-red", 1.6, 2.2),
        ("led-green-5mm led-0603-green led-0805-green", 1.8, 2.4),
        ("led-blue-5mm led-0603-blue led-0805-blue", 2.7, 3.5),
        ("led-white-5mm led-warmwhite-5mm led-0603-white", 2.7, 3.5),
        ("led-yellow-5mm led-0603-yellow led-amber-5mm", 1.7, 2.4),
        ("led-puregreen-5mm led-uv-5mm led-hp-white-1w", 2.4, 3.8),
        ("led-ir-850nm led-ir-940nm", 1.0, 1.6),
    ] {
        case(
            c,
            "LED forward drop",
            id,
            None,
            "I 0 x 10m\nU a=x k=0",
            &[V("x", 0.0, lo, hi)],
        );
    }
    let zeners = "bzx55c2v4=2.4 bzx55c2v7=2.7 bzx55c3v0=3 bzx55c3v3=3.3 1n4728a=3.3 bzx55c3v6=3.6 \
        bzx55c3v9=3.9 bzx55c4v3=4.3 bzx55c4v7=4.7 1n4732a=4.7 bzx55c5v1=5.1 1n4733a=5.1 \
        bzx55c5v6=5.6 bzx55c6v2=6.2 1n4735a=6.2 bzx55c6v8=6.8 bzx55c7v5=7.5 bzx55c8v2=8.2 \
        bzx55c9v1=9.1 1n4739a=9.1 bzx55c10v=10 bzx55c11v=11 bzx55c12v=12 1n4742a=12 bzx55c13v=13 \
        bzx55c15v=15 1n4744a=15 bzx55c16v=16 bzx55c18v=18 bzx55c20v=20 bzx55c22v=22 bzx55c24v=24 \
        1n4749a=24 bzx55c27v=27 bzx55c30v=30 bzx55c33v=33";
    for (id, nominal) in pairs(zeners) {
        case(
            c,
            "zener voltage",
            id,
            None,
            "I 0 x 5m\nU a=0 k=x",
            &[V("x", 0.0, nominal * 0.94, nominal * 1.06)],
        );
        case(
            c,
            "zener forward",
            id,
            None,
            "I 0 x 5m\nU a=x k=0",
            &[V("x", 0.0, 0.5, 1.0)],
        );
    }
    // The 1 W types at the test current their data sheet gives, within its 5 %.
    for (id, nominal, test_current) in [
        ("1n4728a", 3.3, "76m"),
        ("1n4732a", 4.7, "53m"),
        ("1n4733a", 5.1, "49m"),
        ("1n4735a", 6.2, "41m"),
        ("1n4739a", 9.1, "28m"),
        ("1n4742a", 12.0, "21m"),
        ("1n4744a", 15.0, "17m"),
        ("1n4749a", 24.0, "10.5m"),
    ] {
        case(
            c,
            "zener voltage at its test current",
            id,
            None,
            &format!("I 0 x {test_current}\nU a=0 k=x"),
            &[V("x", 0.0, nominal * 0.95, nominal * 1.05)],
        );
    }
    // A TVS diode stands off its rated voltage, breaks down within the range its data sheet gives
    // at the test current, and clamps below its rated maximum at the 10/1000 us peak current.
    for (id, standoff, test_current, lo, hi, peak, clamp) in [
        ("smbj5.0a", 5.0, "10m", 6.4, 7.07, 65.2, 9.2),
        ("smbj6.8a", 5.8, "10m", 6.45, 7.14, 57.0, 10.5),
        ("smbj12a", 12.0, "1m", 13.3, 14.7, 30.2, 19.9),
        ("smbj15a", 15.0, "1m", 16.7, 18.5, 24.6, 24.4),
        ("smbj18a", 18.0, "1m", 20.0, 22.1, 20.5, 29.2),
        ("smbj24a", 24.0, "1m", 26.7, 29.5, 15.4, 38.9),
        ("smbj33a", 33.0, "1m", 36.7, 40.6, 11.3, 53.3),
        ("p6ke15a", 12.8, "1m", 14.3, 15.8, 28.0, 21.2),
        ("smbj5.0ca", 5.0, "10m", 6.4, 7.07, 65.2, 9.2),
        ("smbj12ca", 12.0, "1m", 13.3, 14.7, 30.2, 19.9),
        ("smbj24ca", 24.0, "1m", 26.7, 29.5, 15.4, 38.9),
    ] {
        let mut decks = vec!["U a=0 k=x"];
        if id.ends_with("ca") {
            decks.push("U a=x k=0");
        }
        for u in decks {
            case(
                c,
                "TVS stands off",
                id,
                None,
                &format!("V in 0 {standoff}\nR in x 1k\n{u}"),
                &[V("x", 0.0, standoff * 0.97, standoff * 1.001)],
            );
            case(
                c,
                "TVS breaks down",
                id,
                None,
                &format!("I 0 x {test_current}\n{u}"),
                &[V("x", 0.0, lo, hi)],
            );
            case(
                c,
                "TVS clamps its peak current",
                id,
                None,
                &format!("I 0 x {peak}\n{u}"),
                &[V("x", 0.0, clamp * 0.9, clamp)],
            );
        }
    }
}

/// Sound, filter and tuning parts, by the resistance, capacitance or resonance they are named for.
fn audio_and_frequency(c: &mut Vec<Case>) {
    // An active buzzer draws about 30 mA from 5 V. A loudspeaker's coil has a little less DC
    // resistance than its rated impedance.
    for (id, r, lo, hi) in [
        ("buzzer-active-5v", 160, 2.45, 2.55),
        ("speaker-8r", 8, 2.2, 2.55),
        ("speaker-4r", 4, 2.2, 2.55),
    ] {
        case(
            c,
            "winding resistance",
            id,
            None,
            &format!("V in 0 5\nR in x {r}\nU 1=x 2=0"),
            &[V("x", 0.0, lo, hi)],
        );
    }
    // An electret capsule sinks a near constant current of a few hundred microamps.
    for volts in [3, 9] {
        case(
            c,
            "electret supply current",
            "mic-electret",
            None,
            &format!("V in 0 {volts}\nR in x 2.2k\nU 1=x 2=0"),
            &[I("1", 0.0, 0.2e-3, 0.5e-3)],
        );
    }
    case(
        c,
        "piezo capacitance",
        "buzzer-piezo",
        Some(22.0 * US),
        "P in 0 0 5 2u 10n 1u 1 2\nR in x 1k\nU 1=x 2=0",
        &[V("x", 22.0 * US, 2.9, 3.4)],
    );
    // Fed 1 V at 100 MHz through its rated impedance, a bead leaves about half of it (0.7 V if
    // the bead were purely reactive), and it passes DC.
    for (id, r) in pairs("ferrite-120r=120 ferrite-600r=600 ferrite-1k=1000") {
        case(
            c,
            "ferrite impedance at 100 MHz",
            id,
            Some(100e-9),
            &format!("S in 0 1 100meg\nR in x {r}\nU 1=x 2=0"),
            &[Peak("x", 60e-9, 0.4, 0.65)],
        );
        case(
            c,
            "ferrite passes direct current",
            id,
            None,
            "I 0 x 100m\nU 1=x 2=0",
            &[V("x", 0.0, 0.005, 0.08)],
        );
    }
    // Discharged from 5 V to 0, a crystal rings at its series resonance: about 10 cycles in 10 periods.
    let crystals = "xtal-32k768=32768 xtal-4mhz=4e6 xtal-8mhz=8e6 xtal-12mhz=12e6 xtal-16mhz=16e6 \
        xtal-20mhz=20e6 xtal-25mhz=25e6";
    for (id, hertz) in pairs(crystals) {
        let period = 1.0 / hertz;
        let load = if hertz < 1e5 { "100k" } else { "1k" };
        case(
            c,
            "crystal resonance",
            id,
            Some(12.0 * period),
            &format!(
                "P in 0 5 0 {} {} 1u 1 2\nR in x {load}\nU 1=x 2=0",
                period,
                period * 1e-2
            ),
            &[Rises("x", 0.0, 2.0 * period, 9, 11)],
        );
    }
    // Stepped by 0.4 V about its bias through a resistor, a varactor moves 63 % in one time
    // constant.
    for (ids, bias, farads) in [
        ("mv209 bb139", 3.0, 29e-12),
        ("mv209 bb139", 25.0, 5e-12),
        ("bb910", 0.5, 40e-12),
        ("bb910", 28.0, 2.5e-12),
    ] {
        let tau = 1e5 * farads;
        case(
            c,
            "varactor capacitance",
            ids,
            Some(1.1 * tau),
            &format!(
                "P in 0 {} {} {} {} 1u 1 2\nR in x 100k\nU a=0 k=x",
                bias - 0.2,
                bias + 0.2,
                tau * 0.1,
                tau * 1e-2
            ),
            // One time constant after the step, for a capacitance within 12 %.
            &[V("x", 1.1 * tau, bias + 0.035, bias + 0.072)],
        );
    }
}

fn pairs(table: &'static str) -> impl Iterator<Item = (&'static str, f64)> {
    table.split_whitespace().map(|row| {
        let (id, value) = row.split_once('=').expect("id=value");
        (id, value.parse().expect("number"))
    })
}

fn transistors(c: &mut Vec<Case>) {
    // Base drive is one eighth of what a reversed transistor (reverse beta 2 to 4) would need to
    // pull the 10 kOhm load down, so swapped collector and emitter leads fail.
    let npn = "bjt-npn-gp 2n3904 2n2222a pn2222a 2n4401 s8050 ss9013 ss9014 2n5088 2n5551 mpsa42 \
        2n2369 2sc1815 bd139 bc337-25 bc337-40 bc547a bc548b bc548c tip31c tip41c mje3055t \
        2sc5200 mmbt3904 mmbt2222a mpsh10 2n3055 LP-NPN";
    let pnp = "bjt-pnp-gp 2n3906 2n2907a pn2907a 2n4403 s8550 ss9015 2n5087 2n5401 mpsa92 \
        2sa1015 bd140 bc327-25 bc327-40 tip32c tip42c mje2955t 2sa1943 mmbt3906 mj2955 LP-PNP";
    let npn_deck = "V vcc 0 5\nR vcc x 10k\nP in 0 0 5 1m 1u 1u 5m 10m\nR in b 100k\nU c=x b=b e=0";
    let pnp_deck = "V vcc 0 5\nR x 0 10k\nP in 0 5 0 1m 1u 1u 5m 10m\nR in b 100k\nU c=x b=b e=vcc";
    let (off, on) = (0.5 * MS, 3.0 * MS);
    case(
        c,
        "NPN switch",
        npn,
        Some(on),
        npn_deck,
        &[V("x", off, 4.9, 5.001), V("x", on, 0.0, 0.4)],
    );
    case(
        c,
        "PNP switch",
        pnp,
        Some(on),
        pnp_deck,
        &[V("x", off, -0.001, 0.1), V("x", on, 4.6, 5.0)],
    );
    // Current gain at the data sheet's test current, inside the range of the part's gain group.
    for (ids, base, lo, hi) in [
        ("bc547a", 10e-6, 110.0, 220.0),
        ("bc548b", 10e-6, 200.0, 450.0),
        ("bc548c", 5e-6, 420.0, 800.0),
        ("bc337-25", 0.4e-3, 160.0, 400.0),
        ("bc337-40", 0.3e-3, 250.0, 630.0),
        ("bc327-25", -0.4e-3, 160.0, 400.0),
        ("bc327-40", -0.3e-3, 250.0, 630.0),
    ] {
        let ends: [f64; 2] = [lo * base, hi * base];
        case(
            c,
            "current gain group",
            ids,
            None,
            &format!(
                "V vc 0 {}\nI 0 b {base}\nU c=vc b=b e=0",
                5.0_f64.copysign(base)
            ),
            &[I("c", 0.0, ends[0].min(ends[1]), ends[0].max(ends[1]))],
        );
    }
    // A Darlington saturates one base-emitter drop above a single transistor and needs two to
    // turn on.
    case(
        c,
        "NPN Darlington",
        "tip120 tip122 mpsa13 bc517",
        Some(on),
        "V vcc 0 5\nR vcc x 1k\nP in 0 0 5 1m 1u 1u 5m 10m\nR in b 10k\nU c=x b=b e=0",
        &[
            V("x", off, 4.9, 5.001),
            V("x", on, 0.4, 1.2),
            V("b", on, 1.0, 1.7),
        ],
    );
    case(
        c,
        "PNP Darlington",
        "tip125 tip127",
        Some(on),
        "V vcc 0 5\nR x 0 1k\nP in 0 5 0 1m 1u 1u 5m 10m\nR in b 10k\nU c=x b=b e=vcc",
        &[
            V("x", off, -0.001, 0.1),
            V("x", on, 3.8, 4.6),
            V("b", on, 3.3, 4.0),
        ],
    );
    // The body diode conducts at 0 V gate drive when drain and source are swapped.
    let nmos = "mosfet-nmos-enh 2n7000 bs170 2n7002 bss138 ao3400a dmg2302u irlml2502 si2302 \
        irf640n irf740 irf840 stp10nk60z fqp30n06l irl540n irlb8721 irlz34n irlz44n stp55nf06l \
        irf1404 irf3205 irf3710 irf520n irf530n irf540n irfz44n";
    let pmos = "mosfet-pmos-enh bs250 zvp2106a bss84 ao3401a dmg2305ux irlml6402 si2301 si2307 \
        ndp6020p fqp27p06 irf4905 irf9530n irf9540n irf9z34n spp80p06p";
    case(
        c,
        "N-channel MOSFET switch",
        nmos,
        Some(on),
        "V vdd 0 10\nR vdd x 1k\nP g 0 0 10 1m 1u 1u 5m 10m\nU d=x g=g s=0",
        &[V("x", off, 9.9, 10.001), V("x", on, 0.0, 0.2)],
    );
    case(
        c,
        "P-channel MOSFET switch",
        pmos,
        Some(on),
        "V vdd 0 10\nR x 0 1k\nP g 0 10 0 1m 1u 1u 5m 10m\nU d=x g=g s=vdd",
        &[V("x", off, -0.001, 0.1), V("x", on, 9.8, 10.001)],
    );
    // On-resistance at each gate drive the data sheet rates, at about its test current, is between
    // half the rated maximum and the maximum.
    for (id, gate, amps, ohms) in [
        ("2n7000", 10.0, 0.2, 5.0),
        ("2n7000", 4.5, 0.075, 5.3),
        ("2n7002", 10.0, 0.2, 7.5),
        ("2n7002", 5.0, 0.05, 7.5),
        ("bs170", 10.0, 0.2, 5.0),
        ("bss138", 10.0, 0.2, 3.5),
        ("bss138", 4.5, 0.2, 6.0),
        ("ao3400a", 10.0, 5.0, 0.0265),
        ("ao3400a", 4.5, 5.0, 0.032),
        ("ao3400a", 2.5, 3.0, 0.048),
        ("si2302", 4.5, 2.8, 0.057),
        ("si2302", 2.5, 2.5, 0.075),
        ("irlml2502", 4.5, 4.2, 0.045),
        ("irlml2502", 2.5, 3.6, 0.08),
        ("dmg2302u", 4.5, 3.6, 0.09),
        ("dmg2302u", 2.5, 3.1, 0.12),
        ("irlz44n", 10.0, 10.0, 0.022),
        ("irlz44n", 5.0, 10.0, 0.025),
        ("irlz34n", 10.0, 10.0, 0.035),
        ("irlz34n", 5.0, 10.0, 0.046),
        ("fqp30n06l", 10.0, 10.0, 0.035),
        ("fqp30n06l", 5.0, 10.0, 0.045),
        ("stp55nf06l", 10.0, 10.0, 0.018),
        ("stp55nf06l", 5.0, 10.0, 0.02),
        ("irl540n", 10.0, 10.0, 0.044),
        ("irl540n", 5.0, 10.0, 0.053),
        ("irlb8721", 10.0, 10.0, 0.0087),
        ("irlb8721", 4.5, 10.0, 0.016),
        ("irfz44n", 10.0, 10.0, 0.0175),
        ("irf540n", 10.0, 10.0, 0.044),
        ("irf530n", 10.0, 9.0, 0.09),
        ("irf520n", 10.0, 5.7, 0.2),
        ("irf3205", 10.0, 10.0, 0.008),
        ("irf3710", 10.0, 10.0, 0.023),
        ("irf1404", 10.0, 10.0, 0.004),
        ("irf640n", 10.0, 10.0, 0.15),
        ("irf740", 10.0, 5.0, 0.55),
        ("irf840", 10.0, 4.0, 0.85),
        ("stp10nk60z", 10.0, 4.5, 0.75),
        ("bs250", -10.0, 0.2, 14.0),
        ("bss84", -5.0, 0.1, 10.0),
        ("zvp2106a", -10.0, 0.2, 5.0),
        ("ao3401a", -10.0, 4.0, 0.05),
        ("ao3401a", -4.5, 3.5, 0.06),
        ("ao3401a", -2.5, 2.5, 0.085),
        ("si2301", -4.5, 2.3, 0.112),
        ("si2301", -2.5, 2.0, 0.142),
        ("irlml6402", -4.5, 3.7, 0.065),
        ("irlml6402", -2.5, 3.1, 0.135),
        ("dmg2305ux", -4.5, 4.2, 0.052),
        ("dmg2305ux", -2.5, 3.4, 0.1),
        ("si2307", -10.0, 3.0, 0.088),
        ("si2307", -4.5, 2.5, 0.138),
        ("irf9540n", -10.0, 10.0, 0.117),
        ("irf9530n", -10.0, 8.0, 0.2),
        ("irf9z34n", -10.0, 10.0, 0.1),
        ("irf4905", -10.0, 10.0, 0.02),
        ("fqp27p06", -10.0, 10.0, 0.07),
        ("ndp6020p", -4.5, 10.0, 0.05),
        ("ndp6020p", -2.5, 10.0, 0.075),
        ("spp80p06p", -10.0, 10.0, 0.023),
    ] {
        let gate: f64 = gate;
        let rail = f64::copysign(10.0, gate);
        let load = 10.0 / amps;
        let ends = [0.5 * ohms, ohms].map(|on| rail * on / (load + on));
        case(
            c,
            "MOSFET on-resistance",
            id,
            None,
            &format!("V g 0 {gate}\nV vdd 0 {rail}\nR vdd x {load}\nU d=x g=g s=0"),
            &[V("x", 0.0, ends[0].min(ends[1]), ends[0].max(ends[1]))],
        );
    }
    // A JFET conducts with its gate at the source and pinches off with reverse gate bias.
    let njfet = "2n5457 2n5458 j202 2n5459 j309 j310 mpf102 j201 2n3819 bf245a bf245b bf245c";
    case(
        c,
        "N-channel JFET",
        njfet,
        Some(on),
        "V vdd 0 10\nR vdd x 100\nP g 0 -6 0 1m 1u 1u 5m 10m\nU d=x g=g s=0",
        &[I("d", off, 0.0, 1e-6), I("d", on, 0.2e-3, 40e-3)],
    );
    case(
        c,
        "P-channel JFET",
        "j174 j175 j176 j177",
        Some(on),
        "V vdd 0 10\nR x 0 100\nP g 0 16 10 1m 1u 1u 5m 10m\nU d=x g=g s=vdd",
        &[I("d", off, -1e-6, 0.0), I("d", on, -60e-3, -1.5e-3)],
    );
    // Zero-bias drain current, in mA, is inside the rated range.
    for (id, volts, lo, hi) in [
        ("j201", 15.0, 0.2, 1.0),
        ("j202", 15.0, 0.9, 4.5),
        ("j309", 10.0, 12.0, 30.0),
        ("j310", 10.0, 24.0, 60.0),
        ("2n5457", 15.0, 1.0, 5.0),
        ("2n5458", 15.0, 2.0, 9.0),
        ("2n5459", 15.0, 4.0, 16.0),
        ("2n3819", 15.0, 2.0, 20.0),
        ("mpf102", 15.0, 2.0, 20.0),
        ("bf245a", 15.0, 2.0, 6.5),
        ("bf245b", 15.0, 6.0, 15.0),
        ("bf245c", 15.0, 12.0, 25.0),
        ("j174", -15.0, 20.0, 135.0),
        ("j175", -15.0, 7.0, 60.0),
        ("j176", -15.0, 2.0, 25.0),
        ("j177", -15.0, 1.5, 20.0),
    ] {
        let volts: f64 = volts;
        let ends = [
            f64::copysign(lo * 1e-3, volts),
            f64::copysign(hi * 1e-3, volts),
        ];
        case(
            c,
            "JFET zero-bias current",
            id,
            None,
            &format!("V vdd 0 {volts}\nU d=vdd g=0 s=0"),
            &[I("d", 0.0, ends[0].min(ends[1]), ends[0].max(ends[1]))],
        );
    }
    // On-resistance of the switching JFETs at 0.1 V.
    for (id, ohms) in [
        ("j174", 85.0),
        ("j175", 125.0),
        ("j176", 250.0),
        ("j177", 300.0),
    ] {
        case(
            c,
            "JFET on-resistance",
            id,
            None,
            "V vdd 0 -0.1\nU d=vdd g=0 s=0",
            &[I("d", 0.0, -0.2 / ohms, -0.1 / ohms)],
        );
    }
    // An off JFET blocks both polarities between drain and source, and an on one conducts both:
    // it has no body diode. The gate is held beyond pinch-off from either end.
    case(
        c,
        "N-channel JFET with drain and source swapped",
        njfet,
        Some(on),
        "V vdd 0 -5\nR vdd x 1k\nP g 0 -12 -5 1m 1u 1u 5m 10m\nU d=x g=g s=0",
        &[I("d", off, -1e-6, 1e-6), I("d", on, -5e-3, -0.1e-3)],
    );
    case(
        c,
        "P-channel JFET with drain and source swapped",
        "j174 j175 j176 j177",
        Some(on),
        "V vdd 0 5\nR vdd x 1k\nP g 0 12 5 1m 1u 1u 5m 10m\nU d=x g=g s=0",
        &[I("d", off, -1e-6, 1e-6), I("d", on, 0.1e-3, 5e-3)],
    );
}

fn thyristors(c: &mut Vec<Case>) {
    // A short gate pulse must latch the part, and nothing may conduct before it.
    let (before, after) = (0.5 * MS, 2.0 * MS);
    let scr = "2n5060 2n5064 mcr100-6 tic106d c106d bt151-500r";
    case(
        c,
        "SCR latches",
        scr,
        Some(after),
        "V vcc 0 12\nR vcc x 100\nP p 0 0 5 1m 1u 1u 100u 10m\nR p g 330\nU a=x k=0 g=g",
        &[V("x", before, 11.9, 12.001), V("x", after, 0.3, 1.6)],
    );
    case(
        c,
        "SCR blocks reverse voltage",
        scr,
        Some(after),
        "V vcc 0 -12\nR vcc x 100\nP p 0 0 5 1m 1u 1u 100u 10m\nR p g 330\nU a=x k=0 g=g",
        &[
            V("x", 1.05 * MS, -12.001, -11.5),
            V("x", after, -12.001, -11.9),
        ],
    );
    // The largest gate current the data sheet allows for triggering is enough, a hundredth of it is
    // not, and the voltage at a high on-state current is below the data sheet's maximum.
    for (ids, gate, amps, volts) in [
        ("2n5060 2n5064", 200e-6, 1.2, 1.7),
        ("mcr100-6", 200e-6, 1.0, 1.7),
        ("c106d", 200e-6, 4.0, 2.2),
        ("tic106d", 200e-6, 5.0, 1.7),
        ("bt151-500r", 15e-3, 23.0, 1.75),
    ] {
        let load = 100.0 / amps;
        for (name, current, on) in [
            ("SCR gate trigger current", gate, (0.5, volts)),
            (
                "SCR ignores a small gate current",
                gate / 100.0,
                (99.0, 100.001),
            ),
        ] {
            case(
                c,
                name,
                ids,
                Some(after),
                &format!(
                    "V vcc 0 100\nR vcc x {load}\nP g 0 0 {current} 1m 1u 1u 100u 10m current\n\
                     U a=x k=0 g=g"
                ),
                &[V("x", before, 99.0, 100.001), V("x", after, on.0, on.1)],
            );
        }
    }
    for (ids, amps, volts) in [
        ("bt136-600", 5.0, 1.7),
        ("bt137-600", 10.0, 1.65),
        ("bt138-600", 15.0, 1.65),
        ("bt139-600", 20.0, 1.6),
        ("bta16-600b", 22.5, 1.55),
        ("mac97a6", 0.85, 1.9),
    ] {
        case(
            c,
            "TRIAC on-state voltage",
            ids,
            Some(after),
            &format!(
                "V vcc 0 100\nR vcc x {}\nP p 0 0 5 1m 1u 1u 200u 10m\nR p g 100\n\
                 U mt1=0 mt2=x g=g",
                100.0 / amps
            ),
            &[V("x", before, 99.0, 100.001), V("x", after, 0.5, volts)],
        );
    }
    let triac = "bt136-600 bt137-600 bt138-600 bt139-600 bta16-600b mac97a6";
    // Phase control at 50 Hz: fired a quarter of the way through every half cycle, a TRIAC carries
    // the rest of each half and an SCR the rest of the positive ones. Both let go at zero crossing.
    for (ids, unit, negative) in [
        (scr, "U a=x k=0 g=g", (-17.2, -15.2)),
        (triac, "U mt1=0 mt2=x g=g", (-2.0, -0.3)),
    ] {
        case(
            c,
            "mains phase control",
            ids,
            Some(60.0 * MS),
            &format!("S s 0 20 50\nR s x 100\nP g 0 0 20m 5m 1u 1u 100u 10m current\n{unit}"),
            &[
                V("x", 43.0 * MS, 15.2, 17.2),
                V("x", 47.0 * MS, 0.3, 2.0),
                V("x", 53.0 * MS, -17.2, -15.2),
                V("x", 57.0 * MS, negative.0, negative.1),
            ],
        );
    }
    for (name, supply, gate) in [
        ("TRIAC quadrant I", 20.0, 5.0),
        ("TRIAC quadrant II", 20.0, -5.0),
        ("TRIAC quadrant III", -20.0, -5.0),
        ("TRIAC quadrant IV", -20.0, 5.0),
    ] {
        let on = if supply > 0.0 {
            (0.3, 2.0)
        } else {
            (-2.0, -0.3)
        };
        case(
            c,
            name,
            triac,
            Some(after),
            &format!(
                "V vcc 0 {supply}\nR vcc x 100\nP p 0 0 {gate} 1m 1u 1u 200u 10m\nR p g 100\n\
                 U mt1=0 mt2=x g=g"
            ),
            &[
                V("x", before, supply - 0.1, supply + 0.1),
                V("x", after, on.0, on.1),
            ],
        );
    }
}

fn amplifiers(c: &mut Vec<Case>) {
    let opamps = "opamp-generic opamp-gp opamp-jfet lm358 lm258 lm2904 rc4558 njm4580 tl072 tl082 \
        lf353 ne5532 opa2134 opa2132 mcp6002 mcp602 lmv358 tlv2372 lm741 ua741 tl071 tl081 lf356 \
        lf411 ne5534 opa340 op07 ad8051 ad820 lm324 tl074 tl084 mcp6004 mcp6001 ad8605";
    // Inverting gain of ten, first inside its range and then against each rail.
    case(
        c,
        "inverting amplifier",
        opamps,
        Some(4.0 * MS),
        "V vp 0 5\nV vn 0 -5\nP a 0 0.1 1 1m 1u 1u 1m 10m\nP b 0 0 -2 3m 1u 1u 5m 10m\n\
         R a s 1k\nR b s 1k\nR s o 10k\nR o 0 10k\nU in+=0 in-=s v+=vp v-=vn out=o",
        &[
            V("o", 0.5 * MS, -1.02, -0.98),
            V("o", 1.9 * MS, -5.001, -3.0),
            V("o", 4.0 * MS, 3.0, 5.001),
        ],
    );
    // At a tenth of its gain-bandwidth product a gain of ten has fallen by 3 dB, to 70.7 mV.
    for (ids, hertz) in [
        ("op07", 60e3),
        (
            "lm358 lm258 lm2904 lm324 lm741 ua741 mcp6002 mcp6004 mcp6001 lmv358",
            100e3,
        ),
        ("ad820", 190e3),
        ("mcp602", 280e3),
        ("rc4558 tl071 tl072 tl074 tl081 tl082 tl084 tlv2372", 300e3),
        ("lf353 lf411", 400e3),
        ("lf356", 500e3),
        ("opa340", 550e3),
        ("opa2134 opa2132", 800e3),
        ("ne5532 ne5534 ad8605", 1e6),
        ("njm4580", 1.5e6),
        ("ad8051", 11e6),
    ] {
        let period = 1.0 / hertz;
        case(
            c,
            "bandwidth",
            ids,
            Some(8.0 * period),
            &format!(
                "V vp 0 2.5\nV vn 0 -2.5\nS a 0 10m {hertz}\nR s 0 1k\nR s o 9k\n\
                 U in+=a in-=s v+=vp v-=vn out=o"
            ),
            &[Peak("o", 5.0 * period, 0.062, 0.079)],
        );
    }
    // Supply current per amplifier or comparator, nothing connected to the output, between about
    // half the typical figure and the data sheet's maximum.
    for (ids, supply, lo, hi) in [
        ("lm358 lm258 lm2904 lm324", 5.0, 150e-6, 600e-6),
        ("rc4558", 30.0, 0.6e-3, 2.8e-3),
        ("njm4580", 30.0, 1.5e-3, 4.5e-3),
        ("ne5532 ne5534", 30.0, 2e-3, 8e-3),
        ("tl071 tl072 tl074 tl081 tl082 tl084", 30.0, 0.7e-3, 2.5e-3),
        ("lf353 lf411", 30.0, 0.9e-3, 3.4e-3),
        ("lf356", 30.0, 2.5e-3, 10e-3),
        ("opa2134 opa2132", 30.0, 2e-3, 5e-3),
        ("lm741 ua741", 30.0, 0.8e-3, 2.8e-3),
        ("op07", 30.0, 1.2e-3, 4e-3),
        ("ad820", 30.0, 300e-6, 900e-6),
        ("mcp6001 mcp6002 mcp6004", 5.0, 50e-6, 170e-6),
        ("mcp602", 5.0, 115e-6, 325e-6),
        ("lmv358", 5.0, 50e-6, 170e-6),
        ("tlv2372", 5.0, 275e-6, 800e-6),
        ("opa340", 5.0, 375e-6, 950e-6),
        ("ad8605", 5.0, 0.5e-3, 1.2e-3),
        ("ad8051", 5.0, 2.2e-3, 5e-3),
    ] {
        case(
            c,
            "supply current",
            ids,
            None,
            &format!(
                "V vcc 0 {supply}\nV ref 0 {}\nU in+=ref in-=o v+=vcc v-=0 out=o",
                supply / 2.0
            ),
            &[I("v+", 0.0, lo, hi)],
        );
    }
    for (ids, lo, hi) in [
        ("lm393 lm2903 lm339 lm2901", 100e-6, 600e-6),
        ("tlc3702", 4e-6, 20e-6),
        ("tlv3701", 0.28e-6, 0.8e-6),
        ("mcp6541", 0.3e-6, 1e-6),
    ] {
        case(
            c,
            "supply current",
            ids,
            None,
            "V vcc 0 5\nV ref 0 2.5\nV in 0 2.4\nU in+=in in-=ref v+=vcc v-=0 out=-",
            &[I("v+", 0.0, lo, hi)],
        );
    }
    // Output swing on a single 5 V supply, overdriven by 2 V in each direction.
    for (ids, low, high) in [
        (
            "mcp6002 mcp602 lmv358 tlv2372 opa340 ad8051 ad820 mcp6004 mcp6001 ad8605",
            (-0.001, 0.1),
            (4.9, 5.001),
        ),
        ("lm358 lm258 lm2904 lm324", (-0.001, 0.1), (3.3, 3.8)),
        (
            "rc4558 njm4580 tl072 tl082 lf353 ne5532 opa2134 opa2132 lm741 ua741 tl071 tl081 lf356 \
             lf411 ne5534 op07 tl074 tl084",
            (1.2, 1.8),
            (3.2, 3.8),
        ),
    ] {
        case(
            c,
            "output swing on one 5 V supply",
            ids,
            Some(2.0 * MS),
            "V vcc 0 5\nV ref 0 2.5\nP in 0 0.5 4.5 1m 1u 1u 5m 10m\nR o 0 100k\n\
             U in+=in in-=ref v+=vcc v-=0 out=o",
            &[
                V("o", 0.9 * MS, low.0, low.1),
                V("o", 2.0 * MS, high.0, high.1),
            ],
        );
    }
    // An output reaches 50 mV from a rail inside the amplifier's linear range. The inputs of an
    // inverting stage stay at 2.5 V, so this also suits parts whose inputs stop short of V+.
    let rail_to_rail = "mcp6002 mcp602 lmv358 tlv2372 opa340 ad8051 ad820 mcp6004 mcp6001 ad8605";
    // These sink little current near ground, so their load is to ground.
    let single_supply = "lm358 lm258 lm2904 lm324";
    for (ids, input, load) in [
        (rail_to_rail, 4.95, "ref"),
        (rail_to_rail, 0.05, "ref"),
        (single_supply, 4.95, "0"),
    ] {
        case(
            c,
            "output near a rail",
            ids,
            None,
            &format!(
                "V vcc 0 5\nV ref 0 2.5\nV in 0 {input}\nR in s 100k\nR s o 100k\nR o {load} 10k\n\
                 U in+=ref in-=s v+=vcc v-=0 out=o"
            ),
            &[V("o", 0.0, 4.995 - input, 5.005 - input)],
        );
    }
    // Inputs that include a rail follow a signal near it.
    let input_to_both = "mcp6002 mcp6004 mcp6001 tlv2372 opa340 ad8605";
    for (ids, input, load) in [
        (rail_to_rail, 0.05, "ref"),
        (single_supply, 0.05, "0"),
        (input_to_both, 4.95, "ref"),
    ] {
        case(
            c,
            "follower near a rail",
            ids,
            None,
            &format!(
                "V vcc 0 5\nV ref 0 2.5\nV in 0 {input}\nR o {load} 10k\n\
                 U in+=in in-=o v+=vcc v-=0 out=o"
            ),
            &[V("o", 0.0, input - 0.005, input + 0.005)],
        );
    }
    let pull_up = "V vcc 0 5\nV ref 0 2.5\nP in 0 1 4 1m 1u 1u 5m 10m\nR vcc o 10k";
    let (low, high) = (0.5 * MS, 2.0 * MS);
    let open = "lm393 lm2903 lm339 lm2901";
    case(
        c,
        "open-collector comparator",
        open,
        Some(high),
        &format!("{pull_up}\nU in+=in in-=ref v+=vcc v-=0 out=o"),
        &[V("o", low, 0.0, 0.4), V("o", high, 4.9, 5.001)],
    );
    case(
        c,
        "unpowered comparator does not sink",
        "lm393 lm2903 lm339 lm2901",
        Some(high),
        &format!("{pull_up}\nU in+=in in-=ref v+=0 v-=0 out=o"),
        &[V("o", low, 4.9, 5.001)],
    );
    let push_pull = "tlc3702 tlv3701 mcp6541";
    case(
        c,
        "push-pull comparator",
        push_pull,
        Some(high),
        "V vcc 0 5\nV ref 0 2.5\nP in 0 1 4 1m 1u 1u 5m 10m\nR o 0 100k\n\
         U in+=in in-=ref v+=vcc v-=0 out=o",
        &[V("o", low, -0.001, 0.1), V("o", high, 4.9, 5.001)],
    );
    let strobed = "lm311 lt1011";
    case(
        c,
        "comparator with strobe open",
        strobed,
        Some(high),
        &format!("{pull_up}\nU in+=in in-=ref v+=vcc v-=0 out=o emit=0 bal=- strobe=-"),
        &[V("o", low, 0.0, 0.4), V("o", high, 4.9, 5.001)],
    );
    // A few millivolts of overdrive switch a comparator fully, with a load of a few milliamps.
    for millivolts in [5.0, 10.0] {
        for pull_up in ["1.5k", "5.1k"] {
            let deck = |output: &str| {
                format!(
                    "V vcc 0 5\nV ref 0 2.5\nP in 0 {} {} 1m 1u 1u 5m 10m\n{output}",
                    2.5 - millivolts * MS,
                    2.5 + millivolts * MS
                )
            };
            for (ids, extra) in [(open, ""), (strobed, " emit=0 bal=- strobe=-")] {
                case(
                    c,
                    "small overdrive",
                    ids,
                    Some(high),
                    &deck(&format!(
                        "R vcc o {pull_up}\nU in+=in in-=ref v+=vcc v-=0 out=o{extra}"
                    )),
                    &[V("o", low, 0.0, 0.4), V("o", high, 4.9, 5.001)],
                );
            }
            case(
                c,
                "small overdrive",
                push_pull,
                Some(high),
                &deck(&format!(
                    "R ref o {pull_up}\nU in+=in in-=ref v+=vcc v-=0 out=o"
                )),
                &[V("o", low, 0.0, 0.2), V("o", high, 4.8, 5.001)],
            );
        }
    }
    case(
        c,
        "strobe turns the output off",
        strobed,
        Some(high),
        &format!("{pull_up}\nR st 0 1k\nU in+=in in-=ref v+=vcc v-=0 out=o emit=0 bal=- strobe=st"),
        &[V("o", low, 4.9, 5.001)],
    );
}

fn regulators(c: &mut Vec<Case>) {
    // id, output, input, ground pin's own current limit, smallest input that regulates,
    // short-circuit current range
    let table: &[(&str, f64, f64, f64, f64, f64)] = &[
        ("lm7805", 5.0, 9.0, 2.6, 1.0, 2.6),
        ("lm7806", 6.0, 10.0, 2.6, 1.0, 2.6),
        ("lm7808", 8.0, 12.0, 2.6, 1.0, 2.6),
        ("lm7809", 9.0, 13.0, 2.6, 1.0, 2.6),
        ("lm7812", 12.0, 16.0, 2.6, 1.0, 2.6),
        ("lm7815", 15.0, 19.0, 2.6, 1.0, 2.6),
        ("lm7818", 18.0, 22.0, 2.6, 1.0, 2.6),
        ("lm7824", 24.0, 28.0, 2.6, 1.0, 2.6),
        ("78l05", 5.0, 9.0, 2.4, 0.1, 0.3),
        ("78l09", 9.0, 13.0, 2.4, 0.1, 0.3),
        ("78l12", 12.0, 16.0, 2.4, 0.1, 0.3),
        ("ams1117-1.8", 1.8, 5.0, 1.6, 0.8, 2.0),
        ("ams1117-2.5", 2.5, 5.0, 1.6, 0.8, 2.0),
        ("ams1117-3.3 ld1117v33", 3.3, 6.0, 1.6, 0.8, 2.0),
        ("ams1117-5.0", 5.0, 8.0, 1.6, 0.8, 2.0),
        ("lm2940-5.0", 5.0, 9.0, 1.1, 1.0, 2.4),
        ("lp2950-3.3", 3.3, 6.0, 0.7, 0.1, 0.3),
        ("mcp1700-33", 3.3, 6.0, 0.8, 0.25, 0.6),
        ("mcp1700-50", 5.0, 6.0, 0.8, 0.25, 0.6),
    ];
    for &(ids, vout, vin, dropout, short_lo, short_hi) in table {
        // 50 mA load, all of it drawn from the input supply.
        let load = vout / 0.05;
        case(
            c,
            "regulates and draws its load current",
            ids,
            None,
            &format!("V in 0 {vin}\nR o 0 {load}\nU in=in gnd=0 out=o"),
            &[
                V("o", 0.0, vout * 0.98, vout * 1.02),
                I("in", 0.0, 0.0499, 0.0655),
                I("out", 0.0, -0.0511, -0.0489),
            ],
        );
        case(
            c,
            "regulates without a load",
            ids,
            None,
            &format!("V in 0 {vin}\nU in=in gnd=0 out=o"),
            &[V("o", 0.0, vout * 0.99, vout * 1.01)],
        );
        case(
            c,
            "regulates just above its dropout",
            ids,
            None,
            &format!(
                "V in 0 {}\nR o 0 {load}\nU in=in gnd=0 out=o",
                vout + dropout
            ),
            &[V("o", 0.0, vout * 0.97, vout * 1.02)],
        );
        case(
            c,
            "follows a low input",
            ids,
            None,
            &format!("V in 0 {vout}\nR o 0 {load}\nU in=in gnd=0 out=o"),
            &[V("o", 0.0, 0.0, vout - 0.1)],
        );
        case(
            c,
            "limits short-circuit current",
            ids,
            None,
            &format!("V in 0 {vin}\nR o 0 0.01\nU in=in gnd=0 out=o"),
            &[I("out", 0.0, -short_hi, -short_lo)],
        );
        case(
            c,
            "does not sink current",
            ids,
            None,
            &format!(
                "V in 0 {vin}\nV up 0 {}\nR up o 100\nU in=in gnd=0 out=o",
                vout + 1.0
            ),
            &[V("o", 0.0, vout + 0.9, vout + 1.001)],
        );
    }
    for (id, vout, vin, short_lo, short_hi) in [
        ("lm7905", 5.0, 9.0, 1.0, 2.6),
        ("lm7912", 12.0, 16.0, 1.0, 2.6),
        ("lm7915", 15.0, 19.0, 1.0, 2.6),
        ("79l05", 5.0, 9.0, 0.1, 0.3),
    ] {
        let load = vout / 0.05;
        case(
            c,
            "negative regulator",
            id,
            None,
            &format!("V in 0 -{vin}\nR o 0 {load}\nU in=in gnd=0 out=o"),
            &[
                V("o", 0.0, -vout * 1.02, -vout * 0.98),
                I("in", 0.0, -0.0655, -0.0499),
                I("out", 0.0, 0.0489, 0.0511),
            ],
        );
        case(
            c,
            "negative regulator short circuit",
            id,
            None,
            &format!("V in 0 -{vin}\nR o 0 0.01\nU in=in gnd=0 out=o"),
            &[I("out", 0.0, short_lo, short_hi)],
        );
    }
    // Quiescent current with nothing on the output, up to the data sheet's maximum.
    for (ids, input, lo, hi) in [
        (
            "lm7805 lm7806 lm7808 lm7809 lm7812 lm7815 lm7818 lm7824",
            30.0,
            2e-3,
            8.5e-3,
        ),
        ("78l05 78l09 78l12", 17.0, 1e-3, 6.5e-3),
        (
            "ams1117-1.8 ams1117-2.5 ams1117-3.3 ams1117-5.0",
            8.0,
            2e-3,
            11e-3,
        ),
        ("ld1117v33", 8.0, 2e-3, 10e-3),
        ("lm2940-5.0", 9.0, 5e-3, 15e-3),
        ("lp2950-3.3", 6.0, 35e-6, 120e-6),
        ("mcp1700-33 mcp1700-50", 6.0, 0.8e-6, 4e-6),
    ] {
        case(
            c,
            "quiescent current",
            ids,
            None,
            &format!("V in 0 {input}\nU in=in gnd=0 out=-"),
            &[I("in", 0.0, lo, hi)],
        );
    }
    for (enable, lo, hi) in [("in", 27e-6, 80e-6), ("0", 0.0, 1e-6)] {
        case(
            c,
            "quiescent current",
            "ap2112k-3.3",
            None,
            &format!("V in 0 5\nU in=in gnd=0 en={enable} out=-"),
            &[I("in", 0.0, lo, hi)],
        );
    }
    // 1.25 V x (1 + 720 / 240) = 5 V, plus the adjust pin current in 720 Ohm.
    case(
        c,
        "adjustable regulator",
        "lm317 ams1117-adj",
        None,
        "V in 0 9\nR o adj 240\nR adj 0 720\nR o 0 100\nU in=in adj=adj out=o",
        &[V("o", 0.0, 4.95, 5.12), I("in", 0.0, 0.054, 0.058)],
    );
    case(
        c,
        "negative adjustable regulator",
        "lm337",
        None,
        "V in 0 -9\nR o adj 240\nR adj 0 720\nR o 0 100\nU in=in adj=adj out=o",
        &[V("o", 0.0, -5.12, -4.95), I("in", 0.0, -0.058, -0.054)],
    );
    // The same shutdown with the part's ground 3 V above the simulator's reference node.
    case(
        c,
        "enable pin on a raised ground",
        "ap2112k-3.3",
        Some(3.0 * MS),
        "V g 0 3\nV in g 5\nR o g 66\nP en g 0.4 1.5 1m 1u 1u 5m 10m\nU in=in gnd=g en=en out=o",
        &[
            V("o", 0.5 * MS, 2.999, 3.05),
            V("o", 3.0 * MS, 6.23, 6.37),
            I("in", 3.0 * MS, 0.0499, 0.052),
        ],
    );
    let enable = "V in 0 5\nR o 0 66\nP en 0 0.4 1.5 1m 1u 1u 5m 10m\nU in=in gnd=0 en=en out=o";
    case(
        c,
        "enable pin",
        "ap2112k-3.3",
        Some(3.0 * MS),
        enable,
        &[
            V("o", 0.5 * MS, -0.001, 0.05),
            I("in", 0.5 * MS, 0.0, 0.2e-3),
            V("o", 3.0 * MS, 3.23, 3.37),
            I("in", 3.0 * MS, 0.0499, 0.052),
        ],
    );
    case(
        c,
        "shunt reference",
        "tl431",
        None,
        "V in 0 12\nR in k 1k\nR k ref 10k\nR ref 0 10k\nU ref=ref a=0 k=k",
        &[V("k", 0.0, 4.9, 5.1), V("ref", 0.0, 2.45, 2.55)],
    );
    case(
        c,
        "shunt reference below its threshold",
        "tl431",
        None,
        "V in 0 4\nR in k 1k\nR k ref 10k\nR ref 0 10k\nU ref=ref a=0 k=k",
        &[V("k", 0.0, 3.6, 3.9)],
    );
}

/// Supplies, in volts, at which parts that need more than 5 V do their job.
const OPERATING_SUPPLY: &str = "lm7805=9 lm7806=10 lm7808=12 lm7809=13 lm7812=16 lm7815=19 \
    lm7818=22 lm7824=28 78l05=9 78l09=13 78l12=16 ams1117-1.8=5 ams1117-2.5=5 ams1117-3.3=6 \
    ld1117v33=6 ams1117-5.0=8 lm2940-5.0=9 lp2950-3.3=6 mcp1700-33=6 mcp1700-50=6 lm317=9 \
    ams1117-adj=9 lm7905=9 lm7912=16 lm7915=19 79l05=9 lm337=9 lm358=24 lm258=24 lm2904=24 \
    lm324=24 rc4558=24 njm4580=24 tl072=24 tl082=24 lf353=24 ne5532=24 opa2134=24 opa2132=24 \
    lm741=24 ua741=24 tl071=24 tl081=24 lf356=24 lf411=24 ne5534=24 op07=24 ad820=24 tl074=24 \
    tl084=24 lm393=24 lm2903=24 lm339=24 lm2901=24 lm311=24 lt1011=24 ne555=12 lm555=12 sa555=12 \
    se555=12 ne556=12 tlc555=12 lmc555=12 icm7555=12 l293d=24 l9110s=9 tc4427=12 tc4420=12 \
    mcp1407=12";

/// While its supply comes up, a part's output stays between its supply pins, and it draws current
/// from the supply rather than feeding it.
fn low_supply(c: &mut Vec<Case>) {
    let opamps = "lm358 lm258 lm2904 rc4558 njm4580 tl072 tl082 lf353 ne5532 opa2134 opa2132 \
        mcp6002 mcp602 lmv358 tlv2372 lm741 ua741 tl071 tl081 lf356 lf411 ne5534 opa340 op07 \
        ad8051 ad820 lm324 tl074 tl084 mcp6004 mcp6001 ad8605";
    let comparators = "lm393 lm2903 lm339 lm2901 tlc3702 tlv3701 mcp6541";
    let positive = "lm7805 lm7806 lm7808 lm7809 lm7812 lm7815 lm7818 lm7824 78l05 78l09 78l12 \
        ams1117-1.8 ams1117-2.5 ams1117-3.3 ld1117v33 ams1117-5.0 lm2940-5.0 lp2950-3.3 \
        mcp1700-33 mcp1700-50";
    let timers = "ne555 lm555 sa555 se555 tlc555 lmc555 icm7555 ne556";
    for (ids, supply, unit) in [
        (opamps, "v+", "R o 0 10k\nU in+=0 in-=o v+=s v-=0 out=o"),
        (opamps, "v+", "R o 0 10k\nU in+=s in-=o v+=s v-=0 out=o"),
        (opamps, "v+", "R o 0 10k\nU in+=s in-=0 v+=s v-=0 out=o"),
        (opamps, "v+", "R o 0 10k\nU in+=0 in-=s v+=s v-=0 out=o"),
        // A signal that is there before the supply is.
        (
            opamps,
            "v+",
            "V in 0 1\nR o 0 10k\nU in+=in in-=0 v+=s v-=0 out=o",
        ),
        (
            comparators,
            "v+",
            "R s o 10k\nU in+=0 in-=s v+=s v-=0 out=o",
        ),
        (
            comparators,
            "v+",
            "R s o 10k\nU in+=s in-=0 v+=s v-=0 out=o",
        ),
        (
            "lm311 lt1011",
            "v+",
            "R s o 10k\nU in+=0 in-=s v+=s v-=0 out=o emit=0 bal=- strobe=-",
        ),
        (positive, "in", "R o 0 1k\nU in=s gnd=0 out=o"),
        ("ap2112k-3.3", "in", "R o 0 1k\nU in=s gnd=0 en=s out=o"),
        (
            "lm317 ams1117-adj",
            "in",
            "R o a 240\nR a 0 720\nR o 0 1k\nU in=s adj=a out=o",
        ),
        (
            timers,
            "vcc",
            "R o 0 10k\nR ct 0 1e9\nR s d 1k\n\
             U gnd=0 trig=0 out=o rst=s ctrl=ct thr=0 dis=d vcc=s",
        ),
        (
            "lm35 tmp36 mcp9700",
            "vcc",
            "R o 0 100k\nU vcc=s out=o gnd=0",
        ),
        (
            "acs712-05b acs712-20a",
            "vcc",
            "R o 0 100k\nR f 0 1e9\nU ip+=0 ip-=0 gnd=0 filter=f viout=o vcc=s",
        ),
        // Its primary conductor carries current whether or not it has a supply.
        (
            "acs712-05b acs712-20a",
            "vcc",
            "I 0 p 5\nR p 0 1\nR o 0 100k\nU ip+=p ip-=0 gnd=0 filter=- viout=o vcc=s",
        ),
        (
            "acs712-05b acs712-20a",
            "vcc",
            "I p 0 5\nR p 0 1\nR o 0 100k\nU ip+=p ip-=0 gnd=0 filter=- viout=o vcc=s",
        ),
        // The motor supply on its own, with the logic supply there first or never.
        (
            "l293d",
            "vcc2",
            "V l 0 5\nR o 0 1k\nU en1,2=l 1a=l 1y=o gnd=0 2y=- 2a=0 vcc2=s en3,4=0 3a=0 3y=- 4y=- 4a=0 vcc1=l",
        ),
        (
            "l293d",
            "vcc2",
            "R o 0 1k\nU en1,2=0 1a=0 1y=o gnd=0 2y=- 2a=0 vcc2=s en3,4=0 3a=0 3y=- 4y=- 4a=0 vcc1=0",
        ),
        (
            "l9110s",
            "vcc",
            "R o 0 1k\nR q 0 1k\nU oa=o vcc=s ob=q gnd=0 ia=s ib=0",
        ),
        (
            "tc4427",
            "vdd",
            "R o 0 1k\nR q 0 1k\nU in_a=s in_b=0 out_a=o out_b=q vdd=s gnd=0",
        ),
        (
            "tc4420 mcp1407",
            "vdd",
            "R o 0 1k\nU in=s out=o vdd=s gnd=0 nc=-",
        ),
    ] {
        for volts in [0.0, 0.5, 1.0, 2.0, 3.0] {
            case(
                c,
                "low supply",
                ids,
                None,
                &format!("V s 0 {volts}\n{unit}"),
                &[
                    V("o", 0.0, -0.02, volts + 0.02),
                    I(supply, 0.0, -1e-5, 20e-3),
                ],
            );
        }
        // Regulators and the parts for higher supplies also cycle up to a normal supply.
        for (id, volts) in pairs(OPERATING_SUPPLY) {
            if ids.split_whitespace().any(|part| part == id) {
                supply_cycle(c, id, volts, supply, unit);
            }
        }
        supply_cycle(c, ids, 5.0, supply, unit);
    }
    // The logic supply of a half-bridge driver comes and goes while its motor supply stays.
    for input in ["0", "l"] {
        case(
            c,
            "logic supply cycle",
            "l293d",
            Some(5.5 * MS),
            &format!(
                "V s 0 24\nP r 0 0 5 100u 2m 2m 1m 1\nR r l 10\nR o 0 1k\n\
                 U en1,2=l 1a={input} 1y=o gnd=0 2y=- 2a=0 vcc2=s en3,4=0 3a=0 3y=- 4y=- 4a=0 vcc1=l"
            ),
            &[
                V("l", 2.9 * MS, 4.0, 5.001),
                InsideSupply("o", 0.005),
                NeverFeeds("vcc2", 1e-4),
            ],
        );
    }
    for (ids, unit) in [
        ("lm7905 lm7912 lm7915 79l05", "R o 0 1k\nU in=s gnd=0 out=o"),
        (
            "lm337",
            "R o a 240\nR a 0 720\nR o 0 1k\nU in=s adj=a out=o",
        ),
    ] {
        for volts in [0.0, 0.5, 1.0, 2.0, 3.0] {
            case(
                c,
                "low negative supply",
                ids,
                None,
                &format!("V s 0 -{volts}\n{unit}"),
                &[V("o", 0.0, -volts - 0.02, 0.02), I("in", 0.0, -20e-3, 1e-5)],
            );
        }
        for (id, volts) in pairs(OPERATING_SUPPLY) {
            if ids.split_whitespace().any(|part| part == id) {
                supply_cycle(c, id, -volts, "in", unit);
            }
        }
    }
}

/// The supply behind 10 Ohm rises over 2 ms, holds for 1 ms and falls again. At every sample the
/// output is within 5 mV of being inside whatever supply the part has just then.
fn supply_cycle(c: &mut Vec<Case>, ids: &str, volts: f64, supply: &'static str, unit: &str) {
    let ends = [0.9 * volts, 1.001 * volts];
    let (low, high) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
    case(
        c,
        "supply cycle",
        ids,
        Some(5.5 * MS),
        &format!("P r 0 0 {volts} 100u 2m 2m 1m 1\nR r s 10\n{unit}"),
        &[
            V("s", 0.05 * MS, -0.02, 0.02),
            V("s", 2.9 * MS, low, high),
            V("s", 5.5 * MS, -0.02, 0.02),
            InsideSupply("o", 0.005),
            NeverFeeds(supply, 1e-4),
        ],
    );
}

fn timers(c: &mut Vec<Case>) {
    let all = "ne555 lm555 sa555 se555 tlc555 lmc555 icm7555 ne556";
    // A bipolar 555 pulls its output up through a Darlington, about 1.2 V below the supply.
    let families = [
        ("ne555 lm555 sa555 se555 ne556", 3.3),
        ("tlc555 lmc555 icm7555", 4.5),
    ];
    // f = 1.44 / ((1k + 2 x 10k) x 10n) = 6.9 kHz: 34 periods in 5 ms after the first charge.
    case(
        c,
        "astable",
        all,
        Some(5.0 * MS),
        "V vcc 0 5\nR vcc d 1k\nR d t 10k\nC t 0 10n\nC ct 0 10n\nR o 0 10k\n\
         U gnd=0 trig=t out=o rst=vcc ctrl=ct thr=t dis=d vcc=vcc",
        &[
            Rises("o", 2.5, 0.0, 31, 36),
            Peak("o", 0.0, 3.5, 5.05),
            Peak("t", MS, 3.25, 3.5),
            V("ct", 5.0 * MS, 3.2, 3.45),
        ],
    );
    // The period stays right over the range of timing parts, with no extra edges on slow ramps.
    // Each run covers 12 periods of 0.693 (Ra + 2 Rb) C, the first a little longer.
    for (ra, rb, cap) in [
        (1e3, 10e3, 1e-9),
        (1e3, 470.0, 100e-9),
        (10e3, 100e3, 100e-9),
        (100e3, 100e3, 1e-6),
        (1e3, 1e6, 10e-6),
        (1e6, 1e6, 1e-6),
    ] {
        case(
            c,
            "astable timing range",
            all,
            Some(12.0 * 0.693 * (ra + 2.0 * rb) * cap),
            &format!(
                "V vcc 0 5\nR vcc d {ra}\nR d t {rb}\nC t 0 {cap}\nC ct 0 10n\nR o 0 10k\n\
                 U gnd=0 trig=t out=o rst=vcc ctrl=ct thr=t dis=d vcc=vcc"
            ),
            &[Rises("o", 2.5, 0.0, 11, 13)],
        );
    }
    // The CMOS parts still oscillate, at 1.2 MHz or more, in the data sheet's test circuit for
    // their maximum frequency.
    case(
        c,
        "maximum astable frequency",
        "tlc555 lmc555 icm7555",
        Some(10.0 * US),
        "V vcc 0 5\nR vcc d 470\nR d t 200\nC t 0 200p\nC ct 0 10n\nR o 0 10k\n\
         U gnd=0 trig=t out=o rst=vcc ctrl=ct thr=t dis=d vcc=vcc",
        &[Rises("o", 2.5, 1e-6, 11, 27)],
    );
    // THR ends the pulse although TRIG waits only a little above its own threshold of 1.667 V.
    for bias in [1.7, 1.75, 1.9] {
        for (ids, high) in families {
            case(
                c,
                "monostable with a low trigger bias",
                ids,
                Some(4.0 * MS),
                &format!(
                    "V vcc 0 5\nR vcc t 10k\nC t 0 100n\nC ct 0 10n\nR o 0 10k\n\
                     P tr 0 {bias} 0 1m 1u 1u 50u 10m\n\
                     U gnd=0 trig=tr out=o rst=vcc ctrl=ct thr=t dis=t vcc=vcc"
                ),
                &[
                    V("o", 0.9 * MS, -0.001, 0.2),
                    V("o", 2.0 * MS, high, 5.001),
                    V("o", 2.25 * MS, -0.001, 0.2),
                    V("o", 4.0 * MS, -0.001, 0.2),
                ],
            );
        }
    }
    // The LMC555 is rated down to 1.5 V. 0.693 x 210k x 100n = 14.6 ms a cycle.
    case(
        c,
        "astable at the lowest supply",
        "lmc555",
        Some(175.0 * MS),
        "V vcc 0 1.5\nR vcc d 10k\nR d t 100k\nC t 0 100n\nC ct 0 10n\nR o 0 10k\n\
         U gnd=0 trig=t out=o rst=vcc ctrl=ct thr=t dis=d vcc=vcc",
        &[Rises("o", 0.75, 1.0 * MS, 11, 13)],
    );
    // CTRL driven to 2.5 V through 10 kOhm: the CMOS parts' divider is far weaker. The supply
    // current is with the output low and nothing connected to it.
    for (ids, control, amps) in [
        ("ne555 lm555 sa555 se555 ne556", 3.125, (2e-3, 6e-3)),
        ("tlc555 lmc555 icm7555", 2.609, (30e-6, 200e-6)),
    ] {
        case(
            c,
            "control voltage",
            ids,
            None,
            "V vcc 0 5\nV in 0 2.5\nR in ct 10k\n\
             U gnd=0 trig=vcc out=- rst=vcc ctrl=ct thr=0 dis=- vcc=vcc",
            &[V("ct", 0.0, control * 0.98, control * 1.02)],
        );
        case(
            c,
            "timer supply current",
            ids,
            None,
            "V vcc 0 5\nU gnd=0 trig=vcc out=- rst=vcc ctrl=- thr=0 dis=- vcc=vcc",
            &[I("vcc", 0.0, amps.0, amps.1)],
        );
    }
    // 1.1 x 10k x 100n = 1.1 ms after a trigger at 1 ms.
    for (ids, high) in families {
        case(
            c,
            "monostable",
            ids,
            Some(4.0 * MS),
            "V vcc 0 5\nR vcc t 10k\nC t 0 100n\nC ct 0 10n\nR o 0 10k\nP tr 0 5 0 1m 1u 1u 50u 10m\n\
             U gnd=0 trig=tr out=o rst=vcc ctrl=ct thr=t dis=t vcc=vcc",
            &[
                V("o", 0.9 * MS, -0.001, 0.2),
                V("o", 1.5 * MS, high, 5.001),
                V("o", 2.0 * MS, high, 5.001),
                V("o", 2.25 * MS, -0.001, 0.2),
                V("o", 4.0 * MS, -0.001, 0.2),
            ],
        );
    }
    // Reset overrides a trigger that is still low, in both directions.
    for (ids, high) in families {
        case(
            c,
            "reset overrides trigger",
            ids,
            Some(3.0 * MS),
            "V vcc 0 5\nP r 0 5 0 1m 1u 1u 1m 10m\nC ct 0 10n\nR vcc d 1k\nR o 0 10k\n\
             U gnd=0 trig=0 out=o rst=r ctrl=ct thr=0 dis=d vcc=vcc",
            &[
                V("o", 0.5 * MS, high, 5.001),
                V("o", 1.5 * MS, -0.001, 0.2),
                V("d", 1.5 * MS, 0.0, 0.3),
                V("o", 3.0 * MS, high, 5.001),
                V("d", 3.0 * MS, 4.9, 5.001),
            ],
        );
    }
    // Output levels against the data sheets' limits: sinking from and sourcing into a resistor that
    // takes the rated current at the limit. TRIG
    // and THR low hold the output high, and both high hold it low.
    for (ids, supply, sink, low, source, high) in [
        (
            "ne555 lm555 sa555 se555 ne556",
            15.0,
            10e-3,
            0.25,
            0.1,
            12.75,
        ),
        ("ne555 lm555 sa555 se555 ne556", 15.0, 0.1, 2.5, 0.2, 12.0),
        ("ne555 lm555 sa555 se555 ne556", 5.0, 5e-3, 0.35, 0.1, 2.75),
        ("tlc555 lmc555", 12.0, 50e-3, 2.0, 10e-3, 10.5),
        ("tlc555 lmc555 icm7555", 5.0, 3.2e-3, 0.4, 1e-3, 4.1),
    ] {
        let unit = "ctrl=ct rst=vcc dis=- vcc=vcc";
        case(
            c,
            "output low while sinking",
            ids,
            Some(MS),
            &format!(
                "V vcc 0 {supply}\nC ct 0 10n\nR vcc o {}\nU gnd=0 trig=vcc out=o thr=vcc {unit}",
                (supply - low) / sink
            ),
            &[V("o", MS, 0.0, low)],
        );
        case(
            c,
            "output high while sourcing",
            ids,
            Some(MS),
            &format!(
                "V vcc 0 {supply}\nC ct 0 10n\nR o 0 {}\nU gnd=0 trig=0 out=o thr=0 {unit}",
                high / source
            ),
            &[V("o", MS, high, supply)],
        );
    }
    // Astables with ordinary loads: a resistor to the supply, and a speaker or its like behind a
    // coupling capacitor. Each runs 12 periods.
    for (ids, rb, cap, load) in [
        ("ne555 lm555 sa555 se555 ne556", 10e3, 10e-9, "R vcc o 82"),
        ("tlc555 lmc555 icm7555", 10e3, 10e-9, "R vcc o 1k"),
        (
            "ne555 lm555 sa555 se555 ne556",
            100e3,
            1e-6,
            "C o k 10u\nR k 0 50",
        ),
        ("tlc555 lmc555 icm7555", 100e3, 1e-6, "C o k 10u\nR k 0 500"),
    ] {
        case(
            c,
            "astable with a load",
            ids,
            Some(12.0 * 0.693 * (1e3 + 2.0 * rb) * cap),
            &format!(
                "V vcc 0 12\nR vcc d 1k\nR d t {rb}\nC t 0 {cap}\nC ct 0 10n\n{load}\n\
                 U gnd=0 trig=t out=o rst=vcc ctrl=ct thr=t dis=d vcc=vcc"
            ),
            // Each low phase gets below 2.5 V, and OUT goes no further than a diode past the supply.
            &[Rises("o", 2.5, 0.0, 11, 13), Peak("o", 0.0, 9.0, 12.8)],
        );
    }
    // The timing resistor can also be fed from OUT, for a square wave. With so light a load OUT
    // stays inside the supply.
    for supply in [5.0, 12.0] {
        case(
            c,
            "square wave from OUT",
            all,
            Some(1.2 * MS),
            &format!(
                "V vcc 0 {supply}\nR o t 10k\nC t 0 10n\nC ct 0 10n\n\
                 U gnd=0 trig=t out=o rst=vcc ctrl=ct thr=t dis=- vcc=vcc"
            ),
            &[
                Rises("o", 0.5 * supply, 0.0, 6, 9),
                Peak("o", 0.0, 0.7 * supply, supply + 0.05),
            ],
        );
    }
}

/// Input levels a family must accept, and the output levels it must reach.
struct Levels {
    low: f64,
    high: f64,
    out_low: f64,
    out_high: f64,
    rail: f64,
}

/// Datasheet worst-case input levels on each model's fixed rail.
fn levels(id: &str) -> Levels {
    let (low, high, out_low, out_high, rail) = if id.starts_with("74hct") {
        (0.8, 2.0, 0.2, 4.7, 5.0)
    } else if id.starts_with("74hc") {
        (1.5, 3.5, 0.2, 4.7, 5.0)
    } else if id.starts_with("74ls") {
        (0.8, 2.0, 0.5, 2.7, 3.5)
    } else if id.starts_with("cd4") {
        (1.5, 3.5, 0.3, 4.6, 5.0)
    } else {
        (0.8, 2.0, 0.2, 3.0, 3.3)
    };
    Levels {
        low,
        high,
        out_low,
        out_high,
        rail,
    }
}

impl Levels {
    fn check(&self, net: &'static str, t: f64, high: bool) -> Check {
        if high {
            V(net, t, self.out_high, self.rail + 0.001)
        } else {
            V(net, t, -0.001, self.out_low)
        }
    }

    /// A square wave between the family's worst-case input levels, low at first.
    fn pulse(&self, net: &str, delay_us: f64, width_us: f64) -> String {
        format!(
            "P {net} 0 {} {} {delay_us}u 100n 100n {width_us}u 1\n",
            self.low, self.high
        )
    }
}

fn logic(c: &mut Vec<Case>) {
    type Function = fn(bool, bool) -> bool;
    let two_input: [(&str, Function); 6] = [
        ("74hc08 74hct08 74ls08 cd4081 sn74lvc1g08", |a, b| a && b),
        ("74hc00 74hct00 74ls00 cd4011 sn74lvc1g00", |a, b| !(a && b)),
        ("74hc32 74hct32 74ls32 cd4071 sn74lvc1g32", |a, b| a || b),
        ("74hc02 74hct02 74ls02 cd4001", |a, b| !(a || b)),
        ("74hc86 74hct86 74ls86 cd4070 sn74lvc1g86", |a, b| a != b),
        ("cd4077 74hc266", |a, b| a == b),
    ];
    // (a, b) runs through 00, 10, 11, 01, sampled in the middle of each 10 us phase.
    for (ids, function) in two_input {
        for id in ids.split_whitespace() {
            let l = levels(id);
            let mut deck = l.pulse("a", 10.0, 20.0) + &l.pulse("b", 20.0, 20.0);
            // The 74HC266 has open-drain outputs, so it needs the pull-up that others do not.
            deck += if id == "74hc266" {
                "V vcc 0 5\nR vcc o 2.2k\n"
            } else {
                "R o 0 100k\n"
            };
            deck += "U a=a b=b y=o";
            let phases = [(false, false), (true, false), (true, true), (false, true)];
            let checks: Vec<_> = phases
                .into_iter()
                .zip([5.0, 15.0, 25.0, 35.0])
                .map(|((a, b), t)| l.check("o", t * US, function(a, b)))
                .collect();
            case(c, "truth table", id, Some(36.0 * US), &deck, &checks);
        }
    }
    for (ids, inverts) in [
        ("74hc04 74hct04 74ls04 cd4069 sn74lvc1g04", true),
        ("74hc34", false),
    ] {
        for id in ids.split_whitespace() {
            let l = levels(id);
            let deck = l.pulse("a", 10.0, 20.0) + "R o 0 100k\nU a=a y=o";
            case(
                c,
                "one-input gate",
                id,
                Some(20.0 * US),
                &deck,
                &[
                    l.check("o", 5.0 * US, inverts),
                    l.check("o", 20.0 * US, !inverts),
                ],
            );
        }
    }
    // Schmitt inputs: the same mid-level voltage reads low while rising and high while falling.
    for (ids, inverts, inputs) in [
        ("74hc14 cd40106 74hct14 74ls14", true, "a=a"),
        ("cd4093", true, "a=a b=vh"),
        ("sn74lvc1g17", false, "a=a"),
    ] {
        for id in ids.split_whitespace() {
            let l = levels(id);
            let mid = match id {
                "74hct14" => 1.4,
                "74ls14" => 1.2,
                "sn74lvc1g17" => 1.6,
                _ => 2.6,
            };
            // A triangle of 1 ms up and 1 ms down over the whole rail.
            let deck = format!(
                "V vh 0 {rail}\nP a 0 0 {rail} 0 1m 1m 1n 1\nR o 0 100k\nU {inputs} y=o",
                rail = l.rail
            );
            let up = mid / l.rail * MS;
            case(
                c,
                "Schmitt hysteresis",
                id,
                Some(2.0 * MS),
                &deck,
                &[
                    l.check("o", up, inverts),
                    l.check("o", MS, !inverts),
                    l.check("o", 2.0 * MS - up, !inverts),
                    l.check("o", 2.0 * MS, inverts),
                ],
            );
        }
    }
    // An RC relaxation oscillator needs both thresholds and an output that drives.
    for (ids, inputs) in [
        ("74hc14 cd40106 74hct14 74ls14", "a=x"),
        ("cd4093", "a=x b=vh"),
    ] {
        case(
            c,
            "Schmitt oscillator",
            ids,
            Some(3.0 * MS),
            &format!("V vh 0 5\nR o x 1k\nC x 0 100n\nU {inputs} y=o"),
            &[Rises("o", 2.0, 0.0, 8, 60)],
        );
    }
    // Three-state buffers follow the input while enabled and let go of the divider otherwise.
    for (id, enable_high) in [
        ("74hc125", false),
        ("sn74lvc1g125", false),
        ("74hc126", true),
    ] {
        let l = levels(id);
        let half = l.rail / 2.0;
        let enable = |on: bool| if on == enable_high { l.rail } else { 0.0 };
        let deck = format!(
            "V vh 0 {}\n{}P oe 0 {} {} 40u 100n 100n 1 2\nR vh o 10k\nR o 0 10k\nU oe=oe a=a y=o",
            l.rail,
            l.pulse("a", 10.0, 20.0),
            enable(true),
            enable(false),
        );
        case(
            c,
            "three-state buffer",
            id,
            Some(50.0 * US),
            &deck,
            &[
                l.check("o", 5.0 * US, false),
                l.check("o", 20.0 * US, true),
                l.check("o", 35.0 * US, false),
                V("o", 50.0 * US, half - 0.05, half + 0.05),
            ],
        );
    }
    // D flip-flop. Clock rises at 20, 60 and 100 us. D is high from 10 to 30 us and from 70 us.
    for id in ["74hc74", "74hct74", "74ls74", "cd4013"] {
        let l = levels(id);
        let active_high = id == "cd4013";
        let idle = if active_high { l.low } else { l.high };
        let active = if active_high { l.high } else { l.low };
        let deck = format!(
            "P clk 0 {lo} {hi} 20u 100n 100n 20u 40u\nP d1 0 {lo} {hi} 10u 100n 100n 20u 60u\n\
             P set 0 {idle} {active} 140u 100n 100n 5u 1\nP rst 0 {idle} {active} 120u 100n 100n 5u 1\n\
             R q 0 100k\nR qn 0 100k\nU d=d1 clk=clk set=set rst=rst q=q qn=qn",
            lo = l.low,
            hi = l.high,
        );
        let mut checks = Vec::new();
        // D: high 10-30, 70-90, 130-150 us. Clock edges: 20 (D=1), 60 (D=0), 100 (D=0),
        // 140 (D=1) and 180.
        for (t, q) in [
            (25.0, true),   // took D at the edge
            (35.0, true),   // D fell while the clock was high
            (55.0, true),   // and while it was low
            (65.0, false),  // took the new D
            (75.0, false),  // D rose while the clock was high
            (95.0, false),  // and while it was low
            (105.0, false), // edge with D low
            (123.0, false), // reset
            (143.0, true),  // set
            (155.0, true),  // the set value is held
        ] {
            checks.push(l.check("q", t * US, q));
            checks.push(l.check("qn", t * US, !q));
        }
        case(c, "D flip-flop", id, Some(156.0 * US), &deck, &checks);
        // Dividing a slow clock by two: a solver step is then far longer than an edge, and the
        // latches must neither miss one nor count one twice.
        for period in [1.0 * MS, 50.0 * MS, 400.0 * MS] {
            case(
                c,
                "D flip-flop, slow clock",
                id,
                Some(20.3 * period),
                &format!(
                    "P clk 0 {lo} {hi} {delay} 1u 1u {width} {period}\nV idle 0 {idle}\n\
                     R q 0 100k\nU d=qn clk=clk set=idle rst=idle q=q qn=qn",
                    lo = l.low,
                    hi = l.high,
                    delay = 0.5 * period,
                    width = 0.5 * period - 1e-6,
                ),
                &[Rises("q", 1.5, 0.0, 10, 10)],
            );
        }
        // Asynchronous reset and set with the clock idle.
        let deck = format!(
            "P clk 0 {lo} {hi} 20u 100n 100n 20u 1\nV d1 0 {hi}\n\
             P rst 0 {idle} {active} 60u 100n 100n 5u 1\nP set 0 {idle} {active} 100u 100n 100n 5u 1\n\
             R q 0 100k\nR qn 0 100k\nU d=d1 clk=clk set=set rst=rst q=q qn=qn",
            lo = l.low,
            hi = l.high,
        );
        let mut checks = Vec::new();
        for (t, q) in [
            (50.0, true),
            (63.0, false),
            (90.0, false),
            (103.0, true),
            (130.0, true),
        ] {
            checks.push(l.check("q", t * US, q));
            checks.push(l.check("qn", t * US, !q));
        }
        case(
            c,
            "asynchronous set and reset",
            id,
            Some(130.0 * US),
            &deck,
            &checks,
        );
    }
}

fn optos_and_sensors(c: &mut Vec<Case>) {
    // Current transfer ratio at 5 mA, with the LED off for the first millisecond: the range of the
    // rank in the part number, or close to the figure in the description.
    let ctr = [
        ("optocoupler-npn", 0.6, 1.4, "a=a k=0 e=0 c=x"),
        (
            "pc817 ltv-817 tlp521 el817",
            1.2,
            1.4,
            "anode=a cathode=0 emitter=0 collector=x",
        ),
        (
            "pc817a",
            0.8,
            1.6,
            "anode=a cathode=0 emitter=0 collector=x",
        ),
        (
            "pc817b",
            1.3,
            2.6,
            "anode=a cathode=0 emitter=0 collector=x",
        ),
        (
            "pc817c",
            2.0,
            4.0,
            "anode=a cathode=0 emitter=0 collector=x",
        ),
        (
            "pc817d",
            3.0,
            6.0,
            "anode=a cathode=0 emitter=0 collector=x",
        ),
        (
            "4n25 4n26",
            0.4,
            0.6,
            "anode=a cathode=0 emitter=0 collector=x base=-",
        ),
        (
            "4n35 4n36",
            1.2,
            1.4,
            "anode=a cathode=0 emitter=0 collector=x base=-",
        ),
    ];
    for (ids, lo, hi, pins) in ctr {
        let (led, collector) = if pins.contains("anode") {
            ("anode", "collector")
        } else {
            ("a", "c")
        };
        case(
            c,
            "current transfer ratio",
            ids,
            Some(3.0 * MS),
            &format!("P a 0 0 5m 1m 1u 1u 5m 10m current\nV vcc 0 5\nR vcc x 10\nU {pins}"),
            &[
                I(collector, 0.5 * MS, -1e-6, 1e-6),
                I(led, 3.0 * MS, 4.9e-3, 5.1e-3),
                I(collector, 3.0 * MS, lo * 5e-3, hi * 5e-3),
            ],
        );
    }
    // The transistor turns off within 18 us into 100 Ohm (tested on a six-pin part with its base
    // open too), and comes out of saturation in time for a 5 kHz signal on a 4.7 kOhm pull-up.
    for (ids, ratio, pins) in [
        ("pc817 ltv-817 tlp521 el817 pc817a", 1.0, ""),
        ("pc817b", 1.3, ""),
        ("pc817c", 2.0, ""),
        ("pc817d", 3.0, ""),
        ("4n25 4n26", 0.4, " base=-"),
        ("4n35 4n36", 1.2, " base=-"),
    ] {
        let unit = format!("U anode=a cathode=0 emitter=0 collector=x{pins}");
        let led = "P a 0 0 5m 10u 100n 100n 100u 200u current\nV vcc 0 5";
        case(
            c,
            "phototransistor turn-off time",
            ids,
            Some(130.0 * US),
            &format!("{led}\nR vcc x 100\n{unit}"),
            &[
                V("x", 109.0 * US, 0.0, 5.0 - 0.9 * ratio * 0.5),
                V("x", 128.0 * US, 5.0 - 0.1 * ratio * 0.5, 5.001),
            ],
        );
        case(
            c,
            "5 kHz switching",
            ids,
            Some(400.0 * US),
            &format!("{led}\nR vcc x 4.7k\n{unit}"),
            &[
                V("x", 109.0 * US, 0.0, 0.4),
                V("x", 200.0 * US, 4.5, 5.001),
                V("x", 309.0 * US, 0.0, 0.4),
                V("x", 400.0 * US, 4.5, 5.001),
            ],
        );
    }
    // Grounding the base of a six-pin part turns its transistor off.
    case(
        c,
        "phototransistor base",
        "4n25 4n26 4n35 4n36",
        None,
        "I 0 a 5m\nV vcc 0 5\nR vcc x 1k\nU anode=a cathode=0 emitter=0 collector=x base=0",
        &[V("x", 0.0, 4.9, 5.001)],
    );
    case(
        c,
        "phototransistor in room light",
        "bpw77nb",
        None,
        "V vcc 0 5\nR vcc x 100\nU c=x b=- e=0",
        &[I("c", 0.0, 1e-6, 20e-3)],
    );
    for (ids, v) in [("lm35", 0.25), ("tmp36 mcp9700", 0.75)] {
        case(
            c,
            "temperature sensor",
            ids,
            None,
            "V vcc 0 5\nR o 0 100k\nU vcc=vcc out=o gnd=0",
            &[V("o", 0.0, v - 0.005, v + 0.005)],
        );
        case(
            c,
            "unpowered temperature sensor",
            ids,
            None,
            "V vcc 0 0\nR o 0 100k\nU vcc=vcc out=o gnd=0",
            &[V("o", 0.0, -0.01, 0.01)],
        );
    }
    for (ids, lo, hi) in [
        ("lm35", 28e-6, 131e-6),
        ("tmp36", 0.0, 50e-6),
        ("mcp9700", 3e-6, 12e-6),
    ] {
        case(
            c,
            "temperature sensor supply current",
            ids,
            None,
            "V vcc 0 5\nU vcc=vcc out=- gnd=0",
            &[I("vcc", 0.0, lo, hi)],
        );
    }
    for (id, amps, volts) in [("acs712-05b", 5.0, 0.185), ("acs712-20a", 20.0, 0.1)] {
        for sign in [1.0, -1.0] {
            let expected = 2.5 + sign * amps * volts;
            case(
                c,
                "current sensor",
                id,
                None,
                &format!(
                    "V vcc 0 5\nI 0 p {}\nR m 0 0.01\nR o 0 100k\nC f 0 1n\n\
                     U ip+=p ip-=m gnd=0 filter=f viout=o vcc=vcc",
                    sign * amps
                ),
                &[V("o", 0.0, expected - 0.01, expected + 0.01)],
            );
        }
    }
}

fn switches_and_relays(c: &mut Vec<Case>) {
    let two = "V in 0 5\nR in x 1k\nU 1=x 2=0";
    case(
        c,
        "closed switch",
        "sw-tact-nc sw-tact-pressed sw-dip-1 sw-spst-closed",
        None,
        two,
        &[V("x", 0.0, 0.0, 0.01)],
    );
    case(
        c,
        "open switch",
        "sw-tact-no sw-reed sw-spst-open",
        None,
        two,
        &[V("x", 0.0, 4.99, 5.001)],
    );
    for (ids, on, off) in [
        ("sw-spdt-a sw-slide-spdt", "no", "nc"),
        ("sw-spdt-b", "nc", "no"),
    ] {
        case(
            c,
            "changeover switch",
            ids,
            None,
            "V in 0 5\nR no 0 1k\nR nc 0 1k\nU com=in no=no nc=nc",
            &[V(on, 0.0, 4.99, 5.001), V(off, 0.0, -0.001, 0.01)],
        );
    }
    // Contacts change over when the coil is driven, whichever way round the coil is.
    for (ids, coil, changeover) in [
        ("relay-spst-5v", 5.0, false),
        ("relay-spst-12v", 12.0, false),
        ("srd-05vdc-sl-c g5le-1-5v", 5.0, true),
        ("srd-12vdc-sl-c", 12.0, true),
        ("g2r-1-24v", 24.0, true),
    ] {
        for (name, polarity) in [("relay", 1.0), ("relay with a reversed coil", -1.0)] {
            let mut deck = format!(
                "V vl 0 12\nR no 0 100\nP c 0 0 {} 5m 1u 1u 20m 1\nU coil+=c coil-=0 com=vl no=no",
                polarity * coil
            );
            let mut checks = vec![
                V("no", 4.0 * MS, -0.001, 0.01),
                V("no", 24.0 * MS, 11.9, 12.001),
                V("no", 50.0 * MS, -0.001, 0.01),
            ];
            if changeover {
                deck += " nc=nc\nR nc 0 100";
                checks.extend([
                    V("nc", 4.0 * MS, 11.9, 12.001),
                    V("nc", 24.0 * MS, -0.001, 0.01),
                    V("nc", 50.0 * MS, 11.9, 12.001),
                ]);
            }
            case(c, name, ids, Some(50.0 * MS), &deck, &checks);
        }
    }
    // Coil current from the rated coil resistance. A relay must pull in at the data sheet's
    // operating voltage and must have let go at its release voltage.
    for (id, volts, ohms, operate, release) in [
        ("srd-05vdc-sl-c", 5.0, 70.0, 0.75, 0.1),
        ("srd-12vdc-sl-c", 12.0, 400.0, 0.75, 0.1),
        ("g5le-1-5v", 5.0, 63.0, 0.75, 0.1),
        ("g2r-1-24v", 24.0, 1100.0, 0.7, 0.15),
    ] {
        let unit = "V vl 0 12\nR no 0 100\nR nc 0 100\nU coil+=c coil-=0 com=vl no=no nc=nc";
        let amps = volts / ohms;
        case(
            c,
            "relay coil current",
            id,
            None,
            &format!("V c 0 {volts}\n{unit}"),
            &[I("coil+", 0.0, amps * 0.9, amps * 1.1)],
        );
        for (name, from, to, before, after) in [
            ("relay operates", 0.0, operate, 0.0, 12.0),
            ("relay releases", 1.0, release, 12.0, 0.0),
        ] {
            case(
                c,
                name,
                id,
                Some(50.0 * MS),
                &format!("P c 0 {} {} 5m 1u 1u 1 2\n{unit}", from * volts, to * volts),
                &[
                    V("no", 4.0 * MS, before - 0.1, before + 0.1),
                    V("no", 50.0 * MS, after - 0.1, after + 0.1),
                ],
            );
        }
    }
}

/// Logic inputs switch between the worst-case levels each data sheet guarantees.
fn drivers(c: &mut Vec<Case>) {
    let (t1, t2, t3) = (0.5 * MS, 1.5 * MS, 2.5 * MS);
    // Half-bridges 1 and 2 drive a load between them; 3 and 4 are disabled until 2 ms.
    case(
        c,
        "quad half-bridge",
        "l293d",
        Some(t3),
        "V vcc 0 5\nV vs 0 12\nP a 0 1.5 2.3 1m 1u 1u 5m 1\nP b 0 2.3 1.5 1m 1u 1u 5m 1\n\
         P en 0 1.5 2.3 2m 1u 1u 5m 1\nR y1 y2 100\nR y3 0 1k\nR vs y4 1k\n\
         U en1,2=vcc 1a=a 1y=y1 gnd=0 2y=y2 2a=b vcc2=vs en3,4=en 3a=vcc 3y=y3 4y=y4 4a=0 vcc1=vcc",
        &[
            V("y1", t1, 0.0, 1.8),
            V("y2", t1, 10.0, 12.0),
            V("y1", t2, 10.0, 12.0),
            V("y2", t2, 0.0, 1.8),
            V("y3", t2, -0.001, 0.1),
            V("y4", t2, 11.9, 12.001),
            V("y3", t3, 10.0, 12.0),
            V("y4", t3, 0.0, 1.8),
            I("vcc2", t3, 0.09, 0.14),
        ],
    );
    for channel in 1..=7 {
        // One channel on, its neighbours off, through the real pin of each.
        let mut deck = String::from("V vl 0 12\nV on 0 5\n");
        let mut unit = String::from("U e=0 com=vl");
        let mut checks = Vec::new();
        for n in 1..=7 {
            let net = ["", "y1", "y2", "y3", "y4", "y5", "y6", "y7"][n];
            deck += &format!("R vl {net} 120\n");
            unit += &format!(" {n}b={} {n}c={net}", if n == channel { "on" } else { "0" });
            checks.push(if n == channel {
                V(net, 0.0, 0.4, 1.3)
            } else {
                V(net, 0.0, 11.9, 12.001)
            });
        }
        case(
            c,
            "Darlington sink array",
            "uln2003a",
            None,
            &(deck + &unit),
            &checks,
        );
    }
    case(
        c,
        "H-bridge driver",
        "l9110s",
        Some(t2),
        "V vcc 0 6\nP a 0 0.7 2.5 1m 1u 1u 5m 1\nP b 0 2.5 0.7 1m 1u 1u 5m 1\nR oa ob 50\n\
         U oa=oa vcc=vcc ob=ob gnd=0 ia=a ib=b",
        &[
            V("oa", t1, 0.0, 0.5),
            V("ob", t1, 5.4, 6.0),
            V("oa", t2, 5.4, 6.0),
            V("ob", t2, 0.0, 0.5),
        ],
    );
    case(
        c,
        "dual gate driver",
        "tc4427",
        Some(t3),
        "V vdd 0 12\nP a 0 0.8 2.4 1m 1u 1u 5m 1\nP b 0 0.8 2.4 2m 1u 1u 5m 1\nR oa 0 1k\nR ob 0 1k\n\
         U in_a=a in_b=b out_a=oa out_b=ob vdd=vdd gnd=0",
        &[
            V("oa", t1, -0.001, 0.1),
            V("ob", t1, -0.001, 0.1),
            V("oa", t2, 11.8, 12.001),
            V("ob", t2, -0.001, 0.1),
            V("ob", t3, 11.8, 12.001),
        ],
    );
    case(
        c,
        "single gate driver",
        "tc4420 mcp1407",
        Some(t2),
        "V vdd 0 12\nP a 0 0.8 2.4 1m 1u 1u 5m 1\nR o 0 100\nU in=a out=o vdd=vdd gnd=0 nc=-",
        &[V("o", t1, -0.001, 0.1), V("o", t2, 11.5, 12.001)],
    );
}

fn passives_and_sources(c: &mut Vec<Case>) {
    let farads = "cap-mlcc-100n=1e-7 cap-mlcc-1u=1e-6 cap-mlcc-10u=1e-5 cap-tant-10u=1e-5 \
        cap-elec-10u=1e-5 cap-elec-47u=4.7e-5 cap-elec-100u=1e-4 cap-elec-220u=2.2e-4 \
        cap-elec-470u=4.7e-4 cap-elec-1000u=1e-3 cap-elec-2200u=2.2e-3 cap-super-1f=1";
    for (id, f) in pairs(farads) {
        // 1 kOhm charge from 0 to 5 V: 63 % after one time constant.
        let tau = 1e3 * f;
        case(
            c,
            "capacitance",
            id,
            Some(1.1 * tau),
            &format!(
                "P in 0 0 5 {}  {} 1 1e6 1e7\nR in x 1k\nU 1=x 2=0",
                tau * 0.1,
                tau * 1e-3
            ),
            &[V("x", 1.1 * tau, 2.9, 3.4)],
        );
    }
    // Resistance at the fixed operating point named in the description.
    let ohms = "ntc-4k7=4700 ntc-10k-b3435=1e4 ntc-10k-b3950=1e4 ntc-100k-b3950=1e5 ptc-1k=1000 \
        pt100-rtd=109.7 pt1000-rtd=1097 ldr-gl5516=1e4 ldr-gl5528=1e4 ldr-gl5539=5e4 \
        lamp-5v=50 lamp-12v=120";
    for (id, r) in pairs(ohms) {
        case(
            c,
            "resistance",
            id,
            None,
            &format!("V in 0 5\nR in x {r}\nU 1=x 2=0"),
            &[V("x", 0.0, 2.45, 2.55)],
        );
    }
    case(
        c,
        "intact fuse",
        "fuse-250ma fuse-500ma fuse-1a fuse-2a fuse-5a ptc-fuse-500ma",
        None,
        "I 0 x 100m\nU 1=x 2=0",
        &[V("x", 0.0, 1e-5, 0.25)],
    );
    for (id, volts) in [("mov-07d220k", 22.0), ("mov-14d471k", 470.0)] {
        for pins in ["1=x 2=0", "1=0 2=x"] {
            case(
                c,
                "varistor voltage at 1 mA",
                id,
                None,
                &format!("I 0 x 1m\nU {pins}"),
                &[V("x", 0.0, volts * 0.9, volts * 1.1)],
            );
        }
    }
    let ratios = "xfmr-1-1=1 xfmr-audio-600=1 xfmr-1-2=2 xfmr-2-1=0.5 xfmr-4-1=0.25 xfmr-10-1=0.1 \
        xfmr-19-1=0.0526";
    for (id, ratio) in pairs(ratios) {
        case(
            c,
            "turns ratio and polarity",
            id,
            Some(105.0 * MS),
            // Driven from a source, read on a light load at a positive crest of the input.
            "S p 0 10 50\nR s 0 100k\nU 1=p 2=0 3=s 4=0",
            &[V("s", 105.0 * MS, 9.0 * ratio, 10.5 * ratio)],
        );
    }
    for (id, ratio) in [("xfmr-ct-10-1", 0.1), ("xfmr-ct-20-1", 0.05)] {
        case(
            c,
            "centre-tapped secondary",
            id,
            Some(105.0 * MS),
            "S p 0 10 50\nR a 0 100k\nR b 0 100k\nU 1=p 2=0 3=a 4=0 5=b",
            &[
                V("a", 105.0 * MS, 4.3 * ratio, 10.5 * ratio),
                V("b", 105.0 * MS, -10.5 * ratio, -4.3 * ratio),
            ],
        );
    }
    let volts = "batt-9v-pp3=9 batt-lipo-2s=7.4 batt-lipo-3s=11.1 batt-sla-12v=12.6 batt-aa-1v5=1.5 \
        batt-aaa-1v5=1.5 batt-cr2025=3 batt-cr2032=3 batt-lifepo4=3.2 batt-18650=3.7 \
        batt-lipo-1s=3.7 batt-nimh-aa=1.25 solar-5v-100ma=6.2 solar-6v-1w=7.3";
    for (id, v) in pairs(volts) {
        case(
            c,
            "open-circuit voltage",
            id,
            None,
            "R x 0 100k\nU 1=x 2=0",
            &[V("x", 0.0, v * 0.9, v * 1.15)],
        );
    }
    // In full sun a panel gives its rated power at its rated voltage.
    for (id, volts, ohms) in [("solar-5v-100ma", 5.0, 50.0), ("solar-6v-1w", 6.0, 36.0)] {
        case(
            c,
            "rated power",
            id,
            None,
            &format!("R x 0 {ohms}\nU 1=x 2=0"),
            &[V("x", 0.0, volts * 0.97, volts * 1.05)],
        );
    }
}

/// Every modelled part has a case, so a new part cannot be added untested.
pub fn assert_every_modelled_part_has_a_case() {
    let catalog = Catalog::builtin();
    let covered: BTreeSet<_> = expanded(&catalog).into_iter().map(|case| case.id).collect();
    let modelled: BTreeSet<_> = modelled_parts(&catalog).into_keys().collect();
    let missing: Vec<_> = modelled.difference(&covered).collect();
    assert!(
        missing.is_empty(),
        "modelled parts without a behaviour case: {missing:?}"
    );
    let unknown: Vec<_> = covered.difference(&modelled).collect();
    assert!(
        unknown.is_empty(),
        "cases for parts that are not modelled: {unknown:?}"
    );
}

fn embedded(catalog: &Catalog, id: &str) -> Arc<EmbeddedPartDef> {
    catalog.to_embedded(&format!("omnia:{id}")).unwrap()
}

/// Part id to symbol name for every part with a model or subcircuit.
fn modelled_parts(catalog: &Catalog) -> BTreeMap<String, String> {
    catalog
        .search(&PartQuery::default())
        .iter()
        .map(|part| (part.source_id.strip_prefix("omnia:").unwrap(), part))
        .filter(|(id, _)| {
            matches!(
                embedded(catalog, id).sim,
                EmbeddedSimBinding::Model { .. } | EmbeddedSimBinding::Subckt { .. }
            )
        })
        .map(|(id, part)| (id.to_owned(), part.symbol_name.to_string()))
        .collect()
}

/// Every diode and transistor whose description starts with a voltage rating blocks that voltage.
/// Zener and TVS diodes are named for the voltage they conduct at, so they are left out.
fn rated_voltage(catalog: &Catalog) -> Vec<Case> {
    let mut c = Vec::new();
    for (id, symbol) in modelled_parts(catalog) {
        let def = embedded(catalog, &id);
        let Some((rating, _)) = def.description.split_once(" V ") else {
            continue;
        };
        let Ok(rated) = rating.parse::<f64>() else {
            continue;
        };
        let named_for_breakdown = ["Zener", "TVS"].iter().any(|k| def.description.contains(k));
        if named_for_breakdown || !matches!(&*def.category, "Diodes" | "Transistors" | "Thyristors")
        {
            continue;
        }
        let p_type = ["PNP", "MOSFET-P", "JFET-P"]
            .iter()
            .any(|kind| symbol.contains(kind));
        let sign = if p_type { -1.0 } else { 1.0 };
        // The polarities to block, and the part with its control terminal off.
        let (polarities, units): (&[f64], &[&str]) = if symbol.contains("SeriesPair") {
            (&[1.0], &["U a=0 k=x common=0", "U a=0 k=x common=x"])
        } else if symbol.starts_with("Diode") {
            (&[1.0], &["U a=0 k=x"])
        } else if symbol.contains("SCR") {
            (&[1.0, -1.0], &["R g 0 1k\nU a=x k=0 g=g"])
        } else if symbol.contains("TRIAC") {
            (&[1.0, -1.0], &["R g 0 1k\nU mt1=0 mt2=x g=g"])
        } else if symbol.contains("MOSFET") {
            (&[1.0], &["U d=x g=0 s=0"])
        } else if symbol.contains("JFET-P") {
            (&[1.0], &["V g 0 6\nU d=x g=g s=0"])
        } else if symbol.contains("JFET-N") {
            (&[1.0], &["V g 0 -6\nU d=x g=g s=0"])
        } else {
            (&[1.0], &["U c=x b=0 e=0"])
        };
        // A JFET's rating is between gate and drain, and its gate is held 6 V beyond the source.
        let volts = if symbol.contains("JFET") {
            rated - 6.0
        } else {
            rated
        };
        for polarity in polarities {
            let v = sign * polarity * volts;
            for unit in units {
                case(
                    &mut c,
                    "blocks its rated voltage",
                    &id,
                    None,
                    &format!("V in 0 {v}\nR in x 1k\n{unit}"),
                    &[V(
                        "x",
                        0.0,
                        (0.98 * v).min(1.001 * v),
                        (0.98 * v).max(1.001 * v),
                    )],
                );
            }
        }
    }
    assert!(
        c.len() > 100,
        "ratings are no longer read from descriptions"
    );
    c
}

/// The cases, with `LP-NPN`, `LP-PNP` and imported diodes replaced by the LibrePCB part ids.
fn expanded(catalog: &Catalog) -> Vec<Case> {
    let parts = modelled_parts(catalog);
    let imported = |symbol: &str| -> Vec<String> {
        parts
            .iter()
            .filter(|(id, name)| id.starts_with("lp-") && *name == symbol)
            .map(|(id, _)| id.clone())
            .collect()
    };
    let mut out = rated_voltage(catalog);
    for case in cases() {
        let symbol = match case.id.as_str() {
            "LP-NPN" => "Transistor-COM-BJT-NPN",
            "LP-PNP" => "Transistor-COM-BJT-PNP",
            // The generic diode's cases also cover the imported two-lead diodes.
            "diode-signal" => "Diode-COM-Standard-Pkg-KA",
            _ => "",
        };
        for id in imported(symbol) {
            out.push(Case {
                name: case.name,
                id,
                deck: case.deck.clone(),
                stop: case.stop,
                checks: case.checks.clone(),
            });
        }
        if !case.id.starts_with("LP-") {
            out.push(case);
        }
    }
    out
}

/// Runs one of `shards` equal slices of the table and reports every failing case. Parts that share
/// a symbol, a simulation binding, a test circuit and its limits are the same case, so it runs once.
pub fn run(engine: &dyn SimEngine, shard: usize, shards: usize) {
    run_raised(engine, shard, shards, 0.0);
}

/// [`run`] with the circuit's ground `raised` volts above the simulator's reference node, so that a
/// model which measures from node 0 instead of its own ground pin fails. The logic gates are left
/// out when it is not zero: they have no supply pins and run from a fixed rail above node 0.
pub fn run_raised(engine: &dyn SimEngine, shard: usize, shards: usize, raised: f64) {
    let catalog = Catalog::builtin();
    let symbols = SymbolLibrary::builtin();
    let parts = modelled_parts(&catalog);
    let mut seen = BTreeSet::new();
    let mut failures = Vec::new();
    let mut ran = 0;
    for case in expanded(&catalog) {
        if raised != 0.0 && ["74", "sn74", "cd4"].iter().any(|p| case.id.starts_with(p)) {
            continue;
        }
        let sim = format!("{:?}", embedded(&catalog, &case.id).sim);
        let limits = format!("{:?} {:?}", case.stop, case.checks);
        if !seen.insert((
            parts[&case.id].clone(),
            sim,
            case.name,
            case.deck.clone(),
            limits,
        )) || seen.len() % shards != shard
        {
            continue;
        }
        ran += 1;
        if let Err(problem) = run_case(engine, &catalog, &symbols, &case, raised) {
            failures.push(format!("{} / {}: {problem}", case.id, case.name));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {ran} catalog behaviour cases failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

struct Bench<'a> {
    catalog: &'a Catalog,
    doc: Doc,
    placed: i32,
    /// The label of a deck's net `0`.
    ground: &'static str,
}

impl Bench<'_> {
    fn place(&mut self, source_id: &str, designator: &str, value: Option<&str>) -> PartId {
        // Far enough apart that no two parts touch; nets are joined by label.
        let at = Pt {
            x: (self.placed % 8) * 64 * PIN_LATTICE_NM,
            y: (self.placed / 8) * 64 * PIN_LATTICE_NM,
        };
        self.placed += 1;
        let command = self
            .catalog
            .place_command_with_value(source_id, at, Orient::IDENTITY, designator.into(), value)
            .unwrap_or_else(|e| panic!("place {source_id}: {e}"));
        match self.doc.apply(command).unwrap().added.as_slice() {
            [ItemId::Part(id)] => *id,
            other => panic!("expected one part, got {other:?}"),
        }
    }

    fn join(&mut self, part: PartId, pin: usize, net: &str) {
        let at = self.doc.pins(part).unwrap()[pin];
        let text = if net == "0" { self.ground } else { net };
        self.doc
            .apply(Command::AddLabel(Label {
                at,
                text: text.into(),
            }))
            .unwrap();
    }

    fn set(&mut self, part: PartId, name: &str, value: ParamValue) {
        self.doc
            .apply(Command::SetParam {
                part,
                name: name.into(),
                value: Some(value),
            })
            .unwrap_or_else(|e| panic!("set {name}: {e}"));
    }

    fn set_real(&mut self, part: PartId, name: &str, raw: &str, unit: Option<&str>) {
        let value = parse_value(raw, unit).unwrap_or_else(|e| panic!("bad value {raw}: {e:?}"));
        self.set(
            part,
            name,
            ParamValue::Real {
                raw: raw.into(),
                value,
            },
        );
    }
}

/// Pin indexes of the part under test for a function name or, for two-lead parts, a number.
fn pins_named(catalog: &Catalog, id: &str, function: &str) -> Vec<usize> {
    let def = embedded(catalog, id);
    let index_of = |number: &str| {
        def.pins
            .iter()
            .position(|pin| &*pin.number == number)
            .unwrap_or_else(|| panic!("{id} has no pin {number}"))
    };
    match pinouts::pinout(id) {
        // Named devices go through the datasheet: function to package pin number.
        Some(pins) => pins
            .iter()
            .filter(|(_, name)| *name == function)
            .map(|(number, _)| index_of(number))
            .collect(),
        // Generic parts have no maker numbering, so their own pin names stand.
        None => def
            .pins
            .iter()
            .enumerate()
            .filter(|(_, pin)| &*pin.name == function || &*pin.number == function)
            .map(|(index, _)| index)
            .collect(),
    }
}

fn run_case(
    engine: &dyn SimEngine,
    catalog: &Catalog,
    symbols: &SymbolLibrary,
    case: &Case,
    raised: f64,
) -> Result<(), String> {
    let mut bench = Bench {
        catalog,
        doc: Doc::new(),
        placed: 0,
        ground: if raised == 0.0 { "gnd" } else { "raised" },
    };
    let ground = bench.place("omnia:ground", "", None);
    if raised == 0.0 {
        bench.join(ground, 0, "0");
    } else {
        bench.join(ground, 0, "reference");
        let lift = bench.place("omnia:vsource-dc", "V99", Some(&raised.to_string()));
        bench.join(lift, 0, "0");
        bench.join(lift, 1, "reference");
    }
    let mut dut = None;
    for (index, line) in case.deck.lines().enumerate() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let designator = format!("{}{}", words[0], index + 1);
        let part = match words[0] {
            "U" => {
                let part = bench.place(&format!("omnia:{}", case.id), "U99", None);
                let mut joined = 0;
                for word in &words[1..] {
                    let (function, net) = word.split_once('=').expect("function=net");
                    let pins = pins_named(catalog, &case.id, function);
                    assert!(!pins.is_empty(), "{} has no {function} pin", case.id);
                    joined += pins.len();
                    for pin in pins {
                        if net != "-" {
                            bench.join(part, pin, net);
                        }
                    }
                }
                let all = bench.doc.pins(part).unwrap().len();
                assert_eq!(joined, all, "{}: not every pin is accounted for", case.id);
                dut = Some(part);
                continue;
            }
            "R" => bench.place("omnia:resistor", &designator, Some(words[3])),
            "C" => bench.place("omnia:capacitor", &designator, Some(words[3])),
            "L" => bench.place("omnia:inductor", &designator, Some(words[3])),
            "V" => bench.place("omnia:vsource-dc", &designator, Some(words[3])),
            "I" => bench.place("omnia:isource-dc", &designator, Some(words[3])),
            "S" => {
                let part = bench.place("omnia:vsource-ac", &designator, None);
                bench.set(part, "waveform", ParamValue::Enum("sin".into()));
                bench.set_real(part, "ampl", words[3], Some("V"));
                bench.set_real(part, "freq", words[4], Some("Hz"));
                part
            }
            "P" => {
                let current = words.get(10) == Some(&"current");
                let source = if current {
                    "isource-dc"
                } else {
                    "vsource-pulse"
                };
                let part = bench.place(&format!("omnia:{source}"), &designator, None);
                bench.set(part, "waveform", ParamValue::Enum("pulse".into()));
                let unit = if current { "A" } else { "V" };
                let names = ["v1", "v2", "delay", "rise", "fall", "width", "period"];
                for (name, raw) in names.into_iter().zip(&words[3..]) {
                    let unit = if name.starts_with('v') { unit } else { "s" };
                    bench.set_real(part, name, raw, Some(unit));
                }
                if current {
                    // A SPICE current source drives current out of its second node.
                    bench.join(part, 1, words[1]);
                    bench.join(part, 0, words[2]);
                    continue;
                }
                part
            }
            other => panic!("unknown element {other}"),
        };
        bench.join(part, 0, words[1]);
        bench.join(part, 1, words[2]);
    }
    let dut = dut.expect("a U line");

    let mut probes = Vec::new();
    let mut names = BTreeSet::new();
    for check in &case.checks {
        match check {
            V(net, ..) | Rises(net, ..) | Peak(net, ..) | InsideSupply(net, _) => {
                if names.insert(format!("v_{net}")) {
                    probes.push(ProbeSpec::net_voltage(format!("v_{net}"), *net));
                }
            }
            I(function, ..) | NeverFeeds(function, _) => {
                for pin in pins_named(catalog, &case.id, function) {
                    let name = format!("i_{function}_{pin}");
                    if names.insert(name.clone()) {
                        probes.push(ProbeSpec::pin_current(name, dut, pin as u32, false));
                    }
                }
            }
        }
    }
    if case
        .checks
        .iter()
        .any(|check| matches!(check, InsideSupply(..) | NeverFeeds(..)))
        && names.insert("v_s".to_owned())
    {
        probes.push(ProbeSpec::net_voltage("v_s".to_owned(), "s"));
    }
    let analysis = match case.stop {
        None => Analysis::Op,
        Some(stop_s) => Analysis::Tran {
            step_s: stop_s / 250.0,
            stop_s,
            start_s: 0.0,
            max_step_s: Some(stop_s / 250.0),
            uic: false,
        },
    };
    let circuit = Circuit::build(&bench.doc, symbols);
    let bindings = circuit
        .bindings(&bench.doc)
        .map_err(|e| format!("bind: {e:?}"))?;
    let (ir, _) = CircuitIr::lower(&bench.doc, &bindings, &analysis, &probes)
        .map_err(|e| format!("lower: {e:?}"))?;
    let result = engine
        .start(Arc::new(ir), analysis, Vec::new(), Vec::new())
        .and_then(|handle| handle.wait())
        .map_err(|e| format!("run: {e}"))?;
    let samples = |name: &str| -> &[Sample] {
        match result.trace(name) {
            Ok(Trace::Real(_, samples)) => samples,
            other => panic!("{name}: expected a real trace, got {other:?}"),
        }
    };
    let mut problems = Vec::new();
    for check in &case.checks {
        match *check {
            V(net, t, lo, hi) => {
                let v = at(samples(&format!("v_{net}")), t) - raised;
                if !(lo..=hi).contains(&v) {
                    problems.push(format!(
                        "V({net}) at {t:.3e} s is {v:.5}, not {lo:.4}..{hi:.4}"
                    ));
                }
            }
            I(function, t, lo, hi) => {
                let i: f64 = pins_named(catalog, &case.id, function)
                    .into_iter()
                    .map(|pin| at(samples(&format!("i_{function}_{pin}")), t))
                    .sum();
                if !(lo..=hi).contains(&i) {
                    problems.push(format!(
                        "I({function}) at {t:.3e} s is {i:.4e}, not {lo:.3e}..{hi:.3e}"
                    ));
                }
            }
            Rises(net, level, from, lo, hi) => {
                let trace = samples(&format!("v_{net}"));
                let n = trace
                    .windows(2)
                    .filter(|w| {
                        w[0].t >= from && w[0].y - raised < level && w[1].y - raised >= level
                    })
                    .count();
                if !(lo..=hi).contains(&n) {
                    problems.push(format!("V({net}) rose {n} times, not {lo}..{hi}"));
                }
            }
            Peak(net, from, lo, hi) => {
                let peak = samples(&format!("v_{net}"))
                    .iter()
                    .filter(|s| s.t >= from)
                    .map(|s| s.y - raised)
                    .fold(f64::NEG_INFINITY, f64::max);
                if !(lo..=hi).contains(&peak) {
                    problems.push(format!("V({net}) peaks at {peak:.4}, not {lo}..{hi}"));
                }
            }
            InsideSupply(net, margin) => {
                let supply = samples("v_s");
                let outside = samples(&format!("v_{net}")).iter().find_map(|sample| {
                    let (v, s) = (sample.y - raised, at(supply, sample.t) - raised);
                    let inside = s.min(0.0) - margin..=s.max(0.0) + margin;
                    (!inside.contains(&v)).then_some((sample.t, v, s))
                });
                if let Some((t, v, s)) = outside {
                    problems.push(format!(
                        "V({net}) at {t:.3e} s is {v:.5} with the supply at {s:.5}"
                    ));
                }
            }
            NeverFeeds(function, limit) => {
                let supply = samples("v_s");
                let pins: Vec<_> = pins_named(catalog, &case.id, function)
                    .into_iter()
                    .map(|pin| samples(&format!("i_{function}_{pin}")))
                    .collect();
                let negative = supply.iter().any(|s| s.y - raised < -limit.max(0.01));
                let fed = pins[0].iter().find_map(|sample| {
                    let i: f64 = pins.iter().map(|pin| at(pin, sample.t)).sum();
                    let drawn = if negative { -i } else { i };
                    (drawn < -limit).then_some((sample.t, i))
                });
                if let Some((t, i)) = fed {
                    problems.push(format!(
                        "I({function}) at {t:.3e} s is {i:.4e}, feeding the supply"
                    ));
                }
            }
        }
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

/// Linear interpolation; an operating point has one sample at any time.
fn at(samples: &[Sample], t: f64) -> f64 {
    let next = samples.partition_point(|s| s.t < t);
    if next == 0 {
        return samples[0].y;
    }
    let Some(b) = samples.get(next) else {
        return samples[samples.len() - 1].y;
    };
    let a = samples[next - 1];
    a.y + (b.y - a.y) * (t - a.t) / (b.t - a.t)
}
