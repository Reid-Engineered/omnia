//! SD3: exercise the shipped optocoupler macromodel deck on the pinned RIS-C engine.
use risc_c::run_str;

const MODEL: &str = include_str!("../../../library/models/optoelectronics/optocoupler-npn.lib");

/// Drives the LED from `vin` through 330 Ohm and loads the collector with 100 Ohm from 5 V.
/// Returns (LED current, LED forward voltage, collector current).
fn operating_point(vin: f64) -> (f64, f64, f64) {
    let deck = format!(
        "optocoupler\n{MODEL}\nVIN in 0 {vin}\nRIN in a 330\nVCC vcc 0 5\nRL vcc c 100\n\
         X1 a 0 0 c OPTO_NPN\n.op\n.end\n"
    );
    let output = run_str(&deck).unwrap();
    let point = output.operating_point().unwrap();
    let v = |node: &str| point.get(&output.circuit, &format!("v({node})")).unwrap();
    let (vin_node, va, vc) = (v("in"), v("a"), v("c"));
    ((vin_node - va) / 330.0, va, (5.0 - vc) / 100.0)
}

#[test]
fn sd3_optocoupler_transfers_led_current() {
    let (i_f, v_f, i_c) = operating_point(4.5);
    assert!((8e-3..14e-3).contains(&i_f), "I_F = {i_f}");
    assert!((1.05..1.4).contains(&v_f), "V_F = {v_f}");
    let ctr = i_c / i_f;
    assert!((0.5..2.0).contains(&ctr), "CTR = {ctr} (I_C = {i_c})");
}

#[test]
fn sd3_optocoupler_dark_when_led_off() {
    let (_, _, i_c) = operating_point(0.0);
    assert!(i_c.abs() < 1e-6, "dark collector current = {i_c}");
}
