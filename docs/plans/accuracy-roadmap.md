# Electrical accuracy implementation roadmap

Stage 3 verification for the [accuracy plan](accuracy-plan.md). Follow [AGENTS.md](../../AGENTS.md).
One worktree and PR per task. Each task owns its status, final log entry and necessary
plan corrections. Start only after every dependency is done and merged and every
intervening owner checkpoint is signed. Keep blocked work visible.

## Dispatch graph

Arrows show prerequisites. Completed simulation prerequisites S2.1, S2.2, S3.2–S3.6 and
S4.1 are listed in Depends below. EA0.2 is the first implementation task.

```mermaid
flowchart TD
  EA01["EA0.1 · Plan"]
  EA02["EA0.2 · Case contracts"]
  EA01 --> EA02
  EA03["EA0.3 · Runner"]
  EA02 --> EA03
  EA11["EA1.1 · Linear truth"]
  EA02 --> EA11
  EA12["EA1.2 · Dynamic truth"]
  EA02 --> EA12
  EA13["EA1.3 · Device decks"]
  EA03 --> EA13
  EA21["EA2.1 · Conservation"]
  EA03 --> EA21
  EA11 --> EA21
  EA12 --> EA21
  EA22["EA2.2 · Fault controls"]
  EA21 --> EA22
  EA31["EA3.1 · Generation"]
  EA03 --> EA31
  EA11 --> EA31
  EA32["EA3.2 · Transformations"]
  EA31 --> EA32
  EA21 --> EA32
  EA41["EA4.1 · Refinement"]
  EA13 --> EA41
  EA21 --> EA41
  EA51["EA5.1 · Instruments"]
  EA03 --> EA51
  EA12 --> EA51
  EA52["EA5.2 · Public outputs"]
  EA51 --> EA52
  EA61["EA6.1 · Source review"]
  EA02 --> EA61
  EA61 --> HX1{"HX1 · Approve sources"}
  HX1 --> EA62["EA6.2 · Normalize curves"]
  EA62 --> EA63["EA6.3 · Component sweeps"]
  EA13 --> EA63
  EA62 --> EA64["EA6.4 · Published circuits"]
  EA12 --> EA64
  EA03 --> EA64
  EA63 --> EA65["EA6.5 · Model coverage"]
  EA64 --> EA65
  EA65 --> HX2{"HX2 · Approve claims"}
  EA71["EA7.1 · Mutation matrix"]
  EA22 --> EA71
  EA32 --> EA71
  EA41 --> EA71
  EA52 --> EA71
  EA72["EA7.2 · Cost study"]
  EA72 --> HX3{"HX3 · Approve schedule"}
  EA71 --> EA72
  EA73["EA7.3 · Release gate"]
  HX3 --> EA73
  classDef gate fill:#fff1ce,stroke:#915607,color:#462800
  class HX3,HX2,HX1 gate
```

### Suggested assignments

| Lane | After EA0.2 | As dependencies merge |
| --- | --- | --- |
| Runtime | EA0.3 | EA1.3 then EA4.1 |
| References | EA1.1 and EA1.2 in parallel | EA2.1 then EA2.2 |
| Generated cases | Prepare after EA0.3 and EA1.1 | EA3.1 then EA3.2 |
| Instruments | Wait for runner and dynamic references | EA5.1 then EA5.2 |
| References and models | EA6.1 then EA6.2 after HX1 | EA6.3 and EA6.4 in parallel once their inputs merge, then EA6.5 |
| Integration | Wait for all four inputs to EA7.1 | EA7.1 then EA7.2 and approved EA7.3 |

No round barrier. EA0.2 owns shared declarations and manifests. Serialize shared
edits, rebase before merge and preserve all log entries. Paths starting with
`src/`, `tests/` or `fixtures/` below are relative to `tests/sim/` except explicit
`tests/sim/` paths. Resolve SD, SK, SB and S task ids in the [simulation plan](sim-plan.md)
and [roadmap](sim-roadmap.md), PD ids in the [parts plan](parts-plan.md).

