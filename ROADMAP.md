# Omnia project roadmap

Omnia is a desktop application for building electronic schematics and simulating circuits, written in Rust with GPUI. This roadmap describes how the whole product becomes usable. The [canvas roadmap](docs/plans/canvas-roadmap.md) provides the detailed implementation tasks beneath it, the [wiring roadmap](docs/plans/wiring-roadmap.md) covers wire behaviour, the [UI plan](docs/plans/ui-plan.md) and [roadmap](docs/plans/ui-roadmap.md) cover the application shell, the [parts plan](docs/plans/parts-plan.md) and [roadmap](docs/plans/parts-roadmap.md) cover component definitions, `.opart`/`.olib` containers and simulation model bindings, and the [simulation plan](docs/plans/sim-plan.md) and [roadmap](docs/plans/sim-roadmap.md) cover ERC, engines (`ngspice` and `RIS-C`), and virtual instruments. The [agent-control plan](docs/plans/mcp-plan.md) and its [roadmap](docs/plans/mcp-roadmap.md) describe how agents and scripts drive Omnia through the same document commands as the editor; that surface serves the stages below and adds no product scope of its own. The [circuit-context plan](docs/plans/context-plan.md) and its [roadmap](docs/plans/context-roadmap.md) describe the derived circuit model (named nets, pin-to-net bindings, findings, recognised structure and budgeted views) that agents, the app and simulation lowering read. The [plugin plan](docs/plans/plugin-plan.md) and its [roadmap](docs/plans/plugin-roadmap.md) specify the plugin and workbench extension system (declarative bundles, sandboxed Wasm plugins, and out-of-process sidecar workbenches) as a candidate post-baseline addition.

This is an outcome-based roadmap, not a schedule. Stages can overlap, but a stage is complete only when its exit criteria are demonstrated. The first-release scope below is a proposed baseline; open product decisions are recorded at the end.

## First-release destination

A user can create a circuit from supported components, connect and edit it, save it, reopen it, run a supported simulation, and inspect useful results. Errors explain what needs fixing, and failures preserve the user's work.

The first release should prove this complete workflow on a small, documented set of circuits before expanding the component library or analysis types.

## Where the project stands

The workspace comprises 15 Rust crates covering the desktop shell (`omnia-app`), GPU-accelerated canvas (`omnia-canvas`), GPUI-free document model (`omnia-doc`), derived circuit context (`omnia-circuit`), component definitions and `.opart`/`.olib` containers (`omnia-parts`), IEEE/IEC symbols (`omnia-symbols`), Graphite/Gray design tokens (`omnia-theme`), dual-engine simulation (`omnia-sim`, `omnia-sim-ngspice`, `omnia-ngspice-worker`, `omnia-sim-risc`), agent operations and CLI (`omnia-agent`, `omnia-cli`), plugins (`omnia-plugin`), and benchmarks (`omnia-bench`).

Stages 1 through 4 have passed their required Orion reference performance gates and sign-offs (`docs/canvas-report.md`, `docs/wiring-report.md`, `docs/ui-report.md`, `S4.4`/`HS4`, and `U5.6`/`UH4`, closing `RC2`). Stage 5 (*Prepare and validate a release*) is active in [docs/release-plan.md](docs/release-plan.md), tracking the remaining `0.1.0` checklist items (`RC3`–`RC12`) for golden baselines, clean-install verification across Windows, Linux, and macOS, and final publication.

## 1. Establish the technical foundation

**User outcome:** the application can display and navigate a representative schematic reliably.

Bring together the app shell, GPUI rendering, document model, symbols, theme, and benchmark harness. Establish performance and correctness evidence on the reference hardware.

**Ready when:** representative sheets render correctly, navigation meets the agreed budgets, document round trips preserve data, and the relevant canvas gates are accepted.

**Detailed work:** foundation, navigation, rendering, text, and document tasks in the [canvas roadmap](docs/plans/canvas-roadmap.md).

## 2. Deliver a usable schematic editor

**User outcome:** a user can build, change, save, and reopen a circuit through the desktop interface.

Connect component selection, placement, selection, movement, rotation, deletion, undo/redo, wiring, labels, and file actions. The application UI owns menus, toolbars, dialogs, and workspace controls; the canvas owns direct sheet interaction. Both operate on the same document model.

