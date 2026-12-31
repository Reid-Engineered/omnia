<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/Reid-Engineered/omnia/main/brand/omnia-wordmark-white.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/Reid-Engineered/omnia/main/brand/omnia-wordmark-black.svg">
    <img alt="Omnia" src="https://raw.githubusercontent.com/Reid-Engineered/omnia/main/brand/omnia-wordmark-black.svg" width="240">
  </picture>

  <p><strong>Fast, native schematic capture and circuit simulation — built in Rust with GPUI.</strong></p>

  <p>
    <a href="https://github.com/Reid-Engineered/omnia/releases"><img alt="Release" src="https://img.shields.io/github/v/release/Reid-Engineered/omnia?include_prereleases&label=release&style=flat-square"></a>
    <a href="LICENSE"><img alt="License: Apache-2.0" src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square"></a>
    <img alt="Rust 1.98.1" src="https://img.shields.io/badge/rust-1.98.1-orange?style=flat-square">
  </p>

  <p>
    <a href="#download--install">Download</a> ·
    <a href="#highlights">Highlights</a> ·
    <a href="#example-circuits">Examples</a> ·
    <a href="#building-from-source">Build from source</a> ·
    <a href="https://github.com/Reid-Engineered/omnia/blob/main/docs/release/QUICKSTART.md">Quick start</a> ·
    <a href="https://github.com/Reid-Engineered/omnia/blob/main/ROADMAP.md">Roadmap</a>
  </p>
</div>

<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/Reid-Engineered/omnia/main/design/mockups/workspace-graphite.png">
  <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/Reid-Engineered/omnia/main/design/mockups/workspace-gray.png">
  <img alt="Omnia workspace" src="https://raw.githubusercontent.com/Reid-Engineered/omnia/main/design/mockups/workspace-graphite.png" width="100%">
</picture>

> Omnia is a desktop schematic editor and analog circuit simulator in the spirit of Multisim, written in Rust with GPUI. Draw circuits on a GPU-accelerated infinite canvas, run ERC, simulate with bundled `ngspice` or `RIS-C`, and inspect waveforms on virtual bench instruments — or drive the exact same document and simulation engine from the CLI.

---

## Highlights

