# Electrical accuracy and verification

Stage 3 verification proposal · [Implementation roadmap](accuracy-roadmap.md) · [Product roadmap](../../ROADMAP.md)

Can a user trust the sign, scale, timing and units of a reading? Two engines can agree
on the wrong answer when both see a 1 mF capacitor in place of 1 µF. The first
acceptance test deliberately makes that mistake and requires the suite to catch it.

## EAD1 · Claims and boundaries

Extend [S2.1 and S2.2](sim-roadmap.md) in `tests/sim`. Keep their tests, the
[simulation contracts](sim-plan.md) SB7, SK2, SK4, SK5, SINV7–8 and the
[parts contracts](parts-plan.md) PD5–6 and PD9 intact. Cover SD2–4 supported
analyses, parts and instruments. No new solver, shipping dependencies or model changes.
Report five verdicts separately for each applicable case.

| Claim | Evidence | Example failure despite passing another check |
| --- | --- | --- |
| Circuit identity | Independently specified terminals, values, connectivity and probes | Both engines solve the wrong capacitance |
| Numerical accuracy | Each engine against a mathematical reference, physical residuals and convergence | Correct peak with a delayed edge |
| Parity | RIS-C against ngspice with the same settings | Disagreement near a switching threshold |
| Measurement | Raw samples through the actual instrument, export and agent paths | Correct samples displayed in the wrong units |
| Model fidelity | Published measurements with uncertainty and a declared operating range | Accurate solution of a poor device model |

A release report names exactly which rows, operating ranges and revisions passed.
A parity-only result leaves absolute accuracy unverified. Physical claims require HX2.

## EAD2 · Independent inputs and references

1. Commit a versioned case with stable id, source/derivation, canonical SI values,
   signed terminal pairs, topology, model revision, stimuli, initial conditions,
   temperature, analysis grid, expected outcome, applicable checks and error budgets.
   Store original parameter spellings separately to exercise parsing. Identify
   expected signals by physical terminals independent of solver names.
2. Build the schematic via public document commands, bind, run ERC and lower through
   SD7–10. Compare terminal incidence, values, model pin order and probe signs with
   the case. Account explicitly for auxiliary zero-volt sensors. Check their
   non-interference in paired runs. Never infer expected wiring from the source map.
3. Derive expectations directly from the case. Use hand calculations, exact rational
   nodal solutions for small linear networks and independently evaluated analytic
   functions. Cross-check reference code against hand-worked anchors. Record precision
   bounds and reject under-resolved references. Never reuse production parsers,
   lowering, solver equations or measurement helpers to generate expected answers.
4. For nonlinear fixtures, compare against separately authored, reviewed SPICE decks
   with explicit model cards, options and terminal order. Run outside Omnia lowering.
   The same engine on a second deck checks translation only. Add independent limiting
   cases, component laws where applicable and measured curves before making stronger claims.
5. Run both engines in both SK2 profiles. Compare each with its reference, then compare
   engines. Report production defaults separately even when the differential run passes.
   Capture raw, full-resolution data before display decimation. Enforce SD13 errors.

## EAK1 · Numerical acceptance

| Check | Required rule |
| --- | --- |
| Differential | Preserve SB7 verbatim, including SK4 linear and SK5 nonlinear, AC and Wien limits and existing STC assertions |
| Linear analytic OP/DC | Apply SK4 to each engine independently in both profiles for well-conditioned fixtures |
| Other scalar and trace checks | For actual x and reference r require abs(x − r) ≤ A + R abs(r) at **every** prescribed point, with A in the quantity's SI unit and R dimensionless |
| Residuals | Bound absolute residual by A + R times the sum of absolute participating terms, with a separate bound on accumulation over time |
| Integrity | Zero missing, duplicated or wrong signals, unexpected non-finite values, truncated ranges, stale runs or silent fallbacks |
| Sensitivity | Every critical injected fault detected by its designated assertion, clean control passes |

EA0.2 freezes a table keyed by case family, observable, range and profile **before**
candidate results are viewed. Derive A and R from the smallest meaningful signal,
required discrimination, reference uncertainty, conditioning and sampling error.
Bound the reference error separately within that allowance. A missing bound blocks
the case. For example, to distinguish 10 nA from zero, require total allowed error
below 10 nA, even when SK5 parity would pass. Document a tighter concrete limit in
the fixture. Never fit tolerances to observed errors. Keep signed errors, worst point,
maximum normalized error, RMS error and distribution. Handle a zero allowance by
exact comparison. Averages cannot override a failed point.

