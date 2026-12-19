# MCU implementation roadmap

Stage 6 proposal for the [MCU plan](mcu-plan.md). Follow [AGENTS.md](../../AGENTS.md)
for each task. Read the plan and its linked contracts before starting. Each task
owns its status and log entry here and any required corrections to the plan.
Use one PR per task. Stop at each HF checkpoint until the owner records a decision.
A failed feasibility study can close with evidence but cannot authorize dependent work.

## Dispatch graph

The arrows show prerequisites. A task starts only when **all** incoming tasks
are done and merged into main and any intervening checkpoint is signed. The eight
completed prerequisites from other roadmaps remain in the Depends lines below.
The MCU prefix changed from F to MC to avoid collisions with the
[file-format proposal](../file-format-proposal.md). Existing task numbers retain their suffixes.

```mermaid
flowchart TD
  MC01["MC0.1 · Plan"] --> MC02["MC0.2 · Compare cores"] --> HF1{"HF1 · Approve scope"}
  HF1 --> MC11["MC1.1 · DIP part"]
  HF1 --> MC10["MC1.0 · Crate contracts"]
  HF1 --> MC13["MC1.3 · Reference traces"]
  MC11 --> MC12["MC1.2 · Topology"]
  MC10 --> MC12
  MC10 --> MC21["MC2.1 · HEX loader"]
  MC10 --> MC20["MC2.0 · Worker protocol"]
  MC12 --> MC22["MC2.2 · Digital runner"]
  MC21 --> MC22
  MC20 --> MC22
  MC13 --> MC22
  MC22 --> MC23["MC2.3 · App integration"] --> MC24["MC2.4 · Package and verify"] --> HF2{"HF2 · Review preview"}
  HF2 --> MC31["MC3.1 · Timers and IRQs"] --> MC32["MC3.2 · PWM and UART"]
  HF2 --> MC41["MC4.1 · Analog replay"] --> MC42["MC4.2 · Feedback study"] --> HF3{"HF3 · Decide on feedback"}
  classDef gate fill:#fff1ce,stroke:#915607,color:#462800
  class HF1,HF2,HF3 gate
```

### Suggested assignments

| Agent | After HF1 | As prerequisites merge | After HF2 |
| --- | --- | --- | --- |
| A · Parts and circuit | MC1.1 | MC1.2 after MC1.0 and MC1.1 | MC4.1 then MC4.2 |
| B · Runtime | MC1.0 | MC2.0 then MC2.2 once all four inputs land | MC3.1 then MC3.2 |
| C · Firmware and tests | MC1.3 | MC2.1 after MC1.0 | Independent review if eligible |

There is no round barrier. If MC1.3 runs long, a fourth agent can take MC2.1
as soon as MC1.0 merges. MC0.2 is the single entry task after this planning PR.
Use one owner each for MC2.3 (app) and MC2.4 (release) in sequence. HF3 governs
only feedback. The peripheral path can finish independently.

Use one worktree and PR per task. Serialize status, log and plan edits, refresh
from main before merge and preserve every log entry. MC1.0 owns the shared
manifest, lockfile and module declarations for the parallel work. If a new shared
dependency is needed, coordinate its owner and merge that prerequisite first.
MC2.4 creates the user guide and both linked guide files with scope notes. Keep peripheral and replay edits in
separate guide files. No task may start on an unmerged producer branch.

## Human checkpoints

| ID | When | Owner review |
| --- | --- | --- |
| HF1 | MC0.2 | **Signed (owner, 2026-12-18):** accepted `avr-emulator =0.1.2` (BSD-3-Clause, no deps) + Omnia ATmega328P device layer inside the MCD3 worker (with the five MC0.2 conditions), confirmed `MCQ1`–`MCQ3` defaults, and approved `MCK2` IPC caps (64 KiB request, 2 MiB binary reply). Unlocks Milestone MC1 (`MC1.0`, `MC1.1`, `MC1.3`). |
| HF2 | MC2.4 | The owner tries the digital demo and reviews supported features, installation packages and performance measurements from Orion. They decide whether to release the preview and proceed with more chip features and analog simulation. |
| HF3 | MC4.2 | The owner reviews the timing results from both analog simulators and decides whether to start a separate plan for two-way feedback. If they decline, one-way playback remains the supported option. |

---

## Milestone MC0 — Establish feasibility

### MC0.1 Write the MCU proposal · done

Set out what Omnia should let people do with the ATmega328P microcontroller. Break the
work into testable steps and identify which decisions need the owner's approval.

- Lane: docs · Depends: none · Read: ROADMAP.md Stage 6, sim-plan.md §1, parts-plan.md PD5, PD11, context-plan.md CD13, plugin-plan.md ED5
- Owns: mcu-plan.md, mcu-roadmap.md, ROADMAP.md, AGENTS.md, .github/wiki/build_wiki.py source lists
- Done when: the target, defaults, evidence and independent delivery boundaries are recorded and the roadmap parses.

