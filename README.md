# Omnia

Schematic capture and simulation, in the spirit of Multisim, rebuilt for today. The app is being written in Rust with GPUI.
This repository holds the Rust workspace (`crates/`: app shell, canvas, document model, symbols, theme and benchmarks) alongside the design work: FigCraft mockups, brand assets and the generators that build them.

![Workspace · Graphite](https://github.com/Reid-Engineered/omnia/raw/main/design/mockups/workspace-graphite.png)

## Contents

See the [project roadmap](ROADMAP.md) for the overall path from the technical foundation to a usable schematic and simulation application.

| Path | What it is |
| --- | --- |
| `crates/`, `xtask/` | The Rust workspace and its build tasks (`cargo xtask tokens`, `cargo xtask symbols`) |
| `AGENTS.md` | Standards and operating rules for contributors and agents (`CLAUDE.md` imports it) |
| `ROADMAP.md` | Product roadmap |
| `canvas-plan.md`, `canvas-roadmap.md` | Canvas technical plan and task list |
| `canvas-plan-prompt.md` | Original planning brief for the infinite-canvas workspace |
| `docs/` | Measurements, spike results and reference notes; `docs/release-plan.md` is the stage 5 release plan |
| `examples/` | Example circuits (`examples/circuits/`) and plugin examples (`examples/plugins/`) |
| [`skills/omnia-component/`](skills/omnia-component/SKILL.md) | Give this folder to an agent to build an `.opart` from a datasheet or exact part number |
| `scripts/` | The `libngspice` build and audit, release packaging and release smoke tests |
| `.github/wiki/` | Generator for the GitHub wiki, a read-only status view of the roadmaps rebuilt on each push to `main` |
| `design/omnia.figcraft` | FigCraft document: Workspace, Home and First boot screens in the Graphite and Gray themes, the Mark component, and the logo and wordmark boards. Also the source of the theme tokens |
| `design/mockups/` | Screen exports (Workspace, Home, First boot in both themes) |
| `design/boards/` | Logo and wordmark board exports |
| `design/build-omnia.mjs` | Generates the screens (the FigCraft command script) |
| `design/build-logo-*.mjs`, `design/build-wordmark*.mjs`, `design/build-brand-svg.mjs` | Generate the logo boards, the wordmark boards and the brand SVGs |
| `design/symbols.mjs` | Loads the vendored schematic symbols and icons and places them as vector paths |
| `brand/` | The Omnia mark, the globe-O wordmark (Asimovian) and app icons as SVG |
| `vendor/` | Third-party symbols, icons and fonts; see `THIRD_PARTY.md` |

## Installing and running

Release packages (`0.1.0`) are built by [`.github/workflows/release.yml`](https://github.com/Reid-Engineered/omnia/blob/main/.github/workflows/release.yml)
for Windows 10/11 x86_64 (`.msi` installer and portable `.zip`), Linux x86_64 Wayland + Vulkan
(`.tar.gz`), and macOS 13.0+ on both Apple silicon (`arm64`) and Intel (`x86_64`) (`.dmg` with
`Omnia.app` and portable `.tar.gz`). Release validation status is tracked in the
[release plan](https://github.com/Reid-Engineered/omnia/blob/main/docs/release-plan.md). Read the
[quick start (`QUICKSTART.md`)](https://github.com/Reid-Engineered/omnia/blob/main/docs/release/QUICKSTART.md)
before installing to verify download checksums; each package also carries `QUICKSTART.md`,
`THIRD_PARTY-RUST.txt`, the bundled ngspice engine and
instructions for replacing `libngspice` under the LGPL v2.1, section 6.

To build and run from source with the pinned toolchain (`rust-toolchain.toml`):

```sh
cargo build --release --locked -p omnia-app -p omnia-cli -p omnia-ngspice-worker
target/release/omnia-app examples/circuits/rc-lowpass.omnia
```

The `ngspice` engine also needs a `libngspice` built by `scripts/build-ngspice.sh` (Linux, macOS)
or `scripts/build-ngspice.ps1` (Windows), found beside `omnia-ngspice-worker` or named by
`OMNIA_NGSPICE_LIB`; the `RIS-C` engine needs nothing else. `scripts/package-release.sh` and
`scripts/package-release.ps1` build the release packages (`.msi`, `.dmg`, `.zip`, `.tar.gz`) and,
with `--smoke-test` / `-SmokeTest`, verify them in a clean temporary directory.

## Example circuits

[`examples/circuits/`](https://github.com/Reid-Engineered/omnia/blob/main/examples/circuits/README.md) holds the circuits shipped in release
packages (as `examples/` there): a resistor bridge (`DC OP`), an RC low-pass filter (`AC Sweep`,
−3 dB at 1 kHz) and a Wien bridge oscillator (`Transient`, about 720 Hz). Each is checked on every
pull request on both engines.

## Known limitations

The [release plan](https://github.com/Reid-Engineered/omnia/blob/main/docs/release-plan.md#9-known-v1-limitations) lists them. Among them: the
Multimeter's current and resistance modes are not populated yet, the Linux build opens windows on
Wayland only, and `0.1.0` packages are unsigned (macOS Gatekeeper and Windows SmartScreen show
warnings).

Report problems with the [bug report form](https://github.com/Reid-Engineered/omnia/issues/new/choose).

## Rebuilding the design files

```sh
cd design
npm install
node build-omnia.mjs          # writes capture4.json
figcraft-cli run --in <base>.figcraft --out omnia.figcraft capture4.json   # base = a file with the Theme tokens and the Mark component
node build-brand-svg.mjs      # rewrites ../brand/*.svg
```

## Design

- The themes are Graphite (dark) and Gray (light). Every colour comes from a design token.
- The UI is set in Inter, with values and designators in Source Code Pro. The wordmark is outlined Asimovian with the Lissajous globe as its O.
- Schematic symbols come from Chris Pikul's electronic-symbols (IEEE and IEC); UI icons come from Tabler Icons.
- The sidebar appears only on the Home screen. The workspace has a menu bar, toolbars, a full-width sheet and an instruments strip.
- Simulators: ngspice is bundled; RIS-C (a Rust SPICE engine) is available as a preview.

## Licences

The code in this repository is licensed under the [Apache License, Version 2.0](LICENSE); see
[NOTICE](NOTICE) for attribution. The "Omnia" name, the wordmark, the mark, the app icons and other
brand assets are trademarks of Reid-Engineered and are **not** covered by that licence — see
[BRAND.md](BRAND.md).

Third-party assets keep their own licences — see [THIRD_PARTY.md](THIRD_PARTY.md) (schematic
symbols, icons, fonts, ngspice, `RIS-C`, the adapted GPUI input example and bundled SPICE models);
compiled Rust crate licence notices are generated from `Cargo.lock` by
[scripts/generate-rust-notices.py](scripts/generate-rust-notices.py) and shipped in every release
package as `THIRD_PARTY-RUST.txt`.
