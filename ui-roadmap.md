# Omnia application UI: roadmap for agents

The task list for the application shell. The reference for every `U`-prefixed id used here
(`UB`, `UK`, `UG`, `UD`, `UINV`, `UTC`, `US`, `UQ`) is [ui-plan.md](ui-plan.md). Ids without a
`U` are in [canvas-plan.md](canvas-plan.md) and [canvas-roadmap.md](canvas-roadmap.md);
`W`-prefixed ids are in [wiring-plan.md](wiring-plan.md) and [wiring-roadmap.md](wiring-roadmap.md).

This roadmap runs beside the canvas and wiring roadmaps. Most of it needs nothing from them; the
table under "Where each task fits" says which tasks wait for which canvas or wiring task.

## How to work a task

The same steps as the canvas roadmap: pick a `todo` task whose dependencies are all `done` (a
`needs-human` dependency is not `done`), mark it `doing`, read what **Read** names, do **Do**
inside **Owns**, run the standard checks and the **Done when** checks, set the status, and add
one log entry at the end of this file.

Statuses: `todo`, `doing`, `done`, `blocked (reason)`, `needs-human`.

## Rules

Canvas roadmap rules 1 to 12 and AGENTS.md apply, with branch names `task/<id>-<slug>`, for
example `task/U1.4-actions`. Five more:

13. **Build from the plan.** The decisions are ui-plan.md section 6; the scenarios in section 8
    are the expected results. A test asserts the `UTC` result, not a variant of it.
14. **The shell never edits a document directly.** It calls `SheetCanvas` methods, or
    `Doc::undo` and `Doc::redo` until U5.1 (UINV14). A canvas method that does not exist yet is
    a disabled menu item, not a workaround.
15. **One registry.** No menu item, toolbar button, tooltip shortcut or key binding is written
    outside `actions.rs` and `keymap.rs` (UD3).
16. **No colour literals, no new crates.** Colours come from `omnia-theme` through
    `theme::color` (UINV1). A dependency outside ui-plan.md section 11 needs its licence logged
    first.
17. **Keep the plans true.** A task that changes a constant, decision or signature updates
    ui-plan.md in the same pull request, and the canvas or wiring plan too if section 14 lists
    the item.