### MC0.2 Compare AVR implementations and review the scope · done

Run the same short programs on several chip simulators and check when each pin changes.
Compare timing, licences, maintenance needs and operating system support so the owner
can choose a simulator.

- Lane: research · Depends: MC0.1 · Read: MCD1–MCD4, MCS1, THIRD_PARTY.md, deny.toml, docs/release-plan.md
- Owns: docs/measurements/MC0.2.md, docs/measurements/MC0.2/, mcu-plan.md, THIRD_PARTY.md
- Do: run the same hand-assembled MCTC3 and input latency probes against candidates outside the shipping build. Include a licence and maintenance comparison, IPC limits, supported OS matrix, reset assumptions, input phase and unsupported-operation tests.
- Done when: publish reproducible traces, candidate gaps and a recommendation. Set needs-human for HF1. A lack of a viable core blocks implementation.

## Milestone MC1 — Place and connect the part

### MC1.0 Establish shared crate contracts · done

Agree on how Omnia will describe chip memory, wiring, messages and errors in code. Put
those definitions in one shared library so teams can build the loader, wiring checks and
background runner in parallel.

- Lane: runtime · Depends: MC0.2 · Read: MCD1–MCD4, HF1 evidence, sim-plan.md SINV1
- Owns: workspace Cargo.toml and Cargo.lock, crates/omnia-mcu/{Cargo.toml,src/lib.rs,src/types.rs,src/image.rs,src/topology.rs,src/protocol.rs}, xtask/src/main.rs GPUI dependency check
- Do: create the GPUI-free crate, declare the three module files and agree on flash, net, request, event and fault types. Include dependencies required for those modules after licence review.
- Done when: a consumer test constructs a bounded request from synthetic data, the workspace checks pass and the module owners can work without editing shared files. No executable core or fabricated successful run.

### MC1.1 Add the DIP symbol and definition · todo

Let users find the 28-pin chip in the parts list, place it on a schematic and wire each
pin. Label it as schematic-only until Omnia can run programs on it.

- Lane: parts · Depends: MC0.2, P2.4, S1.1, U4.2 · Read: MCD1, parts-plan.md PD3, PD5, PD11, canvas-plan.md K2, K7, ui-plan.md UD17
- Owns: crates/omnia-symbols/, library/parts/mcu/, crates/omnia-parts/, crates/omnia-app/src/parts/picker.rs, crates/omnia-app/assets/ symbol thumbnails, THIRD_PARTY.md
- Do: add original geometry, generated catalog entries, placement and search. Verify the physical pin table independently of the generated data. If legible spacing needs a change to the compiler or canvas, record that prerequisite before changing those lanes.
- Done when: MCTC1, symbol and parts generator checks, picker coverage, unchanged stress fingerprints and Windows golden checks pass. The picker explains the schematic-only limit.

### MC1.2 Validate the digital topology · todo

Check the wiring before starting the chip. If a power or ground connection is missing, a
second chip is present or a signal connects to an unsupported part, show users where the
problem is and how to fix it.

- Lane: circuit · Depends: MC1.0, MC1.1, C1.9, S1.3 · Read: MCD1, MCD4, context-plan.md CD18, sim-plan.md SD8, SD10
- Owns: crates/omnia-mcu/src/topology.rs, crates/omnia-mcu/tests/topology.rs including profile checks
- Done when: MCTC5 passes. Reject spoofed names, mismatched definitions and stale bindings. Reversing insertion order preserves pin mappings and diagnostics. Ordinary analog tests remain unchanged.

### MC1.3 Prepare independent firmware fixtures · todo

Write small programs that blink an output or copy an input signal to another pin.
Calculate when the pins should change by hand so the team can check the simulator
against an independent answer.

- Lane: fixtures · Depends: MC0.2 · Read: MCD1–MCD4, MCTC3, MCTC4, HF1 evidence
- Owns: tests/mcu/fixtures/
- Done when: original source, rebuild recipe, exact images, hashes and independently derived expected cycles for blink and loopback reproduce the approved sampling phase. Include floating-input and contention cases. No dependency on the production emulator.

## Milestone MC2 — Run and inspect firmware

### MC2.0 Validate worker messages · todo

Define how Omnia asks the background process to start or stop a program and how it
reports pin changes and errors. Reject damaged, oversized or unfamiliar messages before
acting on them.

- Lane: protocol · Depends: MC1.0 · Read: MCD3, MCK2, HF1 evidence
- Owns: crates/omnia-mcu/src/protocol.rs, crates/omnia-mcu/tests/protocol.rs
- Done when: requests, events, faults and cancellation round-trip with synthetic payloads. Reject unknown versions, malformed lengths, truncation and oversized frames before allocation. Process launch belongs to MC2.2.