Each task adding fixtures after EA0.2 owns a local `budgets.toml` beside those
fixtures. For tasks without a fixture directory use `fixtures/accuracy/<task-id>/`.
Apply EAK1 before the first run and include every applicable budget digest in
the report. Local budgets cannot relax existing limits.

## Human checkpoints

Set the producer to `needs-human → HXn` when evidence is ready. Only a dated owner
decision closes it. Rejection blocks the affected path pending revision.

| ID | Producer | Owner decision |
| --- | --- | --- |
| HX1 | EA6.1 | Review source independence, permitted reuse, attribution, proposed evidence tiers and documented gaps before extraction. |
| HX2 | EA6.5 | Record gaps and approve only the claims supported by each source, model revision and tested range. |
| HX3 | EA7.2 | Approve measured schedules, storage and enforcement before enabling CI gates. |

## Milestone EA0 — Define and replay cases

### EA0.1 Write the verification contract · done

Define the evidence for each accuracy claim and the order in which teams can build it.

- Lane: docs · Depends: none · Read: ROADMAP.md Stage 3, sim-plan.md SB7, parts-plan.md PD5–6
- Owns: accuracy-plan.md, accuracy-roadmap.md, ROADMAP.md, AGENTS.md, .github/wiki/build_wiki.py
- Done when: The wiki parses every task and the graph matches the prerequisites.

### EA0.2 Freeze the case format and error budgets · done

Define typed cases, profiles, reference provenance, trace and verdict interfaces. Reserve module paths for parallel work and review numerical dependencies.

- Lane: core · Depends: EA0.1, S2.1, S2.2 · Read: EAD1–2, EAK1, EAQ1, SK2, SK4–5
- Owns: tests/sim/{Cargo.toml,src/lib.rs,src/accuracy/mod.rs,src/accuracy/case.rs,fixtures/accuracy/budgets.toml}, src/accuracy/{runner,report,replay,linear,dynamic,conservation,mutations,generate,transform,refine,reference}.rs (placeholders), Cargo.lock, THIRD_PARTY.md
- Done when: Hand calculations justify per-method and profile limits for EATC1–7. Reject altered anchor inputs or results. Declare all planned modules with buildable placeholders, including reference.rs. Each downstream owner fills its placeholder after merge. Reject missing units, bounds, duplicate ids and unmapped terminals. Existing parity still passes.

### EA0.3 Run both profiles and replay evidence · todo

Implement quick and replay commands, document construction, engine dispatch and machine-readable artifacts.

- Lane: core · Depends: EA0.2 · Read: EAD2, EAD4–5, SD5–7, SD13
- Owns: src/accuracy/{runner,report,replay}.rs, xtask/src/{main,accuracy}.rs, xtask/Cargo.toml, Cargo.lock
- Done when: Replay reproduces a signed EATC1 result and a deliberate mismatch. Verify budget digests and record the earlier budget commit per EAK1. Missing workers, incomplete axes, NaN and stale runs cannot pass.

## Milestone EA1 — Establish independent references

### EA1.1 Build independent linear references · todo

Derive rational node voltages and currents from original terminals. Cover bridges, loading, sources and sweeps.

- Lane: math · Depends: EA0.2 · Read: EAD2, EAK1, EATC1, PD6
- Owns: src/accuracy/linear.rs, fixtures/accuracy/linear/
- Done when: Hand anchors agree exactly before conversion. Tests detect polarity and scale faults without invoking either solver.

### EA1.2 Calculate AC and time responses · todo

Evaluate complex transfer functions and transient solutions independently with bounded error.

- Lane: math · Depends: EA0.2 · Read: EAD3, EATC2–3
- Owns: src/accuracy/dynamic.rs, fixtures/accuracy/dynamic/
- Done when: RC anchors, RL continuity, RLC damping regimes and LC energy have reviewed traces and event windows.

### EA1.3 Audit models and terminal mapping · todo

Author separate decks and load-line checks for the nonlinear fixtures. Compare model cards and terminal ordering.

- Lane: models · Depends: EA0.3 · Read: EAD2, EATC4, PD5, PD9, SD3
- Owns: fixtures/accuracy/devices/, tests/device_accuracy.rs
- Done when: Each family runs on both engines. A pin swap and incorrect model revision fail. Report parity-only regions explicitly.