## EAD3 · Physical checks and sampling

- **EAINV1** At every observable node sum signed terminal currents, including sources,
  return paths, controlled devices and displacement currents. Independently check
  device laws. Test loop voltage sums on a cycle basis using independent drops.
  Differences of the same node values telescope and provide no independent evidence.
- **EAINV2** Use passive sign convention. Sum signed instantaneous powers over all
  devices. For fully accounted networks integrate delivered power less losses and
  compare with the change in stored energy (½CV² and ½LI² for uncoupled linear
  elements). Include initial energy. Bound quadrature error by refinement. Check
  nonnegative resistor dissipation and continuity under finite current or voltage.
  Record inaccessible internal terms as coverage gaps.
- **EAINV3** Require complete ordered axes and the prescribed observation window.
  Compare complex AC values, wrapped phase differences and magnitude. Near a null
  use a predeclared complex absolute bound where phase is undefined, keeping existing
  SB7 checks. Compare adaptive traces on a fixed physical grid with bounded interpolation,
  no extrapolation or interpolation across jumps. Test edge times and both sides of
  events separately. Never shift traces to hide delay.
- **EAINV4** Fix max steps h, h/2, h/4, h/8, h/16 before running. Preserve each run.
  Check achieved internal resolution and method-specific error reduction on smooth
  intervals above the precision floor. Require the final absolute bound as well.
  Treat unresolved refinement as incomplete. Measure oscillator startup, sustained
  amplitude, frequency and accumulated phase drift in fixed windows.

## Acceptance fixtures

| ID | Input and independent checks |
| --- | --- |
| EATC1 | 6 V across 1 kΩ then 2 kΩ. Check 4 V midpoint, 2 mA load, −2 mA into the positive source pin, 12 mW delivered. Add balanced and offset bridges, dependent sources and rational meshes. |
| EATC2 | Ideal 5 V step, 1 kΩ, 1 µF initially discharged. Compare 5(1−exp(−t/1 ms)), current and energy through 5 ms. At 1 ms expect 3.160602794… V. An inserted 1 mF must fail even when both engines agree. |
| EATC3 | RC low-pass at 1/(2πRC) gives (1−j)/2. Sweep either side. Add RL step, under/critical/overdamped RLC, high-Q resonance and lossless LC energy drift. |
| EATC4 | Sweep diode leakage and forward conduction, BJT cutoff/active/saturation, MOSFET transfer and op-amp feedback within model limits. Check load lines, signed currents and deck equivalence. Measure bridge recharge timing and ripple plus STC-wien-01. |
| EATC5 | Generate valid grounded networks across decades. Check superposition with zero initial state, voltage-driven resistive scaling, series/parallel equivalents and reciprocity on reciprocal networks. Rename, reorder, rotate with wiring preserved, save/reload and reverse probes. |
| EATC6 | Nearly cancelling voltages, tiny leakage, stiff time constants, narrow pulses, high dynamic range and long runs. Separate solvable cases from conflicting sources, floating nets and specified non-convergence. Require the expected ERC or solver error at the right stage. |
| EATC7 | 10 V peak sine plus 5 V offset over whole cycles gives 5 V mean, √50 V AC RMS, √75 V total RMS and 20 Vpp. Exercise supported modes, polarity, duty, crossover, gain, phase, rounding, prefixes, stale edits and sample loss. |
| EATC8 | Compare a 1N4148 forward I–V curve at a stated temperature and a published RC filter response under documented source and load conditions. Check units, polarity, log axes and uncertainty. Keep typical curves separate from experimental measurements. |

## EAD4 · Prove sensitivity and reproduce failures

Inject one fault per isolated test run. Commit a fault-to-assertion matrix. Include
shared parameter corruption, 1% resistance error, pin swap, reversed diode or current,
branch removal, dropped samples, phase shift, mean substituted for RMS, wrong prefix
and stale results. Prove activation at the intended boundary and capture the first
relevant failure. A crash, unrelated error, skipped test or inactive mutation earns
no credit. Never ship mutation hooks.

Pin generator version, seed, case index, topology and value distributions. Partition
by stable case id. Keep original and deterministically minimized failures preserving
validity and the failing assertion. Save case, document, reference and actual decks,
model hashes, engine revisions, options, environment, samples, residuals, verdicts
and replay command. Promote each fixed defect to the permanent regression corpus.

## EAD5 · Campaigns and evidence