### MC2.1 Validate firmware images · todo

Check that a program file in Intel HEX format fits in the chip's memory and that its
contents are intact. If two records write to the same address or a line is malformed,
explain the error and keep the previously loaded program.

- Lane: firmware · Depends: MC1.0 · Read: MCD2, MCK1, HF1 evidence
- Owns: crates/omnia-mcu/src/image.rs, crates/omnia-mcu/tests/image.rs
- Done when: MCTC2 passes, including boundary writes at the last flash byte, truncated records and address overflow. Arbitrary bytes cannot panic or exceed MCK1.

### MC2.2 Implement a bounded digital runner · todo

Run the chip program in a separate process that records pin changes and limits how long
the program can run and how much data it can save. Let users pause or stop it and
explain when conflicting signals or unsupported instructions interrupt a run.

- Lane: runtime · Depends: MC1.2, MC1.3, MC2.0, MC2.1 · Read: MCD3, MCD4, HF1 evidence, sim-plan.md SINV1, SINV3
- Owns: crates/omnia-mcu/ core adapter, protocol, scheduler and tests, crates/omnia-mcu-worker/, workspace Cargo.toml and Cargo.lock, THIRD_PARTY.md, tests/mcu/
- Do: add the approved core, peer-checked IPC, input sampling, pause, cancellation and typed faults. Consume MC1.3 fixtures unchanged and integrate the MC2.0 codec.
- Done when: MCTC3, MCTC4, worker cases of MCTC6 and MCINV1–MCINV2 pass headlessly. Repeat across supported platforms. Trap unsupported I/O and invalid opcodes with PC and cycle.

### MC2.3 Integrate the digital workflow · todo

Let users load a program, run it, watch pin activity over time and export the results to
a CSV file. Stop the run when the schematic changes and let users start again if the
background process fails.

- Lane: app · Depends: MC2.2, S3.1, S3.5 · Read: MCD2–MCD4, ui-plan.md UD8, sim-plan.md SQ7
- Owns: crates/omnia-app/src/{parts,sim,panels,dialogs}/, crates/omnia-app/src/{workspace,actions}.rs, crates/omnia-app/tests/, crates/omnia-theme/ tokens if needed, examples/mcu/
- Done when: the opening demo works by keyboard and mouse. MCTC2–MCTC6 pass end to end, including replacing an image, closing and reopening, stale runs, CSV and recovery after worker failure. Check both themes and use self-ending GUI runs.

### MC2.4 Package and review the preview · todo → HF2

Test the app, chip simulator and guides on a clean installation of each supported
operating system without internet access. On the Orion reference laptop, measure memory
use, how quickly a run stops and how responsive the editor stays.

- Lane: release · Depends: MC2.3 · Read: MCD3, docs/release-plan.md, canvas-plan.md §2.1, sim-plan.md budgets
- Owns: release packaging scripts, .github/workflows/ release and CI steps, docs/release-plan.md, docs/mcu.md, docs/mcu-peripherals.md, docs/mcu-replay.md, docs/measurements/MC2.4.md, docs/measurements/MC2.4/, crates/omnia-bench/ MCU cases, THIRD_PARTY.md
- Done when: verify offline clean installs, notices, worker restrictions and missing-worker recovery on each supported platform. Publish coverage, fixture hashes, trace memory, cancellation and editor responsiveness under load. Freeze workload and limits before timing. Only Orion certifies budgets. Submit evidence to HF2.

## Milestone MC3 — Extend device coverage

### MC3.1 Timer compare and interrupts · todo

Let a chip program keep time and automatically run a small routine when a timer reaches
a chosen value. Check that the routine starts at the expected moment and the program
resumes where it left off.

- Lane: runtime · Depends: MC2.4 · Read: MCD3, MCD5, device timer and interrupt chapters
- Owns: crates/omnia-mcu/ timer and interrupt modules, tests/mcu/timer/, docs/mcu-peripherals.md
- Done when: an independently calculated compare interval, vector entry, return and masked interrupt case match exact cycles.

### MC3.2 PWM and UART transmit · todo

Let programs vary how long each pulse stays on, as they might to dim a light, and send
messages one bit at a time over a serial connection. Check the pulse lengths and the
timing and order of the transmitted bits.

- Lane: runtime · Depends: MC3.1 · Read: MCD5, device waveform generation and USART chapters
- Owns: crates/omnia-mcu/ peripheral modules, tests/mcu/serial/ and tests/mcu/pwm/, docs/mcu-peripherals.md
- Done when: verify pin override and release, PWM period and high time, and the ordered start, data and stop bits of a known byte against independent traces.

