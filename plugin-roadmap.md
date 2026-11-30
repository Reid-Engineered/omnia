# Omnia plugin system: roadmap for agents

The task list for Omnia's plugin and workbench extension system (Level 0 declarative bundles,
Level 1 sandboxed Wasm Component Model plugins, Level 2 out-of-process sidecar workbenches
targeting `Reid-Engineered/Spectare`, declarative themed UI, retained 2D viewports, and
`omnia-doc` extension patches). The reference for every `E`-prefixed id used here (`EB`, `EK`,
`ED`, `EINV`, `ETC`, `ES`, `EQ`, `HE`) is [plugin-plan.md](plugin-plan.md). Unprefixed ids are in
[canvas-plan.md](canvas-plan.md); `W`, `A`, `U`, `S`, `P` and `C` ids are in
[wiring-plan.md](wiring-plan.md), [mcp-plan.md](mcp-plan.md), [ui-plan.md](ui-plan.md),
[sim-plan.md](sim-plan.md), [parts-plan.md](parts-plan.md) and
[context-plan.md](context-plan.md).

This roadmap runs beside the existing roadmaps. Milestone E0 (spikes) and Milestone E1 (core host
+ Level 0 bundles) have zero `omnia-doc` or GPUI coupling (apart from the `ES2` bench spike) and
can progress independently once `HE0` is signed. Milestone E2 sequences its `omnia-doc` changes
(`E2.1`) strictly after `P2.3`, `C1.9` and `C1.1` (extending `XD7`). Milestones E3 and E4 integrate
into the `omnia-app` shell once `U1.7`, `U2.2`, `U2.4` and `A4.2` land.

## How to work a task

Follow `AGENTS.md`: pick a `todo` task whose dependencies are all `done` (a `needs-human`
dependency is not `done`), branch from current `main` as `task/<id>-<slug>`, set the task to
`doing`, read everything its **Read** line names, edit only what **Owns** lists, run the standard
checks and **Done when** checks, update the status, append one dated log entry at the bottom, get
an independent review, and open one pull request per task.

Statuses: `todo`, `doing`, `done`, `blocked (reason)`, `needs-human`.

## Rules

`AGENTS.md` hard rules and canvas roadmap rules 1 to 12 apply, with branch names
`task/<id>-<slug>`, for example `task/E1.1-manifest-archive`. Six more:

1. **Zero GPUI in `omnia-plugin*`; zero plugin runtime in `omnia-doc`.** Verify `EINV1` and
   `EINV2` on every `Cargo.toml` edit.
2. **Untrusted plugins and archives are hostile by default.** Enforce `EK3` archive limits before
   allocation (`EINV10`), default-deny all `EK4` capabilities, never auto-run workspace-local
   plugins, warn that Level 2 sidecars run with full OS user rights, and verify Level 2
   directory-tree SHA-256 pins before launching from the immutable cache (`EINV8`).
3. **Never block the UI thread or break `INV6`/`INV7`/`UB3`/`UB5`.** All Wasm execution and
   Level 2 IPC run off the UI thread (`EINV6`), all plugin UI/2D colours resolve through
   `omnia-theme` tokens (`EINV7`), and retained 2D layers use quad/line/glyph primitives rather
   than per-frame `Path` tessellation.
4. **Deterministic order and output everywhere.** Never let filesystem walk order, ZIP entry order
   or hash-map iteration order affect load order, ERC findings, `ext` serialisation or `.oplugin`
   packing (`EINV9`, `ED12`). Disable WASI clocks/randomness in ERC/exporter passes and enable
   canonical NaNs in `wasmtime`.
5. **No licence or budget shortcuts.** Spike `ES1` audits `wasmtime` outside the workspace before
   any root `deny.toml` edit at `HE1`; changing the GPUI pin requires an explicit `Q7` owner answer
   and its own task; budgets are certified only on the Orion reference machine (`AGENTS.md` hard
   rules 2 and 3).
6. **Keep plans true.** Any change to a constant (`EK`), decision (`ED`), budget (`EB`), WIT
   interface or public signature updates [plugin-plan.md](plugin-plan.md) in the same pull request.

## Standard checks

As in `AGENTS.md`:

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
| `plugin-core` | `crates/omnia-plugin/`, `wit/omnia-plugin/` | No |
| `plugin-wasm` | `crates/omnia-plugin-wasm/` | No |
| `plugin-ipc` | `crates/omnia-plugin-ipc/` | No |
| `plugin-sdk` | `crates/omnia-plugin-sdk/`, `examples/plugins/` | No |
| `doc` | `crates/omnia-doc/src/{ext.rs,doc.rs,command.rs,undo.rs,io.rs}` (`E2.1` only, after `C1.1`) | No |
| `plugin-ui` | `crates/omnia-app/src/plugins/`, `crates/omnia-canvas/src/overlay.rs` plugin layer hook (`E3.2`) | Yes |
| `cli` | `crates/omnia-cli/src/plugin.rs` | No |
| `bench` | `crates/omnia-bench/src/spike/plugin_surface.rs`, `crates/omnia-bench/benches/plugin*.rs`, `docs/measurements/E*.md`, `docs/measurements/E0.3/spike/` | Mixed (`ES2` / UI gates: Yes) |

File ownership order for `omnia-doc` (`doc.rs`, `command.rs`, `undo.rs`, `io.rs`) extends `XD7`:
`P2.1`–`P2.3` first, then `C1.9`, then `C1.1`, then `E2.1`.

## Milestones

| Milestone | Delivers | Gate task | Gated |
| --- | --- | --- | --- |
| Milestone E0 | `plugin-plan.md`, this roadmap, owner sign-off (`HE0`), parallel spikes `ES1` (`wasmtime` + `deny.toml`) and `ES2` (GPUI surface ring on Wayland + Windows), converging at `HE1` | E0.2 (`HE0`), then E0.5 (`HE1`) | `HE0`, `HE1`, `ES1`, `ES2` |
| Milestone E1 | GPUI-free `omnia-plugin` core host, `.oplugin` archive/manifest validator, trust store, CLI management, Level 0 content bundles (`.olib`/themes/templates/keymaps) | E1.4 | `EB2`, `EINV1`, `EINV8`–`EINV10`, `ETC-bundle-load`, `ETC-hostile-oplugin` |
| Milestone E2 | `omnia-doc` `DocExt` + `Command::PluginPatch` + RON v4, `omnia-plugin-wasm` runtime, `omnia:plugin@0.1.0` WIT bindings, ERC/exporter hooks, `omnia-plugin-sdk`, CLI `new`/`run` | E2.5 | `EB3`, `EB7`, `EINV2`–`EINV5`, `EINV12`, `EINV13`, `ETC-patch-*`, `ETC-wasm-*` |
| Milestone E3 | Declarative `omnia-theme` UI renderer, retained 2D viewport & schematic overlays, mode/tab workbench host, gesture refusal gate (`A4.2`), consent & Plugin Manager UI, dev hot-reload | E3.5 | `EB4`, `EB5`, `EINV6`, `EINV7`, `EINV11`, `HE2`, `ETC-ui-*`, `ETC-2d-*`, `ETC-dev-*` |
| Milestone E4 | `omnia-plugin-ipc` sidecar supervisor, Level 2 framebuffer/surface presenter, input forwarding, external undo participant, `Spectare`-target reference workbench, Orion certification gate | E4.5 | `EB1`, `EB6`, `EB8`, `EB9`, `EINV14`, `HE3`, `ETC-sidecar-*` |

## Cross-roadmap dependencies

Matches every task's `Depends:` line below.

| Plugin task | Waits for (other roadmaps) | Can start |
| --- | --- | --- |
| `E0.1`–`E0.5` | none (internal `E0.1 -> E0.2 [HE0] -> E0.3, E0.4 -> E0.5 [HE1]`) | now (`E0.3`/`E0.4` after `HE0`) |
| `E1.1`, `E1.2` | none (after `E0.2`) | after `HE0` |
| `E1.3` | `P1.5` (`omnia-parts::Catalog`), `U3.2` (theme switching) | after `E1.2`, `P1.5` & `U3.2` |
| `E2.1` | `P2.3`, `C1.9`, `C1.1` (`XD7` file order) | after `E0.2`, `P2.3`, `C1.9` & `C1.1` |
| `E2.3` | `C1.6` (context findings), `S1.3` (ERC codes) | after `E2.2`, `C1.6` & `S1.3` |
| `E3.1` | `U1.3` (`omnia-app` widgets) | after `E2.2` & `U1.3` |
| `E3.2` | `T4.3` (canvas overlay/interaction layer) | after `E2.2` & `T4.3` |
| `E3.3` | `U1.7` (workspace layout/tabs/docks), `U2.2` (`workspace.rs` documents/tabs), `U2.4` (dialogs/toasts) | after `E3.1`, `E3.2`, `U1.7`, `U2.2` & `U2.4` |
| `E3.4` | `A4.2` (shared app gesture refusal gate) | after `E3.3` & `A4.2` |
| `E3.5` | `U1.10` (`crates/omnia-bench/src/ui.rs`) | after `E2.5`, `E3.4` & `U1.10` |

## Dependency overview