## Standard checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings
cargo test --workspace
cargo deny check
```

Window tests skip themselves when `OMNIA_HEADLESS_CI` is set; simulated-input tests on GPUI's
test platform run everywhere, CI included (ui-plan.md UD21). Golden tests run on the Windows
development machine. Reference runs need the owner at the Orion laptop: prepare a one-command
script and ask for the run.

## Lanes

| Lane | Owns | Needs GPUI |
| --- | --- | --- |
| `shell` (new) | `crates/omnia-app/` | Yes |
| `doc` | `crates/omnia-doc/` files a task names | No |
| `assets` | `crates/omnia-theme/` overlay tokens, `vendor/tabler-icons/`, `THIRD_PARTY.md` | No |
| `bench` | `crates/omnia-bench/src/ui.rs` and the `--shell` options, `xtask/src/golden.rs`, `tests/golden/shell/`, `docs/measurements/U*.md` | Yes |

The `canvas` lane keeps `crates/omnia-canvas/`. Shell tasks touch no file there; what the shell
needs from the canvas is requested through ui-plan.md section 14 and lands in canvas tasks.

## Milestones

Each is about a week and ends in a gate. The order puts a shell that matches the workspace
mockup first (U1), then File and Edit actions on real documents (U2).

| # | Delivers | Gate task | Gated |
| --- | --- | --- | --- |
| U0 | Owner review, plan changes applied, spikes US1 to US5 | U0.6 | UD1 (Linux), UD2 popover placement, UD18 readout design |
| U1 | Workspace shell matching the mockup: chrome, menus, toolbar, tabs, strip, docks, status bar; action registry; shell goldens | U1.10 | UB1, UB2 (menus, panels), UB3, UB4, UB5; UINV1 to UINV4; UH2 |
| U2 | Documents: tabs, new, open, save, save as, close and quit prompts, Edit actions, recent files, autosave and recovery | U2.8 | UB10; UINV5 to UINV10, UINV13, UINV14; the file `UTC`s |
| U3 | Text field, theme switching, Preferences (with WD12), Home, First boot, contrast | U3.8 | UB1 (Home), UB7; UINV11; UH3 |
| U4 | Instrument frames, part picker, small sizes, scale factors, keyboard and focus, Home previews | U4.7 | UB2 (popovers, dialogs), UB3 (instrument drag, resize), UB8; UINV12 |
| U5 | Integration as canvas tasks land; final report on `1k` and `10k` sheets | U5.6 | All UB with real sheets; UH4 |

## Dependency overview

```
U0.1 [UH0] -> U0.2
U0.3 [UH1], U0.4, U0.5 -> U0.6
U1.1 -> U1.2 -> U1.3 -+-> U1.5 (needs U0.6) -+
U1.1 -> U1.4 ---------+-> U1.6 ------------+-+-> U1.7 -> U1.8 -> U1.9 [UH2] -> U1.10
U1.7 -> U2.2 -> U2.3 -> U2.4 -> U2.5 -> U2.8          T5.1 -> U2.1 -> (U2.2 switches to cursors)
U1.7 -> U2.6 -> U2.7 -> U2.8
U1.3 -> U3.1 ; U1.7 -> U3.2 ; U3.1 + U2.6 -> U3.3 ; U3.1 + U2.6 -> U3.4 -> U3.5
U3.2 -> U3.6 ; U3.4 + U3.5 + U3.6 -> U3.7 [UH3] -> U3.8
U1.7 -> U4.1, U4.3, U4.4, U4.5 ; U1.6 -> U4.2 ; U3.4 -> U4.6 ; U4.1..U4.6 -> U4.7
T4.3 + T5.2 + T5.3 + T5.6 + U2.5 -> U5.1      T5.3 + U4.2 + P2.4 -> U5.2      T7.1 + U5.1 -> U5.3
W2.3 + U3.3 -> U5.4      T7.3 + U4.1 -> U5.5      T2.7 + U5.1 + U4.7 + U3.8 + U2.8 -> U5.6 [UH4]
```

## Where each task fits

Canvas rendering of document content (T2.5 and later) is blocked behind gates T1.6 and T2.8.
Nothing in milestones U0 to U4 waits for it: the shell runs around today's paper-and-grid sheet
(T1.4, T1.5), and documents load, save, count and undo through `omnia-doc` (T2.4, T5.1 code)
without being drawn.

| UI task | Waits for (canvas or wiring) | Can start |
| --- | --- | --- |
| U0.1, U0.3, U0.4 | nothing | **now** |
| U0.5 | T2.4 (done) | **now** |
| U0.2 | UH0 | after UH0 |
| U1.1 to U1.4, U1.6 to U1.10 | T1.5 (done) | **now** |
| U1.5 | U0.6 (spikes) | after U0.6 |
| U2.1 | T5.1 (done) | done (PR #70) |
| U2.2 to U2.8 | T2.4 (done) | **now** (after U1.7) |
| U3.1 to U3.8 | nothing | **now** (after their U dependencies) |
| U4.1, U4.3 to U4.7 | nothing | **now** (after U1.7) |
| U4.2 | T2.3 (done) for the symbol list | **now**; placing waits for U5.2 |
| U5.1 | T4.3, T5.2 (`undo`, `redo`, `CanvasHistory`, `set_overlay`), T5.3 (`delete_selection`), T5.6 (`select_all`) | after T5.3 and T5.6 |
| U5.2 | T5.3 (place tool), parts P2.4 (`Catalog::place_symbol`) | after T5.3 and P2.4 |
| U5.3 | T7.1 (`cut`, `copy`, `paste`) | after T7.1 |
| U5.4 | W2.3 (`set_wiring_prefs`, first consumer of the preferences) | after W2.3 |
| U5.5 | T7.3 (animated instrument content) | after T7.3 |
| U5.6 | T2.7 (sheets render at `10k`), and T3.4 for text | after T2.7 |

## Human checkpoints

| ID | When | What the owner does |
| --- | --- | --- |
| UH0 | U0.1 | Reads ui-plan.md. Answers UQ1 to UQ13 or leaves their defaults. Approves the section 14 changes, which U0.2 then applies. Nothing else waits for it. |
| UH1 | During U0.3 | At the Orion laptop, tries the spike window's drag, double-click, resize edges and buttons on KDE Wayland, and on the Windows machine its snap layouts. About fifteen minutes. |
| UH2 | During U1.9 | Approves the first workspace goldens against `workspace-graphite.png` and `workspace-gray.png`, including every UQ1 substitution. |
| UH3 | During U3.7 | Approves Home and First boot goldens against their mockups. |
| UH4 | After U5.6 | Reads the final UI report. |
| — | Each gate | Runs the prepared reference script at the Orion laptop with other apps closed. |

---

## Milestone U0: decisions and spikes

### U0.1 Owner review · done → UH0 (signed 2026-11-23)
- Lane: any · Depends: none · Read: ui-plan.md in full
- Owns: ui-plan.md section 13
- Do: set this task to `needs-human`. The owner answers UQ1 to UQ13 or keeps the defaults, and
  approves section 14. Record each answer in section 13 with its date.
- Done when: every UQ row has an answer or "default kept", dated.

### U0.2 Make the plans agree · done
- Lane: any · Depends: U0.1 · Read: ui-plan.md section 14
- Owns: the canvas-plan.md, canvas-roadmap.md, wiring-plan.md, wiring-roadmap.md and ROADMAP.md
  rows section 14 names
- Do: apply every row of section 14 as approved. Change no task that is already `done`; where a
  row touches one, add a dated note instead, as W0.3 did. Add the W2.3 follow-up for
  `set_wiring_prefs` to wiring-roadmap.md.
- Done when: no statement in the canvas or wiring files contradicts a `UD`; section 14 is marked
  applied with the commit.

### U0.3 Spike US1 and US5: chrome and goldens · done → UH1 (signed 2026-11-29)
- Lane: shell · Depends: none · Read: UD1, UG5, UG12, UD21, T0.8's G12 finding
- Owns: `crates/omnia-bench/src/spike/chrome.rs`, `docs/measurements/U0.3.md`,
  `docs/measurements/U0.3/`
- Do: `bench spike chrome --seconds 60` opens a 1440x900 window with the 36 px bar: drag area,
  three buttons, a menu label that opens a deferred popover, resize edges on Linux. Log the
  granted decorations, every resize and move, and button results. On Windows, render the window
  with the popover open through `render_to_image` and save the PNG.
- Done when: the measurement file records, per machine, which gestures worked (UH1) and whether
  the PNG shows the bar and the popover. Set `needs-human` until UH1 is done.

### U0.4 Spike US2 and US3: cached popover and readout allocations · done
- Lane: shell · Depends: none · Read: UD2, UD18, G6, B10, Q5, T1.5's `status_bar.rs`
- Owns: `crates/omnia-bench/src/spike/shell_cache.rs`, `docs/measurements/U0.4.md`
- Do: over the `empty` sheet, a cached prototype menu bar whose popover is a `deferred` child,
  and a prototype `Readout` element in a cached status view fed by `CanvasEvent::Status`. Hover
  across labels for 300 frames; run the `pan` script for 600 frames. Count `SheetView` paints,
  view renders and allocations in our render and paint scopes.
- Done when: the file states sheet paints during the hover (expected 0), whether the popover
  occludes the sheet's hitbox, and allocations per frame of our code in the readout path.

### U0.5 Spike US4: save and load timing · done
- Lane: bench · Depends: none · Read: UB10, D8, T2.4
- Owns: `crates/omnia-bench/benches/doc_io.rs`, `docs/measurements/U0.5.md`
- Do: criterion benches of `Doc::save` into a `Vec<u8>` and `Doc::load` from bytes for `1k` and
  `10k`; file sizes. Run on the Windows machine and, under section 2.1, on Orion.
- Done when: the file has p50, p99 and size per sheet and machine, and says whether UI-thread
  serialisation meets UB10 on Orion.

### U0.6 Spike results · done
- Lane: any · Depends: U0.3, U0.4, U0.5
- Owns: `docs/measurements/U0-results.md`, ui-plan.md (status words of UD1, UD2, UD18)
- Do: tabulate US1 to US5 against what each decides. Set UD1's Linux half to DECIDED or switch
  to its fallback; place popovers per US2; confirm or change UD18's readout design per US3; if US4
  misses UB10, log the request for a `DocSnapshot` in the doc lane.
- Done when: every `US` row has an outcome and ui-plan.md matches it.

## Milestone U1: the workspace shell

### U1.1 Theme plumbing and no literals · done
- Lane: shell, assets · Depends: none · Read: UD13, UINV1, UQ6, INV6, T1.2
- Owns: `crates/omnia-app/src/theme.rs`, `lib.rs`, `crates/omnia-theme/canvas-tokens.toml` (UQ6
  entries only) and the regenerated `generated.rs`
- Do: `ActiveTheme` global and `theme::color`; replace `STAGE_PAPER`, `STAGE_INK` and `rgb(..)`
  in `lib.rs` with tokens; route `status_bar.rs`'s colour helper through `theme::color`. Add the
  UQ6 overlay tokens and run `cargo xtask tokens`. Add the UINV1 test over
  `crates/omnia-app/src`.
- Done when: the UINV1 test passes and fails when a literal is planted; `xtask tokens` twice gives
  no diff; `omnia-app --frames 60` exits 0.

### U1.2 Icons and assets · done
- Lane: shell, assets · Depends: U1.1 · Read: UD17, UG14, `THIRD_PARTY.md`
- Owns: `crates/omnia-app/src/assets.rs`, `widgets/icon.rs`, `vendor/tabler-icons/outline/` (the
  UD17 additions), `THIRD_PARTY.md`
- Do: vendor the UD17 icons from Tabler 3.19.0; an `AssetSource` over `include_bytes!` for every
  icon; `Icon` drawing an icon at a size with a token colour.
- Done when: a test renders every icon name the registry and mockup use without a missing-asset
  error; `THIRD_PARTY.md` lists the additions.

### U1.3 Widgets · done
- Lane: shell · Depends: U1.2 · Read: UK3, UK12, UG7, UG8, UG9
- Owns: `crates/omnia-app/src/widgets/` (`button.rs`, `popover.rs`, `splitter.rs`,
  `tooltip.rs`)
- Do: icon button and group (UK3 sizes, active, hover, disabled, focus ring, `role`); text
  button (primary and plain); anchored popover with Esc and click-outside close; tooltip after
  500 ms showing label and shortcut; splitter with a 6 px hit area.
- Done when: headless tests cover each state, keyboard activation and Esc; hover changes notify
  only the widget's view.

### U1.4 Action registry, command state and keymap · done
- Lane: shell · Depends: U1.1 · Read: UD3, UINV3, UINV4, UINV5, T5.2, `gpui/docs/key_dispatch.md`
- Owns: `crates/omnia-app/src/actions.rs`, `keymap.rs`
- Do: the stage 2 action set, `ActionSpec`, `ACTIONS`, `CommandState` with `CanvasEdits` flags
  all off, `KeyContext`, and `default_bindings()`. Canvas tool actions are added as T5.2 lands
  (U5.1); until then the table lists them with `enabled` false.
- Done when: tests pass for UINV3 (every action in a menu; every mouse-reachable action has a menu
  path or binding), UINV4 (no conflicting bindings; a planted conflict fails), and a table test
  of `enabled` for every action over representative states.

### U1.5 Title bar and menu bar · done
- Lane: shell · Depends: U1.3, U1.4, U0.6 · Read: UD1, UD2, UK2, UG1 to UG6
- Owns: `crates/omnia-app/src/chrome/title_bar.rs`, `chrome/menu_bar.rs`, `key_target.rs` (UQ14);
  the `Nav*` actions and their `Shell` bindings in `keymap.rs` (`default_bindings()`, beside
  `FocusMenuBar`, not `ACTIONS`; including `VALID_CONTEXT_STACKS` and
  `UNMODIFIED_ALLOWED_CONTEXTS`); `KeyContext` in `actions.rs`, removing the `Menu` and
  `Instrument` variants (not focused contexts after UQ14, UD3); mouse-down focus suppression
  and pointer activation without `on_click` (UG16) in `widgets/button.rs`; yielding navigation
  keys in `widgets/text_field.rs`'s interceptor while an overlay is the key target; the focus calls of `parts/picker.rs` and the analysis picker in
  `chrome/toolbar.rs`
- Do: the `Nav*` actions bound once in `Shell` and the `KeyTarget` router of UD3 (UQ14), as a
  component `Shell` (the window root) hosts, so `Home` and `FirstBoot` reuse it outside any
  `Workspace` (U3.4, U3.5); migrate the part picker and analysis picker, which today call
  `Window::focus` on pointer open, on a second press, on Esc and on click-outside dismissal, to
  the router, so no pointer path or dismissal moves GPUI focus. Suppress GPUI's mouse-down defaults in the
  capture phase (a stateful `Div`'s pressed-state handler can refresh in bubble before a custom
  `on_mouse_down` runs); a click-outside dismissal that lands on the sheet must not let the sheet's
  mouse-down take focus while another chrome control holds it. UG17's modality refresh is UQ15
  (accepted): count it as `modality_paints <= modality_switches`, separately from shell paints. The 36 px row with logo, menus, title and window controls per UD1 and US1's outcome; menus
  from the registry with shortcut text from the live keymap; F10, Alt+letter, arrows, Enter,
  Esc; the close button goes through the close path (U2.4 completes it; until then it closes).
- Done when: UTC-menu-keys and UTC-menu-mouse pass headless with the menu bar and a focused
  `SheetCanvas` mounted under a test root that installs the `KeyTarget` router; the menu's shell-caused
  paints on `SheetView` are 0 (UQ15; modality paints counted separately, at most one per switch); opening and driving the part picker and analysis picker by pointer and
  keys, including closing them by second press, Esc and click-outside, leaves `SheetView`'s
  shell-caused paints at 0 (UQ15); Esc closes an open menu with the sheet focused and with a Tab-focused toolbar
  control focused; Enter activates the open menu's item (not the button) with a Tab-focused
  toolbar button focused, and Enter, Esc and arrows reach an open menu with a `TextField` focused;
  with the key target `Sheet`, a focused `TextField`'s arrows, Enter and Esc keep their editing
  meaning (UTC-type-r), and only yield to an overlay while one is the key target;
  pointer press and release on a chrome button, and opening, driving and dismissing the part picker
  by pointer (second press, click-outside, Esc; place flag off, so no row starts placement) with
  GPUI focus on another chrome control, leave that focus unchanged and `SheetView`'s shell-caused
  paints at 0 across press and release (UQ15); the UINV4 conflict test
  passes with the `Nav*` bindings; `debug_bounds` of the
  bar matches UK2.
- Note (2026-11-23, U4.2): Place > Part is built from `parts::picker::part_menu()` (categories in
  strip order, empty ones disabled) and the "In use" entries from `in_use_entries()`, so the menu
  mirrors the picker's popovers exactly.

### U1.6 Toolbar · done
- Lane: shell · Depends: U1.3, U1.4 · Read: UD3, UD19, UK3
- Owns: `crates/omnia-app/src/chrome/toolbar.rs`
- Do: the groups in UK3 order, generated from the registry; the place strip showing the twelve
  category buttons (disabled until U4.2); the "In use · N parts" picker; the analysis picker, Run,
  Pause, Stop and time pill in the UD19 unavailable state. The toolbar observes `CommandState`
  and renders only when a value it shows changes.
- Done when: a test flips each `CommandState` field and checks the toolbar renders exactly when a
  shown value changes; `debug_bounds` matches UK3.

### U1.7 Workspace layout, tabs, strip and docks · done
- Lane: shell · Depends: U1.5, U1.6 · Read: UD4, UD5, UD12, UK4, UK5, UK11, D7, G6
- Owns: `crates/omnia-app/src/shell.rs`, `workspace.rs`, `chrome/tab_strip.rs`,
  `instruments/strip.rs`, `panels/`
- Do: `Shell` with the workspace screen and a `ModalLayer` slot; the sheet area with the existing
  `SheetCanvas`; the instruments strip (buttons only); the tab strip with one tab, "+",
  modified dot and the three panel toggles; the Toolbox and bottom docks with stub panels,
  splitters and UK11 limits. Every region is a cached view (UD4).
- Done when: the real `Shell` hosts U1.5's `KeyTarget` router with the `Workspace` under it
  and UTC-menu-keys passes again against it; UINV2's test passes for chrome hover, toggles
  and strip hover (shell-caused sheet paints 0, UQ15);
  UTC-dock passes headless (a splitter drag paints the sheet at most once per frame); `debug_bounds` matches UK4, UK5, UK11
  at 1440x900.

### U1.8 Status bar beyond T1.5 · done
- Lane: shell · Depends: U1.7, U0.6 · Read: UD18, UK6, UQ8, T1.5's log entry
- Owns: `crates/omnia-app/src/status_bar.rs`, `readout.rs`
- Do: the UD18 slots; `Readout` for cursor, grid, zoom, simulation time and counts (counts read
  "— parts · — nets" until U2.2 supplies them); `StatusBar::follow`; status messages with UK12's
  lifetime. Keep T1.5's tests passing.
- Done when: a status update renders only the readouts view, never `SheetView` or the root;
  allocation-counting test: zero allocations from our code per readout update once warm (UB5).
- Note (2026-11-30, U2.2): `U2.2` landed before `U1.8` and tracks `(part_count, net_count)` on
  `Document` and `Workspace::active_counts()`, updating on tab activation and `DocumentEvent`.
  Until `U1.8` wires `StatusBar::follow` (for both `CanvasEvent::Status` and active document
  counts) in `Workspace::activate` and `Workspace::on_document_event`, `Workspace::activate`
  rebuilds `StatusBar::new(&new_canvas, ...)` so cursor/zoom follow the active tab.

### U1.9 Golden harness and workspace goldens · needs-human → UH2
- Lane: bench · Depends: U1.8 · Read: UD21, T3.2, G12, U0.3's result
- Owns: `xtask/src/golden.rs`, `tests/golden/shell/`, `crates/omnia-app/tests/golden_shell.rs`,
  `docs/measurements/U1.9.md`
- Do: extend the shared harness T3.2 landed (`tests/golden/`, `xtask/src/golden.rs`): render with `render_to_image` in both themes at 1.0,
  1.25 and 1.5; compare with committed PNGs (at most 0.1% of pixels differ by more than 2/255);
  `cargo xtask golden --update`. Render the workspace at 1440x900 with the paper-and-grid sheet,
  and produce side-by-side images with both workspace mockups and a list of every visible
  difference, including UQ1 substitutions.
- Done when: the test passes on unchanged code and fails when a toolbar group moves 1 px; the
  side-by-side is in the measurement file. Set `needs-human`; after UH2 approves, commit the
  goldens and set `done`.

### U1.10 Gate: milestone U1 · todo
- Lane: bench · Depends: U1.9 · Read: ui-plan.md section 2, canvas plan section 2.1
- Owns: `crates/omnia-bench/src/ui.rs` (extending the module created by U2.8 per `UQ16`, owner
  decision 2026-12-01), the `--shell` options of `start` and `run` (idle `--shell` lands with
  U2.8), `docs/measurements/U1.10.md` and its raw data and script
- Do: build `bench ui` with the `menus`, `panels`, `chrome-hover` and `resize` scripts and
  `sheet_paints` in its report. Run and record:

  | Budget | Command | Pass |
  | --- | --- | --- |
  | UB1 | `bench start --shell` and `bench start` | median < 400 ms; difference ≤ 80 ms |
  | UB2 | `bench ui --sheet empty --script menus\|panels` | dirty-to-present p99 ≤ one refresh |
  | UB3 | `bench ui --script chrome-hover\|resize` | `sheet_paints` 0; resize ≤ 1 per frame |
  | UB4 | `bench idle --shell --seconds 10` | 0 frames, 0 renders |
  | UB5 | `bench run --shell --sheet empty --script pan\|zoom` | `allocs_per_frame.ours == 0` |

- Done when: all pass on the reference machine at 100% and 125%. Elsewhere, or on a miss: record
  and set `needs-human`.

## Milestone U2: documents and files

### U2.1 History cursor and counts · done
- Lane: doc · Depends: T5.1 (`done` and merged) · Read: UD6, D2, INV4
- Owns: `crates/omnia-doc/src/undo.rs`, `doc.rs` (the five methods only), canvas-plan.md section 9
- Do: `history_cursor`, `can_undo`, `can_redo`, `part_count`, `net_count` as sketched in
  ui-plan.md section 10. The cursor is stored with each undo and redo entry; no-ops change
  nothing.
- Done when: a property test over random command, undo and redo sequences shows: two states have
  equal cursors exactly when one is reached from the other by undo and redo alone; the INV4 test
  still passes; UTC-saved-point and UTC-branch pass at the doc level.

### U2.2 Documents and tabs · done
- Lane: shell · Depends: U1.7 · Read: UD4, UD6, UINV6, UINV8
- Owns: `crates/omnia-app/src/document.rs`, `workspace.rs` (documents and tabs),
  `chrome/tab_strip.rs`
- Do: `Document` with its own `Doc` entity and `SheetCanvas`; several tabs; activate, next and
  previous tab; `HistoryMark::Revision` until U2.1, then `Cursor`; modified dot, title dot and
  `CommandState` from `DocumentEvent`; status counts from the active document (parts by
  `Doc::parts().count()` on change until U2.1; nets shown from U2.1).
- Done when: UTC-new and UTC-tabs pass headless; UINV8's property test (random switches with
  camera and selection changes between them) passes.
- Note (2026-11-23, U4.2): on activation and on each document change, call
  `PartPicker::follow_document` (through `Toolbar::picker()`) with the active `Doc`; until then the
  "In use" picker shows 0 parts.

### U2.3 File actions · done
- Lane: shell · Depends: U2.2 · Read: UD7, UD8, UG4, UG10, D8; ui-plan.md section 1 (parts
  note); parts-plan.md PD8, §14 (File > Open handoff)
- Owns: `crates/omnia-app/src/files.rs`, `main.rs`, `workspace.rs` (file handlers); if parts
  `P2.3` merged first, also ui-plan.md `UTC-open-bad` (rejected version 3 → 4)
- Do: New, Open (picker, several files, already-open), background load with a loading tab, Save,
  Save As with extension, atomic write, Close Tab, drop to open, paths on the command line,
  "Saved …" status message. If parts `P2.3` merged first (whichever of `P2.3` and U2.3 merges
  second does this, parts §14): File > Open calls `SymbolLibrary::check_doc` after `Doc::load`
  and refuses a file with an unknown symbol id, and `UTC-open-bad` uses version 4.
- Done when: UTC-open, UTC-open-twice, UTC-open-bad, UTC-open-drop, UTC-save-untitled,
  UTC-save-cancel and UTC-save-fail pass headless (and, when U2.3 merges after `P2.3`, the app-level
  `PTC-unknown-symbol` case); `write_atomic` leaves no temp file on any
  failure path (tested with a failing writer).

### U2.4 Dialogs, modal layer and toasts · done
- Lane: shell · Depends: U2.3 · Read: UD5, UD7, UD11, UINV7, UINV13
- Owns: `crates/omnia-app/src/dialogs/unsaved.rs`, `dialogs/error.rs`, `toast.rs`, `shell.rs`
  (`ModalLayer`)
- Do: the modal layer (scrim, focus, Esc, occlusion); the unsaved-changes dialog for one document
  and for several; the error dialog; toasts; close and quit through UD7, including
  `on_window_should_close`.
- Done when: UTC-close-dirty, UTC-quit-dirty, UTC-close-window and UTC-toast pass headless; a test
  shows keystrokes and clicks beneath an open dialog change nothing (UINV13).

### U2.5 Edit actions and enabled states · done
- Lane: shell · Depends: U2.4 · Read: UD3, UINV5, UINV14
- Owns: `crates/omnia-app/src/workspace.rs` (edit handlers), `actions.rs` (`enabled` functions)
- Do: Undo and Redo through `Doc::undo` and `Doc::redo` on the active document, notifying its
  canvas; Cut, Copy, Paste, Delete and Select All wired to the `CanvasEdits` flags, which stay off
  until U5.1 and U5.3. Add the UINV14 test (no `Doc::apply` in `omnia-app` outside tests).
- Done when: UTC-disabled passes; tests apply commands to a document through `Doc::apply` and
  check that the Undo menu item, Ctrl+Z and the toolbar button each undo once and update the
  modified state; UINV5 holds for every disabled action.

### U2.6 Preferences, recent files and window state on disk · done
- Lane: shell · Depends: U1.7 · Read: UD10, UD14, UINV10, WD12, WK10
- Owns: `crates/omnia-app/src/persist.rs`
- Do: `Dirs::from_env`, `Prefs` with `WiringPrefsFile` validated through `WiringPrefs`'s
  checked constructor, `RecentFiles` (UK13, camera per path), `WindowState`; atomic writes;
  missing and unreadable files per UD10. Tests use a temporary directory, never the real one.
- Done when: UINV10's round-trip tests pass; UTC-recent passes; an invalid threshold in a file is
  rejected and reported.

### U2.7 Autosave and recovery · done
- Lane: shell · Depends: U2.6, U2.4 · Read: UD9, UINV9, UK12
- Owns: `crates/omnia-app/src/recovery.rs`
- Do: the autosave timer (armed only while needed, deferred during input and gestures), recovery
  files and metadata, deletion on save, discard and clean quit, the launch-time offer (dialog in
  the workspace; Home's card comes with U3.4).
- Done when: UTC-recovery passes with GPUI's test clock; a test shows no timer exists while every
  document is saved or already autosaved (UINV9).

### U2.8 Gate: milestone U2 · done
- Lane: bench · Depends: U2.5, U2.7 · Read: UB6, UB10
- Owns: `crates/omnia-bench/src/ui.rs` (created here per `UQ16`, owner decision 2026-12-01, with
  `open`, `save`, `autosave`, `tabs` scripts and `bench idle --shell --docs --modified`; `U1.10`
  extends it later), `crates/omnia-bench/{Cargo.toml,src/lib.rs,src/main.rs}` (wiring `omnia-app`,
  `pub mod ui`, `bench ui` and `idle --shell`), `docs/measurements/U2.8.md`, `docs/measurements/U2.8/`
- Do: run every file `UTC` and UINV5 to UINV10, UINV13, UINV14 tests. On Orion: UB10 for `1k` and
  `10k` files (generated by T2.4); UB2's `tabs` script between two `1k` documents; UB4 with two
  documents, one modified (UTC-idle).
- Done when: all pass on the reference machine. The sheets draw only paper and grid until T2.5,
  so UB6 at `10k` is recorded here and gated in U5.6.

## Milestone U3: Home, First boot, preferences and theme

### U3.1 Text field · done
- Lane: shell · Depends: U1.3 · Read: UD16, UG13, `gpui/examples/input.rs`
- Owns: `crates/omnia-app/src/widgets/text_field.rs`, `THIRD_PARTY.md` (attribution)
- Do: a single-line field per UD16 in key context `TextField`.
- Done when: headless tests cover typing, selection, clipboard, Backspace and Delete, and
  UTC-type-r; paint makes no allocation once warm with unchanged text.

### U3.2 Theme switching · needs-human
- Lane: shell · Depends: U1.7 · Read: UD13, UG12, D7
- Owns: `crates/omnia-app/src/theme.rs`, every shell view's theme observation
- Do: View > Theme and `SetTheme`; `System` following the window appearance; `set_theme` on the
  active canvas and on others at activation.
- Done when: UTC-theme passes headless (each view renders once per switch; each open sheet paints
  once); the golden after a switch equals a fresh start in that theme.

### U3.3 Preferences and Help dialogs · done
- Lane: shell · Depends: U3.1, U2.6 · Read: UD14, WD12, WK10
- Owns: `crates/omnia-app/src/dialogs/prefs.rs`, `dialogs/shortcuts.rs`, `dialogs/about.rs`
- Do: Preferences per UD14, written on change; Help > Keyboard Shortcuts generated from the
  registry; About with the version and third-party notices from `THIRD_PARTY.md`. Wiring
  preferences are stored and validated; applying them to canvases is U5.4.
- Done when: UTC-wiring-prefs passes for storage and validation; the shortcuts list equals the
  registry's bindings.

### U3.4 Home screen · done
- Lane: shell · Depends: U3.1, U2.7 · Read: UD15, UK8, UQ3, UQ7, `design/build-omnia.mjs` Home
- Owns: `crates/omnia-app/src/home/mod.rs`, `home/sidebar.rs`, `home/cards.rs`
- Do: the sidebar and main panel per UD15 with plain thumbnails, Grid and List, search, Projects
  as folders, recovery cards, missing-file entries, the template row when samples exist; Home
  shown at launch, by Ctrl+Shift+H and when the last tab closes. Reuse the `Shell`-hosted
  `KeyTarget` router (U1.5, UD3) for `Nav*` handling on the `Home` stack outside any `Workspace`;
  this task does not build a second router.
- Done when: headless tests cover opening from a card, the list view, search filtering, a missing
  entry and a recovery card; columns follow UD12 as the window narrows.

### U3.5 First boot · done
- Lane: shell · Depends: U3.4 · Read: UD15, UK9, UQ9
- Owns: `crates/omnia-app/src/first_boot.rs`
- Do: the screen per UD15 with working Appearance (live previews) and Schematic symbols, reserved
  rows for sections 3 and 4, Enter to accept, "Start designing". Reuse the `Shell`-hosted
  `KeyTarget` router (U1.5, UD3) for `Nav*` handling on the `FirstBoot` stack outside any
  `Workspace`; this task does not build a second router.
- Done when: UTC-first-boot passes headless; choosing Gray before Enter writes it and the next
  screen is in Gray.

### U3.6 Contrast check · todo
- Lane: shell · Depends: U3.2 · Read: UD20, UINV11, UQ1
- Owns: `crates/omnia-app/src/theme.rs` (the declared pair list), its test
- Do: every view declares the (foreground, background) token pairs it draws, as a constant list;
  the test computes WCAG contrast from `omnia-theme` in both themes. Apply UQ1's answer, or its
  default substitutions.
- Done when: the UINV11 test passes and fails when a failing pair is declared.

### U3.7 Home and First boot goldens · todo → UH3
- Lane: bench · Depends: U3.4, U3.5, U3.6 · Read: UD21, U1.9
- Owns: `tests/golden/shell/` (Home, First boot, dialogs), `docs/measurements/U3.7.md`
- Do: goldens of Home (with fixtures for recent files), First boot, and each dialog in both
  themes at three scales; side-by-side images with the Home and First boot mockups and a list of
  differences.
- Done when: set `needs-human`; after UH3 approves, commit the goldens and set `done`.

### U3.8 Gate: milestone U3 · todo
- Lane: bench · Depends: U3.7 · Read: UB1, UB7
- Owns: `crates/omnia-bench/src/ui.rs` (`theme` script, `start --home`), `docs/measurements/U3.8.md`
- Do: `bench start --home --recent 20` (UB1); `bench ui --sheet 1k --script theme` (UB7, the
  sheet paper and grid only until T2.5); the UINV11 test.
- Done when: all pass on the reference machine; otherwise record and set `needs-human`.

## Milestone U4: instruments, placement, small sizes, scale and focus

### U4.1 Floating instrument frames · done
- Lane: shell · Depends: U1.7 · Read: UD5, UK10, D7, G6, T7.3
- Owns: `crates/omnia-app/src/instruments/layer.rs`, `instruments/strip.rs`, and the
  instrument layer mount, action routing and UTC-instrument test in `workspace.rs` after U2.5
  merges (owner approval, 2026-12-01).
- Do: `InstrumentLayer` and `FloatingFrame` per UD5: open from the strip with a static stub body,
  drag by the header, raise and make the key target on click without moving GPUI focus (UQ14),
  Esc returns the key target to the sheet, close, clamping after resizes.
- Done when: UTC-instrument passes headless (shell-caused sheet paints 0 throughout; at most one modality
  paint at the Esc after the click, UQ15).

### U4.2 Part picker · done
- Lane: shell · Depends: U1.6 · Read: UD2, UK3, T2.3's symbol list
- Owns: `crates/omnia-app/src/parts/picker.rs`
- Do: each place-strip button opens a popover of that category's built-in symbols (empty
  categories disabled); the "In use" picker lists symbols already in the active document with
  counts; Place > Part mirrors both. Choosing a symbol dispatches `PlacePart`, whose `enabled` is
  the `CanvasEdits::place` flag (off until U5.2).
- Done when: headless tests open each popover by mouse and keyboard; the In use count matches the
  document; with the flag off, choosing changes nothing (UINV5).

### U4.3 Small sizes · todo
- Lane: shell · Depends: U1.7 · Read: UD12, UK1, UK11
- Owns: `crates/omnia-app/src/chrome/toolbar.rs` (overflow), `chrome/tab_strip.rs` (scrolling),
  `panels/dock.rs` (collapse), `status_bar.rs` (dropping order)
- Do: the UD12 give-way order for toolbar, tabs, strip, status bar and docks; the 960x600 minimum.
- Done when: UTC-small passes headless at 1.0 and 1.5 (no overlapping `debug_bounds`); goldens
  at 960x600.

### U4.4 Scale factors · todo
- Lane: shell · Depends: U1.7 · Read: UB8, T7.4, plan section 11 of the canvas plan
- Owns: `crates/omnia-app/tests/scale.rs`
- Do: verify every chrome view at 1.0, 1.25 and 1.5 and across a live change; fix any
  device-pixel misalignment through `omnia-canvas`'s `snap_px` helpers (read-only use).
- Done when: UTC-scale passes for the shell (the sheet part is T7.4's).

### U4.5 Keyboard reach and focus · done
- Lane: shell · Depends: U1.7 · Read: UD20, UINV3, UINV12, UG8, UG9
- Owns: focus handles and roles in `crates/omnia-app/src/chrome/`, `instruments/`, `dialogs/`;
  `crates/omnia-app/tests/focus.rs`
- Do: tab order per UINV12 (keyboard focus moves only; pointer input keeps UQ14's key-target
  routing), visible focus ring, Esc returning focus, `id` and `role` on every
  chrome control.
- Done when: a headless test tabs through the whole workspace and lands on each stop in order; a
  test executes every registry action from the keyboard alone.

### U4.6 Home previews · todo
- Lane: shell · Depends: U3.4 · Read: UD15, D4, D5
- Owns: `crates/omnia-app/src/home/preview.rs`, `persist.rs` (preview summary in `recent.ron`)
- Do: at save, store a capped summary (at most 2,000 wire segments and part boxes, chosen) next
  to the recent entry; draw it on the card as quads in `stage/ink` on `stage/paper`.
- Done when: a golden of a card with a preview matches; `bench start --home --recent 20` still
  meets UB1.

### U4.7 Gate: milestone U4 · todo
- Lane: bench · Depends: U4.1 to U4.6
- Owns: `crates/omnia-bench/src/ui.rs` (`popovers`, `dialogs`, `instrument-drag` scripts),
  `docs/measurements/U4.7.md`
- Do: UB2 for popovers and dialogs; UB3 for `instrument-drag` and `resize`; UB8 goldens and the
  scale-change test; UINV12.
- Done when: all pass on the reference machine (goldens on Windows); otherwise record and set
  `needs-human`.

## Milestone U5: integration and final report

### U5.1 Edit actions through the canvas · done
- Lane: shell · Depends: T4.3, T5.2, T5.3, T5.6, U2.5 · Read: UD3, UINV14, T5.2's log entry
- Owns: `crates/omnia-app/src/workspace.rs` (canvas mounting and edit handlers), `actions.rs`,
  `keymap.rs`, and `crates/omnia-canvas/src/{input,overlay}.rs` (mount and share the sheet hitbox).
- Do: route Undo, Redo, Delete and Select All to the canvas methods; drive `can_undo`,
  `can_redo` and the modified state from `CanvasHistory` (T5.2's event type, which the canvas
  re-emits from its gesture owner after every effective edit, a drag's commit included),
  subscribing only through `SheetCanvas::subscribe_history`, which drops at delivery an event
  for a document the canvas no longer shows; put
  T5.2's action types `omnia_canvas::keymap::{Rotate, MirrorHorizontal, MirrorVertical,
  PlaceWire}` in `ACTIONS` in place of the placeholder types, so `default_bindings()` generates
  R, X, Y and W in `Sheet` exactly once, and register nothing from `omnia_canvas::keymap`
  (`standalone_bindings()` is for a canvas without the shell); add them to the menus (Rotate,
  Mirror, Wire); turn on the matching `CanvasEdits` flags.
- Done when: a simulated drag, then Ctrl+Z from the menu with focus in a dock, undoes it once
  (INV5 unchanged); the UINV4 check runs over the combined shell keymap, every binding the
  window registers, with T5.2's action types in it.

### U5.2 Placement · done
- Lane: shell · Depends: T5.3, U4.2, parts P2.4 · Read: T5.3; parts-plan.md PD11, §14 (`XD3`,
  `Catalog::place_symbol`)
- Owns: `crates/omnia-app/src/parts/picker.rs`, `actions.rs` (`place` flag), the placement
  provider wiring in `workspace.rs`, the `omnia-parts` dependency in `crates/omnia-app/Cargo.toml`
- Do: `PlacePart` sets the canvas tool to `Tool::Place(symbol)` and makes the sheet the key target
  (UQ14). Placement needs `Sheet`'s bindings (R, X, Y), so if GPUI focus is elsewhere (a
  Tab-focused chrome control) it then focuses the sheet: starting a canvas tool is not a
  shell-only change, and this costs at most one sheet repaint. With the sheet already focused no
  focus call is made. The In use count updates after placement. Install the canvas placement
  provider (`T5.3`) with one that calls `Catalog::place_symbol`, so the picker and Place > Part
  commit catalog definitions (parts §14).
- Done when: a headless test places a resistor from the toolbar and from Place > Part, and Ctrl+Z
  removes it; a generic op-amp committed through the picker carries its default binding; with
  the sheet focused beforehand, choosing the part causes 0 shell or focus sheet paints before the
  placement preview; with a toolbar control focused, at most one focus-caused paint (the move into
  the sheet). In both cases modality paints are counted separately under UQ15
  (`modality_paints <= modality_switches`, e.g. a Tab then a pointer choice is one switch).

### U5.3 Clipboard · done
- Lane: shell · Depends: T7.1, U5.1 · Read: T7.1
- Owns: `crates/omnia-app/src/workspace.rs` (clipboard handlers), `actions.rs` (`clipboard` flag)
- Do: Cut, Copy and Paste to the canvas methods; `has_clip` in `CommandState`.
- Done when: headless copy and paste between two tabs gives the same internal connectivity and no
  connection to the source (T7.1's rule).

### U5.4 Wiring preferences applied · todo
- Lane: shell · Depends: W2.3, U3.3 · Read: WD12, UD14
- Owns: `crates/omnia-app/src/workspace.rs` (preference propagation)
- Do: pass `WiringPrefs` to every canvas at creation and on change.
- Done when: UTC-wiring-prefs passes end to end, including a follow decision made at the
  threshold the dialog set.

### U5.5 Instrument content · needs-human
- Lane: shell · Depends: T7.3, U4.1 · Read: T7.3
- Owns: `crates/omnia-app/src/instruments/layer.rs` (hosting T7.3's content)
- Do: host T7.3's animated stub inside the frame from U4.1.
- Done when: T7.3's done-when holds with the frame from U4.1 and the full shell.

### U5.6 Gate: final UI report · todo → UH4
- Lane: bench · Depends: T2.7, U2.8, U3.8, U4.7, U5.1 · Read: ui-plan.md section 2
- Owns: `docs/ui-report.md`
- Do: measure UB1 to UB10 on the reference machine at 100% and 125% with real `1k` and `10k`
  sheets (after T3.4, with text), plus every UINV test and the goldens. One table: budget,
  measured value, pass or miss.
- Done when: the report exists. A miss is reported as a miss, with the measurement.

---

## Log

Append one entry per finished or blocked task. Newest last.

```
<date> <task id> <status> — what was done; numbers with hardware; deviations from the plan;
                             anything the next task needs to know.
