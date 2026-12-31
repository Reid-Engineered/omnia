//! Runs every modelled part in the built-in catalog on RIS-C (`SD3`, `PINV3`, `PINV11`). The
//! same table runs on ngspice in `omnia-sim-ngspice`. It is split so that it runs in parallel
//! and so that no one test comes near CI's 10-minute limit on a slow runner.

use omnia_sim::SolverOptions;
use omnia_sim_risc::RiscEngine;

#[path = "../../omnia-sim/tests/support/catalog_behaviour.rs"]
mod catalog_behaviour;

fn run(shard: usize) {
    let engine = RiscEngine::with_options(SolverOptions::default()).unwrap();
    catalog_behaviour::run(&engine, shard, 16);
}

#[test]
fn sd3_every_modelled_catalog_part_has_a_behaviour_case() {
    catalog_behaviour::assert_every_modelled_part_has_a_case();
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_01_of_16() {
    run(0);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_02_of_16() {
    run(1);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_03_of_16() {
    run(2);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_04_of_16() {
    run(3);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_05_of_16() {
    run(4);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_06_of_16() {
    run(5);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_07_of_16() {
    run(6);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_08_of_16() {
    run(7);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_09_of_16() {
    run(8);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_10_of_16() {
    run(9);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_11_of_16() {
    run(10);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_12_of_16() {
    run(11);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_13_of_16() {
    run(12);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_14_of_16() {
    run(13);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_15_of_16() {
    run(14);
}

#[test]
fn sd3_modelled_catalog_parts_behave_in_risc_c_16_of_16() {
    run(15);
}