```
E0.1 -> E0.2 [HE0] -> E0.3 (ES1) --+
                   -> E0.4 (ES2) --+--> E0.5 (Spike review + deny.toml) [HE1]
E0.2 -> E1.1 (manifest/archive) -> E1.2 (trust/registry) -> (+ P1.5, U3.2) E1.3 (Level 0) -> E1.4 (CLI + Gate E1)
E0.2 + P2.3 + C1.9 + C1.1 -> E2.1 (omnia-doc DocExt + PluginPatch + RON v4)
E0.5 + E1.2 + E2.1 -> E2.2 (omnia-plugin-wasm + WIT host)
E2.2 + C1.6 + S1.3 -> E2.3 (ERC + exporters + circuit read views)
E1.4 + E2.2 -> E2.4 (omnia-plugin-sdk + CLI new/run + examples)
E2.3 + E2.4 -> E2.5 (Gate E2 + plugin_wasm/plugin_doc benches)
E2.2 + U1.3 -> E3.1 (declarative UI IR + GPUI widget renderer) --+
E2.2 + T4.3 -> E3.2 (retained 2D draw-list + overlay/viewport) --+--> (+ U1.7, U2.2, U2.4) E3.3 (workbench host)
E3.3 + A4.2 -> E3.4 (consent, Plugin Manager, gesture gate, hot-reload, --safe-mode)
E2.5 + E3.4 + U1.10 -> E3.5 (Gate E3 + ui.rs scripts) [HE2]
E0.5 + E1.2 + E2.2 + E2.4 -> E4.1 (omnia-plugin-ipc supervisor + framed RPC + sdk/sidecar)
E4.1 + E3.3 -> E4.2 (surface presenter + input forwarding + sidecar crash recovery)
E4.2 + E3.4 -> E4.3 (external undo participant + Spectare-target reference sidecar workbench)
E3.5 + E4.3 -> E4.4 (Level 2 ui.rs/start.rs benches + fault-injection suite) -> E4.5 (Final Orion Gate) [HE3]
```

## Human checkpoints

| ID | When | What the owner does |
| --- | --- | --- |
| `HE0` | E0.2 | Reviews `plugin-plan.md` (`EB1`–`EB9`, `EK1`–`EK12`, `ED11`–`ED13`, `EQ1`–`EQ8`), confirms or amends proposed items, and signs off to start `ES1`/`ES2` and Milestone E1. Accepted 2026-11-29. |
| `HE1` | E0.5 | Reviews `ES1` (`wasmtime` licence/size/cold-start/RSS) and `ES2` (GPUI Wayland + Windows shared-memory ring vs native probe) measurements, approves any `deny.toml` entry for `wasmtime`, and selects the Level 2 surface path (answering `Q7` first if a patched GPUI fork is ever chosen) before Milestones E2 and E4 begin. |
| `HE2` | E3.5 | Interactively tests a Level 0 bundle, a Level 1 Wasm tool/ERC plugin, a declarative themed panel, a 2D workbench tab, consent prompts and dev hot-reload in `omnia-app`, and approves visual/UX feel. |
| `HE3` | E4.5 | Runs the final Orion reference-machine campaign (`EB1`–`EB9` plus `B1`/`B3`/`B4`/`B9`/`UB1`/`UB3`/`UB4`/`UB5`/`UB10` regressions) and verifies a Level 2 workbench (targeting `Reid-Engineered/Spectare`) end-to-end. |

---

## Milestone E0: plan, decisions and spikes

### E0.1 Plugin system plan and roadmap · done
- Lane: plugin-core · Depends: none · Read: `AGENTS.md`, `ROADMAP.md`, `canvas-plan.md`, `ui-plan.md`, `mcp-plan.md`, `parts-plan.md`, `sim-plan.md`, `context-plan.md`, `docs/file-format-proposal.md`, `deny.toml`, `.github/wiki/build_wiki.py`
- Owns: `plugin-plan.md`, `plugin-roadmap.md`
- Do: write both files recording owner interview decisions `ED1`–`ED10`, proposed decisions `ED11`–`ED13`, budgets `EB1`–`EB9`, constants `EK1`–`EK12`, invariants `EINV1`–`EINV14`, scenarios `ETC-*`, spikes `ES1`–`ES2`, and open questions `EQ1`–`EQ8`. Scan both files for third-party company or commercial product names (`AGENTS.md` hard rule 1) and verify wiki parser compatibility.
- Done when: every `E`-prefixed id is defined once and resolves cleanly; no statement contradicts existing plans; `AGENTS.md` rule-1 scan passes; `.github/wiki` unit tests pass and `build_wiki.parse_roadmap` parses `plugin-roadmap.md` cleanly.

### E0.2 Owner sign-off and repository registration · done → HE0 (signed 2026-11-29)
- Lane: plugin-core · Depends: E0.1 · Read: `plugin-plan.md` sections 3, 4, 6, 13 and 14, `AGENTS.md`, `ROADMAP.md`, `.github/wiki/build_wiki.py`, `docs/file-format-proposal.md`
- Owns: `plugin-plan.md`, `plugin-roadmap.md`, `AGENTS.md`, `ROADMAP.md`, `.github/wiki/build_wiki.py`, `.github/wiki/test_build_wiki.py`, `docs/file-format-proposal.md`
- Do: wait for owner review (`HE0`) of `EB1`–`EB9`, `EK1`–`EK12`, `ED11`–`ED13` and `EQ1`–`EQ8`; flip accepted `PROPOSED` entries to `DECIDED` (dated); apply section 14 registrations to `AGENTS.md`, `ROADMAP.md`, `.github/wiki/build_wiki.py` (`ROADMAPS`, `PLANS`, `DEPENDS_FILLER`), and `docs/file-format-proposal.md` (`EXT_DATA`).
- Done when: owner signs off `HE0`; no `PROPOSED` entry remains in `plugin-plan.md`; `python3 -m unittest discover -s .github/wiki -v` passes with `plugin-roadmap.md` registered; `AGENTS.md` rule-1 scan passes across all touched files.

### E0.3 Spike ES1: `wasmtime` Component Model, licence audit and startup/RSS budget · done
- Lane: bench · Depends: E0.2 · Read: `plugin-plan.md` sections 3 (`EB1`, `EB3`, `EB8`, `EB9`), 9 (`ES1`) and 11, `deny.toml`, `docs/measurements/P0.3/spike/Cargo.toml`
- Owns: `docs/measurements/E0.3.md`, `docs/measurements/E0.3/` (including standalone out-of-workspace crate `docs/measurements/E0.3/spike/`)
- Do: prototype a minimal `wasmtime` Component Model host (Cranelift only, minimal features) running a tiny WIT component in a standalone Cargo package at `docs/measurements/E0.3/spike/` (never touching root `Cargo.toml` or `deny.toml`, so workspace `cargo deny check` stays green before `HE1`); run `cargo deny check` inside the spike crate to list every transitive licence and advisory; measure cold engine init, cached component load, 1,000 host↔guest calls, epoch abort latency for an infinite loop, and RSS with 1 and 5 instances. Record hardware, raw numbers and exact findings in `docs/measurements/E0.3.md`.
- Done when: `docs/measurements/E0.3.md` settles `ES1` with concrete licence, startup, call-latency, abort-latency and RSS evidence ready for `HE1`, and all root workspace standard checks remain green.

### E0.4 Spike ES2: GPUI Level 2 shared-memory ring vs native probe on Wayland and Windows · needs-human
- Lane: bench · Depends: E0.2 · Read: `plugin-plan.md` sections 2 (`G11`, `Q7`), 3 (`EB6`, `EB8`), 4 (`EK10`) and 9 (`ES2`), `canvas-plan.md` sections 4 (`G11`) and 11 (`Q7`)
- Owns: `crates/omnia-bench/src/spike/plugin_surface.rs`, `crates/omnia-bench/src/spike/mod.rs`, `crates/omnia-bench/src/main.rs` (`spike plugin-surface` dispatch), `docs/measurements/E0.4.md`, `docs/measurements/E0.4/`
- Do: build `bench spike plugin-surface` with a mock out-of-process sidecar sending 1280x800 60 Hz animated frames over UDS/named pipe + triple-buffered shared-memory BGRA8 ring uploaded via GPUI's standard image/texture path; measure on Windows and Linux Wayland (Orion): host compositing cost (`EB6`), 60 s image-cache/RSS stability (`EB8`), pointer/key input round-trip latency, idle 0-frame behaviour (`UB4`), and `SheetView` isolation (`UB3`); document whether any zero-copy native GPU texture-sharing hook exists without patching GPUI or whether it strictly triggers `Q7`.
- Done when: `docs/measurements/E0.4.md` has Windows and Orion numbers and a concrete recommendation ready for `HE1`.

### E0.5 Spike review, `deny.toml` approval and surface decision · todo → HE1
- Lane: plugin-core · Depends: E0.3, E0.4 · Read: `docs/measurements/E0.3.md`, `docs/measurements/E0.4.md`, `plugin-plan.md` sections 3 (`EB6`), 6 (`ED4`), 9 (`ES1`, `ES2`) and 11, `deny.toml`
- Owns: `plugin-plan.md` (`ED4`/`EB6` status update after `HE1`), `deny.toml` (only the owner-approved `wasmtime`/`wit-bindgen` SPDX entry, if approved at `HE1`)
- Do: pause at `HE1` for owner review of `ES1` and `ES2`; record the owner's `deny.toml` licence decision for `wasmtime`/`wit-bindgen` and the selected Level 2 surface path (requiring an explicit `Q7` owner answer and a separate GPUI-pin task if a patched GPUI fork is ever chosen); flip `EB6` from `HYPOTHESIS` to `DECIDED`.
- Done when: owner accepts `HE1`, `EB6` and `ED4` reflect the settled decision, and `cargo deny check` passes.

---

## Milestone E1: core host and Level 0 content bundles