**Ready when:** a user can build an agreed example circuit without developer commands, edit it with predictable wire behavior, undo mistakes, and reopen it with its circuit data intact. File errors and unsaved changes have defined behavior.

**Detailed work:** editing and final integration in the [canvas roadmap](docs/plans/canvas-roadmap.md), wire behavior in the [wiring roadmap](docs/plans/wiring-roadmap.md), component definitions, `.opart`/`.olib` containers and deduplicated `.omnia` part embedding in the [parts plan](docs/plans/parts-plan.md) and [parts roadmap](docs/plans/parts-roadmap.md), and workspace shell, menus, file lifecycle, and edit integration in the [UI plan](docs/plans/ui-plan.md) and [UI roadmap](docs/plans/ui-roadmap.md). Product file flows and full library browsing build on top of that schema.

## 3. Complete the simulation workflow

**User outcome:** a user can simulate the circuit they drew and understand the result.

Define the connection between schematic components and simulation models, circuit validation, netlist generation, engine execution, cancellation, diagnostics, and result data. Add the UI for choosing an analysis, running it, and inspecting measurements or plots.

**Ready when:** an agreed set of reference circuits produces results within documented tolerances; invalid circuits give actionable diagnostics; a failed or cancelled run leaves the editor usable and the document intact.

**Detailed work:** ERC, netlist lowering, dual simulation engines (`ngspice` + `Reid-Engineered/RIS-C`), analog models, live streaming, virtual instruments (`XSC1`, `XMM1`, `XBP1`, Results dock), and agent simulation tools in the [simulation plan](docs/plans/sim-plan.md) and [simulation roadmap](docs/plans/sim-roadmap.md). Owner decisions (2026-11-23): both engines in parallel from Milestone S1, full analog core (`OP`, `TRAN`, `AC`, `DC`), passives/sources/diode/BJT/MOSFET/op-amp models, and Oscilloscope + Multimeter + Bode Plotter + Results panel in v1. Component definitions, pin roles, typed parameters and embedded model bindings (the definitions and bindings the simulator lowers) are specified in the [parts plan](docs/plans/parts-plan.md) (`PD1`–`PD11`) and [parts roadmap](docs/plans/parts-roadmap.md); lowering to solver input belongs to the simulation plan.

The [electrical accuracy plan](docs/plans/accuracy-plan.md) and [implementation roadmap](docs/plans/accuracy-roadmap.md) extend Stage 3 verification with independent calculations, conservation checks, fault injection and end-to-end instrument tests. Model validation uses published measurements and datasheets. Building physical circuits is optional.

## 4. Complete the desktop experience

**User outcome:** a new user can find their work, learn the basic workflow, and recover from ordinary mistakes.

Integrate Home and first-boot screens, project/file navigation, settings, keyboard shortcuts, instruments and results, help, and recovery behavior. Use the existing mockups as design inputs and verify their flows against the working application. Address accessibility throughout implementation.

**Ready when:** a new user can complete the first-release workflow from launch; loading, empty, error, and recovery states are covered; keyboard access and readability are checked.

**Detailed work:** application UI, Home, first-boot, file lifecycle, preferences, theme switching, recovery, and accessibility in the [UI plan](docs/plans/ui-plan.md) and [UI roadmap](docs/plans/ui-roadmap.md). This work can proceed alongside editor and simulation development.

## 5. Prepare and validate a release

**User outcome:** users can install Omnia and complete its documented workflow on supported machines.

Choose supported platforms, package the app and simulation dependencies, validate real circuits, verify licenses, and provide setup instructions, examples, and a way to report issues. Define versioning, compatibility, and distribution/update behavior.

**Ready when:** a clean installation works on each supported platform, the reference circuits and file compatibility checks pass, required performance gates are accepted, and known limitations are documented.

**Planning needed:** a release checklist with concrete platform, packaging, and validation ownership.

