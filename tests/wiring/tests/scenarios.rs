//! `W4.1`: runs every RON scenario fixture in `tests/wiring/fixtures/` against real
//! `omnia-doc` commands and `omnia-canvas` tool/selection state machines, printing a
//! summary table of `id` and `result`.

use omnia_wiring_tests::{EXPECTED_TC_IDS, format_summary_table, load_all_fixtures, run_scenario};

#[test]
fn w4_1_wiring_scenario_fixtures() {
    let fixtures = load_all_fixtures().expect("load all TC fixtures");
    assert_eq!(
        fixtures.len(),
        EXPECTED_TC_IDS.len(),
        "expected every TC row in wiring-plan.md section 8 to have a fixture"
    );

    let reports: Vec<_> = fixtures.iter().map(run_scenario).collect();
    let table = format_summary_table(&reports);
    print!("{table}");

    let failures: Vec<_> = reports.iter().filter(|r| !r.passed).collect();
    assert!(
        failures.is_empty(),
        "{} scenario fixture(s) failed:\n{:#?}",
        failures.len(),
        failures
    );
}