### E1.1 `omnia-plugin` crate: manifest schema, `.oplugin` archive loader and packer · done
- Lane: plugin-core · Depends: E0.2 · Read: `plugin-plan.md` sections 4 (`EK1`–`EK4`), 6 (`ED8`, `ED12`), 7 (`EINV1`, `EINV9`, `EINV10`), 8 (`ETC-hostile-oplugin`), `parts-plan.md` (`PD2`, `PK3`)
- Owns: `Cargo.toml` (workspace member), `crates/omnia-plugin/Cargo.toml`, `crates/omnia-plugin/src/{lib.rs,manifest.rs,archive.rs,error.rs}`, `crates/omnia-plugin/tests/archive.rs`, `plugin-plan.md` (`EK3` manifest/path-byte limit alignment)
- Do: create GPUI-free `omnia-plugin`; implement `PluginManifest` (`schema = 1`), `PluginId` (`EK2`), `PluginLevel`, `Capability` (`EK4`), `PluginSource` (`Directory` | `ZipArchive`) enforcing all `EK3` limits before allocation, canonical SHA-256 archive and directory-tree digests, and deterministic `pack_oplugin`.
- Done when: `EINV1`, `EINV9` (archive/manifest determinism), `EINV10` and `ETC-hostile-oplugin` pass; all standard checks pass.

### E1.2 Trust store, capability consent state, discovery and lifecycle registry · done
- Lane: plugin-core · Depends: E1.1 · Read: `plugin-plan.md` sections 4 (`EK4`, `EK11`, `EK12`), 6 (`ED7`, `ED8`, `ED12`, `ED13`), 7 (`EINV8`, `EINV9`), 8 (`ETC-consent-gate`, `ETC-sidecar-trust`)
- Owns: `crates/omnia-plugin/Cargo.toml`, `crates/omnia-plugin/src/{lib.rs,error.rs,trust.rs,registry.rs}`, `crates/omnia-plugin/tests/trust_registry.rs`
- Do: implement `TrustStore` (`plugin-trust.ron`) tracking granted capabilities, workspace-local trust, Level 2 `bin/<os>-<arch>/` directory-tree SHA-256 pins, immutable cache staging (`<cache_dir>/omnia/trusted-bin/<sha256>/`), and optional Ed25519 signature metadata (`EQ4`); implement deterministic discovery across user-global, workspace-local and dev dirs with workspace shadowing; enforce API version checks (`EK12`) and capability-upgrade re-consent.
- Done when: `EINV8`, `EINV9` (shuffled discovery order), `ETC-consent-gate` (core/headless half) and `ETC-sidecar-trust` (directory-tree hash-pin refusal) pass.

### E1.3 Level 0 declarative content bundles (`.olib`, themes, templates, keymaps) · todo
- Lane: plugin-core · Depends: E1.2, P1.5, U3.2 · Read: `plugin-plan.md` sections 1, 6 (`ED1`, `ED8`, `ED12`), 8 (`ETC-bundle-load`), `parts-plan.md` section 10, `ui-plan.md` (`U3.2`)
- Owns: `crates/omnia-plugin/src/tier0.rs`, `crates/omnia-plugin/tests/tier0.rs`, `examples/plugins/starter-bundle/`
- Do: implement validated Level 0 loaders mounting bundled `.olib`/`.opart` packs into `omnia-parts::Catalog`, registering namespaced `omnia-theme` themes (token-validated, zero invalid colours), exposing schematic templates, and registering opt-in keymap presets with deterministic conflict resolution (`ED12`). Add reference fixture `example.omnia.starter-bundle`.
- Done when: `ETC-bundle-load` passes cleanly for both unpacked dir and packed `.oplugin`, including enable/disable teardown and deterministic conflict handling.

### E1.4 CLI plugin management and Milestone E1 gate · todo
- Lane: cli, bench · Depends: E1.3 · Read: `plugin-plan.md` sections 3 (`EB2`), 6 (`ED8`, `ED10`), 10 (`omnia-cli`), 11 (`git` CLI)
- Owns: `crates/omnia-cli/src/plugin.rs`, `crates/omnia-cli/src/main.rs` (subcommand wiring), `crates/omnia-bench/benches/plugin.rs`, `crates/omnia-bench/Cargo.toml`, `docs/measurements/E1.4.md`
- Do: add `omnia plugin verify|pack|install|list|enable|disable|remove` (supporting local `.oplugin`, unpacked dev folders, and Git URL install invoking system `git` pinned to a commit/tag with `--` argument separation); add the `EB2` archive/manifest scan benchmark and record non-reference numbers.
- Done when: CLI commands work end-to-end with exit-code and transcript tests; `EB2` bench runs cleanly and numbers are recorded in `docs/measurements/E1.4.md`; all Milestone E1 invariants (`EINV1`, `EINV8` trust-store/Level 0/1 consent part, `EINV9`, `EINV10`) pass.

---

## Milestone E2: `omnia-doc` extension patches, Level 1 Wasm runtime and SDK

### E2.1 `omnia-doc` namespaced `DocExt`, `Command::PluginPatch` and RON `version: 4` · todo
- Lane: doc · Depends: E0.2, P2.3, C1.9, C1.1 · Read: `plugin-plan.md` sections 4 (`EK2`, `EK6`, `EK7`), 6 (`ED5`, `ED6`), 7 (`EINV2`, `EINV3`, `EINV4`, `EINV5`, `EINV12`), 8 (`ETC-patch-atomic`, `ETC-patch-offline-undo`, `ETC-ext-missing-plugin`), 13 (`EQ2`, `EQ3`), 14, `canvas-plan.md` (`INV4`), `parts-plan.md` (`PK9`, `PD8`, `PTC-version-refuse`, `XD7`)
- Owns: `crates/omnia-doc/src/{ext.rs,doc.rs,command.rs,undo.rs,io.rs}` (plus `crates/omnia-doc/src/format/` for `EXT_DATA` if `F1.3` has already merged), `crates/omnia-doc/tests/plugin_ext.rs`, `crates/omnia-agent/src/files.rs` (accept RON v4; move unsupported-version fixture from `4` to `5`), `parts-plan.md` (`PK9` and `PTC-version-refuse` `4 -> 5`), `ui-plan.md` (`UTC-open-bad` `4 -> 5`), `canvas-plan.md` (section 9 update), `mcp-plan.md` (RON v4 note), plus mechanical exhaustive-match updates in workspace crates for `Command::PluginPatch` and `Change::ext_changed`. If `U2.3` has already merged, also own the `UTC-open-bad` fixture file (`crates/omnia-app/src/files.rs` or the `crates/omnia-app/tests/shell_*.rs` file where `U2.3` puts it) to bump rejected `version: 4` to `version: 5`.
- Do: add `PluginNamespace`, `ExtPayload` (`Text`/`Bytes`, `EQ2`), `ExtEntry`, `ExtTarget` (`Existing`/`Created`), `ExtOp`, document-level and item-level `DocExt` storage in `Doc` (pruned atomically with item deletion and restored on undo), transactional reversible `Command::PluginPatch` (forbidding nested `PluginPatch`, enforcing `EK6` caps, advancing `revision` and setting `Change::ext_changed`), and RON `version: 4` serialisation (writing v3 when `ext` is empty per `EQ3`; loading v2, v3 and v4; refusing v1 and v5+). If the binary format switch (`F1.3` in `docs/file-format-proposal.md`) has already landed before `E2.1`, also wire the `EXT_DATA` binary codec into `Doc::save`/`Doc::load` and verify unknown document/item namespace round-trips; otherwise `F1.2` adds the codec and tests if `E2.1` lands before it, and `F1.3` verifies binary round-trips and adds the codec and tests if `F1.2` did not include them. Update `omnia-agent`, `parts-plan.md`, `ui-plan.md`, `canvas-plan.md` and `mcp-plan.md` in the same PR. Whichever of `E2.1` and `U2.3` merges second bumps the `omnia-app` `UTC-open-bad` fixture from `version: 4` to `version: 5` (mirroring the `P2.3`/`U2.3` handoff). Keep `omnia-doc` strictly free of plugin-runtime dependencies (`EINV2`).
- Done when: `EINV2`, `EINV3`, `EINV4`, `EINV5`, `EINV12`, `ETC-patch-atomic`, `ETC-patch-offline-undo`, `ETC-ext-missing-plugin` and updated `PTC-version-refuse` (v5) pass; if `U2.3` has already merged, `UTC-open-bad` (v5) also passes; if `F1.3` has already merged, unknown plugin namespaces round-trip through binary `Doc::save`/`Doc::load` (`EXT_DATA`) at both document and item level; existing `tests/golden/*.ron` and v2/v3 fixtures stay unchanged and green; all standard checks pass.

### E2.2 `omnia-plugin-wasm` runtime and `omnia:plugin@0.1.0` WIT host bindings · todo
- Lane: plugin-wasm, plugin-core · Depends: E0.5, E1.2, E2.1 · Read: `plugin-plan.md` sections 3 (`EB3`, `EB8`, `EB9`), 4 (`EK4`, `EK5`, `EK12`), 6 (`ED2`, `ED7`, `ED11`, `ED12`, `ED13`), 7 (`EINV1`, `EINV3`, `EINV6`, `EINV8`, `EINV9`), 8 (`ETC-wasm-trap`, `ETC-wasm-timeout`), 10 (`wit/omnia-plugin/`), 11 (`net.hosts` client)
- Owns: `Cargo.toml` (workspace member), `wit/omnia-plugin/`, `crates/omnia-plugin/src/service.rs`, `crates/omnia-plugin-wasm/`, `THIRD_PARTY.md`
- Do: define the canonical `wit/omnia-plugin/` package (`omnia:plugin@0.1.0`); implement `PluginService` in `omnia-plugin`; implement GPUI-free `omnia-plugin-wasm` using `wasmtime` Component Model (`cranelift_nan_canonicalization(true)`), compiled-artifact caching (`EQ1`), per-plugin single-threaded worker actors (`ED2`), memory/stack/table caps, 10 ms epoch interruption (`EK5`), WASI capability and determinism filtering (`EK4`, `ED12`), allow-listed HTTPS `net.hosts` host adapter (if audited crate passes `cargo deny`), and fault quarantine (`ED13`).
- Done when: `EINV1`, `EINV6` (worker isolation), `EINV8` (WASI sandbox), `ETC-wasm-trap` and `ETC-wasm-timeout` pass; `cargo deny check` passes.