- **GPU-accelerated schematic canvas** — deterministic orthogonal wire routing with terminal-departure awareness, pin/junction snapping, live conflict previews, IEEE & IEC symbols, full undo/redo, and autosave crash recovery.
- **Dual simulation engines** — ships with an isolated, replaceable `ngspice` worker (default) alongside [`RIS-C`](https://github.com/Reid-Engineered/RIS-C) (Rust SPICE engine, preview), supporting `DC OP`, `Transient`, `AC Sweep`, and `DC Sweep`.
- **Virtual bench instruments & ERC** — floating **Oscilloscope** (`XSC1`), **Multimeter** (`XMM1`, covering DC/AC voltage, DC/AC current, and resistance), **Bode Plotter** (`XBP1`), a docked **Results** panel, and live electrical rules checking before every run.
- **Built-in parts library & searchable component browser** — 550 built-in components in 24 families, 520 of them added as original CC0-1.0 definitions: passives, diodes, LEDs, bipolar, MOSFET and JFET transistors, thyristors, op-amps, comparators, linear and switching regulators, 555 timers, logic gates, optocouplers, sensors, switches, relays, transformers, motor and gate drivers, batteries and connectors. 524 of them simulate, and every modelled part is run in a small test circuit on both `ngspice` and `RIS-C`; the models are generic, not vendor models. Browse and filter by keyword, family and simulation model (`Place > Browse Components…` or `Ctrl+Shift+P`), build custom `.opart` parts with the **Create component** wizard, or use the portable [`omnia-component`](https://github.com/Reid-Engineered/omnia/blob/main/skills/omnia-component/SKILL.md) agent skill. Definitions are stored, deduplicated, in standalone `.omnia` files. 26 of the parts are [LibrePCB-sourced discrete variants](docs/librepcb-parts.md).
- **CLI & agent automation** — `omnia` exposes the same validated document, circuit-context, ERC, and simulation commands for scripts and coding agents, as a JSON-lines session (`omnia serve`) or an MCP server (`omnia mcp`).
- **Graphite & Gray themes** — token-driven dark and light themes set in Inter, Source Code Pro and Chakra Petch.

---

## Download & install

Prebuilt packages (`0.1.0`) are published on [GitHub Releases](https://github.com/Reid-Engineered/omnia/releases) via [`.github/workflows/release.yml`](https://github.com/Reid-Engineered/omnia/blob/main/.github/workflows/release.yml):

| Platform | Requirements | Packages |
| --- | --- | --- |
| **Windows** (`x86_64`) | Windows 10 / 11 | `.msi` installer · portable `.zip` |
| **macOS** (Apple silicon `arm64`) | macOS 13.0 Ventura or later | `.dmg` (`Omnia.app`) · portable `.tar.gz` |
| **macOS** (Intel `x86_64`) | macOS 13.0 Ventura or later | `.dmg` (`Omnia.app`) · portable `.tar.gz` |
| **Linux** (`x86_64`) | Wayland + Vulkan (`ubuntu-latest` glibc baseline) | portable `.tar.gz` |

Every package includes `omnia-app`, the `omnia` CLI, the bundled `ngspice` engine (with LGPL v2.1 §6 replacement instructions and source), curated example circuits, [`QUICKSTART.md`](https://github.com/Reid-Engineered/omnia/blob/main/docs/release/QUICKSTART.md), and generated Rust dependency notices (`THIRD_PARTY-RUST.txt`). Release validation status is tracked in the [release plan](https://github.com/Reid-Engineered/omnia/blob/main/docs/release-plan.md).

> **Note for `0.1.0`:** Packages are unsigned (SHA-256 checksums are provided in `SHA256SUMS.txt`). Windows SmartScreen and macOS Gatekeeper will prompt on first launch — see [`QUICKSTART.md`](https://github.com/Reid-Engineered/omnia/blob/main/docs/release/QUICKSTART.md) for checksum verification and first-launch steps.

---

## Example circuits

Curated circuits in [`examples/circuits/`](https://github.com/Reid-Engineered/omnia/blob/main/examples/circuits/README.md) ship inside every release package (as `examples/` there) and are verified on both `ngspice` and `RIS-C` on every pull request:

| Circuit | Analysis | What it verifies |
| --- | --- | --- |
| `resistor-bridge.omnia` | `DC OP` | Voltage divider operating point (`vdiv = 6.667 V`, also used by the first-boot self-test) |
| `rc-lowpass.omnia` | `AC Sweep` | −3 dB cutoff at `1 kHz` (`1 kΩ`, `159.15 nF`) |
| `wien-bridge-oscillator.omnia` | `Transient` | Steady ~`720 Hz` op-amp oscillation with `XSC1` Oscilloscope attached |

---

## Building from source

Omnia pins its Rust toolchain in [`rust-toolchain.toml`](https://github.com/Reid-Engineered/omnia/blob/main/rust-toolchain.toml) (`1.98.1`, edition 2024).

```sh
git clone https://github.com/Reid-Engineered/omnia.git
cd omnia
python3 scripts/install-git-hooks.py
cargo build --release --locked -p omnia-app -p omnia-cli -p omnia-ngspice-worker
./target/release/omnia-app examples/circuits/rc-lowpass.omnia
```

- **Simulation engines:** `RIS-C` works out of the box. For `ngspice`, build the shared library once with `scripts/build-ngspice.sh` (Linux/macOS) or `scripts/build-ngspice.ps1` (Windows), placed beside `omnia-ngspice-worker` or pointed to by `OMNIA_NGSPICE_LIB`.
- **Release packages & smoke tests:** run `scripts/package-release.sh --smoke-test` (Linux/macOS) or `scripts/package-release.ps1 -SmokeTest` (Windows).
- **Command line:** run `omnia help`, drive a JSON-lines session with `omnia serve --root examples/circuits`, or connect an MCP client to `omnia mcp --root examples/circuits`.

---

## Known `0.1.0` limitations

Full details live in the [release plan](https://github.com/Reid-Engineered/omnia/blob/main/docs/release-plan.md#9-known-v1-limitations):

- **Linux display backend:** Wayland + Vulkan only in `0.1.0` (no X11 window backend).
- **Unsigned packages & no auto-updater:** verify downloads against `SHA256SUMS.txt`.
- **`RIS-C` engine:** included as a preview alongside the default `ngspice` engine.

Found a bug? Use the [bug report form](https://github.com/Reid-Engineered/omnia/issues/new/choose).

---

## Architecture & repository layout

<details>
<summary><strong>Rust workspace crates (15 crates) &amp; repository directories</strong></summary>

### Workspace (`crates/`)

| Crate | Role |
| --- | --- |
| `omnia-app` | Desktop application shell: Home, first-boot, menus, toolbars, inspectors, instruments, file lifecycle |
| `omnia-canvas` | GPU-accelerated schematic viewport, pan/zoom, hit-testing, overlays, and orthogonal wiring |
| `omnia-doc` | GPUI-free schematic document model, commands, undo/redo, connectivity, and `.omnia` persistence |
| `omnia-circuit` | Derived circuit graph: named nets, pin bindings, ERC-ready findings, and budgeted context views |
| `omnia-parts` | Built-in component definitions, `.opart`/`.olib` containers, and SPICE model bindings |
| `omnia-symbols` | IEEE/IEC schematic symbol geometry and pin metadata |
| `omnia-theme` | Design tokens for Graphite (dark) and Gray (light) themes |
| `omnia-sim` | Simulation core: ERC, netlist lowering, analysis configuration, and shared result types |
| `omnia-sim-ngspice` | Client for the out-of-process `ngspice` engine |
| `omnia-ngspice-worker` | Isolated worker executable that dynamically loads `libngspice` at runtime |
| `omnia-sim-risc` | Adapter for the `RIS-C` Rust SPICE solver |
| `omnia-agent` | Validated agent and scripting operations over the document and simulator, shared by `omnia serve` and `omnia mcp` |
| `omnia-cli` | `omnia` command-line tool (`omnia call`, `omnia serve` JSON-lines session, `omnia mcp` MCP server, `omnia plugin`, `omnia version`) |
| `omnia-plugin` | Declarative bundles and plugin extension foundation |
| `omnia-bench` | Frame-timing, allocation, and scene-count benchmark harness |

### Top-level directories

| Path | What it is |
| --- | --- |
| `crates/`, `xtask/`, `tests/` | Rust workspace, build tasks (`cargo xtask tokens`, `symbols`, `parts`), golden/wiring/sim suites |
| `examples/` | Curated example circuits (`examples/circuits/`) and plugin examples (`examples/plugins/`) |
| `library/` | Built-in component definitions (`parts/`) and SPICE models (`models/`) |
| [`skills/omnia-component/`](https://github.com/Reid-Engineered/omnia/blob/main/skills/omnia-component/SKILL.md) | Portable agent skill for authoring `.opart` packages from datasheets or part numbers |
| `scripts/` | `libngspice` build & audit scripts, release packagers, Rust notice generator, smoke tests |
| `docs/` | Release plan, `QUICKSTART.md`, technical reports, agent protocol docs, and measurements |
| `brand/`, `design/` | Omnia brand SVGs/icons, FigCraft design sources, and mockup generators |
| `vendor/` | Vendored schematic symbols, Tabler icons, and fonts (see `THIRD_PARTY.md`) |
| `ROADMAP.md`, `AGENTS.md` | Product roadmap and contributor/agent engineering standards (`CLAUDE.md` imports `AGENTS.md`) |

</details>

---

## Contributing & governance

See [`CONTRIBUTING.md`](https://github.com/Reid-Engineered/omnia/blob/main/CONTRIBUTING.md) for local setup and PR expectations, [`AGENTS.md`](https://github.com/Reid-Engineered/omnia/blob/main/AGENTS.md) for engineering standards and invariants, and the [GitHub Wiki](https://github.com/Reid-Engineered/omnia/wiki) for live roadmap status.

Every pull request must pass the workspace checks:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings
cargo test --workspace
cargo deny check
```

---

## Licences & trademarks

- **Code:** [Apache License, Version 2.0](LICENSE) (see [NOTICE](NOTICE) for attribution).
- **Brand:** The "Omnia" name, wordmark, globe-O mark, app icons, and branded design assets are trademarks of Reid-Engineered and are **not** covered by Apache-2.0 — see [BRAND.md](BRAND.md).
- **Third-party assets & dependencies:** Keep their own licences — see [THIRD_PARTY.md](THIRD_PARTY.md) (schematic symbols from Chris Pikul's `electronic-symbols`, Tabler Icons, Inter, Source Code Pro, Chakra Petch, Asimovian, `ngspice`, `RIS-C`, the adapted GPUI input example, and bundled SPICE models). Compiled Rust crate notices are generated from `Cargo.lock` by [`scripts/generate-rust-notices.py`](https://github.com/Reid-Engineered/omnia/blob/main/scripts/generate-rust-notices.py) and shipped in every release package as `THIRD_PARTY-RUST.txt`.
