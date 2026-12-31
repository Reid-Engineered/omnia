//! Runs every modelled part in the built-in catalog on RIS-C (`SD3`, `PINV3`, `PINV11`). The
//! same table runs on ngspice in `omnia-sim-ngspice`. It is split so that it runs in parallel.

use omnia_sim::SolverOptions;
use omnia_sim_risc::RiscEngine;

#[path = "../../omnia-sim/tests/support/catalog_behaviour.rs"]
mod catalog_behaviour;

fn run(shard: usize) {
    let engine = RiscEngine::with_options(SolverOptions::default()).unwrap();
    catalog_behaviour::run(&engine, shard, 4);
}

#[test]
fn sd3_every_modelled_catalog_part_has_a_behaviour_case() {
    catalog_behaviour::assert_every_modelled_part_has_a_case();
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_1_of_4() {
    run(0);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_2_of_4() {
    run(1);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_3_of_4() {
    run(2);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_4_of_4() {
    run(3);
}
