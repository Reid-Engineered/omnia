# End-to-end verification implementation roadmap

Stage 5 verification for the [E2E verification plan](e2e-plan.md). Follow [AGENTS.md](../../AGENTS.md).
One worktree and PR per task. Each task owns its status, final log entry, and any plan updates
needed to keep `e2e-plan.md` true. Start only after every dependency is `done` and merged and
any intervening human checkpoint is signed.

## Dispatch graph

```mermaid
flowchart TD
  V01["V0.1 · Plan"]
  V11["V1.1 · Action sweep"]
  V01 --> V11
  V21["V2.1 · Journey driver & DC"]
  V11 --> V21
  V22["V2.2 · AC, transient & instruments"]
  V21 --> V22
  V23["V2.3 · Save, undo & recovery"]
  V21 --> V23
  V31["V3.1 · Fault injection & nightly"]
  V22 --> V31
  V23 --> V31
  V41["V4.1 · Windows E2E hardening"]
  V21 --> V41
  V31 --> HV1{"HV1 · Approve E2E gates & scope"}
  V41 --> HV1
  classDef gate fill:#fff1ce,stroke:#915607,color:#462800
  class HV1 gate
```

## Human checkpoints

Set the producer to `needs-human → HVn` when evidence is ready. Only a dated owner decision
closes a checkpoint.

| ID | Producer | Owner decision |
| --- | --- | --- |
| HV1 | V3.1, V4.1 | Confirm `VQ1`–`VQ3` (editable analysis settings in `0.1.0`, dead-control resolution, nightly schedule) and approve enabling release-blocking E2E gates. |

## Milestone V0 — Plan and contracts

### V0.1 Write the E2E verification plan and roadmap · done

Define the three-layer E2E architecture, anti-hardcoding oracles, fault-injection proof,
`xfail` manifest policy, and Windows packaged E2E hardening tasks.

- Lane: docs · Depends: none · Read: ROADMAP.md Stage 5, docs/release-plan.md, docs/plans/ui-plan.md UD3, docs/plans/accuracy-plan.md EAD1
- Owns: `docs/plans/e2e-plan.md`, `docs/plans/e2e-roadmap.md`, `AGENTS.md`, `ROADMAP.md`, `.github/wiki/build_wiki.py`
- Done when: The wiki builder parses every task and checkpoint cleanly (`python3 -m unittest discover -s .github/wiki`), and the graph matches the prerequisites.

## Milestone V1 — Real-shell action completeness

### V1.1 Build the real-Shell action sweep and xfail manifest · done

Exercise every `ActionSpec` in `ACTIONS` (plus dynamic `OpenRecent` and `PlacePart`) against
the real `Shell` without spy handlers, fake engines, or `SelfTestOverride`.

- Lane: app · Depends: V0.1 · Read: VD1–2, VD6, VINV1–2, VINV5, VTC1, crates/omnia-app/src/actions.rs, crates/omnia-app/src/shell.rs, crates/omnia-app/src/workspace.rs
- Owns: `crates/omnia-app/tests/e2e_action_sweep.rs`
- Done when: Every entry in `ACTIONS` has an explicit contract (`VINV1`); every enabled action (outside `KNOWN_FAILURES`) produces its declared real-Shell effect (`VINV2`); disabled actions change nothing; `view.fullscreen` and `view.zoom_area` are caught and tracked in `KNOWN_FAILURES` with an unexpected-pass guard (`VINV5`); and standard workspace checks pass.

## Milestone V2 — Seeded user journeys

### V2.1 Build the journey driver and seeded DC divider journey · todo

Build a reusable real-Shell journey driver with deterministic seed generation, independent
analytic oracles, and the full DC resistor-divider user journey (`VTC2`).

- Lane: app · Depends: V1.1 · Read: VD1, VD3, VK1, VINV3–4, VTC2, crates/omnia-app/tests/sim_gate_s3.rs
- Owns: `crates/omnia-app/tests/e2e_common/mod.rs`, `crates/omnia-app/tests/e2e_dc_journey.rs`
- Done when: `VTC2` runs across `VK1.1` fixed seeds on `RIS-C` (and `ngspice` when present), checks `ResultsPanel`, `XMM1`, CSV export, and `omnia` CLI against the independent divider formula, and proves parameter sensitivity and rename/move invariance (`VINV3`, `VINV4`).