### E2.3 Custom ERC findings, exporters and `omnia-circuit` read views · todo
- Lane: plugin-core, plugin-wasm · Depends: E2.2, C1.6, S1.3 · Read: `plugin-plan.md` sections 6 (`ED11`, `ED12`), 7 (`EINV9`, `EINV13`), 8 (`ETC-wasm-erc`, `ETC-wasm-bom-export`), `context-plan.md` (`C1.6`), `sim-plan.md` (`S1.3`)
- Owns: `crates/omnia-plugin/src/erc.rs`, `crates/omnia-plugin-wasm/src/host_circuit.rs`, `crates/omnia-plugin-wasm/tests/erc_export.rs`, `mcp-plan.md` (plugin findings note)
- Do: wire `omnia-circuit` read views (`outline`, `net`, `findings`, `bindings`) into `doc-read`; implement deterministic ERC pass orchestration across enabled `erc.contribute` plugins tagging every finding `<plugin_id>:<rule_id>` without suppressing built-in findings (`EINV13`) and with WASI clocks/randomness plus live external I/O (`fs.read`, `net.hosts`, host environment reads) denied during deterministic invocations (`ED12`); wire host-mediated `fs.export` output for BOM/netlist exporters.
- Done when: `EINV9` (byte-identical repeated ERC/BOM runs, including a test that mutates an external workspace/network input between runs and proves the hook cannot observe it and returns identical bytes), `EINV13`, `ETC-wasm-erc` and `ETC-wasm-bom-export` pass.

### E2.4 `omnia-plugin-sdk`, CLI `new`/`run` and reference Wasm example plugins · todo
- Lane: plugin-sdk, cli · Depends: E1.4, E2.2 · Read: `plugin-plan.md` sections 6 (`ED10`), 10 (`omnia-plugin-sdk`)
- Owns: `Cargo.toml` (workspace member), `crates/omnia-plugin-sdk/`, `crates/omnia-cli/src/plugin.rs` (`new` and `run` subcommands), `examples/plugins/{sample-erc,bom-csv,ladder-gen}/`
- Do: build ergonomic Rust SDK crate `omnia-plugin-sdk` wrapping `wit/omnia-plugin/` with `PluginPatch`, `UiNode` and `Scene2dLayer` builders; add `omnia plugin new <name>` and headless `omnia plugin run <id> <cmd> --doc <file>`; author three reference Wasm plugins (`example.omnia.sample-erc`, `example.omnia.bom-csv`, `example.omnia.ladder-gen`) compiled and exercised in tests.
- Done when: `omnia plugin new` scaffolds a valid project; all three example plugins compile to Wasm components, pack to `.oplugin`, and run cleanly via `omnia plugin run` (`EINV1` holds).

### E2.5 Milestone E2 gate and `EB3`/`EB7` benchmarks · todo
- Lane: bench · Depends: E2.3, E2.4 · Read: `plugin-plan.md` sections 3 (`EB3`, `EB7`), 8 (`ETC-patch-*`, `ETC-wasm-*`)
- Owns: `crates/omnia-bench/benches/{plugin_wasm.rs,plugin_doc.rs}`, `crates/omnia-bench/Cargo.toml`, `docs/measurements/E2.5.md`
- Do: benchmark Wasm BOM/ERC invocation on `1k` and `Command::PluginPatch` on `10k` (`EB3`), plus `10k` RON v4 save/load with 256 KiB opaque `ext` across 4 namespaces vs v3 baseline (`EB7`); verify every Milestone E2 scenario and invariant passes; record non-reference numbers.
- Done when: both benches run cleanly and are recorded in `docs/measurements/E2.5.md`; all Milestone E2 tests and `EINV1`–`EINV5`, `EINV8` (Level 0/1 part; Level 2 spawn/IPC verified in `E4.1`), `EINV9`, `EINV10`, `EINV12`, `EINV13` pass.

---

## Milestone E3: declarative UI, retained 2D viewports and workbench host

### E3.1 Declarative UI IR and GPUI `omnia-theme` widget renderer · todo
- Lane: plugin-core, plugin-ui · Depends: E2.2, U1.3 · Read: `plugin-plan.md` sections 4 (`EK8`), 6 (`ED4`), 7 (`EINV6`, `EINV7`), 8 (`ETC-ui-panel-theme`), `ui-plan.md` (`U1.3`, `UG8`, `UG15`–`UG17`, `UINV1`)
- Owns: `crates/omnia-plugin/src/ui_ir.rs`, `crates/omnia-app/src/plugins/ui_renderer.rs`, `crates/omnia-app/tests/plugin_ui.rs`
- Do: define bounded `UiTree`/`UiNode`/`ThemeToken` IR (`EK8`) in `omnia-plugin`; implement the GPUI renderer in `omnia-app` mapping nodes onto `U1.3` non-focus-stealing chrome widgets and `omnia-theme` tokens with zero colour literals (`EINV7`) and full AccessKit roles (`UG9`); dispatch `UiEvent`s asynchronously to plugin workers (`EINV6`).
- Done when: `EINV7` and `ETC-ui-panel-theme` (including light/dark switch and `SheetView` paint isolation) pass in headless GPUI tests.

### E3.2 Retained 2D draw-list viewport and schematic overlay layer · todo
- Lane: plugin-core, plugin-ui · Depends: E2.2, T4.3 · Read: `plugin-plan.md` sections 3 (`EB4`, `EB5`), 4 (`EK9`), 6 (`ED3`, `ED4`), 7 (`EINV6`, `EINV7`), 8 (`ETC-2d-viewport-pan`), `canvas-plan.md` (`INV7`)
- Owns: `crates/omnia-plugin/src/scene2d.rs`, `crates/omnia-app/src/plugins/viewport2d.rs`, `crates/omnia-canvas/src/overlay.rs` (read-only plugin overlay layer hook), `crates/omnia-app/tests/plugin_viewport2d.rs`
- Do: define `Scene2dLayer`/`DrawPrim` (`EK9`) in `omnia-plugin`; build `Retained2dCanvas` in `omnia-app` using Omnia's quad/line/glyph GPU pipeline (no per-frame GPUI `Path` tessellation, `INV7`) with host-side pan/zoom/culling/hit-test (0 Wasm calls during camera movement, 0 warm-frame allocations) and wire read-only schematic overlays into `omnia-canvas`.
- Done when: `ETC-2d-viewport-pan` passes with 0 guest calls during 600-frame pan/zoom and 0 warm-frame allocations from our code (`EB4`, `EB5`, `INV7`).

### E3.3 Workbench mode/tab host and shell contribution slots in `omnia-app` · todo
- Lane: plugin-ui · Depends: E3.1, E3.2, U1.7, U2.2, U2.4 · Read: `plugin-plan.md` sections 6 (`ED3`), 10 (`omnia-app/src/plugins/`), 14 (`ui-plan.md`), `ui-plan.md` (`U1.7`, `U2.2`, `U2.4`, `UK2`–`UK6`, `UK11`)
- Owns: `crates/omnia-app/src/plugins/{mod.rs,workbench.rs}`, `crates/omnia-app/src/workspace.rs` (workbench slot integration), `ui-plan.md` (plugin shell slot docs)
- Do: integrate the mode/tab workbench host into `omnia-app`'s workspace shell so plugins can own the central viewport and contribute scoped toolbar groups, docks (`UK11`), menus, floating frames (`UK10`) and status items; display the non-blocking missing-plugin banner when opening `.omnia` files with uninstalled `ext` namespaces (`ED5`).
- Done when: switching between Schematic and a sample Level 1 2D workbench tab preserves schematic camera, selection and undo state (`UINV8`), respects `UK11` dock collapse rules, and leaves `SheetView` paint count at 0 during chrome hover (`UB3`).

### E3.4 Consent UX, Plugin Manager, gesture gate, dev hot-reload and `--safe-mode` · todo
- Lane: plugin-ui · Depends: E3.3, A4.2 · Read: `plugin-plan.md` sections 6 (`ED7`, `ED8`, `ED11`, `ED13`), 7 (`EINV8`, `EINV11`), 8 (`ETC-consent-gate`, `ETC-gesture-refuse`, `ETC-dev-hot-reload`)
- Owns: `crates/omnia-app/src/plugins/{manager.rs,consent.rs,reload.rs}`, `crates/omnia-app/src/main.rs` (`--safe-mode` flag), `crates/omnia-app/tests/plugin_lifecycle.rs`
- Do: build the capability consent dialog (including the Level 2 "Trust Native Executable" prompt explicitly stating the binary runs with full OS user rights and showing the `bin/<os>-<arch>/` SHA-256) and Plugin Manager view (list, install, enable/disable, inspect permissions, reload faulted plugins); connect plugin write requests to the shared `A4.2` gesture refusal gate (`user_gesture_in_progress`, `AINV13`, `EINV11`); implement dev-folder hot-reload (`ED8`, refusing silent permission escalations); add `--safe-mode`.
- Done when: `ETC-consent-gate` (full UI flow), `ETC-gesture-refuse`, `ETC-dev-hot-reload`, `--safe-mode` and `EINV11` pass.