Proposed `cargo xtask accuracy` modes are `--quick`, `--full` (PR), `--nightly`,
`--stress`, `--mutations`, `--release` and `--replay <id>`. Support explicit seeds.
Planning targets are 500, 5,000, 100,000 and 1,000,000 distinct circuits for the
first four modes respectively. Count profiles, probes and samples separately.
Profile cost before fixing schedules. Release replays the frozen union plus critical
mutations and regressions. Publish planned versus executed counts by family, engine,
profile and assertion. Required skips, missing backends, timeouts or missing shards
make the run incomplete and non-green. A wrong answer fails even on an incomplete run.

Use [measurement rules](../../AGENTS.md) and [canvas §2.1](canvas-plan.md) for
timed campaigns. Only Orion certifies budgets. CI runs deterministic correctness
checks. Record raw evidence under `docs/measurements/<task-id>/` with a sibling
summary. Keep large routine CI traces in artifacts with hashes and retention dates.

## EAD6 · Published evidence for component and circuit models

Use published measurements and manufacturer datasheets as the primary references.
EA6 can finish entirely offline once the reviewed fixtures are committed. Building
a circuit or buying equipment is optional future work outside the dependency graph.

### What each source can establish

Classify each series by its origin, even when one document contains several kinds
of evidence. The letters identify different claims rather than a combined score.

| Tier | Reference | Permitted conclusion |
| --- | --- | --- |
| A | Exact mathematical solution | Numerical accuracy for the stated assumptions |
| B | Independent published experimental data with documented conditions and uncertainty | Agreement with the measured samples within the declared uncertainty |
| C | Manufacturer characterization or typical datasheet curves | Agreement with representative behavior at stated conditions. Record whether measured, typical or of unknown origin |
| D | Guaranteed minimum or maximum specification | Compliance with the applicable one-sided or two-sided bound at the specified test point |
| E | Simulated curve, reference deck or manufacturer model | Implementation parity only, including simulated traces printed in a datasheet |

A typical value cannot supply a guaranteed limit. Unknown provenance cannot support
a measured claim. Track common sources so a model and curves derived from that
same model never count as independent validation.

### Reference database and offline replay

- Store each approved dataset under `tests/sim/fixtures/reference/<family>/<id>/`
  with `source.toml`, normalized CSV series and a reproducible extraction record.
  Pin publisher, title, URL, revision, page/figure/table, series, evidence tier,
  source digest, licence, attribution, redistribution basis and derived file hashes.
  Include source files only when permitted. If derived data cannot be distributed,
  exclude the fixture and find a permitted equivalent. CI never downloads a source.
- Prefer tabulated values. For plots preserve axis units, linear/log scales, tick
  calibration, trace identity, selected points and digitization uncertainty. Verify
  against independent check points before converting to signed SI values. Reject
  ambiguous curves or missing test conditions. Never extrapolate beyond the source.
- Record exact part variant and model hash, bias, temperature, stimulus, tolerances,
  instrument loading and available measurement uncertainty. For complete circuits
  include the schematic, actual component values where known, source impedance,
  load and observation window. Flag missing information that limits interpretation.

### Acceptance and reporting

Freeze comparison points, uncertainty propagation, interpolation, allowed discrepancy
and fit/validation split before observing predictions. Reserve independent held-out
series for validation. For tier B combine measurement, digitization and interpolation
uncertainty into a documented expanded bound U. For discrepancy d and allowance L,
pass when abs(d) + U ≤ L, fail when abs(d) − U > L, otherwise report inconclusive.
Unknown uncertainty cannot be treated as zero. For C report deviations against a
predeclared typical-curve envelope. For D check the published bounds directly.
Neither substitutes for B. Keep A and E under EAK1.

Publish verdicts by engine, part, model revision, evidence tier and tested region.
Identify gaps, conflicts and excluded sources. Never interpolate a claim across
untested regions. Invalidate affected results when inputs or models change.
HX2 reviews the supported claims and their limits. Missing evidence leaves a gap
without requiring a new lab campaign.

## Open defaults

- **EAQ1** Start with the existing Rust test workspace and offline reviewed fixtures.
  Log licences before adding dependencies. Use only local fixtures in CI.
- **EAQ2** Counts are sizing targets until HX3 approves a measured schedule.
  Keep existing checks mandatory throughout rollout.
- **EAQ3** Use published references for EA6 (owner direction, 2026-12-19).
  Report numerical and model coverage independently. Without
  HX2 approval mark the corresponding physical range unverified.