## Milestone EA2 — Enforce physical laws

### EA2.1 Check currents, voltages and energy · todo

Run the analytical corpus in both profiles with node, loop, power and integrated energy checks.

- Lane: physics · Depends: EA0.3, EA1.1, EA1.2 · Read: EAINV1–3, EATC1–3, SD10
- Owns: src/accuracy/conservation.rs, tests/physical_laws.rs
- Done when: Report maximum residual and its location for each law. Injected current loss and energy creation fail. Unobservable terms appear as gaps.

### EA2.2 Prove the suite catches shared faults · todo

Implement isolated injection and paired clean controls for component value, branch, sign and shared capacitance faults.

- Lane: sensitivity · Depends: EA2.1 · Read: EAD4, EATC1–2
- Owns: src/accuracy/mutations.rs, tests/fault_controls.rs, fixtures/accuracy/faults.toml
- Done when: Mutate only the EATC2 command to 1 mF. Case, anchor and reference hashes stay fixed. Both engines receive the same bad capacitor. Independent waveform and identity checks fail even if parity passes. Every initial fault activates and is detected.

## Milestone EA3 — Generate equivalent circuits

### EA3.1 Generate and shrink seeded circuits · todo

Stratify valid grounded networks by topology, conditioning and parameter decade. Keep invalid examples separate.

- Lane: generation · Depends: EA0.3, EA1.1 · Read: EAD4, EATC5, SD8, SK12
- Owns: src/accuracy/generate.rs, tests/generated_accuracy.rs, fixtures/accuracy/seeds/
- Done when: Serial and sharded runs yield identical case hashes. Shrinking preserves the failed assertion and produces a replayable document.

### EA3.2 Test equivalent circuits and edits · todo

Pair generated cases with electrically equivalent edits and known scaling transformations. Run conservation checks on both.

- Lane: generation · Depends: EA3.1, EA2.1 · Read: EATC5, EAINV1–2, SD7, SD10
- Owns: src/accuracy/transform.rs, tests/equivalence.rs
- Done when: Every EATC5 relation has a passing pair and a broken counterexample. Invalid transformations are excluded by checked preconditions.

## Milestone EA4 — Find numerical limits

### EA4.1 Stress the numerical limits · todo

Run the EAINV4 ladder with separate adaptive and fixed-step criteria and classify ill-conditioned, discontinuous and invalid cases separately.

- Lane: numerics · Depends: EA1.3, EA2.1 · Read: EAINV3–4, EATC4, EATC6, SD13
- Owns: src/accuracy/refine.rs, tests/numerical_stress.rs, fixtures/accuracy/stress/
- Done when: Report achieved resolution, method-specific LC drift and worst points for both engines. A smaller output interval alone cannot pass refinement. A missed pulse and false success on an invalid circuit fail.

## Milestone EA5 — Verify user-visible values

### EA5.1 Verify the readings users see · todo

Feed known samples and solved circuits through supported meters, scope, Bode and Results. Check display rounding and signal identity.

- Lane: instruments · Depends: EA0.3, EA1.2, S3.2, S3.3, S3.4, S3.5, S3.6 · Read: EATC7, SD4, SD10–11
- Owns: tests/instrument_accuracy.rs, fixtures/accuracy/instruments/, crates/omnia-app/{Cargo.toml,tests/accuracy.rs}, .config/nextest.toml, .github/workflows/ci.yml (window test registration only)
- Done when: Require headless checks of signed readings, RMS modes, timing, gain, phase and prefixes in CI. Register the window target with `harness = false`, exclude it from nextest discovery and include it in the CI window and golden suites step in this PR. Separately exercise rounding and presentation in an auto-closing window on a graphical host. Report unsupported modes and unverified display coverage explicitly.

### EA5.2 Compare exported and agent results · todo

Follow a known circuit through supported tool and export paths, then change it and rerun.

- Lane: interfaces · Depends: EA5.1, S4.1 · Read: EATC7, SD14, EAD4
- Owns: crates/omnia-agent/tests/accuracy.rs, crates/omnia-cli/tests/accuracy.rs, tests/export_accuracy.rs
- Done when: Assert units, precision, axes, run identity and completeness against independent fixtures. Old results and clipped exports fail.

