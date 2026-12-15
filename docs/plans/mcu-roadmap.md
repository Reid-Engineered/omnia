# MCU implementation roadmap

Stage 6 proposal for the [MCU plan](mcu-plan.md). Follow [AGENTS.md](AGENTS.md)
for each task. Read the plan and its linked contracts before starting. Each task
owns its status and log entry here and any required corrections to the plan.
Use one PR per task. Stop at each HF checkpoint until the owner records a decision.
A failed feasibility study can close with evidence but cannot authorize dependent work.

## Human checkpoints

| ID | When | Owner review |
| --- | --- | --- |
| HF1 | F0.2 | Approve FQ1–FQ3, proposed limits, emulator licence, scope and execution isolation before implementation. |
| HF2 | F2.4 | Review the live digital demo, supported subset, packaging and Orion evidence before preview release or expansion. |
| HF3 | F4.2 | Decide whether solver evidence justifies a separate closed-loop implementation plan. |

---

## Milestone F0 — Establish feasibility

### F0.1 Write the MCU proposal · done
- Lane: docs · Depends: none · Read: ROADMAP.md Stage 6, sim-plan.md §1, parts-plan.md PD5, PD11, context-plan.md CD13, plugin-plan.md ED5
- Owns: mcu-plan.md, mcu-roadmap.md, ROADMAP.md, AGENTS.md, .github/wiki/build_wiki.py source lists
- Done when: the target, defaults, evidence and independent delivery boundaries are recorded and the roadmap parses.

### F0.2 Compare AVR implementations and review the scope · todo → HF1
- Lane: research · Depends: F0.1 · Read: FD1–FD4, FS1, THIRD_PARTY.md, deny.toml, docs/release-plan.md
- Owns: docs/measurements/F0.2.md, docs/measurements/F0.2/, mcu-plan.md, THIRD_PARTY.md
- Do: run the same hand-assembled FTC3 and input latency probes against candidates outside the shipping build. Include a licence and maintenance comparison, IPC limits, supported OS matrix, reset assumptions, input phase and unsupported-operation tests.
- Done when: publish reproducible traces, candidate gaps and a recommendation. Set needs-human for HF1. A lack of a viable core blocks implementation.

## Milestone F1 — Place and connect the part

### F1.1 Add the DIP symbol and definition · todo
- Lane: parts · Depends: F0.2, P2.4, S1.1, U4.2 · Read: FD1, parts-plan.md PD3, PD5, PD11, canvas-plan.md K2, K7, ui-plan.md UD17
- Owns: crates/omnia-symbols/, library/parts/mcu/, crates/omnia-parts/, crates/omnia-app/src/parts/picker.rs, crates/omnia-app/assets/ symbol thumbnails, THIRD_PARTY.md
- Do: add original geometry, generated catalog entries, placement and search. Verify the physical pin table independently of the generated data. If legible spacing needs a change to the compiler or canvas, record that prerequisite before changing those lanes.
- Done when: FTC1, symbol and parts generator checks, picker coverage, unchanged stress fingerprints and Windows golden checks pass. The picker explains the schematic-only limit.

### F1.2 Validate the digital topology · todo
- Lane: circuit · Depends: F1.1, C1.9, S1.3 · Read: FD1, FD4, context-plan.md CD18, sim-plan.md SD8, SD10
- Owns: crates/omnia-mcu/ topology and profile modules, tests, workspace Cargo.toml and Cargo.lock, xtask/src/main.rs GPUI dependency check
- Done when: FTC5 passes. Reject spoofed names, mismatched definitions and stale bindings. Reversing insertion order preserves pin mappings and diagnostics. Ordinary analog tests remain unchanged.

## Milestone F2 — Run and inspect firmware

### F2.1 Validate firmware images · todo
- Lane: firmware · Depends: F1.2 · Read: FD2, FK1, HF1 evidence
- Owns: crates/omnia-mcu/ image module and loader tests
- Done when: FTC2 passes, including boundary writes at the last flash byte, truncated records and address overflow. Arbitrary bytes cannot panic or exceed FK1.

