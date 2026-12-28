# Omnia simulation: plan (reference)

This file is the reference for circuit simulation in Omnia: electrical rules checking (ERC),
component-to-model binding, circuit IR and SPICE netlist generation, dual simulation backends
(`ngspice` and `RIS-C`), live sample streaming, virtual instruments, and agent simulation tools.
The work itself is in [sim-roadmap.md](sim-roadmap.md), which lists tasks that cite the ids
defined here.

It extends [canvas-plan.md](canvas-plan.md), [wiring-plan.md](wiring-plan.md),
[mcp-plan.md](mcp-plan.md) and [ui-plan.md](ui-plan.md) and re-plans nothing they decide. Every
`B`, `K`, `G`, `D`, `INV`, `Q`, `W`-prefixed, `A`-prefixed and `U`-prefixed id is defined in
those files and still holds. It also depends on two plans that are not yet merged: the
component-definitions plan `parts-plan.md` / `parts-roadmap.md` (pull request #85, head
`1d162f9`; `P`-prefixed ids such as `PD5`, `PK4`, `P2.3`) and the circuit context plan
`context-plan.md` / `context-roadmap.md` (pull request #100, head `eee05c4`; `C`-prefixed ids
such as `CK4`, `CD13`, `C1.9`). Where this plan cites them, the cross-plan decisions `XD1`–`XD9`
(section 6) bind both sides. Section 13 lists the changes this plan requests from other plans
and crates.

Written 2026-11-23 against Omnia `main` (`b046bbb`) and `Reid-Engineered/RIS-C` (`24710eaf`).
Signed off at `HS1` on 2026-11-23 (task S0.2, against `main` at `0e8cb21`) by the coordinating
agent under the owner's delegation of that date, applying the cross-plan decisions `XD1`–`XD9`.
No Omnia simulation integration code exists yet.

## How to read this file

| Prefix | Meaning | Section |
| --- | --- | --- |
| `SB` | Performance, latency or accuracy budget, a hard requirement | 3 |
| `SK` | Constant every simulation crate must agree on | 4 |
| `SD` | Simulation architectural decision | 6 |
| `XD` | Cross-plan decision shared with the parts and context plans | 6 |
| `SINV` | Invariant: a rule that must hold in code, each with a test | 7 |
| `STC` | Reference circuit or error scenario with its expected result | 8 |
| `SS` | Spike: a measurement or prototype that settles an open technical fact | 9 |
| `SQ` | Open question for the owner, each with a default | 14 |
| `HS` | Human checkpoint | [sim-roadmap.md](sim-roadmap.md) |
| `S0.1`, `S1.1`… | Task (milestones are always written `Milestone S0`–`Milestone S4`, distinct from canvas spikes `S1`–`S8`) | [sim-roadmap.md](sim-roadmap.md) |

Status words follow the repository conventions: **DECIDED** (owner confirmed, or decided at
`HS1` under the owner's delegation of 2026-11-23), **DEFAULT** (build to this until an owner
decision replaces it), **HYPOTHESIS** (build only after the named `SS` spike confirms it), and
**PROPOSED** (becomes DECIDED or is amended at its named checkpoint). `HS1` settled every entry
it covered. The convergence entries added 2026-12-26 (`SD15`–`SD17`) wait for `HS5`.

`SPICE`, `ngspice`, `RIS-C` (`Reid-Engineered/RIS-C`), and standard component numbers
(`1N4148`, `2N2222`, `2N3904`, `2N7000`, `LM741`, `TL072`) are named here as open standards,
first-party/open-source engines, and generic device types. No commercial company or proprietary
product is named. Following parts `PD11`, the numbers are compatibility notes only: library
entry ids, file names, fixture ids and test names stay generic (`SD3`).

## 1. Scope

Owner decisions recorded 2026-11-23:

- **Engines (SD1):** Both `ngspice` (bundled) and `RIS-C` (the existing first-party pure-Rust
  SPICE crate `risc-c` at `Reid-Engineered/RIS-C`) integrate in parallel from Milestone S1 behind
  one shared `SimEngine` trait, with `ngspice` serving as the differential accuracy oracle on
  every reference circuit.
- **Analyses (SD2):** Full analog core in v1 — DC operating point (`OP`), transient (`TRAN`),
  AC small-signal sweep (`AC`), and single-source DC sweep (`DC`).
- **Components and models (SD3):** Passives (resistor, potentiometer, capacitor, inductor),
  independent & linear dependent sources and supply rails (DC, AC, sine, pulse, VCVS/VCCS,
  `+V`/`-V` rails, ground), diode, BJT, MOSFET, and behavioral plus macromodel op-amps —
  covering the Wien bridge oscillator and standard analog circuits. Every component reaches the
  simulator as a part definition embedded in the document (parts `PD3`, `XD1`, `XD3`); this
  plan owns lowering those definitions to solver input (`XD4`).
- **Instruments and views (SD4):** Floating **Oscilloscope** (`XSC1`, live ring-buffer traces),
  **Multimeter** (`XMM1`), **Bode Plotter** (`XBP1`), and the bottom-dock **Results** panel
  (plots, measurements, diagnostics, CSV export).

Out of scope for this plan (candidates for post-v1 milestones):

- Digital / mixed-mode simulation (logic gates, MCU co-simulation, XSPICE codemodels).
- Nested two-source DC sweeps, parametric, temperature, noise, sensitivity, Fourier/distortion,
  and Monte Carlo sweeps.
- Additional instruments beyond the four above (function generator, wattmeter, 4-channel
  scope, frequency counter, word generator, logic analyzer, logic converter, IV analyzer,
  distortion analyzer, spectrum analyzer, network analyzer). These remain menu entries only (UK4).
- Live edit-while-running re-simulation without stopping (SQ7 default: stop and mark stale).
- External netlist import (SPICE `.cir`/`.asc` import) and vendor encrypted models.
- Sub-circuit hierarchy / multi-sheet designs (out of scope per `ui-plan.md` UQ3).

## 2. Repository facts this plan rests on

Checked at Omnia `b046bbb` and `Reid-Engineered/RIS-C` `24710eaf`; rows amended at `HS1`
(2026-11-23) for `XD1`–`XD9`, with follow-up against parts plan head `1d162f9` and context
plan head `eee05c4`.

