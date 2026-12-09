# Example circuits

These circuits ship in every release archive (`examples/`). Each one is checked on every pull
request by `crates/omnia-cli/tests/release_examples.rs` and against the packaged binaries by
`scripts/release_smoke.py`: it opens with no broken part or symbol references, passes ERC with
no diagnostics, and simulates on both `RIS-C` and `ngspice` to the value below.

| File | Circuit | Run | Expected result |
| --- | --- | --- | --- |
| `resistor-bridge.omnia` | 10 V source across a 1k/2k divider and a 3k/4k divider (`STC-lin-01`, the first-boot self-test circuit) | `DC OP` | `vdiv` = 6.667 V (10 V × 2/3) |
| `rc-lowpass.omnia` | 1 V AC source driving R1 = 1 kΩ and C1 = 159.15 nF | `AC Sweep` | −3 dB at 1 kHz on `OUT` |
| `wien-bridge-oscillator.omnia` | Op-amp Wien bridge oscillator, R = 10 kΩ, C = 22 nF, diode amplitude stabilisation, with an Oscilloscope (`XSC1`) on `OUT` and `N+` (`STC-wien-01`) | `Transient` | About 720 Hz steady oscillation on `OUT` after start-up |

`resistor-bridge.omnia` is byte-identical to the `STC-lin-01` fixture in
`crates/omnia-app/src/sim/selftest.rs`, `wien-bridge-oscillator.omnia` to
`tests/golden/sim/wien-oscillator-live.ron`, and `rc-lowpass.omnia` to the output of the
`Catalog::builtin()` builder in `release_examples.rs`. Change those sources, not these copies.
