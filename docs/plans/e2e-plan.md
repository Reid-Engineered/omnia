# End-to-end verification harness

Stage 5 verification plan · [Implementation roadmap](e2e-roadmap.md) · [Product roadmap](../../ROADMAP.md)

Unit and widget tests can pass while the assembled desktop application has dead controls,
fixed simulation ranges, or display paths that only work for bundled examples. This plan
defines an end-to-end verification harness that drives the real `Shell`, `Workspace`,
simulation engines, persistence layer, and packaged binaries with varied inputs and
independent mathematical expectations.

## VD1 · Scope and boundaries

This plan complements—and does not replace—the [electrical accuracy plan](accuracy-plan.md)
(`EA*`), the [UI plan](ui-plan.md) (`U*`), and the [release plan](../release-plan.md) (`RC*`).
`accuracy-plan.md` owns solver mathematics, physical conservation laws, and model validation.
This plan owns proving that the **assembled user-facing application** faithfully routes every
control, passes user edits to the real engines, and surfaces non-hardcoded, mutually consistent
outputs across the GUI, floating instruments, exports, and CLI.

| Layer | Where it runs | What it proves |
| --- | --- | --- |
| 1. Real-shell action sweep | In-process (`#[gpui::test]`), every PR | Every entry in `ACTIONS` has a declared effect or is intentionally disabled; no enabled control is dead (`VINV1`, `VINV2`). |
| 2. Seeded user journeys | In-process (`#[gpui::test]`), every PR + nightly | Simulated mouse, keyboard, menu, and dialog flows on the real `Shell` and real engines (`RIS-C` and `ngspice`) compute varied, non-hardcoded results across Results, instruments, CSV, disk, and CLI (`VINV3`, `VINV4`). |
| 3. Packaged app E2E | Windows E2E workflow (`scripts/windows-e2e/gui_e2e.py`) | The installed `.msi`/`.zip` package passes real assertions (no unconditional passes), simulates a freshly generated seeded circuit as well as bundled examples, and matches `omnia` CLI inspection (`VTC8`). |

**No test doubles in E2E targets.** Layer 1 and Layer 2 suites run against the real `Shell`,
real `Workspace`, real `SheetCanvas`, and real simulation engines. They must not install
action spies, mock or stub `SimEngine` implementations, or `SelfTestOverride`.

## VD2 · Action completeness contract

`crates/omnia-app/src/actions.rs` defines the single action registry (`ACTIONS`, `UD3`,
`UINV3`). Existing `UINV5` tests prove that *disabled* actions do nothing; they do not prove
that *enabled* actions do something in production, and `crates/omnia-app/tests/focus.rs`
registers spy handlers that mask missing production handlers.

Layer 1 (`crates/omnia-app/tests/e2e_action_sweep.rs`) iterates over every `ActionSpec` in
`ACTIONS` against the real `Shell`:

1. **Exhaustive accounting (`VINV1`).** Every `spec.id` in `ACTIONS` must appear in the
   harness's action contract table with either:
   - `IntentionallyDisabled` (verified `(spec.enabled)(&state) == false` across reachable
     states and verified no-op when dispatched), or
   - `EnabledContract` naming the reachable setup state where `(spec.enabled)(&state)` is
     true, the dispatch path (with realistic focus/selection/prompts), and the concrete
     post-condition that must change (document revision or part/wire/selection counts,
     undo/redo stack, camera zoom or origin, active canvas tool, dock visibility, floating
     instrument frame or placement mode, modal open state, active theme, active screen or
     tab, file prompt / written file, simulation phase / analysis / engine, agent
     auto-approve flag, or quit request).
   Adding an action to `ACTIONS` without updating the contract table fails the test.
2. **Real handler liveness (`VINV2`).** Dispatching an enabled action through the real
   `Shell` must satisfy its declared post-condition without spies or synthetic state
   overrides.
3. **Dynamic actions.** Parameterised actions (`OpenRecent`, `PlacePart`) and menu/toolbar
   reachability are exercised alongside the static `ACTIONS` slice.

## VD3 · Anti-hardcoding and oracle rules

To ensure Omnia is computing real results from the user's schematic rather than returning
hardcoded fixtures or stale outputs:

1. **Independent oracle.** The harness computes expected electrical values directly from the
   generated circuit parameters using standalone formulas (e.g., exact divider ratios,
   analytic RC transfer functions `H(jω) = 1 / (1 + jωRC)`, and analytic RC step responses
   `V(t) = V0 · (1 − exp(−t / RC))`). It never calls Omnia's parsers, lowering, solver, or
   measurement helpers to derive expected answers.
2. **Seeded input generation.** Component values (across realistic decades), part
   designators, schematic placement coordinates, and temporary file paths are generated
   deterministically from a printed `u64` seed. PR runs execute a fixed seed list; nightly
   runs generate fresh seeds and print the exact replay environment variable
   (`OMNIA_E2E_SEED=<u64>`).