### E3.5 Milestone E3 gate and interactive UI review · todo → HE2
- Lane: bench, plugin-ui · Depends: E2.5, E3.4, U1.10 · Read: `plugin-plan.md` sections 3 (`EB4`, `EB5`), 8 (`ETC-ui-*`, `ETC-2d-*`)
- Owns: `crates/omnia-bench/src/ui.rs` (`plugin-panel`, `plugin-overlay`, `plugin-2d-pan`, `plugin-2d-zoom` scripts), `docs/measurements/E3.5.md`
- Do: run the `EB4` and `EB5` shell bench scripts (recording non-reference numbers) and prepare a runnable demo workspace containing `example.omnia.starter-bundle`, `example.omnia.sample-erc`, `example.omnia.bom-csv`, and a sample Level 1 2D workbench; pause at `HE2` for owner interactive review.
- Done when: non-reference `EB4`/`EB5` numbers are logged in `docs/measurements/E3.5.md` with 0 warm allocations and 0 `SheetView` chrome paints; owner accepts `HE2`.

---

## Milestone E4: Level 2 sidecar workbenches, surface presentation and Orion gate

### E4.1 `omnia-plugin-ipc` sidecar supervisor, framed RPC and frame-ring transport · todo
- Lane: plugin-ipc, plugin-sdk · Depends: E0.5, E1.2, E2.2, E2.4 · Read: `plugin-plan.md` sections 4 (`EK10`), 6 (`ED2`, `ED7`, `ED11`, `ED13`), 7 (`EINV1`, `EINV8`, `EINV14`), 8 (`ETC-sidecar-trust`), `docs/measurements/E0.4.md`
- Owns: `Cargo.toml` (workspace member), `crates/omnia-plugin-ipc/`, `crates/omnia-plugin-sdk/src/sidecar.rs`, `crates/omnia-plugin-sdk/Cargo.toml` (`sidecar` feature), `THIRD_PARTY.md`
- Do: build GPUI-free `omnia-plugin-ipc` implementing directory-tree SHA-256 verification and spawning strictly from `<cache_dir>/omnia/trusted-bin/<sha256>/` (`EINV8`), child process supervision (Windows job objects / Linux `PR_SET_PDEATHSIG` + process-group cleanup), UDS / Windows named-pipe framed RPC authenticated with a per-launch CSPRNG 256-bit bearer token (`EK10`) matching `omnia:plugin@0.1.0`, heartbeat supervision, and the surface transport chosen at `HE1`. Expose the Rust sidecar server helper in `omnia-plugin-sdk`.
- Done when: `EINV1`, `EINV8` (`ETC-sidecar-trust` including unauthenticated connection rejection), `EINV14` (malformed frames, hang, `SIGKILL`, zero handle leaks) pass on Windows and Linux CI.

### E4.2 Framebuffer/surface presenter, input forwarding and sidecar crash recovery in `omnia-app` · todo
- Lane: plugin-ui · Depends: E4.1, E3.3 · Read: `plugin-plan.md` sections 3 (`EB6`, `EB9`), 6 (`ED3`, `ED4`, `ED13`), 7 (`EINV6`, `EINV14`), `docs/measurements/E0.4.md`
- Owns: `crates/omnia-app/src/plugins/surface.rs`, `crates/omnia-app/tests/plugin_sidecar_ui.rs`
- Do: implement `ExternalSurfaceView` inside `WorkbenchHost` presenting Level 2 frames using the `HE1`-approved GPUI path (zero idle redraws when no damage arrives, `UB4`, bounded cache/RSS over sustained uploads, `EB8`), forwarding pointer/scroll/key/resize/scale-factor events cleanly, and rendering the themed "Workbench disconnected / Restart" recovery state within 200 ms of a sidecar crash (`EB9`).
- Done when: resize, scale-factor change (`UB8`), idle 0-frame check (`UB4`) and crash-recovery banner tests pass in headless GPUI tests without affecting open schematic tabs.

### E4.3 External undo participant and `Spectare`-target reference Level 2 workbench · todo
- Lane: plugin-ui, plugin-sdk · Depends: E4.2, E3.4 · Read: `plugin-plan.md` sections 1, 6 (`ED1`, `ED5`, `ED6`), 8 (`ETC-sidecar-workbench`)
- Owns: `crates/omnia-app/src/plugins/undo_bridge.rs`, `examples/plugins/mock-workbench-sidecar/`, `crates/omnia-app/tests/plugin_sidecar_e2e.rs`
- Do: implement the optional `UndoParticipant` workspace history bridge for Level 2 sidecar files (`ED6`, degrading gracefully if the sidecar dies mid-session); build `mock-workbench-sidecar` exercising the full Level 2 contract designed for `Reid-Engineered/Spectare` (live schematic/circuit subscription, declarative docks + toolbar, 60 Hz framebuffer/surface viewport, sidecar state persistence, paired undo, and graceful restart).
- Done when: `ETC-sidecar-workbench` passes end-to-end, including `SIGKILL` recovery with schematic state and undo history preserved (`EINV14`).

### E4.4 Level 2 benchmarks and fault-injection hardening · todo
- Lane: bench · Depends: E3.5, E4.3 · Read: `plugin-plan.md` sections 3 (`EB1`, `EB6`, `EB8`, `EB9`), 8 (`ETC-sidecar-*`)
- Owns: `crates/omnia-bench/src/ui.rs` (`plugin-sidecar-60hz`, `plugin-sidecar-idle` scripts), `crates/omnia-bench/src/start.rs` (`--plugins` option), `docs/measurements/E4.4.md`
- Do: add the `--plugins` cold-start flag (`EB1`), 5-plugin RSS benchmark (`EB8`), and Level 2 60 Hz + idle presentation bench scripts (`EB6`); run fuzz/fault-injection over IPC frames and surface descriptors; record non-reference numbers in `docs/measurements/E4.4.md`.
- Done when: all new bench commands and fault-injection suites run cleanly and are documented in `docs/measurements/E4.4.md`.

### E4.5 Final reference-machine gate on Orion (`EB1`–`EB9`) · todo → HE3
- Lane: bench · Depends: E4.4 · Read: `plugin-plan.md` section 3 (`EB1`–`EB9`), `canvas-plan.md` section 2.1, `ui-plan.md` (`UB1`–`UB10`)
- Owns: `docs/measurements/E4.5.md`, `docs/measurements/E4.5/` (campaign script, order file, raw data, condition snapshots)
- Do: prepare a one-command Orion reference campaign running `EB1`–`EB9` plus regression checks for `B1`, `B3`, `B4`, `B9`, `UB1`, `UB3`, `UB4`, `UB5` and `UB10` with plugins loaded and a Level 2 workbench active; set to `needs-human` for the owner's Orion certification run (`HE3`).
- Done when: Orion results under canvas plan section 2.1 are recorded with raw data and hardware snapshots; all `EB1`–`EB9` budgets and core regressions hold; owner verifies a Level 2 workbench (targeting `Reid-Engineered/Spectare`) and accepts `HE3`.

---

## Log

