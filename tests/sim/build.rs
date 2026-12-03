// S2.1: preserve Cargo's actual profile and target for the runtime worker build.
fn main() {
    let profile = std::env::var("PROFILE").expect("Cargo sets PROFILE");
    let profile = if profile == "debug" { "dev" } else { &profile };
    println!("cargo:rustc-env=OMNIA_TEST_PROFILE={profile}");
    // Name the target only when cross-compiling: an explicit host triple would put the worker
    // in a second `<target-dir>/<triple>/` tree and rebuild its dependencies.
    let target = std::env::var("TARGET").expect("Cargo sets TARGET");
    let host = std::env::var("HOST").expect("Cargo sets HOST");
    let cross = if target == host { "" } else { &target };
    println!("cargo:rustc-env=OMNIA_TEST_CROSS_TARGET={cross}");
}
