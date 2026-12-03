// S2.1: preserve Cargo's actual profile and target for the runtime worker build.
fn main() {
    let profile = std::env::var("PROFILE").expect("Cargo sets PROFILE");
    let profile = if profile == "debug" { "dev" } else { &profile };
    println!("cargo:rustc-env=OMNIA_TEST_PROFILE={profile}");
    println!(
        "cargo:rustc-env=OMNIA_TEST_TARGET={}",
        std::env::var("TARGET").expect("Cargo sets TARGET")
    );
}