```

2026-11-16 plan — ui-plan.md and ui-roadmap.md written. GPUI facts UG1 to UG14 read from source at
15d136bf. Contrast measured from the generated tokens (ui-plan.md UD20). Nothing else measured;
UD1's Linux half, UD2's popover placement and UD18's readout design wait for spikes US1 to US3.

2026-11-17 U1.1 done — `ActiveTheme` global, `ThemeChoice` and `theme::color` in
`crates/omnia-app/src/theme.rs` (UD13); `STAGE_PAPER`/`STAGE_INK` and the colour literals in
`lib.rs` replaced with `stage/paper`/`stage/ink` tokens; `status_bar.rs` colour helper routed
through `theme::color`. UQ6 default overlay tokens added (`brand/tile`, `brand/mark`,
`instrument/screen`, `focus/ring` as `stage/select`; 39 tokens total) and `generated.rs`
regenerated with `cargo xtask tokens` (twice, no diff). UINV1 source test over
`crates/omnia-app/src` passes and fails on a planted literal (verified, probe removed).
`omnia-app --frames 60` exits 0. All five standard checks pass on a Windows development
machine (certifies no reference budget). Deviations: `crates/omnia-app/tests/fonts.rs` and
`crates/omnia-theme/tests/tokens.rs` updated only to follow the removed constants and the
new token count. `System` resolves to Graphite until U3.2 follows window appearance.

2026-11-17 U1.2 done — Vendored the 13 UD17 Tabler Icons v3.19.0 outline SVGs into
`vendor/tabler-icons/outline/` and listed the additions in `THIRD_PARTY.md`. Implemented
`Assets` (`gpui::AssetSource` over `include_bytes!` for all 61 vendored icons, with
`icon_asset_path` and `icon_bytes`) in `crates/omnia-app/src/assets.rs`, and `Icon`
(`RenderOnce` over `svg()` at a logical size tinted with `omnia_theme::Rgba` via
`theme::color`) in `crates/omnia-app/src/widgets/icon.rs`. Added `omnia_app::application()`
calling `.with_assets(assets::Assets)` in `crates/omnia-app/src/lib.rs` and wired
`crates/omnia-app/src/main.rs` to use it. Verified all 61 mockup and registry icons via
`SvgRenderer` rasterization, `HeadlessAppContext` element drawing, and real hidden-window
`render_to_image` (`crates/omnia-app/tests/icons.rs`, skipping window readback when
`OMNIA_HEADLESS_CI` is set). On a Windows development machine (certifies no reference budget):
`cargo fmt --all --check`, `cargo deny check`, `cargo test -p omnia-app` (12 unit, `fonts`,
`icons` headless + `render_to_image`, 6 `navigation`), `OMNIA_HEADLESS_CI=1 cargo test -p
omnia-app --test icons`, and `cargo run -p omnia-app -- --frames 60` all pass. `cargo clippy`
matrix and full `cargo test --workspace` left to CI because C: dropped to ~0.6 GB free.
Deviations: added `crates/omnia-app/src/widgets/mod.rs`, updated `crates/omnia-app/src/main.rs`
for entry-point hookup, and added `crates/omnia-app/tests/icons.rs` (`[[test]]` in `Cargo.toml`)
for real-window readback mirroring `tests/fonts.rs`.
2026-11-17 U0.3 needs-human (UH1) — Added the standalone chrome spike (US1/US5, UD1,
UG5, UG12, UD21). The 1440 × 900 Windows window exited on schedule and the 1800 × 1125
readback at 125% shows the title bar, all three controls and the deferred File menu.
Owner approved the minimal CLI registration outside the listed files. Linux gestures
and Windows snap layouts await UH1. Report and raw evidence: docs/measurements/U0.3.md.
2026-11-17 U0.4 done — Windows non-reference spike `bench spike shell-cache` in
`crates/omnia-bench/src/spike/shell_cache.rs` (results in `docs/measurements/U0.4.md`, raw JSON
in `docs/measurements/U0.4/shell-cache-{nested,sibling}.json`; hardware: Windows 11 Home 26200,
Intel Core i7-14650HX, Intel UHD Graphics driver 32.0.101.7088, 1440x900 @ 1.25 scale, 165 Hz).
US2: 300-frame menu-label hover over the `empty` sheet gave 0 `SheetView` paints; the `deferred`
`.occlude()` popover inside `.cached()` `PrototypeMenuBar` occluded move/middle-drag/scroll
over the sheet on both fresh and root-notified cached replay (`replay_menu_renders = 0`,
`replay_popover_prepaints = 0`, `replay_popover_paints = 1`), confirming UD2's in-view placement
on Windows. US3: 600-frame `pan` (1 device px/frame) gave 0 `ours` allocations/bytes per frame
across `subscribe`, `render`, `layout`, `prepaint`, and `paint` using stack `FixedText<128>` and
cached Source Code Pro `ShapedLine` glyphs (`total` was 0 in `subscribe`/`render`/`layout`/
`prepaint`, and 0 p99 / max 1 [324 B on 4 of 600 frames] in `paint`). Note for U0.6/U1.8: GPUI's
`Window::mark_view_dirty` marks ancestor views dirty, so nesting `ReadoutsView` inside `.cached()`
`StatusBar` caused `status_bar_renders = 600`, whereas placing `StatusBar` and `ReadoutsView` as
sibling `.cached()` views in the bottom row dropped `status_bar_renders` to 0 and whole-frame
`total` allocs from 59 to 51 p50. All five standard checks pass on Windows; Orion certification
remains outside U0.4.
2026-11-17 U0.5 needs-human — added Criterion bench `crates/omnia-bench/benches/doc_io.rs` (`save_1k`,
`load_1k`, `save_10k`, `load_10k` over T2.4 `generate(..., 42)`), registered `doc_io` in
`crates/omnia-bench/Cargo.toml`, and prepared the frozen one-command Orion campaign
(`docs/measurements/U0.5/run.sh`, `summarize.py`) under canvas-plan section 2.1 CPU-only rules.
File sizes (RON v2): `1k` 505,548 B (`0.4821 MiB`), `10k` 5,079,273 B (`4.8440 MiB`).
Windows 10-pass non-reference diagnostic (i7-14650HX, 32 GB, Windows 11 Home 10.0.26200, AC,
Silent power scheme, shared session, certifies nothing): median of 10 run `p50`/`p99` (`n=100`
per pass) `save_1k` `1.330`/`1.480` ms, `load_1k` `4.771`/`5.211` ms, `save_10k` `13.724`/`15.082` ms
(range `13.863–50.079` ms), `load_10k` `50.710`/`52.954` ms. Nothing run on Orion; `needs-human`
until the owner runs `bash docs/measurements/U0.5/run.sh` on Orion to decide US4 / `UB10`
(`save_10k` < 33.3 ms p99 vs `DocSnapshot`).

2026-11-17 U2.1 doing — History cursor and counts (UD6, D2, INV4; ui-plan section 10 sketch). `History` in `crates/omnia-doc/src/undo.rs` now stores a `before`/`after` cursor pair with each undo and redo entry plus a never-reissued counter: an effective `apply` issues a fresh cursor, `undo`/`redo` move to the stored value, and validated no-ops and rejected commands change nothing (they never reach `push_undo`). Added the five `Doc` methods in `crates/omnia-doc/src/doc.rs` (`history_cursor`, `can_undo`, `can_redo`, `part_count`, `net_count`) and the matching canvas-plan.md section 9 sketch lines (applied after T2.5 PR #69 merged and this branch was updated to `a7e7b76`). Tests in `undo.rs`: a generative property test over random command/undo/redo sequences asserting undo/redo return to the exact earlier cursor, an effective apply always issues a fresh cursor (so a discarded branch's save point can never be reissued), equal cursor implies `content_eq`, and `can_undo`/`can_redo` match a model stack; plus doc-level UTC-saved-point and UTC-branch and no-op/count coverage. Status stays `doing` pending independent review.
2026-11-17 U1.4 done — Implemented the single action registry (`crates/omnia-app/src/actions.rs`)
and default keymap/conflict validator (`crates/omnia-app/src/keymap.rs`), exposed via
`crates/omnia-app/src/lib.rs` (UD2, UD3, UD19, UK2, UK3, UQ11). `ACTIONS` covers the full
stage 2 menu/toolbar/instrument set (`ActionSpec`, `TopMenu`, `ToolbarGroup`, `MenuPlace`,
`ToolbarPlace`, `KeyContext`, `Binding`, `CommandState`, `SimState`, and `CanvasEdits` with all
edit flags off by default; canvas tool actions `Rotate`, `MirrorHorizontal`, `MirrorVertical`,
`PlaceWire`, and `PlaceNetLabel` stay disabled via `enabled: never` until T5.2/U5.1 land).
`keymap::default_bindings()` builds GPUI `KeyBinding`s from `ACTIONS` plus `F10` ->
`FocusMenuBar` in `Shell`; `keymap::conflicts()` validates UINV4 using GPUI's
`KeyBindingContextPredicate::depth_of` against `VALID_CONTEXT_STACKS` and restricts unmodified
letters/digits/Space to `{Sheet, Menu, Dialog, TextField}`; `format_keystroke`, `format_keybinding`,
and `tooltip_for_action` format OS shortcuts via `Keystroke::unparse` (`Ctrl+S` style per UQ11).
Tests cover UINV3 completeness/menu/toolbar order/icons, UINV4 default pass and planted
same-context, parent-child co-active, global, chord-prefix, and disallowed bare-key failures,
a representative enabled/checked table across every action in `ACTIONS`, and headless GPUI key
dispatch across `Shell`/`Workspace`/`Sheet`. Deviations: `PlacePart` uses `omnia_doc::SymbolId`
(instead of `omnia_symbols::SymbolId`) matching `omnia-doc`'s type. All five standard CI checks
pass on a Windows development machine (certifies no reference budget).
2026-11-17 U1.3 done — Implemented the shell widget set in `crates/omnia-app/src/widgets/`
(`button.rs`, `popover.rs`, `splitter.rs`, `tooltip.rs`, exported from `mod.rs`): `ButtonGroup`
and `IconButton` (UK3 34 px group / 30x30 px buttons, active, hover, disabled with
`aria_description("unavailable")` and `tab_stop(false)`, 2 px `focus/ring` focus-visible ring,
`Role` / ARIA attributes), `TextButton` (`ButtonVariant::Primary` and `Plain`, optional icon,
shortcut hint, tooltip), `Popover` (`deferred` + `anchored` with `occlude()`, window-margin
clamping, Esc and click-outside dismissal, `tab_stop(false)` on container focus handle),
`Tooltip` (`TOOLTIP_DELAY` = 500 ms UK12, label + Source Code Pro shortcut hint, `Role::Tooltip`),
and `Splitter` (`SPLITTER_HIT_SIZE` = 6 px hit target, centered 1 px `rule` line, hover and
drag feedback, `Role::Splitter`). Headless tests in all four modules verify dimensions, states,
keyboard activation (`Enter`/`Space`), Tab skipping disabled controls, nested/child `Escape` and
click-outside close, 500 ms tooltip delay/hide/cancel, vertical/horizontal splitter drag, and
hover isolation (notifying only the widget's view with 0 root/sibling notifies or renders).
All five standard checks (`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`,
`cargo test --workspace`, and `cargo deny check`) pass on a Windows development machine
(certifies no reference budget).

2026-11-17 U1.6 done — Implemented the workspace Toolbar in `crates/omnia-app/src/chrome/toolbar.rs` (new
`chrome` module, wired in `lib.rs`; UD3, UD19, UK3). File/edit/zoom groups and the run controls are
generated from the U1.4 registry via `toolbar_actions` (labels, icons, shortcut tooltips and
enabled/checked all come from `ACTIONS`; clicks dispatch the registry action, disabled buttons
dispatch nothing per UINV5). The place strip shows the twelve mockup category buttons, all disabled
until U4.2, with nearest vendored Tabler glyphs (real symbol glyphs/popovers are U4.2/T2.3); the
"In use" picker is present at 158 px, disabled until U4.2, its count supplied through
`Toolbar::set_in_use_count` (notifies only on change). The analysis picker shows greyed "Transient"
and opens a popover with one disabled entry; Run (60x28 primary), Pause and Stop are disabled with
the UD19 "Simulation is not available in this build" tooltip while `SimState::Unavailable`, and the
74x24 time pill shows the UD19 placeholder with no dot. `Toolbar` observes the per-window
`CommandState` entity and re-renders only when its `ShownState` projection (enabled/checked of every
toolbar action, analysis enabled, sim state) changes. Headless tests flip every `CommandState` field
and assert exactly one render for shown values and zero for `tab_count`, dock toggles, `theme`,
`canvas_edits.delete` and `canvas_edits.place` (plus a same-value notify), `debug_bounds` asserts UK3
sizes/gaps/order at 1440x900, and click tests cover dispatch, disabled no-ops and analysis popover
Esc close. All five standard checks pass on a Windows development machine (certifies no reference
budget); `cargo run -p omnia-app -- --frames 60` exits 0. Deviations: the toolbar is not yet embedded
in the window (workspace layout is U1.7, as with U1.3/U1.4); U4.3 owns overflow at small sizes.
2026-11-22 U2.1 done — Status catch-up only; no code change. PR #70 (`t3/history-cursor-counts`) was merged on 2026-11-18 (merge `90383fa`) after its review on `t3/review-undo-history`, but the roadmap still read `doing`. The five `Doc` methods (`history_cursor`, `can_undo`, `can_redo`, `part_count`, `net_count`), the cursor property test `u2_1_cursor_identity_over_random_command_undo_redo`, and `utc_saved_point_at_doc_level` / `utc_branch_at_doc_level` are on `main`, and CI is green at `e09169b`. U2.2 can now use `HistoryMark::Cursor` from the start.

2026-11-22 U3.1 done — Added the single-line `TextField` (UD16, UG13) with a themed
placeholder and focus ring (UINV1), horizontal caret scrolling, keyboard and mouse selection,
clipboard editing, and GPUI IME composition with UTF-16 ranges. Line separators become spaces.
`TextFieldEvent::Changed` reports committed edits. Enter and Escape emit `Submit` and `Cancel`.
Updated UD3 to record that the focused field handles its editing keystrokes before keymap dispatch.
This keeps the shared bindings in the registry (UINV4). UTC-type-r verifies that lower- and
uppercase input reach the field while Rotate and document Undo/Redo remain inactive.
Attributed the GPUI input example in `THIRD_PARTY.md`.
Headless tests cover typing, navigation, selection, clipboard, deletion and IME composition.
The allocation test observed zero allocations in warmed Omnia paint code for both the placeholder
and populated text, with a caret and a selection. Formatting, workspace Clippy, bench Clippy with
`scene-counts,readback`, app tests, workspace tests and `cargo deny check` all passed on a Windows
development machine.
2026-11-23 U4.2 done — Part picker (UD2, UD4, UK3, UINV5). New `crates/omnia-app/src/parts/picker.rs` (`parts/mod.rs`, a `lib.rs` mod line, and an `omnia-symbols` path dependency in `crates/omnia-app/Cargo.toml`). `PartPicker` is a cached view holding the twelve place-strip buttons and the "In use · N parts" picker. Each non-empty category opens a popover of its built-in symbols from T2.3's library, and empty categories are disabled buttons. The "In use" list is `in_use_entries(doc)`: symbol, display name and count, ordered by name then lowest id. Its counts sum to `Doc::part_count`, and it is disabled while the document is empty. Choosing a row dispatches `PlacePart { symbol }`, gated by `place_part_enabled` (`CanvasEdits::place`, off until U5.2). With the flag off, every row is disabled and a direct `choose` re-checks `enabled` first, so nothing is dispatched (UINV5). Chosen, not in the plan: the symbol-to-category table `SYMBOL_CATALOG` (resistor, potentiometer and capacitor under Basic; diode under Diodes; op-amp under Analog; ground under Sources), with a test that keeps it complete. Place > Part is not built yet (U1.5 owns the menu bar); `part_menu()` and `in_use_entries()` are the data it must read so the menu and the popovers stay identical. Outside the owned files: `crates/omnia-app/src/chrome/toolbar.rs` (U1.6, done; U4.3 not started) now embeds `PartPicker` with `.cached(..)` at `PART_PICKER_WIDTH` in place of its disabled strip and "In use" button. `in_use_label` and the in-use count moved to the picker, and its tests were updated to match. Headless tests: every category and the "In use" picker open by mouse and by keyboard (Enter and Space; Esc returns focus to the button); a second press closes without reopening; the rows match `part_menu` and the document; flag off dispatches nothing, flag on dispatches once and closes; the picker renders on a place-flag flip only while a popover is open; hover across an open popover and the strip never re-renders a cached sibling. GPUI fact for the owner (pinned revision): `Window::focus` calls `refresh()`, and a refreshing window re-renders every cached view (`view.rs`, `!window.refreshing`). GPUI also focuses a focusable element on mouse-down. So any click on a focusable chrome control (the existing toolbar buttons too) and any popover that takes focus for Esc and Tab re-renders `SheetView`. This conflicts with UINV2 ("menu open"), UTC-instrument ("sheet paint count 0 throughout") and UTC-menu-keys as written. It needs an owner decision, recorded as a new UG fact, before U1.5, U4.1 and U4.5. Visuals use plain text rows (no symbol thumbnails) until the U3.7/U4.7 goldens. All five standard checks pass on a Windows development machine (certifies nothing).
2026-11-23 U4.2 review fixes — Independent review (GPT-6.2 Sol, PR #96). Fixed: (1) a second press that closes a popover through click-outside now leaves focus on its button, so Enter reopens it (before, focus stayed on the removed panel); (2) focus leaving an open popover closes it (`on_focus_out`, notify deferred past the draw), so Tab past disabled rows no longer strands an open popover out of Esc's reach; (3) the module comment no longer claims open and close spare the sheet, and states the GPUI focus-refresh fact instead. Regression tests for (1) and (2). Pending integrations recorded as notes on U1.5 (Place > Part reads `part_menu`/`in_use_entries`) and U2.2 (feed `follow_document` from the active document). Not changed: the same-tick suppression reset (a separate press before the executor ticks is swallowed; real input always crosses a tick, and the toolbar's analysis picker uses the same pattern); the PR attribution footer.
2026-11-23 U0.1 done — Owner review (UH0). The owner delegated every pending sign-off to the coordinating agent on 2026-11-23. ui-plan.md section 13 now has an Answer column: UQ1 to UQ13 keep their defaults, dated. Section 14 is approved as written, so U0.2 can start. New UQ14 records the decision U4.2 asked for: UINV2, UB3, UTC-menu-keys and UTC-instrument stay as written; pointer input in the chrome never calls `Window::focus`; open menus and popovers take their keys through the Shell root's key target; a keyboard focus move is not a shell-only change. Independent review found instrument clicks and F10 still moved focus; UD2, UD3, UD5, UTC-menu-keys, UTC-instrument and U4.1 now use a workspace key target with `capture_action` routing instead, paint counts unchanged. A second review asked for the routing to be specified and owned: UD3 now binds the overlay keys in `Workspace` and captures deeper actions such as `Sheet`'s Esc; U1.5 owns `key_target.rs` and migrates the part and analysis pickers; U1.7 re-runs UTC-menu-keys on the real workspace; U4.5 notes that only keyboard focus moves. A third review found the overlay bindings would fail the UINV4 validator and that Esc relied on a `Sheet` binding T5.2 has not made: navigation keys are now bound once in `Shell` to `Nav*` actions routed by the `KeyTarget` router, Esc leaves `Sheet` (T5.2 provides `SheetCanvas::cancel`, section 14 row updated), and U1.5 also owns the `Nav*` registry and keymap changes and the pickers' dismissal paths. A fourth review added: the router captures `Nav*` on the root so an open overlay wins over a Tab-focused button; `Nav*` actions live in `default_bindings()`, not `ACTIONS`; U1.5 suppresses mouse-down focus in `widgets/button.rs`; U5.2 focuses the sheet only when focus is elsewhere. A fifth review added: `Div::on_click` refreshes on press and release (new UG16), so chrome buttons activate from their own mouse handlers; a focused `TextField` yields navigation keys while an overlay is the key target; UQ14 records starting a canvas tool from outside the sheet (U5.2) as the one pointer-driven focus move; U1.5's check separates picker dismissal from placement. A sixth review found GPUI refreshes the whole window on every switch between mouse and keyboard input (new UG17), which no chrome design can avoid; that is recorded as UQ15 for the owner, with the invariants unchanged and affected tasks to go `blocked (UQ15)`. Its two nits (capture-phase suppression, click-outside over the sheet) are added to U1.5. If U1.5 cannot build that at the pinned GPUI revision it goes `blocked (UQ14)` and returns to the owner. UG15 records the GPUI fact behind it (from U4.2's log; sections 4, 6, 8 and 12 and U4.1 are outside U0.1's Owns line and is edited here because the U4.2 log asked for the fact to be recorded with the decision). A seventh review pass aligned UINV12's Esc clause and UINV4's allowed contexts with UQ14/UD3, owned removing `KeyContext::Menu`/`Instrument` and `UNMODIFIED_ALLOWED_CONTEXTS` in U1.5, dropped the unbound second traversal key, aligned the `KeyTarget` variants (`Sheet`, `Menu`, `Popover(id)`, `Instrument(id)`), made the router `Shell`-hosted so U3.4/U3.5 reuse it on `Home`/`FirstBoot`, and covered normal `TextField` editing with target `Sheet` in UTC-type-r and U1.5. Docs only; nothing measured.
2026-11-23 UQ15 answered — The owner accepted GPUI's input-modality refresh (UG17): a switch between mouse and keyboard input may paint `SheetView` at most once. Shell-caused paints stay 0. ui-plan.md UQ15, UB3, UINV2, UTC-menu-keys, UTC-instrument and the architecture note, and U1.5 here, now count these as `modality_paints <= modality_switches`, separately. GPUI is not patched. Docs only.
2026-11-23 UQ15 review fixes — An independent review found U1.5, U1.7, U4.1, UTC-menu-mouse and UTC-menu-keys still counted total sheet paints in scripts that switch input modality. They now count shell-caused paints (0) with modality paints bounded separately; the UQ15 answer defines the term once. UTC-menu-keys states that a fresh headless window starts in mouse modality at the pinned GPUI, so F10 is one switch.
2026-11-23 UQ15 review fixes (2) — U5.2's placement case now caps focus-caused paints at one and counts modality paints separately, so a Tab, then a pointer choice, is not double-counted.
2026-11-23 U0.5 done — Orion reference campaign (owner-approved, run remotely by the coordinating agent; canvas plan 2.1): frozen `run.sh` at `main` `0507b1c`, 10 rotating passes × 4 cases, AC and `performance` governor verified in all 80 snapshots, Baloo suspended. UB10 passes on Orion: `save_10k` median p99 27.314 ms (range 22.617–54.223) < 33.3 ms. `load_10k` median p99 111.4 ms (background executor per D8/UD7). Evidence in `docs/measurements/U0.5/orion-2026-11-23/`. U0.6 needs no `DocSnapshot` request for US4.
2026-11-25 U0.2 done — Applied every row of [ui-plan.md](ui-plan.md) §14 (approved at UH0) across `canvas-plan.md` (§1 out-of-scope, §9 `omnia-app` crate line, `Tool::ZoomArea` and `SheetCanvas::{select_all, cut, copy, paste, set_wiring_prefs}`, `INV6` `[T1.2, U1.1]`, `INV11`, `Q2`), `canvas-roadmap.md` (`Lanes` `shell`/`canvas`, dated notes on `done` tasks `T3.2`, `T4.3`, `T4.5`, `T5.1`, `T5.2`, `T5.3`, direct updates to `todo` tasks `T7.1` and `T7.3`, and new canvas-lane follow-up `T5.6`), `wiring-plan.md` (§1, `WD12`), `wiring-roadmap.md` (`W2.3` `SheetCanvas::set_wiring_prefs`), and `ROADMAP.md` (stages 2 and 4 UI links, `UQ3` and `UQ5` defaults recorded under open decisions). Follow-up owners recorded (two §14 items asked of already-`done` tasks were unbuilt on `SheetCanvas`/`Tool`): new canvas-lane task `T5.6` now owns `SheetCanvas::select_all` (`T4.3` follow-up) and `Tool::ZoomArea` (`T4.5` follow-up), and `U5.1` now depends on `T5.6`. Handoff for `U1.9`: `T3.2` landed the shared golden harness (`xtask/src/golden.rs`, `tests/golden/`) before `U1.9`, so `U1.9` should update its own description and `ui-plan.md` §10 (which still credit the initial harness to `U1.9`). Marked `ui-plan.md` §14 applied (PR #137). Docs only; nothing measured; wiki unit tests, Hard Rule 1 scan and `git diff --check` pass.
2026-11-29 U0.3 done — Owner completed `UH1` chrome-gesture verification (`US1`/`US5`, `UD1`, `UG5`, `UG12`, `UD21`) on both machines; raw logs added under `docs/measurements/U0.3/` (`orion-gestures.jsonl`, `orion-close.jsonl`, `windows-gestures.jsonl`) and tabulated in `docs/measurements/U0.3.md`. Orion reference laptop (`i5-7300U`, `HD Graphics 620`, Mesa `26.2.3-arch1.1`, `1920x1080@60.01Hz`, scale `1.0`, KDE Plasma Wayland): granted `Client` decorations with live `Tiling` flags; top-edge 6 px resize (`1440x900` → `1440x856` → `1440x871`), title-bar drag (`move_requested`, visually confirmed moves, drag-to-unmaximize, and half/quarter snaps `966x1036` / `966x524`), minimize (`Hidden` → `Visible`), maximize (`1920x1036`, `maximized: true`), deferred File menu popover, and close (`control: close` → `closed: window control`) all passed; owner confirmed the 6 px resize border and unshadowed frame are usable, keeping `UD1`'s client-drawn 36 px bar on Linux (no OS title-bar fallback needed). Windows dev machine (non-reference; `i7-14650HX`, `UHD Graphics` driver `32.0.101.7088`, `1920x1200@165Hz`, scale `1.25`): granted `Server` decorations; title-bar drag (`337` moved events), title-bar double-click, edge/corner resize, minimize (`Hidden` → `Visible`), maximize (`1536x912`, `maximized: true`), hover-maximize snap layouts, and deferred File menu popover all passed (alongside the 2026-11-17 `US5` readback PNG at 125%). Unblocks `U0.6` (`U0.3`, `U0.4`, and `U0.5` are now all `done`). Docs and raw logs only (zero Rust changes); wiki unit tests, `git diff --check`, and Hard Rule 1 scan pass.
2026-11-30 U0.6 done — Tabulated `US1`–`US5` against what each decides in `docs/measurements/U0-results.md` from `U0.3.md`, `U0.4.md` and `U0.5.md`, and updated `ui-plan.md` to match. Outcomes: `US1` (`U0.3`, `UH1` signed 2026-11-29 on Orion KDE Plasma Wayland + Windows) passed → `UD1` Linux half set to `DECIDED` (keep 36 px client-drawn bar, 6 px resize inset, unshadowed frame, `Decorations::Server` fallback kept as runtime guard); `US2` (`U0.4`, Windows non-reference) confirmed `sheet_paints = 0` and cached replay/occlusion → popovers stay inside `.cached()` `MenuBar` (`UD2`, no move to `ModalLayer`); `US3` (`U0.4`, Windows non-reference) confirmed `0` `ours` allocs/frame across subscribe/render/layout/prepaint/paint → `Readout` glyph cache kept (no shared-cell fallback), with `Readouts` placed as a **sibling** `.cached()` view of static `StatusBar` in the bottom row (`UD18`, `U1.7`/`U1.8`) so `mark_view_dirty` keeps `status_bar_renders = 0`; `US4` (`U0.5`, Orion §2.1 reference campaign 2026-11-23) passed `UB10` (`save_10k` median p99 `27.314 ms` < `33.3 ms`; `load_10k` `111.379 ms` stays on background executor) → no `DocSnapshot` request logged in the `doc` lane; `US5` (`U0.3`, Windows non-reference at 125%) passed `render_to_image` for chrome + deferred popover (`U1.9` captures via window handle without leasing the root entity). Scope note (AGENTS.md step 4): beyond `UD1`/`UD2`/`UD18` status words in `ui-plan.md`, also updated `ui-plan.md` §4 closing note, §5 diagram, `UD4` `StatusBar`/`Readouts` row, and §9 Spikes table (`Outcome` column) to satisfy Done-when ("every `US` row has an outcome and `ui-plan.md` matches it") and keep the plan true. Unblocks `U1.5` (and `U1.8`). Docs only (zero Rust changes); `git diff --check`, wiki unit tests, and Hard Rule 1 scan pass locally (standard Rust CI checks run in CI).
2026-11-30 U1.5 done — Title bar, menu bar and the `KeyTarget` router (UD1, UD2, UD3, UK2, UQ14, UQ15; UG15–UG17). New `crates/omnia-app/src/key_target.rs`: `KeyTargetRouter` (`KeyTarget::{Sheet, Menu, Popover(PopoverId), Instrument(InstrumentId)}`), installed once per window by the root (`install`, found again with `for_window`), a plain entity whose target changes notify nothing; overlays stack, and closing one returns the key target to the one below. `attach` puts a `capture_action` and a bubble `on_action` for every `Nav*` action on the root element: with an overlay the key target, the capture hands it the key and stops propagation (a Tab-focused button never sees Enter meant for an open menu, GPUI focus never moves); with `Sheet` the bubble handler runs `NavCancel` through `set_sheet_cancel` (for T5.2's `SheetCanvas::cancel`), moves focus on `NavNext`/`NavPrev` (UINV12), and propagates every other key so a focused control's key-down listener still gets it. `keymap.rs`: `NavUp`…`NavPrev` declared there and bound once in `Shell` in `default_bindings()` beside `FocusMenuBar` (not in `ACTIONS`), plus `OpenMenu { menu }` on Alt+F/E/V/P/S/T/R/W/H (first letters, distinct; no bare-Alt binding); `KeyContext::Menu` and `KeyContext::Instrument` removed from `actions.rs`, `VALID_CONTEXT_STACKS` and `UNMODIFIED_ALLOWED_CONTEXTS` (UINV4 now allows bare keys only in `Sheet`, `Dialog`, `TextField`). `widgets/button.rs`: `no_pointer_focus` calls `window.prevent_default()` in the capture phase (GPUI's focus-on-press and pressed-state listeners check it), and `IconButton`/`TextButton` activate from their own mouse-down/mouse-up (pressed state in `use_keyed_state`, notifying no view) and Enter/Space key-down, never `Div::on_click` (UG16). `widgets/text_field.rs`: the interceptor yields the eight navigation keys while `KeyTargetRouter::overlay_active`. `parts/picker.rs` and the analysis picker in `chrome/toolbar.rs` no longer call `Window::focus`: an open popover is `KeyTarget::Popover` (arrows/Tab move a highlighted row, Enter chooses, Esc closes), their triggers suppress mouse-down focus, and a click-outside that lands outside the picker is consumed so the sheet cannot take focus from it (one on the picker's own buttons still switches or closes). New `chrome/title_bar.rs` (`TitleBar`, `window_options`, `window_frame`, `drag_area`, `window_title`, `default_window_bounds`): 36 px row, logo tile at (12, 7), menu bar cached inside from x = 38 (label text at 48), centred title mirrored to `set_window_title`, minus/square/x controls 30 apart (hit boxes 30 wide, 8 px from the right edge, chosen); Windows uses `appears_transparent` and `window_control_area`; Linux requests `Client` decorations, drags with `start_window_move`, and `window_frame` applies the 6 px unshadowed `set_client_inset` border with `start_window_resize`; under `Decorations::Server` the controls are hidden and the row does not drag (US1 outcome). Close calls `remove_window` until U2.4. New `chrome/menu_bar.rs`: `MenuBar` (cached) draws the nine menus from `menu_actions` with group separators, registry submenus (Theme, Instruments), File > Open Recent (empty until U2.6) and Place > Part built from `part_menu()` and `in_use_entries()` (`follow_document`); panels are `deferred(anchored()…occlude())` popovers inside `MenuBar` (US2), hung from the label's corner and submenus from the row's right edge. Shortcut text is the last `Window::bindings_for_action` binding formatted with `Keystroke::unparse` (UQ11). F10 arms the bar, Alt+letter opens a menu, arrows/Tab move (disabled rows skipped), Right/Left open/close submenus or switch menus, Enter activates (re-checking `enabled`, UINV5), Esc closes one level; pointer press opens, second press closes, hover switches menus while open, release activates, and a press below the bar closes and is consumed. `MenuBar::attach_actions` registers F10/Alt handlers on the root. Headless tests (all on GPUI's test platform with a test root that installs the router, mounts `TitleBar`/`MenuBar`, `Toolbar` with both pickers, a focused real `SheetCanvas` and a `TextField`; sheet paints are `SheetCanvas` renders; each input-modality switch is an explicit step whose paints are counted as `modality_paints` and asserted `<= modality_switches`, UQ15): UTC-menu-keys (F10, Right ×2, Down, Enter runs View > Zoom In once; focus on the sheet throughout; `MenuBar` renders per move; 0 shell paints; one paint for the zoom); UTC-menu-mouse (hover across all nine labels opens each in the next frame, Esc closes, 0 shell paints; click-outside on the sheet closes without the sheet taking focus from a Tab-focused control; second press closes); part and analysis pickers opened and driven by pointer and keys and closed by second press, Esc and click-outside, plus a toolbar Save press and release, with focus on another chrome control: focus unchanged, 0 shell paints; Esc closes a menu with the sheet focused and with a Tab-focused toolbar button; Enter activates the open menu's item, not that button; Enter, Esc and arrows reach a menu from a focused `TextField`, and UTC-type-r with target `Sheet` keeps their editing meaning (also in `text_field.rs`); submenus; Alt+letter for every menu and bare Alt opening nothing; menus list every registry action once and skip disabled rows; Place > Part mirrors the picker; `debug_bounds` of the bar, logo, labels and controls match UK2; router unit tests (stacking, capture before a focused control, sheet-target cancel/Tab/propagation); button press/release keeps focus and renders nothing; UINV4 tests for the `Nav*` keys (bound once in `Shell`, planted conflicts fail) and access keys. UINV1's existing scan covers the new files. New GPUI fact UG18 (ui-plan.md section 4): `Window::dispatch_action` with nothing focused dispatches on the root node only, above the root view's element, so toolbar and menu commands need focus inside the root (the sheet, U1.7). Plan updates: UG16 consequence (pressed state in element state), UG18, UD2 access letters, Esc and pointer/click-outside rules, section 10 tree and `key_target.rs`/`Nav*` sketch. Scope note (AGENTS.md step 4): besides the Owns line, the U4.2 and U1.6 tests in `parts/picker.rs` and `chrome/toolbar.rs` now mount the router and a focused sheet stand-in (actions dispatch from focus, UG18); U4.2's `focus_leaving_an_open_popover_closes_it` is replaced by `esc_and_tab_reach_an_open_popover_wherever_focus_is`, which asserts the same guarantee (Esc always reaches an open popover) under UQ14 where popovers hold no focus to lose, and its keyboard row choice uses Down instead of `focus_next`; `keymap.rs`'s mutually-exclusive-contexts test uses `Panel`/`Dialog` in place of the removed `Menu`; `lib.rs` and `chrome/mod.rs` gained mod lines. U1.7 must install the router and the menu bar's actions on the real `Shell` root and focus the sheet at start. Checks on a Windows development machine (certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -D warnings`, `cargo test -p omnia-app`, `cargo deny check`, wiki unit tests, `git diff --check`; nothing measured.
2026-11-30 U1.5 review fixes — Independent review (PR #190), two blocking findings and two nits. (1) UQ15 accounting: the menu, picker and toolbar tests credited their first mouse move as a modality switch although a fresh window is already in mouse modality, so a same-modality repaint could pass as a modality paint. The tests now credit a switch only when `Window::last_input_was_keyboard` changes, require 0 paints for a same-modality step, and bound each real switch's paints to at most 1 before totalling; the pointer opens that precede keyboard steps are measured too. (2) A dropped overlay could keep swallowing navigation: the router stopped propagation for the top layer even after its view was gone. `KeyTargetRouter::open` now takes the owning view (`impl Into<AnyWeakEntity>`); layers whose owner no longer exists are skipped by `target`, `is_open` and `overlay_active` and pruned before the capture handler picks the top layer, so the next live overlay, or the sheet and focus path, receives the same key. New regression test `a_dropped_overlay_never_swallows_navigation` drops a menu and then a popover view without closing them and checks Esc and Tab reach the popover, then `SheetCanvas::cancel` and focus traversal. ui-plan.md section 10's `open` signature updated. Nits: `MenuBar::hover_row` checks the level before slicing; `esc_and_tab_reach_an_open_popover_wherever_focus_is` also asserts the panel leaves the rendered tree after Esc. Merged `origin/main`. Checks on a Windows development machine (certifies nothing): `cargo fmt --all --check`, both `cargo clippy` runs with `-D warnings`, `cargo test -p omnia-app`, `cargo deny check`, wiki unit tests, `git diff --check`; nothing measured.
2026-11-30 U1.7 done — Workspace layout, tabs, strip and docks (UD4, UD5, UD12, UK4, UK5, UK11, UINV2, UQ14, UQ15, UG18). New `shell.rs`: `Shell` is the window root. It installs the window's `KeyTargetRouter` and attaches it and `MenuBar::attach_actions` to its root element, sets the router's sheet cancel hook to `SheetCanvas::cancel`, focuses the sheet when the window opens (UG18) and shows the document title. It renders the screen (`Screen::Workspace`) and a cached `ModalLayer` slot (empty: no hit box; open: a deferred, occluding `shadow` scrim in the `Dialog` context with the dialog centred; filled by U2.4). New `workspace.rs`: `Workspace` moves here from `lib.rs` (same public API; `Workspace::new(None)` still renders the T0.2 text for the font test). `with_sheet` builds the full layout around one "Untitled 1" document: `TitleBar`/`MenuBar` and `Toolbar` over a per-window `CommandState`, the `SheetCanvas` with S3.2's overlay and `Catalog::builtin().place_symbol` provider unchanged, the instruments strip, the tab strip, the three stub panels and the status bar, each a direct cached child (UD4). Layout at 1440x900: sheet at (8, 92) 1366x718, 6 from the 52 px strip at x = 1380 (UK4), tab row at y = 818 (8 below the sheet), status bar at y = 860 (10 below the tab row, from the mockup; chosen constant `STATUS_GAP`). `Workspace` handles `ToggleToolbox`, `ToggleSpreadsheet` and `ToggleResults` (Ctrl+1, 2, 3, the tab-strip toggles and View menu: flips the `DockLayout`, the toggle and the `CommandState` flags), `ToggleInstrument` (S3.2's placement of the three instruments with sheet symbols; it now moves focus only when focus is outside the sheet, UQ14) and `ZoomIn`, `ZoomOut` and `ZoomFit` (so View > Zoom In works on the real shell for UTC-menu-keys). New `chrome/tab_strip.rs`: `TabStrip` (cached) draws each tab at label + 32, + 12 with the 6 px modified dot (UK5), "+" (dispatches `NewDocument`, handled from U2.3), and the right-aligned Toolbox, Spreadsheet and Results toggles with shortcut text from the live keymap. Tabs, "+" and toggles activate from their own mouse-down and mouse-up handlers with pressed state in element state and mouse-down focus suppressed (UG15, UG16); a tab press does nothing until U2.2. Chosen: an open panel's toggle is drawn on `bg/panel` with `text/primary`. New `instruments/strip.rs` (and `instruments/mod.rs`): `InstrumentStrip` (cached) shows all 15 registry instruments at 36x36 every 44 from 10 below the top, a 24x1 divider, then the probe (UK4, mockup), with the placed dot (`set_placed`, fed by U4.1). It scrolls vertically (UD12). A press dispatches the instrument's `ToggleInstrument`, so the strip, Window > Instruments and bindings share one handler. New `panels/mod.rs`: `DockLayout` and `DockLayout::resolve` (UK11: Toolbox 260, 200 to 480; bottom dock 240, 120 to 60% of the body; a dock shrinks toward its minimum before the sheet goes below 320x240 and collapses when even its minimum would; chosen: shrink before collapse), `drag_toolbox` and `drag_bottom`, and `StubPanel` (cached, `Panel` context). Spreadsheet and Results sit side by side 6 apart. Splitters are U1.3's `Splitter`. Docks start closed, since UK4 draws the sheet with none open. GPUI fact UG19 (new, ui-plan.md section 4; section 5 and the section 10 tree updated): a cached view that misses its cache renders with `window.refreshing` set, so every cached view inside it renders again, and `notify` marks every ancestor view dirty. A first build embedded `Workspace` cached in `Shell` and every mouse move over the sheet repainted it. `Shell` now embeds `Workspace` uncached, and the sheet and every chrome region are direct cached children of `Workspace`. Keymap deviation, for the owner: `open_workspace` binds `keymap::default_bindings()` and no longer binds `omnia_canvas::keymap::standalone_bindings()`, as that module's docs require. With both bound, R, X, Y, W, Del, Ctrl+Z and Ctrl+Y are bound twice (UINV4) and the canvas's `Sheet` Esc outranks `Shell`'s `NavCancel`, so Esc could not close a menu with the sheet focused. Esc now reaches `SheetCanvas::cancel` through the router (tested). R, X, Y, W, Del, Ctrl+Z and Ctrl+Y now dispatch the registry's actions, which stay disabled until U5.1 (UINV5), so the running app loses those canvas keys until U5.1 wires them through `SheetCanvas`. `open_workspace` also opens at UK1's default size with U1.5's `window_options` and returns `WindowHandle<Shell>`. Headless tests on the real `Shell` (1440x900; sheet paints are `SheetCanvas` renders; each input-modality switch is its own step, credited only when the modality changed and bounded to one paint, UQ15): UTC-menu-keys (F10, Right ×2, Down, Enter runs View > Zoom In once; focus stays on the sheet; `MenuBar` renders per move; 0 shell paints; one paint for the zoom; at most one modality paint); UINV2 hover over menu labels, the title, window controls, toolbar buttons and pickers, the tab, "+", the three toggles and all 15 strip items: 0 sheet paints, with the tab strip and the strip re-rendering; a toggle press draws its dock in the next frame, moves no focus, paints the sheet at most once (the dock resize D7 allows; hover over the toggles is the 0-paint check), and re-renders neither the toolbar nor the title bar; UTC-dock (Ctrl+1, 2, 3 each drawn next frame with at most one sheet paint; the bottom splitter dragged 100 px over 20 frames paints the sheet at most once per frame, the sheet never below 320x240, and the dock grows by 100); `debug_bounds` for UK4 (sheet, strip, every item, divider, probe), UK5 (tab row, tab = label + 32, + 12 modified, dot, "+", toggles) and UK11 (Toolbox, both splitters, sheet, Spreadsheet and Results at 1440x900; at 960x600 the bottom dock gives way so the sheet keeps 240); the router, sheet focus and title at start; the modal layer opening and closing without painting the sheet; a strip press starting placement and Esc cancelling it; `DockLayout` unit tests sweeping window sizes. UINV1's scan covers the new files. Outside the Owns line: `lib.rs` (mod lines, `Workspace` moved out, `open_workspace` builds `Shell`), `chrome/mod.rs` and the new `instruments/mod.rs` (mod lines), `ui-plan.md` (UG19, section 5, section 10). Checks on a Windows development machine (certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -D warnings`, `cargo test -p omnia-app` (including the `fonts` and `icons` window tests) and a bounded `omnia-app --frames 5` run, `cargo deny check`, wiki unit tests, `git diff --check`; `cargo test --workspace` is left to CI. Nothing measured.
2026-11-30 U1.7 review fixes — Independent review (PR #194), one blocking finding, one planned-ownership finding and two nits. (1) UQ15 accounting: UTC-dock now counts sheet paints before the pointer moves onto the bottom splitter and measures the move onto it, the press and the release as separate steps, each asserted at 0 sheet paints (no modality switch, no viewport change), and keeps the at-most-one-paint limit for each of the 20 drag frames; UTC-menu-keys on the real `Shell` now checks `Window::last_input_was_keyboard` changed after F10 before crediting that modality switch. (2) Keymap, planned handoff, no code change: U1.7 does not bind `omnia_canvas::keymap::standalone_bindings()` beside `keymap::default_bindings()`, as `crates/omnia-canvas/src/keymap.rs` requires (UINV4). Wiring R, X, Y, W, Del, Ctrl+Z and Ctrl+Y through `SheetCanvas` is U5.1's work in its owned `actions.rs` and `keymap.rs`; U1.7 does not take U5.1's files. Until U5.1 those keys dispatch the registry's disabled actions (UINV5) and the running app does not rotate, mirror, start a wire, delete, undo or redo from the keyboard. (3) Nit: UD12's horizontal tab scrolling with chevrons is recorded as follow-up for U4.3, whose Owns line includes `chrome/tab_strip.rs` (scrolling); it is needed once U2.2 and U2.3 allow several tabs (comment in `tab_strip.rs`). U4.3 also lists `panels/dock.rs` (collapse): U1.7 put `DockLayout` and its collapse rule in `panels/mod.rs`, so U4.3 extends that file or splits it out. (4) Nit: ui-plan.md section 12's GPUI-upgrade risk now re-checks UG1 to UG19, naming UG19's cached-ancestor invalidation. Merged `origin/main` (by the coordinator, at `c31f6df`). Checks on a Windows development machine (certifies nothing): `cargo fmt --all --check`, `cargo clippy -p omnia-app --all-targets -D warnings`, `cargo test -p omnia-app`, `cargo deny check`, wiki unit tests, `git diff --check`; nothing measured.

2026-11-30 U1.8 done - Status bar beyond T1.5 (UD18, UK6 slots, UK12 lifetime, UQ8, UB5). New `crates/omnia-app/src/readout.rs`: `Readout`, a custom element painting each character from a cached shaped glyph line in Source Code Pro (ported from the US3 prototype in `omnia-bench/src/spike/shell_cache.rs`), and the `.cached()` `Readouts` view fed only by `CanvasEvent::Status`, formatting `Tran: -`, cursor, `grid`, `zoom` and the counts placeholder `— parts · — nets` (until U2.2 supplies counts) into a stack `FixedText` with no heap allocation. `status_bar.rs` is now the static sibling: message (`Ready — F1 for help` / UD11 message), tool hint and ERC indicator (`ERC not run`, muted dot) at UK6's x = 14 / 220 / 760, re-rendering only on message, hint or tab changes. `StatusBar::follow` and `Readouts::follow` reset/replace state on a tab switch (wired for U2.2; the one-tab workspace calls them at build). `show_message` replaces the left text for 5 s (generation-guarded `background_executor` timer) or until `clear_message`; no caller shows or clears messages yet (first consumers are U2.3/U2.4), and no tool feeds the hint yet. `workspace.rs` puts `StatusBar` and `Readouts` as sibling `.cached()` views in the bottom row (US3: `status_bar_renders = 0` on status updates). Done-when: `tests/navigation.rs` `status_update_notifies_only_the_readouts` (status re-renders only `Readouts`; `StatusBar`, `SheetCanvas` and root untouched, T1.5's other tests unchanged and passing); `readout::tests::ub5_warm_readout_update_allocates_nothing` (per-phase [render, layout, prepaint, paint] and total allocations 0 once warm, with an allocator sanity check) plus format, `follow` and UK12 lifetime tests. Scope notes (AGENTS.md step 4): besides the Owns line, `lib.rs` gained the `readout` mod line, `workspace.rs` the sibling bottom row, `tests/navigation.rs` follows the status into `Readouts`, and `widgets/text_field.rs` only widens its unit-test counting allocator (`pub(crate) mod tests`, `PaintScope` helpers) so `readout.rs` shares the one global allocator the test executable may install. Checks on a Windows development machine (certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`, `cargo test --workspace -j 2` (first parallel run failed to link under memory pressure, exit 1102; the `-j 2` run passes in full), `cargo deny check`, bounded `omnia-app --frames 5`; nothing measured (UB5 is asserted by the allocation test here; Orion certification stays with U1.10/U5.6).

2026-11-30 U1.8 review fixes - Independent review of `8a56162` (no blocking findings; both done-when checks held). Two major fixes. (1) Spec strings (UD18, UD19): the idle message is `Ready · F1 for help` (middle dot, U+00B7, byte-verified against the mockup) and the idle simulation readout is `Tran: —` (em dash, U+2014); the format test had encoded the wrong values and now states the spec strings. (2) Plan kept true: ui-plan.md section 5 now records the U1.8 follow split (`Readouts::follow(&canvas)` replaces the `CanvasEvent` subscription; `StatusBar::follow` resets message and hint) in place of the stale `StatusBar::follow(&canvas)`. Minors: the slots are now a flex row (message 192 from x = 14, hint flexible) so the ERC indicator stays inside the bar at the 960 px minimum instead of falling off its right edge, with a new `uk6_status_slots_at_1440x900_and_at_minimum_width` test (`debug_bounds` on the three slots; ERC ends at the readouts at 1440, inside the 360 px bar at minimum); the UK12 generation-guard test now staggers the two timers across the first message's deadline so an unconditional clear would fail it; the UB5 test asserts at least one counting visit per phase (render, layout, prepaint, paint). Still deferred, as logged: `clear_message`'s next-input caller and the first message/hint producers land with U2.3/U2.4 and the tools. Checks on a Windows development machine (certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p omnia-app` (99 lib tests), `git diff --check`; nothing measured.
2026-11-30 U2.6 done — Implemented `crates/omnia-app/src/persist.rs` (`UD10`, `UD14`, `UINV10`, `UK1`, `UK13`, `UK14`, `UTC-recent`, `WD12`, `WK10`, `UQ5`, `UQ12`), added `pub mod persist;` in `crates/omnia-app/src/lib.rs`, added `ron = "0.12"` and `serde = { version = "1", features = ["derive"] }` (already in `Cargo.lock` and approved in `ui-plan.md` §11) to `crates/omnia-app/Cargo.toml`, and updated `ui-plan.md` §10 to match the implemented `persist.rs` public types (`PersistError`, `LoadOutcome`, `SymbolStyle`, `SelectModeFile`, `WindowState`), `WiringPrefsFile::to_prefs -> Result<WiringPrefs, InvalidFollowThreshold>` signature, and shared `persist::write_atomic` (reused by `U2.3` `files.rs`). `Dirs::from_env` resolves `%APPDATA%\Omnia` / `%LOCALAPPDATA%\Omnia` on Windows (rejecting relative values) and `$XDG_CONFIG_HOME/omnia` / `$XDG_STATE_HOME/omnia` on Unix (ignoring relative XDG values per the XDG spec and falling back to absolute `HOME`). `Prefs` (`ThemeChoice` via serde remote, `SymbolStyle::{Ieee, Iec}`, `autosave`, and `WiringPrefsFile` with `SelectModeFile`) validates through `WiringPrefs::new`, rejecting and reporting invalid thresholds such as `0` both on load and before saving; `Prefs::load_or_default` distinguishes missing (`LoadOutcome::Missing`, first run) from unreadable/corrupt/invalid (`LoadOutcome::Unreadable` with in-memory defaults and untouched file). `RecentFiles` keeps `RECENT_FILES_MAX = 20` unique entries newest first with per-path `center`, `zoom`, `opened`, and `parts`, validates camera bounds/finite positive zoom, and builds a `Camera` on reopen (`UTC-recent`). `WindowState` persists `(width, height, x, y, maximized, display)` with `capture` and `resolve` (clamped to `MIN_WINDOW_SIZE` and display bounds; position ignored under Wayland per `UD10`; callers use `title_bar::default_window_bounds` when `window.ron` is `Missing`). `write_atomic` writes via an exclusive temp file in the target directory, flushes/syncs, closes the handle before rename, and removes any temp file on failure. All serialization uses canonical RON with `\n` line endings and fixed struct field order (`UINV10`). Tests use temporary directories only and cover env directory lookup (including relative-path rejection/fallback), `UINV10` byte-for-byte round-trips for `prefs.ron`/`recent.ron`/`window.ron`, `UTC-recent` (25 files -> 20, reopening 3rd restores camera), invalid wiring threshold rejection/reporting, missing/corrupt/unreadable files, atomic write failure cleanup, and GPUI test-window `WindowState` capture/resolve. Checks on a Windows development machine (certifies nothing): `cargo fmt --all --check`, `cargo clippy -p omnia-app --all-targets -- -D warnings`, `cargo test -p omnia-app`, `cargo deny check`, `python -m unittest discover -s .github/wiki`, `git diff --check`, and Hard Rule 1 scan (`cargo clippy`/`test --workspace` and `omnia-bench` left to CI). Nothing measured.
2026-11-30 U2.2 done — Documents and tabs (`UD4`, `UD6`, `UINV2`, `UINV6`, `UINV8`, `UTC-new`, `UTC-tabs`). New `crates/omnia-app/src/document.rs` (`mod document;` in `lib.rs`): `Document` owns its `Entity<Doc>`, `Entity<SheetCanvas>` (with `OverlayView` and `Catalog::builtin().place_symbol` provider), path, tab name (`Untitled N` / file stem), `DocState`, and `HistoryMark::Cursor` (from `U2.1`, already `done`); observes `Doc`, subscribes to `SheetCanvas::subscribe_history` and `OverlayEvent::SelectionChanged`, and emits `DocumentEvent::{Modified, HistoryChanged, CountsChanged, SelectionChanged, Changed, Renamed, Saved, Loaded}`. `chrome/tab_strip.rs`: added `TabStripEvent::Activate(usize)` on pointer release (still suppressing mouse-down focus via `no_pointer_focus`, `UQ14`/`UG15`/`UG16`) plus `set_active`, `set_tab`, and `set_tab_modified`. `workspace.rs`: `Workspace` now holds `Vec<Entity<Document>>`, `active: Option<usize>`, sequential `next_untitled` counter, and cached `active_counts: (usize, usize)`; handles `NewDocument` (`Ctrl+N`, File > New, `+`), `NextTab` (`Ctrl+Tab`, Window > Next Tab), `PreviousTab` (`Ctrl+Shift+Tab`, Window > Previous Tab), `TabStripEvent::Activate`, `Workspace::activate`, and `Workspace::open_doc`. Switching tabs swaps the active `SheetCanvas` without discarding inactive canvases, rebuilds `StatusBar` for the incoming canvas so cursor/zoom follow the active tab until `U1.8` wires `StatusBar::follow`, updates `KeyTargetRouter::set_sheet_cancel` so `Esc` targets the active sheet, moves focus to the incoming sheet only when focus was on the outgoing sheet or absent (`UQ14`), and calls `PartPicker::follow_document` (`Toolbar::picker()`) and `MenuBar::follow_document` on activation and document changes (`U4.2` note). `DocumentEvent` updates `TabStrip` modified dots, `TitleBar` + `window.set_window_title` dot, `CommandState` (`tab_count`, `has_document`, `modified`, `untitled`, `can_undo`, `can_redo`, `has_selection`), `active_counts`, `PartPicker`, and `MenuBar` in the same frame (`UINV6`) without painting `SheetView` (`UINV2`). Plan & handoff: updated `ui-plan.md` §10 (`Document`, `TabStrip`, `Workspace` signatures and `HistoryMark::Cursor`/`DocumentEvent` variants); `U1.8` (`status_bar.rs`, `StatusBar::follow`, `Readout` counts) is still `todo` and outside `U2.2`'s Owns list, so `U2.2` tracks `active_counts` from `Doc::part_count()`/`Doc::net_count()` and records a note on `U1.8` to wire `StatusBar::follow` in `Workspace`. Added `proptest = "1"` under `[dev-dependencies]` in `crates/omnia-app/Cargo.toml` for the `UINV8` property test. Headless tests on GPUI's test platform (`document.rs`, `tab_strip.rs`, `workspace.rs`): `UTC-new`, `UTC-tabs`, `UINV6`, `UINV2` tab hover/active-tab click/tab switch/`DocumentEvent` sheet-paint checks, `UQ14` chrome-focus preservation and unfocused-sheet focus checks, `NextTab`/`PreviousTab` gating and wrapping, `PartPicker` + `MenuBar` `In use` synchronization, `SheetCanvas::undo`/`redo` driving `DocumentEvent`, and the `UINV8` `proptest` over random tab switches, pans, zooms, selections, tools, edits, undos, and redos. Checks on a Windows development machine (certifies no reference budgets): `cargo fmt --all --check`, `cargo clippy -p omnia-app --all-targets -- -D warnings`, `cargo test -p omnia-app`, `cargo deny check`, `python -m unittest discover -s .github/wiki`, `git diff --check`; full `--workspace` and `omnia-bench` checks left to CI. Nothing measured.

2026-11-30 U1.8 merge with U2.2 - Merged `origin/main` (`dd1b22b`, U2.2 documents and tabs) into the U1.8 branch. The `workspace.rs` conflict was the anticipated integration: U2.2 supplied document counts and rebuilt the status bar per switch `until U1.8 adds StatusBar::follow`. Resolved by wiring both hooks: Activate calls `StatusBar::follow` (message/hint reset) and `Readouts::follow` (subscription replaced) instead of rebuilding an entity, and `sync_active_metadata` feeds U2.2's `(parts, nets)` through `Readouts::set_counts`, so the readouts show real counts (`2 parts · 4 nets`) with the `— parts · — nets` placeholder only before the first sync. U2.2's two `status_bar().status()` assertions now read `readouts().status()`. Checks after the merge on a Windows development machine (certifies nothing): `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p omnia-app` (125 lib tests, U2.2's tab/count tests included).

2026-12-01 U2.3 done — File actions (UD7, UD8, UG4, UG10, UINV1, UINV7, UINV14, PD8, PTC-unknown-symbol, UTC-open, UTC-open-twice, UTC-open-bad, UTC-open-drop, UTC-save-untitled, UTC-save-cancel, UTC-save-fail). New `crates/omnia-app/src/files.rs`: `.omnia` extension helpers (`has_omnia_extension`, `ensure_extension`), symlink/relative path normalization (`absolutize_path`, `paths_match`), structured `FileError` / `ErrorAction` / `FileErrorReport` hooks for `U2.4`, `load_doc` / `load_doc_from_bytes` running `Doc::load` followed by `SymbolLibrary::check_doc` (`PD8`, `PTC-unknown-symbol`), `serialize_doc` (capturing `history_cursor`), and `write_atomic` delegating to `persist::write_atomic` plus explicit read-only destination checks without leaving `.tmp` files. `main.rs` & `lib.rs`: CLI path parsing alongside `--frames N` and `--home` (parsed as a no-op until `U3.4`), `open_workspace_with_paths`, and `RecentFiles` loading/persistence wiring (`RecentFilesPath`). `document.rs`: `Document::loading`, `from_doc_with_camera`, `finish_loading`, `fail_loading`, `set_state`, `mark_saved_at`, `fail_saving`, `DocumentEvent::Failed`, and `Loading` dirty guard. `workspace.rs`: `New` (`Ctrl+N`, toolbar, `+`), `Open` (`Ctrl+O` multiple-path native picker `UG4`, `.on_drop::<ExternalPaths>()` `UG10`, `OpenRecent`, CLI `with_paths`), same-frame `DocState::Loading` placeholder + `Sheet` loading notice while disk I/O + validation run on GPUI's background executor (`D8`, `UD7`), deduplicated tab activation (`UTC-open-twice`), non-`.omnia` rejection list alongside valid drops (`UTC-open-drop`), failed-load placeholder removal leaving no empty tab (`UTC-open-bad`), `Save` (`Ctrl+S`, untitled -> Save As) and `Save As` (`Ctrl+Shift+S`, `.omnia` append, `AlreadyOpen` and concurrent-`Saving` guards) writing off-thread and committing the save point to the pre-write cursor only on success (`UD7`, `UINV7`), `"Saved …"` status message (`UK12`), `RecentFiles` updates + camera restore on reopen, `Close Tab` (`Ctrl+W`, middle-click, hover `"×"`) with `WorkspaceEvent::CloseDirty` / `pending_close_dirty` non-discard guard for `U2.4` (`UINV7`), and `WorkspaceEvent::FileError` / `resolve_file_error` hooks for `U2.4`. Updated `ui-plan.md` `UTC-open-bad` rejected version `3` -> `4` (after `P2.3`) and §10 signatures (`document.rs`, `tab_strip.rs`, `files.rs`, `workspace.rs`). Deviations & out-of-scope notes (AGENTS.md step 4): (1) outside `U2.3`'s nominal file list, touched `crates/omnia-app/src/chrome/tab_strip.rs` (`U1.7`/`U2.2`, done) minimally to emit `TabStripEvent::Close(usize)` on middle-click and render a hover `"×"` button while keeping UK5 widths exact, extended `crates/omnia-app/src/document.rs` (`U2.2`, done, per `ui-plan.md` §10) for `Loading`/`Saving`/`Failed` transitions, and added non-`mod` helpers (`open_workspace_with_paths`, `install_recent_files`) in `crates/omnia-app/src/lib.rs`; (2) temp-file naming reuses `persist::write_atomic`'s `.{stem}.{pid}-{stamp}-{seq}.tmp` pattern rather than `<name>.omnia.tmp`; (3) `--home` CLI flag is parsed and ignored as a no-op until `U3.4`; (4) mid-write failing-writer `write_atomic` coverage lives in `persist::tests::write_atomic_leaves_no_temp_file_on_failure_and_preserves_existing` alongside `persist::tests::write_atomic_rename_failure_leaves_no_temp_file`, while `files.rs` and `workspace.rs` test read-only files, existing regular-file parents (cross-platform), existing-dir rename failure, and Unix `0o555` directories (saving/restoring original `Permissions` without calling `set_readonly(false)`). Headless tests cover all `UTC-*`, app-level `PTC-unknown-symbol` (`SymbolId(999)` via `Doc::from_items`), concurrent-save no-op + edit-during-save (`UINV7`), camera restore, `Close Tab` paths/dirty guard, and CLI path launch. Checks on a macOS development machine (Apple M1 Max, macOS 27.2, non-reference; `--features gpui_platform/runtime_shaders` passed locally for `gpui_apple` compilation without the platform shader compiler): `cargo fmt --all --check`, `cargo clippy -p omnia-app --all-targets -- -D warnings`, `cargo test -p omnia-app` (138 lib + 1 main + 8 integration = 147 tests), `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench` (all crates pass; `omnia-bench` has 3 pre-existing Windows/Linux-only `plugin_surface` spike tests failing on macOS and 2 pre-existing `plugin_surface` dead-code lints), `cargo deny check`, wiki unit tests (35 tests), and `git diff --check`. Nothing measured.
2026-12-01 U2.4 done — Dialogs, modal layer, and toasts (`UD5`, `UD7`, `UD11`, `UK12`, `UINV1`, `UINV2`, `UINV7`, `UINV9`, `UINV13`, `UINV14`, `UQ14`, `UQ15`, `UTC-close-dirty`, `UTC-quit-dirty`, `UTC-close-window`, `UTC-toast`). New `crates/omnia-app/src/toast.rs`: `ToastLayer` (`MAX_TOASTS = 3`, `TOAST_LIFETIME = 8 s`, `TOAST_WIDTH = 320.0`, `TOAST_RADIUS = 8.0`, `ToastKind::{Info, Warning}`, `Toast`, `push`, `dismiss`, `clear`, `has_active_timer`) anchored top-right in `sheet-area` on `bg/card` with dismiss button, strict `UINV9` single-timer invariant (timer exists if and only if at least one toast is shown, tested including manual dismiss and staggered deadlines), zero `SheetView` repaints (`UINV2`). New `crates/omnia-app/src/dialogs/`: `mod.rs` (`DIALOG_WIDTH = 440.0`, `DIALOG_RADIUS = 12.0`, `dialog_card`, `attach_dialog_nav` trapping `Tab`/`Shift+Tab`/`Left`/`Right` inside dialog buttons, `Esc` canceling, `Enter` activating the focused or safe default button); `unsaved.rs` (`UnsavedDialog::single` / `UnsavedDialog::multiple`, `UnsavedChoice::{Save, DontSave, Cancel}`, Cancel default); `error.rs` (`ErrorDialog::new(FileErrorReport)` showing plain-word title & reason, file name, `Source Code Pro` system detail, and `ErrorAction` buttons `Retry`, `Save As...`, `Remove from Recent`, `Cancel` default). `shell.rs`: `ModalLayer` (`MODAL_PRIORITY` full-window `shadow` scrim with `.occlude()` and mouse-down/scroll blocking so global mouse-up releases for any prior drag are not swallowed, centered dialog in `Dialog` key context, saves/restores previous focus on close, disables non-`Dialog` chrome actions while open per `UINV13`, `NavCancel` / `Esc` dismisses modal cleanly without reaching `SheetCanvas::cancel` or menu popovers); reads exclusively from `Workspace`'s single `pending_errors` queue (`front_file_error` + `ModalKind::Error(u64)` + `WorkspaceEvent::FileErrorDismissed(u64)`) so queued background errors never desync under GPUI's deferred `cx.emit`, cancels active canvas drag gestures (`Dragging` / `DraggingSegment` / `ZoomingArea`) when opening a modal while keeping placement mode (`Tool::Place`) intact, and returns `false` without clobbering from `on_window_should_close` (`UD7`) whenever any modal is already open. Close/quit flow (`UD7`): closing a dirty tab or window opens `UnsavedDialog` (never `Window::prompt`, `UG3`), Save All saves titled documents before prompting Save As for untitled documents so cancelling Save As or any save error stops quit immediately with no changes discarded; `PendingCloseFlow::QuitAfterSaveAll` tracks `current_doc` so unrelated background saves neither disrupt `CloseTabAfterSave` nor double-advance Save All; both `Save All` and `CloseDirty` wait cleanly on documents already in `DocState::Saving`; Don't Save or completed Save All writes `recent.ron` & `window.ron` (`WindowState::capture`) and calls `remove_window()`. Also resolved `U2.3`'s follow-up so `Retry` after a failed `Save As` re-checks `AlreadyOpen`. Updated `ui-plan.md` §10 signatures (`toast.rs`, `dialogs/`, `shell.rs`, `workspace.rs`). Out-of-Owns wiring notes (`AGENTS.md` step 4): minimally updated `crates/omnia-app/src/lib.rs` (added `pub mod dialogs;`, `pub mod toast;`, `WindowStatePath`, `install_window_state_path`, and `install_prefs` surfacing `LoadOutcome::Unreadable` as a launch warning toast), `crates/omnia-app/src/workspace.rs` (added `PrefsPath`, `WindowStatePath`, `ToastLayer` + `pending_errors: VecDeque<PendingError>` + `WorkspaceEvent::{FileErrorDismissed(u64), CloseDirtyCleared, QuitDirty}` + `PendingCloseFlow` + `front_file_error` / `dismiss_file_error(&mut self, cx)` / `pending_quit` / `clear_pending_quit` / `focus_handle` / `request_quit` / `resolve_close_dirty` / `resolve_quit` / `close_overlays` + `AlreadyOpen` check in `Retry` after failed `Save As`, plus updating modal-dismissal steps in existing `U2.3` tests), `crates/omnia-app/src/chrome/title_bar.rs` (`WindowControl::Close` dispatches `actions::Quit`), `crates/omnia-app/src/chrome/toolbar.rs` (`close_popovers`), and `crates/omnia-app/src/parts/picker.rs` (`close_popover`). Headless tests cover `UINV9` unit invariants, `UTC-close-dirty`, `UTC-quit-dirty`, `UTC-close-window`, `UTC-toast` (`prefs.ron` launch warning leaving file untouched, 8 s expiry, manual dismiss, `UINV2`/`UINV9`), `UINV13` blocking keystrokes (`Ctrl+N`/`Ctrl+W`/`Ctrl+S`/`Ctrl+Q`/`F10`/`Alt+F`/`Ctrl+1`/canvas keys without triggering `prompt_for_new_path` or quit), mouse clicks, scroll, `simulate_close` returning `false` without clobbering, `Tab`/`Shift+Tab` cycling across all three dialog button handles, and `Esc` focus restoration without cancelling sheet placement, interactive `ErrorDialog` (`Retry`, `Save As...`, `Remove from Recent`, `Cancel`, and `AlreadyOpen` on `Retry`), unrelated save isolation during `CloseAfterSave` and `Save All`, in-flight `DocState::Saving` wait during both `Ctrl+W` Save and `Ctrl+Q` Save All, queued `FileError` draining across 2 and 3 sequential errors (including programmatic `dismiss_file_error`) and after another open modal dismisses, Retry failure while a 2nd error is queued, `Save All` full completion vs partial-failure abort, and single-doc dirty-save failure handing over to `ErrorDialog`. Checks on a macOS development machine (non-reference; `--features gpui_platform/runtime_shaders` passed locally because the platform shader compiler is unavailable locally): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets --features gpui_platform/runtime_shaders -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --features gpui_platform/runtime_shaders` (154 lib + 1 bin + 6 integration = 161 tests), `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench --features gpui_platform/runtime_shaders`, `cargo deny check`, wiki unit tests (35 tests), and `git diff --check`. Nothing measured.
2026-12-01 U2.5 done — Edit actions and enabled states (`UD3`, `UINV1`, `UINV5`, `UINV6`, `UINV14`, `UTC-disabled`). `actions.rs`: added `CanvasEdits::workspace()` enabling `undo: true` while keeping `delete`, `clipboard`, and `place` `false` until `U5.1`/`U5.2`/`U5.3` (`CanvasEdits::default()` remains all `false`), with unit test `workspace_canvas_edits_enables_only_undo_and_redo`. `workspace.rs`: initialized `Workspace`'s `CommandState` with `CanvasEdits::workspace()`, added `Workspace::action_enabled` and `Workspace::{undo, redo, cut, copy, paste, delete_selection, select_all}` wired via `.on_action` in `Workspace::render`, and added `action_enabled` re-checks to `place_instrument`, `toggle_panel`, `zoom`, and `zoom_fit` so every workspace handler returns with zero side effects when disabled (`UINV5`). `Undo` and `Redo` cancel any active canvas gesture (`canvas.cancel(window, cx)`) before stepping `Doc::undo` / `Doc::redo` (`C4`, until `U5.1` switches them to `SheetCanvas::undo`/`redo` and `CanvasHistory`), forward `Change` to `OverlayView::on_doc_change`, notify `SheetCanvas`, call `Document::sync`, and update `TabStrip`, `TitleBar`, and `CommandState` (`can_undo`, `can_redo`, `modified`) in the same frame (`UINV6`). Added the `UINV14` Rust-token/brace-aware static source scanner and negative-control test proving no non-test code in `crates/omnia-app/src/` calls `Doc::apply` or `.apply(`. Headless GPUI tests in `workspace.rs` cover `UTC-disabled` (no selection, invoking `Delete`, `Cut`, `Copy`, and `Paste` via keys, menu, and toolbar with `CanvasEdits` flags off and with flags on + empty selection/clipboard), `Undo`/`Redo` via menu item, `Ctrl+Z`/`Ctrl+Y`/`Ctrl+Shift+Z`, and toolbar button including save-point unmodified transitions (`UINV6`), same-frame updates, `C4` gesture cancellation during `Tool::Place` and `ToolState::Dragging` (`u2_5_undo_cancels_active_canvas_gesture_before_stepping_history`), and a full `UINV5` sweep across every disableable action in `ACTIONS` (`file.quit` and `view.fullscreen` use `enabled: always`) over clean saved, `FirstBoot`, and empty-workspace states verifying document revision, history cursor, disk files, open documents, camera, docks, and `CommandState` remain unchanged. Checks on a macOS development machine (non-reference; `--features gpui_platform/runtime_shaders` passed locally because the platform Metal shader compiler is unavailable locally): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets --features gpui_platform/runtime_shaders -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --features gpui_platform/runtime_shaders` (161 lib + 1 bin + 6 navigation + headless fonts/icons), `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench --features gpui_platform/runtime_shaders`, `cargo deny check`, and `git diff --check`; `omnia-bench` and full CI without `runtime_shaders` run in CI (`windows-latest`). Nothing measured.
2026-12-01 U2.7 done — Autosave and recovery (`UD9`, `UD10`, `UD11`, `UD14`, `UK12`, `UQ5`, `UINV1`, `UINV2`, `UINV9`, `UINV10`, `UINV13`, `UINV14`, `UB10`, `UTC-recovery`). New `crates/omnia-app/src/recovery.rs`: `RecoveryDir`, `RecoveryOrigin::{Path, Untitled}`, `RecoveryMeta` (validated canonical `\n` RON, `UINV10`), `RecoveryEntry`, `next_recovery_id` (`{pid}-{launch_nanos}-{counter}` via `OnceLock` + `AtomicU64`, zero new crates), `recovery_paths`, `write_recovery_copy` (atomic `<id>.omnia` then `<id>.ron` with `AtomicBool` cancel cleanup), `delete_recovery_files`, `scan_recovery_dir` (skips missing dir, `.tmp`, corrupt `.ron`, and orphans; sorted newest first then `id`), `canvas_has_active_gesture` (using existing public `omnia-canvas` APIs only), `autosave_enabled` (`UQ5` default `true`), `AutosaveState` (single timer `UINV9` across modified un-autosaved ready documents, 60 s interval from first unsaved edit, 2 s input-idle deferral and 500 ms active-gesture / `DocState::Saving` deferral `UK12`, overlapping in-flight guard, UI-thread `files::serialize_doc` + background `write_recovery_copy`, `adopt_recovered` keeping restored docs backed on disk with no timer until further edits, warning toast + 60 s retry on failure, cleanup on save/undo-to-saved/close/clean-quit leaving none while `Drop` leaves files on crash), and `RecoveryDialog` (`RecoveryAction::{Restore, Discard, RestoreAll, DiscardAll, Later}`, safe `Restore` / `Restore All` default focus, `Esc` -> `Later`, `UINV1` themed, Tabler icons). Updated `ui-plan.md` §10 (`Document`, `WorkspaceEvent`, `Workspace`, and `recovery.rs` signatures). Out-of-Owns wiring notes (`AGENTS.md` step 4): minimally extended `crates/omnia-app/src/lib.rs` (`pub mod recovery;` re-exports and `RecoveryDir` installation in `open_workspace_with_paths`), `crates/omnia-app/src/document.rs` (`HistoryMark::Unsaved`, `loading_named`, `from_recovered`, `finish_recovering`, shared `MountedDoc` helper so restored docs stay modified until saved), `crates/omnia-app/src/workspace.rs` (window-filtered `intercept_keystrokes`, capture-phase key and pointer/scroll/pinch input tracking on a zero-size canvas overlay, `RecoveryDir` startup scan in `show_title`, background `on_doc_changed` before active check, save/remove/`clean_quit` cleanup, `restore_recovery` / `restore_all_recovery` / `discard_recovery` / `discard_all_recovery` / `dismiss_recovery_offer` / duplicate-tab and camera handling), and `crates/omnia-app/src/shell.rs` (`ModalKind::RecoveryOffer`, synchronous launch modal check after `show_title`, action dispatch, and focus handoff). Deviation: Home's "Recovered" card arrives with `U3.4` per task scope. Tests in `document.rs` and `recovery.rs` (4 pure unit + 9 GPUI test-clock integration tests) cover `UINV10`, `UTC-recovery` (original path restore + save, Discard deleting both files, multi-entry untitled + `Esc` Later leaving files intact), `UINV9`, `UK12` 2 s input deferral, active-gesture deferral, delete on save/undo-to-saved/close/clean-quit, failure toast + 60 s retry, and `UINV2` zero sheet paints. Checks on a macOS development machine (non-reference; `--features gpui_platform/runtime_shaders` CLI-only without touching `Cargo.toml` because the platform Metal shader compiler is unavailable locally): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets --features gpui_platform/runtime_shaders -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --features gpui_platform/runtime_shaders` (175 lib including all 13 `recovery` tests, `UINV1`, `UINV14` + 1 bin + 6 navigation + headless fonts/icons), `OMNIA_HEADLESS_CI=1 cargo test --workspace --exclude omnia-bench --features gpui_platform/runtime_shaders`, `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (35 tests), and `git diff --check`; `omnia-bench` and non-`runtime_shaders` checks run in CI (`windows-latest`). Nothing measured.
2026-12-01 U2.7 review fixes — Independent review (`claude-opus-5-5`, PR #210): resolved 1 major, 7 minor, and 5 nit findings. (1) M1 multi-instance locking: added `<id>.lock` (`std::fs::File::try_lock`, zero new crates) via `recovery_lock_path` / `try_lock_recovery_id` / `is_recovery_id_locked` (re-exported in `lib.rs`); live instances hold locks across owned/restored ids, background `write_recovery_copy` and `begin_restore_entry` acquire `<id>.lock`, `scan_recovery_dir` skips locked ids, `discard_recovery` skips locked unowned entries, and deleting removes `<id>.omnia`/`.ron` before dropping `<id>.lock` (`Drop` releases locks automatically on crash). (2) Minor 1 `UK14` untitled naming: restoring an untitled copy replaces a pristine initial `"Untitled 1"` tab (removing the stray empty tab) or advances sequentially past open untitled names (`m`..). (3) Minor 2 clean-quit pending deletes: `AutosaveState::pending_deletes` tracks in-flight background delete tasks (`clear_and_delete_doc` & `discard_recovery` / `discard_all_recovery`) under shared per-id `Arc<Mutex<Option<File>>>` slots so `clean_quit` deletes queued recovery pairs and locks synchronously before exit. (4) Minor 3 finite gestures only (`UINV9`): `canvas_has_active_gesture` now checks pointer-held gestures and camera animations only (excluding open idle `ToolState::Wiring` and inline `ToolState::Labeling` modes) so idle open modes never pin a 500 ms timer. (5) Minor 4 real in-flight cancel test: `ud9_deletion_on_save_discard_close_and_clean_quit` now drives an active background write via `trigger_autosave_timer_now_for_test` + single `tick()`, verifies the overlapping-write guard, and tests both in-flight cancel and synchronous pending-delete cleanup on `persist_state_on_close`. (6) Minor 5 + Nit 3 restore error re-offer and clarity: corrupt `.omnia` and dirty duplicate path restore failures re-insert the entry into `pending_recovery`, show a human-readable document title/name in `ErrorDialog` (preserving raw recovery path in `detail`), and use `Shell::drain_next_modal` to reopen `RecoveryDialog` after `ErrorDialog` closes so the entry remains discardable. (7) Minor 6 + Minor 7 plan & handoff: updated `ui-plan.md` (`UK12` 500 ms retry, `UD9` per-id `<id>.lock` locking, `Restore All`/`Discard All`/`Later` `Esc` behavior, and §10 `recovery.rs` exports); **follow-up note for `U3.3` (Preferences):** Preferences must call `Workspace::sync_autosave_prefs(cx)` when toggling `Prefs::autosave` so modified open documents re-arm immediately. (8) Nits 1, 2, 4, 5: dropped duplicate `.capture_key_down` (keeping `intercept_keystrokes` + `.capture_key_up`), updated `RecoveryDialog` body wording for `Later`-deferred sessions, coalesced autosave failure toasts to one toast per `TOAST_LIFETIME` (8 s, cleared on success) even when multiple docs fail in one tick, and expanded tests for `try_lock`/`is_recovery_id_locked`, two live instances, `UK14` `"Untitled 1"` replacement & multi-copy numbering, `PinchEvent` + `MouseDown`/`MouseUp`, idle `ToolState::Wiring`, corrupt recovery re-offer/Discard, and coalesced multi-doc failure toasts. Independent re-check (`claude-opus-5-5`) approved, and a final polish pass added live open-dialog refresh on failed restore (`emit_recovery_offer_update` after `surface_file_error` + `failed_restore_refreshes_open_multi_recovery_dialog`), lock-held deletion for unowned `pending_deletes` in `clean_quit`, `let … else` cleanup in `workspace.rs`, stronger overlapping-write guard test assertion (`in_flight_autosave_count == 1` after second due edit), and `ui-plan.md` `UD9` wording alignment (`"an empty untitled tab of the same name"`). Note: reviewer also observed an unrelated pre-existing `U2.2` proptest flake (`workspace::tests::uinv8_random_tab_switches_preserve_every_documents_state`, `mask >> idx` shift overflow at `workspace.rs:3819`), left untouched outside `U2.7`'s scope. Checks on a macOS development machine (non-reference; `--features gpui_platform/runtime_shaders` CLI-only without touching `Cargo.toml`): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets --features gpui_platform/runtime_shaders -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app --features gpui_platform/runtime_shaders --lib -- recovery:: document::` (`20` tests including all `17` `recovery` tests) + `theme::tests::uinv1 workspace::tests::uinv14` (`5` tests; full `178`-lib + `1`-bin + `6`-navigation suite also ran at `010c198` alongside `cargo deny check`), `python3 -m unittest discover -s .github/wiki` (`35` tests), `git diff --check`, and Rule 1 / zero-`#[allow]` audits (`omnia-bench` and `Standard checks (windows-latest)` run in CI). Nothing measured.
2026-12-01 U2.8 needs-human — Milestone U2 gate harness and Orion section 2.1 campaign prepared (`UB2`, `UB4`, `UB6`, `UB9`, `UB10`, `UTC-idle`, `UINV5`–`UINV10`, `UINV13`, `UINV14`, `UQ16`). Per dated owner decision `UQ16` (2026-12-01, `ui-plan.md` §13), `U2.8` creates `crates/omnia-bench/src/ui.rs` and `bench idle --shell` directly (decoupled from `U1.9`/`UH2`/`U1.10`; `U1.10` extends `ui.rs` later). Added `omnia-app` dependency in `crates/omnia-bench/Cargo.toml` (workspace path only, zero new external crates) and wired `pub mod ui`, `bench ui`, and `bench idle --shell [--docs N] [--modified]` in `crates/omnia-bench/src/{lib.rs,main.rs}`. `ui.rs` uses `omnia-app` and `omnia-canvas` public APIs only (zero widened visibility) with isolated temp persistence/recovery dirs cleaned up on `Drop`, `on_app_quit`, and `run.sh`'s `TMPDIR="$attempt/tmp"` cleanup; autosave is disabled in `Prefs` for `open`/`save`/`tabs` (with empty-recovery checks) and enabled for `autosave`/`idle --shell`. Scripts: `open` (`UB10`/`B5`, live `Workspace::open_paths` recording GPUI histograms plus inter-frame `step_gap_ms` and `max_present_interval_ms` so slow `finish_open_result` mounts before `cx.notify()` cannot escape the gate; `1k <= 33.3 ms`, `10k <= 50.0 ms`), `save` (`UB10`, live `Workspace::save_active` alternating undo/redo for constant doc size), `autosave` (`UB10`/`UD9`/`UINV9`, public serialization + background `write_recovery_copy`, `gesture_predicate_active_during_drag`, and next-frame clean-doc timer disarm; deviation logged in `U2.8.md` citing `U2.7` fake-clock tests for full `AutosaveState::on_timer` scheduling and gesture deferral), `tabs` (`UB2`/`UB6`/`UB9`/`UINV8`, live `Workspace::next_tab` over seeded distinct per-tab states reporting `dirty_to_present_ms` + `dispatch_ms` and recording `uinv8_preserved` rather than aborting as incomplete), and `idle --shell` (`UB4`/`UTC-idle`, 0 frames and 0 view renders with 2 docs, 1 modified, 0 toasts, `autosave_timer_armed == true`). Supports `1k`, `10k`, and `embedded-10k` (tested via `embedded_10k_roundtrip_loads_and_matches_counts`, ready for `P3.1`). Added frozen one-command Orion section 2.1 campaign `docs/measurements/U2.8/run.sh`, validator/summarizer `docs/measurements/U2.8/summarize.py` (gating empty `warnings`, `frames.unmeasured == 0`, `tabs` `frames.drawn == 60`, `open-1k <= 33.3 ms`, `open-10k <= 50.0 ms` over `max(max_frame_ms, max_present_interval_ms, step_gap_ms.max)`, and `UB4` `autosave_timer_armed == true`), `docs/measurements/U2.8/test_summarize.py` (`12/12` passing), and `docs/measurements/U2.8.md` (noting `T2.5` is already `done` on `main` and logging CI workflow follow-up for `--features headless` driver tests). Automated Milestone U2 checks on macOS development machine (`OMNIA_HEADLESS_CI=1`, `--features gpui_platform/runtime_shaders` CLI-only; certifies logic only, never budgets): `omnia-doc` `undo::` (`5/5`), `omnia-app` (`178/179` lib + `1/1` main + `6/6` navigation + headless font/icon checks; **1 pre-existing `UINV8` proptest fails** — `workspace::tests::uinv8_random_tab_switches_preserve_every_documents_state` panics on `mask: u8 >> idx` shift overflow at `workspace.rs:3990` when a doc exceeds 8 items, outside `U2.8`'s Owns and tracked for a separate `fix/` PR before `U2.8` flips to `done`), `omnia-bench` `ui::` (`13/13` with `--features headless`, including `embedded_10k_roundtrip_loads_and_matches_counts`, `headless_open_driver_catches_inter_frame_ui_stall`, and `bench compare` schema checks), `cargo fmt --all --check`, `cargo clippy -p omnia-bench` (0 warnings in `ui.rs`/`main.rs`/`lib.rs` across default and `scene-counts,readback,headless`), `cargo deny check`, `cargo xtask parts --check`, wiki unit tests (`35/35`), `git diff --check`, and Rule-1 scan. Left as `needs-human` awaiting the `UINV8` proptest fix and the owner's Orion run (`bash docs/measurements/U2.8/run.sh`) before flipping `U2.8` to `done` (AGENTS hard rule 3).
2026-12-02 U2.8 done — Orion reference campaign (`attempt-em5RKN6c`, `docs/measurements/U2.8/orion-2026-12-01-pass/`) passed every gated check at both `100%` (`1920x1080`) and `125%` (`1536x864`) on clean `origin/main` (`a0de6d6`, binary SHA-256 `68931c47d2e9c42e56b322fb36780faf86756b658ce4c9faea6efdb439892428`, frozen `run.sh` + `summarize.py` replayed byte-for-byte, `360/360` per-run before/after snapshots verified AC online and `performance` governor across all 4 CPUs, restored to `powersave` on exit; started remotely with owner approval via `systemd-run --user` + `kde-inhibit`, keeping `tailscaled` and SSH up and disclosed). Certifying Orion numbers (`s100` / `s125`): `UB10`/`B5` `open-1k` worst `24.756` / `21.398 ms` (`<= 33.3 ms`), `open-10k` worst `34.832` / `24.347 ms` (median `24.576` / `23.445 ms`, `<= 50.0 ms`), `UB10` `save-1k` p99 `4.013` / `4.045 ms`, `save-10k` p99 `30.670` / `28.529 ms` (`< 33.3 ms`), `autosave-1k` p99 `3.206` / `3.489 ms`, `autosave-10k` p99 `28.971` / `29.605 ms` (`< 33.3 ms`, gesture predicate and `UINV9` ok), `UB2` `tabs-1k` `dirty_to_present` p99 `6.146` / `5.726 ms` (`<= 16.664 ms`) and `frame_ms` p99 `5.265` / `5.005 ms` (`< 16.7 ms`, `UINV8` ok), `UINV8` `tabs-10k` `10/10` (recorded `UB6` `dirty_to_present` p99 `8.094` / `7.049 ms`, `UB9` private memory `240.748` / `239.246 MB`), `UB4` `idle-shell` `0` frames and `0` renders over 10 s with 2 docs (`1` modified, `autosave_timer_armed == true`). Prior Orion attempts recorded honestly in `docs/measurements/U2.8.md`: `attempt-36WnP6l3` (`INCOMPLETE`, `eDP-1` DPMS `Off` withheld Wayland frame callbacks) and `attempt-DhEC2Iaa` (`FAIL` on `f9f8cf8` where `open-10k` hit `60.654` / `53.215 ms` due to UI-thread `TextCache::sync` + `Masks::new`, fixed in PR #213 `a0de6d6`; `UINV8` proptest shift overflow fixed in PR #212 `f9f8cf8`). All Milestone U2 automated tests pass (`omnia-doc` `undo::` `5/5`, `omnia-canvas` `235/235`, `omnia-app` `181/181`, `omnia-bench` `--features headless ui::` `13/13`, `test_summarize.py` `12/12`, wiki tests `35/35`). Unblocks `P3.1`.
2026-12-02 U4.1 done — Implemented floating instrument frames (`UD5`, `UK10`, `UQ14`, `UQ15`, `UINV1`, `UINV2`, `UINV5`, `UTC-instrument`). New `crates/omnia-app/src/instruments/layer.rs` (`pub mod layer; pub use layer::InstrumentLayer;` in `instruments/mod.rs`, `pub(crate) fn spec_for` in `instruments/strip.rs`): `InstrumentLayer` owns cached `FloatingFrame` views in z-order at sheet-relative positions (`open`, `close`, `set_content`, `clamp_to`, `cancel_drag`, `is_open`, `top_kind`, `frame_origin`, `open_count`, `render_count`); frames use `UK10` styling (`bg/card`, 1 px `rule`, radius 12, shadow `(0, 14)` blur 36, 38 px header with `Source Code Pro` 11 designator `XSC1`/`XMM1`/`XBP1` + `Inter` SemiBold 13 title + close `IconButton` `"x"` with `stop_propagation` so closing never initiates a header drag, `576x468` oscilloscope / `320x220` default), `no_pointer_focus` + `occlude` + `on_any_mouse_down`/`on_scroll` propagation stop so pointer and wheel input never move GPUI focus or leak to `SheetCanvas`, capture-phase header dragging (stopping move propagation while dragging) notifying only `InstrumentLayer`, `KeyTargetRouter` routing (`KeyTarget::Instrument(id)`, `Esc` returning `KeyTarget::Sheet` without moving GPUI focus), strip placed-dot synchronization (`InstrumentStrip::set_placed`), and resize clamping keeping the 1 px top border + 38 px header inside `sheet-area` (`HEADER_HEIGHT + FRAME_BORDER`) without extra notifies when empty. Mounted `InstrumentLayer` as a `.cached()` sibling above `SheetCanvas` and below `ToastLayer` inside `sheet-area` in `crates/omnia-app/src/workspace.rs` (owner-approved `Owns` extension, 2026-12-01), added `Workspace::instrument_layer()`, cancelled active drags in `Workspace::close_overlays`, and routed `ToggleInstrument` through `Workspace::toggle_instrument` with `action_enabled` (`UINV5`) while preserving `S3.2`'s sheet-symbol placement for `SHEET_INSTRUMENTS` when not yet open and raising already-open frames (`UD5`; `S3.3`/`S3.4` will open floating frames for placed `XSC`/`XMM`/`XBP` instances and supply live sheet reference designators). Updated `ui-plan.md` §10 `InstrumentLayer` signatures. Headless tests cover `ud5_frames_drag_raise_clamp_and_release_key_target` (`layer.rs`) and full-workspace `utc_instrument_open_drag_raise_esc_clamp_and_close_with_zero_sheet_paints` (`workspace.rs`: empty-resize zero extra notifies, 2 frames opened from strip + strip dot update, 30-frame 200 px header drag, click-raise, scroll occlusion, `Esc` key-target return with `<= 1` modality paint per `UQ15` and `0` shell-caused sheet paints, strip raise, close button + dot clear, window resize and dock-toggle clamping). Checks on a macOS development machine (native Metal Toolchain, certifies logic only): `cargo fmt --all --check`, `cargo clippy -p omnia-app --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`183` lib + `1` bin + `6` navigation + headless font/icon tests), `cargo deny check`, wiki unit tests (`35/35`), `git diff --check`, and Rule-1 scan all passed. Left to CI (`windows-latest`): workspace-wide clippy, `omnia-bench` clippy, and `cargo test --workspace`. Nothing measured.
2026-12-02 U5.1 done — Routed Undo, Redo, Delete and Select All through `SheetCanvas` and subscribed to the active canvas via `subscribe_history` (UD3, UD6, UINV5, UINV6, UINV14, T5.2 C1–C4). The registry uses the T5.2 action types for the Edit and Place menus and binds R, X, Y and W once in `Sheet` (UINV4). Starting Wire from the dock returns focus to the sheet under UQ14. The real drag test exposed an unmounted gesture owner. The owner approved adding `input.rs` and `overlay.rs` to mount that view with one cached sheet and share its hitbox with navigation (D7). A tab switch releases live pointer input and preserves selection and tool. Independent review (`claude-opus-5-5`, PR #222) caught a synchronous re-dispatch recursion in `canvas_action` when invoking Edit ▸ Rotate/Mirror or Place ▸ Wire from the menus during inline net-label editing (`TEXT_FIELD_CONTEXT`); fixed by gating those actions off during label editing in `capture_action`, checking `contains_focused`, and adding a drop-safe re-entrancy guard in `on_action`, with a headless regression test covering all four menu actions while editing a net label (both with label-editor focus and dock focus). Headless tests cover one-step drag undo from the Edit menu and Ctrl+Z with dock focus, redo and save-point indicators (INV5, UINV6), capture release on tab switch, the edit menus and keys, wire commit, label-editing menu guard, and the static paint count during dock resizing (UINV2). Local checks on an arm64 macOS development machine with the native shader toolchain passed: `cargo fmt --all --check`, `cargo clippy -p omnia-app -p omnia-canvas --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app -p omnia-canvas` (186 app and 235 canvas lib tests, plus integration tests and doctests), `cargo deny check`, wiki tests (35), `git diff --check`, and the hard-rule scan. Workspace clippy, feature-enabled bench clippy, and workspace tests are left to CI (`windows-latest`). No performance measurement was taken.
2026-12-02 U3.4 done — Home screen (`UD15`, `UK8`, `UK13`, `UD12`, `UD3`, `UD9`, `UD7`, `UQ1`, `UQ3`, `UQ7`, `UINV1`, `UINV5`, `UINV14`). New `crates/omnia-app/src/home/{mod.rs,sidebar.rs,cards.rs}`: `HomeScreen` (`HomeSection::{Home, Recent}`, `HomeViewMode::{Grid, List}`, `ProjectFolder`, `TemplateItem`, `HomeEvent`) with the 288 px `UK8` sidebar (wordmark, `U3.1` `TextField` live search filtering by name, primary `New design`, working `Home`/`Recent`, disabled `Templates`/`Part libraries`/`Simulation results` with `"Not available yet"` tooltip per `UQ7` and `UQ1` `text/secondary` on `bg/panel`, inferred `Projects` parent folders with counts per `UQ3`, instruments blurb, omitted account footer) and `UK8` main panel (Grid/List toggle with `UQ1` `text/primary` on `bg/inset`, 236 px cards with 152 px `stage/paper` plain thumbnails showing part count until `U4.6`, recovery cards from `recovery::scan_recovery_dir` with `Restore`/`Discard`, 6-card combined Home grid cap with recovery first per `UK13`/`UD15`, missing-file entries with inline `Remove from Recent` and `ErrorDialog` fallback staying on Home without flashing Workspace, hidden-when-empty `"Start from a template"` row with `UQ1` `text/primary` subtitle/empty-state on `bg/inset`, and `UD12` responsive 3/2/1 columns via `grid_columns`). Out-of-Owns wiring (`AGENTS.md` step 4): added `pub mod home;`, `HomeScreen` re-export, and `open_app` in `crates/omnia-app/src/lib.rs` (opening CLI paths in the background when `--home` is combined with paths, while keeping `open_workspace` / `open_workspace_with_paths` unchanged); wired `open_app` in `crates/omnia-app/src/main.rs` for `--home` / empty-path launch (`UD15`) with `--frames` support on `Home`; added `Screen::Home`, `Shell::new_on_home`, `Shell::show_home`, `Shell::show_workspace`, deferred `HomeScreen::new_deferred` construction so Workspace launches pay zero Home startup I/O (`UB1`), Home-aware `RecoveryOffer` handling (never opening workspace-only modal `RecoveryDialog` on Home per `UD9`), `HomeEvent` dispatch, and `Shell`-hosted `KeyTargetRouter` reuse on `Home` (no second router) in `crates/omnia-app/src/shell.rs`; added `WorkspaceEvent::{ShowHome, ShowWorkspace, RecentFilesChanged}`, `ShowHome` (`Ctrl+Shift+H`), last-tab-close transition, and Home open/restore/discard/template hooks in `crates/omnia-app/src/workspace.rs`. Follow-up note for `U3.6`: `widgets/text_field.rs` placeholder text uses `text/muted` on Home's `bg/inset` search box (`UQ1` contrast pass). Independent review (`claude-opus-5-5`, PR #220) requested UQ1 contrast substitutions, merging `origin/main` (`U4.1`), staying on Home without flash for missing cards and failed recovery restores, deferring Home startup disk scans on Workspace launches, capping combined Home grid cards at 6, handling `--home` with paths, name-only search, item-keyed card press IDs, and §10 visibility alignment — all applied and covered by new headless tests. Updated `ui-plan.md` §10 signatures. Checks run locally on macOS (non-reference, native Metal toolchain): `cargo fmt --all --check`, `cargo clippy -p omnia-app --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`202` lib + `1` bin + `6` navigation + headless fonts/icons), `cargo deny check`, `python3 -m unittest discover -s .github/wiki -p 'test_*.py'` (35 tests), `git diff --check`, and Rule-1 / zero-`#[allow]` audits; full `--workspace` clippy/tests and `omnia-bench` `--features scene-counts,readback` clippy are left to CI (`windows-latest`). Nothing measured.
2026-12-02 U5.2 done — Placement through toolbar part picker, `Place > Part`, and catalog provider (`UD2`, `UD3`, `UQ14`, `UQ15`, `UINV1`, `UINV2`, `UINV5`, `UINV14`, `PD11`, `XD3`, `T5.3`). `actions.rs`: enabled `CanvasEdits::place` in `CanvasEdits::workspace()` while leaving `clipboard` `false` (`U5.3`), updating `workspace_canvas_edits_enables_history_delete_select_all_and_place`. `parts/picker.rs`: `PartPicker::choose` now calls `self.dismiss(cx)` before dispatching `PlacePart { symbol }` so `KeyTargetRouter` returns to `KeyTarget::Sheet` before `PlacePart` runs. `workspace.rs`: added `pub fn place_part` (`ui-plan.md` §10 updated) sharing `start_place_tool` with `place_instrument`, wired `.on_action` for `PlacePart` (`UINV5`-checked via `place_part_enabled`), and ensured `window.focus(&canvas_focus, cx)` is called only when `!canvas_focus.contains_focused(window, cx)` (`UQ14` — zero focus/shell static sheet paints before preview when the sheet is already focused, at most one focus-caused paint when moving from a chrome control); verified `document.rs`'s existing `Catalog::builtin().place_symbol(...)` provider (`PD11`/`XD3`) end-to-end through both picker and `Place > Part` commits. After merging `U5.1` (`1bdff95`) and PR #223 (`accdc89`, flat sibling `.cached()` sheet/overlay views), dropped the temporary workspace-side `OverlayView` mount / `space_held` / `focus_sync` bridge in favor of `SheetCanvas::mount_overlay` + `static_sheet_view`. Independent review (PR #221) approved and suggested non-blocking polish: removed redundant workspace-side provider re-installs (keeping `document.rs` as the single source), exercised `PartPicker::choose` via keyboard `Enter` in Case 2 with static-sheet paint checks, separated the Case 3 `UQ15` modality switch via `to_mouse`, and reverted an unrelated `activate` check and `&mut Window` signature. Headless GPUI tests in `workspace.rs` verify: (1) placing a resistor from toolbar Basic picker and `Place > Part` updates `In use` (toolbar + menu) and `Ctrl+Z` removes each placement back to `0`; (2) committing `IC-COM-OpAmp` through Analog embeds `omnia:opamp-generic` with its `Subckt` + `[sim.supply]` catalog definition (`UINV5` disabled check included); and (3) `UQ14`/`UQ15` paint isolation (`0` shell/focus static sheet paints when sheet is already focused before preview, `<= 1` focus paint from a focused toolbar control via keyboard `Enter` or pointer choice, and `modality_paints <= modality_switches`). Checks on macOS development machine (non-reference; native Metal toolchain): `cargo fmt -p omnia-app -- --check` (`cargo fmt --all --check` left to CI due to pre-existing unrelated rustfmt diff in `omnia-agent`), `cargo clippy -p omnia-app --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`206` lib + `1` bin + `6` navigation + headless font/icon checks), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35` tests), `git diff --check`, Hard Rule 1 scan, and zero-`#[allow]` check (`omnia-bench` has pre-existing macOS-only `dead_code` warnings in unmodified `crates/omnia-bench/src/spike/plugin_surface.rs`; full Windows CI + `--workspace` checks run in CI). Nothing measured.
2026-12-02 U5.3 done — Clipboard (`T7.1`, `UD3`, `UQ14`, `UQ15`, `UINV2`, `UINV5`, `UINV6`, `UINV14`, `INV4`, `INV11`). `actions.rs`: enabled `CanvasEdits::clipboard` in `CanvasEdits::workspace()` (all four edit gates now active in live workspaces) and updated `workspace_canvas_edits_enables_all_edit_gates` to verify `edit.cut`, `edit.copy`, and `edit.paste` gating against `has_selection` and `has_clip`. `workspace.rs`: initialized `CommandState::has_clip` from `SheetCanvas::has_clip(cx)` in `build_sheet_with`, synced `has_clip` in `sync_active_metadata` and via `sync_clipboard_state` after `cut`/`copy`, and observed `omnia_canvas::CanvasClipboard` globally (`cx.observe_global::<CanvasClipboard>`) so external clipboard changes or clears update `CommandState::has_clip` without notifying `SheetView` (`UINV2`/`INV11`). `Workspace::{cut, copy, paste}` guard against `canvas.is_editing_label(cx)` (independent review finding, PR #225: menu/toolbar Cut/Copy/Paste are no-ops while inline net-label editing is open, matching `U5.1`'s `canvas_action` rule so active label text is never discarded and the schematic clipboard is never overwritten). `Workspace::paste` re-checks `SheetCanvas::has_clip(cx)` (`UINV5`), closes open menus and toolbar popovers, invokes `SheetCanvas::paste`, and focuses the canvas only when focus is outside the sheet (`UQ14` — zero focus-caused static sheet paints when the sheet is already focused; focuses the sheet from a dock/chrome control so `R`/`X`/`Y` rotate/mirror the paste ghost). Headless GPUI tests in `workspace.rs` verify: (1) copying a 2-resistor wired subcircuit from Tab 0 and pasting into Tab 1 (and onto Tab 0 at a disjoint offset, recomputing post-paste source `NetId`s to confirm all 6 nets are mutually distinct) preserves exact internal connectivity with zero connection to the source (`T7.1`), unique designators, `INV4` undo/redo, and `0` static sheet paints on select-all/copy/arming paste (`INV11`/`UQ15`); (2) toolbar/menu Cut, Copy, and Paste (`UQ14` focus move from Toolbox dock for `R` rotation during paste, `0` static sheet paints when sheet is already focused, `UINV5` disabled-flag no-op including disabled Copy/Cut against a cleared clipboard, and `CanvasClipboard` observer update on `clear_clip`); and (3) menu and toolbar Cut/Copy/Paste no-ops while editing a net label inline (both with label-editor focus and dock focus). Checks on macOS development machine (non-reference; native Metal toolchain): `cargo fmt -p omnia-app -- --check` (`cargo fmt --all --check` left to CI due to pre-existing unrelated rustfmt diff in `omnia-agent`), `cargo clippy -p omnia-app --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`209` lib + `1` bin + `6` navigation + headless font/icon checks), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35` tests), `git diff --check`, Hard Rule 1 scan, and zero-`#[allow]` check (`omnia-bench` has pre-existing macOS-only `dead_code` warnings; full Windows CI + `--workspace` checks run in CI). Nothing measured.
2026-12-02 U3.3 done — Preferences and Help dialogs (`UD5`, `UD10`, `UD14`, `UD16`, `WD12`, `WK10`, `UQ1`, `UQ5`, `UQ11`, `UQ12`, `UINV1`, `UINV5`, `UINV9`, `UINV12`, `UINV13`, `UTC-wiring-prefs`). Created `crates/omnia-app/src/dialogs/prefs.rs` (`PreferencesDialog`, `PreferencesDialogEvent`: Appearance `Graphite`/`Gray`/`Match system`, Schematic symbols `IEEE`/`IEC` stored per `UQ12`, Wiring `follow_on_move` / `follow_pin_threshold` via `TextField` validated strictly as ASCII digits through `omnia_doc::prefs::WiringPrefs::new` with a unified inline `Role::Alert` rejection message on invalid input including `"+5"` / `select_mode` `Intersecting`/`Enclosed` / `delete_wires_with_part`, and Files `autosave` per `UQ5`; emits `Changed(Prefs)` immediately on valid change and closes on `Close`, `Esc`, or `TextFieldEvent::Cancel`; spacing fits inside `UK1` 600 px height with zero clipping of the Autosave row even while the inline error banner is visible), `crates/omnia-app/src/dialogs/shortcuts.rs` (`ShortcutsDialog`, `ShortcutsDialogEvent`, `ShortcutGroup`, `ShortcutRow`, `registry_shortcuts(os)` generated directly from `actions::TopMenu::ALL` + `actions::menu_actions` plus any `MenuPlace::None` bound actions in a trailing `"General"` group, formatted with `keymap::format_keybinding`, `UQ11`, with a focusable `ScrollHandle` viewport and keyboard scrolling via `Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End`), and `crates/omnia-app/src/dialogs/about.rs` (`AboutDialog`, `AboutDialogEvent`, `NoticeSection`, `APP_VERSION` from `CARGO_PKG_VERSION`, and `THIRD_PARTY.md` normalized into clean plain-text paragraphs and bullets in a focusable keyboard-scrollable `ScrollHandle` pane). Minimal non-owned wiring logged transparently: `crates/omnia-app/src/dialogs/mod.rs` exports the three dialog modules and adds `attach_scroll_keys` (`UINV12`); `crates/omnia-app/src/shell.rs` wires `Preferences` (`Ctrl+,`), `ShowShortcuts` (`F1`), and `About` into `Shell::render` and `ModalLayer` (respecting `UINV5` `FirstBoot` disabling and `UINV13` modal blocking, serializing atomic `prefs.ron` writes on `cx.background_executor()` per `UD10` with warning toast on write failure and synchronous flush on window close, and syncing `Workspace::sync_autosave_prefs` for `UINV9`), with applying wiring preferences to canvases left to `U5.4` and live theme switching left to `U3.2`. Updated `ui-plan.md` §10 with the new `Shell` and dialog public signatures and constants. Headless tests cover `threshold_validation_accepts_positive_u16_and_rejects_zero_and_non_numeric` (including `"+5"`), `registry_shortcuts_equals_actions_registry_bindings` (Windows/Linux/macOS), `third_party_notices_match_third_party_md_headings_and_version_is_present` (including no raw Markdown syntax), `utc_wiring_prefs_storage_validation_and_restart_toast` (`Ctrl+,`, threshold `3` persisted via background save to `prefs.ron`, inline rejection of `0` and `"a"` leaving `prefs.ron` untouched, zero-clipping body/Autosave layout and `UK1` height fit with and without error banner, all other `UD14` controls by pointer and `Shift+Tab`+`Enter`, `UINV9` autosave timer disarming, `Esc` from `TextField`, isolated `TempDir` simulated restarts loading `"3"` and rejecting `follow_pin_threshold: 0` with warning toast, `WK10` default `8`, and file untouched), and `u3_3_shortcuts_and_about_dialogs_work_from_f1_menus_and_home_with_uinv5_uinv13` (including `UINV12` keyboard scrolling and `Tab` focus cycling on both `ShortcutsDialog` and `AboutDialog`). Checks on macOS development machine (non-reference; native Metal toolchain): `cargo fmt -p omnia-app -- --check` (`cargo fmt --all --check` left to CI due to pre-existing unrelated rustfmt diff in `omnia-agent`), `cargo clippy -p omnia-app --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`214` lib + `1` bin + `6` navigation + headless font/icon checks), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35` tests), `git diff --check`, Hard Rule 1 scan, and zero-`#[allow]` check (`omnia-bench` has pre-existing macOS-only `dead_code` warnings; full Windows CI + `--workspace` checks run in CI). Nothing measured.
2026-12-03 U1.9 needs-human — Golden harness and workspace goldens (`UD21`, `T3.2`, `G12`, `UQ1`, `UH2`). New `crates/omnia-app/tests/golden_shell.rs` (`harness = false`, dev-dependency `omnia-golden` in `crates/omnia-app/Cargo.toml`) renders `Workspace` with the paper-and-grid sheet at 1440×900 in both themes at 1.0, 1.25 and 1.5 under the T3.2 rule (at most 0.1% of pixels differ by more than 2/255); `cargo xtask golden [--update]` now runs (`omnia-app`, `golden_shell`); `tests/golden/shell/` holds only a README until UH2 approves, then the six PNGs are generated on a Windows machine and committed. Deviation outside Owns, logged here: `tests/golden/src/lib.rs` gained `capture_with`/`run_with` (caller-supplied `gpui::Application`, so `omnia_app::application()`'s embedded icons resolve) and now checks inside the application before it quits, because GPUI's macOS quit terminates the process and nothing after `Application::run` ran there — the sheet/overlay suites previously exited 0 on macOS without comparing; their Windows behaviour is unchanged. Candidates rendered on a macOS development machine (Apple M1 Max, macOS 27.2; certifies nothing, and not a Windows golden machine): update wrote 6, unchanged re-run matched all 6 with 0 differing pixels, and a temporary `TOOLBAR_GROUP_GAP` 8.0→9.0 (one toolbar group moves 1 px, reverted) failed all 6 (5550–9967 differing vs limits 1296–2916). Side-by-side against both mockups with every visible difference, including the one unapplied UQ1 substitution (sim-unavailable `Transient` in `text/muted`), is in `docs/measurements/U1.9.md` with the candidate PNGs in `docs/measurements/U1.9/`. Checks under the pinned toolchain: fmt clean for touched files (five pre-existing diffs in `crates/omnia-agent/src/schema/codec.rs` on `main`, untouched), targeted clippy `-p omnia-app -p omnia-golden -p xtask` pass (workspace and bench clippy stop on the pre-existing `omnia-agent` `needless_bool`), `omnia-golden` 6/6, `xtask` 21/21, wiki 35/35, `cargo deny check` pass; `cargo test --workspace --no-fail-fast` passes except the sheet/overlay suites against their Windows PNGs on macOS, `golden_shell` (no PNGs until UH2), and the three pre-existing macOS `ek10_*` plugin-surface tests. Left `needs-human` for UH2 (AGENTS hard rule 4).
2026-12-03 U3.5 done — First boot screen (`UD15`, `UK9`, `UK1`, `UK7`, `UD1`, `UD3`, `UD10`, `UQ1`, `UQ9`, `UQ12`, `UQ14`, `UINV1`, `UINV5`, `UINV12`, `UTC-first-boot`). Created `crates/omnia-app/src/first_boot.rs`: `FirstBootScreen` and `FirstBootEvent::Accept(Prefs)` in `KeyContext::FirstBoot` with frameless chrome (`title_bar::drag_area` and right-hand `WindowControl::ALL` controls when `title_bar::draws_window_controls` is true, omitted on macOS, no menu bar or title-bar logo tile per `UD1`/`UK9`), the `UK9` hero panel (`588 px` wide at `(12, 12)`, radius `18`, Omnia wordmark, tagline, three promise rows with Tabler icons `route`/`device-desktop-analytics`/`gauge`, version and local-only footer, scaling down cleanly to `960x600`), and the `UK9` setup column (`x = 640`, `760 px` wide at `1440x900`, responsive column ratios `< 1440 px` / `< 1200 px` with compact card width `setup_width < 660 px` and compact height `total_height < 760 px` so all four sections including section 4 stay visible without scrolling at `960x600`): (1) Appearance selector (`Graphite`, `Gray`, `Match system`; note `ThemeChoice::System` resolves to `Graphite` until `U3.2` adds OS-appearance tracking) with live miniature workspace thumbnails drawn strictly from `GRAPHITE`/`GRAY` tokens (`UINV1`) and immediate `ActiveTheme` live preview on selection; (2) Schematic symbols selector (`IEEE · ANSI`, `IEC 60617`) with `stage/paper`/`stage/ink` vector previews stored in `Prefs::symbols` (`UQ12`); (3) reserved Part libraries row listing only what this build ships (`Omnia basics` with `SymbolLibrary::builtin().len()` built-in symbols, `UQ9`); (4) reserved Simulator row showing `"Simulator: not available in this build"` (`UQ9`, zero unbuilt or third-party references); and footer with disabled `"Open a sample"` (`UD15`) and primary `"Start designing"` button plus `Enter` (`NavConfirm`) accepting the shown choices. Interactive radio cards use `Role::RadioButton` inside `Role::RadioGroup`, suppress mouse-down focus (`no_pointer_focus`, `UQ14`/`UG15`/`UG16`), and support `Tab`/`Shift+Tab`, `Left`/`Right` cycling, and `Space` selection while `Enter` bubbles straight to root `accept` (never reverting a pointer selection when another card holds keyboard focus), reusing `Shell`'s single `KeyTargetRouter` outside any `Workspace` (`UD3`/`UQ14`). Text directly on `bg/backdrop` uses `text/primary` for `UQ1` contrast in both themes. Minimal non-owned wiring logged transparently (`AGENTS.md` step 4): added `pub mod first_boot;`, `FirstBootScreen` re-export, and `UD15` startup routing in `crates/omnia-app/src/lib.rs` (opening `FirstBoot` when `prefs.ron` is `LoadOutcome::Missing` and neither `--home` nor CLI file paths were passed, keeping `Workspace` for CLI paths and `Home` for `--home`, existing `prefs.ron`, or `LoadOutcome::Unreadable` with warning toast, and initializing `ActiveTheme` from loaded `Prefs` when not pre-installed); added `Screen::FirstBoot`, `Shell::new_on_first_boot`, `Shell::first_boot`, `ActiveTheme` observation on `Shell`, `FirstBootEvent::Accept` handling (updating `ActiveTheme`, pushing the accepted theme into `StatusBar::set_theme` and `Readouts::set_theme`, updating `CommandState::theme`, persisting `prefs.ron` atomically via `apply_preferences_change`, and transitioning to `Screen::Home`), `--frames` countdown support on `FirstBoot`, and no `MenuBar::attach_actions` or workspace-only modal `RecoveryDialog` while on `FirstBoot` in `crates/omnia-app/src/shell.rs`; added temporary `set_theme` / `theme` methods on `StatusBar` (`crates/omnia-app/src/status_bar.rs`) and `Readouts` (`crates/omnia-app/src/readout.rs`, invalidating `ReadoutCache` only on theme change so warm-frame `UB5` allocations stay zero; `U3.2` will replace these with global `ActiveTheme` observation); and isolated `PrefsPath` to a temp `prefs.ron` in `crates/omnia-app/src/home/mod.rs`'s existing `u3_4_open_app_starts_on_home_when_empty_or_flag_and_workspace_when_paths` test so it continues exercising the non-first-boot `Home` launch path. Updated `ui-plan.md` §10 with the new `Shell`, `first_boot.rs`, `StatusBar`, and `Readouts` public signatures, constants, and compact thresholds. Headless tests in `first_boot.rs` cover `utc_first_boot_missing_prefs_enter_writes_defaults_and_opens_home` (`UTC-first-boot`), `u3_5_choosing_gray_before_enter_writes_gray_and_renders_home_in_gray` (live `Gray` preview without stealing focus, `IEC` symbol storage, `Enter` writing `prefs.ron`, rendering `Home` in `Gray`, and `Ctrl+N` opening `Workspace` with `StatusBar`, `Readouts`, and `OverlayView` in `Gray`, plus simulated restart opening `Home` in `Gray`), `u3_5_start_button_system_theme_disabled_sample_and_reserved_rows` (`UD15`/`UQ9`), `u3_5_keyboard_navigation_reuses_shell_key_target_router` (`UD3`/`UQ14`/`UINV12`, pointer-after-Tab `Enter` regression check, keyboard `Space` on `"Start designing"`, and closing or `Ctrl+Q` leaving `prefs.ron` absent), `u3_5_uinv5_first_boot_gates_disabled_actions_and_omits_menu_bar` (`UINV5`), and `u3_5_uk9_bounds_small_window_and_startup_routing` (`UK9` bounds at 1440x900, non-overlapping visible section-4 layout at `UK1` 960x600, platform window-control visibility, CLI paths, `--home`, and corrupt `prefs.ron`). Independent review (`claude-sonnet-5-5`, PR #234) resolved both blocking findings (`StatusBar`/`Readouts` theme sync on Accept, card `NavConfirm` pointer-override revert) and non-blocking compact visibility, copy, `RadioGroup`/`RadioButton` roles, and test gaps, then approved on re-check (`fc7ead4`); merged `origin/main` (`c2c27f2`) and clarified compact threshold descriptions. Checks on macOS development machine (non-reference; pinned Rust `1.98.1` toolchain from `rust-toolchain.toml`): `cargo fmt --all --check`, `cargo clippy -p omnia-app --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app`, `cargo deny check`, `python3 -m unittest discover -s .github/wiki`, `git diff --check`, Hard Rule 1 scan, and zero-`#[allow]` check; workspace-wide clippy/tests and `omnia-bench` `--features scene-counts,readback` clippy are left to CI (`windows-latest`). Nothing measured.
2026-12-03 U4.5 done — Keyboard reach and focus (`UD20`, `UD3`, `UG8`, `UG9`, `UINV1`, `UINV2`, `UINV3`, `UINV12`, `UQ6`, `UQ14`, `UQ15`). Added `chrome::tab_order` in `crates/omnia-app/src/chrome/mod.rs` defining the `UINV12` workspace tab stops (`MENU_BAR` → `TOOLBAR_*` → `SHEET` → `INSTRUMENT_FRAME_BASE` → `INSTRUMENT_STRIP_BASE` → `TAB_BASE`/`TAB_NEW` → `PANEL_TOGGLE_BASE` → `STATUS_BAR`, plus `configure_sheet_focus`). Wired keyboard-only Tab/Shift+Tab focus handles, zero-layout-shift 2 px `omnia-theme` `focus_ring` overlays (`UQ6`/`UINV1` across `menu-bar-labels`, `toolbar-in-use`, `toolbar-analysis`, `sheet-focus-ring`, `instrument-frame-*`, `tab-*`, `panel-toggle-*`, `status-bar`), `id`+`role` (`UG9`), and `aria_*` metadata across `chrome/{title_bar,menu_bar,toolbar,tab_strip}.rs`, `instruments/{strip,layer}.rs` (with dynamic z-order `tab_index` sync without notifying on drags, single-`Esc` return to sheet from any focused frame or close button, and `KeyTarget::Instrument` intercepting only `Nav::Cancel` per `UD3`/`UQ14` reconciliation note), and `dialogs/{unsaved,error,prefs,shortcuts,about}.rs` (fixing `scroll_focus` `.tab_stop(true)` in Shortcuts and About). Kept disabled buttons (`widgets/button.rs`) and disabled `toolbar-in-use` (`parts/picker.rs`) in the dispatch tree with `tab_stop(false)` and `"unavailable"` so disabling a focused control never strands focus, and keyed `TabStrip` tab focus handles by document entity ID with synchronous focus recovery when a focused tab closes. Minimal non-nominal file touches logged transparently without modifying `first_boot.rs`, `files.rs`, `readout.rs`, or `crates/omnia-canvas/`: `widgets/button.rs`, `parts/picker.rs`, `status_bar.rs`, `widgets/text_field.rs` (`UTC-type-r` doc/test alignment for `Instrument(id)`), `key_target.rs` (`set_sheet_focus`/`clear_sheet_focus`/`focus_sheet -> bool`, `close_instruments`, `overlay_active` narrowed to `Menu | Popover(_)` so `TextField` keeps editing keys with open frames, and intercepting only `Nav::Cancel` for `KeyTarget::Instrument`), `document.rs` (`SHEET` `3_000` tab order), `shell.rs` (`sync_workspace_router`, `apply_first_boot_state`, `apply_home_state`, `show_workspace` return-focus registration, `Workspace::close_overlays(&self.workspace, window, cx)` releasing instrument key targets for modals and Home, and `ModalLayer::set_restore_focus` when switching screens under an open modal), `workspace.rs` (`ScreenKind::Workspace`-gated `apply_active_index` focus/router sync, `sheet-focus-ring` overlay in `sheet-area` instead of modifying `omnia-canvas`, doc-keyed `TabStrip` sync in `sync_active_ui`, and `close_overlays` releasing instrument key targets), `home/mod.rs` (`tab_group` ordering so Home `MenuBar` is first Tab stop), and `ui-plan.md` (`UD3`, dated `UQ14` reconciliation note flagging owner confirmation, and §10 updates). Note on `SheetView` focus ring (`UD20`): `Workspace` paints `sheet-focus-ring` cleanly over `sheet-area`; if the `canvas` lane later wants `SheetCanvas`/`SheetView` itself to draw an internal ring, that belongs to a `canvas`-lane follow-up. Added `crates/omnia-app/tests/focus.rs` covering forward/reverse `UINV12` order, `Esc` focus/target return across menu/frames/modals/Home/loading tabs, frame-open chrome `Enter`/arrow activation, frame-open modal & Home `TextField` editing with single-`Esc` dismissal and Workspace/Home modal restore-focus preservation, disabled-control & closed-tab focus survival, multi-frame `Esc`, `UQ14`/`UQ15` pointer isolation, `UINV3` per-binding keyboard execution, and `UD20`/`UG9` outer+inner zero-shift focus rings. Checks on macOS development machine (non-reference; native Metal toolchain, pinned `rustc 1.98.1`): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`224` lib + `1` bin + `11` focus + `6` navigation + headless font/icon/golden checks), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35` tests), `git diff --check`, Hard Rule 1 scan, and zero-`#[allow]` check all pass (`omnia-bench` has only pre-existing macOS-only `dead_code` lints and Windows/Linux-only tests in unmodified `crates/omnia-bench/src/spike/plugin_surface.rs`; full workspace/bench clippy and Windows goldens run in CI). Nothing measured.
2026-12-04 U3.2 needs-human — Runtime theme switching (`UD13`, `UD14`, `UG12`, `D7`, `UINV1`, `UINV2`, `UINV5`, `UINV13`, `UTC-theme`, `UQ6`). `theme.rs` adds `set_choice` (View > Theme through `SetTheme` on the `Shell` root, Preferences, First boot) and `follow_appearance` (`Window::appearance` at launch and `observe_window_appearance`; dark appearances Graphite, light Gray). Every cached or screen view observes `ActiveTheme` from its first render through one crate-private `ThemeObserver`, which notifies once per change of theme and not for a change of preference that keeps it. `Workspace` observes the global and hands the theme to the status bar, the readouts, the menus' checked entry and the active tab's sheet (`Workspace::apply_theme`, replacing the push from `Shell`'s First boot accept); a hidden tab's sheet gets it on activation. View > Theme and Preferences are one `Prefs::theme`, applied at once and written to `prefs.ron`; one app-scoped `PrefsSaver` coordinator serializes all background and close/Quit `prefs.ron` writes under a shared I/O mutex (`io_lock`) with monotonic revision tracking (`latest_rev`, `saved_rev`) so an older background write cannot overwrite a newer switch or Quit flush and closing one window never clears another window's pending save, while leaving absent or unreadable `prefs.ron` files untouched on clean quit (`ud14_quit_immediately_after_theme_switch_persists_latest_choice`, `ud10_quit_without_prefs_change_leaves_unreadable_prefs_untouched`, `ud14_older_background_save_cannot_overwrite_quit_flush`, `ud14_two_windows_serialize_saves_without_clearing_other_windows_pending_change`). First boot's "Match system" subtitle no longer says it falls back to Graphite. The tooltip view takes no observer: it is drawn afresh with each frame. `ui-plan.md` `UD13` and §10 updated. Headless `UTC-theme` tests in `theme.rs`: Graphite → Gray → Match system (system dark) with both docks, a floating instrument frame, a toast and two tabs open (each shown view renders once per switch, the shown sheet paints once, the hidden sheet neither paints nor changes until activated, then paints once); system light and dark while following; no cached view or sheet redraws for a preference change that keeps the theme; Home and First boot; state after switching equal to a fresh start; launch under `System` reading the window appearance; View > Theme, Preferences storage, immediate-`Quit` flush, and multi-window/late-background-write serialization. The pinned GPUI does not let another crate change the test window's appearance, so these tests pass a dark system to `follow_appearance`, the one call the observer makes; the observer registration itself has no headless test. Reverted `tests/golden_shell.rs` back to `origin/main` so `U1.9`'s owned file stays untouched; instead added standalone `crates/omnia-app/tests/theme_golden.rs` (`harness = false`, registered in `crates/omnia-app/Cargo.toml`) rendering Graphite, Gray, and live-switched Graphite → Gray → Graphite workspaces at 1.0, 1.25, and 1.5 without depending on `UH2`'s uncommitted PNGs (`workspace_theme_switch_matches_fresh`). Diagnostic only, on a macOS development machine (Apple M1 Max, macOS 27.2; certifies nothing): `cargo test -p omnia-app --test theme_golden` matched all 9 switched-vs-fresh comparisons with `0` differing pixels (`max_delta=0`) across `1.0`/`1.25`/`1.5` and passed all 3 Graphite-vs-Gray distinctness checks (`12/12`); Windows desktop execution of `cargo test -p omnia-app --test theme_golden` remains unverified (hosted Windows CI skips window tests under `OMNIA_HEADLESS_CI=1`), so `U3.2` stays `needs-human` pending Windows verification / owner disposition. For the canvas lane: `canvas-plan.md` section 9 lists `SheetCanvas::set_theme`, which does not exist; the shell uses `OverlayView::set_theme` through `SheetCanvas::overlay`, leaving the canvas's own theme field (read only when no overlay is mounted, which the shell never draws) at its construction value. `UB7` is not measured (`U3.8`). Checks on the same macOS machine with pinned Rust `1.98.1`: `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`236` lib + `1` bin + `11` focus + `6` navigation; window tests skipped), `cargo test -p omnia-app --test theme_golden` (`12/12` on macOS Metal), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35` tests), `git diff --check`, the `UINV1` source test and a zero-`#[allow]` check pass. `omnia-bench` clippy with `scene-counts,readback` stops on two pre-existing macOS-only `dead_code` lints in unmodified `spike/plugin_surface.rs`; it, workspace tests and Windows window tests are left to CI / Windows verification. Nothing measured against a budget.
2026-12-04 U5.5 needs-human — Hosted `T7.3`'s animated `omnia_canvas::InstrumentStub` inside `U4.1`'s `FloatingFrame` (`UD5`, `UK10`, `U3.2`/`UD13`, `D7`, `G6`, `B8`, `INV6`, `INV11`, `UINV1`, `UINV2`, `UG19`). `crates/omnia-app/src/instruments/layer.rs`: `InstrumentLayer::open` creates each new `FloatingFrame` with a running `InstrumentStub::new(theme::theme(cx))` mounted inside an `overflow_hidden` rounded body via `div().size_full().child(content)` (the `UG19` cache boundary is the `.cached()` `InstrumentLayer` inside uncached `Workspace`, which isolates sibling `Workspace` views and `SheetView` from stub animations while any stub tick dirties `InstrumentLayer` and re-renders descendant frames); observes `ActiveTheme` through a `FloatingFrame`-owned `Subscription` (`stub_theme`) holding a `WeakEntity<InstrumentStub>` so `U3.2` runtime theme changes propagate via `InstrumentStub::set_theme` without extra frame renders or notifications when the `&Theme` pointer is unchanged; and stops the stub synchronously via `FloatingFrame::stop_stub` (clears `stub_theme` and calls `InstrumentStub::set_running(false, cx)`, invalidating queued ticks synchronously so any already-queued callback runs once as a no-op and drains to `0` scheduled callbacks after one refresh, `B8`) on `InstrumentLayer::close` and `InstrumentLayer::set_content`. Added `#[cfg(test)] pub(crate) fn InstrumentLayer::frame_stub` and two headless GPUI tests in `layer.rs`: `u5_5_frame_hosts_animated_stub_with_theme_and_lifecycle` (verifying `DEFAULT_INSTRUMENT_SIZE` `576x468` oscilloscope and `320x220` function-generator frames over sibling `.cached()` `OverlayView` at 60 Hz and isolated 30 Hz cadence with `0` `SheetView` or `OverlayView` repaints per `INV11`, documenting the `UG19` paused-sibling descendant repaint, `U3.2` `Gray`/`System` theme propagation and no-op pointer equality, close/reopen/set_content lifecycle, and `0` remaining callbacks after draining one refresh) and `u5_5_full_shell_animated_instrument_preserves_inv11_theme_and_tab_switches` (full `Shell` + `Workspace` verifying `0` `SheetView`, `OverlayView`, `SheetCanvas`, and sibling cached chrome redraws at both 60 Hz and 30 Hz with `UG19` paused-sibling descendant repaint accounted for, `U3.2` runtime `SetTheme` propagation with `1` frame render each and continued `INV11` isolation, `new_document`/`activate` tab-switch post-switch baselines proving `0` animation repaints on either tab while permitting each switch's initial paint, and strip close/reopen lifecycle). Left `needs-human` pending Orion full-shell p99 `< 16 ms` measurement (`T7.3` done-when requires the budget to hold with the `U4.1` frame and full shell, whereas `docs/measurements/T7.3.md` measured only the standalone stub; full-shell timing also covered by `U5.6`/`UH4`). Checks on macOS development machine (non-reference; pinned Rust `1.98.1`): `cargo fmt --all --check`, `cargo clippy --workspace --exclude omnia-bench --all-targets -- -D warnings`, `OMNIA_HEADLESS_CI=1 cargo test -p omnia-app` (`238` lib + `1` bin + `11` focus + `6` navigation + headless font/icon checks; window tests skipped), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35` tests), `git diff --check`, `UINV1` source check, and Rule-1 / zero-`#[allow]` audits all passed; full `--workspace` tests, `omnia-bench` `--features scene-counts,readback` clippy, and Windows CI checks are left to CI (`windows-latest`). Nothing measured.