### V2.2 Add seeded RC AC, transient, and instrument journeys · todo

Extend the journey driver to AC sweep (`XBP1`) and transient step (`XSC1`) circuits with
independent complex transfer-function and exponential-step oracles (`VTC3`, `VTC4`).

- Lane: app · Depends: V2.1 · Read: VD3, VK1, VINV3–4, VTC3–4, VQ1
- Owns: `crates/omnia-app/tests/e2e_dynamic_journeys.rs`
- Done when: `VTC3` and `VTC4` pass across `VK1.1` seeds, verify Results, `XBP1`/`XSC1`, CSV, and CLI agreement, verify parameter perturbation shifts `-3 dB` cutoff and time constant as predicted, and verify Pause/Resume/Stop and post-edit Results staleness.

### V2.3 Add save, reopen, undo, and recovery journeys · todo

Exercise full document lifecycle flows through the real `Shell` with seeded circuits and
temporary paths (`VTC5`).

- Lane: app · Depends: V2.1 · Read: VD1, VD3, VINV3, VTC5, docs/plans/ui-plan.md UD7–9
- Owns: `crates/omnia-app/tests/e2e_lifecycle_journey.rs`
- Done when: Creating, editing, undoing/redoing, saving, dirty-close guarding, reopening, and crash-recovering a seeded schematic all preserve circuit structure and post-reopen simulation results.

## Milestone V3 — Anti-hardcoding proof and nightly campaign

### V3.1 Prove fault detection and add nightly seeded workflow · todo

Add test-only fault-injection proofs (`VTC6`) and the scheduled nightly randomized-seed
workflow with replay reporting (`VTC7`).

- Lane: ci · Depends: V2.2, V2.3 · Read: VD4, VK1, VINV5–6, VTC6–7, VQ3
- Owns: `crates/omnia-app/tests/e2e_fault_injection.rs`, `.github/workflows/e2e-nightly.yml`
- Done when: All five `VD4` faults fail their designated assertions (`VINV6`), `OMNIA_E2E_SEED` deterministically replays any seed, and the nightly workflow runs `VK1.2` fresh seeds and uploads failure artifacts.

## Milestone V4 — Packaged Windows E2E hardening

### V4.1 Harden Windows packaged E2E with seeded circuits and CLI cross-checks · todo

Tighten `scripts/windows-e2e/gui_e2e.py` and `.github/workflows/windows-e2e.yml` to remove
unconditional passes, simulate a freshly generated seeded circuit, and cross-check saved
files and simulation results with `omnia.exe` (`VTC8`).

- Lane: release · Depends: V2.1 · Read: VD5, VTC8, scripts/windows-e2e/gui_e2e.py, .github/workflows/windows-e2e.yml
- Owns: `scripts/windows-e2e/gui_e2e.py`, `.github/workflows/windows-e2e.yml`
- Done when: First-boot OCR and transition assertions can fail genuinely, `place-and-wire` asserts real connectivity, a freshly generated seeded divider is simulated and verified in the packaged GUI against its computed voltage, and `omnia.exe` cross-checks the saved output.

## Log

Append one entry per finished task. Newest last.

```
<date> <task id> <status> — what was done
```

2026-12-27 V0.1 done — Wrote `docs/plans/e2e-plan.md` and `docs/plans/e2e-roadmap.md` (`VD1`–`VD6`, `VK1`, `VINV1`–`VINV6`, `VTC1`–`VTC8`, `VQ1`–`VQ3`, `HV1`) and registered the `V` prefix in `AGENTS.md`, `ROADMAP.md`, and `.github/wiki/build_wiki.py`. Recorded three initial findings from `caa60c11` (`view.fullscreen`, `view.zoom_area`, and fixed analysis settings in `sim/controller.rs`).

2026-12-27 V1.1 done — Added `crates/omnia-app/tests/e2e_action_sweep.rs` (`VINV1`, `VINV2`, `VINV5`, `VTC1`) exercising all 63 `ACTIONS` entries (60 enabled + 3 intentionally disabled) plus dynamic `PlacePart`, `OpenRecent`, and placed-instrument open on the real `Shell` with no spies, fake engines, or `SelfTestOverride`. Confirmed 58 enabled actions satisfy their production post-conditions and `view.zoom_area` and `view.fullscreen` fail on real `Shell` as tracked in `KNOWN_FAILURES` with an unexpected-pass guard (`VINV5`).