## Milestone EA6 — Validate models against published references

Use existing datasets and datasheets throughout. No task requires lab equipment or
original measurements. EA6 and EA7 can finish independently. Until HX2, EA7 reports
model coverage as unverified. EA6.2 commits EAK1 budgets under the relevant
reference directories before generating predictions. For either missing series,
EA6.3 and EA6.4 run the corresponding checks with HX1-approved synthetic controls
and report the empirical verdict as unverified. EA6.5 must preserve those gaps.

### EA6.1 Review sources and redistribution rights · todo

Identify published diode data and an experimentally measured RC response. Classify each series and trace its origin independently of the model under test.

- Lane: evidence · Depends: EA0.2 · Read: EAD6, EAQ3, EATC8, PD9
- Owns: fixtures/reference/{catalog.toml,README.md}, docs/measurements/EA6.1.md, THIRD_PARTY.md
- Done when: For each example pin citations, conditions, permitted reuse, attribution and tiers or document the search and gap. Request HX1 even if only C/D data or synthetic controls are available.

### EA6.2 Extract and normalize reference curves · todo

Convert approved tables and plots to signed SI series. Preserve extraction settings, calibration points and uncertainty separately from the source measurements.

- Lane: evidence · Depends: EA6.1 · Read: HX1 decision, EAD6, EATC8, EAK1
- Owns: scripts/accuracy/reference/, fixtures/reference/{diodes,circuits}/, src/accuracy/reference.rs, tests/reference_data.rs
- Done when: All approved datasets and labeled controls for gaps load offline with matching hashes and independent check points. Tests reject wrong units, log-axis mistakes, ambiguous series, unapproved data and overlapping fit and validation sets.

### EA6.3 Automate component characterization · todo

Sweep the generic signal diode as a class comparison only on both engines at the published bias and temperature. Check the forward curve over the documented current range.

- Lane: models · Depends: EA6.2, EA1.3 · Read: EAD2, EAD6, EATC4, EATC8, PD11
- Owns: tests/component_characterization.rs, fixtures/accuracy/characterization/
- Done when: Each point reports signed error, uncertainty, tier and verdict. Tests distinguish typical curves from guaranteed limits and reject a mismatched temperature or a part-specific claim. Use neutral ids and names per PD11.

### EA6.4 Replay published circuit experiments · todo

Reconstruct the published RC experiment through document commands. Match drive, loading and observation conditions and compare each engine with measured points and the independent analytical response.

- Lane: circuits · Depends: EA6.2, EA1.2, EA0.3 · Read: EAD2–3, EAD6, EATC3, EATC8
- Owns: tests/published_circuits.rs, fixtures/accuracy/published/
- Done when: Offline replay reproduces separate numerical and experimental verdicts. A changed load is detected. Missing uncertainty yields no measured pass and simulated data cannot qualify as experimental.

### EA6.5 Publish model accuracy and validated ranges · todo

Combine the two reports by evidence tier, engine, source revision, model hash and operating region. Show failed, inconclusive and untested regions.

- Lane: evidence · Depends: EA6.3, EA6.4 · Read: EAD6, EAQ3, EATC8
- Owns: scripts/accuracy/model_report/, docs/measurements/EA6.5.md, docs/measurements/EA6.5/
- Done when: Offline regeneration reproduces both reports and detects stale inputs. Each claim links to its source, conditions and uncertainty. Request HX2 for the supported ranges only.

## Milestone EA7 — Qualify and enforce the suite

### EA7.1 Complete fault coverage and regressions · todo

Complete the fault matrix including model, phase, sampling, instrument and interface defects. Add mutation and campaign modes.

- Lane: sensitivity · Depends: EA2.2, EA3.2, EA4.1, EA5.2 · Read: EAD4, EAK1, EATC1–7
- Owns: src/accuracy/mutations.rs, fixtures/accuracy/faults.toml, fixtures/accuracy/regressions/, tests/regressions.rs, xtask/src/accuracy.rs
- Done when: All designated faults fail for the intended reason with passing controls. Every regression replays. Omitted shards and survivor faults make the command fail.

