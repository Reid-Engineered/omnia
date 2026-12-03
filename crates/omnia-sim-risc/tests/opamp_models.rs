//! SD3 / SD13: exercise the shipped macromodel decks on the pinned RIS-C engine.
use risc_c::run_str;

fn follower(model: &str, name: &str, capacitor_only: bool) {
    let supply = if capacitor_only {
        "Ccc vcc 0 100n"
    } else {
        "VCC vcc 0 12"
    };
    let input = if capacitor_only { 1.0 } else { 2.0 };
    let deck = format!(
        "SD3 follower\n{model}\nVIN inp 0 {input}\nVEE vee 0 -12\n{supply}\nX1 inp out vcc vee out {name}\nRL out 0 1k\n.op\n.end\n"
    );
    let output = run_str(&deck).unwrap();
    let point = output.operating_point().unwrap();
    let voltage = |node: &str| point.get(&output.circuit, &format!("v({node})")).unwrap();
    if capacitor_only {
        // SD13: a forgotten positive supply still has a DC path through Rq to vee.
        assert!((voltage("vcc") + 12.0).abs() < 1e-6);
    } else {
        // SD3 / SK5: a loaded unity follower must retain its closed-loop gain.
        let actual = voltage("out");
        assert!(
            (actual - input).abs() <= 1e-4 * input + 1e-6,
            "{name}: output={actual}, input={input}"
        );
    }
}

macro_rules! model_tests {
    ($follower:ident, $capacitor:ident, $file:literal, $name:literal) => {
        #[test]
        fn $follower() {
            follower(include_str!($file), $name, false);
        }
        #[test]
        fn $capacitor() {
            follower(include_str!($file), $name, true);
        }
    };
}

model_tests!(
    sd3_generic_loaded_follower,
    sd13_generic_capacitor_only_vcc,
    "../../../library/models/opamps/opamp-generic.lib",
    "OPAMP_GENERIC"
);
model_tests!(
    sd3_gp_loaded_follower,
    sd13_gp_capacitor_only_vcc,
    "../../../library/models/opamps/opamp-gp.lib",
    "OPAMP_GP"
);
model_tests!(
    sd3_jfet_loaded_follower,
    sd13_jfet_capacitor_only_vcc,
    "../../../library/models/opamps/opamp-jfet.lib",
    "OPAMP_JFET"
);