**Release plan:** the [release plan](docs/release-plan.md) holds the checklist (`RC1`–`RC12`), the platform matrix, the package layouts (`.msi`, `.dmg`, `.zip`, `.tar.gz`), the release workflow, the reference circuits, clean-install verification, known limitations, LGPLv2.1 §6 replacement and issue reporting. All owner decisions (`RQ1`–`RQ6`) were answered on 2026-12-09 (`0.1.0`; Windows 10/11 x86_64 `.msi`+`.zip`, Linux x86_64 Wayland+Vulkan `.tar.gz`, macOS 13.0+ Apple silicon & Intel `.dmg`+`.tar.gz`; `THIRD_PARTY-RUST.txt` generated from `Cargo.lock`). Stage 5 remains open until the remaining checklist items (`RC3`–`RC12`) close with evidence.

The [end-to-end verification plan](docs/plans/e2e-plan.md) and [implementation roadmap](docs/plans/e2e-roadmap.md) add real-shell action completeness sweeps, seeded anti-hardcoding user journeys, fault-injection proofs, and hardened Windows packaged E2E checks across the assembled application.

## 6. Grow from a reliable baseline

Use feedback from the first complete workflow to prioritize broader component/model coverage, additional analyses, instruments, and productivity improvements. These are candidates, not committed scope. Give each selected addition its own outcome and acceptance criteria.

The [plugin plan](docs/plans/plugin-plan.md) and [plugin roadmap](docs/plans/plugin-roadmap.md) define one such candidate post-baseline addition: Level 0 declarative content bundles, Level 1 sandboxed Wasm tools/ERC/exporters and 2D workbenches, and Level 2 out-of-process sidecar workbenches (targeting `Reid-Engineered/Spectare`).

The [MCU plan](docs/plans/mcu-plan.md) and [implementation roadmap](docs/plans/mcu-roadmap.md) propose ATmega328P support. The first end-to-end test runs firmware that reads a wired input and echoes it on another pin. Analog replay and feedback have separate acceptance criteria.

After `0.1.0`, Milestone S6 of the [simulation roadmap](docs/plans/sim-roadmap.md) proposes explaining why a simulation failed to converge and, if a trial on failing circuits supports it, retrying within fixed limits. Results that depend on relaxed solver settings stay marked as approximate.

## Decisions still open

*(All initial product decisions below have now been answered and recorded with dates.)*

- Which operating systems are supported at launch?
  *(Answered by the owner on 2026-12-08 and 2026-12-09 in [docs/release-plan.md](docs/release-plan.md) `RQ1`: Windows 10/11 x86_64, Linux x86_64 Wayland + Vulkan (Wayland-only in v1), and macOS 13.0+ on both Apple silicon `arm64` and Intel `x86_64`.)*
- Does the initial file experience use standalone documents or a project container?
  *(Default kept at UH0, 2026-11-23, in [ui-plan.md](docs/plans/ui-plan.md) `UQ3`: standalone `.omnia` files, one sheet each; Home's "Projects" are folders.)*
- What autosave, crash recovery, and file compatibility guarantees are required?
  *(Default kept at UH0, 2026-11-23, in [ui-plan.md](docs/plans/ui-plan.md) `UQ5`, `UD8`, `UD9`: autosave recovery copies are on by default every 60 s. Stage 5 versioning and file compatibility answered 2026-12-09 in [docs/release-plan.md](docs/release-plan.md) `RQ5`: initial release `0.1.0`; every release opens `.omnia` files saved by earlier releases, currently format versions 2, 3 and 4, with format changes called out in release notes.)*

*(Answered 2026-11-23 in [sim-plan.md](docs/plans/sim-plan.md) `SD1`–`SD4`: both `ngspice` and `RIS-C` build in parallel from S1; v1 covers `OP`, `TRAN`, `AC`, `DC`, analog core passives/sources/semiconductors/op-amp, and Oscilloscope, Multimeter, Bode Plotter, and Results panel; finer defaults `SQ1`–`SQ10` await `HS1`.)*

## How to maintain this roadmap

Keep product outcomes here and technical task status in the implementation roadmaps. Link new UI, simulation, file lifecycle, and release plans here as they are written. Mark a stage complete with links to its acceptance evidence, not merely because its tasks have been implemented. Revise the proposed first-release scope when the open decisions are resolved; avoid attaching dates until scope and dependencies support them.