## Milestone MC4 — Couple to analog simulation

### MC4.1 Replay output edges into a passive load · todo

Replay recorded chip outputs through a circuit of resistors and capacitors and plot the
voltages in both analog simulators. Make clear that the circuit cannot send signals back
to the chip during playback.

- Lane: simulation · Depends: MC2.4, S2.3 · Read: MCD5, MCTC7, sim-plan.md SD6–SD8, SINV8
- Owns: crates/omnia-sim/ replay lowering and tests, crates/omnia-sim-{ngspice,risc}/ adapters and tests, crates/omnia-app/src/sim/ replay controls, docs/mcu-replay.md, sim-plan.md replay contract
- Done when: both engines pass MCTC7 under predeclared tolerances, including initial state and breakpoints. Unsupported topologies fail before launch. Users can distinguish replay from feedback. Ordinary analog parity stays green.

### MC4.2 Prove or reject closed-loop feasibility · todo → HF3

Test whether a changing voltage can trigger a response from the chip in both analog
simulators while preserving the charge stored in a capacitor. Report timing errors and
any obstacles so the owner can decide whether to pursue two-way simulation.

- Lane: research · Depends: MC4.1 · Read: MCD5, MCS2, sim-plan.md SD6, engine public APIs
- Owns: docs/measurements/MC4.2.md, docs/measurements/MC4.2/, mcu-plan.md
- Done when: show one RC crossing causing a firmware response on both engines with bounded timing error and no lost state, or document the specific blockers. Submit a go/no-go recommendation to HF3. Shipping feedback requires follow-up tasks.

## Log

2026-12-15 MC0.1 done — Recorded the owner's ATmega328P selection, proposed MCD1–MCD5, MCTC1–MCTC7 and MCQ1–MCQ3. MCS1 is next. HF1 remains open.

2026-12-15 MC0.1 done — Moved MCU ids to MC, added the dispatch graph and split MC1.0, MC1.3 and MC2.0 from existing tasks. MC2.2 joins four inputs. HF1–HF3 remain open.

2026-12-15 MC0.1 done — Added plain-language descriptions for all 15 tasks and three owner decisions, based on a draft by Gemini 4 Neon. Dependencies and approval requirements are unchanged.

2026-12-15 MC0.2 needs-human — Ran the same hand-assembled MCTC3, input-phase, reset and unsupported-operation probes on AVR8js 0.21.1, simavr 13d4ed3, litz-avr 0.17.0, avr8rs 0.1.1 and avr-emulator 0.1.2, outside the workspace (docs/measurements/MC0.2/). MCTC3 matches the hand count on simavr, litz-avr and avr-emulator; AVR8js and avr8rs charge CBI one cycle (period 5). No core models the input synchronizer and none traps every unsupported operation, so MCINV2 and the MCD3 traps belong to the adapter. litz-avr fails deny.toml. Diagnostic timing on a non-reference M1 Max, on battery under load, certifies nothing. Recommends avr-emulator plus an Omnia device layer; HF1 open.

2026-12-18 MC0.2 done (HF1 signed) — Owner recorded HF1 decision: use `avr-emulator =0.1.2` (BSD-3-Clause, no dependencies) as the CPU with an Omnia-owned ATmega328P device layer in `omnia-mcu` inside the MCD3 worker (with the five MC0.2 conditions: exact version pin, gate unsupported AVRe+ instructions, reset SP to RAMEND, BSD fork contingency, keep GPL-3.0 `simavr` unbundled as reference only); keep `MCQ1`–`MCQ3` defaults (28-pin DIP at fixed 1 MHz, session-only HEX loading in MC2.1, digital preview first); and adopt the `MCK2` worker IPC caps (64 KiB request, 2 MiB binary trace reply). `mcu-plan.md`, `mcu-roadmap.md` and `docs/measurements/MC0.2.md` updated. Unlocks `MC1.0`, `MC1.1` and `MC1.3`.

2026-12-19 MC1.0 done — Created GPUI-free `omnia-mcu` (`omnia-doc`, `omnia-circuit`, `sha2 = "0.10"`, `proptest` dev-dep, `iter_over_hash_type = "deny"`, no `avr-emulator`) with shared contracts in `src/types.rs` (`MCD1`–`MCD4`, `MCK1`, `MCK2`, `MCINV1`, `MCINV2`, `HF1`), stub boundaries in `src/{image,topology,protocol}.rs` returning typed unimplemented/bounds errors, consumer integration and property tests in `tests/contracts.rs`, and added `"omnia-mcu"` to the `INV12` check in `xtask/src/main.rs`. Unlocks `MC2.0` and `MC2.1` (and `MC1.2` once `MC1.1` lands).
