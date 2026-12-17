# Changelog

All notable changes to Omnia will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed
- Placed parts now take the designator prefix declared by their part definition (a DC voltage source is `V1`, not `X1`), and schematic value labels show the declared unit when the entered value omits it (`10` on a voltage source shows `10V`; the stored value text is unchanged).

## [0.1.0] - TBD

Initial release of Omnia — native schematic capture and circuit simulation written in Rust with GPUI.

### Highlights
- **Schematic editor & infinite canvas:** GPU-accelerated rendering, deterministic orthogonal wiring, pin/junction snapping, IEEE & IEC symbols, undo/redo, and autosave crash recovery.
- **Dual simulation engines:** Bundled, isolated, LGPL v2.1 §6-replaceable `ngspice` worker (default) plus `RIS-C` (preview Rust SPICE engine), covering `DC OP`, `Transient`, `AC Sweep`, and `DC Sweep`.
- **Virtual instruments & ERC:** Floating Oscilloscope (`XSC1`), Multimeter (`XMM1`), Bode Plotter (`XBP1`), docked Results panel, and live electrical rules checking.
- **Standalone `.omnia` format & built-in library:** Deduplicated embedded part definitions across passives, sources, power/ground, diodes, transistors, op-amps, and instruments (reading format versions 2, 3, and 4).
- **File compatibility (`RQ5`):** Every release opens `.omnia` files saved by earlier releases — format versions 2, 3 and 4 in `0.1.0`; any other format version is refused with a typed error, and any format version change is called out in the release notes.
- **CLI & agent automation:** `omnia` command-line tool with a JSON-lines session (`omnia serve`) and an MCP server (`omnia mcp`) over the same validated operations.
- **Cross-platform packaging:** Windows (`x86_64` `.msi` and `.zip`), macOS (`arm64` and `x86_64` `.dmg` with `Omnia.app` and `.tar.gz`), and Linux (`x86_64` Wayland + Vulkan `.tar.gz`), with SHA-256 checksums and generated `THIRD_PARTY-RUST.txt` notices.

### Added
- **Create component** wizard (Tools menu and toolbar): choose a built-in symbol, name and assign pin roles, attach a bundled or file SPICE model, map terminals, review and export a validated `.opart` archive (`U6.4`).
- Portable `omnia-component` skill (`skills/omnia-component/`) for authoring custom `.opart` packages from datasheets or part numbers.
- Four-pin NPN optocoupler symbol in the Analog picker (`PD5`).
- Full Multimeter (`XMM1`) DC/AC current (`V = 0` ammeter) and resistance (`100 µA` de-energized ohmmeter) lowering and ERC guards on both `ngspice` and `RIS-C`, with input-loading controls (`S5.1`).
- Component category part dropdowns in the placement toolbar (`U6.3`), placement glyphs (`U6.1`), and ERC issues popover above the status indicator (`U6.2`).
- Terminal-departure wire routing and Shift-click continuous wiring (`W5.1`–`W5.3`).
- Agent circuit-context `context` operation with pin roles, net kinds, and ground detection (`C2.1`, `C3.1`).
- Optional circuit delta on agent `preview` and `apply`: the circuit change an edit makes, with preview and apply returning identical bytes and large results paged losslessly within one budget (`C2.2`).
- Optional wire hops at crossings (Preferences > Rendering, off by default): a vertical wire bridges a horizontal one it crosses, and selection and hover highlights stop at the hop so the bridge stays visible (`WK11`, `WD13`).
- Preferences: moving keyboard focus scrolls the focused control into view.
- `CONTRIBUTING.md`, `SECURITY.md`, `CHANGELOG.md`, and updated GitHub issue/PR templates.

### Fixed
- The four-pin NPN optocoupler now places with a built-in simulation model (`optocoupler-npn`: LED driving an NPN phototransistor, CTR about 100 %) instead of as an unmodelled part that raised `ERC009` (`PD11`).
- Clicks outside an open dropdown or dialog in the Create component wizard no longer reach the control underneath (`U6.4`).
- Windows builds no longer spawn a console window on launch or during simulation runs.
- Source labels stay clear of symbol bodies and support independent drag and inline editing.