### EA7.2 Measure campaign cost and coverage · todo

Prepare a one-command Orion study. Freeze manifests, binary and order. Profile the four sizes and propose schedules and retention.

- Lane: bench · Depends: EA7.1 · Read: EAD5, EAQ2, canvas-plan.md §2.1
- Owns: scripts/accuracy/campaign/, docs/measurements/EA7.2.md, docs/measurements/EA7.2/
- Done when: Report complete counts, run p99 range and median, resource costs and hardware. Preserve aborted runs. Request HX3 on the schedule.

### EA7.3 Enforce approved correctness checks · todo

Separate headless and window manifests per EAD5. Wire PR, scheduled and release modes to the approved manifests and publish a coverage matrix with replay instructions.

- Lane: release · Depends: EA7.2 · Read: HX3 decision, EAD1, EAD5, EAQ3
- Owns: .github/workflows/{ci,accuracy}.yml, xtask/src/accuracy.rs, docs/accuracy.md
- Done when: A clean run accounts for every required case. Missing backend, shard, survivor and wrong value each block green. Report published model evidence separately, including HX2 status.

## Log

2026-12-19 EA0.1 initial — Defined EAD1–6, EAK1, EAINV1–4, EATC1–8 and EAQ1–3. EA0.2 starts implementation. HX1–3 remain open.

2026-12-19 EA0.1 revised — Updated EAD6, EATC8 and EAQ3 to use published evidence. EA6.1–5 replace the capture workflow. HX1 reviews sources and HX2 reviews the combined report. No laboratory work is required.

2026-12-19 EA0.1 done — Addressed independent review of EAD2–6 and EAK1. Pinned mutation controls, separated adaptive refinement and window coverage, and scoped EA6 claims to available evidence. HX1–3 remain open.

2026-12-19 EA0.1 follow-up — Assigned window test registration to EA5.1, named EA0.2 placeholders and specified where later tasks freeze budgets under EAK1.

