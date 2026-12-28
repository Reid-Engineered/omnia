# Omnia simulation: roadmap for agents

The task list for Stage 3 (circuit simulation). The reference for every `S`-prefixed id used here
(`SB`, `SK`, `SD`, `SINV`, `STC`, `SS`, `SQ`, `HS`) is [sim-plan.md](sim-plan.md). Ids without an
`S` prefix live in [canvas-plan.md](canvas-plan.md), [wiring-plan.md](wiring-plan.md),
[mcp-plan.md](mcp-plan.md) and [ui-plan.md](ui-plan.md); `P`-prefixed ids live in the parts
plan (`parts-plan.md`, pull request #85) and `C`-prefixed ids in the circuit context plan
(`context-plan.md`, pull request #100). Cross-plan decisions `XD1`–`XD9` are summarised in
`sim-plan.md` section 6. Milestones are written `Milestone S0`–
`Milestone S4` (and tasks `S0.1`–`S4.4`) to stay distinct from canvas Day-1 spikes `S1`–`S8`.

Because Omnia's pure-Rust SPICE engine already exists in `Reid-Engineered/RIS-C` (`risc-c`,
BSD-3-Clause, `OP`/`DC`/`AC`/`TRAN` validated against `ngspice 47`), Milestones S1 and S2 wire
**both** `RIS-C` and `ngspice` behind `SimEngine` directly with zero GPUI dependency, running in
parallel with Canvas M4–M7 and UI U1–U4.

## How to work a task

Follow `AGENTS.md`: pick a `todo` task whose dependencies are all `done` (a `needs-human`
dependency is not `done`), branch `task/<id>-<slug>` from current `main`, set the task to `doing`,
read everything its **Read** line names, edit only what **Owns** lists, run standard checks plus
**Done when** checks, update the status, append one dated log entry at the bottom, get an
independent review, and open one PR per task.

Statuses: `todo`, `doing`, `done`, `blocked (reason)`, `needs-human`.

## Rules

`AGENTS.md` hard rules and canvas rules 1 to 12 apply, plus five simulation rules:

1. **Both engines advance together.** Milestone S2 does not close until both `omnia-sim-ngspice`
   and `omnia-sim-risc` pass every `STC-*` circuit and differential parity (`SB7`, `SINV8`).
2. **Integrate `RIS-C` through its public API.** Keep `risc-c` pinned in `Cargo.toml`/`Cargo.lock`
   and never copy internal solver equations into Omnia (`SD6`, `RIS-C` contract rule 8).
3. **Zero GPUI in simulation crates.** `omnia-sim`, `omnia-sim-ngspice`, and `omnia-sim-risc`
   never depend on GPUI or `omnia-app` (`SINV1`).
4. **Licence hygiene (`SD12`, `SINV11`).** Zero GPL code anywhere; zero GPL/LGPL code in any
   Rust crate or Omnia executable (`cargo deny check` stays green). Bundled `libngspice` disables
   all optional GPL/LGPL/MPL modules, links zero third-party GPL/LGPL dynamic libraries (system
   C/compiler runtimes excepted), and ships strictly as a user-replaceable shared library loaded
   dynamically via `libloading` inside `omnia-ngspice-worker` (LGPLv2.1 §6 for upstream
   `src/frontend/numparam`, owner decision 2026-12-02, PR #216).
5. **Keep plans true.** Any change to a constant (`SK`), decision (`SD`), budget (`SB`) or
   signature updates `sim-plan.md` in the same pull request.

## Standard checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings
cargo test --workspace
cargo deny check
```

## Lanes

| Lane | Owns | Needs GPUI |
| --- | --- | --- |
| `sim-core` | `crates/omnia-sim/` | No |
| `sim-ngspice` | `crates/omnia-sim-ngspice/`, `crates/omnia-ngspice-worker/` | No |
| `sim-risc` | `crates/omnia-sim-risc/` (adapter over pinned `risc-c`) | No |
| `sim-tests` | `tests/sim/` (`omnia-sim-tests`), `crates/omnia-bench/benches/sim.rs`, `crates/omnia-bench/src/sim.rs`, new modelled `StressSheet` variants in `crates/omnia-bench/src/generate.rs` (`S2.3`; existing variants never change) | No |
| `assets` | `crates/omnia-symbols/` (`S1.1`, `S3.2`, after parts `P1.4`, `XD5`); `library/` additions (`S1.1` analog and rail definitions, `S3.2` instrument definitions, `XD3`). No simulation task owns an `omnia-doc` file (`XD1`). | No |
| `sim-ui` | `crates/omnia-app/src/sim/`, `crates/omnia-app/src/instruments/`, `crates/omnia-canvas/src/sheet/` probe/instrument hooks (`S3.2`) | Yes |
| `sim-agent` | `crates/omnia-agent/src/sim.rs` (`S4.1`) | No |
| `bench` | `crates/omnia-bench/src/spike/sim_scope.rs` (`S0.4`), `crates/omnia-bench/src/ui.rs` sim scripts (`S4.4`), `docs/measurements/S*.md` | Yes |

Notice that `sim-risc` and `sim-ngspice` own completely disjoint crates and run in parallel!

## Milestones

| Milestone | Delivers | Gate task | Gated |
| --- | --- | --- | --- |
| Milestone S0 | `sim-plan.md`, this roadmap, owner sign-off (`S0.2`), spikes `SS1` (`S0.3`) & `SS2` (`S0.4`) | S0.2 (`HS1`), then S0.3 / S0.4 | `HS1`, `SD5`, `SK8` |
| Milestone S1 | v1 analog symbols & symbol class, `omnia-sim` bindings/lowering/ERC/netlist/rings, contributed library definitions, full `OP`/`DC`/`AC`/`TRAN` adapters for both `RIS-C` and `ngspice` | S1.5 & S1.6 | `SINV1`–`SINV7`, `SINV12`, `STC-erc-01`/`STC-erc-03` |
| Milestone S2 | Full dual-engine differential parity (`lin`, `nl`, `ac`, `tran`, `err`), modelled Wien bridge oscillator fixture (`723.4 Hz`), and Orion solver bench | S2.3 | `SB1`–`SB4`, `SB7`, `SINV8`, `SINV10`, S2.1 and S2.2 reference circuits, `STC-erc-01`/`STC-erc-03` |
| Milestone S3 | Live ERC, toolbar Run controls, on-sheet probes/rails/instrument blocks, Oscilloscope (`XSC1`), Multimeter (`XMM1`), Bode Plotter (`XBP1`), Results dock | S3.6 | `SINV9`, `HS3` (plus non-reference `SB5`/`SB6`/`SB8` checks; Orion certification in `S4.4`) |
| Milestone S4 | Agent/MCP simulation tools, `SD12` `ngspice` bundling, First-boot self-test, final Orion gate | S4.4 | `SINV11`, `HS2`, `HS4`, all `SB1`–`SB8` on Orion |
| Milestone S6 | Convergence diagnosis, `SS3`, and recovery if `HS5` approves it | S6.2 (`HS5`) | `HS5`, `STC-err-02`; if recovery is approved, also `SINV13`, `SINV14`, `STC-err-03`, `STC-rec-01` |

## Where each task fits (cross-roadmap dependencies)

| Simulation task | Waits for (canvas / wiring / UI / MCP) | Can start |
| --- | --- | --- |
| `S0.1`–`S0.3` | nothing (`S0.3` waits on `S0.2`/`HS1`) | now (`S0.3` after `HS1`, signed 2026-11-23) |
| `S0.4` (`SS2`) | standalone GPUI spike in `omnia-bench` (after `S0.2`/`HS1`) | now |
| `S1.1` | parts `P2.3` (document schema, `XD1`, `XD7`), parts `P1.4` (`pins.toml` order, `XD5`) and parts `P2.4` (shared placement helper, `XD3`) | after `P2.4` & `P1.4` |
| `S1.2` | `S1.1` (including the parts `PD5` supply contract); context `C1.9` (`Circuit::bindings`, `XD4`), which itself waits for context `C1.2` and S1.1 | after `S1.1` & `C1.9` |
| `S1.3`–`S2.2` (rest of the dual-engine simulation stack) | nothing beyond `S1.2`'s inputs (zero UI dependency) | after `S1.2` |
| `S2.3` | `S2.2`; context `C1.3` (incremental update, for `SB1`/`SB2` incremental evidence) | after `S2.2` & `C1.3` |
| `S3.1` | `U1.6`, `U1.7`, `U1.8`, `S2.3` | after `U1.8` & `S2.3` |
| `S3.2` | `T4.3`, `T5.3`, `S1.1`, `S1.3` (`ERC005` joins `erc.rs`) | after `T5.3` & `S1.3` |
| `S3.3` | `S0.4` (`SK8`), `S3.1`, `U4.1` | after `S0.4`, `U4.1`, & `S3.1` |
| `S3.4` | `S3.1`, `U4.1` | after `U4.1` & `S3.1` |
| `S3.5` | `S3.1`, `U1.7` | after `U1.7` & `S3.1` |
| `S4.1` | `A3.4`, `S2.3` | after `A3.4` & `S2.3` |
| `S4.3` | `U3.3`, `U3.5`, `S4.2` | after `U3.5` & `S4.2` |

## Dependency overview

```
S0.1 -> S0.2 [HS1] -> S0.3 (SS1), S0.4 (SS2)
HS1 + parts P2.3 + parts P1.4 + parts P2.4 -> S1.1 (symbols, symbol class, library definitions)
S1.1 -> context C1.9 (bindings, XD4); S1.1 + C1.9 -> S1.2 (lowering/netlist) -> S1.3 (ERC), S1.4 (engine+ring)
S1.4        -> S1.5 (omnia-sim-risc: OP/DC/AC/TRAN)    --+
S0.3 + S1.4 -> S1.6 (omnia-sim-ngspice: OP/DC/AC/TRAN) --+--> (+ S1.3) -> S2.1 (diff parity) -> S2.2 (Wien) -> (+ context C1.3) S2.3 (Gate S2)
S2.3 + U1.6 + U1.7 + U1.8 -> S3.1 (SimController)
S3.1 + U4.1 + S0.4 -> S3.3 (XSC1)    --+
S3.1 + U4.1        -> S3.4 (XMM1+XBP1)-+--> (+ S3.2) -> S3.6 [HS3]
S3.1 + U1.7        -> S3.5 (Results) --+
S1.1 + S1.3 + T4.3 + T5.3 -> S3.2 (sheet probes/rails/instrument blocks, STC-erc-02)
S2.3 + A3.4 -> S4.1 (agent sim tools)
S0.3 + S2.3 -> S4.2 (ngspice bundling) [HS2] -> S4.3 (+ U3.3 + U3.5: First boot + prefs)
S3.6 + S4.1 + S4.3 -> S4.4 (Final Orion Gate) [HS4]
```

## Human checkpoints

| ID | When | What the owner does |
| --- | --- | --- |
| `HS1` | S0.2 | Reviews `sim-plan.md`, answers `SQ1`–`SQ10` (including `SQ4` on `RIS-C` repo visibility/`deny.toml`), and approves `SD6`–`SD14`. Milestone S1 starts after `HS1`. **Signed 2026-11-23** by the coordinating agent under the owner's delegation of that date (answers in `sim-plan.md` section 14). |
| `HS2` | S4.2 | Verifies the `SD12` `ngspice` build recipe, binary licence audit (zero GPL, zero third-party GPL/LGPL dynamic libraries, replaceable `libngspice` for LGPLv2.1 §6 `numparam`), and `THIRD_PARTY.md` entry on Windows and Linux. **Signed 2026-12-08** by owner (Linux/Windows bundle execution and Rust-crate binary notices tracked for pre-release follow-up). |
| `HS3` | S3.6 | Opens the Wien oscillator in Omnia, clicks Run on both `ngspice` and `RIS-C`, inspects `XSC1` live waveforms, `XMM1`, `XBP1`, and Results dock, and approves visual/functional feel. **Signed 2026-12-08** by owner (Windows golden baseline capture and `SD10` `V = 0` ammeter lowering for `XMM1` `DC I`/`AC I`/`R` tracked as pre-release/outside-`S3.6` follow-ups). |
| `HS4` | S4.4 | Runs the final Orion certification campaign (`SB1`–`SB8` + `B3`/`B4`/`UB3`/`UB4` with live simulation). **Signed 2026-12-09** by owner (accepting the archived `0dd4970` Orion certification results and supplemental dev `sim_gate_s3` verification in `docs/measurements/S4.4/orion-2026-12-08/`, including the recorded unattended `--remote` caveats). |
| `HS5` | S6.2 | Reads the `SS3` results, decides whether to build recovery (`SD16`), approves or amends `SD15`, `SD17`, `SK13` and `SK14`, and answers `SQ11`–`SQ13`. |

---

## Milestone S0: plan, sign-off and spikes

### S0.1 Simulation plan and roadmap · done
- Lane: docs · Depends: — · Read: `ROADMAP.md`, `canvas-plan.md` D8, `ui-plan.md`, `mcp-plan.md`, `design/build-omnia.mjs`, `Reid-Engineered/RIS-C` `docs/{AGENT_INTEGRATION,COMPATIBILITY,STATUS}.md`
- Owns: `sim-plan.md`, `sim-roadmap.md`, `AGENTS.md`, `ROADMAP.md`
- Do: write `sim-plan.md` and `sim-roadmap.md` incorporating the 2026-11-23 owner decisions and integrating the existing first-party `Reid-Engineered/RIS-C` (`risc-c`) crate alongside bundled `ngspice`; register `S`-prefixed ids in `AGENTS.md` and link Stage 3 in `ROADMAP.md`.
- Done when: `sim-plan.md`, `sim-roadmap.md`, `AGENTS.md` and `ROADMAP.md` agree, pass Hard Rule 1 (no commercial companies), and pass independent review.

### S0.2 Owner sign-off and plan alignment · done (HS1 signed 2026-11-23, owner-delegated)
- Lane: docs · Depends: S0.1 · Read: `sim-plan.md` §13–§14; cross-plan decisions `XD1`–`XD9`; `parts-plan.md` / `parts-roadmap.md` (#85, `1d162f9`); `context-plan.md` / `context-roadmap.md` (#100, `eee05c4`)
- Owns: `sim-plan.md`, `sim-roadmap.md`
- Do: present `SQ1`–`SQ10` and `SD6`–`SD14` to the owner at `HS1`; record dated answers in `sim-plan.md` and turn all `PROPOSED` decisions into `DECIDED` (only `SD5` stays `HYPOTHESIS` until `SS1`); apply every cross-plan decision `XD1`–`XD9` that touches the simulation plan and roadmap.
- Done when: `HS1` is signed off by the owner and no `PROPOSED` entries remain in `sim-plan.md`.

### S0.3 Spike SS1: `ngspice` worker isolation & `SD12` build · done (Orion certified 2026-12-01; owner sign-off 2026-12-02)
- Lane: sim-ngspice · Depends: S0.2 · Read: `sim-plan.md` SD5, SD12, SB3, SB4, SINV11, SQ1
- Owns: `docs/measurements/S0.3.md`, spike harness in `docs/measurements/S0.3/`
- Do: build `SD12`-compliant `libngspice` (zero GPL, all optional GPL/LGPL/MPL modules disabled, zero third-party GPL/LGPL dynamic libraries, system C/compiler runtimes excepted) on Windows and Orion Linux; benchmark worker-process IPC vs in-process `libngspice` for startup latency (`SB3`), binary double streaming rate, and kill-on-cancel reliability (`SB4`); audit linked shared libs and upstream source licences, and record exact configure flags.
- Done when: `docs/measurements/S0.3.md` records numbers and binary library audit on both Windows and Orion and flips `SD5` from `HYPOTHESIS` to `DECIDED`; if Orion measurements have not run yet, record Windows diagnostics and set `needs-human`.

### S0.4 Spike SS2: live oscilloscope ring-buffer overhead · done (Orion certified 2026-12-02; `SK8 = 60 Hz`)
- Lane: bench · Depends: S0.2 · Read: `sim-plan.md` SB5, SB6, SK6, SK8, SINV9; `canvas-plan.md` D7, D8, G6
- Owns: `crates/omnia-bench/src/spike/sim_scope.rs`, `docs/measurements/S0.4.md`
- Do: prototype a 2-channel SPSC `SampleRing` fed at 100 kS/s by a background thread and drained by a cached floating scope view over a `1k` sheet at `30 Hz` and `60 Hz`; measure frame times, sheet paint count, and warm Omnia allocations on Orion.
- Done when: `docs/measurements/S0.4.md` records Orion numbers at `30 Hz` and `60 Hz` and locks `SK8`; if Orion measurements have not run yet, record Windows diagnostics and set `needs-human`.

---

## Milestone S1: core IR, ERC, netlist, models, and dual `SimEngine` backends

### S1.1 v1 analog symbol set and symbol class · done
- Lane: assets · Depends: S0.2, parts P2.3 (`XD1`, `XD7`), parts P1.4 (`pins.toml` order, `XD5`), parts P2.4 (shared placement helper, `XD3`) · Read: `sim-plan.md` SD3, SD10, XD3, XD5; `parts-plan.md` PK6, PK11, PK12, PD1, PD5, PD7, PD11; `crates/omnia-symbols/{pins.toml,src/lib.rs}`, `xtask/src/symbols.rs`
- Owns: `crates/omnia-symbols/` (`pins.toml`, `svg/`, regenerated `src/generated.rs`, symbol class in `src/lib.rs`, `tests/symbols.rs`), `xtask/src/symbols.rs` (explicit contiguous `id`, `class`, and optional `svg` path so every existing `SymbolId` stays unchanged), `xtask/src/parts.rs` (1-parameter rustfmt parity in `render_rust`), `crates/omnia-app/src/parts/picker.rs` (`SYMBOL_CATALOG` rows and completeness test for new symbols), `crates/omnia-parts/src/{catalog.rs,embed.rs}` (built-in count/default/S1.1 assertions and `SD10` rail display-name placement keeping `dc` separate); new `library/parts/**` and `library/models/**` files for the extra `SD3` definitions (rail definitions included) plus `[params.period]` `min = "1p"` on `library/parts/sources/{vsource-ac,vsource-dc}.toml`, the regenerated `crates/omnia-parts/src/generated.rs`, and their `THIRD_PARTY.md` rows. No `omnia-doc` file and no document schema work (`XD1`).
- Do: add the symbol class (`SymbolClass`: `Component`, `Ground`, `PowerRail`, `Instrument`, `Probe`), a per-symbol type kept separate from parts `PD5` per-pin roles (`XD5`); compile the v1 analog symbols that parts `P1.4` did not add from `vendor/electronic-symbols/` (inductor, remaining independent DC/AC/pulse sources, VCVS/VCCS dependent sources, NPN & PNP BJT, NMOS & PMOS MOSFET, supply rail tags), appending them so every existing `SymbolId` stays unchanged; contribute their part definitions to the shared `library/` under generic ids and `PK11` licences (`XD3`, no second deck tree): BJT and MOSFET `.model`s, inductor and source primitives, op-amp macromodels built only from `R`/`C`/`E`/`G`/`D` and using parts `PD5`'s `SupplyDecl` (`SD3`), and `rail` definitions (`dc` parameter, no `primary_param`, class `PowerRail`, `SD10`).
- Done when: every existing `SymbolId` is unchanged and all 12 goldens match with 0 differing pixels; every compiled symbol has a class; placing a generic op-amp with `Catalog::place_symbol(SymbolId, …)` (parts `P2.4`) embeds its `[symbol] default = true` definition with the `SQ8` binding, and reading its `SupplyDecl` verifies the ordered `+15 V`/`−15 V` fallback (`XD3`); `INV12` and `cargo xtask parts --check` pass.

### S1.2 `omnia-sim` core: bindings, `CircuitIr`, netlist emitter · done
- Lane: sim-core · Depends: S1.1, context C1.9 (`Circuit::bindings`: state-matched pin-to-net bindings and declared ground evidence, `XD4`) · Read: `context-plan.md` CK1, CK4, CD18, CINV14, CTC-bind-01, section 12 (`Bindings`); `sim-plan.md` SK1, SK2, SK3, SK10, SK12, SD3, SD7, SD10, SQ8, SINV1, SINV2, SINV6, SINV12, XD1–XD5; `parts-plan.md` PK4, PK6, PK12, PD3, PD5, PD6
- Owns: `crates/omnia-sim/Cargo.toml`, `crates/omnia-sim/src/{lib.rs,binding.rs,ir.rs,netlist.rs}` (lowering only; library definitions are S1.1's), `crates/omnia-sim/tests/`, `xtask/src/main.rs` (`INV12` GPUI-free crate list); declares `Analysis` and `ProbeSpec`, which `lower` takes
- Do: create GPUI-free `omnia-sim` (no `omnia-parts` runtime dependency); read embedded definitions and typed parameters through `Doc::part_def` / `Doc::resolved_param` (no value parser: values are `PK4` `FiniteF64`s) and choose the model only from the embedded binding (`Primitive`, `Model`, `Subckt`, `model` enum), never from `Part::value` (`XD3`); implement insertion-order-independent `CircuitIr::lower(doc, bindings, analysis, probes)` (`SD7`) that checks and retains the `(lineage, revision)` pair, collapses ground nets, joins rails by rail name (`SD10`), expands parts (potentiometer split, VCVS/VCCS) in embedded terminal order, diagnoses non-positive explicit `PULSE` periods (`period <= 0`) in previously embedded source definitions before emitting decks, reads `SupplyDecl` to apply the `SD3` supply contract, and builds the many-to-many `SourceMap`; emit deterministic SPICE netlists for `OP`/`DC`/`AC`/`TRAN` with plain numbers only.
- Done when: property tests prove `SINV2` (any arena insertion order gives identical numbering & netlist text), `SINV6` (emitter writes plain numbers that round-trip bit for bit; `10M` reaches the netlist as `1e7`), `SINV12` (complete many-to-many source map), and `SINV1` (no GPUI in dep tree); lowering records the verified pair and refuses a mismatch in either lineage or revision (`CD18`). Test a stale revision in one lineage and two forks with different edits at the same revision, passing the first fork's valid bindings to `lower` with the second fork's document and asserting stale refusal. Compile-time checks establish that solver `NodeId` has no conversion in either direction with context `CircuitKey` or MCP `NetKey` (`CK1`, `XD4`). Unit tests cover both supplies connected, implicit fallback, one supply connected, and neither connected without a fallback.

### S1.3 Deterministic ERC engine · done
- Lane: sim-core · Depends: S1.2 · Read: `sim-plan.md` SD3 (supply contract), SD8, SD10, SB1, SK9, SK10, SQ3, SQ8, SINV2, SINV3, STC-erc-01, STC-erc-03, XD6; `context-plan.md` CD18; `context-plan.md` CK4 and section 9.4 (case folding, blank designators, ERC crosswalk)
- Owns: `crates/omnia-sim/src/erc.rs`
- Do: implement `run_erc(doc, bindings) -> Result<Vec<ErcDiagnostic>, StaleBindings>` reading `Circuit::bindings` (`C1.9`), first checking `(bindings.lineage(), bindings.revision()) == (doc.lineage(), doc.revision())` (`CD18`) and refusing a mismatch, and `validate_probes(doc, bindings, probes) -> Result<Vec<ErcDiagnostic>, StaleBindings>` with the same check, which reports headless `ERC005` for a `ProbeSpec` naming a missing net by probe name and net (unwired instrument ports join `run_erc` in S3.2). `run_erc` covers the codes of `SD8`: `ERC001` ground with the non-`Ground`-part condition and the `GND` hint, `ERC002` duplicate designators per context section 9.4 (ASCII case folding; blank designators never duplicate), `ERC003` the shared parse-failure case, `ERC004` shorted voltage sources, `ERC006` floating pins with `no_connect` exempt, `ERC008` using `SupplyDecl` and pin roles from the embedded definition and net membership from `C1.9`, `ERC009` no simulation model, `ERC010` conflicting rail voltage; use the shared predicates of the `XD6` crosswalk; never emit the retired `ERC007`; sort deterministically by severity, code, geometry, content tie-breaks (pin, probe, requested net, message), and item id (`SD8`). The Error/Warning policy is the Run gate.
- Done when: `STC-erc-01` passes for `ERC001`–`ERC004`, `ERC006`, `ERC008` (both severities and the partial-supply Error), `ERC009` and `ERC010`, and `STC-erc-03` (headless-probe `ERC005`); an empty sheet raises nothing; a same-revision divergent-fork `bindings` is refused. Assert that the v3 fixture with `resistance = 0` is refused at load (`PD8`, `PD10`); test any defensive typed `ERC003` check with an internal fixture. `SINV2` determinism and `SINV3` immutability property tests pass.

### S1.4 `SimEngine` trait, lock-free `SampleRing`, and `SimResult` · done
- Lane: sim-core · Depends: S1.2 · Read: `sim-plan.md` §10, SK6, SK7, SD11, SD13, SINV3, SINV4
- Owns: `crates/omnia-sim/src/{engine.rs,ring.rs,results.rs,measure.rs,error.rs}`
- Do: define `SimEngine`, `SimRunHandle`, `SimState`, typed `SimError` (using S1.2's `Analysis` and `ProbeSpec`); implement bounded lock-free SPSC `SampleRing` (`SK6`, zero post-init allocs, drop-counter on overrun); implement `SimResult` storage caps (`SK7`) and waveform measurement routines (`vpp`, `vrms`, `vavg`, `freq`, `duty`, `rise_time`, `bandwidth_3db`, `phase_margin`).
- Done when: `SINV4` allocation-counting & concurrent stress tests pass; measurement unit tests verify analytical sine/square/RC signals.

### S1.5 `omnia-sim-risc`: `SimEngine` adapter over pinned `risc-c` (`OP`/`DC`/`AC`/`TRAN`) · done
- Lane: sim-risc · Depends: S1.4 · Read: `sim-plan.md` SD1, SD2, SD6, SD13, SQ4, SINV1, SINV5, SINV7, SINV11; `Reid-Engineered/RIS-C` `docs/AGENT_INTEGRATION.md`
- Owns: `Cargo.toml` (pinned `risc-c` git dep), `deny.toml` (`allow-git` for `RIS-C`), `crates/omnia-sim-risc/`
- Do: add `https://github.com/Reid-Engineered/RIS-C` to `deny.toml` `allow-git` pinned to a reviewed SHA (`SQ4`, decided at `HS1`; `RIS-C` is public, so CI needs no credentials), and create GPUI-free `omnia-sim-risc` wrapping `risc-c` (pinned commit SHA) behind `RiscEngine: SimEngine`; wire `OP`, single-source `DC`, `AC`, and live-streaming `TRAN` (`transient_with` pushing into `SampleRingProducer`, pause gate, `ControlFlow::Break(())` cancellation within `SK11`); map `risc_c::RunError` through `SourceMap` to typed `SimError`; enforce `SINV7` (missing signal name returns error, never `0.0`).
- Done when: `STC-lin-01` (`OP`/`DC`), `STC-ac-01` (`AC`), `STC-tran-01` (`TRAN`), and `SINV5` cancel test pass on `RIS-C`; `SINV1`, `SINV7`, and `cargo deny check` pass in CI.

### S1.6 `omnia-sim-ngspice`: worker IPC, `libngspice` backend, and CI artifact wiring (`OP`/`DC`/`AC`/`TRAN`) · done
- Lane: sim-ngspice · Depends: S0.3, S1.4 · Read: `sim-plan.md` SD1, SD2, SD5, SD12, SD13, SQ9, SINV1, SINV5, SINV7, SINV11
- Owns: `crates/omnia-sim-ngspice/`, `crates/omnia-ngspice-worker/`, `scripts/build-ngspice.*`, `.github/workflows/ci.yml` (cached `SD12` `libngspice` CI artifact)
- Do: implement `omnia-ngspice-worker` dynamically loading replaceable `libngspice` (`SD12`) and speaking binary framed IPC over stdio; implement `NgspiceEngine: SimEngine` for `OP`, `DC`, `AC`, and live-streaming `TRAN` (via `SendData` callback into `SampleRingProducer`), with `SK2` options, `pause`/`resume` (`bg_halt`/`bg_run`), `SourceMap`-mapped error parsing, and `SK11` cancel/kill cleanup (killing the worker directly on Stop per `SD5`); automate the checksum-pinned `SD12` `libngspice` CI artifact (`SQ9`, using `S0.3`'s verified configure flags) so `S1.6`, `S2.1`, and `S2.2` run real `ngspice` tests in CI.
- Done when: `STC-lin-01`, `STC-ac-01`, `STC-tran-01` pass on `ngspice` in CI; `SINV5` cancel test leaves 0 orphan worker processes; `SINV1`, `SINV7`, and `cargo deny check` pass.

---

## Milestone S2: dual-engine differential parity, Wien oscillator, and solver gate

### S2.1 Full dual-engine differential parity suite (`omnia-sim-tests`) · done
- Lane: sim-tests · Depends: S1.3, S1.5, S1.6 · Read: `sim-plan.md` SB7, SK2, SK4, SK5, SINV8, STC-lin-* to STC-err-01
- Owns: `Cargo.toml` (add `tests/sim` workspace member), `tests/sim/Cargo.toml` (`omnia-sim-tests`), `tests/sim/`
- Do: create `omnia-sim-tests` running both `omnia-sim-ngspice` and `omnia-sim-risc` under tightened `SK2` tolerances on `STC-lin-01`, `STC-lin-02`, `STC-nl-01`–`STC-nl-04` (diode, BJT, MOSFET, op-amp saturation), `STC-ac-01`, `STC-ac-02`, `STC-tran-01`, `STC-tran-02`, and `STC-err-01` (singular/non-convergent + mid-run Stop).
- Done when: `cargo test -p omnia-sim-tests` passes with `RIS-C` matching `ngspice` within `SK4` (linear) and `SK5` (nonlinear/AC/TRAN) on every circuit.

### S2.2 Wien bridge oscillator reference verification (`STC-wien-01`) · done
- Lane: sim-tests · Depends: S2.1 · Read: `sim-plan.md` STC-wien-01, SB7, SK5, SINV10, XD1, XD3; `parts-plan.md` PD11, P2.4; `tests/golden/wien-oscillator.ron`
- Owns: `tests/sim/tests/wien.rs`, `tests/sim/fixtures/wien-oscillator-sim.ron`
- Do: build a separately modelled Wien bridge oscillator fixture from the topology of the unmodified v2 golden `tests/golden/wien-oscillator.ron` (`XD1`): a RON v3 sheet whose parts carry embedded library definitions and typed parameters (`R1`/`R2` `resistance = 10k`, `C1`/`C2` `capacitance = 22n`, `R4` `resistance = 22k`, pot `R3` `resistance = 20k` and `wiper = 0.5`, `D1`/`D2` bound to the signal-diode definition, plus `±12 V` `rail` parts). Build through public commands and select `U1`'s dual-JFET op-amp macromodel by source id with `Catalog::place_command(source_id, …)`. Observe the output and `N+` nets through named headless `ProbeSpec`s. Run `TRAN` on both `ngspice` and `RIS-C` and verify clean oscillation startup, steady-state frequency (`≈ 723.4 Hz`, `<= 0.5%` diff), and amplitude (`<= 1%` diff).
- Done when: `STC-wien-01` passes deterministically on both engines in CI; `SINV10` holds (the v2 golden's bytes on disk are unchanged and it still loads).

### S2.3 Gate: Milestone S2 (dual-engine parity & Orion solver bench) · done
- Lane: sim-tests · Depends: S2.2, context C1.3 (incremental update, for `SB1`/`SB2` incremental evidence) · Read: `sim-plan.md` SB1–SB4, SB7, SINV1–SINV8; `parts-plan.md` PD11 (stress sheets stay fixed); `context-plan.md` C1.7 (bindings read timings)
- Owns: `crates/omnia-bench/benches/sim.rs`, `crates/omnia-bench/src/sim.rs`, `crates/omnia-bench/src/main.rs` (`bench sim` dispatch), new `StressSheet` variants `Modelled1k` and `Modelled10k` in `crates/omnia-bench/src/generate.rs`, the corresponding match arms in `crates/omnia-bench/src/scene.rs` (`Sheet::name`), `docs/measurements/S2.3.md`, `docs/measurements/S2.3/` (runner, validator, and evidence archive)
- Do: add the named modelled stress sheets `Modelled1k` and `Modelled10k` (every part bound to a built-in library definition through public APIs, so `SB2` measures device lowering; every existing `StressSheet` variant stays item-for-item identical for every seed, parts `PD11`); add criterion ERC/lowering bench (`SB1`, `SB2` on the modelled `1k`/`10k`, each in cold, incremental (after one edit, through context `C1.3`) and cached cases, `XD9`) and `bench sim` subcommand (`--circuit wien --engine ngspice|risc` and `--script cancel` for `SB3`, `SB4`; `SB3`'s span includes snapshot and `omnia-circuit` bindings acquisition, `XD9`); run the S2.1 and S2.2 reference circuits and the headless `STC-erc-01`/`STC-erc-03` checks, and record Orion numbers.
- Done when: the S2.1 and S2.2 reference circuit tests pass on both engines and the headless `STC-erc-01` and `STC-erc-03` checks pass. S3.2 owns acceptance of `STC-erc-02`. `SB1`–`SB4` pass on Orion (otherwise record non-reference numbers and set `needs-human`).

---

## Milestone S3: live ERC, Run controls, and virtual instruments in `omnia-app`

### S3.1 `SimController`, toolbar Run controls, and live status-bar ERC · done
- Lane: sim-ui · Depends: S2.3, U1.6, U1.7, U1.8 · Read: `sim-plan.md` SD1, SD2, SD8, SD11, SK9, SQ7; `ui-plan.md` UK3, UK6
- Owns: `crates/omnia-app/src/sim/{mod.rs,controller.rs,erc_bar.rs}`, `crates/omnia-app/Cargo.toml`, `Cargo.lock`, `crates/omnia-app/src/{lib.rs,actions.rs,chrome/toolbar.rs,status_bar.rs,workspace.rs}`, `crates/omnia-app/tests/focus.rs`
- Do: wire toolbar analysis picker (`Transient`, `AC Sweep`, `DC Sweep`, `DC OP`), Run / Pause / Stop buttons, engine switcher (`ngspice` / `RIS-C preview`), live sim-time pill, and debounced (`150 ms`) background ERC indicator in the status bar with click-to-jump diagnostics; handle schematic edits while running per `SQ7`.
- Done when: simulated-input tests cover Run → Pause → Resume → Stop, ERC error blocking Run, and stale invalidation (`SD11`, `XD7`), including replacing the live document with another at the same revision, a `SetParam`-only edit, and an `UpdatePartDef` with unchanged topology and text; `UB3` holds (0 `SheetView` paints on toolbar/sim-time updates).

### S3.2 On-sheet probes, supply rails, and instrument blocks (`XSC1`, `XMM1`, `XBP1`) · done
- Lane: sim-ui, assets · Depends: S1.1, S1.3, T4.3, T5.3 · Read: `sim-plan.md` SD8 (`ERC005`), SD10, SQ5, STC-erc-02, XD5; `canvas-plan.md` Q2; `design/build-omnia.mjs:188-235`
- Owns: `crates/omnia-symbols/` (instrument art; the third `pins.toml` editor after parts `P1.4` and S1.1, `XD5`), instrument part definitions under `library/` (`XD3`), regenerated `crates/omnia-parts/src/generated.rs`, `crates/omnia-sim/src/erc.rs` (`ERC005` only, after S1.3), `crates/omnia-canvas/src/sheet/instruments.rs`, `tests/golden/sim/` (rail & instrument sheet goldens; leaves T3.3's `tests/golden/wien-oscillator-*.png` unchanged)
- Do: render `+12V`/`-12V` supply rail pills (`stage/tag-bg`, `stage/tag-text`), on-sheet `XSC1`/`XMM1`/`XBP1` instrument blocks (`stage/instrument-body`), and channel A/B probe wires/dots (`probe/a`, `probe/b`); add the instrument part definitions (input impedance per `SQ5`) and regenerate the parts catalog. In `erc.rs`, add `ERC005` for unwired instrument ports to document ERC, attributed to the instrument `PartId` and port (S1.3 already validates headless `ProbeSpec`s). Wire instruments strip placement into `Tool::Place`.
- Done when: new goldens in `tests/golden/sim/` render the Wien oscillator with supply rails and `XSC1` matching `workspace-graphite.png` while T3.3's existing goldens remain unchanged; `STC-erc-02` blocks Run with the specified `ERC005` attribution; `cargo xtask parts --check`, `INV6` (no colour literals) and `B10` pass.

### S3.3 Floating Oscilloscope (`XSC1`) · done (Windows golden capture waived 2026-12-08)
- Lane: sim-ui · Depends: S0.4, S3.1, U4.1 · Read: `sim-plan.md` SD4, SD11, SB5, SK6, SK8, SINV9; `ui-plan.md` UK10; `design/build-omnia.mjs:236-288`
- Owns: `crates/omnia-app/src/instruments/{mod.rs,scope.rs}`, `crates/omnia-app/Cargo.toml` (`[[test]]` `scope_golden`), `crates/omnia-app/tests/scope_golden.rs`
- Do: build the floating 2-channel Oscilloscope inside `U4.1`'s frame (`576x468`): pre-allocated waveform buffer drained from `SampleRing` at `SK8` cadence (locked by `S0.4`), timebase (s/div), vertical scale (V/div) & offset per channel, edge trigger (level, rising/falling, channel A/B), measurement cursors, live frequency/Vpp readout.
- Done when: `SINV9` test proves 0 `SheetView` paints and 0 warm Omnia allocations while `XSC1` streams live samples; Windows golden of `XSC1` exists in both themes.
- Note (2026-12-08): owner waived the remaining Windows golden PNG baseline capture (`OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test scope_golden` -> `tests/golden/sim/scope-*.png`) to pre-release follow-up so `S3.3` closes as `done` and unblocks `S3.6`.

### S3.4 Floating Multimeter (`XMM1`) and Bode Plotter (`XBP1`) · done (Windows golden capture waived 2026-12-08)
- Lane: sim-ui · Depends: S3.1, U4.1 · Read: `sim-plan.md` SD4; `ui-plan.md` UK10
- Owns: `crates/omnia-app/src/instruments/{multimeter.rs,bode.rs}`
- Do: build Multimeter (`XMM1`: DC/AC V, DC/AC I, R mode buttons + numeric readout) and Bode Plotter (`XBP1`: log-frequency magnitude dB + phase deg dual plot from `AcResult`, cursors, `-3 dB` & phase-margin markers) inside `U4.1` frames.
- Done when: unit and GPUI test-platform tests verify accurate readouts on `STC-lin-01` and `STC-ac-01`; goldens exist in both themes; `UB3` holds.
- Note (2026-12-08): owner waived the remaining Windows golden PNG baseline capture (`OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test instruments_golden` -> `tests/golden/sim/{xmm1-multimeter,xbp1-bode}-*.png`) to pre-release follow-up so `S3.4` closes as `done` and unblocks `S3.6`.

### S3.5 Results panel (bottom dock) · done
- Lane: sim-ui · Depends: S3.1, U1.7 · Read: `sim-plan.md` SD4, SD13; `ui-plan.md` UK11
- Owns: `crates/omnia-app/src/sim/{mod.rs,results_panel.rs,controller.rs}`, `crates/omnia-app/src/panels/mod.rs`, `crates/omnia-app/src/workspace.rs`, `crates/omnia-sim/src/results.rs`
- Do: populate `U1.7`'s bottom Results dock with tabbed Views: multi-trace waveform plot (for `TRAN`/`AC`/`DC`), Operating Point & Measurements table, Diagnostics/ERC tab (click row focuses item on sheet), and CSV export.
- Done when: tests cover plotting `OP`/`TRAN`/`AC`/`DC` results, clicking an ERC diagnostic to jump to the item, and deterministic CSV export.

### S3.6 Gate: Milestone S3 (live Wien oscillator & instruments check) · done (HS3 signed 2026-12-08)
- Lane: bench, sim-ui · Depends: S3.2, S3.3, S3.4, S3.5 · Read: `sim-plan.md` SINV9, STC-wien-01
- Owns: `crates/omnia-app/src/sim/{controller.rs,mod.rs}`, `crates/omnia-app/src/instruments/{bode.rs,layer.rs,mod.rs,scope.rs}`, `crates/omnia-app/src/workspace.rs`, `crates/omnia-app/tests/{sim_gate_s3.rs,sim_workspace_golden.rs}`, `crates/omnia-app/Cargo.toml`, `tests/golden/sim/wien-oscillator-live.ron`, `docs/measurements/S3.6.md`
- Do: capture Windows goldens for the full workspace running the Wien oscillator with `XSC1` open in both themes; verify `SINV9` / `UB3` (0 sheet paints) and `UB4` (0 idle frames when stopped) locally; stop at `HS3` for the owner's live interactive sign-off on both `ngspice` and `RIS-C`. (Orion certification of `SB5`/`SB6`/`SB8` runs in `S4.4`.)
- Done when: goldens pass (Windows golden PNG capture waived 2026-12-08 to pre-release follow-up), `HS3` is approved by the owner, and non-reference diagnostics are recorded in `docs/measurements/S3.6.md`.
- Note (2026-12-08): owner signed off `HS3` on 2026-12-08 closing `S3.6` and unblocking `S4.4` (Windows desktop golden baseline PNG capture waived on 2026-12-08 to pre-release follow-up). Live `XMM1` wiring populates nodal/differential voltage modes (`DC V`, `AC V`), while `DC I`, `AC I`, and `R` modes remain unpopulated pending `SD10`'s `V = 0` branch-current lowering tracked outside `S3.6` (`omnia-parts`/`omnia-sim`).

---

## Milestone S4: agent simulation tools, bundling, and final Orion gate

### S4.1 Agent / MCP simulation tools (`omnia-agent`) · done
- Lane: sim-agent · Depends: S2.3, A3.4 · Read: `sim-plan.md` SD14, SQ10; `mcp-plan.md` §1, AD7, AD8, AD12, AINV5, §10–§11
- Owns: `crates/omnia-agent/src/sim.rs`, `crates/omnia-agent/src/{catalog.rs,error.rs,service.rs,schema/}`, `crates/omnia-agent/schema/*.json`, `crates/omnia-cli/src/jsonl.rs`, `crates/omnia-cli/tests/{sim_mcp.rs,contract.rs,transcripts/}`, `docs/agent/sim.md`, `docs/agent/omnia-agent.md`, `mcp-plan.md` (§1 out-of-scope update, catalog, `AD7` note for `sim.run` bounded worker execution, and `sim.*`-scoped finite-number amendment to `AD8`/`AD12`), `Cargo.lock`
- Do: update `mcp-plan.md` (§1 simulation bullet, `AD7` worker policy, `AD8`/`AD12` `sim.*`-scoped finite canonical JSON numbers, `XD8`); add `sim.erc` (tier 0, document ERC), `sim.run` (tier 0 + bounded worker process execution as an `A3` cancellable job with progress updates and `engine: ngspice|risc`), `sim.results` (tier 0), and `sim.measure` (tier 0) to `omnia-agent` catalog and schemas (`AINV11`), exposed automatically over CLI and MCP stdio. `sim.run` uses Run preflight for both document ERC and request probe validation (`SD8`, `SD14`). Circuit views stay with `omnia_context`.
- Done when: end-to-end headless MCP test builds an RC filter or Wien oscillator, runs `sim.erc`, runs `sim.run` on both engines, cancels a run cleanly, verifies `AINV5` canonical JSON and `NaN`/`Inf` rejection, and asserts `sim.measure` frequency within `SK5`.

### S4.2 Bundled `ngspice` distribution packaging & final licence audit · done → HS2 (signed 2026-12-08)
- Lane: sim-ngspice · Depends: S0.3, S2.3 · Read: `sim-plan.md` SD12, SINV11, SQ9
- Owns: `scripts/build-ngspice.*` (release bundle packaging), `THIRD_PARTY.md`
- Do: finalise reproducible `SD12` replaceable `libngspice` + `omnia-ngspice-worker` release bundles for Windows and Linux (building on `S1.6`'s CI build script; checksum-pinned, zero GPL code, zero third-party GPL/LGPL dynamic libraries, system C/compiler runtimes excepted, LGPLv2.1 §6 compliant for upstream `src/frontend/numparam`) and record full `ngspice` (BSD-3-Clause + LGPLv2+ `numparam`) + `RIS-C` attribution in `THIRD_PARTY.md`.
- Done when: release bundles pass on Windows and Linux and pass the linked-library audit; `HS2` signed off by owner.
- Note (2026-12-08, HS2): owner sign-off on 2026-12-08 closes `HS2` and defers real Orion Linux / Windows MSYS2 release-bundle execution and linked-library audits to pre-release verification.

### S4.3 First-boot self-test & Preferences simulator settings · done
- Lane: sim-ui · Depends: S4.2, U3.3, U3.5 · Read: `sim-plan.md` SQ6; `design/build-omnia.mjs:536-537`
- Owns: `crates/omnia-app/src/sim/{mod.rs,selftest.rs,controller.rs}`, `crates/omnia-app/src/first_boot.rs`, `crates/omnia-app/src/dialogs/prefs.rs`, `crates/omnia-app/src/persist.rs`, `crates/omnia-app/src/{shell.rs,workspace.rs,theme.rs}`, `crates/omnia-app/tests/{scale.rs,home_firstboot_golden.rs}`
- Do: wire First-boot simulator rows (`ngspice` bundled self-test showing elapsed time on this machine; `RIS-C` preview option) and Preferences default-engine / tolerance settings.
- Done when: First-boot self-test runs `STC-lin-01` in `< 500 ms` off the UI thread and displays verified status; Preferences round-trip persists cleanly.

### S4.4 Gate: Milestone S4 — final Orion certification · done (HS4 signed 2026-12-09)
- Lane: bench · Depends: S3.6, S4.1, S4.3 · Read: `sim-plan.md` SB1–SB8, SINV1–SINV12; `canvas-plan.md` §2.1
- Owns: `crates/omnia-bench/src/ui.rs` (`sim-live` bench script), `crates/omnia-bench/src/main.rs` (`--sim-idle` and `--engine` flags), `crates/omnia-app/src/instruments/scope.rs` (`set_paint_scope` live allocation instrumentation hook), `docs/measurements/S4.4/`, `docs/measurements/S4.4.md`
- Do: add `bench ui --sheet 1k --script sim-live` and `bench idle --shell --sim-idle`; freeze the Milestone S4 Orion campaign script running `SB1`–`SB8` (with `SB1`/`SB2` cold, incremental and cached cases and `SB3` including snapshot and bindings acquisition, `XD9`) plus full `B3`/`B4`/`UB3`/`UB4` checks with live Wien oscillator streaming into `XSC1` on both `ngspice` and `RIS-C`; run ten interleaved repetitions at `100%` and `125%` on Orion (`HS4`).
- Done when: all `SB1`–`SB8` and `SINV1`–`SINV12` pass on Orion and `HS4` is accepted by the owner.
- Note (2026-12-09): owner signed off `HS4` on 2026-12-09, closing `S4.4` and Milestone S4 (accepting the archived `0dd4970` Orion certification campaign + supplemental dev `sim_gate_s3` verification in `docs/measurements/S4.4/orion-2026-12-08/`, including the recorded unattended `--remote` caveats).

---

## Milestone S5: multimeter measurement modes & instrument UX

### S5.1 Multimeter current/resistance lowering and input-loading controls · done
- Lane: sim-core, sim-ui · Depends: S4.4 · Read: `sim-plan.md` SD4, SD8, SD10, SQ5, SINV1–SINV3, SINV8, SINV10, SINV12; `crates/omnia-sim/src/{lib.rs,ir.rs,erc.rs}`; `crates/omnia-app/src/{sim/controller.rs,instruments/multimeter.rs,workspace.rs}`
- Owns: `sim-plan.md`, `sim-roadmap.md`, `crates/omnia-sim/src/{lib.rs,ir.rs,erc.rs}`, `crates/omnia-sim/tests/lowering.rs`, `tests/sim/tests/parity.rs`, `crates/omnia-app/src/{sim/controller.rs,instruments/{mod.rs,multimeter.rs},workspace.rs}`, `crates/omnia-app/tests/sim_gate_s3.rs`
- Do: add `MultimeterFunction` (`Voltage | Current | Resistance`) and `LowerOptions` with `CircuitIr::lower_with_options`, `run_erc_with_options`, and `validate_probes_with_options`; lower `XMM1` in `Current` mode to a `V = 0` branch-current sense source (`SD10`, checked by `ERC004` against self-shorts and ideal voltage-source loops) and in `Resistance` mode to a de-energized `100 µA` DC ohmmeter (`1 GΩ` parallel bleed, `100 GΩ` ground reference bleed, `ERC005` blocking energized circuits, `OL` open detection); wire `MultimeterView` mode selection and `SimController` `MultimeterFunction` / branch-current probe collection through `Workspace` while preserving `UB3` (`0` sheet paints on mode clicks); surface `XMM1`'s active `input_resistance` / `ideal_open` (`SQ5`) loading state and an undoable `Ideal (∞)` toggle directly inside `MultimeterView`, plus concise unavailable-mode hints.
- Done when: unit and dual-engine tests verify `DC I` / `AC I` (including reversed leads and `ERC004` loop rejection) and `R` (standalone/network resistance, `0 Ω` short, `OL Ω` open, and `ERC005` energized-circuit rejection) on `RIS-C` (and `ngspice` where available), `SINV2` determinism holds across all three functions, `MultimeterView` exposes input loading and toggles `ideal_open` cleanly with `Command::SetParam` / undo, and `UB3` (`0` sheet paints on mode switches) holds.

### S5.2 Schematic probe branch-current sensing, differential NetId probes, and readout metrics · done
- Lane: sim-core, sim-risc, sim-ngspice, sim-tests · Depends: S5.1 · Read: `sim-plan.md` SD4, SD8 (`ERC005`), SD10, SD11, SK12, SINV1–SINV3, SINV7, SINV8, SINV12; `docs/omnia-5-review.md` Item 9; `crates/omnia-sim/src/{lib.rs,ir.rs,erc.rs,measure.rs}`; `crates/omnia-sim-{risc,ngspice}/src/engine.rs`
- Owns: `sim-plan.md`, `sim-roadmap.md`, `crates/omnia-sim/src/{lib.rs,binding.rs,ir.rs,erc.rs,measure.rs}`, `crates/omnia-sim/tests/lowering.rs`, `crates/omnia-sim-risc/src/engine.rs`, `crates/omnia-sim-ngspice/src/engine.rs`, `tests/sim/tests/parity.rs`
- Do: add `ProbeTarget::DiffNetIdVoltage { pos: Option<NetId>, neg: Option<NetId> }` and `ProbeTarget::PinCurrent { part: PartId, pin: u32, reversed: bool }` (`SD10`, positive current entering `part` at `pin`, negated when `reversed`); validate both in `validate_probes_with_options` (`ERC005` on missing `NetId`, missing part, out-of-range pin, non-component/non-terminal pin, or unwired pin); lower `PinCurrent` deterministically in `CircuitIr::lower_with_options` by splicing a shared zero-volt `V__probe_<designator>_p<pin>` (`DeviceOrigin::ProbeCurrentSense`) between the schematic net and an internal pin node without mutating `Doc` (`SINV3`), preserving `SINV2`, `SINV12`, `ERC004`, and `SK12`; wire both probe targets across `omnia-sim-risc` and `omnia-sim-ngspice`; add `ProbeMetrics`, `ac_rms`, `measure_probe_trace`, and `measure_probe_samples` in `omnia-sim::measure`.
- Done when: unit, lowering, and dual-engine parity tests verify the Item 9 6 V + 390 Ω + 560 Ω + 1.2 kΩ loop (`2.79 mA` / `-2.79 mA` reversed, steady DC metrics), AC sine + DC offset metrics (`ac_rms` excluding DC), `DiffNetIdVoltage`, multi-pin component and voltage-source pin current, shared-pin probe deduplication, `ERC005` probe validation, `SK12` limits, `SINV2` determinism, and `RIS-C`/`ngspice` parity.

---

### S5.3 FigCraft field meter controls · needs-human (Windows visual review pending)
- Lane: sim-ui · Depends: S5.1 · Read: `sim-plan.md` SD4, SD10, SQ5; `ui-plan.md` UK10, UQ14, UG16; `docs/field-meter.md`; PR #322
- Owns: `crates/omnia-app/src/instruments/{multimeter.rs,layer.rs}`, `crates/omnia-app/src/{key_target.rs,theme.rs}` (theme token registry), `crates/omnia-theme/{canvas-tokens.toml,src/generated.rs,tests/tokens.rs}`, `crates/omnia-app/tests/instruments_golden.rs`, `crates/omnia-plugin/src/tier0.rs` (propagate the new theme tokens through the existing plugin setter), `docs/field-meter.md`, `docs/measurements/S5.3.md`, simulation and UI plans/roadmaps, plugin roadmap integration log
- Do: implement the XMM1 olive LCD, calibrated AUTO bar and bounded five-detent selector, preserving S5.1 electrical controls and cached results. Opt the meter into instrument navigation without moving sheet focus. Static sheet symbols remain a separate canvas task under UB3.
- Done when: range and dial edge cases and GPUI input/paint-isolation tests pass, standard checks pass, and Windows visual review is recorded (needs-human until reviewed).

## Milestone S6: convergence diagnosis and recovery

All of it follows `0.1.0` (`SQ14`, owner, 2026-12-26). Diagnosis (`SD15`) stands alone. Recovery (`SD16`) is a
hypothesis that S6.2 tests first.

```
S6.1 (names nets) -----+
S6.2 (SS3) -> [HS5] ---+-> S6.3 (diagnosis) -> S6.4 (recovery) -> S6.5 (UI), S6.6 (agent)
```

If `HS5` rejects recovery, S6.4 is removed, S6.5 and S6.6 depend on S6.3 instead, and they shrink
to showing and returning the diagnosis.

### S6.1 Name the net on time-step failures · todo
- Lane: sim-core, sim-ngspice, sim-risc · Depends: S2.1 · Read: `sim-plan.md` SD13, SD15, SQ14, SINV7, STC-err-02; `crates/omnia-sim/src/error.rs`; `crates/omnia-sim-{ngspice,risc}/src/error.rs`
- Owns: `crates/omnia-sim/src/error.rs`, `crates/omnia-sim-{ngspice,risc}/src/error.rs`, `crates/omnia-sim-risc/tests/risc_engine.rs`, `crates/omnia-app/src/sim/{controller.rs,results_panel.rs}`, `crates/omnia-agent/src/sim.rs`, `tests/sim/tests/{attribution.rs,parity.rs}`, `docs/plans/sim-plan.md` (`SD13` variant list)
- Do: add `nodes` to `SimError::TimestepTooSmall`; fill it from the node or device instance in the `ngspice` message through `SourceMap`; report a failed initial operating point as `NoConvergence`, not as a time-step failure (`SD15`); update the variant in `SD13`; use it for the Diagnostics jump and the agent's `parts` and `nets`. Request the unsettled signal on `RIS-C`'s `Error::TimeStep` upstream. The `RIS-C` half, with its pin bump, may be a second pull request; S6.1 is `done` only when both halves have merged.
- Done when: `STC-err-02` passes on `ngspice`; `RIS-C` returns empty `nodes` until the pin bump and then passes too; tests cover a message naming a node, one naming a device, one naming neither, and a transient whose initial operating point fails after `optran` prints "timestep too small"; no message attributes a net the engine did not name.

### S6.2 Spike SS3: does recovery rescue real circuits? · todo → HS5
- Lane: sim-tests · Depends: S2.1 · Read: `sim-plan.md` SD13, SD15, SD16, SK2, SK13, SK14, SS3; `AGENTS.md` Measurements; `accuracy-plan.md` EATC6; `accuracy-roadmap.md` EA4.1
- Owns: `tests/sim/src/recovery.rs`, `tests/sim/tests/recovery_spike.rs`, `tests/sim/fixtures/recovery/`, `docs/measurements/S6.2.md`, `docs/measurements/S6.2/`
- Do: collect circuits that pass ERC and fail under `SK2`'s interactive defaults on at least one engine: aim for at least 12 solvable ones, each with an independent reference solution, and at least 4 with no valid solution, including `STC-err-03`. Freeze the circuits, attempts and order before the first scored run. Run each `SK14` adjustment alone and in sequence on both engines, with the re-check. Diagnosis (S6.3) does not exist yet, so the shunt trials use suspect nets listed by hand with each frozen circuit: the nets the engine named, plus any that meet an `SD15` structural cause. Give each attempt a generous fixed stop limit, chosen before the first scored run and reported. Record rescues, wrong answers, time per attempt, attempts stopped by that limit, and which engine fallback had already run. Share circuits with `EA4.1` where they fit. Prototype code stays in `tests/sim`.
- Done when: `docs/measurements/S6.2.md` reports every circuit, including failures and any shortfall against the target counts, and recommends final `SK13`/`SK14` values, with the per-attempt time limit taken from the recorded times and not below the slowest attempt that rescued a circuit. Proposed bar for building S6.4: at least one third of the solvable circuits rescued on at least one engine, and no unsolvable circuit reported as solved. The owner decides at `HS5`.

### S6.3 Failure diagnosis · todo
- Lane: sim-core · Depends: S6.1, S6.2 (`HS5`) · Read: `sim-plan.md` SD8, SD13, SD15, SINV1, SINV2; `crates/omnia-sim/src/{erc.rs,ir.rs,error.rs}`
- Owns: `crates/omnia-sim/src/{diagnose.rs,lib.rs}`, `crates/omnia-sim/tests/diagnose.rs`, `docs/plans/sim-plan.md` (`SD15` limits)
- Do: implement `diagnose_failure` and the `SD15` cause codes, and record the numeric limits in `SD15`. Reuse the ERC and adapter topology checks rather than adding second versions.
- Done when: each cause code has a positive and a negative test; the S6.2 circuits give their recorded causes; rebuilding a circuit in another order gives identical output (`SINV2`); healthy reference circuits produce no structural cause.

### S6.4 Recovery driver · todo
- Lane: sim-core, sim-ngspice, sim-risc, sim-tests · Depends: S6.3, `HS5` approving `SD16` · Read: `sim-plan.md` SD6, SD10, SD16, SD17, SK11–SK14, SINV3, SINV5, SINV10, SINV13, SINV14, STC-err-03, STC-rec-01
- Owns: `crates/omnia-sim/src/{recover.rs,results.rs,netlist.rs,ir.rs,lib.rs}`, `crates/omnia-sim-{ngspice,risc}/src/engine.rs`, `tests/sim/tests/recovery.rs`
- Do: build the attempt driver, the `.nodeset`, integration-method and shunt support it needs, internal node-voltage capture, the re-check, and `Provenance` on `SimResult`. Default runs keep byte-identical netlists.
- Done when: `STC-err-03` and `STC-rec-01` pass on both engines, with an explicit test timeout that covers `6` attempts at the `SK13` limit; attempts and order are repeatable (`SINV14`); Stop during any attempt meets `SK11` with no orphan process; `Doc::revision()` never changes; existing netlist snapshots are unchanged.

### S6.5 Results panel: diagnosis, Find a fix and Approximate badge · todo
- Lane: sim-ui · Depends: S6.4 (S6.3 if `HS5` rejects recovery) · Read: `sim-plan.md` SD11, SD15, SD17, SQ11, SQ12, SINV9, SINV13; `ui-plan.md` UB3, UINV11, UINV12
- Owns: `crates/omnia-app/src/sim/{controller.rs,results_panel.rs}`, `crates/omnia-app/src/instruments/{scope.rs,multimeter.rs,bode.rs}`, `docs/plans/ui-plan.md`
- Do: show causes in Diagnostics with jump-to-part; add **Find a fix** with progress and Stop; list the attempts; add the badge to Results and instruments and the CSV column suffix.
- Done when: GPUI tests cover success, approximate success, failure, Stop, and a document edit during recovery (`SQ7`); an approximate result is marked on every surface (`SINV13`); keyboard access works; mode changes cause 0 sheet paints (`UB3`).

### S6.6 Agent support in `sim.run` · todo
- Lane: agent · Depends: S6.4 (S6.3 if `HS5` rejects recovery) · Read: `sim-plan.md` SD14, SD17, SQ13; `mcp-plan.md` AD7, AD8, AD12, AINV5
- Owns: `crates/omnia-agent/src/{sim.rs,error.rs,catalog.rs,schema/}`, `crates/omnia-cli/tests/sim_mcp.rs`, `docs/plans/mcp-plan.md`
- Do: add `recover` and state the `SK13` worst case in the `omnia_sim_run` policy row, return the diagnosis on every engine failure, and return provenance from `sim_results` and `sim_measure`. Add no tool and expose no raw tolerances.
- Done when: a request without `recover` behaves as before, apart from the added diagnosis; schemas and golden payloads cover all three modes; approximate results are marked in both read tools; cancelling the job stops the current attempt; the document revision is unchanged.

---

## Log

```
2026-11-23 S0.1 done — Authored `sim-plan.md` and `sim-roadmap.md` against Omnia `main`
                       (`b046bbb`) and `Reid-Engineered/RIS-C` (`24710eaf`, BSD-3-Clause),
                       incorporating the 2026-11-23 owner decisions: dual engines (`ngspice`
                       bundled + pinned `risc-c` adapter `omnia-sim-risc`) in parallel from
                       Milestone S1 with `ngspice` as differential oracle (`SD1`); full analog
                       core (`OP`, `TRAN`, `AC`, single-source `DC`, `SD2`); passives
                       (including potentiometer), sources and VCVS/VCCS, diode, BJT, MOSFET,
                       behavioral/macromodel op-amp `.subckt`s (`SD3`); Oscilloscope (`XSC1`),
                       Multimeter (`XMM1`), Bode Plotter (`XBP1`), and Results dock (`SD4`).
                       Registered `S`-prefixed ids (`SB`, `SK`, `SD`, `SINV`, `STC`, `SS`,
                       `SQ`, `HS`, `S0.1`…) in `AGENTS.md` (also bringing Hard Rule 4 up to
                       date with `HA*` and `UH*`) and linked Stage 3 in `ROADMAP.md`. Addressed
                       all independent review findings (F1–F17) from an independent model review and
                       rewrote the roadmap around the existing `RIS-C` crate (23 tasks across
                       Milestones S0–S4 instead of re-implementing a SPICE solver in-repo).
                       Next step: `S0.2` (`HS1`) owner review of `SQ1`–`SQ10` and `SD6`–`SD14`.
                       No code or dependency changes.
2026-11-23 S0.2 done — HS1 signed 2026-11-23 by the coordinating agent under the owner's
                       delegation of that date, against `main` `0e8cb21`, parts plan #85
                       (`4bee8d5`) and context plan #100 (`6a50b28`). Answers: `SQ1`, `SQ3`,
                       `SQ5`, `SQ6`, `SQ7`, `SQ9`, `SQ10` default kept; `SQ2` replaced by `XD2`
                       (user-facing `M` = mega, parts `PK4`/`PQ2`; SPICE syntax only inside
                       decks; `ERC007` retired); `SQ8` default behaviour kept, delivered by the
                       generic op-amp's part definition binding at placement (`XD3`); `SQ4`
                       default kept (allow-git pinned SHA) with an open owner action: before
                       S1.5 merges, make `RIS-C` public or provide a read-only CI token (added
                       to human checkpoints). `SD6`, `SD7`, `SD8`, `SD10`, `SD12`, `SD13`,
                       `SD14` DECIDED and amended per cross-plan decisions XD1–XD9
                       (coordinator, owner-delegated, 2026-11-23); `SD9` rewritten per `XD1`
                       (props, `part_props`, `SetPartProp` and the sim RON bump withdrawn; sim
                       keys are typed parameters, parts `PK12`) and DECIDED; `SD5` stays
                       HYPOTHESIS until `SS1`; `SD11` keeps DECIDED with the `XD7` stale rule.
                       Applied XD1–XD9 to sim-plan §2, §4 (`SK1`, `SK10`), §5, `SD3`, `SD7`
                       (lowering in `omnia-sim` from `Circuit::bindings`; many-to-many
                       source maps), `SK10` ground evidence matching context `CK4`, `SD8`
                       (crosswalk table matching context §9.4, `ERC002` citing its ASCII case
                       folding and blank designators, `ERC008` Error/Warning split),
                       `SD10`, `SD13`, `SD14`, a new XD summary in §6, `SINV2`, `SINV6`,
                       `SINV10`, `SINV12`, `STC-erc-01`, `STC-wien-01`, §10, §11, §12, §13
                       (doc row replaced by parts `P2.1`–`P2.3`) and §14 (Answer column), and
                       budgets per `XD9` (thresholds unchanged). Roadmap: S1.1 now waits for
                       parts `P2.3` and `P1.4` and owns only symbols and the symbol class;
                       S1.2 waits for context `C1.9` (`Circuit::bindings`, `XD4`),
                       consumes embedded definitions and contributes to the shared `library/`;
                       S1.3 implements the crosswalk; S2.2 builds a separately modelled Wien
                       fixture from the unmodified v2 golden. New rules not spelled out by
                       XD1–XD9, for review: `ERC003` covers a connected `Component` part whose
                       binding is `None` (every migrated v2 part); rails and instruments are
                       lowered by symbol class with a typed rail-voltage parameter (proposed
                       `dc`). Requests logged for other plans (sim-plan §13): parts — `PK4` unit
                       tokens and whitespace, a rail-voltage parameter and one-pin rail binding,
                       and the `XD7` `omnia-doc` order now skipping S1.1; context — nothing
                       further (its §15 sim items are applied here). Rule-1
                       scan of both files: no company named; standard component numbers kept
                       only as compatibility notes, with generic library and fixture ids per
                       parts `PD11`. Docs only; nothing measured; no dependency added.
                       Review of #104 (head `7d7e8ff`), coordinator decisions, against parts
                       #85 `66f9e49`: (1) S2.2's Wien fixture uses headless probe
                       specifications; `ERC005` moves to new `STC-erc-02`, scheduled with
                       S3.2 (which now also owns `ERC005` in `erc.rs`). (2) `ERC003` is the
                       shared parse-failure case only; new simulation-only `ERC009` "no
                       simulation model" for a connected component with binding `None`;
                       `ERC001` uses context `ground.missing`'s non-`Ground`-part condition.
                       (3) `SD3` supply contract: bindings declare `supply_terminals` and
                       `implicit_supply`, read by both lowering and ERC; partial supplies are
                       an `ERC008` Error; requested for parts `EmbeddedSimBinding` (§13). (4)
                       Rails use parts' `rail` primitive and `dc`; the rail name is the
                       display text of a rail part (no `primary_param`); new `ERC010`
                       "conflicting rail voltage"; S1.1 owns the rail symbols and all
                       sim-contributed library definitions, S1.2 owns lowering only (read as
                       covering every extra `SD3` definition, not only rails). (5) The shared
                       placement helper (parts `P2.4`) embeds a symbol's catalog definition;
                       S1.1 depends on `P2.4` and verifies the generic op-amp's default
                       binding; requests logged for parts (helper default) and the UI roadmap
                       (U4.2, U5.2 placement through the helper). (6) S2.3 depends on context
                       `C1.3` and adds named `Modelled1k`/`Modelled10k` stress sheets;
                       existing sheets never change. Nit: the S0.1 entry no longer names a
                       commercial review tool (hard rule 1). §13 parts items answered at
                       `66f9e49` are marked answered; context asked to add `ERC009`/`ERC010`
                       to its crosswalk. Docs only.
                       Owner update 2026-11-23: `SQ4` resolved — the owner made
                       `Reid-Engineered/RIS-C` public, so no CI token is needed; the pending
                       owner action is removed from the human checkpoints and from S1.5's gate
                       and ownership (the `allow-git` entry pinned to a reviewed SHA stays).
                       The owner approved this round's blocking fixes.
2026-11-23  S0.2      Re-review of #104 at `6d1a0d6` (blocking fixes approved by the owner).
                       Cross-plan decisions XD1–XD9 (coordinator, owner-delegated, 2026-11-23):
                       align `SD3` and S1.1–S1.3 with parts `PD5` `SupplyDecl` and use `C1.9`
                       net membership for `ERC008`. S1.1 verifies the default binding with
                       `Catalog::place_symbol` (also the picker and agent handoff); S2.2
                       selects its dual-JFET definition by source id with `Catalog::place_command`.
                       `SD7` and S1.2 reject a mismatched lineage or revision, test divergent
                       forks at equal revisions (`CD18`), retain the pair for `SD11` stale checks,
                       and verify `NodeId` cannot convert to or from `CircuitKey` or `NetKey`.
                       `STC-erc-01` checks zero resistance at v3 load. S2.3 gates the reference
                       circuits and headless ERC and owns the `SceneChoice::name` match arms.
                       S3.2 owns `STC-erc-02` and catalog regeneration. Run-request validation
                       reports headless `ERC005` by probe name and requested net. §13 records
                       the answers in parts #85 `136a2dd` and context #100 `674a7d3`; `SQ4` now
                       asks how to fetch the dependency. Documentation only.
2026-11-23 S0.2 review fixes — independent review of 63a2cb3 and 0cb7f3d (coordinator fixes,
                       owner-delegated). Plan heads refreshed to parts `1d162f9` and context
                       `eee05c4`; §13 placement row matches parts §14 (canvas `T5.3` provider hook,
                       UI `U5.2` installs `Catalog::place_symbol`); `UTC-open-bad` and File > Open
                       `check_doc` go to whichever of `P2.3` and `U2.3` merges second; S2.3 owns
                       `Sheet::name` (the earlier entry's `SceneChoice::name` does not exist);
                       headless-probe `ERC005` moves to S1.3 as `STC-erc-03` (`validate_probes`),
                       so S4.1's Run preflight needs no S3.2, which keeps instrument-port `ERC005`
                       (`STC-erc-02`); S1.2 declares `Analysis` and `ProbeSpec`; `run_erc` and
                       `validate_probes` return `Result` and refuse stale `(lineage, revision)`
                       bindings (`CD18`). Documentation only.
2026-11-25 S0.4 SS2 needs-human — Windows diagnostics: median run p99 0.840 ms
                       at 30 Hz and 0.814 ms at 60 Hz, zero sheet paints, warm Omnia
                       allocations, dropped pairs or missed refreshes. Orion pending
                       (SB5, SB6, SK6, SK8, SINV9); SK8 stays at 30 Hz. Standard
                       checks and focused spike tests pass. Evidence and owner command
                       in docs/measurements/S0.4.md.
2026-11-25 S0.4 review polish — SS2 uses a shared pair ring (SK6 capacity, D8
                       per-channel wording) and frame-counted SK8 cadence. S3.3
                       should use per-channel rings or update the plans if it
                       adopts the shared ring. The Windows notes explain the 60 Hz
                       empty updates and preserve the rationale for the rerun.
2026-11-25 S0.3 SS1 needs-human — Built ngspice-47 libngspice-0.dll on Windows
                       (MSYS2 UCRT64 GCC 15.2.0, tarball SHA-256 894e6496...675f)
                       with --with-ngshared --disable-debug --enable-xspice
                       --disable-cider --disable-klu --disable-osdi
                       --disable-openmp --without-x --with-readline=no
                       --with-editline=no --with-fftw3=no and skipped
                       src/xspice/icm (no table.cm). Dynamic audit (objdump/ldd):
                       zero third-party GPL/LGPL DLLs (only OS/UCRT/MinGW
                       runtimes). Static source audit found upstream ngspice-47
                       unconditionally links src/frontend/numparam (LGPLv2+)
                       into libngspice (flagged in S0.3.md for owner decision
                       on SD12/SINV11 before S1.6/HS2; neither weakened here).
                       Windows diagnostics (non-certifying, 10 rotating reps):
                       cold worker Wien first-sample 15.17 ms p99 (cold OP
                       14.06 ms, warm 1.00 ms vs 0.59 ms in-proc; SB3 < 150 ms);
                       binary IPC streaming 748k pts/s / 1.50 MS/s vs 780k pts/s
                       in-proc (~4.3% overhead, ~15x over 100 kS/s); worker hard
                       kill 2.25 ms p99 with 0 orphans (SINV5) whereas upstream
                       Windows bg_halt Sleep(100) makes in-proc cancel 109.00 ms
                       and coop+wait 114.49 ms (exceeding SB4 100 ms). SD5 stays
                       HYPOTHESIS pending Orion run via docs/measurements/S0.3/run-orion.sh.
2026-11-25 S0.3 review fixes — Addressed PR #141 independent review findings
                       (all 5): enforced process-global singleton InstanceGuard,
                       removed Sync, serialized FFI via &mut self and safe Drop
                       (bg_halt + join + detach before library unload); applied
                       50 ms SK11 deadline across total cancel+exit+reap,
                       distinguished RunDone from Cancelled, and surfaced OS
                       PID liveness errors via io::Result<bool>; added pre-alloc
                       IPC count/batch-size bounds and negative tests; stamped
                       run-orion.sh source/build reuse by SHA-256 + flags and
                       replaced head pipes with pipefail-safe awk; fixed even-N
                       medians, scrubbed DLL paths, removed trailing blank line
                       in ss1-windows.txt, rebuilt libngspice-0.dll and
                       re-measured Windows diagnostics (0 coop stops, 50/50
                       hard-kill fallbacks, 0 orphans). Status stays needs-human.
2026-11-25 S0.3 second review fixes — Addressed PR #141 second independent review
                       findings (all 5): updated `NgspiceLib::Drop` to pin library,
                       callback state, and singleton guard for the process lifetime
                       whenever a background solver thread was ever started (avoiding
                       unload of detached/unjoined solver threads); required `bg_halt`
                       success and live running state before crediting
                       `halted_by_cancel`; checked total 50 ms `SK11` deadline before
                       and after `child.try_wait()` before crediting cooperative reap;
                       enforced `MAX_CHANNELS` pre-allocation inside `decode_str_list`
                       with complete 65-probe tests; resolved relative `work_dir` to an
                       absolute path in `run-orion.sh`; removed redundant OS vendor word
                       in `S0.3.md` and qualified PR #141 `SB4` claim cleanly. Status
                       stays needs-human.
2026-11-25 S0.3 third review fixes — Addressed PR #141 third independent review
                       findings (all 4): latched background-run pinning across
                       `NgspiceLib::command`, `start_tran_bg`, `is_running`, and
                       `cb_bg_thread_running` (and aligned `S0.3.md` table);
                       required `status.success()` for cooperative cancel exits,
                       rejected premature `Eof` before `Cancelled`, and separated
                       `CancelMode::CooperativeLateReaped` from `HardKilled` in
                       `worker_client.rs`/`bench_ss1.rs`; cleared `CDPATH` for
                       directory resolution in `run-orion.sh`; stripped the redundant
                       OS vendor prefix in `conditions.ps1` and both Windows
                       condition snapshots. Status stays needs-human.
2026-11-25 S0.3 fourth review fixes — Addressed PR #141 fourth independent review
                       findings (all 3): made raw `command`/`reset_circuit`/
                       `load_circuit` helpers private in `ngspice.rs`, latched pinning
                       before any `bg_*` (non-halt), `controlswait`, `source`, or
                       `.control` call, and updated `S0.3.md` accordingly; checked
                       `child.kill()` success and OS host-kill exit status in
                       `worker_client.rs` so pre-kill exits cannot inflate `HardKilled`
                       or hide nonzero exits; removed third-party review-tool names
                       from the roadmap log. Status stays needs-human.
2026-11-25 S0.3 fifth review fixes — Addressed PR #141 fifth independent review
                       findings: replaced `Child::kill()` on Windows with direct
                       Win32 `TerminateProcess(..., HOST_KILL_EXIT_CODE)` (`0x50304B49`)
                       and `is_host_kill_status` in `worker_client.rs`, updated
                       `CancelMode::CooperativeLateReaped` docs, and added a real
                       subprocess regression test covering already-exited `0`/`1`/`2`
                       and live host termination; updated `S0.3.md` to list all nine
                       public `NgspiceLib` methods accurately. Status stays needs-human.
2026-11-29 S1.1 done — Added `SymbolClass` (`Component`, `Ground`, `PowerRail`, `Instrument`,
                       `Probe`) to `omnia-symbols` (`SD10`, `XD5`, kept separate from `PD5`
                       per-pin roles) and updated `xtask/src/symbols.rs` to require explicit
                       contiguous `id` (`0..N`) and `class` (plus optional workspace-relative
                       `svg` path) in `crates/omnia-symbols/pins.toml`, keeping existing
                       `SymbolId(0..=7)` unchanged (`XD5`). Appended 11 v1 analog and supply
                       rail symbols (`SymbolId(8..=18)`): `Inductor-COM-Air`,
                       `Source-COM-Square`, `Source-COM-Current`, first-party 4-terminal
                       `Source-Omnia-VCVS` and `Source-Omnia-VCCS`, `Transistor-COM-BJT-NPN`,
                       `Transistor-COM-BJT-PNP`, `Transistor-COM-MOSFET-N-Enhancement`,
                       `Transistor-COM-MOSFET-P-Enhancement`, and `PowerRail`-class
                       `Power-Omnia-RailPos` and `Power-Omnia-RailNeg`; regenerated
                       `crates/omnia-symbols/src/generated.rs`. Contributed 18 `SD3`/`SD10`
                       built-in definitions under `library/parts/**` (26 total) and 4 `CC0-1.0`
                       models under `library/models/**` (`bjt-gp.lib`, `mosfet-enh.lib` with
                       3-terminal discrete wrappers around Level-1 NMOS/PMOS `.model`s,
                       `opamp-jfet.lib`, `opamp-gp.lib` built strictly from `R`/`C`/`E`/`G`/`D`
                       with explicit `SupplyDecl` pins `8`/`4`), plus `inductor`,
                       `vsource-pulse`, `isource-dc`, `vcvs`, `vccs`, and 7 `rail` definitions
                       (`rail-pos-{3v3,5v,12v,15v}`, `rail-neg-{5v,12v,15v}`, `dc` param, no
                       `primary_param`), recorded in `THIRD_PARTY.md` (`PK11`, `XD3`). Fixed
                       1-parameter slice formatting in `xtask/src/parts.rs` so generated
                       output matches `rustfmt`, regenerated `crates/omnia-parts/src/generated.rs`,
                       and updated symbol-table/count assertions in
                       `crates/omnia-app/src/parts/picker.rs` and
                       `crates/omnia-parts/src/catalog.rs`. No `omnia-doc` edits (`XD1`).
                       Verified `cargo xtask parts --check`, `cargo fmt --all --check`,
                       workspace and `omnia-bench` (`scene-counts,readback`) clippy,
                       `cargo deny check`, `INV12`, `Catalog::place_symbol` on `IC-COM-OpAmp`
                       (`SQ8` + ordered `+15 V`/`-15 V` `SupplyDecl`), all 84 golden images
                       (12 sheet + 72 overlay, 0 differing pixels), stress-sheet fingerprints,
                       and workspace tests locally on Windows; CI repeats standard checks.
                       Rule-1 scan clean; no budgets measured; no dependency added.
2026-11-29 S1.1 done (review fixes) — Addressed all three findings from independent review of
                       `7e1caf0`: (1) P1 — replaced both NPN and PNP cards in
                       `library/models/transistors/bjt-gp.lib` with independently authored,
                       clean textbook Gummel-Poon parameters under `CC0-1.0` (removing the
                       copied manufacturer-card decimal coefficients) and regenerated
                       `crates/omnia-parts/src/generated.rs`; (2) P2 — updated
                       `crates/omnia-parts/src/embed.rs` (`place_embedded`, documented in
                       `catalog.rs` and `S1.1` **Owns**) so `PrimitiveKind::Rail` definitions
                       (`primary_param: None`) default `Part::value` to the preset rail name
                       derived from `dc` (`"+5V"`, `"-12V"`, `"+3.3V"`, etc.) and accept
                       explicit printable rail names via `place_symbol`/`place_command_with_value`
                       while keeping `dc` as a separate typed parameter (`SD10`), verified by
                       `s1_1_sd10_rail_placement_sets_distinct_preset_or_explicit_names_keeping_dc_separate`;
                       (3) P2 — changed `[params.period]` `min` from `"0"` to `"1p"` across all
                       four pulse-capable source definitions
                       (`library/parts/sources/{vsource-pulse,isource-dc,vsource-ac,vsource-dc}.toml`),
                       added `s1_1_pulse_sources_refuse_zero_period` covering all four, and
                       recorded the defensive `period <= 0` diagnostic for previously embedded
                       sources in `S1.2`.
                       Re-ran `cargo xtask parts --check`, `cargo fmt --all --check`, workspace
                       and `omnia-bench` clippy, `cargo test -p omnia-parts -p omnia-symbols -p xtask`,
                       `cargo deny check`, and Rule-1 scan locally.
2026-11-29 S1.2 done — Created GPUI-free crate `omnia-sim` (`crates/omnia-sim/Cargo.toml`,
                       `crates/omnia-sim/src/{lib.rs,binding.rs,ir.rs,netlist.rs}`,
                       `crates/omnia-sim/tests/{lowering.rs,properties.rs}`) with zero GPUI,
                       async, `omnia-app`, `omnia-agent`, or runtime `omnia-parts` dependency
                       (`SINV1`, `XD8`; added `omnia-sim` to `xtask/src/main.rs` `INV12` check).
                       Declared `Analysis` (`OP`/`DC`/`AC`/`TRAN`), `AcSweep`, `ProbeSpec`,
                       `ProbeTarget`, `SolverOptions` (`SK2`/`SK3`), `StaleBindings` (`CD18`),
                       and `SK12` circuit limits. Implemented typed embedded-definition lowering
                       via `Doc::part_def`/`Doc::part_def_id`/`Doc::part_params`/
                       `Doc::resolved_param` (`XD3`, `PD5`, `PK12`), shared `SupplyStatus` /
                       `classify_supply_status` for the `SD3`/`SQ8` supply contract (all 4 cases),
                       defensive `PULSE` `period <= 0` diagnosis before deck emission, insertion-
                       order-independent `CircuitIr::lower(doc, bindings, analysis, probes)`
                       (`SD7`, `CD18` lineage+revision check, `SK10`/`CK4`/`SQ3` ground collapsing
                       to `NodeId(0)`, `SD10` ASCII-case-folded rail joining and `ERC010` conflict
                       refusal, potentiometer split, dependent sources `E`/`G`/`F`/`H`, switch `S`,
                       deduplicated `.model`/`.subckt` decks, complete many-to-many `SourceMap`
                       `SINV12`), and plain-number deterministic SPICE emitter (`netlist.rs`,
                       `SK1`, `SINV6`: `10M` -> `1e7`, bit-for-bit `f64` round-trip). Verified
                       `SINV1`, `SINV2` and `SINV6` property tests, `SINV12`, `CD18` stale
                       revision and same-revision divergent-fork refusal, 10 `compile_fail`
                       doctests proving `NodeId` has no conversion with `CircuitKey`/`NetId`/
                       foreign key types (`CK1`, `XD4`), all 4 `SupplyDecl` cases, `cargo fmt
                       --all --check`, workspace and `omnia-bench` (`scene-counts,readback`)
                       clippy, `cargo test -p omnia-sim -j 2`, `cargo test -p xtask -j 2`,
                       `cargo deny check`, wiki unittests, and `git diff --check` locally on
                       Windows; CI repeats full workspace tests. Rule-1 scan clean; no external
                       crate added; no budgets measured.
2026-11-29 S1.2 done (review fixes) — Addressed all pass-1 independent review findings on
                       `acbd4e4`: (1) refused supply rails shorted to reference ground
                       (`LowerError::RailShortedToGround`) and distinct rail names shorted onto
                       one solver node even at equal voltage (`LowerError::ShortedRails`) with
                       deterministic `PartId` attribution (`SD10`/`ERC004`); (2) extracted
                       top-level `.model` and `.subckt` symbols (ignoring `*` comments and
                       nested `.subckt`-local definitions) and refused ASCII case-insensitive
                       clashes across distinct embedded decks or against synthesized `SW_MOD_*`
                       switch models (`LowerError::ConflictingSpiceDefinition`, while identical
                       embedded decks still deduplicate cleanly); (3) sealed `LoweredAnalysis`
                       behind a private constructor with `FiniteF64` fields (`LoweredAnalysisKind`
                       read-only view + `compile_fail` doctest) and validated `SolverOptions`
                       (`SolverOptions::validate` -> `EmitError`, rejecting non-finite/non-positive
                       tolerances, `itl1 == 0`, `temp_c <= -273.15`, and cross-circuit DC source
                       mismatches instead of silently falling back to `INTERACTIVE`); documented
                       that `Instrument`/`Probe` `SQ5` 10 MOhm input-impedance lowering joins in
                       `S3.2` when those symbols exist. Added regression unit tests for every
                       finding and re-ran `cargo fmt --all --check`, workspace clippy,
                       `cargo test -p omnia-sim -p xtask -j 2`, `cargo deny check`, wiki
                       unittests, and `git diff --check` locally on Windows.
2026-11-29 S1.2 done (pass-2 review fixes) — Addressed pass-2 independent review finding `B1`
                       and nit `N1` on `dc668db`, and merged `origin/main` (`a82bdce`, preserving
                       both `omnia-plugin` and `omnia-sim` in `Cargo.lock`): (1) `B1` — extended
                       embedded SPICE deck screening in `crates/omnia-sim/src/ir.rs`
                       (`LowerError::DisallowedDeckCard` with deterministic `PartId` attribution)
                       to permit only `.model` and `.subckt ... .ends` at top level (refusing
                       top-level stray devices, `.param`, `.end`, `.options`, `.temp`, analysis
                       cards, etc.) and to refuse global-effect directives (`.end`,
                       `.opt`/`.option`/`.options`, `.temp`, analysis/output/control cards,
                       `.ic`, `.nodeset`, `.global`, `.include`/`.inc`/`.lib`) at any nesting
                       depth including inside `.subckt ... .ends`; (2) `N1` — bound
                       `LoweredAnalysis` to its originating `(DocLineage, revision)` and verified
                       lineage, revision, device kind, origin, and `spice_name` in
                       `emit_netlist_with` (`EmitError::AnalysisSourceMismatch`). Added
                       regression tests for all disallowed deck cards, cross-circuit `V1` DC
                       mismatch, and all built-in `library/` model/subckt definitions; re-ran
                       `cargo fmt --all --check`, workspace and `omnia-bench` clippy,
                       `cargo test -p omnia-sim -p xtask -j 2`, `cargo deny check`, wiki
                       unittests, and `git diff --check` locally on Windows.
2026-11-29 S1.2 done (pass-3 review fixes) — Addressed pass-3 independent review finding `B1-a`
                       on `9442c13`: replaced the exact-word directive deny-list in
                       `crates/omnia-sim/src/ir.rs` with an explicit subcircuit dot-directive
                       allow-list (`.model`, `.subckt`, `.ends`, `.param`, `.func`) and SPICE
                       head-token splitting on ASCII whitespace, vertical tab (`\x0b`), `(`, `,`,
                       and `=`, closing vertical-tab and engine prefix-match bypasses (`.temp\v150`,
                       `.tempX`, `.measX`, `.save`, `.print`, `.pss`, etc.) while keeping local
                       `.param`/`.func` inside `.subckt ... .ends` permitted; added regression
                       tests in `crates/omnia-sim/tests/lowering.rs` and re-ran fmt, clippy,
                       `omnia-sim` + `xtask` tests, `cargo deny check`, wiki tests, and
                       `git diff --check`.
2026-11-29 S1.2 done (pass-4 review fixes) — Addressed pass-4 independent review finding `B1-b`
                       and nit `N1` on `5ca4ebb`: trimmed and split `.model`/`.subckt` names with
                       `is_spice_head_delim`, refused empty `.model`/`.subckt` names and
                       delimiter-leading lines (e.g. `(stray)`) fail-closed as
                       `DisallowedDeckCard`, added `.model(X`, `.model,X`, `.subckt,X` clash
                       regressions in `crates/omnia-sim/tests/lowering.rs`, and re-verified fmt,
                       clippy, `omnia-sim` + `xtask` tests, `cargo deny check`, wiki tests, and
                       `git diff --check`.
2026-11-29 S1.3 done — Implemented deterministic ERC engine in `crates/omnia-sim/src/erc.rs`
                       (re-exported from `crates/omnia-sim/src/lib.rs`): `run_erc(doc, bindings)`
                       and `validate_probes(doc, bindings, probes)` returning
                       `Result<Vec<ErcDiagnostic>, StaleBindings>` with upfront `(lineage, revision)`
                       verification (`CD18`), `ErcSeverity`, `ErcCode` (structurally omitting
                       retired `ERC007`, `XD2`), and `blocks_run` (`SD8` Run gate). Implemented
                       `ERC001` (missing declared ground with non-`Ground`-part condition and
                       `ground.name_only` `GND`/`AGND`/`DGND`/`PGND`/`VSS` hint, `SK10`/`SQ3`/`CK4`),
                       `ERC002` (context §9.4 ASCII case-folding duplicates with blank designators
                       excluded), `ERC003` (defensive `PD6`/`PD10` typed parameter & sim-bound
                       validation plus legacy unmodelled `PK4` value parse check), `ERC004`
                       (deterministic spanning-forest cycle & self-loop detection over ideal
                       voltage sources and supply rails), `ERC005` headless probe validation in
                       `validate_probes` (`STC-erc-03`, reporting probe name and requested net with
                       no `PartId`), `ERC006` (floating pin / single-pin net Warning with
                       `PinRole::NoConnect` exempt, `PD5`), `ERC008` (shared `classify_supply_status`
                       `SD3`/`SQ8` Error/Warning split), `ERC009` (connected unmodelled `Component`
                       Error with replacement hint), and `ERC010` (conflicting rail voltage Error
                       naming every rail part in the group, `SD10`), sorted deterministically by
                       severity, code, geometry, content tie-breaks, and item id (`SINV2`). Verified
                       `STC-erc-01` (including v3 `Doc::load` refusal of `resistance = 0` and
                       defensive internal typed `ERC003` fixtures), `STC-erc-03`, `CD18` stale
                       revision & same-revision divergent-fork refusal, `SINV2` insertion-order
                       determinism and `SINV3` immutability property tests, `cargo fmt --all --check`,
                       `cargo clippy -p omnia-sim --all-targets -- -D warnings`, and full
                       `cargo test -p omnia-sim` (15 unit + 18 lowering + 3 property + 11 doctests,
                       including `SINV1`) locally on Linux; full workspace clippy/tests and
                       `cargo deny check` left to CI. Rule-1 scan clean; no dependency added;
                       no budgets measured.
2026-11-30 S1.3 done — Review fixes (PR #180): `run_erc` now raises an Error wherever
                       `CircuitIr::lower` would refuse the part: `ERC009` for a `PowerRail`-class
                       part with binding `None` (connected or not), a symbol outside the library,
                       a part without its embedded definition, and a primitive whose terminal count
                       differs from its arity; `ERC003` for controlled sources missing `gain`
                       (VCVS, CCCS), `gm`/`gain` (VCCS) or `rm`/`transresistance`/`gain` (CCVS).
                       `ERC003`'s defensive predicate keeps the `PK7` string cap. `ERC008` and
                       source-branch `ERC004` messages name the symbol for blank parts. `SD8` records
                       the widened `ERC009` predicate and the sort order. Follow-up for the
                       `omnia-doc` owner: expose `part_def::check_value` so `ERC003` calls the
                       `PD6` predicate instead of mirroring it (`XD6`). Not changed: `ERC006` still
                       warns on an op-amp's open supply pins under the implicit supply, since it
                       shares the context `pin.unconnected` predicate (`XD6`); left for the owner.
                       Ran `cargo fmt --all --check`, `cargo clippy -p omnia-sim --all-targets -- -D
                       warnings` and `cargo test -p omnia-sim` on Linux; the rest left to CI.
2026-11-30 S1.3 done — Self-check fixes (PR #180): the owner signed off on the widened
                       `ERC009` predicate (recorded in the `SD8` heading); the `SD3` unmodelled-parts
                       bullet and the context plan section 9.4 `ERC003` crosswalk row now name
                       `PowerRail` parts; added a test for the VCCS (`gm`, `gain`) and CCVS (`rm`,
                       `transresistance`, `gain`) fallback chains and non-real required parameters.
                       Ran `cargo fmt --all --check`, `cargo clippy -p omnia-sim --all-targets -- -D
                       warnings` and `cargo test -p omnia-sim` on Linux; the rest left to CI.
2026-11-30 S3.2 done — Added catalog-backed XSC1, XMM1 and XBP1 symbols and strip placement
                       (SD10, XD3, XD5). Input loads default to 10 MΩ to ground and support
                       ideal open (SQ5). Document ERC reports an unwired channel by instrument
                       and stored port (SD8, STC-erc-02). The Wien sheet goldens cover rail
                       pills and coloured probe leads in both themes at three scale factors.
                       The full instrument-sheet warm paint test counted zero Omnia allocations
                       across 20 frames (B10, Windows). Sheet colours come from theme tokens
                       (INV6). The T3.3 image files match the base byte for byte.
                       Outside the ownership list, `sim-plan.md` and this roadmap record the
                       contract and result. `Cargo.lock`, `crates/omnia-app/Cargo.toml` and
                       `crates/omnia-app/src/lib.rs` install the catalog placement provider
                       and instrument strip. In `crates/omnia-canvas/`, `src/sheet.rs` and
                       `src/sheet/text.rs` connect the paint and cached labels, `src/tool/place.rs`
                       assigns instrument designators, and `tests/sheet_text_alloc.rs` checks B10.
                       `crates/omnia-parts/src/catalog.rs` checks the expanded catalog.
                       `crates/omnia-sim/src/ir.rs` and `crates/omnia-sim/tests/lowering.rs`
                       apply and test the input loads. `tests/golden/tests/sheet.rs` runs the
                       added fixture and supports a simulation-only baseline update.
                       Windows checks covered catalog freshness, formatting, both Clippy commands,
                       symbols/parts/sim/canvas tests, sheet goldens and their headless skip,
                       dependency policy, wiki unit tests and diff whitespace. Workspace-wide
                       tests left to CI.
2026-11-30 S3.2 done — Review fixes for PR #189. Rail pills clear the supply stubs and
                       reserve their painted margins in label placement. The Wien fixture routes
                       channel B below the negative pill. ERC005 covers instrument-only nets and
                       is the sole diagnostic for an unwired instrument port (SD8, STC-erc-02).
                       SD10 assigns the XMM1 current-mode branch to S3.4. SQ5 specifies one
                       ground load per voltage terminal. The sheet golden filter applies only
                       during baseline regeneration. Outside the ownership list,
                       `crates/omnia-canvas/src/overlay/follow.rs` and `src/sheet/text.rs`
                       pass the active theme through follow-label paint and reserve the rail
                       label margins. `tests/golden/tests/sheet.rs` scopes the update filter.
                       `crates/omnia-app/src/parts/picker.rs` keeps instruments in their own
                       strip and verifies each other symbol appears once in the component strip.
                       `sim-plan.md` and this roadmap record the clarifications.
2026-11-30 S1.4 done — Added the immutable engine interface and typed diagnostics (SD13,
                       SINV3), per-channel rings with incoming-sample drops (SK6, SD11),
                       and bounded results (SK7), exported in `lib.rs`. SINV4 tests verified zero allocations,
                       concurrent FIFO order and exact drop counts. Analytic sine, square
                       and RC tests passed for all eight measurements.
2026-11-30 S1.5 blocked — Added `https://github.com/Reid-Engineered/RIS-C` to `deny.toml`
                       `sources.allow-git` (`SQ4`) and pinned `risc-c` at commit
                       `24710eafa14698f8667f75715d9acbf98edb523b` in workspace `Cargo.toml`
                       and `Cargo.lock` (`SD6`). Created GPUI-free crate `omnia-sim-risc`
                       (`crates/omnia-sim-risc/`) implementing `RiscEngine: SimEngine` strictly
                       through `risc-c`'s public API (`SD1`, `SD2`, `SD6`, `SINV1`): wired
                       `OP`, single-source `DC`, `AC` (with unwrapped phase in degrees), and
                       live-streaming `TRAN` via `transient_with` into `SampleRingProducer`,
                       worker `Condvar` pause/resume, `ControlFlow::Break(())` cancellation
                       within `SK11` (`SINV5`, including `Drop` cleanup), `SK2` tolerance
                       propagation (scaling `transient_reltol` when `reltol < 1e-3`), `SINV7`
                       missing-signal error enforcement (never returning `0.0`), and
                       `SourceMap`-attributed `SimError` mapping (`SD13`, `map_run_error`,
                       `map_core_error`, `RiscEngine::start_with_source_map`).
                       Windows local checks (non-certifying, certifies no budgets):
                       `cargo fmt --all --check`, `cargo clippy -p omnia-sim -p omnia-sim-risc
                       --all-targets -- -D warnings`, `cargo test -p omnia-sim -p omnia-sim-risc`
                       (65 `omnia-sim` tests + 8 `omnia-sim-risc` integration tests covering
                       `STC-lin-01` OP/DC, `STC-ac-01` RC low-pass & RLC bandpass,
                       `STC-tran-01` RC step + `SampleRing` streaming, `SINV5` pause/resume/cancel
                       within `SK11`, `SINV7`, `SINV1` `cargo tree` zero-GPUI check, and `SD13`
                       `SourceMap` error attribution), `python -m unittest discover -s .github/wiki`
                       (35 tests), and `git diff --check` all passed. Full `--workspace` and
                       `omnia-bench` clippy/tests left to CI.
                       Blocked on `cargo deny check`: `bans`, `licenses`, and `sources` pass,
                       but `advisories` fails on `RUSTSEC-2024-0436` (`paste 1.0.15` unmaintained,
                       no safe upgrade available, reached transitively from `risc-c-core` via
                       `faer v0.24.4` -> `gemm`/`pulp` and `peroxide v0.43.1`). Per Hard Rule 2,
                       `deny.toml` was not weakened without an owner decision.
2026-11-30 S1.5 review fixes — Addressed PR #197 review findings (keeping `deny.toml`
                       `[advisories]` untouched and status `blocked`): (1) `B1` — enforced
                       target compatibility (`probe_matches_resolved`) and uniform ASCII
                       case-insensitive probe name matching across `resolve_probes` and
                       `index_probe_names`; (2) delegated analysis resolution to
                       `CircuitIr::resolve_analysis` + `emit_netlist_with` when `SourceMap`
                       is provided (removing duplicated DC source lookup); (3) left
                       `NoConvergence.nodes` empty on `risc_c::Error::Convergence` instead of
                       attributing unrelated circuit nodes; (4) aligned `sim-plan.md` `SK2`
                       and the `transient_reltol` scaling comment; (5) rejected `pause()` on
                       non-transient (`OP`/`DC`/`AC`) runs without switching to `Paused`;
                       (6) documented `NoConvergence.step_t` (last transient output-sample time)
                       and `RIS-C` `24710ea` callback granularity (`OP`/`DC`/`AC` and initial
                       transient OP check cancel on return). Re-ran Windows checks (`fmt`,
                       clippy, 65 `omnia-sim` + 8 `omnia-sim-risc` tests, wiki unittests,
                       `git diff --check`, Hard Rule 1 scan).
2026-11-30 S1.5 B1 tightening — Closed the remaining net-name / absent-`SourceMap` half of `B1`
                       in `probe_matches_resolved`: `NetVoltage` / `DiffVoltage` only match
                       verified `"0"` (`NodeId::GROUND`) or exact `n<k>` solver node names (all
                       unverified schematic net labels return `SimError::InvalidRequest`), and
                       `NetIdVoltage` / `BranchCurrent` reuse requires `SourceMap`
                       (`is_some_and`). Callers running pre-lowered label probes leave
                       `request.probes` empty (reusing `ir.probes()`) or pass `NetIdVoltage` /
                       `BranchCurrent` with `SourceMap`; logged `CircuitIr`/`SourceMap`
                       net-label retention for `omnia-sim` in `sim-plan.md` (`SD6`, §13).
                       `deny.toml` `[advisories]` remains untouched and `S1.5` `blocked` on
                       `RUSTSEC-2024-0436`.
2026-12-01 S1.5 done — Owner decision 2026-12-01 approved ignoring `RUSTSEC-2024-0436`
                       (`paste` unmaintained, reached transitively through pinned `risc-c` via
                       `faer`/`gemm`/`pulp`/`peroxide`) in `deny.toml` under the existing
                       unmaintained-transitive policy. Merged `origin/main` (`dd1b22b`,
                       preserving all workspace `Cargo.lock` entries), cited `SD13` in
                       `sim-plan.md` §13's net-label retention follow-up, and flipped `S1.5`
                       to `done`. Windows local checks (non-certifying, certifies no budgets):
                       `cargo fmt --all --check`, `cargo clippy -p omnia-sim -p omnia-sim-risc
                       --all-targets -- -D warnings`, `cargo test -p omnia-sim -p omnia-sim-risc`
                       (65 `omnia-sim` + 8 `omnia-sim-risc` tests), `cargo deny check`
                       (`advisories ok, bans ok, licenses ok, sources ok`), `python -m unittest
                       discover -s .github/wiki` (35 tests), `git diff --check`, and Hard Rule 1
                       scan all passed. Full `--workspace` and `omnia-bench` clippy/tests left
                       to CI.
2026-12-01 S0.3 needs-human — Completed the headless CPU-only Orion Linux (`i5-7300U`, Arch Linux
                              `7.2.7-arch1-1`, AC `Mains online=1`, `performance` governors across
                              all 4 CPUs, `balooctl6` suspended) reference campaign under canvas
                              plan §2.1 via SSH. Run 1 (`orion-20261201T171810`) caught upstream
                              `ngspice-47` `./configure` auto-detecting system `libsndfile.so.1`
                              (LGPLv2.1+, pulling `libmpg123`/`libmp3lame`/`libogg`/`libvorbis`/
                              `libFLAC`/`libopus`) and `libsamplerate.so.0` on Arch Linux; hardened
                              `docs/measurements/S0.3/run-orion.sh` (`19dceea`) with Autoconf cache
                              overrides (`ac_cv_header_{sndfile,samplerate}_h=no`,
                              `ac_cv_lib_sndfile_sf_command=no`,
                              `ac_cv_lib_samplerate_src_process=no`), `stat -L`, and an extended
                              forbidden-lib `ldd` audit guard, retaining Run 1's raw artifacts per
                              `AGENTS.md`. Clean rebuilt Run 2 (`orion-20261201T172510`,
                              `libngspice.so` `8,505,488` bytes, `NEEDED` = `libm.so.6`,
                              `libstdc++.so.6`, `libgcc_s.so.1`, `libc.so.6` only — zero
                              third-party GPL/LGPL dynamic libraries, all 11 release spike tests
                              passed) measured (10 reps, 256-pt batch): `worker-cold-wien-first`
                              **3.465 ms** median run p99 (range 3.330–3.697 ms vs `SB3 < 150 ms`),
                              `worker-cold-op` 3.048 ms, `worker-warm-wien-first` 0.692 ms,
                              `inproc-wien-first` 0.486 ms; `worker-stream-tran` **511,532 pts/s /
                              1,023,064 ch-S/s** (197.664 ms vs >= 100 kS/s);
                              `worker-cancel-coop-kill` **11.677 ms** median run p99 (range
                              11.655–11.741 ms, **50/50** cooperative stops, 0 hard-kill
                              fallbacks, **0 orphan processes**), `worker-cancel-hard-kill`
                              **0.445 ms** (0.414–0.641 ms vs `SB4 < 100 ms`),
                              `inproc-cancel-bghalt` 10.289 ms. Remains `needs-human` (`SD5` stays
                              `HYPOTHESIS`) solely awaiting the owner's `src/frontend/numparam`
                              LGPLv2+ static-source decision (`SD12`/`SINV11`) in
                              `docs/measurements/S0.3.md`.
2026-12-02 S0.3 done — Owner approved Option 1 in session on 2026-12-02 (recorded in PR #216)
                       for `src/frontend/numparam` (LGPLv2+) in `docs/measurements/S0.3.md`:
                       amended `SD12` and `SINV11` in `sim-plan.md` (and roadmap rule 4 / S4 row)
                       to ship unmodified `libngspice` strictly as a user-replaceable shared
                       library dynamically loaded via `libloading` inside the isolated
                       `omnia-ngspice-worker` subprocess (satisfying LGPLv2.1 §6 while keeping
                       zero GPL anywhere, zero LGPL in any Rust crate or Omnia executable, and
                       zero third-party GPL/LGPL dynamic dependencies, with `THIRD_PARTY.md`
                       recording tarball URL, SHA-256, build flags, and BSD-3-Clause + LGPLv2+
                       `numparam` notices). Flipped `SD5` from `HYPOTHESIS` to `DECIDED`
                       (`omnia-ngspice-worker`, direct worker kill on Stop, `bg_halt`/`bg_run`
                       for Pause/Resume) based on Orion Run 2 (`orion-20261201T172510`:
                       `worker-cold-wien-first` 3.465 ms vs `SB3 < 150 ms`, `511,532 pts/s`
                       streaming, `worker-cancel-coop-kill` 11.677 ms / `hard-kill` 0.445 ms vs
                       `SB4 < 100 ms`, 0 orphans). Marked `S0.3` `done`, unblocking `S1.6`.
2026-12-02 S0.4 done — Completed the Orion Linux (`i5-7300U`, Intel HD 620 / `Mesa 26.2.3-arch1.1`,
                       Arch Linux `7.2.7-arch1-1`, Wayland fullscreen eDP-1 `1920x1080 @ 60.008 Hz`,
                       AC `Mains=1`, `4x performance` governors restored to `powersave` at
                       `20:24:07Z`, `balooctl6` idle, disclosed remote SSH via `--allow-remote`
                       and `docs/measurements/S0.4/orion-remote-wrapper.sh` with owner approval,
                       `tailscaled` 0.75 s total CPU) `SS2` campaign (`c5bf094`, `omnia-bench`
                       SHA-256 `8439ccc3…`, 40/40 runs complete, 10 rotating reps × 600 warmup +
                       600 measured frames at 100% and 125% scaling): `s100` 30 Hz median run
                       p99 **1.195 ms** (`1.181–1.267`, max `1.704 ms`), `s100` 60 Hz **1.201 ms**
                       (`1.186–1.209`, max `1.567 ms`), `s125` 30 Hz **0.925 ms** (`0.904–0.941`,
                       max `3.435 ms`), `s125` 60 Hz **0.934 ms** (`0.912–0.987`, max `1.448 ms`),
                       with `0` raw misses, `0` B3 counted misses, `0` `SheetView` paints, `0.0`
                       warm Omnia allocs/frame, `0` dropped pairs, `0` empty scope updates, and
                       peak memory `92.59 MiB` (`102.53 MiB` working set) across all 40 runs.
                       Locked `SK8` at **`60 Hz`** in `sim-plan.md`, archived raw artifacts under
                       `docs/measurements/S0.4/orion-2026-12-02/`, and marked `S0.4` `done`
                       (unblocking `S3.3`).
2026-12-02 S1.6 done — Implemented `crates/omnia-sim-ngspice/` (`NgspiceEngine: SimEngine`,
                       `NgspiceConfig`, bounded binary framed stdio IPC `protocol`, `SD13`
                       `SourceMap`-attributed error mapping, `SK2` options, `pause`/`resume`
                       via `bg_halt`/`bg_resume`, direct worker kill + guaranteed child reap
                       on `Stop`/cancel and `Drop` per `SD5`/`SK11`/`SINV5`),
                       `crates/omnia-ngspice-worker/` (isolated executable loading replaceable
                       `libngspice` via `libloading` 0.8.9, `!Sync` `&mut self` FFI with safe
                       `Drop` pinning, `OP`/`DC`/`AC`/streaming-`TRAN` `SendData`, `SINV7`
                       missing-vector refusal), checksum-pinned `SD12` build & dynamic-library
                       audit scripts `scripts/build-ngspice.{sh,ps1}`, and cached `windows-latest`
                       CI artifact wiring in `.github/workflows/ci.yml` (`SQ9`,
                       `OMNIA_NGSPICE_LIB` + `OMNIA_NGSPICE_REQUIRED=1`). Verified locally on
                       macOS (Apple M1 Max) against `scripts/build-ngspice.sh`-built
                       `libngspice.dylib` (`otool -L` clean: only `libSystem.B.dylib` and
                       `libc++.1.dylib`): `cargo fmt --all --check`, `cargo clippy -p
                       omnia-sim-ngspice -p omnia-ngspice-worker --all-targets -- -D warnings`,
                       6 unit + 8 live integration tests (`STC-lin-01` OP/DC/diff/branch to
                       `SK4`, `STC-ac-01` RC low-pass + RLC bandpass, `STC-tran-01` step +
                       live `SampleRing`, pause/resume, `SINV5` cancel+drop 0 orphans, `SINV7`
                       OP/DC/AC/TRAN, `SD13` singular matrix + `EngineUnavailable`, `SINV1`
                       zero-GPUI `cargo tree` on both crates), `cargo deny check`, and 35 wiki
                       tests all passed. Left to CI (`windows-latest`):
                       `cargo clippy --workspace --all-targets -- -D warnings`,
                       `cargo clippy -p omnia-bench --all-targets --features
                       scene-counts,readback -- -D warnings`, `cargo test --workspace`, and
                       the Windows `scripts/build-ngspice.ps1` + live `libngspice-0.dll` run.
2026-12-03 S2.1 blocked — Added the `tests/sim` workspace member `omnia-sim-tests`: a GPUI-free
                       harness (`src/lib.rs`: label-wired fixtures built through public
                       commands and `Catalog`, ERC + probe validation before every run, one
                       `CircuitIr` shared by both engines, `SK4`/`SK5`/`0.05 dB`/`0.5°` `SB7`
                       comparators) and `tests/parity.rs` running `RIS-C` and `ngspice` under
                       `SolverOptions::DIFFERENTIAL` (`SK2`) on every S2.1 circuit. Passing on
                       both engines (macOS, Apple M1 Max, pinned Rust 1.98.1, local
                       `scripts/build-ngspice.sh` `libngspice.dylib`): `STC-lin-01`
                       (`OP` + 21-point `DC`, closed form and cross-engine to `SK4`),
                       `STC-lin-02` (VCVS/VCCS gain and currents to `SK4`), `STC-nl-01`
                       (knee 0.65–0.72 V, 141-point `DC` to `SK5`), `STC-nl-02` (`V_B`, `V_C`,
                       `V_E`, `I_C` `OP` + supply sweep to `SK5`), `STC-nl-03` (251-point
                       `V_GS` sweep to `SK5`), `STC-ac-01` (251 points, `0.05 dB`/`0.5°`, plus
                       RLC resonance), `STC-tran-01` (exact ramped-pulse closed form on both
                       engines and cross-engine to `SK5` on the residual), `STC-tran-02`
                       (bridge peak and ripple to `SK5`), `STC-err-01` mid-run Stop (both
                       `Cancelled` < 100 ms, 0 orphan workers), `SINV7`. Three tests fail for
                       causes outside S2.1's owned files, so the checks stay as specified:
                       (1) `STC-nl-04`: both engines agree within `SK5` at every point, but the
                       `opamp-jfet` output folds back instead of saturating near the rails
                       (`V_out` 8.496 V at `V_in = -4 V`, falling to 7.589 V at -10 V; -2.19988
                       V in the linear region). Cause: `Eout out_int mid gain mid` returns the
                       output current into `mid`, which has only 50 kΩ (`Rmid1`‖`Rmid2`) to the
                       rails, and the `Ehi`/`Elo` clamps follow `mid`; `opamp-generic` and
                       `opamp-gp` share the topology (`library/models/opamps/*.lib`, S1.1).
                       (2) `STC-ac-02`: `RIS-C` `AC` returns `SingularMatrix { nodes: [] }` at
                       every frequency >= 10 kHz on this circuit (1 kHz passes, matching
                       `ngspice` at 6.84797 dB / 179.7997°). Raw-deck repro on pinned `risc-c`
                       `24710ea`: `.ac lin 1 1e5 1e5` fails with "linear residual exceeds
                       backward-error tolerance" (`risc-c-core/src/linear.rs:183-191`,
                       `1e-8` row backward error, no refinement); removing `Dcp`/`Dcn` passes,
                       and both `SK2` option sets fail. `ngspice` also misses the scenario's
                       closed form because of the cause in (1): `-3 dB` at 398 kHz (expected
                       ≈ 937.5 kHz) and a -4.29 dB floor above 10 MHz instead of -20 dB/dec.
                       (3) `STC-err-01` singular: a `V1`/`V2`/`V3` source loop (ERC004 blocks
                       Run; the test drives the lowered deck past the gate): `ngspice` returns
                       `SingularMatrix` naming three nets and the loop's parts, `RIS-C` returns
                       `SingularMatrix { nodes: [] }` because `risc_c::Error::Singular`
                       carries only "nonfinite factorization result" (the `omnia-sim-risc`
                       S1.5 adapter cannot attribute it). Also recorded: on the ERC-clean
                       floating-capacitor node, `RIS-C` returns an attributed `SingularMatrix`
                       but `ngspice` returns `OP` 2.49999999998 V. No candidate tried
                       (1 kV diode, reverse-forced NPN emitter, diode + negative-conductance
                       VCCS) makes both engines fail to converge (`ngspice` converges on all;
                       `RIS-C` reports unattributed `NoConvergence` on the NPN), so the
                       non-convergent variant is not in the suite. Owners: models (S1.1
                       library), `RIS-C` upstream + pin bump (S1.5 lane), `omnia-sim-risc`
                       attribution (S1.5 lane). Checks: `cargo fmt --all --check` and
                       `cargo deny check` pass; `cargo clippy --workspace --all-targets
                       --exclude omnia-bench -- -D warnings` passes; `omnia-bench` clippy and 3
                       `spike::plugin_surface` tests fail on macOS on unchanged `main` code
                       (pre-existing, not touched here). `cargo test -p omnia-sim-tests`: 2
                       unit + 10/13 parity tests pass. Left to CI (`windows-latest`, live
                       `libngspice-0.dll`): the Windows run of all standard checks.

2026-12-03 S2.1 blocker fixes (S1.1 model and S1.5 adapter lanes) — Reproduced PR #230's
10/13 parity result from `d2f3edd` with pinned Rust 1.98.1 and the local audited
`libngspice.dylib`. Replaced the high-impedance midpoint divider in all three authored
op-amp models with an ideal supply-derived midpoint VCVS and regenerated catalog contents
and provenance hashes. The old output buffer returned load current into a 50 kΩ midpoint;
the midpoint moved the clamps, causing saturation foldback and incorrect AC response.
The stiff midpoint fixes both `STC-nl-04` and `STC-ac-02`, including the complex-solve
residual rejection on this circuit, without a solver patch, pin change or relaxed tolerance.

For `STC-err-01`, unnamed factorization failures now gain structural source-loop attribution
through the existing `SourceMap`. Only cycle endpoints are reported; generic nonlinear
convergence errors remain unattributed when no evidence is available. Added tests for
parallel/shorted sources, attached tree branches, and reversed/shuffled graph input.
With the same PR #230 suite and all assertions unchanged, all 13 parity tests pass
locally (macOS development machine; no budget certified). The suite's separately recorded
missing non-convergent fixture remains unfinished; these fixes do not mark S2.1 done.
The fix PR targets main independently so its product fixes can land before #230.
Validation: pinned Rust 1.98.1 `cargo fmt --all --check`, `cargo xtask parts --check`,
`cargo test -p omnia-parts -p omnia-sim-risc` (87 tests), targeted Clippy with warnings
denied, `cargo deny check`, and diff checks passed. Diagnostic variants of #230's op-amp
DC/AC scenarios also pass for the generic and general-purpose models, using each model's
declared GBW (3 MHz and 1 MHz). Standard workspace and feature-enabled bench Clippy stop
on unchanged macOS `authenticate_host_handshake` dead code. Headless workspace tests stop
on the same three pre-existing unsupported-macOS plugin-surface tests (67 bench tests pass,
3 fail, 1 ignored). Standard Windows checks and independent review remain for the fix PR.
Rule-1 scan passed; no dependency, solver pin, tolerance or budget changed.

2026-12-03 S2.1 blocker-fix review follow-up (SD3, SD13, PD9) — Added `Rq vcc vee
200k` to all three authored op-amp models, restoring their DC supply path and 120 µA
idle current at a 24 V span. Documented that output load current returns entirely through
`vee` and `vcc` carries only idle current, in SD3 and each model header; regenerated the
catalog and hashes after all model edits. ERC is unchanged. Added six standalone RIS-C
model regression tests: each model's loaded 2 V follower and capacitor-only `vcc` case.
Against main's decks the followers fail at 1.857892 / 1.251610 / 1.499130 V (generic / GP /
JFET); against reviewed head `1430f47` all three capacitor-only cases fail with singular
empty equations. All six pass with these changes. Added a fixed non-reversal permutation
of source-graph edges so the earlier SD13 shuffled-input claim is now covered. Verified
no `UpdatePartDef` caller exists in `omnia-app` or `omnia-agent`; PR body records PD9's
retained embedded models and the absence of a host library-update action.
Validation on the macOS development machine with pinned Rust 1.98.1: all six new tests
pass; workspace tests (`--no-fail-fast`) have exactly the three unchanged unsupported-macOS
plugin-surface failures (bench 67 passed / 3 failed / 1 ignored), with every other target
passing. Both standard Clippy variants report only unchanged `constant_time_eq` and
`authenticate_host_handshake` dead code in that same file, verified byte-identical to main.
Formatting, `cargo deny check`, catalog `--check`, and targeted adapter Clippy pass. Temporarily
applied PR #230 commit `d2f3edd` without its roadmap changes and without assertion edits,
built the worker, and ran the required local `libngspice.dylib` parity suite: 13/13 pass.
Additional temporary public-document diagnostics for all three models confirm empty ERC
results and both engines solving the capacitor-only case at `vcc = -12 V`; loaded ±2 V and
single-supply 5 V cases agree, with VCC carrying only 120 µA / 60 µA idle current respectively.
Removed the temporary parity code and diagnostics. No external dependency, tolerance, lint,
solver pin or budget changed; no budget certified and S2.1 remains unfinished. Rule-1 scan
passed. Standard Windows checks and independent review remain required before merge.

2026-12-03 S2.1 follow-up blocked (STC-err-01, STC-nl-04, SD13) — Owner decision:
keep STC-err-01 as written, including a typed SimError naming the offending net/part
for non-convergence. RIS-C cannot yet supply that attribution, so S2.1 stays blocked
on this single item and S2.2 keeps waiting. The 13 earlier parity tests pass since #231.
Added the ERC-permitted OP fixture: omnia:isource-dc value 1 on [x, ground],
omnia:bjt-npn-gp on [x, x, ground], and omnia:vccs value 1m on
[ground, x, x, ground] (-1 mS conductance at x). Under INTERACTIVE both engines
return typed NoConvergence. ngspice names a net and all three parts; RIS-C has empty
nodes, explicitly documented as unfinished rather than asserted correct. The test
cancels and fails after 60 s per engine, with cleanup joining off-thread on timeout.
Three complete runs passed 2 unit + 14 parity tests: non-convergence RIS-C/ngspice
9.55/4.02 s, 6.28/2.63 s and 5.66/2.59 s (diagnostic wall times with other checks running).
Machine: M1 Max, arm64 macOS/Darwin 27.2.0, pinned Rust 1.98.1, local
/private/tmp/omnia-ngspice-local/libngspice.dylib, OMNIA_NGSPICE_REQUIRED=1.
These are non-reference diagnostics, not a budget certification.
Worker freshness: unless explicitly overridden, always ask Cargo to build the
worker for the test profile/target and use its JSON executable artifact path.
Reuse the already-locked serde_json package (MIT OR Apache-2.0); no new external package. Debug runs
pass; release passes with CARGO_TARGET_DIR and a separate CARGO_BUILD_BUILD_DIR.
Replacing the release worker with an exit-99 stale stub, then touching its source,
caused Cargo to rebuild it in 1.20 s: the test passed in 1.28 s and the path contained
a native executable again. An obsolete worker in the old ancestor-search location
was also ignored. Windows execution is left to CI.
Added positive-output flat saturation at input -9/-10 V under the existing 1% bound.
Current models: 11.002404615/11.005721020 V (0.03013% change). A temporary diagnostic
with commit 6727976's op-amp models and generated catalog produced
7.750197048/7.589094527 V (2.1228% change), failing that exact assertion. All temporary
model/catalog/test edits were restored; existing checks and bounds were not weakened.
Follow-up: upstream RIS-C should put the equation/node with the worst scaled residual
in Error::Convergence. At pin 24710ea this is constructed once in
crates/risc-c-core/src/simulator.rs near line 592, with per-equation residuals and
weights in scope. Omnia then bumps the pin, maps the node through SourceMap, updates
SD13 to say the worst-residual node shows where the solver struggled, not necessarily
the cause, asserts RIS-C net/part naming here, and can mark S2.1 done. No heuristic
adapter attribution or plan narrowing was added.
Checks: cargo fmt --all --check, cargo deny check and focused
cargo clippy -p omnia-sim-tests --all-targets -- -D warnings pass.
Both requested standard Clippy commands fail only on pre-existing dead-code errors
in omnia-bench/src/spike/plugin_surface.rs (constant_time_eq and
authenticate_host_handshake). cargo test --workspace --no-fail-fast completes:
64 suites pass, including parity; only the three known macOS spike::plugin_surface
handshake timeout, token-auth and shared-ring tests fail (platform unsupported).
No checks, lints, tolerances or budgets weakened. Rule-1 scan of new text complete;
existing log entries preserved. No budget certified; S2.1 remains blocked.
Review note: a5e0b0a passed --target only for a cross-target run, to avoid a second copy of
the worker and its dependencies under target/<triple>/ (369 MB on this machine). Independent
review found that with a different configured default target (CARGO_BUILD_TARGET or
build.target) and the host passed as --target, the nested build then compiled the worker
for the configured target and the test failed. Reverted tests/sim/build.rs and
tests/sim/src/lib.rs to f44e53f: the test's target is always passed, and the duplicate
build is accepted.

2026-12-03 S2.1 done (STC-err-01, SD13, SD6) — Closed the one remaining blocker: RIS-C now
names where a non-convergent solve could not settle. The follow-up logged above proposed the
equation with the worst scaled residual. Probing showed that design names the wrong thing:
over four probe circuits it named an unrelated linear voltage source in three, because the
ratio saturates near 1/reltol and damping set by the stuck node leaves healthy equations
unbalanced. RIS-C PR #3 (merged as 1ef3f8dc after independent review) instead adds
Error::Convergence::signal, the node voltage with the largest update in the last Newton
iteration. With one healthy source beside the stuck node (72 cases), it named the stuck node
in all 48 up to 1 kV; from 10 kV it sometimes named the healthy supply, and at 1 MV always.
The owner accepted the changed design and that limit. SD13 records both.
Omnia: bumped the risc-c pin from 24710eaf to 1ef3f8dc (only the three risc-c packages move
in Cargo.lock). omnia-sim-risc maps signal through SourceMap: a circuit node to its nets and
parts; a device-internal node (device#terminal) to that device and that terminal's nets; a
node inside a subcircuit instance to the instance's parts; anything else to nothing. Added
tests/sim/tests/attribution.rs (four SD13 tests; risc-c added as a dev-dependency of
omnia-sim-tests, BSD-3-Clause, already in the lock file) and the new signal field to the one
adapter test that builds the error. stc_err_01_non_convergent_on_both_engines now requires a
net and Q1 from both engines; ngspice must still name all three parts. On this machine both
engines name net:0 and all three parts.
Checks on the macOS development machine (M1 Max, pinned Rust 1.98.1, local libngspice.dylib,
OMNIA_NGSPICE_REQUIRED=1; certifies nothing): cargo fmt --all --check, cargo deny check,
cargo xtask parts --check and cargo clippy -p omnia-sim-risc -p omnia-sim-tests
--all-targets -- -D warnings pass; omnia-sim-risc and omnia-sim-tests pass (2 unit + 4
attribution + 14 parity). cargo test --workspace --no-fail-fast has only the three known
unsupported-macOS spike::plugin_surface failures; both standard Clippy commands stop on the
known dead code in that file. Windows standard checks are left to CI. No tolerance, lint or
budget changed. S2.2 is unblocked once this merges.

2026-12-04 S2.2 done (STC-wien-01, SB7, SK5, SINV10, XD1, XD3) — Added the separately modelled
RON v3 Wien bridge oscillator fixture (`tests/sim/fixtures/wien-oscillator-sim.ron`) built strictly
through public `Catalog` (`place_command` for `omnia:opamp-jfet` `U1`, `omnia:diode-signal`
`D1`/`D2`, `omnia:ground`, `±12 V` rails; `place_command_with_value` for `R1`/`R2 = 10k`,
`R4 = 22k`, `C1`/`C2 = 22n`, `R3 = 20k`) and `omnia-doc` commands (`SetParam` for `R3` `wiper = 0.5`
and `C2` `ic = 5m` V, `AddWires`, `AddLabel` for `N+` and `OUT`). Matches the unmodified v2 golden
`tests/golden/wien-oscillator.ron` topology, with `R3`'s wiper wired to ground as a 10 kΩ rheostat
so the non-inverting loop gain starts at 3.2× with zero ERC diagnostics. `tests/sim/tests/wien.rs`
runs `TRAN` (`0..40 ms`, `20 µs` step, `uic = true`) on both `RIS-C` and `ngspice` under `SK2`
differential tolerances (`SolverOptions::DIFFERENTIAL`), checking startup growth, `20..40 ms`
settling, steady-state frequency, and peak-to-peak amplitude on both `OUT` and `N+`, plus `SINV10`
byte/hash verification (`5841` bytes, FNV-1a `0x699b7e67e2ab9f7a`) and v2 load of
`tests/golden/wien-oscillator.ron`. Observed on non-reference macOS M1 Max (pinned Rust 1.98.1,
local `/private/tmp/omnia-ngspice-local/libngspice.dylib`, `OMNIA_NGSPICE_REQUIRED=1`; certifies
no budget): `OUT` `RIS-C` `718.8482 Hz` / `0.934797 Vpp` vs `ngspice` `718.6785 Hz` / `0.934870 Vpp`
(`0.0236%` freq diff, `0.0078%` Vpp diff); `N+` `RIS-C` `718.8482 Hz` / `0.322047 Vpp` vs
`ngspice` `718.6785 Hz` / `0.322084 Vpp` (`0.0236%` freq diff, `0.0115%` Vpp diff); within `0.17%`
of the `719.8413 Hz` loaded bridge frequency (`OPAMP_JFET` `Rout = 100 Ω` in series with `R1 = 10 kΩ`)
and `0.66%` of ideal `723.4316 Hz`.
Checks: `cargo fmt -p omnia-sim-tests --check`, `cargo clippy -p omnia-sim-tests --all-targets -- -D warnings`,
`cargo deny check`, `cargo xtask parts --check`, `python3 -m unittest discover -s .github/wiki`,
`git diff --check`, and `OMNIA_NGSPICE_REQUIRED=1 cargo test -p omnia-sim-tests` (2 unit + 4
attribution + 14 parity + 2 wien) all pass; `cargo fmt --all --check` reports only pre-existing
diffs in untouched `crates/omnia-agent/src/schema/codec.rs`. Full workspace/bench Clippy,
workspace tests, and Windows checks are left to CI. No tolerance, lint, or budget weakened.

2026-12-04 S2.3 needs-human — Implemented the Milestone S2 gate harness and recorded non-reference M1 Max runs, leaving reference certification (`SB1`–`SB4`) for Orion: added `StressSheet::Modelled1k` (`"modelled-1k"`) and `StressSheet::Modelled10k` (`"modelled-10k"`) in `crates/omnia-bench/src/generate.rs` and `crates/omnia-bench/src/scene.rs` with every part bound to a `Catalog::builtin()` definition via public APIs plus a `PD11` item-for-item fingerprint regression test preserving all existing `StressSheet` variants; implemented `crates/omnia-bench/benches/sim.rs` (`SB1`, `SB2`, `XD9` in cold, incremental via `Circuit::update`, and cached ERC/lowering reuse modes across `Modelled1k`/`Modelled10k`) and `crates/omnia-bench/src/sim.rs` + `src/main.rs` (`bench sim --circuit wien --engine ngspice|risc` for `SB3` first-sample latency including `Doc::fork` + `Circuit::build` + `bindings`, and `--script cancel` for `SB4` mid-run `Stop` on a `5 s` transient after observing advancing positive samples in `SampleRing` + zero-orphan verification); added frozen Orion runner `docs/measurements/S2.3/run.sh`, strict validator `docs/measurements/S2.3/summarize.py`, measurement report `docs/measurements/S2.3.md`, and archived Mac M1 Max `--dev` 10-pass evidence (`docs/measurements/S2.3/local-dev/`). Non-reference M1 Max Med p99s (`docs/measurements/S2.3/local-dev/summary.txt`, certifying NO budgets): `sb1_erc_cold_1k` `7.178 ms` (`context` `5.481 ms`, `sim` `1.721 ms`), `sb1_erc_inc_1k` `1.697 ms`, `sb1_erc_cached_1k` `0.000 ms`, `sb1_erc_cold_10k` `84.809 ms` (`context` `68.403 ms`, `sim` `16.462 ms`), `sb1_erc_inc_10k` `16.800 ms`, `sb1_erc_cached_10k` `0.000 ms`, `sb2_lower_cold_1k` `7.521 ms` (`context` `5.546 ms`, `sim` `1.980 ms`), `sb2_lower_inc_1k` `2.022 ms`, `sb2_lower_cached_1k` `0.000 ms`, `sb2_lower_cold_10k` `89.238 ms` (`context` `68.414 ms`, `sim` `21.281 ms`), `sb2_lower_inc_10k` `22.168 ms`, `sb2_lower_cached_10k` `0.000 ms`, `xd9_bindings_*` `0.008–0.101 ms`, `sb3_wien_ngspice` `7.326 ms`, `sb3_wien_risc` `0.376 ms`, `sb4_cancel_ngspice` `0.844 ms` (`0` orphans), `sb4_cancel_risc` `1.860 ms`. Release suite checks passed (`omnia-sim-tests` 22/22 with `OMNIA_NGSPICE_REQUIRED=1`, `omnia-sim` 65/65 including `STC-erc-01`/`STC-erc-03`, `omnia-bench --lib generate::tests` 4/4 + 1 ignored `measure_10k`, `omnia-bench --lib sim::tests` 4/4).

2026-12-05 S4.1 done (SD8, SD14, SK5, SQ10, XD4, XD8, AD7, AD8, AD12, AINV5, AINV11) — Started under the 2026-12-05 owner waiver while `S2.3` and `A3.4` remain `needs-human` on Orion (all S2 and A3 code merged on `main`). Updated `mcp-plan.md` (§1 scope, `AD7` bounded worker policy for `sim_run`, `AD8`/`AD12` `sim.*`-scoped finite IEEE-754 number amendment, §9.1/§10.1/§11.5/§13) and wrote `docs/agent/sim.md` (with `docs/agent/omnia-agent.md` catalog counts/tables updated to stay in lockstep with `a1_9_contract_matches_catalog_and_schemas`). Implemented `crates/omnia-agent/src/sim.rs`, `FiniteNum` (`schema/codec.rs`, `-0.0 -> 0.0`, rejects `NaN`/`Inf`, exact `float_roundtrip` via `serde_json` feature with zero new external crates), `sim.*`-scoped JSON parsing (`parse_sim`/`parse_envelope`, preserving strict `AD12` integer-only parsing on all non-sim ops), five float-free sim error codes (`sim_erc_failed`, `sim_engine_unavailable`, `sim_not_ready`, `sim_signal_not_found`, `sim_failed`), and four tier-0 operations (`sim_erc`, `sim_run`, `sim_results`, `sim_measure`) exposed automatically over CLI, JSON-lines (`omnia serve`), and MCP stdio (`omnia_sim_*`) with blessed `AINV11` JSON Schemas (`77` files) and updated MCP transcripts. `sim_run` runs Run preflight synchronously (document ERC + probe validation including `ERC005` + lowering) and drives `omnia-sim-ngspice` (default per `SQ10`) or `omnia-sim-risc` as an `A3` cancellable `StepJob` with percentage progress and drop-on-cancel solver cleanup (`SINV5`). Added `omnia-agent` unit tests (`sim::tests::s4_1_*`) and end-to-end headless MCP + JSON-lines integration tests (`crates/omnia-cli/tests/sim_mcp.rs`) covering a freshly built RC filter (completed via `omnia_apply`) and the Wien oscillator (`OP`/`AC`/`TRAN`), dual-engine execution (`ngspice` required under `CI`/`OMNIA_NGSPICE_REQUIRED`, clean `sim_engine_unavailable` when absent locally), cancellation, `AINV5` canonical JSON, `NaN`/`Inf` rejection, and `sim_measure` frequency within `SK5`. Checks on non-reference macOS development machine (pinned Rust `1.98.1`, no local `libngspice`; `ngspice` dual-engine MCP run and full Windows workspace/bench checks left to CI `windows-latest` with `OMNIA_NGSPICE_REQUIRED=1`): `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `cargo test -p omnia-agent` (164 unit + 3 `render_svg`), `cargo test -p omnia-cli` (30 unit + 4 contract + 2 `sim_mcp`), `cargo test -p xtask` (21, including `INV12`), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35), `git diff --check`, and zero new `#[allow]`/`#[expect]`. Nothing measured; no new external crate added.

2026-12-05 S4.1 review fixes (independent review of #250 at `708efe5a`) — Merged `origin/main` (`ed3e046`) and fixed all three P2 findings within `S4.1`'s agent/CLI/schema integration scope without modifying engine-lane crates (`omnia-sim-ngspice`, `omnia-sim-risc`): (1) added non-blocking `JobPhaseState::Starting` in `crates/omnia-agent/src/sim.rs` spawning `start_with_source_map` on a `sim-start` thread polled via `try_recv()` with an `Arc<AtomicBool>` cancel flag so stalled worker handshakes never block MCP/JSON-lines dispatch, cancel, close, or EOF and late-arriving handles are cancelled and reaped immediately with zero orphans (`s4_1_cancel_during_stalled_startup_returns_promptly_and_cleans_up_handle`), and tightened `crates/omnia-cli/tests/sim_mcp.rs` to synchronize on `progress.message == "running"` before cancelling (`wait_job_running`) plus post-cancel `ngspice` recovery; (2) made `SimRunJob` cancel/drop non-blocking for still-running `EngineName::Risc` handles (`cancel_and_release_handle` calls `handle.cancel()` immediately and hands non-terminal `RIS-C` drop off to a detached `sim-risc-reap` thread while keeping synchronous `ngspice` reaping) with regression test `s4_1_cancel_running_risc_sweep_does_not_block_dispatch`; (3) preserved `TraceKind` in `sim_measure` so temporal measures (`freq`, `duty`, `rise_time`, `fall_time`) are gated to `TraceKind::Transient` only (omitted on `TraceKind::Dc` and `TraceKind::OperatingPoint`), kept y-axis measures (`vpp`, `vrms`, `vavg`, `vmin`, `vmax`) and swept-source windowing on `DC`, documented `t_start`/`t_stop` units and trace-kind gating in `docs/agent/sim.md`, and added `s4_1_dc_sweep_gates_temporal_measures_and_supports_sweep_windowing`. Follow-ups logged for owning lanes (`AGENTS.md` rule 4): cancelling inside `NgspiceEngine::start_with_source_map`'s internal pre-`Ready` handshake (`crates/omnia-sim-ngspice/src/engine.rs:180`) belongs to the `sim-ngspice` lane, and mid-sweep cancellation of synchronous `risc-c` AC/DC sweeps inside `omnia-sim-risc` (`crates/omnia-sim-risc/src/engine.rs:733-756`) belongs to the `sim-risc` lane. Verified on pinned Rust `1.98.1` (non-reference macOS, no local `libngspice`): `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli`, `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35), `git diff --check`, zero new `#[allow]`/`#[expect]`.

2026-12-05 S4.1 pass-2 review fixes (independent review of #250 at `e58dd9ab`) — Merged `origin/main` (`c92ea81`) and fixed both P2 findings within `S4.1`'s agent/CLI/schema integration scope without modifying engine-lane crates (`omnia-sim-ngspice`, `omnia-sim-risc`): (1) eliminated the startup cancellation handoff race in `crates/omnia-agent/src/sim.rs` by replacing the separate `mpsc` channel + `AtomicBool` with a single mutex-serialized `Arc<Mutex<StartupSlot>>` (`Pending | Ready | Disconnected | Cancelled | Taken`) and `StartupPanicGuard`, guaranteeing that every cancelled `Ok(handle)` routes through `cancel_and_release_handle(engine, handle)` and never drops a non-terminal `RIS-C` handle inline on the dispatch thread; synchronized `s4_1_cancel_during_stalled_startup_returns_promptly_and_cleans_up_handle` on a starter-entry signal before cancelling and added deterministic interleaving regression `s4_1_cancel_after_ready_before_poll_routes_risc_cleanup_off_dispatch` covering both `step()`-cancel and `drop()` when `StartupSlot::Ready(Ok(handle))` is already published; (2) prevented orphaned `omnia-ngspice-worker` processes on MCP/JSON-lines EOF during in-flight startup (`SINV5`) by tracking in-flight `EngineName::Ngspice` `sim-start` `JoinHandle<()>`s in a bounded, self-pruning `NgspiceStartupTracker` owned by `AgentService` (`crates/omnia-agent/src/service.rs`) and implementing `Drop for AgentService<H>` to cancel all active jobs, drop sessions (marking `Starting` slots `Cancelled`), and then join only tracked in-flight `ngspice` startup threads (keeping live cancel/`doc.close` non-blocking and never joining detached in-process `RIS-C` reap threads), verified by `s4_1_service_drop_waits_for_inflight_ngspice_startup_cleanup`. Verified on pinned Rust `1.98.1` (non-reference macOS, no local `libngspice`; `windows-latest` CI repeats full workspace checks and `OMNIA_NGSPICE_REQUIRED=1`): `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli` (169 unit + 3 `render_svg` + 30 CLI + 4 contract + 2 `sim_mcp`), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35), `git diff --check`, and zero new `#[allow]`/`#[expect]`.

2026-12-05 S4.1 pass-3 review fixes (independent review of #250 at `827d389e`) — Addressed all three remaining findings within `S4.1`'s agent/CLI/schema integration scope without modifying engine-lane crates (`omnia-sim-ngspice`, `omnia-sim-risc`): (1) eliminated thread creation on dispatch during `RIS-C` cancellation in `crates/omnia-agent/src/sim.rs` by pre-establishing a per-run `mpsc::channel::<Box<dyn SimRunHandle>>()` when spawning `EngineName::Risc` `sim-start` and reusing that same `sim-start` thread as the off-dispatch reaper (`JobPhaseState::Starting { slot, risc_reaper }`, `JobPhaseState::Running { handle, risc_reaper }`); late-cancelled handles drop directly on `sim-start`, normal completion drops `risc_reaper` before `handle.wait()` so `sim-start` exits promptly with zero leaked threads, and `NgspiceStartupTracker` continues tracking only `EngineName::Ngspice` startup threads; (2) replaced wall-clock timing in `s4_1_service_drop_waits_for_inflight_ngspice_startup_cleanup` with deterministic `Arc::downgrade(&result_slot)` + `dropper`-thread channel synchronization proving `AgentService::drop` clears sessions and drops `SimRunJob`, blocks in `join_all()` while startup is stalled, and completes handle cancel+drop before returning; (3) expanded `S4.1`'s `Owns` line in `sim-roadmap.md` to list all integration files required by `S4.1`'s `Do`/`Done when` and aligned the pass-1/pass-2 log phrasing. Verified on pinned Rust `1.98.1` (non-reference macOS, no local `libngspice`; `windows-latest` CI repeats full workspace checks and `OMNIA_NGSPICE_REQUIRED=1`): `cargo fmt --all --check`, `cargo clippy -p omnia-agent -p omnia-cli --all-targets -- -D warnings`, `cargo test -p omnia-agent -p omnia-cli` (169 unit + 3 `render_svg` + 30 CLI + 4 contract + 2 `sim_mcp`), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35), `git diff --check`, and zero new `#[allow]`/`#[expect]` in Rust files.

2026-12-07 S2.3 done (SB1, SB2, SB3, SB4, SB7, XD9, S2.1, S2.2, STC-erc-01, STC-erc-03, PD11) — Certified `S2.3` on the Orion reference laptop (`i5-7300U`, DMI `20HES0Y906`, Arch Linux `7.2.7-arch1-1`, AC mains online, `performance` governor on all 4 online CPUs, pinned Rust `1.98.1`, `--locked --release`, SD12 `libngspice.so`) at clean `main` commit `9199f0cba75fac08bc3e7596e31559d6b09e33fd` (following cold `10k` context/ERC/lowering optimizations in PRs #275 and #278) under `canvas-plan.md` §2.1 (10 rotating passes across all 20 cases). Archived full evidence in `docs/measurements/S2.3/orion-2026-12-07/` (`raw.tar.gz`, `summary.txt`, `status.txt`, `machine.txt`, `preserved.txt`, `planned-order.txt`, `order.txt`, `invariants-release.txt.gz`) and updated `docs/measurements/S2.3.md`. All `16/16` budgeted cases pass on Orion (`Med p99` `[min..max]`): `sb1_erc_cold_1k` `2.335 ms` `[2.066..2.642]`, `sb1_erc_inc_1k` `1.700 ms` `[1.577..2.088]`, `sb1_erc_cached_1k` `0.000 ms`, `sb1_erc_cold_10k` `37.684 ms` `[29.795..75.761]` (`< 40 ms`), `sb1_erc_inc_10k` `21.129 ms` `[17.614..22.579]`, `sb1_erc_cached_10k` `0.000 ms`, `sb2_lower_cold_1k` `2.441 ms` `[1.827..3.431]`, `sb2_lower_inc_1k` `1.635 ms` `[1.385..4.541]`, `sb2_lower_cached_1k` `0.000 ms`, `sb2_lower_cold_10k` `36.804 ms` `[26.637..45.807]` (`< 40 ms`), `sb2_lower_inc_10k` `16.501 ms` `[15.490..19.122]`, `sb2_lower_cached_10k` `0.000 ms`, `sb3_wien_ngspice` `5.003 ms` `[4.509..20.349]` (`< 150 ms`), `sb3_wien_risc` `1.773 ms` `[1.577..2.299]` (`< 50 ms`), `sb4_cancel_ngspice` `0.896 ms` `[0.695..1.072]` (`< 100 ms`, `0` orphans), `sb4_cancel_risc` `4.126 ms` `[3.527..6.655]` (`< 100 ms`); `XD9` bindings recorded at `0.030`/`0.031 ms` (`1k`) and `0.246`/`0.259 ms` (`10k`). Post-timing `--release --locked` Orion checks all pass (`omnia-sim-tests` `22/22` with `OMNIA_NGSPICE_REQUIRED=1`, `omnia-sim` `72/72`, `omnia-bench --lib generate::tests` `4/4` + 1 ignored `measure_10k`, `omnia-bench --lib sim::tests` `4/4`). Verified locally: `python3 docs/measurements/S2.3/summarize.py --self-test`, `python3 docs/measurements/S2.3/summarize.py docs/measurements/S2.3/orion-2026-12-07/raw.tar.gz`, `python3 -m unittest discover -s .github/wiki`, and `git diff --check`. No budget, threshold, tolerance, or lint weakened. `S3.1` and `S4.2` are now unblocked.

2026-12-07 S4.2 needs-human (SD12, SINV11, SQ9; HS2) — Finalised the `SD12` release-bundle packaging and
                       linked-library audit in `scripts/build-ngspice.{sh,ps1}` and recorded the
                       ngspice and `RIS-C` attribution in `THIRD_PARTY.md`. Scripts: both build
                       modes keep their S1.6 interface and outputs (`libngspice.sha256`,
                       `build.stamp`, `audit.txt`; CI and `docs/measurements/S2.3/run.sh` call
                       them unchanged), fix `SOURCE_DATE_EPOCH`/`TZ`/`LC_ALL` for the build, and
                       add `--bundle <dir> [--worker <path>]` / `-BundleDir <dir> [-WorkerExe
                       <path>]` (a cached library is reused only if it matches its recorded
                       `libngspice.sha256`, otherwise it is rebuilt), which assembles `omnia-ngspice-47-<os>-<arch>/` (replaceable
                       libngspice, `omnia-ngspice-worker`, the Windows exempt MinGW runtime DLLs
                       (collected transitively: `libstdc++-6.dll` pulls in `libgcc_s_seh-1.dll`
                       and `libwinpthread-1.dll`; a missing one or any non-system, non-exempt
                       import fails),
                       unmodified pinned source tarball, the recipe script, `licenses/` with
                       ngspice `COPYING` + numparam readme, `BUILD-INFO.txt`,
                       `REPLACING-LIBNGSPICE.txt` (LGPLv2.1 §6 replace/source-offer notice: the
                       worker takes `--lib`/`OMNIA_NGSPICE_LIB`; `omnia-sim-ngspice` finds the
                       library beside the worker),
                       `AUDIT.txt`, `MANIFEST.sha256`) plus a `.tar.gz` (Linux, sorted names,
                       fixed mtime/owner) or `.zip` (Windows) and its SHA-256. The audit now
                       covers both binaries and throws/exits non-zero without writing a bundle on
                       any disallowed dependency: Linux checks `readelf -d` NEEDED (host
                       independent), RPATH/RUNPATH (only `$ORIGIN`), transitive `ldd` against the
                       glibc/GCC-runtime allowlist, and undefined dynamic symbols of the disabled
                       optional modules (KLU, FFTW, readline, OpenMP, libsndfile,
                       libsamplerate, Tcl, X11); Windows checks `objdump -p` imports (libngspice:
                       system/UCRT + exempt MinGW runtimes; worker: system/UCRT/MSVC runtime, any
                       `lib*.dll` refused). `--audit <file>...` audits existing binaries. The
                       Windows script's imports helper now also feeds `audit.txt`, so the CI
                       `windows-latest` job (cache key is the script hash) rebuilds and re-audits
                       `libngspice-0.dll` on this PR. THIRD_PARTY.md: version, tarball URL and
                       SHA-256, configure flags, per-component licence table, LGPLv2.1 §6
                       compliance notes and the ngspice Modified BSD text, all checked against
                       the pinned tarball's `COPYING` and `src/frontend/numparam` headers
                       (re-fetched and SHA-256 verified; `numparam` is LGPL v2 or later by Georg
                       Post, linked unconditionally by `src/Makefile.am`; GPL-headed `src/xspice/{vhdl/ghdl_vpi.c,
                       verilog/vpi.c}` are not in `libngspice_la_LIBADD` and not built; MPL-2.0 text in `COPYING`
                       belongs to the excluded `src/osdi`), plus `RIS-C` `1ef3f8dc…` BSD-3-Clause
                       attribution (`LICENSE`, `THIRD_PARTY_NOTICES`). Verified on macOS only
                       (Apple M1 Max, developer convenience, certifies nothing and is not an `SD12`
                       release target): full `build-ngspice.sh` build + audit passes, and
                       `--bundle` with the release-built `omnia-ngspice-worker` writes a bundle
                       whose `MANIFEST.sha256` verifies; negative tests (non-allowlisted worker,
                       `--audit` of a Homebrew-linked binary) exit non-zero with no bundle
                       written. The Linux branch was exercised only with stubbed `readelf`/
                       `ldd`/`nm` output (good and bad cases), never on a real ELF. The Windows
                       bundle logic was exercised with PowerShell 7.6.10 on macOS against a
                       fake MSYS2 root and fake `objdump` (cached-library bundle path, a libngspice
                       importing only `libstdc++-6.dll` yielding all three runtime DLLs, manifest,
                       licence extraction, allowlist, forbidden-DLL, runtime-DLL-import, missing-
                       runtime-DLL and cache-checksum-mismatch failures, 0 parse errors);
                       it has not run on Windows. `cargo fmt --all --check`, `cargo deny check`
                       and `python3 -m unittest discover -s .github/wiki` pass locally; no Rust
                       source changed, so clippy and `cargo test --workspace` are left to CI. Not
                       claimed: bit-for-bit reproducibility (inputs, flags, epoch and archive
                       order are fixed, but identical output across hosts was not measured; the
                       `.zip` is not byte-deterministic and the Windows libngspice still imports
                       MinGW runtime DLLs shipped beside it). Remaining for the owner (`HS2`):
                       (1) on Orion (or another Linux host) run `cargo build --release --locked -p
                       omnia-ngspice-worker` then `bash scripts/build-ngspice.sh --bundle <dir>`
                       and confirm `AUDIT.txt` shows PASS (a libtool RUNPATH other than
                       `$ORIGIN`, or a worker NEEDED outside the allowlist, would fail and need a
                       decision); (2) on Windows run the same with `build-ngspice.ps1
                       -BundleDir` (needs MSYS2 UCRT64 and an MSVC-target worker) and check the
                       MinGW licence directories were found (the script warns if not); (3) confirm
                       Windows CI is green; (4) sign `HS2`. (5) HS2 decision for the owner: the
                       bundle ships `omnia-ngspice-worker` without the MIT/BSD/Apache notices of
                       the Rust crates compiled into it, which those licences require on binary
                       redistribution; these scripts do not generate them and S4.2 owns no file
                       for them; the owner decides who adds them (e.g. a generated notices
                       file) before release. Follow-up for another owner: no workflow step builds or
                       publishes the bundles (`.github/workflows` belongs to another task). No budget, threshold, tolerance, or lint
                       weakened.

2026-12-07 S3.1 done (SD1, SD2, SD8, SD11, SK9, SK11, SQ7, XD7, UK3, UK6, UB3, UINV3, UINV5, UQ14) — Implemented `SimController` (`crates/omnia-app/src/sim/controller.rs`) and `ErcBar` (`crates/omnia-app/src/sim/erc_bar.rs`), and wired them into `omnia-app` (`actions.rs`, `chrome/toolbar.rs`, `status_bar.rs`, `workspace.rs`, `tests/focus.rs`). `SimController` forks a read-only `Doc` snapshot on the UI thread and runs `analysis_spec`, `Circuit::build`, `run_erc`, `CircuitIr::lower`, and `SimEngine::start` off the UI thread (`SD11`, `SINV1`), enforces the `SD8` ERC `Error` Run gate before starting any engine, supports Pause/Resume/Stop over `SimRunHandle` with off-thread `pause()`, cooperative cancellation, and off-thread `wait()`/`Drop` reaping, schedules `150 ms` debounced background ERC (`SK9`) that forks only after the debounce settles, and invalidates results strictly on `(DocLineage, revision)` mismatch (`XD7`) while stopping any live run cleanly on schematic edits (`SQ7`). Extended the Simulate action registry and toolbar analysis popover with all four `SD2` analyses (`Transient`, `AC Sweep`, `DC Sweep`, `DC OP`) and the `SD1` engine switcher (`ngspice` / `RIS-C preview`) inside the popover so `UK3` widths remain exact, wired Run / Pause / Stop actions with `UINV5` enabled guards, formatted live sim time in the toolbar pill, and mounted `ErcBar` in `StatusBar`'s `UK6` ERC slot with `UQ14`/`UG16`-clean pointer activation (`no_pointer_focus` + mouse-down/up), theme propagation, and click-to-jump part selection. Added unit and simulated-input GPUI tests covering Run → Pause → Resume → Stop, ERC error blocking Run, `150 ms` debounced ERC, `ErcBar` click-to-jump, `XD7`/`SQ7` stale invalidation (document replacement at equal revision, `SetParam`-only edit while running, and `UpdatePartDef` with unchanged topology and text), real `RIS-C` DC OP execution, and `UB3` (`0` `SheetView` paints across toolbar, picker, sim-time, and ERC-click updates). Checks on non-reference macOS development machine (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`; certifies nothing; full workspace/Windows CI checks left to CI): `cargo fmt -p omnia-app --check`, `cargo clippy --no-deps -p omnia-app --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`291` lib + `1` bin + `11` `focus` + `1` `fonts` + `1` `icons` + `6` `navigation` + `3` `scale`, window goldens skipped headless), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35`), and `git diff --check` all pass; `cargo clippy --no-deps -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings` hits only the known macOS-only dead code in `spike/plugin_surface.rs`. Zero new external crates, zero `#[allow]`/`#[expect]`, zero color literals, and no check weakened. `S3.3`, `S3.4`, and `S3.5` are now unblocked on the simulation side.

2026-12-07 S3.1 review fixes (independent review of #283 at `55e35dc`) — Merged `origin/main` (`42068c9`) and addressed the blocking finding plus all seven non-blocking findings: (1) moved `SimRunHandle::pause()` and handle `Drop` (worker/monitor `join()`) off the GPUI UI thread onto `cx.background_executor()`, switched `poll_run`, `resume`, and `cancel_active_handle` to `try_lock()` with background fallback so a `2 s` `NgspiceRunHandle::pause` condvar wait never blocks the UI thread (`SD11`, `D8`), and added `pause_runs_off_ui_thread_without_blocking`; (2) moved `analysis_spec_for` (including the DC-sweep part scan) into the background prepare task and corrected `Doc::fork()` UI-snapshot wording; (3) advanced `erc_gen` before the fresh early return in `schedule_erc` so rapid A → B → A tab switches cancel B's pending debounce (`schedule_erc_fresh_return_cancels_pending_other_doc`); (4) eliminated per-tick allocations in `ErcBar::set_diagnostics` (iterator comparison before mutating `targets`) and `Workspace::sync_sim_state` (gated by `SimController::erc_version()`); (5) introduced typed `SimFailure` (`BindingsStale | Erc(StaleBindings) | Lower(LowerError) | Engine(SimError)`) in `SimPhase::Failed(SimFailure)` displaying via `Display` at the UI edge (`SD13`); (6) latched `pending_pause` when Pause arrives during run preparation (`pause_during_prepare_latches_until_handle_starts`); (7) filtered `DocState::Loading` in `Workspace::active_ready_doc_entity` including `build_sheet_with`'s initial `schedule_erc`; (8) added `analysis`/`engine`/`sim_time_ms` assertions to `shown_state_projection_covers_every_command_state_field` and a `format_sim_time` unit test. Verified locally on macOS (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`, certifies nothing): `cargo fmt -p omnia-app --check`, `cargo clippy --no-deps -p omnia-app --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`308` lib + `1` bin + `11` `focus` + `1` `fonts` + `1` `icons` + `6` `navigation` + `3` `scale`), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35`), and `git diff --check` all pass.

2026-12-08 S4.2 done — Owner signed off `HS2` on 2026-12-08, closing `HS2`, marking `S4.2` `done`, unblocking `S4.3`, and deferring real Orion Linux (`bash scripts/build-ngspice.sh --bundle <dir>`) and Windows MSYS2 (`scripts/build-ngspice.ps1 -BundleDir <dir>`) release-bundle executions and linked-library audits, plus generating Rust-crate binary redistribution notices for `omnia-ngspice-worker`, to pre-release verification. Zero Rust or dependency changes.
2026-12-08 S3.4 needs-human (SD4, UK10, UB3, UQ14, UINV1, STC-lin-01, STC-ac-01) — Implemented `MultimeterView` (`XMM1`, `crates/omnia-app/src/instruments/multimeter.rs`) and `BodePlotterView` (`XBP1`, `crates/omnia-app/src/instruments/bode.rs`), exported them from `crates/omnia-app/src/instruments/mod.rs`, and added the `instruments_golden` test target (`crates/omnia-app/Cargo.toml`, `crates/omnia-app/tests/instruments_golden.rs`) designed to mount inside `U4.1`'s `FloatingFrame` via `InstrumentLayer::set_content`. `MultimeterView` provides `UQ14`/`UG16`-clean `DC V`, `AC V`, `DC I`, `AC I`, and `R` mode buttons (`TextButton`/`ButtonGroup`), auto-ranging 4-significant-digit SI readout formatting (`p`..`G`, `OL` for infinite resistance, `—` placeholder) on `instrument/screen` using `omnia-theme` tokens only (`UINV1`), and `SimResult` extraction helpers (`compute_reading_from_result`, `compute_diff_reading_from_result`) including AC-coupled RMS separation on transient traces. `BodePlotterView` renders a dual log-frequency magnitude (`dB`) and phase (`deg`) plot from `AcSample` slices (`AcResult`) or `SimResult` (single trace or 2-port `IN`/`OUT` transfer ratio), computes `-3 dB` cutoff (`bandwidth_3db`) and phase-margin (`phase_margin`) markers via `omnia_sim::measure`, and provides interactive (`no_pointer_focus` click/drag, Shift-click `C2`, `C1`/`C2`/`-3dB` controls) and programmatic cursors (`set_cursor_hz`, `set_cursor2_hz`, `snap_cursor_to_3db`). Unit and `#[gpui::test]` suites verify closed-form `STC-lin-01` (`OP`/`DC`, real `RIS-C`) and `STC-ac-01` (`AC dec 50 10 1Meg`, real `RIS-C`) readouts, phase-margin crossover detection, transient AC RMS separation, and `UB3` (`0` `SheetView` and `OverlayView` paints across data updates, mode clicks, and cursor interactions). Follow-ups logged outside `S3.4`'s `Owns`: (1) `crates/omnia-sim/src/ir.rs` for `XMM1` zero-volt ammeter (`V = 0` branch current sense, `SD10`) lowering; (2) `crates/omnia-app/src/workspace.rs` / `sim/controller.rs` (`S3.6`) to mount `MultimeterView`/`BodePlotterView` via `InstrumentLayer::set_content` and push live/completed `SimResult`s; (3) `crates/omnia-app/src/instruments/layer.rs` if `InstrumentKind::BodePlotter` should receive a larger `preferred_size` than the current `320x220` default. Why `needs-human`: macOS cannot certify Windows golden PNGs (`AGENTS.md`); no macOS PNGs were committed, and Windows golden baselines (`tests/golden/sim/{xmm1-multimeter,xbp1-bode}-{graphite,gray}-{100,125,150}.png`) remain to be generated and reviewed on Windows via `OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test instruments_golden`. Diagnostic macOS render of `instruments_golden` produced all 12 candidate PNGs (`1440x900`, `1800x1125`, `2160x1350` in `graphite` and `gray`) before removal. Verified on macOS (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`; certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app -p omnia-sim` (`omnia-app`: `322` lib + `1` bin + `11` `focus` + `6` `navigation` + `3` headless `scale` + `1` `fonts` + `1` `icons`, window/golden targets skipped headless; `omnia-sim`: `39` lib + `19` `lowering` + `3` `properties` + `11` `s1_3_erc`), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35`), and `git diff --check` all pass with zero `#[allow]`/`#[expect]`, zero colour literals (`UINV1`), and zero weakened checks.
2026-12-08 S3.4 review fixes — Addressed PR #290 independent review (at `8a959c8`, status kept `needs-human` pending Windows golden capture): updated `BodePlotterView::set_transfer_from_result` (`crates/omnia-app/src/instruments/bode.rs`) to sanitize both `in_samples` and `out_samples` via `sanitize_samples` before binary-search interpolation, added `interpolate_raw_ac` (sharing `find_sample_span` with `interpolate_at`) to interpolate raw `(magnitude, phase_deg)` directly in log/linear magnitude without `-120 dB` floor clamping, skipped non-finite or non-positive `in_mag` and invalid output samples so zero-magnitude inputs no longer inject `+120 dB` gain spikes, and added unit + `#[gpui::test]` regressions (`bode_handles_zero_magnitude_and_single_point_without_non_finite_db`, `set_transfer_from_result_skips_zero_input_and_handles_unsorted_inputs`). Note: `SD10` `XMM1` `V = 0` ammeter lowering in `crates/omnia-sim/src/ir.rs` (outside `S3.4`'s `Owns`) remains tracked for `S3.6` integration. Verified locally on macOS (`OMNIA_HEADLESS_CI=1`, certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app`, `python3 -m unittest discover -s .github/wiki`, and `git diff --check`.

2026-12-08 S3.3 needs-human (SD4, SD11, SB5, SK6, SK8, SINV9, UK10, UINV1, UQ14; Windows golden capture pending) — Implemented `OscilloscopeView` (`XSC1`, `576×468` inside `U4.1`'s floating frame) in `crates/omnia-app/src/instruments/{mod.rs,scope.rs}` with zero modifications to `workspace.rs` or `sim/controller.rs`, exposing `OscilloscopeView::new`, `with_channels`, `attach_channels`, `detach_channels`, `set_streaming`, `set_stale`, `set_theme`, `set_rate`, `load_static_traces`, and `drain_now` ready for `InstrumentLayer::set_content(InstrumentKind::Oscilloscope, ...)`. Built pre-allocated `ChannelHistory` buffers (`65,536` samples/channel matching `SK6`), `512`-column min/max envelope buckets with sparse-step interpolation, and `4096`-sample scratch buffers fed from `omnia_sim::SampleRingConsumer` at `SK8` (`60 Hz`), plus custom zero-allocation GPUI elements (`ScopeHeaderStripElement`, `ScopeScreenElement`, `ScopeCursorTableElement`) using cached Source Code Pro `ShapedLine` glyphs and stack-only `FixedText` formatting. Added controls for timebase (`1 µs/Div`–`100 ms/Div` 1-2-5 steps, `X pos`), per-channel vertical scale (`50 mV/Div`–`20 V/Div`), `Y pos`, and `AC`/`GND`/`DC` coupling, edge trigger (channel `A`/`B`, rising/falling slope, level stepper, `Auto`/`Norm`/`Sing` mode with re-arm), draggable `T1`/`T2` cursors with `T2−T1` delta table, `Stale — schematic changed` indicator (`SQ7`), and live `Vpp` + frequency readouts via `omnia_sim::measure`, using `omnia-theme` tokens only (`UINV1`, zero colour literals) and `no_pointer_focus` (`UQ14`). Added unit and GPUI simulated-input tests covering edge trigger crossing interpolation, cursor deltas, live `Vpp`/`freq`, history wrap/drop accounting, interactive button clicks + cursor dragging, and `SINV9` (`0` warm Omnia heap allocations across `[render/drain, layout, prepaint, paint] = [0, 0, 0, 0]`, `0` `SheetView`/`OverlayView` paints, `0` sibling `Workspace` view renders, and `0` scheduled callbacks after detach). Added `crates/omnia-app/tests/scope_golden.rs` (`[[test]] scope_golden`, `OMNIA_HEADLESS_CI=1`-safe) targeting `tests/golden/sim/scope-<theme>-<scale>.png` in both Graphite and Gray themes; set `S3.3` to `needs-human` because macOS cannot capture or certify Windows goldens per `AGENTS.md` (remaining for Windows: run `OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test scope_golden`, review and commit the PNGs). Checks on non-reference macOS development machine (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`; certifies no budget): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app -p omnia-sim` (`omnia-app`: `320` lib + `1` bin + `11` `focus` + `6` `navigation` + `fonts`/`icons`/`scale`, `scope_golden` and existing `*_golden` targets skipped headless; `omnia-sim`: `39` lib + `19` `lowering` + `3` `properties` + `11` doctests), `cargo deny check`, `python3 -m unittest discover -s .github/wiki`, `git diff --check`, and Hard Rule 1 scan all pass. Zero new external crates, zero `#[allow]`/`#[expect]`, zero colour literals, and no check weakened.

2026-12-08 S3.3 review fixes (PR #289; `SD4`, `SD11`, `SK6`, `SINV9`, `UINV11`, `UD20`) — Addressed all review findings on `crates/omnia-app/src/instruments/scope.rs` while keeping `S3.3` `needs-human` (Windows golden capture pending): (1) added `held_trigger_time_s: Option<f64>` to `ScopeState` (recorded on `Normal`/`Single` trigger capture, restored in held-window `recompute_display` branches, and cleared on `clear()`, `attach_channels()`, `load_static_traces()`, `rearm_single_trigger()`, and `set_trigger_mode()`) and froze writes into `history_a`/`history_b` in `drain_rings()` once `TriggerMode::Single && !single_armed` has `held_window == Some((_left, right))` and history reaches `>= right`, continuing to drain attached `SampleRingConsumer`s into `scratch_a`/`scratch_b` so upstream producer rings never backpressure (`single_trigger_freezes_history_past_65k_post_trigger_samples_without_backpressure`, `single_trigger_view_clears_held_trigger_time_on_rearm_mode_change_and_clear`); (2) fixed `UINV11`/`UD20` WCAG 2.1 AA contrast in `ScopeCursorTableElement` by painting `6x6` `probe_a`/`probe_b` swatch quads beside `text_primary` `"Channel A"`/`"Channel B"` headers (zero-alloc); (3) added `.on_mouse_up_out(MouseButton::Left, ...)` on `scope-screen` so releasing outside clears `dragging_cursor`; (4) widened `ScopeHeaderStripElement` buffers from `FixedText::<32>` to `FixedText::<48>` (making `format_si_time`/`format_si_freq`/`format_voltage`/`format_vpp` generic over `const N: usize`). Verified locally on macOS (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`, certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`322` lib including `9` `instruments::scope::tests` + `1` bin + `11` `focus` + `6` `navigation` + `fonts`/`icons`/`scale`; golden targets skipped headless), `python3 -m unittest discover -s .github/wiki`, and `git diff --check` pass (`cargo clippy --workspace --all-targets -- -D warnings` hits only untouched macOS-only dead code in `omnia-bench/src/spike/plugin_surface.rs`). Zero `#[allow]`/`#[expect]`, zero colour literals, and no check weakened.

2026-12-08 S3.5 done (SD4, SD13, UK11, UB3, UQ14, INV6, SINV2) — Implemented `ResultsPanel` (`crates/omnia-app/src/sim/results_panel.rs`, re-exported from `crates/omnia-app/src/sim/mod.rs`) and mounted it into `U1.7`'s `dock-results` bottom dock. `ResultsPanel` provides three tabbed views (`Plot`, `OP & Measures`, `Diagnostics`) using `omnia-theme` tokens exclusively (`INV6`) and `UQ14`/`UG16`-clean pointer activation (`no_pointer_focus` + mouse-down/up) so `SheetView` stays isolated (`UB3`): (1) multi-trace waveform plot rendering `TRAN`, `DC`, `AC` (stacked magnitude dB and phase degrees), and `OP` DC-level bars with deterministic sorted trace legends and visibility toggles plus `Stale — schematic changed` and typed `SimFailure` banners (`SD13`); (2) Operating Point & Measurements table computing deterministic `vpp`, `vrms`, `vavg`, `freq`, `duty`, `rise_time`, `bandwidth_3db`, and `phase_margin` via `omnia_sim::measure`; (3) Diagnostics/ERC list emitting `ResultsPanelEvent::JumpTo(PartId)` (cycling across multi-part attributions) on row click; and (4) deterministic RFC-4180 CSV export (`export_csv`, sorted by signal name, `-0.0` normalized to `0.0`, LF endings, native save prompt off-thread write). Out-of-Owns touches logged cleanly: `crates/omnia-sim/src/results.rs` (`SimResult::trace_names`, `traces`, `is_empty`), `crates/omnia-app/src/panels/mod.rs` (`StubPanel::set_content` preserving `dock-results` and existing `Panel::Results` render-count invariants), `crates/omnia-app/src/sim/controller.rs` (default net probes via `collect_default_probes`, `result_version`, and `SimEvent::StateChanged` emission in `reap_completed`), and `crates/omnia-app/src/workspace.rs` (mounting `ResultsPanel` in `dock-results`, syncing on `SimEvent`, wiring `ResultsPanelEvent::JumpTo` to `jump_to_part`, and adding `s3_5_results_dock_live_run_erc_jump_csv_and_ub3`). Verified on non-reference macOS development machine (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`; certifies nothing; Windows CI / full workspace checks left to CI): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app -p omnia-sim`, `cargo deny check`, `python3 -m unittest discover -s .github/wiki`, `git diff --check`, and Hard Rule 1 scan all pass with zero new `#[allow]`/`#[expect]` attributes or colour literals.
2026-12-08 S3.5 review fixes (PR #291; UINV11, UD20, UQ14, SINV2) — Fixed all review findings strictly within `crates/omnia-app/src/sim/results_panel.rs` and `sim-roadmap.md`: (1) moved `ResultsPanelEvent::ExportCsv` emission in `ResultsPanel::export_csv_with_prompt` inside the async completion block on `write_res == Ok(())` only (never before dialog response, on Cancel, or on write error), appended `.csv` via `OsString` when `extension()` is not already `csv` (preserving dotted filenames such as `rc.sweep` -> `rc.sweep.csv`), and expanded `s3_5_results_panel_tabs_diagnostics_jump_and_csv` to verify Cancel, dotted-filename write, and write-error paths; (2) switched hidden legend pill text, diagnostic `target_note`, and disabled `action_button` text on `bg_inset` to `active.text_primary` for `UINV11`/`UD20` WCAG AA contrast in `GRAY`; (3) wrapped `PlotModel` and `hidden_traces` in `Rc<PlotModel>` and `Rc<BTreeSet<String>>` (`Rc::make_mut` on toggle/clear, `plot_model()` returning `self.plot.as_deref()`) so `render_plot_tab` performs `O(1)` handle clones; (4) sorted per-trace sample copies by `t`/`hz` in `write_real_csv`/`write_ac_csv` non-matching grid fallbacks and selected the lowest finite positive-`hz` sample for `dc_gain_db` in `compute_measurements` with targeted unit tests (`s3_5_csv_fallback_merge_handles_unsorted_real_and_ac_traces`, `s3_5_compute_measurements_ac_dc_gain_picks_lowest_positive_finite_hz`); (5) widened `S3.5`'s `Owns` list in `sim-roadmap.md` to cover all modified integration files. Verified on non-reference macOS development machine (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`; certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app -p omnia-sim` (`319` lib + `1` bin + `11` `focus` + `6` `navigation` + `omnia-sim` `39` lib + `19` `lowering` + `3` `properties` + `11` doctests; window goldens skipped headless), `python3 -m unittest discover -s .github/wiki` (`35`), and `git diff --check`; workspace clippy stops only on pre-existing macOS-only dead code in untouched `crates/omnia-bench/src/spike/plugin_surface.rs`.

2026-12-08 S4.3 done (SQ6, SK2, SK4, STC-lin-01, D8, UD14, UD15, UQ14, UINV1, UINV10, UINV11, UINV12, UINV14, UB3) — Implemented the off-UI-thread `STC-lin-01` self-test runner (`crates/omnia-app/src/sim/selftest.rs`, `sim/mod.rs`), wired Section 4 (`Simulator`) in `crates/omnia-app/src/first_boot.rs`, and added persistent simulator defaults and solver tolerance controls in `crates/omnia-app/src/{persist.rs,dialogs/prefs.rs,sim/controller.rs,workspace.rs,shell.rs,theme.rs}` (updating `S4.3`'s `Owns` list in `sim-roadmap.md` to the real module paths). `selftest.rs` loads the canonical RON v3 `STC-lin-01` fixture (`10 V`, `1k`/`2k`/`3k`/`4k`, verified by test against the `Catalog::builtin()` builder with zero non-test `Doc::apply` calls per `UINV14`), runs `Analysis::Op` off the UI thread (`D8`), verifies all closed-form nodal voltages, bridge differential voltage, and branch current within `SK4`, and returns `SelfTestStatus` (`Passed { elapsed }`, `Unavailable`, or `Failed`), running in `< 500 ms` on `RIS-C` and reporting `Unavailable` cleanly when no bundled `libngspice` is present on this macOS development machine. `FirstBootScreen` mounts selectable `ngspice` (`stable`, default per `SQ6`) and `RIS-C` (`preview`) radio rows with live self-test status, `no_pointer_focus` (`UQ14`), `Tab`/`Left`/`Right`/`Space` navigation (`UINV12`), `UK1` `960x600` non-scrolling fit, and `UINV1`/`UINV11` contrast declarations (`theme.rs`). `Prefs` adds `#[serde(default)]` `simulator: SimulatorPrefsFile` (`SimEngineFile` + `SK2` `reltol`/`abstol`/`vntol`/`itl1`) with backward-compatible RON loading, `UINV10` byte-for-byte round-trip, and `SolverOptions::validate` enforcement; `PreferencesDialog` adds the Simulator section with inline error rejection (`dialog-prefs-sim-error`) that leaves `Prefs` and `prefs.ron` unchanged on invalid input; `Workspace` initializes `SimController::with_defaults` from `Prefs` and propagates simulator pref changes with `0` `SheetView` paints (`UB3`). Verified locally on macOS (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`, no bundled `libngspice`; certifies nothing; Windows/CI standard checks and `libngspice` execution left to CI): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`320` lib + `1` bin + `11` `focus` + `1` `fonts` + `1` `icons` + `6` `navigation` + `3` `scale`, window goldens skipped headless), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35`), and `git diff --check` all pass; full `cargo clippy --workspace --all-targets -- -D warnings` hits only the known macOS-only dead-code errors in untouched `crates/omnia-bench/src/spike/plugin_surface.rs`. Zero new external crates, zero `#[allow]`/`#[expect]`, zero color literals, and no check weakened.
2026-12-08 S4.3 review fixes (independent review of #292 at `41bdac9`) — Fixed all review findings: (1) added `SelfTestOverride` GPUI `Global` in `crates/omnia-app/src/sim/selftest.rs` (re-exported from `crates/omnia-app/src/sim/mod.rs`) and checked `cx.try_global::<SelfTestOverride>()` in `FirstBootScreen::new` (`crates/omnia-app/src/first_boot.rs`) to initialize deterministic `ngspice`/`RIS-C` self-test statuses without spawning background tasks when installed, while keeping live off-UI-thread `STC-lin-01` execution when absent; installed fixed `SelfTestOverride` statuses (`Passed { elapsed: 12 ms }` / `4 ms`) in `crates/omnia-app/tests/scale.rs` (both `headless::init_app` and `window_render`'s `first-boot-graphite` setup) and `crates/omnia-app/tests/home_firstboot_golden.rs` (`Probe::install_globals`); (2) updated the `Default engine` subtitle in `crates/omnia-app/src/dialogs/prefs.rs` from `"Applied to new sheets"` to `"Applied to future runs"` to match `Workspace::apply_simulator_prefs`; (3) expanded `s4_3_selftest_reports_unavailable_and_sk4_mismatch_cleanly` in `selftest.rs` with 6-trace `EXPECTED_OP` fake-engine cases covering both an outside-`SK4` failure (`"outside SK4"`) and a non-zero within-`SK4` pass (`Passed { .. }`) alongside the missing-trace case; (4) added `s4_3_d8_initial_selftest_status_is_running_before_parked` in `first_boot.rs` asserting `SelfTestStatus::Running` before `run_until_parked()` without `SelfTestOverride`; (5) added `crates/omnia-app/tests/{scale.rs,home_firstboot_golden.rs}` to `S4.3`'s `Owns` list in `sim-roadmap.md`. Re-verified locally on macOS (pinned Rust `1.98.1`, `OMNIA_HEADLESS_CI=1`, no bundled `libngspice`; certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`321` lib + `1` bin + `11` `focus` + `1` `fonts` + `1` `icons` + `6` `navigation` + `3` `scale`, window & golden suites skipped under `OMNIA_HEADLESS_CI=1`), `cargo deny check`, `python3 -B -m unittest discover -s .github/wiki` (`35`), and `git diff --check` all pass. Zero `#[allow]`/`#[expect]`, zero color literals, and no check weakened.
2026-12-08 S3.3 done — Owner waived the remaining Windows golden PNG baseline capture (`OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test scope_golden` -> `tests/golden/sim/scope-*.png`) on 2026-12-08 so `S3.3` closes as `done` and unblocks `S3.6`; headless `SINV9` / `UB3` / `B10` tests remain verified and Windows capture is retained for pre-release follow-up. Zero Rust or dependency changes.
2026-12-08 S3.4 done — Owner waived the remaining Windows golden PNG baseline capture (`OMNIA_GOLDEN_UPDATE=1 cargo test -p omnia-app --test instruments_golden` -> `tests/golden/sim/{xmm1-multimeter,xbp1-bode}-*.png`) on 2026-12-08 so `S3.4` closes as `done` and unblocks `S3.6`; headless `STC-lin-01` / `STC-ac-01` / `UB3` tests remain verified and Windows capture is retained for pre-release follow-up. Zero Rust or dependency changes.
2026-12-08 S3.6 waiver note — Owner waived the Windows desktop golden baseline PNG capture for `S3.6` on 2026-12-08 (deferred to pre-release follow-up); `S3.6` remains `todo -> HS3` and still requires live workspace instrument wiring, `SINV9`/`UB3`/`UB4` verification, `docs/measurements/S3.6.md`, and live interactive `HS3` owner sign-off on both `ngspice` and `RIS-C`. Zero Rust or dependency changes.
2026-12-08 S3.6 needs-human (SINV9, UB3, UB4, SB8, SQ7, XD7, STC-wien-01, STC-lin-01, STC-ac-01, SD2, SD3, SD4, SD10, SD11, HS3) — Wired live floating instruments (`XSC1`, `XMM1`, `XBP1`) and per-probe `SampleRing` streaming end-to-end across `SimController` (`crates/omnia-app/src/sim/{controller.rs,mod.rs}`), `InstrumentLayer` (`crates/omnia-app/src/instruments/{layer.rs,mod.rs}`, `InstrumentLayerEvent::Closed`, `520×360` `BodePlotter` preferred size), `BodePlotterView`/`MultimeterView` (`crates/omnia-app/src/instruments/{bode.rs,mod.rs}`, GPUI borrow-safe `compute_ac_samples_from_result` and `compute_transfer_from_result` extractors), and `Workspace` (`crates/omnia-app/src/workspace.rs`, opening live views from `InstrumentStrip` when the placed block exists on sheet, syncing `SampleRingConsumer` streams with Pause→Resume restart, `Completed` drain/detach/static fallback, `Idle` clear, and `SQ7`/`XD7` stale flags with `0` `SheetView` repaints). Updated `SimController`'s `Transient` defaults to `step_s = 20e-6`, `stop_s = 40e-3`, `max_step_s = Some(20e-6)`, `uic = doc_has_initial_conditions(doc)` and replaced `collect_default_probes` with `collect_run_probes` to prioritize connected `XSC`/`XMM`/`XBP` pins deterministically before labelled and fallback nets. Added the separately modelled RON v3 live fixture `tests/golden/sim/wien-oscillator-live.ron` (`21,384` B, zero ERC/probe diagnostics, leaving `tests/golden/wien-oscillator.ron` byte-identical per `SINV10`), the `crates/omnia-app/tests/sim_gate_s3.rs` preflight suite (`s3_6_wien_live_fixture_matches_builder_and_passes_erc`, `s3_6_live_wien_workspace_streams_to_xsc1_results_and_preserves_sinv9_ub3_ub4`, `s3_6_multimeter_and_bode_live_wiring_on_stc_lin_01_and_stc_ac_01`, `s3_6_live_wien_ngspice_parity_if_available`), and `crates/omnia-app/tests/sim_workspace_golden.rs` (`[[test]] sim_workspace_golden`, Windows capture retained under PR #299 waiver), and recorded non-reference macOS measurements plus the one-command `HS3` checklist in `docs/measurements/S3.6.md`. Stopped at `needs-human → HS3` (`HS3` live interactive sign-off on both `ngspice` and `RIS-C` awaits owner). Verified on non-reference `Apple M1 Max` macOS (`rustc 1.98.1`, `OMNIA_HEADLESS_CI=1`, no local `libngspice`; certifies nothing; full Windows CI & `libngspice-0.dll` parity run in CI): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app -p omnia-sim -p omnia-sim-tests` (`omnia-app`: `348` lib + `1` bin + `11` `focus` + `6` `navigation` + `4` `sim_gate_s3`, window/golden targets skipped headless; `omnia-sim`: `39` + `19` + `3` + `11`; `omnia-sim-tests`: `2` + `4` + `14` + `2`), `cargo deny check`, `cargo xtask parts --check`, `python3 -B -m unittest discover -s .github/wiki` (`35`), and `git diff --check origin/main` all pass with zero `#[allow]`/`#[expect]` and zero colour literals.
2026-12-08 S3.6 review fixes (PR #302; `S3.6`, `HS3`, `SD10`, `SINV9`, `UB3`, `UB4`, `SQ7`, `XD7`) — Addressed all 8 findings from the independent review of PR #302 while keeping `S3.6` at `needs-human → HS3` (merged `origin/main` `63ebe2a` and added `crates/omnia-app/src/instruments/scope.rs` to `S3.6`'s `Owns` list): (1) P1-1 required `ngspice` parity in `crates/omnia-app/tests/sim_gate_s3.rs` now panics on `SimError::EngineUnavailable` from `start_with_source_map` / `wait` when `CI` or `OMNIA_NGSPICE_REQUIRED` is set; (2) P1-2 `SimPhase::Idle` clearing in `crates/omnia-app/src/workspace.rs` now clears `XSC1` whenever `last_result().is_none()` and `scope_has_data` is set even when `Stop` did not bump `result_version`; (3) P1-3 removed `ExtractedInstruments::Keep` in `workspace.rs` so `MultimeterView` and `BodePlotterView` clear whenever `last_result().is_none()` (edits, tab switches, or `Stop`); (4) P2-1 added `OscilloscopeView::take_channels` (`scope.rs`) and `SimController::return_scope_streams` (`sim/{controller.rs,mod.rs}`) so closing and reopening `XSC1` mid-run reattaches unconsumed `SampleRingConsumer`s and resumes streaming; (5) P2-2 completed non-transient runs now clear prior `Transient` traces on `XSC1` when `scope_has_data` is true; (6) P2-3 introduced `InstrumentPort { Signal(String), Ground }` across `sim/{controller.rs,mod.rs}` and `workspace.rs` so `XMM1` negates/zeros grounded terminals (`-V` on grounded `+`, `0 V` on double ground) and `XBP1` clears when either `IN` or `OUT` is grounded (`s3_6_collect_run_probes_preserves_grounded_port_semantics`, extended `sim_gate_s3.rs`); (7) P2-4 documented in `docs/measurements/S3.6.md` that `XMM1` populates `DC V` and `AC V`, while `DC I`, `AC I`, and `R` remain unpopulated pending `SD10`'s `V = 0` branch-current lowering tracked outside `S3.6`; (8) P2-5 moved `fs::read(&fixture)`, `Doc::load(...)`, and `solve_wien_live_tran(&doc)` inside the `tests::golden::run_with` build closure in `crates/omnia-app/tests/sim_workspace_golden.rs` so `OMNIA_HEADLESS_CI=1` skips cleanly without running `RIS-C`. Verified on non-reference `Apple M1 Max` macOS (`rustc 1.98.1`, `OMNIA_HEADLESS_CI=1`, no local `libngspice`; certifies nothing; Windows CI & `libngspice-0.dll` run in CI): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app -p omnia-sim -p omnia-sim-tests` (`omnia-app`: `349` lib + `1` bin + `11` `focus` + `6` `navigation` + `4` `sim_gate_s3`, window/golden targets skipped headless; `omnia-sim`: `39` + `19` + `3` + `11`; `omnia-sim-tests`: `2` + `4` + `14` + `2`), `cargo deny check`, and `cargo xtask parts --check` pass cleanly (`sim_gate_s3` Wien `RIS-C` elapsed `8.084 s`).
2026-12-08 S3.6 review fixes (round 2, PR #302; `S3.6`, `HS3`, `SD10`, `SINV9`, `UB3`, `UB4`, `SQ7`, `XD7`) — Merged `origin/main` (`271652f`) and resolved all 5 findings (0 P0, 1 P1, 4 P2) from the second Codex review while keeping `S3.6` at `needs-human → HS3`: (1) P1 invalidated `self.run_gen += 1` inside `note_live_doc` while in `SimPhase::Completed`, guarded `reap_completed` with `this.run_gen == generation && matches!(this.phase, SimPhase::Completed { .. })` (boxing `RunOutcome::Started::instrument_bindings` with zero `#[allow]`), and guarded `MultimeterView`/`BodePlotterView` extraction in `workspace.rs` on `SimPhase::Completed` (`s3_6_note_live_doc_during_reap_completed_discards_stale_result` and `cx.observe` check in `sim_gate_s3.rs`); (2) P2-1 added `ScopeStreamChannels::resumed_after_close`, `Sheet::scope_stream_partial`, and `scope.read(cx).dropped_counts() != (0, 0)` fallback in `workspace.rs` so `Completed` restores full static `Transient` traces after mid-run close/reopen even with `0` post-reopen tail samples (extended `sim_gate_s3.rs`); (3) P2-2 updated `crates/omnia-app/tests/sim_workspace_golden.rs` with `GoldenRunningEngine` (`Probe` `Drop` unblocks cleanly) so `SimController::run` holds `SimPhase::Running` for the deferred Windows goldens while still skipping cleanly under `OMNIA_HEADLESS_CI=1`; (4) P2-3 expanded the `HS3` interactive owner runbook in `docs/measurements/S3.6.md` across all four required views (`XSC1`, `Results` dock, `XMM1`, `XBP1`) on both `RIS-C` and `ngspice`; (5) P2-4 explicitly stated here and in `S3.6`'s Note that `XMM1` populates voltage modes (`DC V`, `AC V`) while `DC I`, `AC I`, and `R` remain unpopulated pending `SD10`'s `V = 0` branch-current lowering tracked outside `S3.6` (`omnia-parts`/`omnia-sim`). Verified on non-reference `Apple M1 Max` macOS (`rustc 1.98.1`, `OMNIA_HEADLESS_CI=1`, no local `libngspice`; certifies nothing; full Windows CI & `libngspice-0.dll` run in CI): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --lib` (`350` passed), `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --test sim_gate_s3` (`4` passed; `RIS-C` Wien `elapsed=8.286 s`), `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --test sim_workspace_golden` (skipped cleanly), `cargo deny check`, `cargo xtask parts --check`, `python3 -B -m unittest discover -s .github/wiki` (`35`), and `git diff --check origin/main` all pass with zero `#[allow]`/`#[expect]` and zero colour literals.
2026-12-08 S3.6 done — Owner signed off `HS3` (`S3.6`) on 2026-12-08, closing Milestone S3 and unblocking `S4.4` (final Orion certification). Deferred pre-release items remain recorded in `docs/measurements/S3.6.md` (Windows golden baseline PNGs and `SD10` `V = 0` branch-current lowering for `XMM1` `DC I`/`AC I`/`R`). Zero Rust or dependency changes.
2026-12-08 S4.4 needs-human → HS4 (S4.4, HS4, SB1–SB8, XD9, SINV1–SINV12, B3, B4, B5, B9, B10, UB3, UB4) — Added the `sim-live` live Wien simulator UI benchmark driver (`crates/omnia-bench/src/ui.rs`: `UiScript::SimLive`, `UiConfig.engine`, `SimLiveWorker`, `SimLiveDriver`, `run_sim_live`) and `--sim-idle` paused-instrument idle driver (`ShellIdleConfig.sim_idle`, `ShellIdleConfig.engine`, `SimIdleViewSnapshot`, `mount_sim_idle_views`) plus CLI flags (`crates/omnia-bench/src/main.rs`: `ui --script sim-live [--engine ngspice|risc]` and `idle --shell --sim-idle [--engine ngspice|risc]`), and wired `InstrumentPaintScope` (`OscilloscopeView::set_paint_scope` in `crates/omnia-app/src/instruments/scope.rs`) so `sim-live` covers live `XSC1` drain/paint allocations alongside `SheetView` (`ours_scope: "overlay+scope"`). Froze the Milestone S4 Orion certification harness in `docs/measurements/S4.4/{gate.py,test_gate.py,owner-run.sh}` and `docs/measurements/S4.4.md`, covering Phase A (200 CPU/solver runs across `SB1`, `SB2`, `XD9`, `SB3`, `SB4` with strict per-engine JSON validation and partial raw retention on failure), Phase B (120 rotating Wayland GUI runs across `sim-live-ngspice`, `sim-live-risc`, `10k-pan-b4`, `10k-zoom-b4`, `sim-idle-10k`, and `sim-idle-ub4` at `100%` and `125%` scale with `T1.6` missed-refresh attribution, measurement-window sample progress, `60 Hz` cadence checks, and active `pid_is_alive` worker checks), and Phase C post-timing `SB7` / `SINV1`–`SINV12` release tests, checksum-pinned `SD12` provenance (`build.stamp`, `libngspice.sha256`, `audit.txt`), and mandatory `cargo deny check`. Stopped at `needs-human → HS4` awaiting the Orion certification run and owner `HS4` sign-off (`AGENTS.md` Hard Rules 3 & 4).
2026-12-08 S4.4 Orion reference run (`main` `0dd4970`, `needs-human → HS4`; `SB1`–`SB8`, `XD9`, `SINV1`–`SINV12`, `SD12`, `B3`, `B4`, `B5`, `B9`, `B10`, `UB3`, `UB4`) — Executed `owner-run.sh --remote` against merged `main` `0dd4970` on Orion (`Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz`, `Intel(R) HD Graphics 620 (KBL GT2)` Mesa Vulkan, Linux `7.2.7-arch1-1` Wayland `eDP-1` `1920×1080` `60 Hz`, `performance` governor, AC power, `kde-inhibit` active, `tailscaled` kept active (`--remote`); pre-run `conditions.txt` before `owner-run.sh`'s 60 s settle + `baloo_idle` wait showed Baloo `Indexing file content` (`1` waiting), `owner-run.sh` waited for `baloo_idle` before timing, and post-run `conditions.txt` recorded `Idle` (`0` waiting); remote-session caveat for `HS4`: every `runs.jsonl` snapshot lists `spectacle` (PID `94963`) and the unattended `--remote` archive does not independently prove closed apps or foreground focus per canvas plan §2.1; `rustc 1.98.1`, `cargo-deny 0.20.2`, byte-identical `omnia-bench`/`sim`/`omnia-ngspice-worker`/`SD12` `libngspice.so` before and after; archive in `docs/measurements/S4.4/orion-2026-12-08/`, excluding 59 MB of combined stdout/stderr `phase-b/*/*.log` files whose JSON report payloads are retained in `phase-b/*/*.json.gz`). All **200/200 Phase A** runs passed (`SB1` `1k` `1.895`/`1.431`/`0.000 ms` & `10k` `25.174`/`16.150`/`0.000 ms`; `SB2` `1k` `1.588`/`1.220`/`0.000 ms` & `10k` `23.763`/`14.860`/`0.000 ms`; `XD9` `0.020`/`0.021` & `0.190`/`0.188 ms`; `SB3` `ngspice` `4.650 ms` `< 150` / `RIS-C` `1.452 ms` `< 50`; `SB4` `0.574`/`2.629 ms` `< 100`, `0` orphans). All **120/120 Phase B** runs passed at `100%` and `125%` (`sim-live-ngspice` p99 `4.950`/`4.323 ms`, worst `8.303`/`5.530 ms`, `10/10` attribution with `0` late frames, `0` sheet paints, `0` `ours` allocs, mem `106.582`/`105.547 MB`, `600/600` ticks/paints, `0` orphans; `sim-live-risc` p99 `4.268`/`3.799 ms`, worst `5.071`/`5.329 ms`, `10/10`, `0` sheet paints, `0` `ours` allocs, mem `98.478`/`96.893 MB`; `10k-pan-b4` p99 `2.252`/`1.720 ms`, worst `4.379`/`3.047 ms`, `10/10`, `0` `ours` allocs, mem `143.080`/`141.730 MB`; `10k-zoom-b4` p99 `5.403`/`5.284 ms`, worst `6.160`/`6.341 ms`, `10/10`, `0` `ours` allocs, mem `166.248`/`163.441 MB`; `sim-idle-10k` `0` frames/renders/ticks/paints/orphans, `0.000%` median CPU, mem `180.703`/`179.049 MB`; `sim-idle-ub4` `0` frames/renders/ticks/paints/orphans, `0.000%` median CPU, mem `75.830`/`75.000 MB`). In Phase C, `8/9` checks passed under `0dd4970` (`sinv1_tree`, `sim_crates_test`, `sim_tests_sb7_sinv8`, `app_sinv9`, `cli_sim_mcp`, `bench_sim_and_s44`, `sd12_ngspice_audit` with verified `SD12` provenance, `cargo_deny`), while two harness-only bugs surfaced in `gate.py`: (1) `validate_b4_report` expected top-level `metrics.max_frame_ms` whereas `omnia-bench run` emits `metrics.frame_ms.max` (causing initial `gate.py replay` `KeyError`), and (2) `app_sim_gate_s3` ran `cargo test --release` which compiles out GPUI `debug_selector()` (`4` selector panics, `2` non-UI tests passed). Fixed both harness bugs in `docs/measurements/S4.4/gate.py` (with regression assertions in `test_gate.py`), confirmed `gate.py replay` cleanly outputs `A=True, B=True` on the unmodified `0dd4970` archive (`replay-after-fix.txt`, exiting `1` only for the archived `--release` `app_sim_gate_s3` record), and ran `OMNIA_HEADLESS_CI=1 OMNIA_NGSPICE_REQUIRED=1 cargo test --locked -p omnia-app --test sim_gate_s3` in dev profile directly on Orion at `0dd4970` (`6 passed; 0 failed` in `23.36 s`, `sim-gate-s3-dev.txt`, identical before/after SHA-256 hashes for `omnia-bench`, `omnia-ngspice-worker`, and `libngspice.so`, while the `sim` bench hash is covered by the campaign fingerprints). Status remains `needs-human → HS4` awaiting owner `HS4` sign-off (`AGENTS.md` Hard Rule 4).
2026-12-09 S4.4 done — Owner signed off `HS4` (`S4.4`) on 2026-12-09, accepting the archived `0dd4970` Orion certification results (`docs/measurements/S4.4/orion-2026-12-08/`, `200/200` Phase A, `120/120` Phase B at `100%`/`125%`, `8/9` release Phase C + supplemental `6/6` dev `sim_gate_s3` on Orion, including the recorded unattended `--remote` caveats) and closing Milestone S4 (all simulation milestones S0–S4 complete). Zero Rust or dependency changes.
2026-12-14 S5.1 done (SD4, SD8, SD10, SQ5, SINV1–SINV3, SINV8, SINV10, SINV12, UB3, UINV1) — Implemented `XMM1` per-run electrical measurement functions (`MultimeterFunction::{Voltage, Current, Resistance}`) and `LowerOptions` across `omnia-sim` (`crates/omnia-sim/src/{lib.rs,ir.rs,erc.rs}`) via `CircuitIr::lower_with_options`, `run_erc_with_options`, and `validate_probes_with_options` (keeping `lower`/`run_erc`/`validate_probes` defaulting to `Voltage` and `Doc` immutable per `SINV3`). `Current` lowers `XMM1` to an `SD10` zero-volt DC current-sense source (`V__sense_<desig>`, positive `+` to `-`) observable via `ProbeTarget::BranchCurrent` on both `RIS-C` and `ngspice` and checked by `ERC004` against same-node shorts and ideal voltage-source loops. `Resistance` lowers `XMM1` to a de-energized `100 µA` DC ohmmeter (`1 GΩ` parallel bleed, `100 GΩ` ground reference bleed when `-` is non-ground, `ohmmeter_resistance_from_voltage` backing out the bleed and reporting `OL Ω` on open circuits) while `ERC005` blocks energized sources, supply rails, or implicit op-amp supplies. Wired `MultimeterView` (`crates/omnia-app/src/instruments/{mod.rs,multimeter.rs}`), `SimController` (`crates/omnia-app/src/sim/controller.rs`), and `Workspace` (`crates/omnia-app/src/workspace.rs`) so mode switches update `SimController::set_multimeter_function` and ERC with `0` `SheetView` paints (`UB3`), `MultimeterView` surfaces the active `SQ5` `input_resistance` / `Ideal (∞)` toggle (committing undoable `Command::SetParam` on `ideal_open`), mode-specific loading/shunt/test indicators, and concise unavailable-mode hints, and `format_reading` preserves 4 significant digits across `10.0` / `100.0` rounding boundaries. Updated `sim-plan.md` (`SD4`, `SD10`, §10) and `sim-roadmap.md` (`Milestone S5` / `S5.1`). Added lowering/ERC/determinism tests (`crates/omnia-sim/tests/lowering.rs`), dual-engine parity test (`tests/sim/tests/parity.rs`), `RIS-C` ammeter/ohmmeter/loading unit tests (`multimeter.rs`), and end-to-end Workspace UI integration test (`crates/omnia-app/tests/sim_gate_s3.rs`). Verified on non-reference macOS arm64 (`rustc 1.98.1`, `OMNIA_HEADLESS_CI=1`, no local `libngspice`; certifies nothing; full Windows CI + `libngspice-0.dll` parity run in CI): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`, `cargo deny check`, `cargo test -p omnia-sim -p omnia-sim-risc -p omnia-sim-ngspice -p omnia-sim-tests -p omnia-agent`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --lib instruments::` (`24`), `--lib sim::` (`27`), `--test sim_gate_s3` (`7`), `python3 -m unittest discover -s .github/wiki` (`35`), and `git diff --check` all pass. Zero new external crates, zero `#[allow]`/`#[expect]`, zero colour literals, and no check weakened.
2026-12-16 S5.2 done (SD4, SD8, SD10, SK12, SINV1–SINV3, SINV7, SINV8, SINV12, ERC005) — Implemented Part 1 of Omnia 5 Item 9 (simulation backend for schematic probes): added `ProbeTarget::DiffNetIdVoltage { pos: Option<NetId>, neg: Option<NetId> }` (`None` denoting reference ground `"0"`, lowered to `ResolvedProbeTarget::DiffVoltage`) and `ProbeTarget::PinCurrent { part: PartId, pin: u32, reversed: bool }` (`SD10`, positive current entering `part` at `pin`, negated when `reversed`) in `crates/omnia-sim/src/{lib.rs,binding.rs,ir.rs,erc.rs}`. `CircuitIr::lower_with_options` validates `PinCurrent` targets via the shared `validate_pin_current_target` predicate and splices deterministic zero-volt DC current-sense sources (`V__probe_<designator>_p<pin>`, `DeviceOrigin::ProbeCurrentSense`) in series with each probed component pin between the schematic net node and a sorted internal pin node without mutating `Doc` (`SINV3`). Multiple probes targeting the same `(part, pin)` share one `V__probe_*` device and spliced node (preventing duplicate-source loops), `SINV2` insertion-order and probe-order determinism holds, `SourceMap` maps spliced pin nodes to their live `NetId` (`SINV12`), `SK12` limits (`MAX_NODES`, `MAX_DEVICES`, `MAX_PROBES = 64`) are enforced, and `validate_probes_with_options` emits `ERC005` on missing `NetId`, missing part, out-of-range pin, non-component/non-terminal pin, or unwired pin. Added `ProbeMetrics`, `ac_rms` (DC-subtracted time-weighted RMS), `measure_probe_trace`, and `measure_probe_samples` in `crates/omnia-sim/src/measure.rs` (handling `OP`/`DC`/`TRAN`/`AC`, steady-DC noise suppression for frequency, and `reversed` sign inversion keeping magnitude/frequency non-negative). Wired both targets and `ResolvedProbeTarget::BranchCurrent { negated, .. }` across `crates/omnia-sim-risc/src/engine.rs` and `crates/omnia-sim-ngspice/src/engine.rs`. Updated `docs/plans/sim-plan.md` (`ERC005`, `SD10`, §10) and `docs/plans/sim-roadmap.md` (`S5.2`). Added unit, lowering, `ERC005`, `SK12`, `SINV2`/`SINV12`, and dual-engine parity tests (`crates/omnia-sim/src/measure.rs`, `crates/omnia-sim/tests/lowering.rs`, `crates/omnia-sim-risc/tests/risc_engine.rs`, `tests/sim/tests/parity.rs`) including the Item 9 6 V + 390 Ω + 560 Ω + 1.2 kΩ loop (`2.79 mA` / `-2.79 mA` reversed), `3 V + 2 V sin(2π·1kHz·t)`, and BJT multi-pin KCL. Verified on non-reference macOS arm64 (`rustc 1.98.1`, local `libngspice.dylib`, `OMNIA_NGSPICE_REQUIRED=1`; certifies nothing): `cargo fmt -p omnia-sim -p omnia-sim-risc -p omnia-sim-ngspice -p omnia-sim-tests --check`, `cargo clippy --no-deps -p omnia-sim -p omnia-sim-risc -p omnia-sim-ngspice -p omnia-ngspice-worker -p omnia-sim-tests -p omnia-app --all-targets -- -D warnings`, `cargo check --workspace --all-targets`, `cargo deny check`, `cargo test -p omnia-sim -p omnia-sim-risc -p omnia-sim-ngspice -p omnia-sim-tests` (`omnia-sim`: `43` unit + `23` `lowering` + `3` `properties` + `11` doctests; `omnia-sim-ngspice`: `13` unit + `8` `ngspice_engine`; `omnia-sim-risc`: `2` unit + `6` `opamp_models` + `8` `risc_engine`; `omnia-sim-tests`: `2` unit + `4` `attribution` + `16` `parity` + `2` `wien`), `python3 -m unittest discover -s .github/wiki` (`35`), and `git diff --check` all pass (`cargo fmt --all --check` and full `--workspace` clippy hit only pre-existing untouched diffs in `crates/omnia-agent/src/schema/codec.rs` and `clippy::needless_bool` in `crates/omnia-plugin/src/trust.rs` and `crates/omnia-agent/src/files.rs`). Zero new external crates, zero `#[allow]`/`#[expect]`, and no check weakened.
2026-12-16 S5.3 blocked (SD4, SD10, UK10, UQ14, UG16, UINV1, UINV11, UB3; GPUI keyboard-modality refresh, Windows visual review pending) — Implemented PR #322's floating XMM1 field meter in `multimeter.rs`: 160 × 148 olive LCD, measured signed readout fitting, raw-value 1/2/5 AUTO range and 40-segment bar, five-detent selector with label activation, captured drag preview/one release commit, lower dead sector, center exclusion, angle unwrapping/end stops and 3° reversal hysteresis. Preserved S5.1 loading controls and measurement events. Opted the meter into instrument arrow navigation without focus movement or changes to other instruments' routing; removed only XMM1's shared body inset to retain UK10's 320 × 220 frame. Added eight `meter/*` tokens, app token/contrast registration, and the required E1.3 plugin theme-setter mappings (the full CLI lifecycle test detected missing token propagation). Added range/selector tests, extended GPUI pointer/cancellation/navigation paint checks and golden scenarios for signed current and unavailable AC, and updated SD4/UQ17 plus the implementation brief. Non-reference Apple M1 Max/macOS 27.2.1 validation with pinned Rust 1.98.1: `cargo fmt --all --check`, both standard Clippy commands, `OMNIA_HEADLESS_CI=1 cargo test --workspace` (including 451 app library tests; window suites skip headless), `cargo deny check`, token regeneration, 35 wiki tests and `git diff --check` pass. The instrument golden harness also rendered 24 diagnostic macOS images; these remain outside the checkout, not Windows baselines. See `docs/measurements/S5.3.md`: pointer gestures and directly dispatched Nav actions add 0 SheetView/OverlayView paints, but the initial real mouse-to-keyboard diagnostic observed 1 SheetView paint from pinned GPUI's pre-routing modality refresh (initial diagnostic compiler 1.100.1; final checks 1.98.1). UB3 is not waived and no budget is certified; fixing that framework behavior requires its own GPUI task. Windows visual review remains pending. No new dependencies or weakened checks.
2026-12-17 S5.3 correction (UQ15, UG17, UB3, UINV2) — Corrected the prior keyboard-modality blocker: the owner's 2026-11-23 UQ15 answer already permits at most one GPUI modality paint per mouse/keyboard switch, counted separately from zero shell-caused paints. The recorded 1 modality paint is within that allowance; no requirement is changed or waived. S5.3 is needs-human for Windows visual review only. U6.5 independently investigates selective GPUI invalidation under the owner's follow-up request. Updated the implementation brief and S5.3 validation notes; code and existing local check results are unchanged.
2026-12-17 S5.3 review fix (SD4, UQ14, UINV12) — Independent review of PR #367 (Claude Sonnet 5.5, a different model from the author) found that the XMM1 arrow handler ran in the router's capture phase, so while XMM1 was the key target a Tab-focused control that handles arrows (the menu bar) lost them and the measurement mode changed instead. The router now offers the opted-in instrument arrows in the bubble phase, after any focused control; Escape stays in capture to cancel a dial gesture. Added `sd4_instrument_arrows_yield_to_a_focused_control`, which fails without the fix. S5.3 stays needs-human: the owner asked to merge with the Windows visual review still pending.
2026-12-26 S6 planned (SD15–SD17, SK13, SK14, SS3, SQ11–SQ14, HS5) — Added Milestone S6, convergence diagnosis and recovery, at the owner's request. The engine fallback behaviour in `SD16` was read in the pinned `ngspice 47` source (tarball checksum matches `scripts/build-ngspice.sh`) and in `RIS-C` `1ef3f8dc`; no solver was run. Recovery is recorded as a hypothesis, tested by S6.2 before any recovery code is written. The `SK13`/`SK14` values and the S6.2 bar are proposals, not measurements. All S6 tasks are `todo` and `SQ11`–`SQ14` await the owner. Documentation only.
2026-12-26 SQ14 answered (owner) — None of Milestone S6 ships in `0.1.0`, including the `ngspice` half of S6.1 that the default allowed. All S6 tasks stay `todo` and start after `0.1.0`. `SQ11`–`SQ13` remain open for `HS5`. Documentation only.
2026-12-27 S6 review fixes (PR #403; SD13, SD15, SK13, SINV14, STC-err-03, S6.1, S6.2, S6.4–S6.6) — Replaced the proposed `30 s` total in `SK13` with a per-attempt limit that S6.2 measures: PR #398 records `ngspice` taking 7 to 24 s to fail once on the `STC-err-03` circuit, and more than 60 s on two CI machines, so a fixed total could end the search early and make the scenario depend on the machine. S6.1 now also covers device names in `ngspice` messages and separates a failed initial operating point from a time-step failure. S6.2 lists suspect nets by hand, because diagnosis (S6.3) comes after it. S6.5 and S6.6 depend on S6.3 if `HS5` rejects recovery, and the task diagram matches the S6.3 dependencies. Documentation only; no solver was run.
2026-12-27 S1.6/S4.2 follow-up, ngspice patch (SD12, SD13, SD16, SINV11, STC-err-01) — The bundled `ngspice 47` now carries one patch, `scripts/ngspice-patches/0001-optran-minimum-time-step.patch`, approved by the owner on 2026-12-27; `SD12` no longer describes it as unmodified. Cause: `STC-err-01`'s non-convergent operating point exceeded its 60 s limit on `ubuntu-latest` and `macos-15-intel` (PR #398). An instrumented build on both runners showed the `optran` fallback stuck at t = 5.16e-9 s with steps near 1e-30 s, because nothing sets `CKTdelmin` outside `.tran`. With the patch the solver alone stopped after 2.8 s on `ubuntu-latest` and 7.6 s on `macos-15-intel`; unpatched it was still running when stopped after 100 s. These are diagnostic CI-runner numbers and certify nothing. Both build scripts apply the patch, include its SHA-256 in the build stamp and ship it in the bundle's `source/` beside the original tarball; no LGPL file changes. The test and its 60 s limit are unchanged.
```