3. **Perturbation and invariance (`VINV3`).**
   - *Sensitivity:* editing a component parameter (e.g., doubling a resistor or changing
     source voltage) and re-running must move every visible output to the new independently
     computed value.
   - *Invariance:* renaming a part designator, moving a part without breaking connectivity,
     or saving and reopening the `.omnia` file must preserve the electrical reading within
     `VK1`.
   - *Staleness:* editing a circuit after a completed run must mark `ResultsPanel` stale
     until a fresh run completes.
4. **Cross-surface agreement (`VINV4`).** For the same schematic and analysis settings,
   `ResultsPanel` readings, the active floating instrument (`XMM1`, `XBP1`, or `XSC1`),
   exported CSV data, and `omnia` CLI simulation output must all agree with the independent
   oracle and with each other within `VK1`.

## VD4 · Fault-injection sensitivity proof

A verification suite that never fails when the product breaks gives false confidence. Layer 2
includes a dedicated sensitivity suite (`VTC6`) using test-only harness faults (never compiled
into shipping binaries) that injects one fault at a time and asserts the harness fails on the
designated check:

| Injected fault | Must be caught by |
| --- | --- |
| Dead action handler (action no-ops on real `Shell`) | `VTC1` action sweep |
| Constant / hardcoded reading ignoring parameter edits | `VTC2` sensitivity perturbation |
| Stale result retained after document edit | `VTC4` staleness assertion |
| Scale/unit corruption between Results and CSV export | `VTC2` / `VTC3` cross-surface check |
| Fixed defect left in the `xfail` manifest | `VINV5` unexpected-pass check |

## VD5 · Packaged Windows E2E hardening

`scripts/windows-e2e/gui_e2e.py` (added in `#401`) drives the installed `.msi` and unpacked
`.zip` builds on Windows. Audit at `caa60c11` found three weaknesses that `V4.1` fixes:

1. **No unconditional passes or silent OCR downgrades.**
   - `first-boot`: unreadable setup/self-test text must fail rather than log `"note"`.
   - `first-boot-accept`: sending Enter must assert that the app actually leaves First Boot
     (transitions to Home and writes `prefs.ron`) rather than recording `"pass"` unconditionally.
   - `place-and-wire`: must require both part placement and a real wiring signal rather than
     passing on `parts >= 2` alone.
2. **Fresh seeded circuit in the packaged GUI.** Alongside the bundled examples
   (`rc-lowpass.omnia`, `resistor-bridge.omnia`, `wien-bridge-oscillator.omnia`), generate a
   fresh seeded resistor-divider `.omnia` file with values distinct from the bundled `6.67 V`
   example, open it in the installed GUI, run DC OP, and assert that `OP & Measures` OCR
   matches the freshly computed voltage.
3. **CLI cross-check.** Run the packaged `omnia.exe` CLI against the generated and
   GUI-saved files to verify connectivity and simulation agreement outside the GUI process.

## VD6 · Known-failures (`xfail`) manifest

Defects discovered by the E2E harness before their fix PRs merge are tracked in a typed
`KNOWN_FAILURES` manifest inside the harness rather than skipping tests or loosening assertions
(AGENTS.md Hard Rule 2).

- Every entry records: `id`, `target` (action or journey id), `expected_reason`, and a
  tracking reference (issue or roadmap task).
- Every `xfail` check still executes in full.
- If the check fails with the documented defect, the suite records it as `xfail` and stays
  green.
- If the check **passes** while still listed in `KNOWN_FAILURES`, the suite **fails**
  (`VINV5`), ensuring stale `xfail` entries are removed in the same PR that fixes the defect.

Initial defects identified at `caa60c11`:

| Entry | Surface | Observed defect | Tracking |
| --- | --- | --- | --- |
| `xfail.view.fullscreen` | `view.fullscreen` (`ToggleFullScreen`) | Enabled (`always`), toolbar + View menu + `F11`, but no production `on_action` handler in `Shell` or `Workspace`. | `VQ2` |
| `xfail.view.zoom_area` | `view.zoom_area` (`ZoomArea`) | Enabled (`ready_doc`), toolbar + View menu, but no production `on_action` handler in `Shell` or `Workspace`. | `VQ2` |
| `xfail.sim.fixed_analysis` | `crates/omnia-app/src/sim/controller.rs` (`analysis_spec_for`) | Transient (`20 µs` / `40 ms`), AC (`10 Hz–100 kHz`, 10 pts/dec), and DC sweep (`0–5 V`, first `V*`) are hardcoded constants with no user-editable settings UI. | `VQ1` |

## VK1 · Constants and tolerances