- **2026-11-25 · E0.1 · done:** Drafted [plugin-plan.md](plugin-plan.md) and [plugin-roadmap.md](plugin-roadmap.md) against `main` (`a022e6a`), recording owner architectural decisions `ED1`–`ED10` from the 2026-11-25 design session (three-level runtime: Level 0 bundles, Level 1 Wasm Component Model/WIT, Level 2 out-of-process sidecar workbenches targeting `Reid-Engineered/Spectare`; mode/tab workbench host; declarative themed UI + retained 2D draw-lists + Level 2 framebuffer/surface protocol; namespaced `.omnia` `ext` + hybrid `Command::PluginPatch` & sidecar undo; capability consent + SHA-256 pinning; `.oplugin` ZIP/folder packaging; `omnia-plugin-sdk` + WIT + CLI). Proposed `EB1`–`EB9`, `EK1`–`EK12`, `ED11`–`ED13`, `EINV1`–`EINV14`, `ETC-*`, spikes `ES1`–`ES2`, `EQ1`–`EQ8`, and checkpoints `HE0`–`HE3`. Scanned both files for third-party company/commercial product names (`AGENTS.md` rule 1): clean. Docs only; nothing measured; no dependency added.
- **2026-11-25 · E0.1 · review of #135:** Merged `origin/main` (`ad10f58`) and fixed all 7 blockers and 18 nits from independent review of head `6e8852f`: (B1) clarified Level 2 sidecars run with full OS user rights (not OS-sandboxed; capabilities gate host IPC only; consent dialog explicitly warns users); (B2) aligned gesture gate with `A4.2`/`AINV13` (`user_gesture_in_progress` immediate refusal, `ETC-gesture-refuse`); (B3) assigned `parts-plan.md` `PK9`/`PTC-version-refuse`, `omnia-agent/src/files.rs` and `ui-plan.md` `UTC-open-bad` (`4 -> 5`) updates to `E2.1` and section 14; (B4) fixed shared-file ownership and reconciled all task `Depends:` lines with the cross-roadmap table and ASCII graph (`E4.1` waits on `E2.2`/`E2.4`, `E2.4` on `E1.4`, `E3.5` on `U1.10`, `E4.4` on `E3.5`, `E3.3` on `U2.2`, `E3.1` on `U1.3`, `E3.2` on `T4.3`); (B5) cited `G11`/`Q7` and made the shared-memory BGRA8 ring the default Level 2 surface path (patched GPUI fork requires an explicit `Q7` owner answer); (B6) moved `ES1` (`E0.3`) into an out-of-workspace spike crate (`docs/measurements/E0.3/spike/`), made `E0.3` and `E0.4` parallel, and added `E0.5` (`HE1`); (B7) removed non-Linux/Windows OS and graphics API names so the Rule-1 statement is literally true. Addressed all nits: unified `PluginNamespace`/`ExtPayload`/`ExtTarget`/`ExtOp`/`DocExt`, added `Change::ext_changed` and `ExtTarget::Created`, fixed WIT `item-id` variant and `use types.{finding}`, single defaults in `EQ2`/`EQ3`, `example.omnia.*` fixtures, `EXT_DATA` older-reader caveat, full `bin/<os>-<arch>/` SHA-256 + read-only cache spawn, 256-bit bearer-token IPC auth, `net.hosts`/system `git` dependency rows, `ES2` 60 s memory/input-latency checks, `INV7` quad/line/glyph constraint for `EK9`/`EB5`, Wasm NaN canonicalisation + disabled clocks/randomness in ERC/exporters, renamed Tier 0/1/2 -> Level 0/1/2 (distinct from `CK5`), fixed `ROADMAP.md` section 6 wording, clarified `EB1`, synced all section 10/citation lists, and marked `omnia-parts` as planned. Rule-1 scan clean; wiki parser and ID checks pass. Docs only; nothing measured; no dependency added.
- **2026-11-25 · E0.1 · re-check of #135 (`dd5c6be`, APPROVED):** Applied remaining non-blocking polish from independent re-check pass-2 approval: (R1) mirrored the `P2.3`/`U2.3` handoff for `UTC-open-bad` (`E2.1` owns the named app fixture only if `U2.3` has already merged); (N1) changed Level 1 `ED2` wording from "OS-sandboxed" to "sandboxed by the Wasm runtime"; (N2) listed AccessKit in the naming statement; (N3) scoped `EINV8` in `E1.4`/`E2.5` to Level 0/1 (Level 2 spawn/IPC verified in `E4.1`); (N4) noted `doc-read.get-doc-ext`/`get-item-ext` are scoped to the caller's own `plugin_id` namespace. Rule-1 scan and wiki tests pass. Docs only.
- **2026-11-29 · E0.2 · done (`HE0`):** Recorded owner sign-off on `HE0` (2026-11-29), flipping `EB1`–`EB5`, `EB7`–`EB9`, `EK1`–`EK12` and `ED11`–`ED13` from `PROPOSED` to `DECIDED` (`EB6` remains `HYPOTHESIS` until `ES2`/`HE1`) and recording accepted defaults for `EQ1`–`EQ8` in [plugin-plan.md](plugin-plan.md) (no `PROPOSED` entries remain). Applied section 14 registrations to [AGENTS.md](AGENTS.md) (sources of truth, `E`-prefixed ids, `HE*` in hard rule 4), [ROADMAP.md](ROADMAP.md) (intro and section 6), [.github/wiki/build_wiki.py](.github/wiki/build_wiki.py) (`ROADMAPS`, `PLANS`, `DEPENDS_FILLER`), [.github/wiki/test_build_wiki.py](.github/wiki/test_build_wiki.py), and [docs/file-format-proposal.md](docs/file-format-proposal.md) (`EXT_DATA`). Verified `.github/wiki` unit tests and `AGENTS.md` rule-1 scan across all touched files. Docs/Python only; no Rust source or dependency changed.
- **2026-11-29 · E0.2 · review fixes:** Addressed all independent review findings on `3b1fe7a`–`7db2640`: (1) tightened `ED12` in [plugin-plan.md](plugin-plan.md) to deny live external I/O (`fs.read`, `net.hosts`, host environment reads) during deterministic ERC/exporter invocations and added the external-input-mutation test to `E2.3`; (2) aligned the `EXT_DATA` binary codec handoff across [docs/file-format-proposal.md](docs/file-format-proposal.md) and `E2.1` above for all three landing orders (`E2.1` before `F1.2`, `F1.2` → `E2.1` → `F1.3`, and `F1.3` before `E2.1`), ensuring unknown document/item namespaces round-trip through binary `Doc::save`/`Doc::load`; (3) scrubbed the two third-party review-model names in the E0.1 log entries above so generated wiki output stays clean under `AGENTS.md` rule 1. Wiki unit tests (35/35) and `git diff --check` re-verified.
- **2026-11-29 · E1.1 · done:** Created GPUI-free crate `crates/omnia-plugin/` (`lib.rs`, `error.rs`, `manifest.rs`, `archive.rs`, `tests/archive.rs`) using only already-approved workspace dependencies (`serde`, `sha2`, `toml`, `zip`, dev `proptest`; zero new crates or `deny.toml` edits). Implemented `PluginManifest` (`schema = 1`, `EK1`), `PluginId` (`EK2` reverse-DNS grammar and reserved-prefix check), `PluginLevel` (`Bundle` / `Wasm` / `Sidecar`), `Capability` (`EK4`, all 20 capabilities with level and contribution consistency validation), `ApiRequirement` (`EK12`), and canonically ordered `ContributionDecl` (`ED12`, `EINV9`). Implemented `PluginSource` (`Directory` | `ZipArchive`, `ED8`) enforcing all `EK3` limits before allocation (16/64/32 MiB Level 0–1, 128/512 MiB Level 2 streamed from `File`, 1,024 entries, 100:1 expansion ratio, depth 8, relative UTF-8 paths, duplicate/prefix collision and symlink/Windows junction refusal), canonical SHA-256 archive and directory-tree/subtree digests (`ED7`, `EINV8`), and deterministic `pack_oplugin` / `pack_oplugin_bytes` (`EINV9`). Verified `EINV1`, `EINV9`, `EINV10`, and `ETC-hostile-oplugin` plus all standard checks (`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`, `cargo test --workspace -j 2`, `cargo deny check`, `git diff --check`, and `AGENTS.md` rule-1 scan) on Windows; nothing benchmarked.
- **2026-11-29 · E1.1 · review fixes:** Addressed all 7 independent review findings on `bb95d98`: (1) replaced path-based directory traversal and reads with handle-anchored step-by-step no-follow traversal (`openat`/`O_NOFOLLOW`/`fdopendir`/`fstatat` on Unix; `CreateFileW` root anchor + `GetFileInformationByHandleEx(FileFullDirectoryInfo)` + `NtCreateFile(RootDirectory, FILE_OPEN_REPARSE_POINT)` + `GetFileInformationByHandle`/`GetFileType` on Windows); (2) staged all ZIP inputs (`open_oplugin*` and `from_zip*`) in a single pass computing SHA-256 into an immutable private snapshot (in-memory up to 16 MiB, exclusive/auto-deleted private temp file above 16 MiB up to 128 MiB); (3) clamped caller-supplied `ArchiveLimits` to `EK3` maxima before I/O and re-checked all level limits (compressed/total/entry sizes, entry count, depth, ratio) after manifest parsing; (4) enforced the remaining `EK3` entry-count budget during OS directory enumeration before sorting; (5) verified raw Deflate streams with `by_index_raw` + `flate2` (`total_in`) + `crc32fast`, rejecting disguised > 100:1 padded Deflate bombs (`ExpansionRatio`) and trailing unconsumed bytes (`CorruptEntry`); (6) tracked case-folded files, explicit directories and implicit parent prefixes in `PathRegistry` to reject combined case/prefix conflicts (`assets` vs `Assets/sub`); (7) rejected reserved `omnia.*`/`org.omnia.*` plugin IDs by default across `PluginManifest::parse` and all directory/ZIP/pack entry points with explicit opt-in via `ManifestOptions`/`LoadOptions`. Added regression tests for all 7 findings (18/18 passing in `omnia-plugin`); zero new external crates added to `Cargo.lock`; re-verified `fmt`, workspace + `omnia-bench` `clippy`, `cargo test -p omnia-plugin -j 2`, `cargo deny check`, wiki tests (35/35), and `git diff --check`.
- **2026-11-29 · E1.1 · pass-2 review fixes:** Addressed all 10 pass-2 independent review findings on `456f65c`: (1) removed UB on Windows `FILE_FULL_DIR_INFO` by deriving all header and UTF-16 filename pointers directly from the base buffer with `offset_of!`, alignment, even-length, and checked bounds validation (`ptr::read_unaligned`); (2) added `O_NONBLOCK` to Unix `open`/`openat` calls so opening a FIFO never blocks before `fstat` refuses it (clearing `O_NONBLOCK` after `S_ISREG` verification); (3) replaced the two-pass `ZipIterable` + `ZipArchive::new` loader with a single-pass bounded ZIP/ZIP64 EOCD, Central Directory, and Local File Header parser over the immutable snapshot (enforcing `max_entries` before allocating any index entry); (4) stripped trailing path separators before root `open` on Unix and Windows so `symlink/` and `junction\` are rejected identically to bare links; (5) verified every directory and Deflated entry using an 8 KiB stack scratch buffer right during `open*`/`from_zip*` so padded bombs fail without buffering up to 512 MiB; (6) propagated `unlink` failures in Unix private temp-file staging; (7) switched `PathRegistry` to component-wise Unicode `.to_lowercase()` folding (`Ä` vs `ä/sub`, multi-byte `İ`); (8) probed Windows root attributes with `FILE_READ_ATTRIBUTES | SYNCHRONIZE` before re-opening relative with `DIR_ACCESS` or `FILE_ACCESS` (no `FILE_EXECUTE` on `.oplugin` files); (9) switched `scan_directory` to depth-first traversal closing each child handle on return (at most `EK3` depth live handles); (10) preserved caller-supplied clamped `ArchiveLimits` in `pack_oplugin_with_options` / `pack_oplugin_bytes`. Added regression tests for every finding (24/24 passing in `omnia-plugin`); re-verified `fmt`, workspace + `omnia-bench` `clippy`, `cargo test -p omnia-plugin -j 2`, `cargo deny check`, wiki tests (35/35), Rule-1/no-`#[allow]` audit, and `git diff --check`.
- **2026-11-29 · E1.1 · pass-3 review fixes:** Addressed all 5 pass-3 independent review findings on `ad9cdea`: (1) replaced full-prefix maps in `PathRegistry` with a component trie keyed by `(parent_node_id, folded_component)` and enforced `MAX_PATH_BYTES` (4 KiB) + `MAX_TOTAL_PATH_BYTES` (1 MiB) before allocating/folding (`EINV10`); (2) enforced `lfh_flags == cd_flags`, zeroed LFH crc/sizes + trailing data descriptor verification (`PK\x07\x08` signed and signatureless, 32-bit and ZIP64) when bit 3 is set, and strict non-overlap across all local record spans `[lfh_offset, record_end)`; (3) rejected ZIP64 archives whose non-sentinel legacy EOCD fields contradict the ZIP64 EOCD record; (4) preserved Windows verbatim and device drive roots (`C:\`, `\\?\C:\`, `\\.\C:\`) in `trim_trailing_windows_separators`; (5) stored `PluginManifest::api` as a validated `ApiRequirement` with `Serialize`/`Deserialize`, making `api_requirement()` and `is_api_compatible_with_host()` panic-free `const fn`s. Added regression tests for all 5 findings (29/29 passing in `omnia-plugin`); re-verified `fmt`, workspace + `omnia-bench` `clippy`, `cargo test -p omnia-plugin -j 2`, `cargo deny check`, wiki tests (35/35), Rule-1/no-`#[allow]` audit, and `git diff --check`.
- **2026-11-29 · E1.1 · pass-4 review doc alignment:** Updated `EK3` in [plugin-plan.md](plugin-plan.md) to document `MAX_MANIFEST_BYTES` (256 KiB), `MAX_PATH_BYTES` (4 KiB) and `MAX_TOTAL_PATH_BYTES` (1 MiB) per `AGENTS.md` ("Keep the plans true"), clearing the sole blocking doc finding from pass-4 independent review (`ca806664`; code already approved on Windows and Linux WSL). Wiki tests and `git diff --check` re-verified.
- **2026-11-29 · E0.3 · done (`ES1`):** Built standalone out-of-workspace `wasmtime 51.0.0` Component Model spike (`docs/measurements/E0.3/spike/`, minimal Cranelift-only features, 5/5 tests + clippy + fmt green; root `Cargo.toml`/`Cargo.lock`/`deny.toml` untouched) plus standalone licence-audit manifests for `wasmtime` + `wasmtime-wasi 51.0.0` (`p2`) and `wit-bindgen 0.63.0`. Audited all three profiles with `cargo deny check` on both `x86_64-pc-windows-msvc` and `x86_64-unknown-linux-gnu`: 0 security/unmaintained advisories, 0 copyleft-only crates, `wit-bindgen` passes unmodified `deny.toml` (0 errors), and adding `"Apache-2.0 WITH LLVM-exception"` to `[licenses] allow` at `HE1` (`E0.5`) resolves all 27 (`wasmtime` minimal) / 30 (`wasmtime` + `wasmtime-wasi` `p2`) rejected crates on both targets. Recorded non-reference Windows development measurements (certifies nothing, AGENTS rule 3) in [docs/measurements/E0.3.md](docs/measurements/E0.3.md): clean release build 249.2 s / 13.14 MiB binary; fresh-process cold `Engine::new` 0.144 ms (cold-to-first-call 0.753 ms, `EB1`); cached `.cwasm` load+instantiate 0.333 ms disk / 0.168 ms mem vs 5.464 ms compile (`EQ1`, 16–33× speedup); 1,000 typed WIT host↔guest calls 0.817 ms median run p99 (`EB3`, 0.55–0.82 µs/call); 10 ms epoch abort 10.131 ms (1-tick) and 250.432 ms (25-tick, flagging 24-tick headroom for `E2.2` `EB9`/`EK5`); isolated RSS delta +0.39 MiB engine-only, +1.27 MiB 1 instance, +1.46 MiB 5 distinct instances (`EB8`, +47 KiB WS / +92 KiB private marginal). All root workspace standard checks (`cargo fmt`, `cargo clippy`, `cargo test`, `cargo deny`), wiki unit tests, and Rule-1 scan pass.
- **2026-11-29 · E0.3 · review fixes:** Addressed all 6 findings from independent review of `d64dc8d`: (1) `run.ps1` and `run.sh` now strictly refuse any existing output directory (even with `-OutDir` / explicit path arg); (2) enforced `.cwasm` cache provenance and immutability directly in `spike_bench` (`write_verified_cache` + `verify_and_lock_cwasm` verifying executable SHA-256, `ENGINE_CONFIG_TAG`, per-campaign CSPRNG token MAC, read-only permissions, and Windows `FILE_SHARE_READ` lock handle across `Component::deserialize_file` inside a private per-campaign temp dir); (3) `bench` now writes `order.txt` before rep 0 and flushes `timings.csv` per completed case, and `run.ps1`/`run.sh` capture `conditions-after` and `status-<label>.json` (`complete` vs `incomplete`) while preserving failing exit codes; (4) added `docs/measurements/E0.3/run_audit.py` recording exact `--locked --target --format json` commands, RustSec advisory DB commit `05e4504a7e156a2c313ce29dd5b4c15cd76ce1dc`, and 12 path-redacted raw NDJSON diagnostics under `results/audit/raw/`; (5) scoped `EB1`/`EB3` claims in [docs/measurements/E0.3.md](docs/measurements/E0.3.md) to the standalone fixture and framed the 24-tick `EK5` deadline as an unmeasured proposal for `E2.2`; (6) made `process_memory()` fail closed on missing `/proc/self/status` counters and split Windows `private_bytes` from Linux `rss_anon_bytes`. Re-ran 7/7 spike tests + clippy (zero `#[allow]`), refreshed the Windows campaign (`build 272.9 s`, `13.17 MiB`, cold init `0.142 ms` / `0.676 ms` total, `cached_load_file` `0.305 ms`, `calls_1000` `0.556 ms`, epoch abort `10.238 ms` / `250.424 ms`, 5-instance RSS `+1.54 MiB`), deleted local `spike/target`, and re-verified root `cargo deny check`, `cargo fmt`, wiki unit tests, `git diff --check`, and Rule-1 scan.
- **2026-11-29 · E0.3 · review fixes (pass 2):** Addressed all 6 findings from pass-2 independent review of `e4eab00`: (1) upgraded cache authentication to RFC 2104 HMAC-SHA-256 keyed by the campaign CSPRNG `OMNIA_E03_CACHE_TOKEN` everywhere (including `bench`), eliminated path-reopen TOCTOU via `read_verified_cwasm_bytes` → `Component::deserialize` for `cold-start`/`rss-probe`/`cached_load_mem` and Linux sealed `memfd` (`F_SEAL_SHRINK|GROW|WRITE|SEAL`) / Windows `FILE_SHARE_READ`-only lock for `cached_load_file`; (2) switched `run.ps1` output-dir creation to atomic Win32 `CreateDirectoryW` and copied `spike_bench` into each campaign's private temp dir (read-only + hash-pinned) in both `run.ps1` and `run.sh`; (3) moved `try/catch/finally` and `trap on_exit EXIT` immediately after output-dir creation, eliminated `Write-Error` masking in `run.ps1` (verified via induced exit-42 self-test), replaced `head -8` with SIGPIPE-safe `awk 'NR <= 8'` in `run.sh`, and made failed `conditions-after` mark `status=incomplete` and fail non-zero; (4) hardened `run_audit.py` to fetch DB once, pin the single advisory-db git commit before and after 12 `--frozen --show-stats` runs, and validate all 12 complete 4-check JSON summaries; (5) reported both runtime-only (`0.564 ms`) and with-verification (`62.537 ms`) cold-start totals plus exact 250 ms sample split (`5/20 < 250 ms`, `15/20 >= 250 ms`, `10/10` run p99s `> 250 ms`) in [docs/measurements/E0.3.md](docs/measurements/E0.3.md); (6) rejected `RssAnon == 0` in `parse_proc_status` (unit-tested) and removed the last `#[allow(non_snake_case)]` by using snake_case `#[repr(C)]` fields (0 `#[allow]` across the entire spike crate). Refreshed Windows campaign (`227.7 s` build, `13.17 MiB`, `cached_load_mem` `0.047 ms`, `cached_load_file` `0.284 ms`, `calls_1000` `0.553 ms`, epoch abort `10.169 ms` / `250.510 ms`, 5-instance RSS `+1.48 MiB`), deleted `spike/target`, and re-verified all spike/workspace/audit/wiki/Rule-1 checks.
- **2026-11-29 · E0.3 · review fixes (pass 3):** Gated `VerifiedEntry.path` with `#[cfg(windows)]` in `docs/measurements/E0.3/spike/src/lib.rs` (clearing the sole blocking Linux `dead_code` clippy warning from pass-3 review on `d733055`) and switched `memfd_create` `name` parameter to `*const std::ffi::c_char`. Re-verified fmt, clippy (`-D warnings`) and 7/7 tests on Windows and Linux (Orion), plus wiki tests and `git diff --check`.
- **2026-11-29 · E0.4 · needs-human (`ES2`):** Implemented `bench spike plugin-surface` (`crates/omnia-bench/src/spike/plugin_surface.rs`, wired in `spike/mod.rs` and `main.rs`) with an out-of-process `--sidecar` subprocess, OS IPC (Windows named pipes with `PIPE_REJECT_REMOTE_CLIENTS`; Linux `0600` UDS) authenticated by a per-launch 256-bit CSPRNG bearer token over stdin (`EK10`), a triple-buffered 1280x800 BGRA8 shared-memory ring (`ED4`), GPUI `paint_image`/`drop_image` presentation above a cached `1k` `SheetView` (`UB3`), real pointer/key input round-trip measurement, `60 s` RSS soak (`EB8`), and `10 s` zero-damage idle check (`UB4`). Audited pinned GPUI (`15d136bf8e72ae43b284183ec46940c009460f5c`): `paint_surface`/`PaintSurface` are macOS/iOS-only, `DirectXRenderer::draw_surfaces` and `WgpuRenderer`'s `PrimitiveBatch::Surfaces` are no-ops, and `PlatformAtlas` has no external GPU texture import, confirming zero-copy in-scene GPU sharing strictly triggers `Q7` (`G11`). Recorded Windows non-reference diagnostic campaign (ASUS TUF F16, i7-14650HX, Intel UHD Graphics, Windows 11 25H2, 165 Hz, 125%, AC/Silent — certifies nothing) in [docs/measurements/E0.4.md](docs/measurements/E0.4.md) and `docs/measurements/E0.4/windows-diag/`: `+2.003 ms` p99 compositing delta (`3.210 ms` vs `1.208 ms` baseline, `surface_paint_ms` p99 `2.038 ms`, off-thread SHM copy `0.525 ms`), flat `60 s` `60 Hz` soak (`3,587` uploads, private RSS `135.34 -> 139.56 MiB`, slope `-11.19 MiB/min`, Rust heap `29.45 MiB`), `1`-frame pointer round-trip across all 10 runs (`1.400 ms` pointer / `1.663 ms` key IPC RTT p99), `0` idle frames over `10 s` with `5` heartbeats, `0` pointer-phase `SheetView` paints (`1` on the single `G17` key switch), and `--features scene-counts` evidence that `drop_image(prev)` (`recreate`, `153 MiB`) avoids a `421 MiB` D3D11 driver staging growth seen with a `1x1` keeper sentinel. Added one-command Orion runner `docs/measurements/E0.4/run.py`; awaiting Orion Wayland campaign (`AGENTS.md` rule 3) before `HE1`. Added direct `image = { version = "0.25", default-features = false }` edge to `omnia-bench` (MIT OR Apache-2.0, already in `Cargo.lock` and `canvas-plan.md` section 10).
- **2026-11-29 · E0.4 · review fixes:** Addressed all independent pass-1 review findings on `a506fa0`: (1) bounded both `accept` and the `Hello` bearer-token exchange under `HANDSHAKE_TIMEOUT` on Linux (`set_read_timeout`/`set_write_timeout`) and Windows (`accept_authenticated` inside the accept thread with mutex-guarded `GuardedHandle` serialising `CancelIoEx` against `CloseHandle`), plus unit test `ek10_handshake_times_out_when_peer_stalls_without_hello`; (2) hardened `EK10` transport & SHM against local squatters/cross-user access (128-bit CSPRNG random name suffix, Windows owner-only `D:P(A;;GA;;;<SID>)` DACL on pipes and file mappings, `FILE_FLAG_FIRST_PIPE_INSTANCE`, `ERROR_ALREADY_EXISTS` refusal; Linux `0700` `$XDG_RUNTIME_DIR/omnia/` dir with UID/symlink check and `SO_PEERCRED` peer UID verification); (3) replaced `&[u8]`/`&mut [u8]` shared-memory slices with raw-pointer `copy_nonoverlapping` + `Acquire`/`Release` fences; (4) replaced `previous_to_drop: Option<Arc<RenderImage>>` with `current_painted` + `retired_to_drop: Vec<Arc<RenderImage>>` so back-to-back frame installs cannot drop an uploaded image from `drop_image` tracking; (5) added RAII `ChildGuard` in `SidecarClient::spawn` to kill and reap the sidecar on any early error including thread-spawn failure; (6) refreshed Windows diagnostic campaign (`docs/measurements/E0.4/windows-diag/`, `+1.624 ms` p99 compositing delta, `3,595`-upload `60 s` soak drift `+0.32 MiB`, `1` GPUI-frame pointer & key round-trips across 10/10 runs, combined input-to-present p50 `11.475 ms` / p99 `13.674 ms`, `0` idle frames) and `--features scene-counts` atlas probe (`docs/measurements/E0.4/windows-atlas-probe/`, `recreate` `165.04 MiB` vs `keeper` `419.02 MiB` plus `binary-fingerprint.json`) from finalized source `791109d` so recorded `source_sha256` matches committed `crates/omnia-bench/src/spike/plugin_surface.rs` verbatim; (7) clarified input-to-present detection lag, GPUI-frame counting, and `EK10` `6,000 ms` missed-heartbeat deferral to `E4.1` in [docs/measurements/E0.4.md](docs/measurements/E0.4.md). Status remains `needs-human` awaiting Orion reference run.
- **2026-11-29 · E1.2 · done:** Implemented `TrustStore` (`crates/omnia-plugin/src/trust.rs`) and `PluginHost` (`crates/omnia-plugin/src/registry.rs`) plus `E1.2` error variants (`error.rs`), re-exports (`lib.rs`), and 14 integration/property tests (`tests/trust_registry.rs`), reusing already-approved `ron = "0.12"` (zero new external crates in `Cargo.lock`, zero `deny.toml` edits, GPUI-free `EINV1`). `TrustStore` persists `<config_dir>/plugin-trust.ron` via exclusive temp-file + `sync_all` + atomic rename (`EK11`, `UD10`) with strict schema v1, unique-key/unique-set, no-follow symlink/reparse-point, and 4 MiB size enforcement; isolates `UserGlobal`, `DevDir`, and per-workspace trust scopes (`ED7`, `EINV8`); tracks granted capabilities, `net.hosts` allow-lists, Level 1 Wasm memory caps, Level 2 `bin/<os>-<arch>/` directory-tree SHA-256 pins, and optional Ed25519 signature metadata (`EQ4`); and stages verified Level 2 binaries into immutable read-only `<cache_dir>/omnia/trusted-bin/<sha256>/` with written-byte + on-disk handle-anchored hash verification and atomic directory promotion (`ETC-sidecar-trust`, `EINV8`). `PluginHost` discovers unpacked folders and `.oplugin` archives deterministically across user-global, workspace-local, and dev link dirs with `UserGlobal < Workspace < DevDir` shadowing (`ED8`, `ED12`), refuses same-scope duplicate `plugin_id`s deterministically, enforces `EK12` host API version compatibility and sidecar target checks, enforces workspace untrusted isolation and capability/net-host/memory/level/digest upgrade re-consent (`ETC-consent-gate`, `EINV8`), and manages `Discovered`/`UntrustedWorkspace`/`PendingConsent`/`Ready`/`Active`/`Disabled`/`Faulted`/`Incompatible`/`Failed` lifecycle states plus `--safe-mode` (`ED13`). Verified `EINV1`, `EINV8`, `EINV9` (proptest shuffled discovery), `ETC-consent-gate`, `ETC-sidecar-trust`, `EK12`, and all standard checks (`cargo fmt --all --check`, workspace + `omnia-bench` `clippy -- -D warnings`, `cargo test -p omnia-plugin -j 2` 43/43 passing, `cargo deny check`, wiki tests 35/35, Rule-1/no-`#[allow]` scan, `git diff --check`) on Windows; nothing benchmarked.
- **2026-11-29 · E1.2 · review fixes:** Addressed all 3 blocking findings and 2 polish items from pass-1 independent review of `49ad39e`: (1) preserved `Faulted` quarantine state across `PluginHost::rediscover()` keyed by `(scope, path, tree_digest, archive_digest)` so crashed plugins stay quarantined until explicit `reload_faulted()` or an on-disk rebuild (`ED13`); (2) made `collect_container_candidates` count only actual plugin candidates (ignoring unrelated regular files) and deterministically refuse an overflowing container directory (`> 1,024` candidates or `> 65,536` raw entries, discarding buffered per-entry diagnostics) instead of silently loading an unsorted subset (`EINV9`); (3) rejected `TrustedSignature.verified == true` in `validate_trusted_signature` across `record_consent`, `grant_consent`, `TrustStore::load`, `from_ron_str`, and `save` until cryptographic Ed25519 verification lands (`EQ4`); (4) added parent-directory `sync_all()` on Unix after atomic rename in `TrustStore::save`; (5) lexically normalized `.` and `..` in `dev_dirs` and container roots (without following leaf symlinks) so aliased dev paths deduplicate cleanly. Added 4 regression tests (47/47 passing in `omnia-plugin`); re-verified `fmt`, workspace `clippy -- -D warnings`, `cargo test -p omnia-plugin -j 2`, `cargo deny check`, wiki tests (35/35), Rule-1/no-`#[allow]` scan, and `git diff --check`.