### F2.2 Implement a bounded digital runner · todo
- Lane: runtime · Depends: F2.1 · Read: FD3, FD4, HF1 evidence, sim-plan.md SINV1, SINV3
- Owns: crates/omnia-mcu/ core adapter, protocol, scheduler and tests, crates/omnia-mcu-worker/, workspace Cargo.toml and Cargo.lock, THIRD_PARTY.md, tests/mcu/
- Do: add the approved core, peer-checked IPC, input sampling, pause, cancellation and typed faults. Check in original fixture source, build recipe, exact images and independent expected events.
- Done when: FTC3, FTC4, worker cases of FTC6 and FINV1–FINV2 pass headlessly. Repeat across supported platforms. Trap unsupported I/O and invalid opcodes with PC and cycle.

### F2.3 Integrate the digital workflow · todo
- Lane: app · Depends: F2.2, S3.1, S3.5 · Read: FD2–FD4, ui-plan.md UD8, sim-plan.md SQ7
- Owns: crates/omnia-app/src/{parts,sim,panels,dialogs}/, crates/omnia-app/src/{workspace,actions}.rs, crates/omnia-app/tests/, crates/omnia-theme/ tokens if needed, examples/mcu/
- Done when: the opening demo works by keyboard and mouse. FTC2–FTC6 pass end to end, including replacing an image, closing and reopening, stale runs, CSV and recovery after worker failure. Check both themes and use self-ending GUI runs.

### F2.4 Package and review the preview · todo → HF2
- Lane: release · Depends: F2.3 · Read: FD3, docs/release-plan.md, canvas-plan.md §2.1, sim-plan.md budgets
- Owns: release packaging scripts, .github/workflows/ release and CI steps, docs/release-plan.md, docs/mcu.md, docs/measurements/F2.4.md, docs/measurements/F2.4/, crates/omnia-bench/ MCU cases, THIRD_PARTY.md
- Done when: verify offline clean installs, notices, worker restrictions and missing-worker recovery on each supported platform. Publish coverage, fixture hashes, trace memory, cancellation and editor responsiveness under load. Freeze workload and limits before timing. Only Orion certifies budgets. Submit evidence to HF2.

## Milestone F3 — Extend device coverage

### F3.1 Timer compare and interrupts · todo
- Lane: runtime · Depends: F2.4 · Read: FD3, FD5, device timer and interrupt chapters
- Owns: crates/omnia-mcu/ timer and interrupt modules, tests/mcu/timer/, docs/mcu.md
- Done when: an independently calculated compare interval, vector entry, return and masked interrupt case match exact cycles.

### F3.2 PWM and UART transmit · todo
- Lane: runtime · Depends: F3.1 · Read: FD5, device waveform generation and USART chapters
- Owns: crates/omnia-mcu/ peripheral modules, tests/mcu/serial/ and tests/mcu/pwm/, docs/mcu.md
- Done when: verify pin override and release, PWM period and high time, and the ordered start, data and stop bits of a known byte against independent traces.

## Milestone F4 — Couple to analog simulation

### F4.1 Replay output edges into a passive load · todo
- Lane: simulation · Depends: F2.4, S2.3 · Read: FD5, FTC7, sim-plan.md SD6–SD8, SINV8
- Owns: crates/omnia-sim/ replay lowering and tests, crates/omnia-sim-{ngspice,risc}/ adapters and tests, crates/omnia-app/src/sim/ replay controls, docs/mcu.md, sim-plan.md replay contract
- Done when: both engines pass FTC7 under predeclared tolerances, including initial state and breakpoints. Unsupported topologies fail before launch. Users can distinguish replay from feedback. Ordinary analog parity stays green.

### F4.2 Prove or reject closed-loop feasibility · todo → HF3
- Lane: research · Depends: F4.1 · Read: FD5, FS2, sim-plan.md SD6, engine public APIs
- Owns: docs/measurements/F4.2.md, docs/measurements/F4.2/, mcu-plan.md
- Done when: show one RC crossing causing a firmware response on both engines with bounded timing error and no lost state, or document the specific blockers. Submit a go/no-go recommendation to HF3. Shipping feedback requires follow-up tasks.

## Log

2026-12-15 F0.1 done — Recorded the owner's ATmega328P selection, proposed FD1–FD5, FTC1–FTC7 and FQ1–FQ3. FS1 is next. HF1 remains open.