| ID | Value | Meaning |
| --- | --- | --- |
| `VK1.1` | `3` fixed seeds on PRs (`0x0E2E_0001`, `0x0E2E_0002`, `0x0E2E_0003`) | Deterministic PR journey coverage per scenario. |
| `VK1.2` | `10` fresh seeds per nightly run | Nightly randomized-seed campaign; replayable via `OMNIA_E2E_SEED=<u64>`. |
| `VK1.3` | `1e-3` relative or `1e-4` V / `1e-6` A absolute (plus display rounding allowance for formatted UI strings) | Cross-surface and oracle agreement for linear DC/AC/transient journeys (solver precision itself is governed by `EAK1`). |
| `VK1.4` | `15 s` per in-process journey run | Bounded wait for real engine completion so stalled runs fail cleanly instead of hanging CI. |
| `VK1.5` | `OMNIA_E2E_REQUIRE_NGSPICE=1` | When set, missing `libngspice` fails instead of reporting `ngspice` unexercised. |

## Invariants

| ID | Statement |
| --- | --- |
| `VINV1` | Every `ActionSpec` in `ACTIONS` has an explicit contract entry in `e2e_action_sweep.rs`; adding an action without a contract fails compilation or test execution. |
| `VINV2` | Every enabled action in `ACTIONS` (outside active `KNOWN_FAILURES`) produces its declared observable effect on the real `Shell` without spy handlers, fake engines, or `SelfTestOverride`. |
| `VINV3` | Changing a circuit parameter changes the reported electrical output to the independently calculated target; renaming, moving (topology-preserving), or save/reopen preserves it. |
| `VINV4` | For a given circuit and analysis, `ResultsPanel`, floating instruments, CSV export, and `omnia` CLI agree with the independent oracle and with each other within `VK1.3`. |
| `VINV5` | Every `KNOWN_FAILURES` entry executes; an entry that unexpectedly passes fails the test run. |
| `VINV6` | Each designated fault in `VD4` causes the E2E suite to fail on its target assertion. |

## Acceptance scenarios

| ID | Scenario |
| --- | --- |
| `VTC1` | **Real-shell action sweep:** Every entry in `ACTIONS` (currently 63, plus dynamic `OpenRecent` and `PlacePart`) is exercised against the real `Shell`. Disabled actions change nothing; enabled actions cause their declared effect; `view.fullscreen` and `view.zoom_area` are caught and tracked via `KNOWN_FAILURES`. |
| `VTC2` | **Seeded DC divider journey:** Build/open a seeded resistor divider, run DC OP on `RIS-C` (and `ngspice` when available), verify `ResultsPanel`, `XMM1`, CSV export, and `omnia` CLI match the independent analytic voltage, then double `R2` (sensitivity), rename/move a resistor (invariance), and re-verify. |
| `VTC3` | **Seeded RC low-pass AC journey:** Generate a seeded RC filter whose `-3 dB` frequency lies inside the supported sweep range, run AC Sweep, verify `ResultsPanel`, `XBP1`, CSV, and CLI match `H(jω)` across frequencies, and verify changing `R` or `C` shifts the `-3 dB` frequency as predicted. |
| `VTC4` | **Seeded RC transient journey:** Generate a seeded RC step circuit, run Transient, verify `ResultsPanel`, `XSC1`, and CSV match `V0·(1 − exp(−t/RC))`, exercise Pause/Resume/Stop, and verify editing the schematic marks Results stale. |
| `VTC5` | **File lifecycle & recovery journey:** Create, edit, undo/redo, save to a seeded path, verify dirty-close guard, close, reopen, and verify crash recovery restores unsaved seeded edits intact. |
| `VTC6` | **Fault-injection proof:** Inject dead handler, hardcoded constant reading, stale result, CSV scale corruption, and stale `xfail` entry; prove each fails its designated E2E assertion. |
| `VTC7` | **Nightly randomized campaign:** Run `VK1.2` fresh seeds in CI, log seeds and replay commands, and prove `OMNIA_E2E_SEED` reproduces any seed deterministically. |
| `VTC8` | **Hardened Windows packaged E2E:** Run `gui_e2e.py` with strict first-boot assertions, a freshly generated seeded circuit alongside bundled examples, wiring verification, and `omnia.exe` CLI cross-checks. |

## Open questions with defaults

- **`VQ1` · Editable analysis settings in `0.1.0`.** `crates/omnia-app/src/sim/controller.rs`
  currently fixes Transient (`20 µs / 40 ms`), AC Sweep (`10 Hz–100 kHz`, 10 pts/dec), and
  DC Sweep (`0–5 V`, first `V*`). **Default (recommended):** add editable analysis settings
  before `0.1.0` so users can simulate circuits outside those fixed ranges; until implemented,
  keep `xfail.sim.fixed_analysis` in `VD6` and constrain `VTC3`/`VTC4` seeds to the supported
  window while flagging out-of-range settings as an open gap. Awaits owner decision at `HV1`.
- **`VQ2` · Dead controls `view.fullscreen` and `view.zoom_area`.** **Default:** track both in
  `KNOWN_FAILURES` during `V1.1`, then either implement their production handlers or set them
  `enabled: never` before `0.1.0` so zero enabled controls are dead at release. Awaits owner
  decision at `HV1`.
- **`VQ3` · Nightly seed count and retention.** **Default:** `10` fresh seeds per nightly run
  (`VK1.2`) with 14-day artifact retention on failure. Awaits owner review at `HV1`.