| Fact | Where | Consequence |
| --- | --- | --- |
| `Reid-Engineered/RIS-C` (`risc-c`, BSD-3-Clause, Edition 2024, Rust 1.91+) already implements classic analog SPICE (`OP`, single-source `DC`, `AC lin\|dec\|oct`, adaptive `TRAN` with BE/Trap/BDF2, `R`/`C`/`L`/`K`/`S`/`W`/`V`/`I`/`E`/`G`/`F`/`H`/`D`/`Q`/`M`, `.model`, `.subckt`, `.ic`, `.nodeset`, `.temp`), validated against `ngspice 47` on Linux/macOS/Windows, with `CompiledCircuit`, concurrent `Simulator`s, and `transient_with` streaming + `ControlFlow::Break(())` cancellation | `Reid-Engineered/RIS-C` `docs/AGENT_INTEGRATION.md`, `docs/COMPATIBILITY.md`, `docs/STATUS.md` | Omnia does **not** re-implement a SPICE solver in-repo. `omnia-sim-risc` wraps the pinned `risc-c` Git crate behind `SimEngine`, obeying `RIS-C` contract rule 8 (integrate via public API, never copy equations). |
| `RIS-C` does not support runtime behavioral expressions, `.control`, `.measure`, or nested two-source `.dc` | `RIS-C` `docs/COMPATIBILITY.md` | Op-amp macromodels are written as standard SPICE `.subckt`s using `R`/`C`/`E`/`G`/`D` (identical on both `RIS-C` and `ngspice`), all measurements run in `omnia-sim`, and v1 `Analysis::Dc` is single-source. |
| `omnia-doc` has no UI framework dependency (`INV12`) and owns `Doc`, `Connectivity` (`NetId`, `net_of`, `net_wires`), `Doc::fork()`, and `Doc::revision()` | `crates/omnia-doc/src/` | Simulation crates take a `Doc` snapshot (`Doc::fork()`) and stay 100% GPUI-free (`SINV1`). Context `C1.9` adds `Doc::lineage()` and exposes pin-to-net bindings and declared ground evidence via `Circuit::bindings`, matched to the document by lineage and revision (`CD18`, `XD4`). |
| `Part` currently stores `symbol`, `at`, `orient`, `designator: Arc<str>`, and `value: Arc<str>`, inside crate-private `StoredPart` | `crates/omnia-doc/src/doc.rs:53,93` | Parts `PD8` (tasks `P2.1`–`P2.3`) keeps `Part` unchanged and adds `def: PartDefId` and typed, override-only `params` on `StoredPart`, `Command::SetParam`, `Command::UpdatePartDef`, `Change::modified` and the single RON v3 with strict v2 migration (`XD1`). The simulator reads them through `Doc::part_def`, `Doc::part_def_id` and `Doc::resolved_param` and adds no document schema of its own (`SD9`, `SINV10`). |
| Parts plan (#85, `1d162f9`): one user-value grammar `PK4` in `omnia-doc` `units.rs` (`M` = mega; unit tokens and at most one space defined there); a one-terminal `rail` primitive with a `dc` voltage (`PK6`); shared parameter names `PK12`; embedded definitions carry pin roles and SPICE terminal order (`PD5`) and a `Primitive`/`Model`/`Subckt`/`None` binding (`PD3`); one built-in model tree under `library/` compiled by `cargo xtask parts` (`PD1`, `PD7`) | `parts-plan.md` sections 4, 6, 10 | The simulator has no value parser, no model tree and no model precedence of its own (`SK1`, `SD3`, `XD2`, `XD3`). |
| `omnia-symbols` currently has 6 compiled symbols: `Capacitor-IEEE-NonPolarized`, `Diode-COM-Standard`, `Ground-COM-General`, `IC-COM-OpAmp` (5 pins), `Resistor-IEEE-Potentiometer` (3 pins), and `Resistor-IEEE-Standard` | `crates/omnia-symbols/pins.toml`, `generated.rs` | `pins.toml` has one editing task at a time (`XD5`): parts `P1.4` adds the source symbols its starter parts need, then S1.1 adds the remaining v1 analog symbols from `vendor/electronic-symbols/` (inductor, any independent sources `P1.4` did not add, VCVS/VCCS dependent sources, NPN & PNP BJT, NMOS & PMOS MOSFET, supply-rail tags) and the symbol class, then S3.2 adds instrument/probe artwork. Every existing `SymbolId` stays unchanged. |
| `canvas-plan.md` D8 specifies background ERC/netlist on a `DocSnapshot` debounced at `K13` (`150 ms`) and single-producer ring buffers per channel drained by floating cached instrument views | `canvas-plan.md:366-378` | `omnia-sim` implements that exact SPSC ring-buffer contract (`SampleRing`) and debounced ERC runner. |
| `ui-plan.md` reserves toolbar analysis picker, Run/Pause/Stop controls, sim-time pill, status-bar ERC indicator, instruments strip, floating instrument frames (`U4.1`), and Results dock (`U1.7`, `U5.5`) | `ui-plan.md` UK3, UK4, UK6, UK10, UK11 | Milestone S3 wires real simulation state directly into those reserved slots with zero shell redesign. |
| `mcp-plan.md` §11 job model (`A3`) is designed for long-running cancellable simulation jobs; `AD7` sets tier 0 = read, tier 1 = undoable doc edit; `AD8`/`AD12` forbid floats in schematic DTOs | `mcp-plan.md:53-54`, `AD7`, `AD8`, `AD12` | S4.1 exposes `sim.erc`, `sim.results`, and `sim.measure` as tier 0 reads, `sim.run` as tier 0 read + bounded worker-process execution over `A3`, and adds an explicit `sim.*`-scoped amendment to `AD8`/`AD12` for finite canonical JSON numbers (while schematic geometry remains integer nm). |
| `deny.toml` allows `MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `MPL-2.0` (no GPL/LGPL) and restricts `allow-git` | `deny.toml:10-38` | All Rust crates and Omnia executables stay zero GPL/LGPL under `deny.toml`. Bundled `libngspice` disables all GPL and optional LGPL/MPL modules (zero GPL anywhere, zero third-party GPL/LGPL dynamic libraries, system C/compiler runtimes excepted) and is shipped strictly as a replaceable shared library loaded via `libloading` inside `omnia-ngspice-worker` to satisfy LGPLv2.1 §6 for upstream's statically compiled `src/frontend/numparam` (`SD12`/`SINV11`, owner decision 2026-12-02). `SQ4` (`HS1`, 2026-11-23): S1.5 adds `https://github.com/Reid-Engineered/RIS-C` to `deny.toml` `allow-git` pinned to a reviewed SHA. The owner made `RIS-C` public on 2026-11-23, so CI fetches it without a token. |
| `tests/golden/wien-oscillator.ron` models the mockup's Wien bridge oscillator (`R1`/`R2 = 10 kΩ`, `C1`/`C2 = 22 nF`, `R4 = 22 kΩ`, pot `R3 = 50%`, `D1`/`D2 = 1N4148`, `U1 = TL072`, two empty-designator grounds; `f_0 ≈ 723.4 Hz`) as RON v2 | `tests/golden/wien-oscillator.ron` | The v2 golden stays byte-identical; after migration its parts are unmodelled (`XD1`). S2.2 builds a separately modelled Wien fixture from its topology (embedded definitions, typed parameters, `±12 V` rails, headless probe specifications) as the headline `STC-wien-01` reference circuit for both engines. |

## 3. Budgets

Measured on the Orion reference machine under canvas plan §2.1 (`1920x1080 @ 60 Hz`, `100%` and
`125%`, ten interleaved repetitions) unless marked deterministic. All canvas (`B1`–`B10`) and UI
(`UB1`–`UB10`) budgets still hold while simulation is idle or running; these are added.

| ID | Budget | Measured by |
| --- | --- | --- |
| `SB1` | **ERC latency:** full ERC on `1k` sheet < 5 ms p99; on `10k` sheet < 40 ms p99 (background thread; 0 ms UI stall), on the modelled stress sheets of `SB2`. Evidence reports cold (fresh snapshot, empty caches), incremental (after one edit) and cached (no change since the last run) cases separately, and each case meets the threshold (`XD9`). | `cargo bench -p omnia-bench --bench sim` (Orion) |
| `SB2` | **Netlist lowering:** embedded definitions + `omnia-circuit` bindings → `CircuitIr` + SPICE text on `1k` sheet < 5 ms p99; on `10k` sheet < 40 ms p99. Measured on the new modelled stress sheets `Modelled1k` and `Modelled10k` (every part bound to a built-in definition, so lowering expands real devices; the existing stress sheets never change, parts `PD11`). Evidence reports cold, incremental (after one edit, through context `C1.3`'s incremental update) and cached cases separately, and each case meets the threshold (`XD9`). | same bench |
| `SB3` | **Cold run latency (Wien oscillator):** from Run click to first sample in `SampleRing` < 150 ms p99 on `ngspice` and < 50 ms p99 on `RIS-C`. The measured span includes acquiring the document snapshot and the state-matched `Circuit::bindings` read (or a circuit snapshot), ERC preflight and lowering (`XD9`); context `C1.7` records the bindings read cold and after an incremental update as evidence and gates nothing. | `bench sim --circuit wien --engine ngspice\|risc` (Orion) |
| `SB4` | **Cancellation latency:** Stop clicked during a heavy transient run returns to `Idle` and frees worker CPU within < 100 ms p99 (no orphan worker processes). | `bench sim --script cancel` (Orion) |
| `SB5` | **UI isolation during live simulation:** with `1k` sheet open, transient streaming into `XSC1` oscilloscope at `SK8` cadence (`60 Hz`, locked by `SS2` on Orion 2026-12-02), `B3` (< 16.7 ms p99, 0 missed refreshes), `B5` (≤ 33.3 ms), `UB3` (`SheetView` paint count = 0 while only `XSC1` updates), and `B10` (`allocs_per_frame.ours == 0` once `XSC1` buffers are warm) all hold. | `bench ui --sheet 1k --script sim-live` (Orion) |
| `SB6` | **Memory:** B9 (< 300 MB) holds on `10k` with simulation idle, and `< 300 MB` holds on `1k` with active live simulation + `XSC1` + Results dock; ring buffers and stored results are strictly bounded by `SK6` and `SK7`. | `memory_mb` in `SB5` and `B9` runs (Orion) |
| `SB7` | **Differential accuracy (`RIS-C` vs `ngspice`):** under the differential test tolerances (`SK2`), linear `OP`/`DC` relative error ≤ `SK4` (`1e-7`); nonlinear `OP`/`DC` ≤ `SK5` (`1e-4` rel + `1e-6` V/A abs); `AC` magnitude ≤ `0.05 dB` and phase ≤ `0.5°`; `TRAN` steady-state oscillation frequency ≤ `0.5%` and peak-to-peak amplitude ≤ `1%` on `STC-wien-01`. | deterministic CI test suite (`cargo test -p omnia-sim-tests`, created in S2.1) |
| `SB8` | **Idle zero cost:** when simulation is `Idle` (or `Paused` with static traces), `UB4` still holds (0 frames drawn, 0 worker CPU over 10 s). | `bench idle --shell --sim-idle --seconds 10` (Orion) |

## 4. Constants

| ID | Constant | Value |
| --- | --- | --- |
| `SK1` | User-facing value grammar (amended at `HS1` per `XD2`) | Parts `PK4`, one parser in `omnia-doc` `units.rs` (created by parts `P1.1`), shared by the parts loader, `Doc::apply` and the simulator: case-sensitive SI suffixes `f`, `p`, `n`, `u`/`µ`, `m` (`1e-3`), `k`/`K`, `M` (`1e6`), `G`, `T`, plus `meg`/`MEG` (`1e6`). `M` is mega and `m` is milli (parts `PQ2`). `omnia-sim` has no parser of its own: it reads typed parameters whose reals are finite `FiniteF64` values (parts `PD6`). Native SPICE number syntax applies only inside embedded model decks; the netlist emitter writes every number in plain decimal or exponent form with no scale suffix (`SINV6`). Unit tokens and whitespace (`10 kΩ`, `22 nF`: one optional space, the parameter's declared unit) are accepted exactly as `PK4` defines them. |
| `SK2` | SPICE solver tolerances | Interactive default options (passed identically to both engines via `.options` / `RIS-C` options): `RELTOL = 1e-3`, `ABSTOL = 1e-12 A`, `VNTOL = 1e-6 V`, `ITL1 = 100`. Differential oracle tests (`SB7`) tighten both engines to `RELTOL = 1e-6`, `ABSTOL = 1e-13 A`, `VNTOL = 1e-7 V` so stopping tolerance is 100× tighter than `SK5`. When `RELTOL < 1e-3`, `omnia-sim-risc` also scales `RIS-C`'s `transient_reltol` to `(RELTOL * 100).clamp(1e-5, 1e-3)` (`1e-4` for `DIFFERENTIAL`) because `risc_c::netlist::parse_str` leaves `transient_reltol` at `1e-3`. |
| `SK3` | Default temperature | `TNOM = 27.0 °C` (`300.15 K`), thermal voltage `V_T = k T / q ≈ 25.86492 mV` (`25.865 mV`). |
| `SK4` | Linear differential tolerance | `|a - b| <= 1e-7 * max(|a|, |b|) + 1e-12` (exact MNA match modulo floating-point ordering). |
| `SK5` | Nonlinear differential tolerance | `|a - b| <= 1e-4 * max(|a|, |b|) + 1e-6` for voltages (V) and currents (A); AC `<= 0.05 dB` magnitude, `<= 0.5°` phase; Wien transient `<= 0.5%` frequency, `<= 1.0%` Vpp. |
| `SK6` | Ring-buffer capacity | `SampleRing` holds `65,536` `(t: f64, y: f64)` samples per channel (`1 MiB` per channel, power-of-two lock-free SPSC ring). A full channel drops the incoming sample and increments its monotonic `dropped_count`. Push and pop complete without waiting or allocating. |
| `SK7` | Stored run result cap | At most `2,000,000` sample points and `32 MiB` of samples per trace, and `128 MiB` total stored result memory per run. Real samples use two scalars. AC samples use frequency, linear magnitude and unwrapped phase, so the byte limit applies first. A run halts cleanly with `ResultCapReached` when inserting or growing a trace would exceed a limit. Reserved trace capacity counts toward both byte limits. |
| `SK8` | Instrument redraw cadence | **`60 Hz`** (`16.7 ms` cadence) for live oscilloscope updates — promoted from the `30 Hz` default and locked after `SS2` (`docs/measurements/S0.4.md`, Orion 2026-12-02) certified `1.201 ms` p99 at 100% and `0.934 ms` p99 at 125% (`0` missed refreshes, `0` sheet paints, `0` warm Omnia allocs). |
| `SK9` | ERC debounce | `K13 = 150 ms` after the last `Doc::revision()` change (D8). |
| `SK10` | Reference ground node | SPICE node `"0"` (`NodeId(0)`). A net maps to `NodeId(0)` exactly when it carries declared ground evidence as context `CK4` defines it, which is `SQ3`'s default: a part whose symbol class is `Ground`, or a label whose text is exactly `0`. Lowering reads that evidence from `Circuit::bindings` (context `C1.9`, `XD4`). A `ground`-role pin (parts `PD5`) does not set the reference, and a name such as `GND` or `AGND` never does: it gets the `ERC001` hint, shared with context `ground.name_only`. Context `CD13` name/topology heuristics feed context findings only, never solver connectivity. |
| `SK11` | Engine timeout & cancel grace | Cooperative cancel grace `50 ms`, hard process kill (for `ngspice` worker) or `ControlFlow::Break(())` abort (for `RIS-C`) within `100 ms` (`SB4`). |
| `SK12` | Circuit limits | Max `65,535` nodes, `65,535` devices, `64` live probe channels per run (guarding both engines and IPC framing). |
| `SK13` | Recovery limits (`SD16`; HYPOTHESIS until `SS3`) | At most `6` attempts, counting re-checks, each with its own wall-time limit; the worst case is therefore `6` times that limit, and the panel shows it while recovery runs. The per-attempt limit is not set here: S6.2 measures how long failing attempts take on each engine and proposes it, and `HS5` approves it. An attempt that reaches the limit is stopped, recorded as `timed out` (not as failed to converge), and the next one starts. Stop cancels within `SK11`. |
| `SK14` | Recovery adjustments (`SD16`; HYPOTHESIS until `SS3`) | Exact class: `ITL1 = 500`; transient maximum step divided by `10`. Approximate class: Gear order 2 integration; `RELTOL = 1e-2`; `1 GΩ` from each suspect net to ground. The shunt is never below `1 GΩ`. |

## 5. Architecture

```
   omnia-app (GPUI UI thread)                       omnia-agent / omnia-cli (headless)
     SimController                                    sim.erc / sim.run (A3 job)
     Toolbar (Run/Pause/Stop, Analysis, Engine)       sim.results / sim.measure
     StatusBar (live ERC badge)                                  |
     XSC1 Oscilloscope / XMM1 / XBP1 / Results                   |
                |                                                |
     Doc snapshot (lineage, revision) SampleRing (SPSC, lock-free)|
     embedded part defs + typed params (parts PD8, XD1)          |
     omnia-circuit bindings + ground evidence (context, XD4)     |
                |                          ^                     |
   +------------v--------------------------+---------------------v------------+
   | omnia-sim (pure Rust, no GPUI, INV12)                                    |
   |   binding.rs   embedded definition + resolved params -> typed Device     |
   |   erc.rs       deterministic ERC on Doc snapshot (SB1, XD6)              |
   |   ir.rs        canonical CircuitIr + many-to-many source map (SB2, XD4)  |
   |   netlist.rs   deterministic SPICE emitter, plain numbers (SK1, SINV6)   |
   |   engine.rs    SimEngine trait, SimRunHandle, SampleRing, SimState       |
   |   results.rs   OpResult, TranResult, AcResult, DcResult, measurements    |
   +-------------------+-----------------------------------+------------------+
                       |                                   |
                       | SimEngine                         | SimEngine
                       v                                   v
   +-----------------------------------+   +----------------------------------+
   | omnia-sim-ngspice                 |   | omnia-sim-risc                   |
   |   worker IPC + libngspice loader  |   |   thin adapter over pinned       |
   |   omnia-ngspice-worker binary     |   |   `risc-c` (Reid-Engineered/     |
   |   replaceable libngspice (.dll/.so) | |   RIS-C @ 1ef3f8dc, BSD-3-Clause)|
   |   crash-isolated, kill-on-cancel  |   |   CircuitBuilder / netlist ->    |
   |   binary double streaming         |   |   transient_with -> SampleRing   |
   +-----------------------------------+   +----------------------------------+
```

**Lane boundaries:**
- `omnia-sim`, `omnia-sim-ngspice`, and `omnia-sim-risc` have **zero GPUI dependency** (`SINV1`,
  extending `INV12`). All unit, property, and differential tests run headlessly in standard CI.
- `omnia-doc` has **zero simulator dependency**. It stores schematic items, embedded part
  definitions and typed parameter overrides (parts `PD8`, `XD1`) and screens embedded decks
  (parts `PD10`); all lowering lives in `omnia-sim` (`XD4`).
- Dependencies run one way (`XD8`): `omnia-parts` (catalog, import), `omnia-circuit` (derived
  circuit facts) and `omnia-sim` plus its adapters (execution, results) are all headless.
  `omnia-sim` reads `omnia-doc` and the read-only `Circuit::bindings` (context `C1.9`); it needs
  no `omnia-parts` dependency at run time because every definition it lowers is embedded in the
  `Doc` (`XD3`). Test crates may use `omnia_parts::Catalog::builtin()` to build fixtures.
- Three identities stay distinct types (`XD4`): context `CK1` net keys, the agent plan's
  `NetKey`, and the solver `NodeId`.
- `omnia-canvas` draws on-sheet probe badges, rail tags, and instrument blocks using theme
  tokens (`probe/a`, `probe/b`, `stage/instrument-body`, `stage/tag-bg`, `stage/tag-text`); it
  never imports a simulator crate.

## 6. Decisions

### SD1 Dual engines behind `SimEngine` from Milestone S1. DECIDED (2026-11-23)

- Both `omnia-sim-ngspice` (`ngspice`, bundled) and `omnia-sim-risc` (adapter over the pinned
  first-party crate `risc-c` from `Reid-Engineered/RIS-C`) implement one `SimEngine` trait and
  integrate in parallel from Milestone S1.
- The user can switch engines per sheet/session (`ngspice` default/stable, `RIS-C` preview,
  matching `design/build-omnia.mjs:536-537`).
- Every reference circuit (`STC-*`) runs on **both** engines in CI; `ngspice` acts as the
  differential oracle verifying end-to-end Omnia-to-`RIS-C` lowering and numerical agreement
  (`SB7`).

### SD2 v1 analysis set: OP, TRAN, AC, DC. DECIDED (2026-11-23)

- `Analysis::Op` — DC operating point (all node voltages and source branch currents).
- `Analysis::Tran { step_s, stop_s, start_s, max_step_s, uic }` — time-domain transient
  simulation with live sample streaming into `SampleRing`.
- `Analysis::Ac { sweep: Dec | Oct | Lin, points, f_start_hz, f_stop_hz }` — AC small-signal
  linearised frequency sweep returning complex phasors `(re, im)` (displayed as magnitude dB +
  phase degrees).
- `Analysis::Dc { source, start, stop, step }` — single-source DC transfer sweep (matches
  `RIS-C` 0.1's `.dc` contract; nested two-source sweep deferred post-v1).

### SD3 v1 component and model set. DECIDED (2026-11-23; parameters and model resolution amended at HS1 per XD1, XD3)

The component coverage below stands (`XD3`). Every parameter named here is a typed parameter
declared in the part definition, using the parts plan's shared names (`PK12`).

- **Passives:** Resistor (`R`, `resistance`), Potentiometer (`R_pot`, 3-terminal, wiper ratio
  `wiper` in `0..1` and total resistance `resistance`, both with the defaults its definition
  declares; the simulation plan proposes `20 kΩ` and `0.5`; lowered to two series resistors
  `(1 - α)R` and `αR` meeting at pin 3), Capacitor (`C`, `capacitance`, optional `ic`), Inductor
  (`L`, `inductance`, optional `ic`).
- **Sources & power:** Independent DC/AC/SIN/PULSE voltage (`V`) and current (`I`) sources
  (`waveform` enum `dc`/`sin`/`pulse` with its real fields, `ac_mag`, `ac_phase`); linear
  dependent sources VCVS (`E`) and VCCS (`G`) (used both directly and inside macromodels;
  a CCCS (`F`) also appears inside the `optocoupler-npn` macromodel, added 2026-12-17); named
  supply rail tags (`+12V`, `-12V`, `+5V`, `+3.3V`, etc., lowered to DC voltage sources
  referenced to ground `0`, `SD10`); Ground (`0`).
- **Semiconductors:** Diode (`D`), NPN/PNP BJT (`Q`), NMOS/PMOS MOSFET (`M`) — using the classic
  SPICE device parameter subset supported identically by both `ngspice` and `RIS-C` (`docs/COMPATIBILITY.md`).
- **Op-amps:** Behavioral op-amp `.subckt` macromodel (`A_OL`, `GBW` dominant pole, `R_in`,
  `R_out`, diode rail-clamped output stage built strictly from `R`/`C`/`E`/`G`/`D` — zero
  behavioral expressions so it runs identically on both `RIS-C` and `ngspice`) plus built-in
  standard macromodels (`TL072`, `LM741` classes) authored from public datasheet parameters.
- **Op-amp reference (S2.1 correction, 2026-12-03):** the internal midpoint is held by an
  ideal VCVS at half the supply span (`Emid mid vee vcc vee 0.5`), so buffer return current
  cannot move the gain-stage reference or rail clamps. A passive high-impedance divider is
  insufficient: it caused saturation foldback and corrupted AC response under load.
  A `200 kΩ` resistor (`Rq vcc vee 200k`) supplies a DC path and idle current
  (`120 µA` at a `24 V` span). Model limitation: output load current returns entirely
  through `vee`; `vcc` carries only this idle current, none of the output load current.
  Supply branch-current probes therefore do not model physical output-stage power draw.
- **Model resolution (`XD3`):** the placed part's embedded definition decides. A `Primitive`
  binding (parts `PK6`) is lowered from its kind, its terminal order (parts `PD5`) and the
  resolved parameters; a `Model` or `Subckt` binding is lowered from the deck embedded in the
  definition. A definition that embeds several model entries selects one with its `model` enum
  parameter (`PK12`). Nothing is chosen from `Part::value`. A generic op-amp gets the `SQ8`
  behavioural macromodel as its default binding at placement, through its part definition
  (parts `PD11` `opamp-generic`).
- **Unmodelled parts:** a definition with binding `None` (every migrated v2 part and every
  `PlaceDef::Unmodelled` placement, parts `PD8`) is not lowered. A `Component`-class part of
  that kind with a connected pin, or a `PowerRail`-class part of that kind whether or not it is
  connected, is `ERC009` ("no simulation model", `SD8`). `Instrument` and
  `Probe` parts are lowered by class (`SD10`); ground and supply rails are lowered from their
  `ground` and `rail` primitive bindings (parts `PK6`).
- **Default binding at placement (`XD3`).** `Catalog::place_symbol(SymbolId, …)` (parts `P2.4`)
  embeds the definition marked `[symbol] default = true` for the symbol and falls back to
  `PlaceDef::Unmodelled` when it has no default. The picker and agent use this API, so placing
  a generic op-amp embeds its `SQ8` macromodel. `Catalog::place_command(source_id, …)` selects a
  specific definition, as S2.2 does for the Wien fixture's dual-JFET op-amp.
- **Supply contract.** S1.1 declares supplies for its models and verifies the generic op-amp's
  declaration. S1.2 lowering and S1.3 ERC read the same `supply: Option<SupplyDecl>` in the
  embedded `Model` or `Subckt` binding (parts `PD5`, `PD10`). A `SupplyDecl` names `pos` and
  `neg`, two distinct stored pin indices in the binding's terminal list, both with the `power`
  role. Its `implicit` field is an optional ordered pair of finite voltages `(pos, neg)`,
  with `pos > neg`. The `SQ8` generic op-amp declares `(+15 V, −15 V)`.
  Check the roles in the embedded definition and the pin membership in the context `C1.9`
  bindings. If both supply pins are connected (each has other pins on its net), lowering wires
  the terminals to those nets. If neither is connected and `implicit` is present, lowering adds
  two internal DC sources at those voltages referenced to node `0`, and `ERC008` is a Warning.
  With exactly one pin connected, or neither connected and no `implicit` pair, `ERC008` is an
  Error and the part cannot be lowered.
- **One model source (`XD3`):** the built-in models live in the parts plan's single
  `library/` tree (parts `PD1`, `PD7`, `PK11` licences). S1.1 contributes the `SD3` definitions
  the parts starter set (`PD11`) lacks to that tree, together with the symbols they bind to
  (rail definitions included, parts `PD11`); S1.2 owns lowering only; there is no second deck
  tree in `omnia-sim`. Following parts `PD11`, library ids, file names, fixture ids and test names are
  generic (for example `diode-signal`, `opamp-generic`); standard component numbers appear only
  as compatibility notes in descriptions.

### SD4 v1 instruments and result views. DECIDED (2026-11-23)

- **Oscilloscope (`XSC1`):** 2-channel (`A`, `B`, colours `probe/a`, `probe/b`) + trigger
  floating view inside `U4.1`'s frame (`576x468` per `UK10`). Drains `SampleRing` on a fixed
  cadence (`SK8`), never blocks the solver, never repaints `SheetView` (`SB5`, `UB3`).
- **Multimeter (`XMM1`):** 2-terminal floating readout for DC V, AC Vrms, DC/AC I, or R,
  surfacing its active input-loading configuration (`SQ5` `input_resistance` / `Ideal (∞)` toggle
  in voltage mode, `0 Ω` series ammeter indicator in current mode, `100 µA` de-energized test
  indicator in resistance mode).
  S5.3 uses PR #322's field meter treatment: 320 × 220 UK10 frame, 160 × 148 olive LCD
  at (15, 54), five-position selector centered at (250, 128), and charcoal housing in
  both themes (`meter/*` tokens). Detents are −114°, −57°, 0°, 57°, 114° in mode order.
  Captured drag previews cached readings, unwraps angles, clamps at end stops, ignores
  the inner 10 px / initial lower sector beyond ±142.5°, and applies 3° midpoint hysteresis.
  Release commits once; cancellation emits no measurement event. AUTO chooses the smallest
  1/2/5 × 10ⁿ full scale covering the raw absolute value (zero: 1 base unit), with 40 rounded
  segments and the reading's prefix. Missing/non-finite readings clear the bar. Input loading
  remains visible below the LCD. Static on-sheet symbols are unchanged (UB3).
- **Bode Plotter (`XBP1`):** 2-port (`IN`, `OUT`) floating magnitude (dB) + phase (deg)
  log-frequency plot driven by `AcResult` with cursors and `-3 dB` / phase-margin readouts.
- **Results Panel:** Bottom dock (`U1.7`/`U5.5`) with tabbed Plots, Measurements table,
  Diagnostics/ERC list (click to focus item on sheet), and CSV export.

### SD5 `ngspice` process isolation via helper worker. DECIDED (`SS1` certified on Orion 2026-12-01; owner sign-off 2026-12-02)

- `libngspice` keeps process-global static C state: only one simulation can run per process,
  C-level `abort()`/`SIGSEGV` kills the host process, and `bg_halt` cannot guarantee instant
  cancellation inside a stuck matrix factorisation (and upstream `ngspice-47` `_thread_stop()`
  sleeps `100 ms` per poll on Windows, exceeding `SB4` in-process).
- **Decided architecture:** `omnia-sim-ngspice` spawns a small bundled helper executable
  (`omnia-ngspice-worker`) that dynamically loads `libngspice` (`libngspice-0.dll` /
  `libngspice.so`) via `libloading` and streams binary `f64` sample frames over stdio pipes.
  `Pause`/`Resume` use cooperative `bg_halt`/`bg_run`; `Stop`/cancel terminates and reaps the
  worker directly within `SK11`/`SB4`, guaranteeing zero host crashes, zero leaked state,
  zero orphan processes (`SINV5`), and multi-tab concurrency.
- Spike `SS1` (`docs/measurements/S0.3.md`, Orion Run 2) certified `worker-cold-wien-first` at
  `3.465 ms` median run p99 (`SB3 < 150 ms`), streaming at `511,532 pts/s` (`1,023,064 ch-S/s` vs
  `>= 100 kS/s`), and cancellation at `11.677 ms` cooperative / `0.445 ms` hard-kill (`SB4 < 100 ms`,
  `0` orphans).

### SD6 `RIS-C` integration boundary (`omnia-sim-risc`). DECIDED (HS1, 2026-11-23)

- Pin `risc-c` by exact Git commit SHA in workspace `Cargo.toml` (starting at `24710eaf`,
  `1ef3f8dc` since 2026-12-03 for `SD13`; upgraded explicitly like GPUI; `Cargo.lock`
  committed) and never copy internal solver code into Omnia (`RIS-C` `AGENT_INTEGRATION.md`
  rule 8). `deny.toml` `allow-git` admits the repository (`SQ4`); `RIS-C` is public since
  2026-11-23, so no CI token is needed.
- `omnia-sim-risc` compiles `CircuitIr` via `risc_c::netlist::parse_str` (with `SK2` options
  applied) or `CircuitBuilder` into a shareable `CompiledCircuit`, creates a fresh `Simulator`
  per run on a background worker thread, streams transient samples via `transient_with` directly
  into `SampleRingProducer`, supports Pause via a worker condition variable and Stop via
  `ControlFlow::Break(())` (`Error::Cancelled`), and maps `risc_c::RunError` through `SourceMap`
  into typed `SimError`.
- Never silently substitute `0.0` for missing signals (`sample.get(&circuit, name)` error
  propagates explicitly per `RIS-C` contract 4). Because `CircuitIr` and `SourceMap` do not
  retain schematic net-label strings after lowering, callers requesting pre-lowered label probes
  pass an empty `probes` slice (`Vec::new()`) to `SimEngine::start` or use `NetIdVoltage` /
  `BranchCurrent` with `SourceMap`; `omnia-sim-risc` refuses unverified non-ground `NetVoltage` /
  `DiffVoltage` labels or `NetIdVoltage` / `BranchCurrent` without `SourceMap` when reusing an
  existing IR probe name (`SimError::InvalidRequest`). Retaining a net-name lookup or original
  `ProbeSpec`s on `CircuitIr` / `SourceMap` is logged for `omnia-sim` (§13).

### SD7 Deterministic circuit lowering and source mapping. DECIDED (HS1, 2026-11-23; amended per XD4)

- **Ownership (`XD4`).** `omnia-sim` owns lowering: `CircuitIr`, node ordering, device
  expansion, source maps, diagnostics mapping and SPICE text. `omnia-doc` owns connectivity.
  Lowering consumes state-matched pin-to-net bindings and declared ground evidence that
  `omnia-circuit` exposes through the read-only `Circuit::bindings` (context task `C1.9`, which
  precedes S1.2; context `CD18`, `CINV14`). Before reading any net, lowering compares
  `(bindings.lineage(), bindings.revision())` to `(doc.lineage(), doc.revision())` and refuses
  a mismatch as stale. Two forks can have equal revisions after different edits, so S1.2 tests
  that case as well as a stale revision in the same lineage. `CircuitIr` carries the verified
  pair for stale-result checks (`SD11`). Bindings carry each net's `CircuitKey` and current
  `NetId` side by side. Lowering assigns its own `NodeId`s, and S1.2 checks at compile time
  that `NodeId` has no conversion to or from `CircuitKey` or MCP `NetKey` (`CK1`, `XD4`).
  The embedded definition supplies the device terminal order (parts `PD5`).
- `CircuitIr::lower(doc, bindings, analysis, probes)` produces bit-for-bit identical node ids,
  device order, and SPICE netlist text regardless of arena insertion order or hash-map seeding
  (`SINV2`, matching `AGENTS.md` determinism rules: geometry and label/designator before id):
  - Ground nets collapse to `NodeId(0)` (`SK10`); supply-rail nets of the same rail name join
    one node (`SD10`).
  - Non-ground nodes sort deterministically by `(explicit_label_name, min_pin_key)`, where the
    label name is the lowest label text by byte order among the node's nets and
    `pin_key = (part.designator, pin_number, world_y, world_x, part_id)`.
  - Devices sort by `(spice_prefix, part.designator, world_y, world_x, part_id, sub_index)`,
    where `sub_index` orders the devices one part expands into.
- **Source maps are many-to-many (`XD4`).** `SourceMap` records `NodeId -> {NetId…}` (one solver
  node may carry several nets: every ground net, every net of one rail name) with the inverse
  `NetId -> NodeId`, and `PartId -> {DeviceIdx…}` (one part may expand into several devices: a
  potentiometer into two resistors, a rail into a shared source) with the inverse
  `DeviceIdx -> PartId`, so every ERC error, convergence failure, and waveform channel highlights
  the exact schematic nets or part.

### SD8 Electrical Rules Check (ERC) ruleset. DECIDED (HS1, 2026-11-23; amended per XD2, XD6, XD9; `ERC009` widened with owner sign-off, 2026-11-30)

- Severity levels: **`Error`** (blocks simulation start), **`Warning`** (allows run, shown in
  status bar & Diagnostics), **`Info`**. This Error/Warning policy is the Run gate; context
  finding severities (context plan section 9.4) are advisory and never gate a run (`XD6`).
- `run_erc(doc, bindings) -> Result<Vec<ErcDiagnostic>, StaleBindings>` checks the document,
  first refusing bindings whose `(lineage, revision)` differs from the document's (`CD18`).
  `validate_probes(doc, bindings, probes) -> Result<Vec<ErcDiagnostic>, StaleBindings>` checks a
  run request's `ProbeSpec`s (headless `ERC005`). Run preflight combines both before starting
  the solver.
- `ERC001`–`ERC008` are registered diagnostic codes (`XD9`); `ERC009` and `ERC010` are added
  at `HS1` as simulation-only codes (coordinator decision on the review of #104). A retired code
  is never reused.
- **Crosswalk (`XD6`).** Where a check has a context counterpart, both evaluate one shared
  predicate over the same pin and net facts; each surface keeps its own severity.

| Code | Severity | Predicate | Context counterpart |
| --- | --- | --- | --- |
| `ERC001` | Error | The sheet has at least one part whose symbol class is not `Ground`, and no net carries declared ground evidence (`SK10`, `SQ3`, context `CK4`, read from `C1.9`; the same condition as context `ground.missing`, so an empty sheet raises nothing). A net whose label folds to a ground-like name (`gnd`, `agnd`, `dgnd`, `pgnd`, `vss`, per context `ground.name_only`) without declared evidence adds a hint to label it `0` or place a ground symbol. | `ground.missing`, `ground.name_only` |
| `ERC002` | Error | Duplicate designator under the context plan's section 9.4 rules: ASCII case folding only (`A`–`Z` to `a`–`z`, no trimming or Unicode normalisation), and a blank designator (empty, or only ASCII spaces and tabs) never joins a duplicate group. Context's `designator.blank` (a blank designator on a part that is not `Ground` or `PowerRail` class) has no ERC code. | `designator.duplicate` |
| `ERC003` | Error | The shared parse-failure case: a typed parameter the binding needs fails the parts `PD6`/`PD10` predicate (unparseable under `PK4`, non-finite or outside its declared bounds), or a legacy unmodelled part's free text fails `PK4` (the `value.unparsed` predicate). Both `Doc::apply` and the v3 loader refuse invalid typed parameters. Test that predicate at the validation boundary and use an internal fixture for any defensive ERC branch on invalid typed data. | typed parameter validation; `value.unparsed` for legacy unmodelled parts |
| `ERC004` | Error | Zero-resistance loop of ideal voltage sources or supply rails, or such a source shorted across itself or to ground. An `XMM` in current mode is a zero-volt ammeter edge in the same loop graph (SD10): an ammeter in a loop with ideal sources, rails or other ammeters raises `ERC004`, and one whose `+` and `-` are on the same node raises it with its own message ("Ammeter … terminals + and - are shorted to the same node"). [S5.1, `STC-erc-04`] | `source_loop`, where the predicates coincide (ammeter edges have no context counterpart) |
| `ERC005` | Error | Document ERC reports each instrument port on a net without a circuit terminal or ground reference by instrument `PartId` and port. Such ports use `ERC005` alone. Run-request validation also checks its `ProbeSpec`s (`NetVoltage`, `DiffVoltage`, `NetIdVoltage`, `DiffNetIdVoltage`, `BranchCurrent`, `PinCurrent`). A headless probe referencing a missing net/part/pin or an unwired/non-probeable pin is reported by probe name and requested target, with no `PartId`. Both cases block Run. The headless-probe check needs no instrument symbol and lands in S1.3 (`STC-erc-03`); the instrument-port check lands in S3.2 (`STC-erc-02`). It is also the resistance-mode guard (SD10): while any `XMM` is in resistance mode, an energized independent source (a nonzero `dc`, or for `sin` a nonzero `dc`, `offset` or `ampl`, for `pulse` a nonzero `dc`, `v1` or `v2`), supply rail or implicit op-amp supply raises `ERC005` naming the multimeter and the energized sources, and blocks Run. [S5.1, `STC-erc-04`, S5.2] | none (simulation only) |
| `ERC006` | Warning | Floating pin or single-pin net; pins whose role is `no_connect` (parts `PD5`) are exempt. | `pin.unconnected`, `net.single_pin` |
| `ERC007` | retired | Was "bare `M` on a resistor". Retired by `XD2`: `M` is mega in every user-facing value, so the ambiguity no longer exists. | none |
| `ERC008` | Error, or Warning when the implicit supply is used | Model-required supply check using `SupplyDecl` (`SD3`). Read roles from the embedded definition and net membership from `C1.9`. Emit Error for one connected supply pin, or neither connected without an `implicit` pair. Emit Warning when neither is connected and the `implicit` pair is used. Both connected passes. | none (context `power.undriven` stays off per `CQ2`) |
| `ERC009` | Error | No simulation model: a `Component`-class part with a connected pin whose definition's binding is `None` (every migrated v2 part, every `PlaceDef::Unmodelled` placement), or a `PowerRail`-class part whose binding is `None`, connected or not, naming the part with the hint to replace it with a library part. The same code covers a definition lowering cannot read: a symbol outside the library, a part without its embedded definition, or a primitive binding whose terminal count differs from its arity (`PK6`). ERC raises it wherever `CircuitIr::lower` would refuse the part, so a sheet that passes the Run gate lowers. | none (simulation only) |
| `ERC010` | Error | Conflicting rail voltage: two or more `rail` parts with the same rail name (`SD10`) resolve to different `dc` values. Reported before lowering, naming every part in the group. | none (simulation only) |

- Diagnostics sort by severity, code and geometry (the part's or pin's position), then by
  pin, probe name, requested net and message, then by item id (`SINV2`). The content
  tie-breaks keep the order independent of input order for diagnostics that share a position,
  such as several headless probe `ERC005`s.
- The same crosswalk is recorded in context plan section 9.4; where the two texts differ, the
  context plan defines case folding and blank designators and this plan defines ERC severities
  and predicates.

### SD9 Value & parameter storage: the parts plan's typed parameters. DECIDED (HS1, 2026-11-23; rewritten per XD1)

- **Withdrawn (`XD1`).** This plan's `StoredPart::props`, `Doc::part_props`,
  `Command::SetPartProp` and its own RON version bump are withdrawn. No simulation task changes
  the document schema, `Part`, `StoredPart`, `Command` or the RON version.
- **Owner.** Parts `PK9`, `PD6`, `PD8` and tasks `P2.1`–`P2.3` own `Part::def` (stored as
  `StoredPart::def`), typed override-only `params`, `Command::SetParam`,
  `Command::UpdatePartDef`, `Change::modified` and the single RON v3. `P2.3` owns the strict
  v2 → v3 migration (legacy parts become unmodelled definitions), the v3 writer, and the
  unsupported-version fixture bumps in `omnia-doc`, `omnia-agent` and `mcp-plan.md`; the
  `ui-plan.md` `UTC-open-bad` bump and the File > Open `check_doc` wiring go to whichever of
  `P2.3` and UI `U2.3` merges second (parts `PD8`).
- **Simulation keys are typed parameters.** Resistance, capacitance, inductance, potentiometer
  wiper, `ic`, source `waveform` and its fields, `ac_mag`, `ac_phase` and the `model` selector
  are parameters declared in part definitions under the parts plan's shared names (`PK12`).
  The simulator reads them with `Doc::resolved_param` (override, else the definition default)
  and never parses `Part::value`.
- The v2 goldens stay byte-identical; S2.2 builds a separately modelled Wien fixture (`XD1`).

### SD10 Supply rails and on-sheet probes/instruments. DECIDED (HS1, 2026-11-23; amended per XD4, XD5)

- **Symbol class vs pin role (`XD5`).** S1.1's symbol class (`Component`, `Ground`, `PowerRail`,
  `Instrument`, `Probe`) is a per-symbol type in `omnia-symbols`; parts `PD5`'s per-pin
  electrical roles are a separate type. A placed part's embedded definition is authoritative
  for pin roles and SPICE terminal order. Lowering dispatches `Instrument` and `Probe` parts
  by class, and every other part by its binding (`SD3`): `Ground` parts by the `ground`
  primitive, `PowerRail` parts by the `rail` primitive, `Component` parts by theirs.
- Supply rail symbols (`+12V`, `-12V`, `+5V`, `+3.3V`, custom voltage label) are ordinary `Part`
  entries with the `PowerRail` symbol class and a `rail` primitive binding whose `dc` parameter
  is the rail voltage (parts `PK6`, `PK12`). S1.1 adds the rail symbols and their part
  definitions through the parts library (parts `PD11`, `XD3`, `XD5`). A rail definition declares
  no `primary_param`, so `Part::value` is free display text: it is the **rail name** (for
  example `+12V`), compared under context section 9.4's ASCII case folding. It names a node and
  never selects a model. ERC and `CircuitIr` connect every rail of the same rail name into one
  solver node driven by one ideal DC voltage source of value `dc` referenced to ground `0` (so a
  Wien fixture needs only rail tags at its op-amp supply pins, matching
  `design/build-omnia.mjs:188`). Rails of one name whose `dc` values differ are `ERC010` and are
  not lowered. The source map lists every rail net on that node (`SD7`).
- On-sheet instruments (`XSC1`, `XMM1`, `XBP1`) are `Part` entries with the `Instrument` symbol
  class whose pins wire onto the sheet like any other component (`XSC1` channels A/B wired in
  `design/build-omnia.mjs:229-234`); `CircuitIr` treats instrument voltage inputs as high-Z
  probes (`10 MΩ` default or ideal open, configurable per `SQ5` through typed parameters of the
  instrument's definition). S3.2 voltage inputs declare `input_resistance` (default `10M` ohms)
  and `ideal_open` (default `false`). `S5.1` completes `XMM1`'s per-run [`MultimeterFunction`]
  lowering via [`LowerOptions`] (leaving `CircuitIr::lower`, `run_erc`, and `validate_probes`
  defaulting to `Voltage` and never mutating `Doc`, `SINV3`):
  - **`Voltage` (default):** retains the `SQ5` `input_resistance` / `ideal_open` model.
  - **`Current`:** lowers `XMM1` to a zero-volt DC current-sense voltage source (`V = 0` from `+`
    to `-`, positive branch current flowing from `+` into `-`), observable through
    `ProbeTarget::BranchCurrent` on both `ngspice` and `RIS-C`, and checked by `ERC004` against
    same-node shorts and ideal voltage-source loops.
  - **`Resistance`:** lowers `XMM1` to a 2-terminal DC ohmmeter on de-energized circuits: a
    `100 µA` (`OHMMETER_TEST_CURRENT_A = 1e-4`) DC test current source exiting `+` and returning
    into `-`, a `1 GΩ` (`OHMMETER_BLEED_OHM = 1e9`) parallel bleed resistor across `+`/`-`, and
    a `100 GΩ` (`OHMMETER_REF_BLEED_OHM = 1e11`) DC reference resistor from `-` to node `0` when
    `-` is not ground (`pos == neg` lowers no test source and reads `0.000 Ω`). Backing out the
    parallel bleed (`i_dut = I_test - |ΔV| / R_bleed`, `R = |ΔV| / i_dut`) yields exact resistance
    and reports `OL` (`f64::INFINITY`) when `i_dut <= 0.01 * I_test`. `ERC005` blocks Run when
    any independent source, supply rail, or implicit op-amp supply in the circuit is energized.
- Ground is read from `omnia-circuit`'s declared ground evidence (`SK10`, `XD4`).
- **Interactive schematic probes (`S5.2`, Omnia 5 Item 9):**
  - **Live-`NetId` differential voltage (`ProbeTarget::DiffNetIdVoltage { pos, neg }`):** probes `V(pos) - V(neg)` using live `Option<NetId>` handles (`None` denotes reference ground `"0"`), validated against `Bindings` (`ERC005` on missing `NetId`) and lowered to `ResolvedProbeTarget::DiffVoltage`.
  - **General component-pin / branch current (`ProbeTarget::PinCurrent { part, pin, reversed }`):**
    - *Positive reference direction:* conventional current **entering `part` at stored pin index `pin`** (from the connected schematic net into `part`'s pin terminal). Setting `reversed = true` negates the measured current (representing current *leaving* `part` at `pin`) without altering the circuit topology.
    - *Sensing model:* `CircuitIr::lower_with_options` splices a deterministic zero-volt DC current-sense voltage source (`V__probe_<designator>_p<pin>`, `DeviceOrigin::ProbeCurrentSense`) in series with `(part, pin)` between the schematic net's solver node (`pos`) and a dedicated internal pin solver node (`neg`) wired to that terminal of `part` (never mutating `Doc`, `SINV3`). Multiple probes targeting the same `(part, pin)` (including opposite `reversed` flags) share a single `V__probe_*` sense source and internal pin node so no parallel/duplicate voltage-source loops are introduced. Internal pin nodes and sense sources sort deterministically by component geometry/designator/pin (`SINV2`), respect `SK12` (`MAX_NODES`, `MAX_DEVICES`, `MAX_PROBES`), keep `SourceMap` complete (`SINV12`: `nets_of_node(pin_node)` maps to the pin's live `NetId`, while `node_of_net` retains the primary schematic node), and work identically on both `ngspice` and `RIS-C`. Subdividing a single wired component pin with a series `V = 0` bridge cannot introduce a new `ERC004` voltage-source loop in a valid circuit. `ERC005` blocks missing parts, out-of-range pins, non-component/unmodelled/non-terminal pins, and unwired pins.
  - **Probe readout metrics (`omnia_sim::measure::ProbeMetrics`):** `measure::ac_rms` computes AC-coupled RMS with DC mean subtracted (`sqrt(mean((y - vavg)^2))`), and `measure::measure_probe_trace` / `measure::measure_probe_samples` summarize `reading` (DC value for `OP`/`DC`, latest sample for `TRAN`), `peak_to_peak`, `ac_rms`, `dc_component`, and `freq_hz` (when periodic). Reversing a probe negates `reading` and `dc_component` while keeping `peak_to_peak`, `ac_rms`, and `freq_hz` non-negative and unchanged; `AC`, empty, or non-finite traces yield `None` for unavailable fields.

### SD11 Live streaming & UI threading. DECIDED (extends canvas-plan.md D8; live-edit policy per SQ7, default kept at HS1 2026-11-23; stale rule per XD7)

- Simulation never runs on the GPUI UI thread (`SINV1`, `D8`).
- Live `TRAN` streams `(t, v_0, v_1, ...)` into lock-free SPSC `SampleRing`s (one per probe
  channel, SK6). Ring indices match probe indices. A run without live streaming passes an
  empty ring list.
- The floating `XSC1` oscilloscope view drains available samples into its pre-allocated display
  buffer on its `SK8` cadence (`60 Hz`, locked by `SS2`) and notifies **only** itself — `SheetView` stays
  `.cached()` with 0 repaints (`SB5`, `UB3`, `INV11`).
- **Live-edit policy (`DEFAULT`, `SQ7`):** Editing the schematic while a simulation is `Running`
  stops the live run cleanly and marks results stale with a banner; never mutates a live
  `CircuitIr` mid-solve.
- **What counts as a stale result (`XD7`, context `CD18`).** A result carries the lowered
  circuit's `(lineage, revision)` pair so it can be checked against its originating snapshot.
  When the controller takes a `Doc::fork()` for a run, it also captures the live document's
  pair. The fork has its own lineage, so the controller compares the current live pair with
  the captured live pair. Replacing the live document or advancing its revision makes the
  results stale. This includes `Command::SetParam`, every instance a `Command::UpdatePartDef`
  moves (listed in `Change::modified`, parts `PD8`), and undo and redo of those commands even
  when topology and display text are unchanged.

### SD12 Bundled `ngspice` licensing and build hygiene. DECIDED (HS1 2026-11-23; amended by owner 2026-12-02 after `SS1`; final bundles verified at `HS2`)

- `ngspice` core is **BSD-3-Clause**; upstream `ngspice-47` also unconditionally compiles
  `src/frontend/numparam` (`libnumparam.la`, **LGPLv2 or newer**) statically into `libngspice`
  with no `./configure` disable switch (`docs/measurements/S0.3.md`).
- **Owner policy (approved in session 2026-12-02, recorded in PR #216):**
  - Zero GPL code anywhere in Omnia or bundled `libngspice`.
  - Zero LGPL code in any Rust crate or Omnia executable (`deny.toml` stays unchanged).
  - Bundled `libngspice` is shipped strictly as a user-replaceable shared library loaded at
    runtime via `libloading` inside the isolated `omnia-ngspice-worker` subprocess (satisfying
    LGPLv2.1 §6 dynamic-linking requirements).
  - All optional GPL/LGPL/MPL modules and auto-detected audio libs (`readline`, `editline`,
    `fftw3`, `OpenMP`, `KLU`, `OSDI`, `CIDER`, `tclspice`, `xspice/icm/table.cm`, `libsndfile`,
    `libsamplerate`) are disabled or excluded; `ldd`/`readelf`/`objdump` must show zero
    third-party GPL/LGPL dynamic dependencies (standard OS C and compiler runtimes such as
    `glibc`, UCRT, `libgcc`, `libstdc++`, and `libwinpthread` excepted).
  - Exact configure flags (including Linux `ac_cv_*` cache overrides for `libsndfile` and
    `libsamplerate`) are verified in `SS1` (`docs/measurements/S0.3.md`) and final release
    bundles are signed off at `HS2` (`S4.2`).
- `THIRD_PARTY.md` records the exact `ngspice` version, checksum-pinned source tarball URL,
  reproducible build flags, and BSD-3-Clause + LGPLv2+ (`src/frontend/numparam`) licence
  notices, plus the pinned `RIS-C` attribution.
- **Release platforms (owner, 2026-12-08):** macOS must be included as a supported platform,
  beside Windows and Linux. The macOS bundle uses this recipe and the macOS branch of the
  `build-ngspice.sh` linked-library audit (system libraries only); remaining platform questions
  are `RQ1` in `docs/release-plan.md`.
- **One patch to `ngspice` (owner, 2026-12-27):** the bundled library is `ngspice 47` plus
  `scripts/ngspice-patches/0001-optran-minimum-time-step.patch`; it is no longer the unmodified
  release. For an operating point, upstream leaves the pseudo-transient's minimum time step at
  `0`, so a circuit with no solution can run forever (seen on x86-64 Linux and macOS). The patch
  sets it to `1e-11` of the maximum step (`1e-18 s`), as upstream does for `.tran`. Bundles ship
  the original tarball, the patch and the recipe. Any further patch needs the owner's approval.

### SD13 Structured errors and convergence diagnostics. DECIDED (HS1, 2026-11-23; amended per XD4)

- Raw SPICE stderr is never dumped raw as the only user message. `omnia-sim` parses failures from
  both `ngspice` and `risc_c::RunError` into typed `SimError` variants (`ErcFailed`,
  `SingularMatrix { nodes }`, `NoConvergence { phase, step_t, nodes }`, `TimestepTooSmall { t }`
  (S6.1 adds `nodes`, `SD15`),
  `WorkerCrashed`, `Cancelled`, `ResultCapReached`, `EngineUnavailable`, `MissingSignal`,
  `InvalidRequest`), mapped through
  `SourceMap` to net names and `PartId`s with actionable fix hints (e.g., "Check for floating
  node on net `N3` or add a DC path to ground").
- Because the source map is many-to-many (`SD7`, `XD4`), a diagnostic on a solver node names
  every net mapped to it, and a diagnostic on a device names the part it was expanded from.
  Solver `NodeId`s are never shown to the user or used as a net identity outside `omnia-sim`.

For an unnamed singular-factorization error, the RIS-C adapter also checks for structural
loops of independent ideal voltage sources (`SD13`, corrected 2026-12-03). It attributes
only non-ground endpoints of edges with an alternate source-only path, then maps them
through `SourceMap`. Parallel sources and shorted sources count; attached tree branches do
not.

For non-convergence (`SD13`, `S2.1`, 2026-12-03), `RIS-C` reports in
`Error::Convergence::signal` the node voltage its last Newton iteration still wanted to move
furthest. The adapter parses it exactly: a circuit node names every net and part on it; a
node internal to a device names that device's parts and the nets of that terminal; a node
inside a subcircuit instance names the instance's parts and no net; anything else names
nothing. The signal shows where the solver could not settle, which is not a proven cause.
Damping is shared by every unknown, so a healthy node with a very long way still to travel
can be reported instead (in `RIS-C` probes with one healthy source beside a stuck node,
none up to 1 kV and some from 10 kV). The largest scaled residual is not used: it
saturates for any unbalanced equation and named unrelated sources in probes. A failure that
`RIS-C` reports as an exhausted time step maps to `TimestepTooSmall` and names no net.

### SD14 Agent / MCP integration. DECIDED (HS1, 2026-11-23; amended per XD8)

- Adds 4 tools to `omnia-agent` (after `A3.4`), classified per `mcp-plan.md` `AD7`:
  - `sim.erc` (**tier 0 read**): runs the document checks for Run preflight on an open document
    and returns typed `ErcDiagnostic`s (`SD8`). The context plan's `omnia_context` serves circuit
    views (nets, pins, findings) (`XD8`).
  - `sim.run` (**tier 0 read + bounded worker process execution**): launches `OP`/`TRAN`/`AC`/`DC`
    on `ngspice` or `RIS-C` via an `A3` cancellable job with progress notifications. Preflight
    runs document ERC and validates the request's probes before starting a solver. The job mutates no
    document and runs under `SK11`/`SK12` resource limits (spawns `omnia-ngspice-worker` when
    `engine = "ngspice"`, declared explicitly in the `AD7` policy table in `S4.1`).
  - `sim.results` (**tier 0 read**): paged/decimated waveform slice or operating-point table for
    a completed `sim_run_id`.
  - `sim.measure` (**tier 0 read**): computes `vpp`, `vrms`, `vavg`, `vmin`, `vmax`, `freq`,
    `duty`, `rise_time`, `fall_time`, `bandwidth_3db`, `phase_margin` on any probed net/branch.
- **Numeric encoding (`AD8`/`AD12` amendment in `S4.1`):** Schematic geometry remains integer
  nanometres (`AD8`/`AK8`). `S4.1` amends `AD8`/`AD12` exclusively for `sim.*` payloads to permit
  finite IEEE-754 JSON numbers (rejecting `NaN`/`Inf` with a typed error, normalising `-0.0` to
  `0.0`, and emitting canonical shortest decimal representation so `AINV5` byte-identical JSON
  still holds). The amendment stays scoped to `sim.*` (`XD8`): document parameters keep the
  parts plan's text-plus-value encoding and every other payload keeps `AD8`/`AD12` unchanged.
- `sim.*` payloads identify nets with the agent plan's `NetKey` (or net names) and parts with
  `PartId`/designator; solver `NodeId`s do not appear (`XD4`). Parameter edits go through the
  parts plan's `set_param`/`update_part_def` on the existing preview/apply path, not through a
  `sim.*` tool (`XD8`).

### SD15 Failure diagnosis. PROPOSED (2026-12-26, for `HS5`)

A failed solve reports likely causes, not only a failure type. This builds on `SD13` and runs
on every engine failure, whether or not recovery (`SD16`) is requested.

- `omnia-sim` owns `diagnose_failure`, a deterministic function of `CircuitIr`, `SourceMap`,
  the analysis and the `SimError`. It runs no solver and reads no engine text (`SINV1`, `SINV2`).
- Each cause has a stable code, the nets and parts involved, the evidence found, and a hint.
  Initial codes: `no_dc_path`, `source_loop`, `ideal_edge` (a source edge or switch transition
  much faster than the maximum step), `extreme_ratio` (component values on one net that differ
  by many orders of magnitude) and `unsettled_node` (the net the solver named, with no
  structural cause found). S6.3 records the numeric limits here.
- Causes are ordered by structural certainty, then lowest `NetId`, then lowest `PartId`.
- The text says "likely". A net named by a solver shows where it could not settle, which is not
  a proven cause (`SD13`).
- `SimError::TimestepTooSmall` gains `nodes`. `ngspice` can name a node or a device instance in
  its message (`src/spicelib/analysis/ckttroub.c`) and Omnia currently discards both. A device
  gives its part only. No net is reported, because the solver did not name one.
- A transient run whose initial operating point fails is reported as `NoConvergence` with phase
  `OperatingPoint`, not as `TimestepTooSmall`. `ngspice`'s last operating-point fallback is itself
  a transient (`optran`), so it can print "timestep too small" before the requested transient
  has started.
- `RIS-C` keeps the underlying failure only as text in
  `Error::TimeStep::reason`, so it needs an upstream field before Omnia can name a net; until
  then `nodes` is empty.
- Diagnosis may suggest running the other engine. It never switches engine by itself.

### SD16 Bounded recovery. HYPOTHESIS (`SS3`, then `HS5`)

Recovery retries a failed run with a fixed, short list of changed solver conditions. It is
built only if `SS3` shows that it rescues enough circuits.

**What the engines already do.** Read in source at the pinned versions:

- `ngspice 47` tries a direct solve, dynamic gmin stepping, true gmin stepping and source
  stepping (`src/spicelib/analysis/cktop.c`), then a pseudo-transient (`optran`) that
  `src/frontend/init.c` enables by default. The bundled build gives that pseudo-transient a
  minimum time step (`SD12`). It raises any iteration limit below `100` to `100`
  (`src/maths/ni/niiter.c`).
- `RIS-C` `1ef3f8dc` tries a direct solve, gmin stepping and source stepping, and always
  finishes on the original equations. Its netlist parser accepts `reltol`, `vntol`, `abstol`,
  `itl1`, `method`, `maxord` and `.nodeset`, and refuses `gmin` and `rshunt`.

Recovery therefore does not add its own gmin or source stepping.

**Attempts.** `SK14` holds the values and `SK13` the limits. Order is fixed:

1. *Exact class*: more iterations, or a smaller maximum time step for a transient failure. These
   change how the solver searches, not its accuracy targets.
2. *Approximate class*: Gear integration, a looser `RELTOL`, then shunts on the nets that
   diagnosis marked as suspect. Shunts are added while lowering a copy of the circuit, as
   `SD10` already does for the ohmmeter, so both engines see the same devices.

**Re-check.** When an approximate attempt solves an operating point, its node voltages become
`.nodeset` starting guesses and the whole requested analysis runs again with the original
settings and no shunts. If that succeeds, the result is exact. A circuit with several valid
states may settle in any of them. A transient that fails part-way cannot be re-checked this
way, nor can a `uic` transient, so a rescue there stays approximate.

**Rules.**

- A `SingularMatrix` failure with a structural cause (`no_dc_path`, `source_loop`) gets no
  retry. The circuit needs a change, so the diagnosis is the answer.
- Recovery never edits the document (`SINV3`) and never saves its settings to the file
  (`SINV10`) or to Preferences. It applies to one run.
- One driver in `omnia-sim` serves the app and the agent. It runs off the UI thread (`D8`) and
  uses no live sample rings; the rescued result is shown when it completes.
- The re-check needs every node voltage. These are internal reads, not `ProbeSpec`s, so they do
  not count toward `SK12`'s 64 live probes and never appear as traces.

### SD17 Recovery consent and provenance. PROPOSED (2026-12-26, for `HS5`)

- In the app, recovery starts only when the user clicks **Find a fix** on a failed run in
  Results > Diagnostics (`SQ11`). The panel shows the current attempt and a Stop button, then
  lists what was tried and what worked.
- Every `SimResult` carries its provenance: `Requested`, `RecoveredExact` or `Approximate`, plus
  the attempts made. An approximate result shows an "Approximate" badge in the Results panel and
  on each instrument reading it, and CSV column names end in ` (approximate)` (`SINV13`).
- `sim.run` gains an optional `recover` field: `off` (default, `SQ13`), `exact` or
  `approximate`. A failed run always returns the `SD15` diagnosis. `exact` returns only results
  that are exact, including those that pass the re-check. `sim.results` and `sim.measure` repeat
  the provenance.
- `sim.run` stays tier 0 because it mutates no document. It still accepts no raw solver
  tolerances, so an agent cannot loosen them step by step. An agent repairs a circuit through
  the existing preview and apply operations (`SD14`, `XD8`).

### XD cross-plan decisions (coordinator, owner-delegated, 2026-11-23)

The owner delegated pending sign-offs to the coordinating agent on 2026-11-23. After an
independent review of the parts plan (#85) against this plan and the context plan (#100), the
coordinator decided `XD1`–`XD9`. They bind this plan; the full text is copied in
`parts-plan.md` section 6. What each one changes here:

- **XD1 One document schema.** `SD9` rewritten (props, `part_props`, `SetPartProp` and the sim
  RON bump withdrawn; typed parameters per parts `PK12`); `SINV10`; S1.1 does no schema work;
  S2.2 builds a separately modelled Wien fixture; section 13.
- **XD2 One numeric grammar.** `SK1` (parts `PK4`, `M` = mega), `SQ2`, `SINV6`, `STC-erc-01`,
  S1.2; `ERC007` retired.
- **XD3 One model source.** `SD3` model resolution from the embedded definition; generic
  op-amp default binding (`SQ8`) at placement through the shared placement helper; S1.1
  contributes extra `SD3` definitions (rails included) to the shared `library/` tree; no second
  deck tree; no model from `Part::value`.
- **XD4 Bindings, ground and lowering.** `SD7`, `SK10`, `SD13`, section 5; lowering consumes
  `Circuit::bindings` for the same lineage and revision (`CD18`); S1.2 waits for context task
  `C1.9`; ground evidence matches context `CK4`; three distinct identity types.
- **XD5 Symbol class vs pin role.** `SD10`; `pins.toml` editing order `P1.4` → S1.1 → S3.2.
- **XD6 ERC crosswalk.** `SD8` table, matching context section 9.4; Run gate vs advisory
  context severities; case folding and blank designators cited from context section 9.4.
- **XD7 File ownership order.** `SD11` stale-result rule. S1.1 no longer owns any `omnia-doc`
  file, so its slot in the `omnia-doc` order is empty (section 13).
- **XD8 Crates and agent surface.** Section 5 dependency direction; `SD14` (`sim.erc` supplies
  document checks for Run preflight, `omnia_context` serves circuit views, finite-number
  amendment scoped to `sim.*`).
- **XD9 Ids and budgets.** `ERC001`–`ERC008` registered (`SD8`; `ERC009`, `ERC010` added as
  simulation-only codes); thresholds unchanged; `SB3`
  includes snapshot and bindings acquisition; `SB1`/`SB2` evidence separates cold, incremental
  and cached runs.

## 7. Invariants

Each has a unit or property test; the roadmap task that adds it is in brackets.

| ID | Rule |
| --- | --- |
| `SINV1` | `omnia-sim`, `omnia-sim-ngspice`, and `omnia-sim-risc` have zero dependency on GPUI or `omnia-app` (extending `INV12`). [S1.2, S1.5, S1.6] |
| `SINV2` | **Determinism:** rebuilding the same circuit with parts/wires/labels (and their embedded definitions) inserted in any order yields identical `ErcDiagnostic`s, identical `CircuitIr` node/device numbering, and identical SPICE netlist text. [S1.2, S1.3] |
| `SINV3` | **Document immutability:** running ERC or any simulation never mutates `Doc` or changes `Doc::revision()`. [S1.3, S1.4] |
| `SINV4` | **Bounded streaming memory:** `SampleRing` never allocates after construction and never blocks the solver thread if the UI stops draining. [S1.4] |
| `SINV5` | **Clean cancellation:** cancelling a running simulation on either `ngspice` or `RIS-C` terminates worker execution within `SK11` and leaves zero orphan child processes or leaked threads. [S1.5, S1.6] |
| `SINV6` | **SPICE number safety (amended per `XD2`):** the netlist emitter writes every finite parameter value in plain decimal or exponent form with no scale suffix, and parsing the emitted text back gives the same `f64` bit for bit; a value written by the user as `10M` reaches the netlist as `1e7` (never as an engine-dependent `M`). The `PK4` grammar itself, including refusal of non-finite values, is tested by parts `P1.1`. [S1.2] |
| `SINV7` | **No silent signal fallback:** unknown or unallocated probe signal names always return a typed error on both `RIS-C` and `ngspice` (never silently returning `0.0`; `RIS-C` contract 4). [S1.5, S1.6] |
| `SINV8` | **Differential parity:** every `STC-*` reference circuit produces matching results on `RIS-C` and `ngspice` within `SB7` (`SK4`/`SK5`). [S2.1, S2.2] |
| `SINV9` | **Sheet isolation:** live oscilloscope updates at `SK8` cadence trigger 0 `SheetView` paints (`INV11`, `UB3`) and 0 Omnia heap allocations per warm paint frame (`B10`). [S3.3, S3.6] |
| `SINV10` | **No second document schema (rewritten per `XD1`):** no simulation crate or task changes `Part`, `StoredPart`, `Command`, the RON version or any existing `tests/golden/*.ron` file; simulation reads definitions and parameters only through `omnia-doc`'s public queries. v2 load compatibility itself is parts `PTC-v2-compat` (`P2.3`). Tested by S2.2 loading the unchanged `tests/golden/wien-oscillator.ron` beside the modelled fixture and checking the golden's bytes on disk. [S1.1, S2.2] |
| `SINV11` | **Licence purity (amended by owner 2026-12-02 per `SD12`):** all Rust simulation crates (including `risc-c` transitive deps) and Omnia executables bundle/statically link zero GPL/LGPL code and `cargo deny check` stays green. Bundled `libngspice` contains zero GPL code, disables all optional GPL/LGPL/MPL modules, links zero third-party GPL/LGPL dynamic libraries (system C/compiler runtimes excepted), and is loaded strictly as a replaceable shared library via `libloading` inside `omnia-ngspice-worker` (satisfying LGPLv2.1 §6 for upstream `src/frontend/numparam`). [S0.3, S1.5, S1.6, S4.2] |
| `SINV12` | **Source-map completeness:** every non-ground `NodeId` maps back to one or more live `NetId`s, every `DeviceIdx` to exactly one live `PartId`, and every net and modelled part in the source `Doc` snapshot to its node or devices (`SD7`, `XD4`). [S1.2] |
| `SINV13` | **No silent approximation (`SD17`):** a result that depends on any approximate-class adjustment is marked `Approximate` everywhere it can be read: Results panel, instruments, CSV, `sim.results` and `sim.measure`. [S6.4, S6.5, S6.6] |
| `SINV14` | **Bounded, repeatable recovery (`SD16`):** the same failed run gives the same attempts in the same order, within `SK13`. The time limit depends on the machine, so an attempt it stops is reported as timed out and the search as incomplete; only searches with no timed-out attempt must repeat exactly. [S6.4] |

## 8. Reference circuits and scenarios (`STC`)

The reference circuits live as committed fixtures in `tests/sim/` (crate `omnia-sim-tests`,
created in S2.1) and run on both `ngspice` and `RIS-C` under `SK2`'s differential tolerances.
S2.3 gates those circuits and the headless ERC checks in `STC-erc-01` and `STC-erc-03`. S3.2
accepts the instrument-port case in `STC-erc-02`.

| ID | Circuit / Scenario | Analysis | Expected result |
| --- | --- | --- | --- |
| `STC-erc-01` | Missing ground (including a net labelled `GND`), an empty sheet, duplicate `R1` and two blank-designator grounds, a hand-built v3 file with `resistance = 0`, migrated v2 resistors wired into the circuit with parseable and unparseable values, shorted DC sources, a floating pin, a `10M` resistor (`XD2`), an op-amp with no connected supply pins and no `SupplyDecl::implicit` pair, one with exactly one supply pin connected, the generic op-amp using its implicit supply, and two `+12V` rails with `dc` `12` and `15` | Load validation and ERC | The v3 loader refuses the zero resistance (`PD8`, `PD10`). The valid documents yield the exact `ERC001`–`ERC004`, `ERC006`, `ERC008`, `ERC009` and `ERC010` codes with their `PartId`/`NetId` where applicable. `GND` adds the `ERC001` hint. The empty sheet, blank-designator grounds and `10M` value pass their checks. Both migrated resistors raise `ERC009`, and only the unparseable legacy value raises `ERC003`. `ERC008` is an Error for the first two op-amps and a Warning for the third. `ERC007` is never emitted. Error blocks Run and Warning permits Run. [S1.3] |
| `STC-erc-02` | An `XSC1` with channel B unwired | Document ERC | `ERC005` identifies the unwired channel by instrument `PartId` and port and blocks Run. [S3.2] |
| `STC-erc-03` | A headless run request whose named probe targets an absent net | Run-request validation | `ERC005` identifies the probe by name and reports its requested net, with no `PartId`, and blocks Run. [S1.3] |
| `STC-erc-04` | An `XMM` in current mode in series with a resistor, wired directly across an ideal DC source, and with + and - on one node; an `XMM` in resistance mode on a circuit with an energized DC source, then with that source set to 0 V | Document ERC | The self-short and the source loop raise `ERC004` (the self-short with the ammeter message); the series ammeter raises nothing. Resistance mode with the energized source raises `ERC005` and blocks Run; at 0 V it raises nothing. [S5.1: `s5_1_xmm_current_lowering_erc_and_branch_probe`, `s5_1_xmm_resistance_lowering_erc_and_conversion`] |
| `STC-lin-01` | Resistive divider + Wheatstone bridge (`10 V`, `1k`/`2k`/`3k`/`4k`) | `OP`, `DC` | Matches closed-form nodal voltages & currents to `SK4` (`1e-7`) on both engines. [S1.5, S1.6, S2.1] |
| `STC-lin-02` | Dependent-source active network (VCVS `E` + VCCS `G` + resistors) | `OP` | Matches analytical gain and input/output currents to `SK4` on both engines. [S2.1] |
| `STC-nl-01` | Half-wave `1N4148` diode + `1k` load (`DC` sweep `-2 V..+5 V`) | `OP`, `DC` | Knee voltage (~0.65–0.72 V) and current curve match `ngspice` within `SK5`. [S2.1] |
| `STC-nl-02` | Common-emitter `2N2222` NPN amplifier biased from `12 V` | `OP`, `DC` | `V_B`, `V_C`, `V_E`, `I_C` match `ngspice` within `SK5`. [S2.1] |
| `STC-nl-03` | `2N7000` NMOS common-source inverter (`V_GS` sweep `0..5 V`) | `OP`, `DC` | Threshold transition and saturation current match `ngspice` within `SK5`. [S2.1] |
| `STC-nl-04` | Standalone inverting op-amp fixture (`R1 = 10 kΩ`, `R2 = 22 kΩ`, `V_in = 1 V`, `±12 V` rails) | `OP`, `DC` | `V_out ≈ -2.200 V` in linear region, saturates cleanly near `±12 V` rails; both engines agree within `SK5`. [S2.1] |
| `STC-ac-01` | First-order RC low-pass (`10 kΩ`, `10 nF`) & RLC bandpass | `AC` (`dec 50 10 1Meg`) | `-3.01 dB` and `-45°` at `f_c = 1/(2πRC) ≈ 1591.5 Hz`; both engines agree within `0.05 dB` / `0.5°`. [S2.1] |
| `STC-ac-02` | Inverting op-amp closed-loop frequency response (`R1 = 10 kΩ`, `R2 = 22 kΩ`, `TL072` / behavioral GBW) | `AC` | Flat passband `+6.85 dB`, `-20 dB/dec` roll-off at `GBW / (1 + R2/R1)`; both engines agree within `SK5`. [S2.1] |
| `STC-tran-01` | RC step response (`PULSE 0 5 1m 1u 1u 10m 20m`, `10 kΩ`, `100 nF`) | `TRAN` (`0..15 ms`) | Charging step `v(t) = 5(1 - e^{-(t-1ms)/1ms})` over `1..11 ms` and matching exponential decay after `11 ms` within `SK5` on both engines. [S2.1] |
| `STC-tran-02` | Full-wave diode bridge rectifier with `100 uF` filter cap + `1 kΩ` load (`60 Hz` sine) | `TRAN` (`0..50 ms`) | Peak voltage and ripple match `ngspice` within `SK5`. [S2.1] |
| `STC-wien-01` | **Headline mockup circuit (a separately modelled fixture built from the unchanged v2 golden `tests/golden/wien-oscillator.ron`, `XD1`):** Wien bridge oscillator (`R1`/`R2 = 10 kΩ`, `C1`/`C2 = 22 nF`, `R4 = 22 kΩ`, pot `R3` with `wiper = 0.5`, `D1`/`D2` bound to the signal-diode definition (`1N4148` class), `U1` bound to the dual-JFET op-amp macromodel definition (`TL072` class), `±12 V` rails; headless probe specifications on the output and `N+` nets in S2.2, the `XSC1` instrument in S3.6) | `TRAN` (`0..40 ms`) | Self-starts cleanly (via startup transient or small `.ic`), stabilises near `f_0 = 1/(2π · 10k · 22n) ≈ 723.4 Hz`; `RIS-C` and `ngspice` agree within `0.5%` frequency and `1%` Vpp. [S2.2, S3.6] |
| `STC-err-01` | Deliberately singular / non-convergent circuit & mid-run Stop | `OP`, `TRAN` | Typed `SimError` naming the offending net/part; Stop returns to `Idle` within `100 ms` with zero orphan processes (`SB4`, `SINV5`). [S2.1, S2.3] |
| `STC-err-02` | A transient that ends in "time step too small" at a known net | `TRAN` | `TimestepTooSmall` names that net and its parts on `ngspice`; on `RIS-C` once the upstream field exists. [S6.1] |
| `STC-err-03` | The non-convergent `STC-err-01` fixture (1 A sink, diode-connected NPN, -1 mS at `x`), with recovery on. By hand analysis it has no valid operating point: the transistor current would have to equal `0.001·v - 1`, and it never does. S6.2 confirms this. | `OP` | No attempt returns a result, and the diagnosis is reported. Each attempt fails to converge or is recorded as timed out (`SK13`); a timed-out attempt makes the search incomplete and does not fail this scenario. [S6.2, S6.4] |
| `STC-rec-01` | Solvable circuits that fail under `SK2`, frozen by S6.2 with independent reference solutions | `OP`, `TRAN` | Each circuit `SS3` recorded as rescued is still rescued. Exact results match their references within `SK5`; approximate results are marked. [S6.2, S6.4] |

## 9. Spikes (`SS`)

`SS1` and `SS2` ran in Milestone S0 before locking `SD5` and `SK8`; results are in
`docs/measurements/S0.*.md`. `SS3` runs in S6.2 before `SD16`, `SK13` and `SK14` are locked.

| ID | What it tests | Answers |
| --- | --- | --- |
| `SS1` | Prototype `omnia-ngspice-worker` (`SD12` `libngspice` build) vs in-process `libngspice` on Windows and Orion Linux | Exact `SD12` build flags (confirming zero GPL and zero third-party GPL/LGPL dynamic libraries), startup latency (`SB3`), binary streaming overhead, kill-on-cancel reliability (`SB4`), and cross-platform packaging layout. *(Done in `S0.3`; Orion certified 2026-12-01, owner sign-off 2026-12-02.)* |
| `SS2` | Live 2-channel `SampleRing` producer at `100 kS/s` drained by a cached floating `XSC1` GPUI view at `30 Hz` and `60 Hz` over a `1k` sheet on Orion | Whether `XSC1` meets `SB5` (`B3` < 16.7 ms, 0 missed refreshes, 0 sheet repaints, 0 warm Omnia allocs) at `30 Hz` and whether `60 Hz` is safe (`SK8`). *(Done in `S0.4`, Orion 2026-12-02: `60 Hz` passed with `1.201 ms` / `0.934 ms` p99 and `0` misses; `SK8` locked at `60 Hz`.)* |
| `SS3` | The `SK14` adjustments on a frozen set of failing circuits, on both engines (S6.2) | Whether recovery is worth building (`SD16`), the final `SK13`/`SK14` values and order, and how often a rescue gives a wrong answer. *(Not started.)* |

## 10. Core data model and API sketch (`omnia-sim`)

```rust
pub enum Analysis {
    Op,
    Tran { step_s: f64, stop_s: f64, start_s: f64, max_step_s: Option<f64>, uic: bool },
    Ac { sweep: AcSweep, points: u32, f_start_hz: f64, f_stop_hz: f64 },
    Dc { source: PartId, start: f64, stop: f64, step: f64 },
}

pub enum EngineKind {
    Ngspice,
    RisC,
}

pub enum SimState {
    Idle,
    Running { sim_time_s: f64, progress: Option<f32> },
    Paused { sim_time_s: f64 },
    Completed,
    Failed(SimError),
}

pub trait SimEngine: Send + Sync {
    fn kind(&self) -> EngineKind;
    fn start(
        &self,
        ir: Arc<CircuitIr>,
        analysis: Analysis,
        probes: Vec<ProbeSpec>,
        rings: Vec<SampleRingProducer>,
    ) -> Result<Box<dyn SimRunHandle>, SimError>;
}

pub trait SimRunHandle: Send {
    fn state(&self) -> SimState;
    fn pause(&self) -> Result<(), SimError>;
    fn resume(&self) -> Result<(), SimError>;
    fn cancel(&self);
    fn wait(self: Box<Self>) -> Result<SimResult, SimError>;
}

pub struct CircuitIr {
    lineage: DocLineage,
    revision: u64,
    // Nodes and devices.
}

pub enum ProbeTarget {
    NetVoltage { net: String },
    DiffVoltage { pos: String, neg: String },
    NetIdVoltage { net: NetId },
    DiffNetIdVoltage { pos: Option<NetId>, neg: Option<NetId> },
    BranchCurrent { part: PartId },
    PinCurrent { part: PartId, pin: u32, reversed: bool },
}

pub enum ResolvedProbeTarget {
    NodeVoltage(NodeId),
    DiffVoltage { pos: NodeId, neg: NodeId },
    BranchCurrent { device: DeviceIdx, spice_name: String, negated: bool },
}

pub enum DeviceOrigin {
    Component,
    Rail,
    CurrentSense,
    ProbeCurrentSense,
    ImplicitSupplyPos,
    ImplicitSupplyNeg,
}

pub enum MultimeterFunction {
    Voltage,
    Current,
    Resistance,
}

pub struct LowerOptions {
    pub multimeter_functions: BTreeMap<PartId, MultimeterFunction>,
}

impl CircuitIr {
    // `Circuit::bindings(doc)` checks circuit freshness at acquisition (C1.9).
    // Check both lineage and revision against `doc` before lowering (SD7, CD18).
    pub fn lower(
        doc: &Doc,
        bindings: &omnia_circuit::Bindings<'_>,
        analysis: &Analysis,
        probes: &[ProbeSpec],
    ) -> Result<(Self, SourceMap), LowerError>;

    pub fn lower_with_options(
        doc: &Doc,
        bindings: &omnia_circuit::Bindings<'_>,
        analysis: &Analysis,
        probes: &[ProbeSpec],
        options: &LowerOptions,
    ) -> Result<(Self, SourceMap), LowerError>;

    pub fn pin_sense_device(&self, part: PartId, pin: u32) -> Option<DeviceIdx>;
}

pub mod measure {
    pub struct ProbeMetrics {
        pub reading: Option<f64>,
        pub peak_to_peak: Option<f64>,
        pub ac_rms: Option<f64>,
        pub dc_component: Option<f64>,
        pub freq_hz: Option<f64>,
    }

    pub fn ac_rms(samples: &[Sample]) -> Option<f64>;
    pub fn measure_probe_trace(trace: &Trace, reversed: bool) -> ProbeMetrics;
    pub fn measure_probe_samples(kind: TraceKind, samples: &[Sample], reversed: bool) -> ProbeMetrics;
}

pub struct SourceMap {
    node_nets: Vec<SmallVec<[NetId; 1]>>,    // NodeId -> nets (many nets per node)
    net_node: BTreeMap<NetId, NodeId>,
    part_devices: BTreeMap<PartId, Vec<DeviceIdx>>, // PartId -> devices (many per part)
    device_part: Vec<PartId>,
}
```

Proposed for Milestone S6 (`SD15`–`SD17`); not implemented:

```rust
pub struct FailureCause {
    pub code: CauseCode,
    pub nets: Vec<NetId>,
    pub parts: Vec<PartId>,
    pub evidence: String,
    pub hint: String,
}

pub fn diagnose_failure(
    ir: &CircuitIr,
    map: &SourceMap,
    analysis: &Analysis,
    error: &SimError,
) -> Vec<FailureCause>;

pub enum RecoveryMode {
    Off,
    Exact,
    Approximate,
}

pub enum Provenance {
    Requested,
    RecoveredExact { attempts: Vec<RecoveryAttempt> },
    Approximate { attempts: Vec<RecoveryAttempt> },
}
```

## 11. Dependencies and licensing

Every new crate must pass `cargo deny check` (`MIT`, `Apache-2.0`, `BSD-2-Clause`,
`BSD-3-Clause`, `ISC`, `Zlib`, `Unicode-3.0`, `MPL-2.0` — zero GPL/LGPL).

| Dependency | Crate | Purpose | Licence |
| --- | --- | --- | --- |
| `risc-c` (`git = "https://github.com/Reid-Engineered/RIS-C"`, pinned `--rev 1ef3f8dc…`) | `omnia-sim-risc` | First-party pure-Rust SPICE engine (`OP`, `DC`, `AC`, `TRAN`, streaming + cancel) | BSD-3-Clause (transitive deps `faer`, `peroxide`, `num-complex`, `thiserror` verified by `cargo deny` in S1.5). Admitted through `deny.toml` `allow-git` at a reviewed SHA (`SQ4`); the repository is public (2026-11-23), so CI needs no token. |
| `libngspice` (bundled replaceable shared library, `SD12` build) | `omnia-sim-ngspice` | Reference SPICE backend & differential oracle | BSD-3-Clause core + upstream LGPLv2+ `src/frontend/numparam`, dynamically loaded via `libloading` in `omnia-ngspice-worker` (`SD12`, owner decision 2026-12-02; final release audit at `HS2`) |
| `libloading` | `omnia-sim-ngspice` | Runtime dynamic loading of `libngspice-0.dll` / `libngspice.so` | ISC |
| `omnia-doc`, `omnia-circuit` (workspace) | `omnia-sim` | `Doc` snapshot, embedded definitions and typed parameters (parts `PD8`); read-only pin-to-net bindings and ground evidence (`XD4`) | This repository |
| `smallvec` | `omnia-sim` | `SourceMap` node-to-nets lists | Already in `Cargo.lock` (canvas plan section 10) |

No C/C++ code is compiled into `omnia-doc`, `omnia-sim`, `omnia-sim-risc`, `omnia-canvas`, or
`omnia-app` directly. `omnia-sim` takes no `omnia-parts` dependency (`XD3`, section 5). Bundled
SPICE model files are not crates: the built-in models S1.1 contributes follow the parts plan's
model licence policy (`PK11`) and are listed in `THIRD_PARTY.md`.

## 12. Failure modes and mitigations

| Risk | Mitigation | Where checked |
| --- | --- | --- |
| `libngspice` C crash or stuck solver hangs Omnia | Worker-process isolation (`SD5`) + `SK11` kill-on-cancel | `SS1`, `S1.6`, `STC-err-01` |
| Forbidden GPL/LGPL library accidentally linked into `ngspice` build | Explicit `SD12` configure flags + Autoconf cache overrides + linked-library audit script | `SS1`, `S1.6`, `S4.2`, `HS2` |
| `RIS-C` Git dependency unavailable to public CI or external contributors | Resolved: the owner made `RIS-C` public on 2026-11-23 (`SQ4`); `allow-git` entry pinned to a reviewed SHA | `S0.2`, `S1.5` |
| `RIS-C` and `ngspice` diverge on a lowered schematic or macromodel | Differential test suite runs on every milestone PR with tightened `SK2` tolerances (`1e-6`) against `SK4`/`SK5` gates | `S2.1`, `S2.2`, `S2.3` |
| Wien bridge oscillator fails to self-start in noiseless SPICE | Built-in startup transient / `.ic` support and verified gain-stabilised fixture (`723.4 Hz`) | `S2.2`, `STC-wien-01` |
| Live oscilloscope breaks `B3` / `B10` / `UB3` on Orion | Cached `SheetView`, lock-free `SampleRing`, pre-allocated trace buffers, `SK8` cadence (`60 Hz` certified in `SS2`; fallback `30 Hz` throttle if `S4.4` regresses) | `SS2`, `S3.3`, `S4.4` |
| `10M` resistor read as `10 mΩ` by an engine | One user-value grammar, `M` = mega (`SK1`, parts `PK4`, `XD2`); the emitter writes plain numbers (`SINV6`); `ERC007` retired | parts `P1.1`, `S1.2`, `STC-erc-01` |
| Parts (#85) or context (#100) plan changes before merge, or its tasks slip | S1.1 waits for parts `P2.3`, S1.2 for context `C1.9`; any change to a cited id is re-checked against `XD1`–`XD9` before those tasks start | `S1.1`, `S1.2` |
| Existing sheets are all unmodelled after v2 migration, so they cannot run | `ERC009` names each unmodelled component with a connected pin; the shared placement helper embeds catalog definitions so new placements are modelled; the modelled Wien fixture (`S2.2`) is built from library definitions | `S1.1`, `S1.3`, `S2.2` |
| Recovery returns a plausible answer to a circuit that has none | `1 GΩ` shunt floor (`SK14`), the re-check with original settings (`SD16`), visible provenance (`SINV13`), unsolvable circuits in the test set | `SS3`, `STC-err-03`, `S6.4` |
| Recovery rescues too few circuits to justify its cost | `SS3` runs before any recovery code; `HS5` can stop at diagnosis | `S6.2`, `HS5` |
| Recovery makes a failed run feel slow | User starts it, progress and Stop are shown, `SK13` caps each attempt and their number | `S6.4`, `S6.5` |

## 13. Changes requested in other plans and crates

Applied in task S0.1 (where noted), S0.2 (plan alignments at `HS1`), and S1.1 / S1.5 / S3.x /
S4.1 (code). Requests to the parts and context plans are logged here and in the S0.2 log entry;
this plan does not edit those files.

| Target | Change |
| --- | --- |
| `AGENTS.md` | Add `sim-plan.md` and `sim-roadmap.md` to Sources of truth and register `S`-prefixed ids (`SB`, `SK`, `SD`, `SINV`, `STC`, `SS`, `SQ`, `HS`, `S0.1`…; note `Milestone S0`–`S4` vs canvas spikes `S1`–`S8`). (Applied in S0.1.) |
| `ROADMAP.md` | Link `sim-plan.md` and `sim-roadmap.md` in intro and Stage 3; update open product decisions with 2026-11-23 owner answers. (Applied in S0.1.) |
| `deny.toml` (`S1.5`) | Add `https://github.com/Reid-Engineered/RIS-C` to `sources.allow-git` pinned to a reviewed SHA (`SQ4`, decided at `HS1`). `RIS-C` is public, so CI needs no fetch credentials. |
| `crates/omnia-sim` (post-`S1.5` follow-up) | Retain a net-name lookup or original `ProbeSpec`s on `CircuitIr` / `SourceMap` so `SimEngine::start` can verify `ProbeTarget::NetVoltage` / `DiffVoltage` label targets against pre-lowered `ResolvedProbe`s without `Doc` and provide `SD13` error net-name lookup on empty-probe runs (`SD6`, `SD13`, `SINV7`). |
| `.github/workflows/ci.yml` & `scripts/build-ngspice.*` (`S1.6`) | Wire the cached `SD12` `libngspice` CI artifact (`SQ9`, using `S0.3`'s verified flags) so `S1.6`, `S2.1`, and `S2.2` run real `ngspice` differential tests in CI before `S4.2` finalises app packaging. |
| `crates/omnia-doc`, `omnia-agent`, `ui-plan.md`, `mcp-plan.md` | No simulation change (`XD1`). The withdrawn props / `SetPartProp` / RON v3 row is replaced by parts tasks `P2.1` (definition table, typed `params` on `StoredPart`), `P2.2` (`SetParam`, `UpdatePartDef`, `Change::modified`) and `P2.3` (RON v3, v2 migration, unsupported-version fixtures in `io.rs`, `omnia-agent/src/files.rs`, `mcp-plan.md` `AQ12`); `ui-plan.md` `UTC-open-bad` and File > Open `check_doc` go to whichever of `P2.3` and UI `U2.3` merges second. |
| `crates/omnia-symbols` (`S1.1`, `S3.2`) | After parts `P1.4` (`XD5`): add the symbol class (`Component`, `Ground`, `PowerRail`, `Instrument`, `Probe`), distinct from parts `PD5` pin roles, and compile the remaining v1 analog symbols (S1.1); then on-sheet `XSC1`/`XMM1`/`XBP1` artwork (S3.2). Every existing `SymbolId` unchanged. |
| `library/` and `THIRD_PARTY.md` (`S1.1`, `S3.2`) | Contribute the `SD3` definitions and models the parts starter set lacks (inductor, current and dependent sources, BJT, MOSFET, op-amp macromodels, `rail` definitions for the rail symbols) with their symbols in S1.1, and the instrument definitions in S3.2, under generic ids and `PK11` licences (`XD3`). |
| `ui-roadmap.md` `U5.5` / `canvas-roadmap.md` `T7.3` | `S3.3`–`S3.5` supply the real oscilloscope, multimeter, Bode plotter, and Results panel contents inside `U4.1`'s floating frames and `U1.7`'s bottom dock. |
| `mcp-plan.md` (`S4.1`) | Update §1 out-of-scope simulation bullet (lines 51–54), register `sim.erc`/`sim.run`/`sim.results`/`sim.measure` (tier 0 + bounded worker spawn under `AD7`), and add the `sim.*`-scoped finite-number amendment to `AD8`/`AD12` (`XD8`). |
| Parts plan (#85, `1d162f9`), answered | `PD5` and `PD10` define and validate `SupplyDecl` for `SD3`; `opamp-generic` declares the `SQ8` fallback. `PD11` and `P2.4` define the `[symbol]` default and `Catalog::place_symbol`; `Catalog::place_command` selects by source id. The parts plan also records `PK4` units and whitespace, the `rail` primitive with `dc`, and the `XD7` ownership order. |
| Picker and agent placement, handoffs recorded in the parts plan (§14) | Canvas `T5.3` owns the shell-supplied placement-provider hook on `SheetCanvas`; UI `U5.2` (after `T5.3` and `P2.4`) installs a provider that calls `Catalog::place_symbol` (`XD3`), so the U4.2 picker and Place menu commit catalog definitions. The `omnia-agent` `place_part` operation adopts the same API in the agent lane after `P2.4`, applying a requested value atomically (parts §14). |
| Context plan (#100, `eee05c4`), answered | `C1.9` supplies the state-matched `Circuit::bindings` (`CD18`) and declared ground evidence (`CK4`, `SQ3`; `CQ9` answered by `XD4`). Section 9.4 defines case folding and blank designators, records the `ERC001` non-`Ground`-part condition, and lists `ERC009` and `ERC010` as simulation-only. |
| `mcp-plan.md` (`S6.6`) | Add the optional `recover` field to `omnia_sim_run`, the `SD15` causes to `sim_failed`, and provenance to `omnia_sim_results` and `omnia_sim_measure`. Error payloads stay float-free, so evidence is text (`AD8`/`AD12`). No new tool and no tier change (`AD7`). |
| `ui-plan.md` (`S6.5`) | Specify **Find a fix**, attempt progress and the "Approximate" badge in the Results panel and instruments. |
| `Reid-Engineered/RIS-C` (`S6.1`) | Report the unsettled signal on `Error::TimeStep`, as `Error::Convergence::signal` does, then bump the pin. |

## 14. Open questions (`SQ`)

Every question has a default; build to the default until the owner's dated answer replaces it
(Hard Rule 5). `SQ1`–`SQ10` were answered at `HS1` on 2026-11-23 by the coordinating agent under
the owner's delegation of that date. The owner answered `SQ14` on
2026-12-26. `SQ11`–`SQ13` are open for `HS5`.

| ID | Question | Default | Answer |
| --- | --- | --- | --- |
| `SQ1` | Should `omnia-sim-ngspice` always use the isolated `omnia-ngspice-worker` helper process (`SD5`), or allow in-process `libngspice`? | Always use `omnia-ngspice-worker` unless `SS1` shows worker launch exceeds `SB3` (`150 ms`) on Orion. | **Default kept** (HS1, 2026-11-23); **`SD5` DECIDED** after `SS1` Orion certification (`3.465 ms` cold Wien first-sample vs `150 ms` `SB3`, `0` orphans) and 2026-12-02 owner sign-off (`docs/measurements/S0.3.md`). |
| `SQ2` | How should bare `1M` on a resistor value be handled (SPICE `1 mΩ` vs human `1 MΩ`)? | Follow SPICE (`1M = 1e-3`, `1Meg = 1e6`) for netlist compatibility and emit `ERC007` warning whenever bare `M` is used on a resistor. | **Replaced by `XD2`** (HS1, 2026-11-23): user-facing `M` is mega and `m` is milli (parts `PK4`, `PQ2`); SPICE number syntax applies only inside model decks; the emitter writes plain numbers; `ERC007` retired. |
| `SQ3` | Should a net label `"GND"` without a `Ground` symbol count as node `0`? | No — require an explicit `Ground` symbol (or net label `"0"`), and emit a helpful `ERC001` hint if `"GND"` exists without a `Ground` symbol. | **Default kept** (HS1, 2026-11-23), confirmed by `XD4`. |
| `SQ4` | How should Omnia's CI and contributors fetch `risc-c`? | Add `https://github.com/Reid-Engineered/RIS-C` to `deny.toml` `allow-git` pinned to a reviewed SHA (`24710eaf`), and either make `RIS-C` public or supply a read-only CI token before `S1.5` merges. | **Default kept** (HS1, 2026-11-23); `RIS-C` made public by the owner 2026-11-23, so no CI token is needed. The `allow-git` entry stays pinned to a reviewed SHA. |
| `SQ5` | Default input impedance of on-sheet `XSC1` oscilloscope and `XMM1` voltmeter probes? | `10 MΩ` to ground (realistic bench probe; prevents floating-node singularities when attached to capacitive nodes), overridable to ideal open (`∞`) per instrument. Each XMM1 voltage terminal loads its node with its own 10 MΩ path to ground, including during differential readings. | **Default kept** (HS1, 2026-11-23). |
| `SQ6` | Should `RIS-C` ship enabled in the engine picker in v1 or behind a Preferences toggle? | Visible in the First-boot / Preferences / toolbar engine selector labelled `preview`, with `ngspice` as default (matching `design/build-omnia.mjs:536-537`). | **Default kept** (HS1, 2026-11-23). |
| `SQ7` | What happens if the user edits the schematic while a simulation is `Running`? | Stop the live run cleanly, mark displayed results/oscilloscope traces with a "Stale — schematic changed" badge, and require clicking Run again (live edit-while-running deferred to post-v1). | **Default kept** (HS1, 2026-11-23); parameter-only edits count (`SD11`, `XD7`). |
| `SQ8` | What model should placement by symbol use for a generic `IC-COM-OpAmp`? | Built-in behavioral op-amp `.subckt` (`A_OL = 100k`, `GBW = 3 MHz`, `R_in = 1 MΩ`, `R_out = 75 Ω`, diode rail clamp to connected supplies or `±15 V` if supply pins omitted). | **Default behaviour kept** (HS1, 2026-11-23) through the embedded `opamp-generic` definition (parts `PD11`, `XD3`). Using the implicit `±15 V` raises `ERC008` as a Warning (`SD8`). |
| `SQ9` | In CI (`windows-latest`, `ubuntu-latest`, `macos-latest`, `macos-15-intel`), how is `libngspice` provided for `omnia-sim-ngspice` and differential tests? | Pre-built `SD12` `ngspice` artifact cached/fetched in CI (checksum-pinned, verified at `HS2`); `omnia-sim-risc` tests always run with zero external binaries. | **Default kept** (HS1, 2026-11-23; `SD12` amended by owner 2026-12-02 after `SS1`). CI now builds and caches that artifact on Windows, Linux and macOS. |
| `SQ10` | Should `sim.run` over MCP (`S4.1`) allow selecting `engine: "ngspice" \| "risc"`? | Yes — optional `engine` field defaulting to `"ngspice"`, letting agents cross-check circuits on both engines. | **Default kept** (HS1, 2026-11-23). |
| `SQ11` | Should recovery start by itself after a failed run, or only when the user asks? | Only when the user clicks **Find a fix**. | Open (`HS5`). |
| `SQ12` | May recovery return approximate results at all? | Yes, always marked (`SINV13`). If not, `approximate` is removed and only exact results are returned. | Open (`HS5`). |
| `SQ13` | What is the default `recover` mode for `sim.run`? | `off`: diagnosis only, so an agent must ask for retries. | Open (`HS5`). |
| `SQ14` | Does any of Milestone S6 belong in `0.1.0`? | Only the `ngspice` half of S6.1, if it is ready. It never blocks the release. Everything else follows `0.1.0`. | **No** (owner, 2026-12-26). None of Milestone S6 ships in `0.1.0`, including S6.1. |