2026-12-20 EA0.2 done — Froze typed accuracy verification contracts in `tests/sim/src/accuracy/{mod,case}.rs` (`ContentDigest`, `SolverProfile`, `EngineTarget`, canonical unprefixed `SiUnit`, `EvidenceTier`/`ReferenceProvenance`, `ScalarTolerance`/`ComplexAcTolerance`/`ResidualTolerance`/`RefinementBudget`/`WienOscillatorBudget`/`Sb7ParityConstants`, `BudgetRegistry` with non-relaxing `merge_local`, complete ordered `TraceSet`, five-claim `CaseVerdict`, `AccuracyCase` with strict catalog/budget validation, tamper-evident `ReviewedAnchor` and `FrozenCaseBundle`), authored hand-derived `tests/sim/fixtures/accuracy/budgets.toml` covering `EATC1`–`EATC7` across both `differential` and `interactive` profiles while preserving `SB7` verbatim, added all 11 buildable placeholder modules (`runner`, `report`, `replay`, `linear`, `dynamic`, `conservation`, `mutations`, `generate`, `transform`, `refine`, `reference`, with the `EAD6` tier-B discrepancy evaluator), and wired test-only already-locked crates (`num-bigint`, `num-complex`, `num-rational`, `num-traits`, `serde`, `serde_json` `float_roundtrip`, `sha2`, `toml`, `proptest`; zero new crates in `Cargo.lock`, documented in `THIRD_PARTY.md`). Local checks on macOS (`arm64`, pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`, `OMNIA_NGSPICE_LIB` unset so ngspice parity tests skipped locally): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`, `cargo test -p omnia-sim-tests` (13 lib/proptests, 4 attribution, 16 parity, 2 wien), `cargo test --workspace --doc`, `OMNIA_HEADLESS_CI=1 cargo test --workspace --no-fail-fast`, `cargo deny check`, `generate-rust-notices.py --verify`, `check-pii-secrets.py`, `test_check_pii_secrets.py`, `cargo xtask parts --check`, and `.github/wiki` unit tests all passed. Left to CI: `windows-latest` standard checks with `OMNIA_NGSPICE_REQUIRED=1` and independent review before merge. Unblocks `EA0.3`, `EA1.1`, `EA1.2`, and `EA6.1`.

2026-12-20 EA0.2 review fixes — Addressed all 7 blocking findings and follow-ups from independent Opus review of PR #397: bound budgets per `(probe_id, method, profile, integration_method)` and added `observable`/`range` slice keys with family/method/profile/integration_method/unit checks in `validate_with_budgets`; closed `merge_local` bypasses (same-slice non-relaxation, `MissingParentForExistingObservable` for new ranges, and parent/child `ensure_same_metadata`); required exact 64-hex catalog `content_hash` for `model_revision`; added `SiUnit::PerKelvin` (`1/K`) and `SiUnit::from_catalog_unit` covering all built-in `ParamKind::Real` units; added lossless `MetricNumber` for verdict/error JSON round-trips and validated/canonicalized `TraceSet::canonical_digest` plus map-key deserialization checks; split `AnchorInput` into signed `DeviceVoltageIc`/`DeviceCurrentIc`/`NodeVoltageIc` verifying pin polarity even without `expected_case_digest`; added asymmetric `EnergyDriftBudget` and expanded `RefinementBudget` (`base_max_step_s`, `halving_ratio`, `level_reltols`); added transfer-ratio cycle detection, DC-sweep source check, independent `raw_spelling` check, `ClaimVerdict::validate`, `NaN` window rejection, `FrozenCaseBundle::freeze` anchor verification, and `verify_reference_against_anchor_with_budgets`; corrected `budgets.toml` derivations (`EATC1` 13.3 mV, `EATC3` exact Gear-2 `9.71e-4` / BE `1.955%` damping with non-growth, `EATC4`/`EATC6` pure absolute timing, `EATC7` 1.59 V separation, pure dB/deg Bode limits, and exact `0/0` export round-trip).

2026-12-20 EA0.2 review fixes (round 2) — Addressed B1, B2, N1, N2, N4, and N5 from independent Opus re-review of PR #397 at `dbf54563`: replaced open `observable: String` with closed `BudgetObservable` enum validating method, kind, and unit consistency on parse; tightened `BudgetRegistry::merge_local` with `MissingParentForExistingGroup` over `(family, method, profile, integration_method, unit)` overlap, exact override metadata checks, compatible parent metadata/observable checks, and global post-merge slice uniqueness (`DuplicateSlice`); split `eatc4` OP and DC budgets (`eatc4.leakage.op.current.*` and `eatc4.nonlinear.{op,dc}.{voltage,current}.*`); enforced `binding.method` against `CaseAnalysis::primary_method()` and probe-target/observable/kind compatibility in `AccuracyCase::validate` and `validate_with_budgets` (plus case-level probe-omission guard); extended `PrecisionBound::fits_within_budget` and `verify_reference_against_anchor_with_budgets` to require matching precision bounds across all bindings and all 6 `BudgetKind` variants; documented `BudgetBinding::integration_method` for `CaseAnalysis::Tran` (`N4`); aligned `parse_independent_si_spelling` with `PK4` exact prefixes, whitespace, `%`, and unit validation (`N5`).

2026-12-20 EA0.2 review fixes (round 3) — Addressed R1, R2, N7, and N8 from independent Opus re-review of PR #397 at `5c6dd083`: added `ensure_entry_not_relaxed_relative_to` so `from_toml_str` and `merge_local` reject raising `max_reference_abs_err` or `max_reference_rel_err` on overrides and children (`R1`, plus self-parent rejection in `from_toml_str`); required matching `method`, `levels >= base.levels`, and matching `error_norm` in `RefinementBudget` non-relaxation checks (`R2`); added order-independent `BudgetEntry::check_wien_reference_precisions` requiring both `rad` and `1` bounds for Wien budgets (`N7`) and `ResidualTolerance::accumulated_tolerance` checking `accumulated_unit` precision in `verify_reference_against_anchor_with_budgets` (`N8`); documented `N3` deferral (`range` vs transient window/step-count validation and intra-class regime pinning such as `eatc4.leakage.op.current.*` vs `eatc4.nonlinear.op.current.*`) for `EA1.x`.
