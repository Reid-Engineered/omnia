# Omnia application UI: plan (reference)

This file is the reference for everything around the sheet: the window and its chrome, menus,
toolbars, panels, tabs, dialogs, the Home and First boot screens, the action and keyboard
system, the file lifecycle, preferences and theme switching. The work itself is in
[ui-roadmap.md](ui-roadmap.md), which lists tasks that cite the ids defined here.

It sits beside [canvas-plan.md](canvas-plan.md) and [wiring-plan.md](wiring-plan.md) and
re-plans nothing they decide. Every `B`, `K`, `G`, `D`, `INV`, `Q` id is defined in the canvas
plan; every `W`-prefixed id in the wiring plan. Where this plan needs a change in either, section
14 lists it; roadmap task U0.2 applies the list.

Written 2026-11-16. GPUI facts in section 4 were read from source at the pinned revision
`15d136bf8e72ae43b284183ec46940c009460f5c` on that date. No UI code beyond T1.5's status bar
exists yet.

## How to read this file

| Prefix | Meaning | Section |
| --- | --- | --- |
| `UB` | Performance or quality budget, a hard requirement | 2 |
| `UK` | Constant: a number the shell must agree on | 3 |
| `UG` | Fact about GPUI, read from source at the pinned revision | 4 |
| `UD` | Decision | 6 |
| `UINV` | Invariant: a rule that must hold in code, each with a test | 7 |
| `UTC` | Scenario with its expected result | 8 |
| `US` | Spike: a measurement that settles something reading could not | 9 |
| `UQ` | Open question for the owner, each with a default | 13 |

Status words are the canvas plan's: **DECIDED**, **HYPOTHESIS** (build only after the named
spike confirms it) and **DEFAULT** (the owner has not answered; build the default and do not
ask again).

**PROPOSED** marks a decision written for the owner to approve at a named checkpoint. Build
nothing from it, and keep following what it would replace, until that checkpoint is signed.

## 1. Scope

In scope:

- **Workspace shell.** Window chrome and layout, the menu bar, the toolbar, the instruments
  strip, sheet tabs, and the Toolbox, Spreadsheet and Results panels as layout and toggles.
  Their contents are stubs except where a stage 2 workflow needs them: the part picker that
  starts placement, and the Toolbox's Hierarchy, Visibility and Project tabs with the
  Inspector below them (UD22, UD24). Floating instrument windows: frame, drag, stacking and
  focus only.
- **Other screens.** The status bar beyond T1.5, the Home screen (recent files, the sidebar),
  First boot.
- **Action system.** One registry behind menus, toolbar, shortcuts and tooltips, consistent with
  T5.2's keys, with an enabled state for every action.
- **File lifecycle.** New, open, save, save as, recent files, unsaved-changes prompts on close
  and quit, autosave, crash recovery, file errors, the `.omnia` extension.
- **Multiple documents.** Tabs, one `Doc` per tab, switching without losing camera, selection or
  undo history.
- **Theme switching** between Graphite and Gray at runtime, and following the system.
- **Preferences.** A minimal dialog and file, including WD12's wiring preferences.
- **Accessibility basics.** Keyboard reachability, focus order, contrast in both themes,
  screen-reader roles where GPUI provides them.

Out of scope: canvas behaviour (the shell hosts `SheetCanvas` and calls its public methods);
simulation internals, models, netlists, instrument signal processing and result plots (the
shell reserves their places and the states idle, running, paused, failed); a component library
browser and property inspector beyond what placement needs (the data model is in
[parts-plan.md](parts-plan.md); Part Libraries and inspector UI will consume
`omnia-parts::Catalog` and `Doc::part_defs`); printing; packaging, installers and updates; multiple
top-level workspace windows; multi-sheet designs and project containers (UQ3).

`U5.2` follows `T5.3` and parts `P2.4`. It installs the shell placement provider that calls
`Catalog::place_symbol` when `Tool::Place(symbol)` commits. Its placement test checks that a
committed generic op-amp carries the default model binding (`PD11`). Whichever of parts `P2.3`
and `U2.3` merges second wires `SymbolLibrary::check_doc` after `Doc::load` in File > Open and
bumps `UTC-open-bad` and its app fixture from rejected `version:3` to `version:4` (`PD8`,
later bumped to `version:5` when plugin `E2.1` landed RON v4, and `version:6` when global labels
landed RON v5).

Repository facts this plan builds on:

- `crates/omnia-app/` holds `main.rs` (`--frames N`), `lib.rs` (font loading, a `Workspace` that
  embeds `SheetCanvas` and `StatusBar` as cached views) and `status_bar.rs` (T1.5). `lib.rs`
  still has a colour literal (`STAGE_PAPER`, `rgb(..)`) from T0.1; U1.1 removes it.
- `omnia-theme` exposes `Theme` with 35 tokens (22 from `design/omnia.figcraft`, 13 from
  `canvas-tokens.toml`), `GRAPHITE` and `GRAY`.
- `omnia-doc` has `Doc::apply`, `undo`, `redo`, `revision`, `save` and `load` (RON version 4 when
  `ext` is non-empty and version 3 when `ext` is empty, with version 2 read by strict migration;
  `parts-plan.md` `PK9`, `PD8`; `plugin-plan.md` `EK7`, `EQ3`). `revision` advances on
  undo and redo too, so it cannot say "back at the save point" (UD6).
- The mockups are `design/mockups/{workspace,home}-{graphite,gray}.png` (First boot: `UK9`), drawn by
  `design/build-omnia.mjs`, which is the source of the numbers in section 3.

## 2. Budgets

Measured on the reference machine under canvas plan section 2.1: the Orion laptop, 1920x1080 at
60 Hz, 100% and 125%, ten interleaved repetitions, the gate reads the median of run p99s and
reports the range. Numbers from any other machine are recorded and labelled and never mark a
budget met. Every canvas budget (B1 to B10) still holds with the full shell around the sheet;
these are added.

`bench` means `cargo run --release -p omnia-bench --`. `--shell` builds the full workspace
(chrome, toolbar, tabs, strip, status bar, one untitled document) around the sheet instead of
the bare sheet. `bench ui` is the shell script runner (`U2.8` creates `ui.rs` with `open`,
`save`, `autosave`, `tabs` and `idle --shell` per `UQ16`; `U1.10` extends it).

| ID | Budget | Measured by |
| --- | --- | --- |
| UB1 | Cold start. With the full shell, B1 still holds (< 400 ms to an interactive empty sheet), and the shell's own share is ≤ 80 ms: `start --shell` median minus `start` median. Home with 20 recent entries is interactive in < 400 ms, also with three saved projects at the UK19 limits. | `bench start --shell`, `bench start`, `bench start --home --recent 20`, `bench start --home --recent 20 --projects 3` |
| UB2 | Responsiveness. Opening a menu, a popover or a dialog, toggling a panel, and switching between two `1k` tabs are drawn in the next frame: dirty-to-present p99 ≤ one refresh interval, and frame p99 within B3 while the `1k` sheet is open. | `bench ui --sheet 1k --script menus\|popovers\|dialogs\|panels\|tabs` |
| UB3 | Isolation. Hover over chrome, menus, toolbar state changes, status updates, toasts, tab-strip hover and instrument-frame moves leave `SheetView`'s paint count at 0 (INV11, UINV2), apart from GPUI's input-modality refresh (UG17, UQ15): at most one sheet paint per switch between mouse and keyboard input, counted separately as `modality_paints`, and 0 for scripts with no switch. A panel or splitter resize paints the sheet at most once per frame. | `bench ui --script chrome-hover\|instrument-drag\|resize`: `sheet_paints` |
| UB4 | Idle. 0 frames drawn and 0 view renders over 10 s with the shell, two open documents (one modified), the simulation-time readout showing a fixed value, and no toast. | `bench idle --shell --docs 2 --modified --seconds 10` |
| UB5 | Allocations. No heap allocation from our code in any frame once warm, shell included: `allocs_per_frame.ours == 0` in pan, zoom and hover runs with the full shell, while the cursor, zoom and grid readouts change every frame (Q5 scope: our code only). | `bench run --shell --sheet 1k --script pan\|zoom\|hover` |
| UB6 | Tab switching between two open `10k` sheets: input to the switched sheet presented < 50 ms (p99). After any number of switches each document's camera, selection, undo and redo depth and history cursor are unchanged (UINV8). | `bench ui --sheet 10k --docs 2 --script tabs` |
| UB7 | Theme switching costs under one frame of jank: no present interval longer than 2 refresh intervals in the 10 frames around a switch with `1k` open; with `10k` open, B4's limit (2.5) holds. No colour literal anywhere in the shell (UINV1). | `bench ui --sheet 1k\|10k --script theme` |
| UB8 | Scale factors. The shell is laid out and drawn correctly at 100%, 125% and 150% and after a live change between them (T7.4 for the sheet). | Goldens at 1.0, 1.25, 1.5 (Windows); scale-change test; reference runs at 100% and 125% (section 2.1 has no 150% on Orion) |
| UB9 | Memory. B9 (< 300 MB) holds with the shell and one `10k` document; two `10k` documents open stay < 450 MB (chosen). | `memory_mb` in the UB6 run |
| UB10 | File work never stalls the UI. Opening a `10k` file: no UI-thread frame over 50 ms (B5) while it loads. Saving or autosaving a `10k` document: the UI-thread part (serialising) < 33.3 ms p99. Autosave never runs during a gesture. | `bench ui --sheet 10k --script open\|save\|autosave`: `max_frame_ms`, `ui_stall_ms` |

UB2 "drawn in the next frame" uses GPUI's own dirty-to-present histogram (G13): the frame that
handles the input presents within one refresh. UB6 is an end-to-end input-to-present time
because the incoming sheet has no cached frame and must paint once (D7).

## 3. Constants

All from `design/build-omnia.mjs` unless marked "chosen". Logical pixels.

| ID | Constant | Value |
| --- | --- | --- |
| UK1 | Window | Mockup frame 1440x900. Default size 1440x900 clamped to 90% of the display (chosen). Minimum 960x600 (chosen). Backdrop `bg/backdrop`. |
| UK2 | Title and menu bar | One row, 36 high, `bg/backdrop`. Logo slot 22x22 at (12, 7) on Windows/Linux (and macOS full screen), or (78, 7) on windowed macOS to clear the native traffic lights at (12, 11) (`UD1`, `title_bar.rs`); the slot holds the bare Omnia globe mark (`brand/omnia-mark.svg`, 20x19.4, `text/primary`, no background tile; locked 2026-12-07 on `Screens · 0.1`, applied in the 0.1 visual pass) and acts as a Home button in the editor (dispatches `ShowHome` on click without taking GPUI focus, `bg/raised` on hover, radius `LOGO_RADIUS`, tooltip "Home"). The SVG is served unmodified, so its stroke is the asset's own (about 1.1 px at 20 px) rather than the mockup's 1.35. On Home the row is drawn bare (`TitleBar::bare`, `UK8`): no logo slot, no centred title text and no traffic-light inset, on `bg/panel` above the main sheet, the first menu label 16 px into the column (`BARE_MENU_INSET = 6`), showing only `File` and `Help` (`HOME_MENUS`). Menu labels Inter 13 starting 4 px after the logo slot (`x = 48` on Windows/Linux; `MENU_BAR_X = 38`, `MENU_LABEL_PADDING = 10`), each label's width plus 20 apart: File, Edit, View, Place, Simulate, Tools, Reports, Window, Help in the workspace, and File, Help on Home. Title Inter 12.5 `text/secondary`, centred on the full row when it fits and otherwise clamped and ellipsised inside the free band beside the menus with a 12 px gap on each side. Right-hand window controls minus, square, x at 16 px, 30 apart from the right edge on Windows and client-decorated Linux; omitted on macOS where native left-side traffic lights are shown. |
| UK3 | Toolbar | Two rows; their heights, buttons, fills and hairlines are UK16 (U8.1). Icons 18 px, stroke 1.35 (Tabler icons; U6.1, #331 concept B: the twelve placement icons alone render at 22 px with a 1.45 px stroke from a 20 × 20 viewBox, see the Assets note on the Study A toolbar glyphs). Row 1, left to right: file (new, open, save, print), edit (undo, redo, cut, copy, paste), zoom (in, out, area, fit, full screen), panel toggles (Design Toolbox, Spreadsheet, Results; Agent in U8.5), then right-aligned: analysis picker (118 wide), run controls (Run 60x28 `button/primary`, 4 px, then pause and stop: 124 wide), simulation-time pill (74x24, radius 12, `rule` stroke). Row 2: place strip (12 category buttons), "In use · N" picker (116 wide, `rule` stroke), Browse Components (PR #426, 4 px after the picker), Create component (U6.4), then Select, Wire, Ground and Probe, then Rotate and Mirror. Part dropdowns (U6.3, concept E of `docs/omnia-5-review.md` item 7, `design/omnia-5-sources.figcraft`): the category and "In use" popovers are 266 wide, radius 11, with a 39 px header (title Inter SemiBold 13 `text/primary`, "N parts" Inter 11 `text/secondary`, `rule` divider) over a list that scrolls past 480 px or the window's height less 160. Parts follow `SYMBOL_CATALOG` order: ungrouped parts first, then each group under a quiet heading (Inter 11 `text/secondary`) after a `rule` divider (Sources: Ground; Independent: DC voltage, AC voltage, Pulse voltage, DC current; Dependent: VCCS, VCVS). A row is 45 high with the part's own 18 px library symbol, its name (Inter Medium 13 `text/primary`) and a description (Inter 11.5 `text/secondary`), or 32 high on one line with descriptions off; "In use" rows add "× N". Only the hovered or keyboard-highlighted row is filled (`bg/raised`, the keyboard row also ringed in `focus/ring`). Inset 10 from both window edges (`TOOLBAR_PADDING_X`). Nothing folds or gives way (UINV17). |
| UK4 | Sheet area and strip | Sheet at x = 8, y = 115 (6 below the toolbar), radius 10, 6 from the strip. Instruments strip 52 wide, 8 from the right edge, `bg/panel`, radius 10; items 36x36, radius 8, every 44; icons 20; a "placed" dot 6 px `text/primary`; only the three sheet instruments, in order Multimeter, Oscilloscope, Bode Plotter (owner correction, 2026-12-11). Probe is in toolbar row 2 (UD23). Window > Instruments retains the full registry. |
| UK5 | Tab row | 32 high at 8 below the sheet. Tab width = label width + 32, + 12 with the modified dot; 6 apart; radius 8. Active: `bg/panel`, Inter SemiBold 12.5 `text/primary`. Inactive: `rule` stroke, Inter 12.5 `text/secondary`. Modified dot 6 px `text/secondary`. "+" 32x32. The panel toggles are in toolbar row 1 (UD23). Overflowing tabs scroll between two chevrons 24 wide (`TAB_CHEVRON_WIDTH`, chosen). |
| UK6 | Status bar | 40 high (T1.5's `STATUS_BAR_HEIGHT`), `bg/panel`, 1 px `rule` on top. Left: message Inter 12 `text/secondary` at x = 14; context hint Inter 12 at x = 220. ERC indicator right-aligned, ending at the readouts (x = 840 at the 1440 mockup width; its text began at x = 760 before U6.2): a pill 28 high, radius 7, `bg/raised` while hovered or open, with a 6 px severity dot (`mark/conflict` errors, `status/warning` warnings, else `text/secondary`), the label and a 14 px `chevron-up`; it opens the ERC issues popover (U6.2, `docs/omnia-5-review.md` item 3). Right-aligned readouts Source Code Pro 11.5 `text/secondary`, 5 spaces apart. Giving way (UD12, chosen): the narrowest hint slot is 160 (`HINT_MIN_WIDTH`) and 166 is kept for the ERC pill (`ERC_RESERVE`, the width of "ERC 2 err · 1 warn" with its dot and chevron in `design/omnia-5-erc.figcraft`; 96 before U6.2), so the hint is drawn in a status bar at least 546 wide (`HINT_MIN_BAR_WIDTH`: 14 + 192 message + 14 + 160 + 166). |
| UK7 | Type | Four SIL OFL 1.1 faces (locked 2026-12-07, all loaded by `load_fonts`; family names in `omnia_app::fonts`): **Asimovian** for brand moments (Setup tagline, first-run `Welcome to`; the `omnia` wordmark itself is the official `brand/omnia-wordmark.svg`); **Chakra Petch** (500 Medium / 600 SemiBold) for utilitarian view, panel and drawer headers (`Projects`, `Preferences`, `Plugins`, `Place part`, `Toolbox`, `Spreadsheet`, `Transient`); **Inter** 400/500/600 at 11 to 14.5 px for UI chrome; **Source Code Pro** 400/500/600 at 9.5 to 11.5 px for values, shortcuts, paths, readouts and counts. |
| UK8 | Home & Projects | Option B unified sidebar (owner decision 2026-12-09, `home-ui-direction` notes; supersedes the floating two-piece rail locked 2026-12-07). One full-height sidebar inside the window, 288 wide (`SIDEBAR_WIDTH`) on `bg/panel`: a 36 px top row that clears the native macOS traffic lights at (12, 11) with the collapse toggle (30x30) on its right; the official globe-O `omnia` wordmark (`brand/omnia-wordmark.svg`, 26 high, no version badge); primary nav rows 38 high, radius 10 — Home, Projects (folder count), Omnia basics (built-in symbol count); a hairline, then `Recent` quick-jump rows (at most 8, `SIDEBAR_RECENT_MAX`); a hairline, then the utility dock — Plugins (outline 4-point star) and Settings (`adjustments-horizontal`, shortcut from the live keymap) — above the `v0.1.0 · local library` footer. `New design` and `Open` are not in the sidebar. Collapsed it is a 76 px icon rail (`SIDEBAR_COLLAPSED_WIDTH`, wide enough for the traffic lights) with the expand toggle below the traffic-light row, the bare globe mark and the same rows as icons; the sidebar and the rail are never shown together. The main column holds the bare menu row (`UK2`) above the inset main sheet: `bg/sheet` (`#F4F4F2` Gray / `#161619` Graphite, a `Theme` variable in `design/omnia.figcraft`), 1 px `rule`, radius 14, 8 from the window's right and bottom, padding 32: `+ New design` (primary) and `Open file…` with live shortcuts and the chirp wave (420x64, left out below an 860 wide sheet); `Recent N \| Examples N` segments, `Search…` (240 wide) and `Grid \| List`; a hairline; then 3-column framed cards (`300` high, 20 apart; the preview frame `208` high on `stage/paper` with a `rule` border; title and part count over folder path and time), dropping to 2 and 1 columns at 960 and 680 wide sheets (`UD12`). `Projects` shows one folder card per project folder (132 high). |
| UK9 | First boot (Setup) | Locked 2026-12-03. The only design is the frame `Setup · verified 0.1` in `design/omnia.figcraft`, page `Screens · 0.1` (export: `design/boards/first-boot-setup-verified-0.1.png`); owner, 2026-12-27: no other First boot design may be proposed or used. Frameless except macOS native traffic lights. Hero panel 588 wide at (12, 12), radius 18, no border: the official globe-O `omnia` wordmark (52 high, `HERO_WORDMARK_HEIGHT`) at x = 50, a 308 px rule (`text/muted` at 55%), the Asimovian tagline `Schematic capture and simulation.` (20 px, `text/secondary`), the thin-line globe (`GlobeBackdrop`: the mark's curve 567 px wide, 6 px `rule` with a 1.2 px `highlight` line, running off the right edge), and `v<crate version>` in Source Code Pro 11.5. Setup column at x = 640, 760 wide: `Let’s set up Omnia` (26 px), `You can change any of these later in Preferences.`, then 4 sections (Appearance cards 112 high, Schematic symbols cards 96, Part libraries and Simulator cards with 48 px rows) using strict monochrome cards, radio rings and toggles; primary `Start designing ↵` button, 166x40. Part libraries lists only `Omnia basics`, with a locked switch, until after `0.1.0` (`UQ9`). The `ngspice` mark is mint once its self-test passes; `RIS-C` keeps the hollow preview mark; a failed or unavailable engine says so in its row (`D8`). |
| UK10 | Floating instrument frame | `bg/card`, 1 px `rule`, radius 12, drop shadow offset (0, 14) blur 36 in `shadow`. Header 38 high: designator Source Code Pro 11, title Inter SemiBold 13, close button. Default size per instrument; the oscilloscope is 576x468. |
| UK11 | Docks (chosen) | Toolbox: left of the sheet, default 260 wide, 200 to 480. Bottom dock (Spreadsheet, Results): default 240 high, 120 to 60% of the body. Sheet area never below 320x240: a dock that would push it below collapses. Splitter hit area 6 px, drawn as 1 px `rule`. |
| UK12 | Timing (chosen) | Autosave 60 s after the first unsaved edit, deferred until 2 s without input and never during a gesture (retrying every 500 ms while a pointer-held gesture or save is active). Toast lifetime 8 s. Status message until the next input or 5 s. Tooltip delay 500 ms. Panels, menus and dialogs appear without animation. |
| UK13 | Lists (chosen) | Recent files kept: 20. Home shows 6 cards; the list view shows all 20. Window menu lists every open tab. |
| UK14 | Files | Extension `.omnia`. Untitled documents "Untitled 1", "Untitled 2", … per session. Preference file `prefs.ron`; state files `recent.ron`, `projects.ron` (UD26), `window.ron`; recovery under `recovery/`. Locations in UD10. |
| UK15 | Toolbox panes (UD22) | **UK17 replaces the header, the tab bar, the search field's size and the tree rows (U8.2); what follows about those is history. The Visibility pane, the summary card and the colour substitutions stand, the card without its "Sheet" heading and divider and inset 10.** From `design/build-toolbox-variations.mjs`, direction A, laid out at the 260 default width (UK11); horizontal insets 16 at every width. Header: "Toolbox" Chakra Petch SemiBold 15 `text/primary` at (16, 13); the `view.toolbox` shortcut chip from the live keymap (UQ11), 20 high, radius 5, `bg/inset`, Source Code Pro Medium 11 `text/secondary`, right edge 16 from the panel's; a 1 px `rule` divider at y = 44. Tab bar at y = 56, 28 high, `bg/inset`, radius 8, three equal segments; the active segment is a raised pill inset 3 (22 high, radius 6, `bg/raised`); labels Inter 12, SemiBold `text/primary` when active, Medium `text/secondary` otherwise. Panes start at y = 96. Project: search field 32 high, radius 7, `bg/inset`, 1 px `rule`, 16 px `search` icon; tree rows 30 high, 14 indent per level, the selected row `bg/raised` radius 6; 14 px `chevron-down`/`chevron-right`, 16 px `folder-open`, `file`, `components`, `gauge` icons; names Inter 12.5; counts Source Code Pro 10.5 right-aligned; the active design's 6 px `accent/mint` dot; then a `rule` divider, a "Sheet" heading (Chakra Petch SemiBold 14) and a summary card (`bg/inset`, 1 px `rule`, radius 10) with name, kind, Parts, Nets, Instruments and File. Visibility: "N of M layers visible" Source Code Pro Medium 10.5 at y = 96 with a 14 px `rotate-clockwise` Restore all button at the right; group headings Source Code Pro SemiBold 10, letter-spacing 0.5; rows 28 high, 10 between groups; checkbox 14x14, radius 4 (on: `text/primary` fill with a 10 px `check` in `button/on-primary`, stroke 1.8; off: `bg/inset` with a `rule` stroke); labels Inter Medium 12.5, `text/primary` on, `text/secondary` off. The study's `text/muted` counts, placeholders and headings take UQ1's substitution (`text/secondary`), and its 9 px card labels use UK7's 9.5 px floor. The Sheet card is `bg/inset`, where Gray `text/secondary` is 4.43:1, so its labels and the "schematic" kind take `text/primary` too (U7.3). The study's `text/secondary` on `bg/inset` (the shortcut chip and the unselected tab labels) takes `text/primary` (Gray 4.43:1, UQ1); weight and the raised pill mark the selected tab (U7.1). Panes keep the 16 inset at the bottom as well (chosen, U7.1). All icons are already vendored. |

### Constants for UD23 to UD25 (approved at UH6, 2026-12-26)

For UD23 to UD25, measured from `design/omnia-stacked-bars-agent.html`. They take effect with
the task that builds them, which also edits the constants they replace (roadmap rule 17).

| ID | Constant | Value |
| --- | --- | --- |
| UK16 | Stacked toolbars (UD23) | Built by U8.1. Row 1 is 36 high; row 2 is 37 with its 1 px `rule` on top: 73 in total, on `bg/panel`. The sheet starts at y = 115. Rows inset 10 from both edges. Buttons take clicks over 30x30 (32x30 for the placement icons) with no dead space between them, but their hover and active fill is drawn 26x28 (28x28), so neighbouring fills are 4 apart (UINV20); hover `bg/inset`; active `bg/raised` with a 1 px `rule` border. Icons 18 px at 1.35 px; the twelve placement icons keep 22 px at 1.45 px. No group fills: groups are separated by a 1x20 hairline (`text/muted` at 45% opacity) with 7 on each side. Row 1 is 937 wide with its insets, row 2 is 779. The analysis picker, Run, Pause, Stop, time pill and "In use" picker keep UK3's widths; the pickers are 28 high. |
| UK17 | Design Toolbox stack (UD24) | Built by U8.2. Replaces UK15's header and tab bar. Two `bg/panel` panels, radius 10, 6 apart, in the UK11 Toolbox dock. Headers are 34 high: Chakra Petch SemiBold 14, a 1 px `rule` below, 24x24 icon buttons. Top panel: "Design Toolbox" header with a close button; a search field 28 high, inset 10; tree rows 24 high with a 22 high fill, so a hovered row stays 2 clear of the selected one, 16 indent per level with guide lines, Inter 12.5, counts and values Source Code Pro 10.5; a bottom tab bar 30 high on `bg/inset`, tabs 26 high, 4 apart, with 7 px side padding, Inter 12, SemiBold when active. The active tab is `bg/panel` and joins the panel above; a hovered tab is a separate 20 high `bg/card` pill, never the active tab's shape or colour. Bottom panel: Inspector, 208 high by default with its header, 120 to 60% of the dock (chosen), 34 when collapsed. It starts collapsed when the dock is under 480 high as it opens, until the user expands or collapses it in that window. Chosen in U8.2 from the mockup: header icons 14 in radius 6 buttons, tab and row fills radius 7, rows inset 6, chevrons 12, row icons 14, guide lines 1 px `text/muted` at 40%. `text/secondary` on `bg/inset` is 4.43:1 in Gray, so every tab label takes `text/primary` (UQ1). |
| UK18 | Agent dock (UD25) | Built by U8.5, except the request card (A6.3). Right of the sheet and left of the instruments strip, 300 wide, not resizable, 6 from both. The sheet keeps at least 480 beside it (chosen; UK11's 320 still holds without it). Header 34 high, as UK17. Text buttons 28 high, or 22 for Disconnect and Undo; radius 7. Request card inset 10, `bg/card`, 1 px `rule`, radius 9. Activity rows: time in Source Code Pro 11 in a 36 px column, text Inter 12.5, detail Inter 11.5. Toolbar badge 14 high, `button/primary` fill, Inter SemiBold 9.5. Chosen in U8.5: the badge reads "9+" above nine; an Activity row is 45 high; the setup command's box grows to show the whole path. |

### Constants for UD26 (approved by the owner, 2026-12-27)

| ID | Constant | Value |
| --- | --- | --- |
| UK19 | Project scan (UD26) | Per project: 8 folder levels below it, 2,000 designs, 20,000 directory entries examined. |
| UK20 | Project view (UD26, chosen in U9.2, approved by the owner 2026-12-31) | At most 2 projects are scanned at a time. An opened project draws 60 designs, and `Show more` adds 60. |

## 4. GPUI facts

Read from source at the pinned revision, paths relative to the GPUI checkout's `crates/`
directory (canvas plan section 4 says where it is). Before relying on an API, open it again; if a
fact no longer matches, stop and log it.

| ID | Fact | Where | Consequence |
| --- | --- | --- | --- |
| UG1 | `set_menus` on Windows and Linux stores the menu list and draws nothing; `get_menus` returns it. There is no native menu bar on either platform at this revision. | `gpui_windows/src/platform.rs` `set_menus`; `gpui_linux/src/linux/platform.rs` `set_menus` | Menus are drawn by us (UD2). |
| UG2 | `WindowKind::AnchoredPopup` is rejected with `PopupNotSupportedError` on Windows and X11; only Wayland implements it. The comment says callers fall back to in-window popovers. | `gpui_windows/src/window.rs` `new`; `gpui_linux/src/linux/x11/window.rs` | Menus, popovers and tooltips are in-window layers (UD2, UD5). |
| UG3 | `Window::prompt` uses a native dialog on Windows; Wayland and X11 return `None`, so GPUI renders its fallback in-window prompt. `on_window_should_close` takes a synchronous `bool`. `on_app_quit` "cannot cancel the quit". | `window.rs` `prompt`, `on_window_should_close`; `app.rs` `on_app_quit`; `gpui_linux/.../wayland/window.rs` `prompt` | Our own modal dialogs on every platform; close is refused and re-issued after the dialog; quit is our action (UD7). |
| UG4 | `prompt_for_paths(PathPromptOptions { files, directories, multiple, prompt })` and `prompt_for_new_path(dir, suggested_name)` use the native picker on Windows and the desktop file-chooser portal on Linux, which errors when no portal is installed. There is no file-type filter. | `gpui/src/platform.rs` `PathPromptOptions`; `gpui_windows/src/platform.rs`; `gpui_linux/src/linux/platform.rs` | Native pickers; we check the extension ourselves; a missing portal is a file error dialog (UD11). |
| UG5 | Custom title bars: `TitlebarOptions { appears_transparent }` (Windows), `WindowOptions::window_decorations` (`Client` or `Server`, Linux; "the platform may ignore requests"), `window_min_size`. `Div::window_control_area(Drag \| Close \| Max \| Min)` becomes native hit-test codes on Windows. On Wayland the hit-test callback is a no-op, so dragging and buttons use `start_window_move`, `start_window_resize(ResizeEdge)`, `set_client_inset`, `minimize_window`, `zoom_window`, `remove_window`; `window_decorations()` reports what was granted. | `gpui/src/platform.rs`; `gpui/src/elements/div.rs` `window_control_area`; `gpui_windows/src/events.rs`; `gpui_linux/.../wayland/window.rs` | UD1. KDE on Wayland behaviour is spike US1. |
| UG6 | Actions and keys: `actions!`, `KeyBinding::new(keys, action, Some(context))`, `App::bind_keys`, `.key_context(..)`, `.on_action(..)`, `Window::bindings_for_action`, `Keystroke::unparse(os)`, `App::is_action_available`, `Window::dispatch_action`, `Window::context_stack`. Deeper key contexts win. | `gpui/docs/key_dispatch.md`; `keymap/binding.rs`; `window.rs`; `app.rs`; `platform/keystroke.rs` | UD3. |
| UG7 | Overlays: `deferred(child).priority(n)` paints after its siblings; `anchored()` with `attach`, `position`, `snap_to_window`. `occlude_mouse` and `block_mouse_except_scroll` stop events reaching what is below. | `elements/deferred.rs`, `elements/anchored.rs`, `elements/div.rs` | Menus, popovers, dialogs, toasts. |
| UG8 | Focus: `FocusHandle::tab_index`, `tab_stop`, `Window::focus_next` and `focus_prev`. | `window.rs`; `examples/tab_stop.rs` | UINV12. |
| UG9 | Accessibility: GPUI exposes elements that have an `id` and a `role(Role::..)` to assistive technology through AccessKit; the Windows and Unix adapters are in `Cargo.lock`. | `gpui/src/_accessibility.rs`; `examples/a11y.rs` | Roles on chrome controls (UD20). |
| UG10 | File drops arrive as `PlatformInput::FileDrop` on Windows, Wayland and X11 and reach `.on_drop::<ExternalPaths>()`. | `gpui_windows/src/window.rs`; `gpui_linux/.../wayland/client.rs` | Drop to open (UD7). |
| UG11 | Test contexts: `simulate_keystrokes`, `simulate_input`, `simulate_click`, `simulate_mouse_move`, `simulate_resize`, `dispatch_action`, `debug_bounds(selector)`, `simulate_new_path_selection`, `did_prompt_for_new_path`, `simulate_prompt_answer`, `has_pending_prompt`. They run on GPUI's test platform with no OS window. | `gpui/src/app/test_context.rs` | Headless shell tests in CI (UD21). |
| UG12 | `set_window_title`, `toggle_fullscreen`, `is_fullscreen`, `window_bounds`, `appearance()`, `observe_window_appearance`, `scale_factor()`. | `window.rs` | Title, Full screen, Match system, window restore. |
| UG13 | GPUI has no text-field element. `examples/input.rs` builds one from `EntityInputHandler` and `ElementInputHandler`. | `gpui/examples/input.rs` | UD16. |
| UG14 | `Application::with_assets(impl AssetSource)` serves bytes to `svg()`; SVGs rasterise once per size into the atlas (G4). | `app.rs` `with_assets`; `assets.rs` | Icons (UD17). |
| UG15 | `Window::focus` calls `refresh()`, and a refreshing window re-renders every cached view (`!window.refreshing` in the cache check). A mouse-down on a focusable element focuses it. | `window.rs` `focus`; `view.rs`; `elements/div.rs` (mouse-down focus, which a handler can suppress) | Pointer input in the chrome must not move focus (UQ14). Found by U4.2. |
| UG16 | `Div::on_click` records the press with `window.refresh()` on mouse-down and refreshes again when the release over the hitbox completes the click. | `elements/div.rs` (click listeners, mouse-down and mouse-up handlers) | Chrome controls activate from their own `on_mouse_down`/`on_mouse_up` handlers with pressed state that notifies no view (U1.5 keeps it in element state, `Window::use_keyed_state`), never `on_click` (UQ14). Found by the UH0 review. |
| UG17 | The original `15d136b` pin refreshed every cached view on input-modality changes. The U6.5 candidate tracks drawing-time reads of keyboard/touch modality and invalidates those views and ancestors, preserving reads across cached/deferred replay and rolling back discarded prepaint reads. Explicit refresh behavior is unchanged. Headless native input uses the same dispatcher. | `window.rs` `dispatch_event`, `observe_input_modality`, cache replay and `transact`; canvas §4 current candidate pin | Independent static sheets replay on native chrome input in local tests. Modality-dependent hover/focus views still redraw. UQ15 remains the accepted upper bound pending reference acceptance. |
| UG18 | `Window::dispatch_action` dispatches from the focused element; with nothing focused it dispatches on the dispatch tree's root node only, which is above the root view's own element, so that element's `on_action` handlers never see it. `capture_action` runs root first and stops at `stop_propagation`; a bubble `on_action` stops propagation unless it calls `cx.propagate()`, and a propagating key action then reaches the focused element's key-down listeners. | `window.rs` `dispatch_action`, `focus_node_id_in_rendered_frame`, `dispatch_action_on_node`, `dispatch_key_event` | A toolbar or menu command needs GPUI focus inside the window root (the sheet, U1.7); the `KeyTarget` router captures `Nav*` and propagates the keys it leaves to a focused control (UD3). Found by U1.5. |
| UG19 | A cached view that misses its cache (dirty, or new bounds) renders with `window.refreshing` set, so every cached view inside it renders again too; and `notify` marks the view and every ancestor view dirty. The root view and any uncached view render on every drawn frame, and their cached children replay unless they changed themselves. | `view.rs` `prepaint_view` (`mem::replace(&mut window.refreshing, true)` around the render); `window.rs` `mark_view_dirty` (`view_path_reversed`) | The sheet's cached view must have no cached ancestor: `Shell` embeds the screen (`Workspace`) uncached, and `Workspace` embeds the sheet and every chrome region as direct cached children. A cached `Workspace` would repaint the sheet on every hover, menu or status change inside it. Found by U1.7. |

Not settled by reading, so measured in section 9: whether a `deferred` child of a `.cached()` view
replays and occludes correctly (US2); what our render code allocates for a view whose only child
is a custom element (US3); whether KDE on Wayland grants client decorations and how resize edges
behave (US1); `Doc::save` and `Doc::load` time at `10k` on Orion (US4); whether `render_to_image`
captures deferred layers and the title bar (US5). All five spikes are complete; see section 9 and
[docs/measurements/U0-results.md](../measurements/U0-results.md).

## 5. Architecture

```
 OS window (one per app) ── client-drawn chrome (UD1)
 │
 Shell (window root entity) ── screen: FirstBoot | Home | Workspace          app globals:
 │   notified only by: screen switch, modal open/close, theme              Prefs, ActiveTheme,
 │                                                                          RecentFiles
 ├── TitleBar ·cached·        title, window controls        ← Workspace (title/dirty change)
 │    └── MenuBar ·cached·    drawn menus (UD2)             ← its own open/hover state
 ├── Toolbar ·cached·         icon groups, pickers, sim     ← CommandState flips only
 ├── body row
 │   ├── Dock(Toolbox) ·cached·, optional
 │   │    └── ToolboxPanel: header, one pane, bottom tabs; Inspector panel (UD24)
 │   ├── SheetArea
 │   │    ├── SheetCanvas (active tab) ·cached·  ── OverlayView ── SheetView ·cached·  (canvas plan D7)
 │   │    ├── InstrumentLayer ·cached·  floating frames, z-order (UD5)
 │   │    └── ToastLayer ·cached·
 │   └── InstrumentsStrip ·cached·
 ├── Dock(Spreadsheet | Results) ·cached·, optional
 ├── TabStrip ·cached·        tabs, modified dots
 ├── StatusBar ·cached· + Readouts ·cached·   message, hint, ERC | Readout elements (UD18, US3)
 └── ModalLayer (deferred)    dialogs; blocks input beneath (UINV13)

 Workspace ── Vec<Entity<Document>> ── Document { Entity<Doc>, Entity<SheetCanvas>, path,
                                                  saved cursor, autosave state }
 CommandState (per window) ◄── CanvasHistory (undo, redo, cursor)  ◄── SheetCanvas
        │                  ◄── Document events (selection, save point, path)
        └──► MenuBar (read at open), Toolbar (observes, notified on flips), StatusBar

 Actions: keystroke / menu item / toolbar click ──► GPUI action ──► handler on Workspace
          ──► Document / SheetCanvas public method ──► Doc::apply|undo|redo (canvas) ──► Change

 Files:   UI thread: Doc::save → bytes ─► background: write temp, rename (UD7)
          background: read, Doc::load ─► UI thread: Entity<Doc> + SheetCanvas (D8)
```

Data flows one way, as in the canvas plan. Input reaches a GPUI action; the action's handler on
`Workspace` calls a public method of the active `Document` or `SheetCanvas`; the canvas applies
the command and emits events; `CommandState` folds those events into booleans; the chrome views
that show those booleans are notified only when a boolean flips.

Invalidation is D7 extended to the shell. Every chrome view is its own entity embedded with
`.cached(..)`. A view is notified only by the state it shows. The window root (`Shell`, and
`Workspace` inside it) is notified only for a layout change: switching screen or tab, toggling or
resizing a dock, opening or closing a modal, switching theme. Because every child is cached, a
root re-render replays the sheet's previous primitives (G6) and does not run `SheetView`'s paint
code. `Workspace` is embedded in `Shell` uncached, because a cached view that re-renders also
re-renders every cached view inside it (UG19). The root and `Workspace` therefore render on
every drawn frame, which costs only their own small trees, while the sheet and every chrome view
are direct cached children of `Workspace` and replay unless they changed themselves. Hover, menu,
toolbar, status, toast and instrument-frame changes notify only their own view (UINV2). The only shell actions that repaint the sheet are the ones D7 already allows: a theme
change, a scale-factor change, and a viewport change from a dock resize, at most once per frame.
At the original pin, GPUI independently refreshed the window on mouse/keyboard switches.
The owner accepted at most one separately counted modality paint per switch on 2026-11-23
(UQ15), while shell-caused paints stay 0. U6.5 implements selective drawing-read invalidation
(UG17) in response to the owner's follow-up request (recorded 2026-12-17); the accepted budget remains unchanged
while the canvas §10 reference/golden upgrade gate is pending.

## 6. Decisions

### UD1 Window chrome: one client-drawn bar with title, menus and controls. DECIDED

- The mockup draws the title, the menu bar and the window controls in one 36 px row (UK2). The
  shell draws it on both platforms; there is no system title bar above it.
- Windows: `TitlebarOptions { appears_transparent: true }`. The bar's empty area is
  `window_control_area(Drag)` and the three buttons are `Min`, `Max`, `Close`, so the system
  handles dragging, double-click maximise and snap layouts (UG5).
- Linux: request `WindowDecorations::Client`. Fullscreen benchmark windows leave the
  decoration preference unset, matching the bare harness and avoiding redundant Wayland
  decoration negotiation (`U1.10`, 2026-12-12); windowed application behavior stays Client.
  Drag with `start_window_move`, buttons call
  `minimize_window`, `zoom_window` and the close path in UD7, and the window edge gets a 6 px
  resize border through `set_client_inset` and `start_window_resize` with no added shadow.
  US1 (UH1, 2026-11-29) confirmed `Client` decorations with live `Tiling` flags and every gesture
  on Orion KDE Plasma Wayland; the owner kept the client-drawn 36 px bar. If another compositor
  answers `Decorations::Server`, the shell hides its three buttons and keeps the row as a menu bar
  under the system title bar.
- macOS: `TitlebarOptions { appears_transparent: true, traffic_light_position: Some((12, 11)) }`.
  The system draws the native left-side traffic lights inside the 36 px row and handles dragging
  and double-click title-bar actions, so the shell omits its right-hand `Min`/`Max`/`Close`
  buttons and reserves a 78 px left inset before the globe mark while windowed, collapsing back to
  12 px in full screen when the traffic lights hide (UK2).
- Narrow widths: the title stays centred on the whole row whenever it fits without overlapping the
  menu labels or right-hand controls; when the available band is narrower (for example at 960x600),
  it clamps to the space beside the menus with a 12 px gap on each side and truncates with an
  ellipsis rather than painting over the menus.
- The window title (`set_window_title`) mirrors the drawn title so the task switcher shows it:
  `<file name> — Omnia`, with the modified dot after the file name when modified, `Omnia` on Home
  (where the bare title bar omits the drawn centred text because the sidebar shows the wordmark).
- First boot uses the same window with only the controls drawn (UK9).

### UD2 Menus: drawn in the window, shortcuts from the live keymap. DECIDED

- There is no native menu bar to use (UG1), and native popups are unavailable on Windows (UG2).
  `MenuBar` draws the nine top-level menus in the workspace (and only `File` and `Help` on Home via
  `HOME_MENUS`, ignoring access keys for omitted menus) and opens each as an `anchored` popover
  inside a `deferred` layer, positioned under its label and kept inside the window.
- Menu contents come from the action registry (UD3): each item is an action, a separator, or a
  submenu. Enabled and checked states are read from `CommandState` when the menu opens and while
  it is open; a disabled item is drawn in the disabled colour (`text/muted`, or its UQ1
  substitute), is skipped by arrow keys, and does nothing.
- Shortcut text is the action's last binding in the current context
  (`Window::bindings_for_action`), formatted with `Keystroke::unparse` for the running OS:
  `Ctrl+S`, `Ctrl+Shift+S`, `F11`. The mockup's command-key glyphs are not used on Windows or
  Linux (UQ11).
- Keyboard: F10 makes the menu bar the key target (UQ14) and highlights the first menu without
  moving GPUI focus; Alt+underlined letter opens a menu the same way; arrows move, Enter
  activates, Esc closes one level and returns the key target to where it was. There is no bare-Alt
  activation: Alt held at commit is the wiring follow modifier (WK3), and releasing it after a
  drag must not open a menu. The access letter is each label's first letter (F, E, V, P, S, T,
  R, W, H, all distinct), underlined while the bar is driven by keyboard. Esc closes an open
  submenu; from the top level it closes the menu and returns the key target (U1.5).
- Pointer: a press on a label opens its menu, a second press closes it, and hovering another
  label with a menu open switches to it; an item runs on release over it. A press outside the
  labels and the open panels closes the menu; one that lands below the bar is consumed, so the
  sheet (or any control) under it neither acts nor takes focus from it (UQ14, U1.5).
- A list of parts taller than the window (Place > Part > In use grows with the document) scrolls
  inside its panel. The row the keyboard chose stays in view as the window changes size,
  until the wheel or the pointer takes over. A change to the document's parts clears the choice. Enter acts only on a row that was in view when
  last drawn; on any other it shows the row instead of placing it. The toolbar's part popovers do the same (PR #426).
- Opening a menu, moving between items and hovering notify `MenuBar` only. US2 (2026-11-17,
  Windows) confirmed that a `deferred` popover with `.occlude()` inside a `.cached()` `MenuBar`
  replays on ancestor redraws without re-rendering or re-prepainting, occludes sheet input in
  fresh and replayed frames, and leaves `SheetView` paints at 0; popovers stay inside `MenuBar`
  rather than moving to `ModalLayer`.
- Menu contents for stage 2, by menu: File (New, Open, Open Recent ▸, Save, Save As, Close
  Tab, Home, Preferences, Quit); Edit (Undo, Redo, Cut, Copy, Paste, Delete, Select All, Rotate,
  Mirror Horizontal, Mirror Vertical); View (Zoom In, Zoom Out, Zoom Area, Fit, Full Screen,
  Toolbox, Spreadsheet, Results, Theme ▸); Place (Part ▸ by category, Wire, Net Label, Global
  Label, Ground); Simulate
  (analysis items, Run, Pause, Stop: all disabled, UD19); Tools (Create component…, U6.4;
  Ask Before Agent Edits, mcp-plan.md 11.6.4), Reports (empty except a disabled
  "Not available yet" item); Window (Next Tab, Previous Tab, open tabs, open instruments); Help
  (Keyboard Shortcuts, About Omnia).

### UD3 One action registry; contexts keep canvas keys and shell keys apart. DECIDED

- Every user command is a GPUI action. Shell actions are declared in `omnia-app`
  (`actions.rs`); canvas tool actions are declared by T5.2 in `omnia-canvas` (`keymap.rs`) and
  re-used, never redeclared: `ACTIONS` names `omnia_canvas::keymap::{Rotate, MirrorHorizontal,
  MirrorVertical, PlaceWire}` as its action types, and `default_bindings()` generates their R,
  X, Y and W bindings once from `ACTIONS`. The shell registers nothing from `keymap.rs`;
  `standalone_bindings()` there is for a canvas without the shell only.
- One static table, `ACTIONS: &[ActionSpec]`, describes every action once: id, label, icon,
  menu placement, default bindings with their key context, and two functions of `CommandState`,
  `enabled` and `checked`. Menus, toolbar buttons, tooltips ("Save (Ctrl+S)") and the Help >
  Keyboard Shortcuts list are all generated from it. No other code builds a menu item or a
  binding.
- Key contexts, outermost first: `Shell` (window root), `Workspace`, then exactly one focused
  context of `Sheet` (the canvas has focus), `Panel`, `Dialog`, `Home`, `FirstBoot`, or a chrome
  control reached by Tab (UINV12); `TextField` nests inside `Dialog`, `Home` or `Panel`. Menus,
  popovers and instrument frames are not focused contexts: they are key targets held by the
  Shell root (UQ14). `KeyContext::Menu` and `KeyContext::Instrument` are therefore not focused
  contexts: U1.5 removes those variants from `KeyContext` in `actions.rs` and from
  `VALID_CONTEXT_STACKS` and `UNMODIFIED_ALLOWED_CONTEXTS` in `keymap.rs`, so UINV4 allows
  unmodified keys only in `Sheet`, `Dialog` and `TextField`.
- Who binds what:
  - `Shell` and `Workspace` bind every modifier shortcut: Ctrl+N, Shift+N, O, S, Shift+S, W, Q, Z,
    Y, Shift+Z, X, C, V, A, comma, =, -, 0, 1, 2, 3, Tab, Shift+Tab, F1, F10, F11, and Delete.
  - `Sheet` binds the single-key canvas tools from T5.2 (R, X, Y, W, and Space as T1.5 and
    T6.2 use it), each once, from `ACTIONS`, so typing in a text field can never rotate a
    part. Esc is not bound in `Sheet` (UQ14): the shell's `NavCancel` handler calls `SheetCanvas::cancel` (T5.2) when the sheet is
    the key target.
  - The focused `TextField` handles its editing keystrokes before keymap dispatch (Ctrl+A,
    Ctrl+C, Ctrl+V, Ctrl+X, arrows, Backspace, Delete). It consumes document undo and redo
    keystrokes while focused. Text insertion goes through GPUI's input handler.
  - Navigation keys are bound once, in `Shell`, so no two active contexts share one (UINV4)
    and they resolve on every context stack, with or without `Workspace`: Up, Down, Left, Right,
    Enter, Esc, Tab and Shift+Tab map to `NavUp`, `NavDown`, `NavLeft`, `NavRight`,
    `NavConfirm`, `NavCancel`, `NavNext` and `NavPrev`. These are internal actions, not user
    commands: they are not in `ACTIONS` (so UINV3's menu-entry rule does not apply) and
    `default_bindings()` adds them beside `FocusMenuBar`, where the UINV4 validator covers them.
    No other context binds these keys;
    `Dialog`, a Tab-focused chrome control and the `Home` menu handle the `Nav*` actions with
    `on_action`, which runs before `Shell`'s handler because they are deeper on the dispatch path.
    The `KeyTarget` router below is hosted by `Shell` (the window root), not by `Workspace`, so
    the same router serves `Workspace`, `Home` and `FirstBoot` stacks: U1.5 builds it at the
    `Shell` root, U1.7 runs the workspace under it, and U3.4 and U3.5 reuse the `Shell`-hosted
    router on the `Home` and `FirstBoot` stacks outside any `Workspace`.
    Space on a Tab-focused chrome control is handled by that control's own key-down listener, not
    by a binding.
  - Key target routing (UQ14). Chrome buttons and popover rows suppress GPUI's automatic
    mouse-down focus and activate from their own mouse-down and mouse-up handlers, not
    `on_click`, which refreshes the window on press and release (UG16); the shared `widgets/`
    button does both once for all of them. Menus, popovers
    and instrument frames never take GPUI focus from a pointer, from F10 or Alt+letter, or when they close; the `KeyTarget` router (`Sheet`, `Menu`,
    `Popover(id)`, `Instrument(id)`) records which one receives keys. The router registers
    `capture_action` for every `Nav*` action on the root element; the capture phase runs root
    first, before any focused control's `on_action`. While a menu or popover is the key target,
    the router hands every `Nav*` action to it and stops propagation, so a Tab-focused toolbar
    button cannot swallow Enter meant for an open menu; while a floating instrument frame is the
    key target (`Instrument(id)`), the router intercepts only `NavCancel` (`Esc`) and lets
    `NavNext`/`NavPrev`, `NavConfirm` and arrows pass through so `Tab`/`Shift+Tab` (`UINV12`),
    `Enter` and arrows keep reaching focused chrome controls. Opening a dialog or switching to Home
    closes open menus and popovers, cancels any instrument drag, and releases floating instrument
    key targets (keeping the frames open on the workspace), so a focused dialog or Home screen
    always receives `Esc` and navigation keys on the first keypress. A focused `TextField`
    intercepts its editing keys before bindings resolve; while a menu or popover is the key target
    (`KeyTarget::Menu` or `KeyTarget::Popover(_)`), it yields Enter, Esc, Up, Down, Left, Right
    and Tab so they resolve to `Nav*` and reach the open menu or popover; with `Sheet` or
    `Instrument(id)` as the key target, it keeps its editing keys. With the target `Sheet`, the
    capture
    handler lets the action propagate; if nothing deeper handles it, the root's bubble handler
    acts: `NavCancel` calls
    `SheetCanvas::cancel` (a no-op until T5.2 provides it), `NavNext` and `NavPrev` move focus per
    UINV12, and the rest do nothing. Esc therefore closes an overlay whether the sheet or a
    Tab-focused toolbar control has focus, and needs no canvas binding.
- Undo, Redo, Cut, Copy, Paste, Delete and Select All are shell actions. Their handlers call the
  active canvas's public methods (`undo`, `redo`, `cut`, `copy`, `paste`, `delete_selection`,
  `select_all`; section 14 adds these to T5.2, T5.3 and T7.1). So the shortcut works wherever
  focus is in the workspace, and there is one handler per keystroke. T5.2 no longer binds
  Ctrl+Z, Ctrl+Y or Del itself (section 14).
- Enabled state: `CommandState` is a per-window entity holding plain booleans and enums (has a
  document, can undo, can redo, has selection, clipboard has a clip, document modified,
  untitled, simulation state, which docks are open). It is updated from `CanvasEvent`s and
  `Document` events. A handler re-checks `enabled` first and returns without effect when false
  (UINV5). The toolbar observes `CommandState` and is notified only when a value it shows
  changes.
- A keymap test builds every binding and fails if two bindings share a keystroke in contexts that
  can be active together (UINV4). Stage 3 bindings (for example the mockup's "A adjusts R3" and
  "Space pauses" hints) must pass the same test.
- No command palette in this plan (UQ2). The registry makes one cheap to add later.

### UD4 Ownership: entities per screen, per document and per chrome region. DECIDED

| Entity | Owns | Notified by |
| --- | --- | --- |
| `Shell` | current screen, `ModalLayer` | screen switch, modal open/close, theme |
| `Workspace` | documents, active index, chrome entities, dock layout | tab switch, dock toggle or resize |
| `Document` | `Entity<Doc>`, `Entity<SheetCanvas>`, path, saved cursor, load/save/autosave state | its own lifecycle; emits `DocumentEvent` |
| `TitleBar`, `MenuBar` | title text; open menu, highlighted item | title or modified change; its own input |
| `Toolbar` | picker open state and highlight, active tool | `CommandState` flips it shows; the active canvas's tool changing; its own input |
| `TabStrip` | scroll offset, hover | document list, modified flags, active index |
| `StatusBar`, `Readouts` | message, hint, ERC state; `Readout` state cells (sibling cached views, US3/UD18) | message/hint/ERC or active tab change; `CanvasEvent::Status` |
| `InstrumentLayer` | frames: id, rect, z-order, focus | open, close, drag, raise |
| `ToastLayer` | queue of at most 3 toasts | push, dismiss, expiry |
| `ToolboxPanel` (UD24) | active `ToolboxTab`, the Inspector's height and whether it is expanded; in each tree its cached view, search text, expanded rows and cursor, and in Hierarchy the sorted part list; `PartInspector` as the lower panel | its own input; the project view on tab-list and `DocumentEvent` changes; the Inspector feed while open and expanded |
| `HomeScreen`, `FirstBootScreen`, dialogs | their own state | their own input |

- App globals: `Prefs` (UD14), `ActiveTheme` (UD13), `RecentFiles` (UD10), `ProjectList` (UD26).
- The status bar follows the active tab: on a tab switch `Workspace` calls
  `Readouts::follow(&canvas)`, which replaces its `CanvasEvent` subscription, and
  `StatusBar::follow`, which resets the message and hint (U1.8 split T1.5's combined view;
  both keep D7: neither reads the canvas while rendering).
- Inactive documents keep their `SheetCanvas` entity alive and out of the element tree. Their
  camera, selection, tool state and overlay live in that entity, and their history lives in
  their `Doc`, so a switch only changes which cached view is the sheet area's child (UD6, UB6).

### UD5 Floating windows and dialogs are layers inside the main window. DECIDED

- Instruments: each floating frame is a cached view inside `InstrumentLayer`, which sits over
  the sheet area (UK10). Reasons: Wayland clients cannot position top-level windows, and
  instrument frames sit at sheet-relative places; one window means one frame per refresh and
  one focus model; and tests run on the test platform.
- Drag moves the frame by updating its rect in `InstrumentLayer` state, which notifies only the
  layer; the sheet replays (G6), and T-replay already showed replay is cheaper than repaint. A
  click raises a frame to the top and makes it the key target (`Instrument(id)`, UQ14) without
  moving GPUI focus, so the sheet is not refreshed; Esc returns the key target to the sheet. Tab
  may move GPUI focus into a frame (UINV12); that keyboard move is not a shell-only
  change, and Esc from a frame that holds real focus also returns GPUI focus to the sheet. Frames are clamped so their header stays inside the sheet area, and they are clamped
  again after a window or dock resize. The strip button for an open instrument shows UK4's dot
  and raises it.
- Cost: an instrument that animates notifies only its frame; the frame's own paint plus sheet
  replay is what T7.3 gates. The frame is built here; T7.3 supplies the animated stub content and
  keeps its gate (section 14).
- Dialogs are `ModalLayer` views: a scrim in `shadow`, a centred card, `Dialog` key context,
  mouse occluded beneath (UINV13). `Window::prompt` is not used (UG3). The only OS windows besides
  the main one are the native file pickers (UG4).

#### Component wizard (U6.4)

Design: `design/omnia-component-wizard.figcraft`, 12 frames per theme (`<n> <screen> · Gray`
and `· Graphite`), prototype flows `Gray · Create component` and `Graphite · Create component`.

- Entry: the Create component toolbar button (UK3) and Tools > Create component… share the
  action `tools.create_component`. Both need a workspace document; neither has a default
  shortcut (the tooltip says "Create component" only). Vocabulary: "component" names the
  wizard, its title and its result screen; the stored and listed thing stays a "part"
  (Part ID, parts library, `In use · N`), as in PD2 and PD4 (UQ21).
- A `ModalLayer` dialog (UD5), 920 × 616, centred, its height reduced to leave 16 px above and
  below at UK1's minimum. Five steps in a header row (Details, Symbol, Pins, Model, Review);
  finished steps show a check and can be revisited; Continue is disabled while the step is
  invalid. The draft is local to the dialog until Export.
- Details: name, Part ID (PK2), category, designator prefix. Symbol: built-in symbols only
  (PQ3), searchable; choosing one rebuilds the pin table and model mapping from its `pins.toml`
  (PD5). Pins: number, name (stored as entered) and PD5 role per pin.
- Model: no model, a bundled model where the library has one, or a model file chosen with the
  native picker (UG4). Each model terminal maps to one symbol pin; the order is the PD5
  terminal order. The chosen definition and what it depends on are saved as `model.lib`
  (PD2, PD4).
- Validation errors are shown at the field: the offending control gets a `mark/conflict`
  border, and the message beneath the mapping starts with a 17 px `circle-x` in
  `mark/conflict`, its text in `mark/conflict` too (frames `7 Mapping issue`, `10 Collector
  conflict`). A fix-it button is offered when one exists ("Use pin 3 for Emitter").
- A model file that fails the PK10 screen, the PK3 single-entry cap (2 MiB) or the PD10/PINV3
  terminal count is refused before mapping: the source preview is tagged "Refused", the
  mapping is replaced by "This model file can't be used." with one line per finding (line
  number and rule), a sentence stating the rules, and "Choose another file" (frame `11 Model
  refused`). Continue stays disabled.
- Review lists Name, Part ID, Category, Symbol (its `SymbolId`, marked built-in), Pins, Roles,
  Model (entry name, "saved as model.lib") and Licence (UQ20), with the symbol preview. Review
  packs the PD2 archive and mounts a temporary copy in a scratch catalog to validate it; that
  mount is dropped when the dialog closes.
- Export opens the native save picker (UQ18). The Exported screen shows the saved path, says
  that the archive holds `part.toml` and `model.lib` and is not added to a parts library
  (UQ19), and offers Show in folder (`App::reveal_path`) and Done. Export never replaces an
  existing file, places a part or edits the schematic.

### UD6 Documents: one file, one `Doc`, one tab; modified means "not at the save point". DECIDED

- A document is one `.omnia` file holding one sheet (UQ3), loaded into one `Doc`, shown in one
  tab with its own `SheetCanvas`.
- Dirty tracking uses a history cursor that `omnia-doc` adds (section 14): an opaque `u64` naming
  the current state in the undo history. An effective `apply` moves to a fresh cursor value (its
  new revision), `undo` moves back to the previous state's value, and `redo` forward again.
  Validated no-ops change nothing (D2).
- `Document` stores `saved_cursor` when a save completes. Modified ⇔
  `doc.history_cursor() != saved_cursor`. Consequences:
  - Undo back to the save point makes the document unmodified again; redo away makes it
    modified.
  - An edit after undoing past the save point starts a new branch. The save point's state is
    then unreachable, so the document stays modified even if the content happens to match. There
    is no content comparison.
  - A new untitled document starts unmodified and closes without a prompt until its first edit.
- Until the cursor API lands (U2.1, waiting for T5.1), modified is `doc.revision() !=
  saved_revision`. This is conservative: undo back to the save point still shows modified.
- The tab's dot, the title's dot and `CommandState::modified` change in the same frame as the
  edit (UINV6).

### UD7 File lifecycle. DECIDED

- **New** (Ctrl+N, toolbar, "+" tab): opens "Untitled N" with an empty `Doc`, camera at the
  origin at 100%.
- **Open** (Ctrl+O): native picker (UG4), several files allowed. A path that is already open
  activates its tab. Each file gets a tab at once in a "loading" state; reading and `Doc::load`
  run on the background executor (D8), and the `Doc` entity and canvas are created on the UI
  thread when it finishes. A failure closes the placeholder tab and shows the error dialog
  (UD11). Files dropped on the window (UG10) and paths on the command line open the same way.
- **Save** (Ctrl+S): an untitled document goes to Save As. Otherwise `Doc::save` writes to a
  `Vec<u8>` on the UI thread (UB10, US4), and the background executor writes
  `<name>.omnia.tmp` in the same directory, flushes it, and renames it over the target. The
  save point is set only after the rename succeeds, to the cursor captured when serialising, so
  edits made during the write leave the document modified. A failure leaves the old file
  untouched (UINV7).
- **Save As** (Ctrl+Shift+S): native save picker with the current name, in the design's own
  folder; an untitled design started in a project is offered that project's folder (UD26). `.omnia` is appended
  when missing. Saving to a path open in another tab is refused with a dialog.
- **Close tab** (Ctrl+W, middle-click, the hover "×" that replaces the dot): if modified, the
  unsaved-changes dialog asks "Save", "Don't Save" or "Cancel".
- **Close window and Quit** (Ctrl+Q, File > Quit, window close button, Alt+F4): if no document
  is modified, the window closes. Otherwise `on_window_should_close` returns `false`, and the
  shell shows one dialog listing every modified document with "Save All", "Don't Save" and
  "Cancel". Save All saves each in turn, asking Save As for untitled ones; cancelling any picker
  or any failed save stops the quit with nothing discarded. When all are resolved, the shell
  writes its state files, deletes recovery files, and calls `remove_window`; the last window
  closing quits (as today in `lib.rs`).
- **Recent files**: every successful open and save moves the path to the front of
  `RecentFiles` (UK13) with the time and the document's camera. Reopening restores that camera.
  A recent entry whose file is missing is shown greyed on Home; opening it shows the error
  dialog and offers to remove it.

### UD8 The `.omnia` file is the document's own serialisation. DECIDED

- Extension `.omnia`, as the mockup shows. Contents: exactly what `Doc::save` writes (RON
  version 4 when `ext` is present and version 3 when `ext` is empty, with version 2 read by
  strict migration; `parts-plan.md` `PK9`, `PD8`; `plugin-plan.md` `EK7`, `EQ3`). The
  format and its versioning belong to `omnia-doc`; the shell neither wraps nor edits it.
- No compatibility promise before stage 5. A file with an unknown version, or one `Doc::load`
  rejects, opens nothing and shows the error dialog with the loader's message.
- View state (camera) is not stored in the file, so opening a file never makes it modified and
  two people opening it are not handed a camera. It is kept per path in `recent.ron`.

### UD9 Autosave writes recovery copies; recovery is offered at the next launch. DECIDED

- Autosave never writes the user's file. When a document has unsaved changes, UK12's timer
  serialises it (on the UI thread, outside pointer-held gestures and saves, retrying every 500 ms
  when deferred by one) and the background executor acquires an exclusive `<id>.lock` (`File::try_lock`)
  and writes `recovery/<id>.omnia` plus `recovery/<id>.ron` (original path or "untitled", display
  name, time). `<id>` is the process id, launch time and a counter, so no new dependency is needed.
- An OS crash drops `<id>.lock` automatically; a live second instance skips any recovery id whose
  `<id>.lock` is still held so active autosave copies are neither stolen nor discarded across
  processes.
- Saving, undoing back to clean, discarding at close, closing an unmodified document deletes that
  document's recovery files and lock. A clean quit removes every recovery copy owned or discarded
  by the quitting session synchronously.
- At launch, any unlocked recovery file left over is shown on Home as a "Recovered" card with
  Restore and Discard; when the app opens straight into the workspace, a dialog offers Restore and
  Discard per item, Restore All / Discard All when multiple entries exist, and Later (`Esc`, leaving
  files intact for the next launch). Restore locks the id, opens the copy as a modified document
  bound to its original path (or untitled, replacing an empty untitled tab of the same name or
  advancing per UK14), so the next Save writes it there.
- The timer exists only while some document has unsaved, un-autosaved changes (UINV9). Failed
  autosaves in the same window coalesce into one toast per toast lifetime and retry at the next
  interval.
- Preference "Autosave recovery copies" (UD14), on by default (UQ5).

### UD10 Where state lives. DECIDED

- Preferences: `prefs.ron` in the per-user configuration directory: `%APPDATA%\Omnia\` on
  Windows; `$XDG_CONFIG_HOME/omnia/` (default `~/.config/omnia/`) on Linux.
- State: `recent.ron`, `projects.ron` (UD26), `window.ron` (size, maximised, last screen) and `recovery/` in the per-user
  state directory: `%LOCALAPPDATA%\Omnia\` on Windows; `$XDG_STATE_HOME/omnia/` (default
  `~/.local/state/omnia/`) on Linux. Wayland ignores a restored window position; size and
  maximised state are restored.
- Paths come from these environment variables directly; no directory crate is added. Every write
  is temp-then-rename. Files are written in a stable field order so that `load(save(x)) == x`
  byte for byte (UINV10).
- A missing `prefs.ron` means first run: First boot is shown. An unreadable one is replaced by
  defaults in memory, reported in a toast, and rewritten only when a preference next changes.

### UD11 Error reporting: dialog, status message or toast. DECIDED

| Kind | Used for | Behaviour |
| --- | --- | --- |
| Dialog | Anything that needs a decision, or that defeats what the user just asked for: unsaved changes; open failed (unreadable, invalid, unknown version, missing); save failed (Retry, Save As, Cancel); no file picker available; recovery offer at launch; Save As onto an open path | Modal (UINV13). Title says what failed; body names the file and the reason in plain words, then the system message in Source Code Pro. Default button is the safe one. |
| Status message | Feedback on the action just taken that needs no decision: "Saved wien-oscillator.omnia"; refusals from the canvas ("Move refused: no route for 2 wires", WD11 above WK7); "Nothing to paste" | Replaces the left status text until the next input or 5 s (UK12). Not announced as an error. |
| Toast | Background events not tied to the current action: autosave failed; preferences file unreadable, defaults in use; a recent file removed because it is missing | Top-right of the sheet area, `bg/card`, at most 3, dismiss button, 8 s life (UK12); its timer exists only while a toast is shown. |

### UD12 Layout: docks, splitters, and a defined order of giving way. DECIDED

**Approved change (UH6, 2026-12-26):** UD23 (the toolbar no longer gives way, U8.1), UD24 (the
Inspector as a panel of its own, U8.2) and UD25 (the right dock, U8.5) are built.

- The Toolbox dock is left of the sheet. Spreadsheet and Results share the bottom dock and sit
  side by side when both are open. Sizes, limits and the sheet's minimum are UK11. Ctrl+1, 2 and
  3 toggle them, as the mockup's toggles show.
- The Agent dock is right of the sheet, before the instruments strip, and Ctrl+4 toggles it
  (UD25, UK18). It and the Toolbox take turns when both do not fit beside a 480 px sheet. A
  Toolbox that gives way to it commits valid Inspector drafts and drops invalid ones, as closing
  it does, and focus either dock held returns to the sheet.
- **Toolbox part inspector** (added 2026-12-09; drafts in `design/omnia.figcraft`, section
  `07 · Part inspector (draft)`, Gray and Graphite; Study A refinement in section `08` of
  `Screens · 0.1`, PR #317, is deferred to post-`0.1.0` per the 2026-12-11 `UQ17` freeze; the 2026-12-12 reopening admits only the Test Run 1 fixes). The
  Toolbox dock's lower panel is `panels::inspector::PartInspector` (UD24; the `dock-toolbox`
  selector and `KeyContext::Panel` are unchanged). It shows
  an empty state, a selection summary (several items, or one wire or label), or the one selected
  part: header (definition name, else symbol name, and the binding: primitive kind, `.model`,
  `.subckt` or unmodelled), Designator (`SetText`, empty refused inline), Value only when the
  definition has no primary parameter (`SetText`, empty rail name refused inline), a Model switcher when the built-in catalog has
  more than one entry for the part's symbol (sorted by name then `source_id`; applies
  `Command::SetPartDef` to that part only, and a rail whose name is still its preset follows the
  new preset in the same batch), and the parameters in `EmbeddedPartDef::params` order: reals and
  ints as text fields parsed with `parse_value` and checked against `min`/`max`, text as a field,
  bools as a switch, enums as pills, with Reset (`SetParam { value: None }`) beside each
  override. Independent voltage and current sources (a `vsource`/`isource` primitive with an
  enum `waveform` parameter) are the one exception and group their parameters instead of using
  definition order: `waveform` first, then only the controls of the active waveform (`dc`: DC
  value; `sin`: amplitude, frequency, offset, delay; `pulse`: `v1`, `v2`, width, period, rise,
  fall, delay). A collapsed `ADVANCED` group follows, holding the DC value under `sin`/`pulse`
  and AC magnitude and phase (`ADVANCED · N` counts its overridden rows; any other parameter
  also lands there). AC magnitude and phase leave `ADVANCED` and render with the active
  waveform's controls while the part's effective `ac_mag` (the document value, default or
  override, never an uncommitted draft) is non-zero, so an AC stimulus is never buried.
  `ADVANCED` opens by its toggle (Enter or Space on the keyboard) and opens by itself while one
  of its fields shows an error. Controls the active waveform hides are not rendered, and when
  a waveform switch hides a field, that field drops its uncommitted edit and any inline error
  and shows the document's value again, as Esc would. `focus_primary` always lands on a
  rendered control: a primary parameter inside `ADVANCED` opens it first, and a primary the
  active waveform hides falls back to the first rendered control (for a source, the selected
  `waveform` pill), then the designator. Enter or focus-out commits a changed field as one `Doc::apply` through
  `SheetCanvas::apply_command`, which hands it to the gesture owner's
  `OverlayView::apply_command` (UINV14; the tool commit path, so history, modified state,
  autosave, ERC and `SimController` staleness follow); invalid text shows an inline `role=alert` message in
  `text/primary` with a `mark/conflict` border (3:1 non-text cue) and changes nothing; Esc
  restores the document's value. Double-clicking a regular (non-instrument) part emits
  `OverlayEvent::PartActivated` on release, only when the press did not lift into a drag; the
  workspace opens the Toolbox if closed and focuses the primary parameter (else the first
  editable parameter, else the designator). Primary instruments still activate on the press and
  open their floating frame, and non-primary instruments do not emit `PartActivated`. The workspace feeds the inspector only while the Toolbox is open:
  `Document` emits `DocumentEvent::SelectionTargetChanged` (single part or selection size)
  only while tracking is on, `has_selection` stays the only selection input to `CommandState`,
  and the inspector rebuilds fields only when the part, its definition or the document lineage
  changes (a new revision of the same part updates texts and keeps focus and drafts). Focusing a
  field refreshes the window once (UG15, UQ14); selection moves, drafts, errors and Esc paint
  `SheetView` 0 times (UB3), and a closed inspector renders nothing (UB5). With the
  Inspector as the Toolbox's lower panel (UD24, U8.2), `PartInspector` draws that panel's
  header (title, designator, collapse button) above its body, and "while the Toolbox is open"
  above means open with the panel expanded. `PartActivated` also expands the panel before
  focusing the field, on whatever tab the Toolbox shows. The panel is 208 high by default, so a
  control that takes focus, by Tab or by `PartActivated`, scrolls its row into view, and again
  when the row or the panel changes size, but not when the user scrolls away
  (`panels::reveal`; chosen, U8.2). When another design is activated while a field has focus,
  focus moves to the incoming sheet, because the field leaves with its design (UINV12).
- Toggling is instant (UK12): no animated size changes, because an animated dock would resize
  the sheet every frame. A splitter drag changes the sheet's viewport and so repaints the sheet,
  at most once per frame (UB3).
- The toolbar never gives way: both rows fit at the minimum window size (UD23, UINV17). Tabs scroll horizontally with
  chevrons once they overflow. The three instrument buttons fit without scrolling at the minimum
  window size. In the bottom row, the two `.cached()` sibling views give way independently so cursor
  updates never re-render the status bar (UINV2) and `StatusBar` keeps its right-aligned ERC slot
  beside the fixed `600 px` `Readouts` view (at UK6's `x = 760` mockup coordinate at 1440 px): the
  status bar drops the context hint, and the readouts view drops the counts then the simulation time
  (owner update, 2026-12-04). Docks collapse before the sheet area goes below 320x240.
- The tab strip and status bar choose from their own laid-out width, in the frame that
  lays them out, never from the window's width.
- Overflowing tabs scroll by chevron or wheel; "+" does not move. A tab that
  becomes active or takes keyboard focus is scrolled into view.
- Status bar and readouts give way independently (owner update, 2026-12-04): `StatusBar` takes
  the width remaining beside the fixed `600 px` `Readouts` view (`UK6` places ERC at `x = 760` at
  the 1440 px mockup width; `StatusBar` right-aligns ERC at the end of its flex row as the window
  narrows) and drops the context hint below `HINT_MIN_BAR_WIDTH` (546 px, window < 1146 px; 476 and 1076 before U6.2) so
  the message takes its room; `Readouts` (keeping its fixed `600 px` width so cursor motion
  never re-renders `StatusBar`, UINV2) drops the counts, then also the simulation time, whenever
  its text does not fit. The cursor, grid and zoom are never dropped.
- A dock that gives way or collapses keeps the size the user chose; a splitter drag that cannot
  move changes nothing.
- Home: card columns 3, 2, 1 as the main panel narrows; the sidebar stays.
- Minimum window size is 960x600 logical pixels (UK1) at every scale factor, so at 150% the
  window is at least 1440x900 device pixels. The give-way order above is defined down to that
  size; nothing smaller is supported.

### UD13 Theme switching at runtime. DECIDED

- `ActiveTheme` is a global holding `&'static Theme` and the preference (`Graphite`, `Gray`,
  `System`). Every shell view reads colours from it at render through one helper and observes
  the global, so a change of theme notifies each shell view once; a change of preference that
  keeps the theme notifies none. `Workspace` also hands the theme to the status bar, the
  readouts and the active document's sheet, through the `SheetCanvas`'s gesture owner
  (`OverlayView::set_theme`, canvas plan section 9), which repaints that sheet once (D7);
  inactive documents get it when they become active.
- `System` follows `Window::appearance()` and `observe_window_appearance`: dark appearances map
  to Graphite, light to Gray.
- View > Theme, Preferences and First boot set one preference. View > Theme and Preferences
  store it at once (UD14); First boot previews it and stores it on accept (UD15).
- No colour literal in `omnia-app` (UINV1). The mockup's few colours that are not tokens are added
  to the overlay token file (UQ6).

### UD14 Preferences: a small dialog and one file. DECIDED

- Preferences (`⌘,` / `Ctrl+,`, locked 2026-12-07 on `Screens · 0.1`): centered `740x612` modal with
  Chakra Petch heading, compact category sidebar (`General`, `Wiring`, `Libraries`, `Simulator`,
  `Recovery`), and strict monochrome controls matching `Setup · verified 0.1` (monochrome selected
  card borders + radio rings, monochrome toggle switches; no coloured accent bars or coloured switch
  tracks). Contains Appearance (`Graphite`, `Gray`, `Match system` following macOS); Schematic
  symbols (`IEEE · ANSI`, `IEC 60617`; stored for new sheets, UQ12); Wiring (the four WK10
  preferences: follow attached wires on move, follow pin threshold, rubber-band mode, delete wires
  with part); Files (`Autosave recovery copies`); Simulator (`ngspice` / `RIS-C preview` default engine and tolerances); and Rendering (`Always draw symbol sprites`, default off, keeping full symbol sprites at far zoom even on 500+ part sheets per K9 owner decision 2026-12-08; and `Wire hops at crossings`, default off, visual-only bridge per wiring-plan.md WD13, WK11). Changes apply at once and are written to `prefs.ron`.
- Built (2026-12-16): the `740` wide card is `580` high, not `612`, so it fits the UK1 minimum
  window with a 10 px margin (shorter windows shrink it). The sidebar lists the categories that
  have content: `General` (Appearance as theme cards with a live miniature and radio ring,
  Schematic symbols, Files & recovery), `Wiring`, `Simulator` and `Rendering`; `Libraries` waits
  for library settings, and `Recovery` is the Files & recovery group inside General. The sidebar
  is `196` wide, so the title and the `Ctrl+,` shortcut chip fit on one line. The body
  is one scrolling column, one scroll item per row: a sidebar click scrolls its category's
  first row to the top, wheel scrolling moves the sidebar mark with it, and a focused control
  scrolls only as far as its row needs (UINV12), so a visible control never scrolls the body.
  The sidebar and the header close take no tab stops; Tab walks the controls in body order and
  Esc or Done closes. Toggles are monochrome switches, choices are inset segmented controls
  (`ButtonVariant::Ghost` for unselected options), and the footer shows the `prefs.ron` path
  and "Changes apply immediately".
- WD12's wiring preferences are added here, with persistence. `omnia-doc`'s `WiringPrefs` is
  unchanged: the shell keeps a plain mirror struct for the file and builds `WiringPrefs` through
  its checked constructor, so an invalid threshold in the file is rejected and reported, never
  used. `Workspace` passes the result to every `SheetCanvas` (`set_wiring_prefs`, section 14).
  Commands carry the `FollowPolicy` they were built with (WD12), so a change never alters what
  redo does.
- "Show part descriptions in dropdowns" (U6.3, default on): stored as `part_descriptions` in
  the `wiring` block of `prefs.ron`, defaulting to on when absent so older files load and
  round-trip deterministically (UINV10). The dialog draws it in Rendering: one more row in
  Wiring would push Files below the body in the UK1 minimum window with the threshold error
  shown. It applies at once to an open dropdown.
- "Wire hops at crossings" (WK11, default off): stored as top-level `wire_hops` in
  `prefs.ron`, defaulting to off when absent so older files load and round-trip
  deterministically (UINV10). The Rendering toggle applies at once and repaints the active
  sheet once.
- Layer visibility (UD22, U7.2; default every layer on): stored as a `visibility` block in
  `prefs.ron` (`VisibilityPrefsFile`: designators, values, net names, pin numbers, grid), each
  field defaulting to on when absent so older files load and round-trip deterministically
  (UINV10). It is user-level: one value for every open sheet (UQ23). Its control surface is the
  Toolbox's Visibility tab, not the dialog. A change applies at once to every `SheetCanvas`
  (`set_layer_visibility`, canvas-plan.md D5) and repaints the shown sheet once.
- Not added: keymap editing, per-document preferences, font size.

### UD15 Home, Projects, Plugins and First boot. DECIDED

- Locked 2026-12-07 (`design/omnia.figcraft` page `Screens · 0.1`): strict monochrome UI chrome
  across every screen (`Setup`, `First run & onboarding`, `Home`, `Projects`, `Workspace`, and
  `Overlays & panels`). Colour is reserved strictly for tiny `5 px` status dots (`ERC clean`,
  `stable`, `Active`, live sim), oscilloscope traces/probes (`V(out)` mint `#5FD4A4` / `#1E7F59`,
  `V(N+)` slate-blue `#7AA2F7`), EDA pin/selection cues (`#4B74D6`), and the single-colour Home
  chirp waveform.
- The window opens on First boot (`Setup · verified 0.1`) when there is no `prefs.ron`; on the
  workspace when files were passed on the command line; otherwise on Home. File > Home
  (`Ctrl+Shift+H` / `⇧⌘H`) shows Home with the documents still open; opening or creating a document
  returns to the workspace. Home is also shown when the last tab closes.
- Home & Projects navigation (`UK8`, Option B decided 2026-12-09, superseding the floating
  two-piece rail): one unified sidebar inside the window — collapse toggle beside the traffic
  lights, globe-O wordmark, Home / Projects / Omnia basics, a `Recent` quick-jump list, and
  Plugins and Settings rows above the `v0.1.0 · local library` footer — that collapses to a
  compact icon rail. No navigation item is duplicated and there is one active state. Settings
  opens Preferences (`UD14`). Plugins opens the `Plugins` (`0.1 preview`) popover on a transparent
  scrim (so the press that closes it never reopens it; Esc closes it as the router's key
  target `home-plugins`) listing the built-in bundles (`Omnia
  basics`, `ngspice analog models`) with quiet `● Active` pills; installing `.opart`/`.olib`
  bundles from Home is not available in 0.1 and the popover says so instead of drawing a
  dropzone. The sidebar does **not** transfer into Workspace; opening a sheet enters the classic
  toolbar/instruments Workspace shell (`UK2`–`UK6`).
- Home main panel (Option B open sheet):
  - First-run (`Home · blank` + `Home · first use tips` overlay pointing to Settings and Plugins):
    `Welcome to` in Asimovian followed by the globe-O wordmark, the windowed chirp wave,
    `+ New design`, `Open file…`, `Recent | Examples`, the starter circuits, and a dashed empty
    band. The starters are the three release examples in `examples/circuits/` (`RC low-pass`,
    `Resistor bridge`, `Wien bridge oscillator`, embedded and checked by `release_examples.rs`)
    rather than the mockup's diode clipper and inverting amplifier, which do not ship; their
    previews are built the first time they are drawn (`UB1`). Home previews retain compiled symbol artwork and placement orientation alongside the capped wire runs (owner request 2026-12-18, `U4.6`); old persisted summaries without artwork refresh from readable saved circuit files in the background when Home refreshes; missing or unreadable files retain their cached fallback. File reads and parsing stay off the UI thread (`UB1`), and stale refresh results cannot replace newer Home state. The `Home · first use tips` overlay
    is not built in 0.1.
  - Returning / first design (`Home · first design`, `Home · returning`): compact top bar (no slogan
    line) with `+ New design ⌘N`, `Open file… ⌘O`, chirp wave, `Recent | Examples`, search, and
    `Grid | List` over `304x318` framed drafting-paper cards (with a dashed `+ New blank sheet`
    companion card when only one design exists). Status pills show only what is known: an
    example's analysis, `Recovered`, `Missing`; recent files carry no ERC or simulation result
    yet, so their cards have no status pill.
  - `Projects` (`UQ3`, folders of standalone `.omnia` sheets): Chakra Petch `Projects` header,
    `+ New project ⇧⌘N`, `Add folder…`, multi-sheet mosaic folder cards, and a dashed `+ New
    project` card. How projects are saved, scanned and created is UD26 (U9). U9.3 built
    `Add folder…` and U9.4 both `New project` entries. The dashed card follows the saved projects,
    or the recent folders when nothing is saved; an empty page has the button alone. Its icon is
    `plus`, as on `+ New blank sheet`, because the design's folder-plus icon is not vendored.
- First boot (`Setup · verified 0.1`, locked 2026-12-03): Appearance, Schematic symbols, Part
  libraries, and Simulator (`ngspice` stable / `RIS-C` preview), Enter accepts defaults and writes
  `prefs.ron`.

### UD16 Text input: one small text field. DECIDED (HYPOTHESIS for allocation and IME until U3.1)

- GPUI has no text field (UG13). `widgets/text_field.rs` is a single-line field adapted from
  `examples/input.rs` (Apache-2.0, attributed in `THIRD_PARTY.md`): insert, delete, selection,
  clipboard, IME through `EntityInputHandler`. Used by Home search, the part picker filter and
  the threshold preference. Net-label text entry stays T7.2's.

### UD17 Icons and fonts. DECIDED

- Tabler icons (MIT) are embedded with `include_bytes!` behind an `AssetSource` (UG14) and drawn
  with `svg()` tinted by a token. Icons not yet vendored are added from the same release, 3.19.0:
  `chevron-right`, `chevron-left`, `check`, `alert-triangle`, `info-circle`, `settings`,
  `keyboard`, `file`, `trash`, `restore`, `layout-sidebar`, `layout-bottombar`, `table`. The 0.1
  visual pass adds 12 more from 3.19.0: `pointer`, `point`, `tag`, `circuit-ground`,
  `rotate-clockwise`, `flip-vertical`, `typography`, `hand-stop`, `grid-dots` (the drafting dock U8.1 removed),
  `adjustments-horizontal` (Settings), `layout-sidebar-left-collapse` and
  `layout-sidebar-left-expand` (Home sidebar toggle). The ERC issues popover (U6.2) adds 4 more
  from 3.19.0: `circle-x` (error rows), `circle-check` (clear), `chevron-up` (indicator) and
  `arrow-up-right` (Open Diagnostics). The component wizard (U6.4) reuses `circle-x` for its
  validation errors and adds no Tabler icon. Tabler has no single outline 4-point star,
  so the Plugins star is Omnia's own `ui/star-4.svg` on the Tabler grid.
- Part dropdown rows (U6.3) draw each part with its own library symbol: the asset source serves
  `symbols/<library name>.svg`, written from the compiled `SymbolArt` at a stroke of 1.35 px at
  18 px (`SYMBOL_THUMB_STROKE_UNITS`), tinted like an icon.
- The three sheet instruments (`UK4`, `SD4`) use Omnia SVGs from `crates/omnia-app/assets/ui/`:
  `multimeter.svg`, `oscilloscope.svg` and `bode-plotter.svg`. The registry supplies their
  `ui/` paths. Each has a 20 × 20 viewBox and a 1.5 px rounded stroke tinted by the icon token.
- The Study A toolbar glyphs (`UK3`, `UK4`) are also Omnia's own SVGs in
  `crates/omnia-app/assets/ui/`, every one a 20 × 20 viewBox in `currentColor` tinted by the
  icon token: `wire-tool.svg` (the `place.wire` action and its toolbar button) and the
  twelve place-strip glyphs `place-sources.svg`, `place-basic.svg`, `place-diodes.svg`,
  `place-transistors.svg`, `place-analog.svg`, `place-logic.svg`, `place-mcu.svg`,
  `place-indicators.svg`, `place-power.svg`, `place-misc.svg`, `place-electromech.svg` and
  `place-switches.svg`. Source: `design/omnia.figcraft`, page `Screens · 0.1`, section
  `08 · Workspace & inspector · Study A`; the wire glyph is node 44316 (`Tool · Wire (W)`).
  The place glyphs follow concept B (U6.1, #331 item 6): `design/omnia-5-toolbar.figcraft`,
  frame `Toolbar 22`, whose symbols are drawn in a 22 px box at a **1.45 px** rounded stroke.
  Each SVG is that geometry scaled uniformly by 20/22 into the viewBox, with the stroke stored
  as 1.318182 so that it renders at 1.45 px at the placement strip's 22 px icon size (UK3); the
  rest of the toolbar keeps 18 px icons. Concept B redraws the source circle with room for the
  polarity marks and widens the resistor zigzag. The twelfth category, `mcu`, was the Tabler
  `cpu` icon until U6.1; concept B draws its own chip, so `place-mcu.svg` is now an Omnia SVG
  too. `wire-tool.svg` keeps the design's own stroke weights, 1.55 for the path and 1.4 for the
  hollow node ring, with the filled end node 4.4 across; it is the design's geometry
  centred in the viewBox with the wire trimmed where the design's background-filled start node
  and filled end node hide it. Re-derive any of them from those nodes, never by hand.
- The Create component glyph (`UK3`, U6.4) is Omnia's own `ui/chip-wizard.svg`: a chip outline
  with a small four-point spark at its top right, 20 × 20 viewBox, 1.35 px rounded stroke in
  `currentColor` with the spark filled, tinted by the icon token at 18 px like the rest of the
  toolbar. Source: `design/omnia-component-wizard.figcraft`, frame `0 Workspace · Gray`, group
  `Create component` (node 100000), layers `Chip Wizard · outline` and `Chip Wizard · spark`.
  Tabler 3.19.0 has no chip-with-spark glyph. Re-derive it from those layers, never by hand.
- The Agent glyph (UD25, U8.5) is Omnia's own `ui/agent.svg`, from `design/agent-icon.svg`:
  24 × 24 viewBox, 1.35 px at 18 px, tinted by the icon token.
- Brand marks (`UK2`, `UK8`, `UK9`): `brand/omnia-mark.svg` and `brand/omnia-wordmark.svg` are
  served unmodified through the same `AssetSource` under `brand/` and tinted by a token
  (`widgets/brand.rs`: `BrandMark`, `Wordmark`). They are trademarks (BRAND.md), not covered by
  the code licence.
- Fonts (all SIL OFL 1.1, loaded once at start; updated 2026-12-07): Inter and Source Code Pro
  (`T0.2`), **Chakra Petch** (Medium & SemiBold, vendored in `vendor/fonts/chakra-petch/`) for
  utilitarian view/panel/drawer headers (`Projects`, `Preferences`, `Plugins`, `Place part`,
  `Toolbox`, `Spreadsheet`, `Transient`), and **Asimovian** (`vendor/asimovian/`) for brand moments
  (`omnia` wordmark, Setup tagline, first-run welcome).

- Startup (`UB1`, 2026-12-12): after bundled font registration, prewarm Inter 400/500/600
  and Source Code Pro 400 on GPUI's background executor, one face per call. Normal shaping
  still resolves cache misses on demand; this does not change the font choices.

### UD18 Status bar beyond T1.5. DECIDED

- Slots left to right (UK6): message ("Ready · F1 for help", or a UD11 status message); context
  hint from the active tool; ERC indicator (a `Mark`-style dot and text; "ERC not run" until ERC
  exists); then the right-aligned readouts: simulation time (`Tran: —` while idle), cursor
  position (kept from T1.5, UQ8), grid, zoom, and "N parts · M nets".
- Readouts that change during a gesture (cursor, zoom, grid, simulation time, counts) are drawn
  by `Readout`, a custom element that paints each character from a cached shaped glyph line in
  Source Code Pro. The face is monospaced, so each character is at a fixed advance and nothing is
  reshaped or allocated per frame (UB5). The readouts live in a small `.cached()` `Readouts` view
  notified by `CanvasEvent::Status`, placed as a sibling of the static `.cached()` `StatusBar` in
  the bottom row (not nested inside it, because GPUI's `mark_view_dirty` walks ancestor views and
  would otherwise re-render `StatusBar` on every status update); `StatusBar` then re-renders only
  when a message, hint, ERC state or the active tab changes. US3 (2026-11-17, Windows) confirmed 0
  allocations per frame of our code across subscribe, render, layout, prepaint and paint with
  `status_bar_renders = 0` in the sibling layout; the shared-cell paint fallback is not needed.
- Text longer than the readouts view drops slots in UD12's order. `Readout` keeps the byte
  offsets of the cursor and of the gap before the counts in its one stack buffer and paints a
  slice of it, so dropping allocates nothing (UB5).
- Counts need `Doc::part_count` and `Doc::net_count` (section 14).
- ERC issues popover (U6.2, `docs/omnia-5-review.md` item 3, `design/omnia-5-erc.figcraft`).
  The ERC indicator is its own `UINV12` stop (`tab_order::STATUS_ERC`, after the status bar).
  A press, or Enter or Space while it has keyboard focus, opens a popover above it, 348 wide,
  radius 11, as `KeyTarget::Popover(ERC_POPOVER)`; GPUI focus does not move (UQ14, UG15).
  A 42 px header ("Electrical rules check" and "N issues", "Clear", "Checking…" or "Not run"),
  the issue list, then a 42 px "Open Diagnostics" footer, with 1 px `rule` dividers. The list
  groups errors, then warnings ("Errors · N", "Warnings · N"); info diagnostics stay in Results
  → Diagnostics. Each row is 52 high: a severity icon (`circle-x` in `mark/conflict`,
  `alert-triangle` in `status/warning`), a short title per ERC code with the first part's
  designator ("Duplicate designator · R4"), and the diagnostic's hint (else its message). The
  list scrolls past 312 px, or the window's height less 200 (at least 104), so the header and
  footer stay visible. Rows with parts have a chevron; activating one selects its next part,
  cycling, and a part deleted since the check is skipped (`Workspace::jump_to_part`); the sheet
  view does not move. Sheet-wide rows have no chevron and the keyboard skips them (UD2).
  Arrows and Tab move over rows and the footer, Enter activates, Esc or a press outside
  closes. The rows follow the active sheet's debounced ERC; after an edit they are marked
  pending ("Checking…") until the next check lands, and the popover stays open when the last
  issue clears ("No errors or warnings" with a `circle-check` in `accent/mint`). The footer
  closes the popover and shows Results → Diagnostics, opening the Results dock if closed.
  Contrast (UINV11): `accent/mint` is under 3:1 on `bg/panel` and under 4.5:1 as text on
  `bg/card` in Gray, so the clear dot and the "Clear" label stay `text/secondary`; only the
  check icon is green. Warnings use the `status/warning` token (Graphite `#F4C06A` from the
  design, Gray `#8A5A00`), added to the `Theme` collection for U6.2.

### UD19 Simulation placeholders. DECIDED

- `CommandState` carries `SimState { Unavailable, Idle, Running, Paused, Failed }`. This build is
  always `Unavailable`: the analysis picker shows "Transient" greyed and opens a list with one
  disabled entry; Run, Pause and Stop are disabled with the tooltip "Simulation is not available
  in this build"; the time pill shows "—" with no dot; the status bar shows `Tran: —`.
- The states exist so the stage 3 plan can drive them; nothing else about simulation is built.

### UD20 Accessibility basics. DECIDED

- Every action is reachable from the keyboard: through a menu (F10, Alt+letter) or a binding
  (UINV3). Toolbar buttons and tabs are also `tab_stop`s with a defined order (UINV12).
- Focus is always visible: a 2 px ring in a token (UQ6) on the focused control.
- Chrome controls carry `id` and `role` so assistive technology sees buttons, menus, menu items,
  tabs, dialogs and status text with their labels (UG9). The sheet's contents are not exposed in
  this plan.
- Contrast: every text-on-background pair the shell uses meets 4.5:1, and every icon or
  indicator that carries meaning on its own meets 3:1, in both themes (UINV11). Measured from
  the generated tokens today: `text/primary` passes everywhere (9.65 to 17.57); `text/secondary`
  passes in Graphite (5.56 to 7.65) and in Gray on panel, card and raised (4.95 to 6.23) but not
  on Gray backdrop (4.25) or inset (4.43); `text/muted` fails in both themes (2.32 to 3.88).
  UQ1 decides; until then the shell substitutes the next stronger token where a pair fails.
- Disabled items are not shown by colour alone: they are skipped by keyboard navigation and say
  "unavailable" to assistive technology.

### UD21 Testing. DECIDED

- **Logic tests**, any machine: registry completeness, keymap conflicts, dirty tracking, file
  write and recovery, preference round trips, layout arithmetic for UD12.
- **Simulated-input tests**, any machine including headless CI: `#[gpui::test]` with
  `VisualTestContext` (UG11). Keystrokes and clicks drive actions and dialogs;
  `simulate_new_path_selection` answers pickers; `debug_bounds` checks layout against UK
  constants; render counters on every view check UINV2. These are the `UTC` tests.
- **Golden images**, Windows development machine (Linux has no `render_to_image`, T0.8): each
  screen (workspace, Home, First boot, each dialog, an open menu) in both themes at 1.0, 1.25 and
  1.5, compared with committed PNGs using T3.2's rule (at most 0.1% of pixels differ by more
  than 2/255). U1.9 builds this harness so T3.2 can extend it (section 14). A suite
  whose view reads in the background waits until it has (U9.5). Window tests skip
  themselves when `OMNIA_HEADLESS_CI` is set, as `crates/omnia-app/tests/fonts.rs` does today.
- **Visual sign-off** against the mockups at human checkpoints UH2 and UH3: a side-by-side
  image and a list of every visible difference, as T3.3 does for the sheet.
- **Budgets** with `bench ui`, `bench start --shell`, `bench idle --shell` on Orion (section 2).

### UD22 Design Toolbox: three tabs. DECIDED (direction A locked by the owner, 2026-12-17)

**Changed by UD24 (UH6, 2026-12-26; built by U8.2).** UD24 replaces the header, the tab set and its
place, the Inspector tab and the row-by-row focus stops. Below, only what still holds is kept.

- The owner chose direction **A · Three tabs** of the Design Toolbox study on 2026-12-17
  (`design/omnia-toolbox-variations.figcraft`, boards `design/boards/omnia-toolbox-a-tabs.png`
  and `omnia-toolbox-variations.png`); directions B and C stay on the board as alternatives
  only. Implementation guidance is [design-toolbox-plan.md](../design-toolbox-plan.md). Sizes
  are UK15; colours are existing Theme tokens (UINV1). The study's project names, sibling
  designs and counts are illustrative: the Toolbox shows only what the documents hold.
- **Shell.** `panels::toolbox::ToolboxPanel` is the Toolbox `StubPanel`'s content and draws the
  two panels of UD24. The dock keeps `dock-toolbox`, `KeyContext::Panel` and UK11's sizing and
  collapse rules; 260 x 718 is only the mockup frame.
- **State.** `ToolboxTab` belongs to the window's `ToolboxPanel` (UQ25). It is not written to
  `.omnia`, `prefs.ron` or `window.ron`. Ctrl+1 opens and closes the dock and reopening keeps
  the tab. No new action or shortcut.
- **Tabs.** A `Role::TabList` of three `Role::Tab`s with selected state, as Home's filter tabs
  and the Results tabs. Each tab is a UINV12 stop; Enter or Space activates the focused tab and
  focus stays on it. The Toolbox's stops follow the toolbar's and come before the sheet's, its
  place on screen (chosen; a `tab_order::TOOLBOX_BASE` = 2_700 between `TOOLBAR_SIM` and
  `SHEET`). Pointer activation happens on release from the tab's own mouse-down and mouse-up
  handlers and moves no GPUI focus (UG15, UG16, UQ14), except the hidden-focus move below when
  the pane being hidden holds focus.
- **One pane.** Only the active pane is mounted. A hidden pane renders 0 times and contributes
  no focus stop (UINV15). Switching tabs by pointer while GPUI focus is outside the Toolbox
  pane, and hovering the header or tabs, paint `SheetView` 0 times (UINV2); a switch that must
  move focus out of the hidden pane is the counted UG15 refresh below, not a zero-paint case; opening or closing the dock resizes the sheet and is held to
  UB3's at most one sheet paint per frame.
- **Hidden focus.** Switching away from a pane that holds GPUI focus moves focus to the newly
  selected tab (chosen). Collapsing an Inspector that holds it takes the close-Toolbox path
  (`flush_and_discard_invalid_drafts`) and moves focus to the collapse button (UD24), so no
  hidden text field stays focused. Closing the Toolbox (Ctrl+1 or its close button) while GPUI
  focus is on one of its controls returns focus to the sheet, so the keyboard stays alive
  (chosen, U7.1, UINV12). The flush is the Inspector's existing edit commit (UD12): a valid
  draft becomes one ordinary `SheetCanvas` edit and one undo step; an invalid draft is dropped
  with the document unchanged. With focus elsewhere, focus is left alone. The necessary focus
  move is counted as the window refresh UG15 and UQ14 allow, not hidden in a paint count.
- **Project.** Derived UI, not a project file (UQ3, UQ22). Inputs are the open `Document`s in
  tab order with their cached names, paths and part and net counts, the active index, and the
  active document's count of placed parts whose symbol class is
  `omnia_symbols::SymbolClass::Instrument`, the classification the sheet's instrument drawing
  uses, not the open floating instrument frames (UQ27). The workspace refreshes a cached project
  view on tab-list changes and the relevant `DocumentEvent`s; nothing reads `Doc` per paint.
  Closed designs come from folder reads in the background (UD24, UQ30, U8.4).
  - Groups: one per parent folder, named after the folder, in order of first appearance in the
    tab list; untitled designs share one synthetic group named `Unsaved` (chosen). A folder's
    closed designs follow its open ones (UD24, since U8.4).
  - Rows: a folder row with its count of designs, open and closed; design rows, the active one marked
    with the `accent/mint` dot and selected. Its sheet and parts are Hierarchy's (UD24). The Sheet
    summary card shows "Sheet 1", "schematic", the part, net and instrument
    counts and the file name. "Sheet 1" and "schematic" are UI labels until sheets have names.
    A count that is unavailable is hidden, never shown as a placeholder.
  - Interaction: a design row activates that design through `Workspace::activate`, the tab
    strip's path. Chevrons only expand or collapse. No rename, close, create or drag. The search
    field filters folder and design names and never changes the active design; no match
    shows a quiet empty state. The study's `Revert` footer label is not built.
  - Keyboard and accessibility: `Role::Tree` and `Role::TreeItem` (AccessKit, re-exported by
    the pinned GPUI), `Role::Button` chevrons. The search field and the tree are one UINV12
    stop each (UD24), and row pointer activation moves no focus (UQ14). The search
    field is a UD16 text field and takes focus when clicked.
  - Chosen (U7.3): a folder row's activation (press and release on its label, Enter, Space)
    toggles it like its chevron. A design that becomes active expands its folder. While the
    search text is non-empty, matching rows and their ancestors are drawn expanded whatever
    the chevrons say, and a folder whose own name matches keeps all its designs; the chevrons'
    state returns when the search is cleared, and Esc in the field clears it. The Sheet card
    stays for the active design while a search filters the tree. A design still loading or
    failed supplies no part, net or Instruments count, so its rows and the card
    omit them; the card's File line shows only for a saved design. The project view is built
    only while the Toolbox is open on Project or Hierarchy (a hidden or closed pane adds no work) and the
    pane repaints only when the view changed.
- **Visibility.** The five layers the sheet can back, in the study's groups: Schematic
  (Designators, Values, Net names, Pin numbers) and Canvas (Grid). ERC marks, Probes and Notes
  join when those features draw on the sheet (UQ24); until then their rows and the Overlays
  group are omitted. Each layer is a `Role::CheckBox` with checked state and a UINV12 stop,
  under the visible-layer count and a Restore all button that sets every shown layer on. The
  values are user-level `prefs.ron` preferences (UD14, UQ23). A toggle writes one preference,
  hands the new `LayerVisibility` to every open `SheetCanvas` (canvas-plan.md D5) and repaints
  the shown sheet once; other sheets paint when next shown. Checkbox hover paints the sheet 0
  times.
  - Chosen (U7.2): Restore all is the first stop, then the five checkboxes in display order;
    Restore all stays enabled and does nothing when every layer is on. A toggle is the pane's
    request: the workspace stores it in the `Prefs` global, saves `prefs.ron` and
    `apply_prefs` hands the `LayerVisibility` to every `SheetCanvas`; a change to the stored
    layers from anywhere else reaches the pane the same way. Off labels and the count and
    headings use `text/secondary`, which keeps 4.5:1 on `bg/panel` and on the hovered
    `bg/raised` row (tested); group headings are drawn in capitals without the study's 0.5
    letter-spacing, which GPUI text styles do not offer at the pinned revision. The checkbox is
    drawn inside `panels/visibility.rs`: the one in `approval.rs` is private to that dialog and
    drawn at 16 px, so no `widgets/checkbox.rs` is added.
- **Not document data.** Tabs, the project tree and layer visibility never change a document,
  its undo history, modified or autosave state, ERC or simulation results (UINV16). Collapsing
  the Inspector or closing the Toolbox can carry the draft commit under Hidden focus: an edit
  the user already typed, committed through the Inspector's existing path. A tab switch never
  does (UD24).
- **Selectors.** Tests and goldens address the Toolbox by these `debug_selector` names, beside
  the kept `dock-toolbox` and `inspector` (UD12): `toolbox-panel`, `toolbox-header`,
  `toolbox-close`, `toolbox-tabs` (the tab list), `toolbox-tab-hierarchy`,
  `toolbox-tab-visibility`, `toolbox-tab-project` (each with a `-fill`), `toolbox-pane` (the
  mounted pane), `splitter-inspector`, `toolbox-inspector`, `inspector-header`,
  `inspector-header-designator`, `inspector-collapse`; Hierarchy: `hierarchy-search`,
  `hierarchy-empty`, `hierarchy-scroll`, `hierarchy-tree`, `hierarchy-design-<n>`,
  `hierarchy-chevron-<n>`, `hierarchy-sheet`, `hierarchy-active-dot`; Project: `project-search`, `project-empty`,
  `project-tree`, `project-group-<n>`, `project-design-<n>`, `project-chevron-<n>` (`<n>` the
  0-based row index in display order; rows also have a `-fill`), `project-scroll`,
  `project-summary`, `project-active-dot`; Visibility: `visibility-count`, `visibility-restore-all`,
  `visibility-layer-designators`, `visibility-layer-values`, `visibility-layer-net-names`,
  `visibility-layer-pin-numbers`, `visibility-layer-grid`. A layer UQ24 adds later takes
  `visibility-layer-<name>` in the same form.
- Not in this pass: closed files and directory scans, a project file model, hierarchical sheets
  (UQ3), project editing, ERC mark, probe and note layers, per-document visibility.

### UD23 Two stacked toolbars, no floating dock. DECIDED (UH6, 2026-12-26); built by U8.1

The mockup for UD23 to UD25 is `design/omnia-stacked-bars-agent.html`; open it in a browser.
Its Toolbox tabs, tree, layers, dock toggles, theme and agent controls work; the other buttons,
Ground and the Inspector's collapse among them, are drawn only. Boards: `design/boards/omnia-stacked-bars-gray.png`,
`omnia-stacked-bars-graphite.png`, `omnia-stacked-bars-960.png` and, for mcp-plan.md 11.6.8,
`omnia-agent-preview-kinds.png`. Names, times, counts and the
agent's edit in it are illustrative.

- **Why.** The floating dock covers the bottom of the sheet: in the Wien bridge example it hides
  C1 and R1 at 1440x900. Of its twelve buttons, only Select, Wire, Rotate, Mirror and Probe do
  anything. The toolbar folds the part categories into "Place" below 1408 px, a common width.
- **Replaces** UK3's single row and pill groups, UK4's floating dock (locked 2026-12-07), UK5's
  panel toggles in the tab row, and UD12's toolbar give-way steps. The cost is 23 px of height.
- **Row 1:** file, edit and zoom as in UK3; toggles for the Design Toolbox, Spreadsheet, Results
  and Agent (UD25); then, right-aligned, the analysis picker, run controls and time pill.
- **Row 2:** the twelve part categories, "In use", Browse Components and Create component as in
  UK3; then Select, Wire, Net Label, Global Label, Ground and Probe; then Rotate and Mirror.
- **Nothing folds.** Row 1 needs 937 px and the smallest layout is 948 (960 less a 6 px
  client-decoration inset). The "Place" and "Zoom" overflow buttons and popovers, and their
  constants, are removed. A test holds both rows inside 948 with the analysis picker at least 8
  from the toggles. A new row 1 button does not fit without a new decision.
- **Ground** gets a registry action, `place.ground`, in the Place menu. It arms the place tool
  with the catalog's ground symbol, the path `PlacePart` already uses.
- **Dropped buttons:** Junction, Place part, Text, Pan and Snap grid. None does anything today.
  Net label (`L`) and Global label (`Ctrl+L`) are active in both the Place menu and row 2 of the
  toolbar (Draw group width 180 px). A tool that starts working takes a place in row 2.
- **Registry.** Buttons, tooltips and shortcuts still come from `ACTIONS` (UD3). `DOCK_ITEMS`,
  `DockTool`'s dock use and `chrome/dock.rs` are removed; the active-tool state moves to the
  toolbar. The Results toggle uses the vendored `chart-line` icon.
- **Focus.** Row 1, then row 2, each left to right, then the Toolbox (UINV12). The tab row's
  toggle stops go away.

### UD24 Design Toolbox: bottom tabs, with the Inspector below. DECIDED (UH6, 2026-12-26)

- **Why.** With the Inspector as a tab, reading the tree and editing a part take turns. As its
  own panel it stays visible on every tab.
- **Replaces** the direction A layout locked 2026-12-17 (UD22, UK15): the header, the three top
  tabs, and the Inspector as a tab. UD22's rules for Visibility, view state and accessibility
  roles stay, except where this section says otherwise.
- **Top panel.** `ToolboxTab { Hierarchy, Visibility, Project }`, default Hierarchy, tabs on the
  bottom edge. It is window state and is not saved (UQ25). Ctrl+1 opens and closes both panels.
- **Hierarchy** (new). Open designs in tab order; the active one expands to "Sheet 1" (UQ3), then
  part categories, then parts with their values.
  - Categories are the toolbar's (`PLACE_CATEGORIES`, in that order), so a part is listed where
    it is placed from. A symbol outside them goes under "Other", last. Empty categories are not
    shown. The mockup's "Passives" and "Op-Amps" are illustrative.
  - Parts sort by designator in natural order (R2 before R10), then by the value shown, then by
    symbol name, then by lowest id. (Value and symbol were added in U8.3: parts that share a
    designator, such as grounds and supply rails, would otherwise read in the order they were
    placed; UINV18.)
  - Activating a part selects it through `Workspace::jump_to_part`. The sheet view does not move.
    A selection made on the sheet highlights its row and does not scroll or expand the tree.
  - Search matches design names, designators and values.
- **Visibility** is UD22's pane, unchanged.
- **Project** is UD22's tree without the "Sheet 1" and Instruments rows, which Hierarchy now
  covers. Folder groups, activation, search and the summary card stay. It also lists the closed
  designs in the folders of open designs (UQ30, U8.4).
- **Large sheets.** The Hierarchy is a cached list, rebuilt only when the document's parts
  change and only while it is visible; no paint reads `Doc`. Only visible rows are built (GPUI's
  `uniform_list`, to be read at the pinned revision). A `10k` sheet must stay inside UB2 and UB5.
  Scrolling the list itself may allocate (owner, 2026-12-28; U8.3).
- **One tab stop per tree.** The Hierarchy and Project trees each take one stop: arrows move
  between rows, Enter activates, Left and Right collapse and expand. UD22 makes every row a
  stop, which would put thousands of stops before the sheet.
- **Inspector panel.** `PartInspector`'s body, fields and selectors are unchanged (UD12). Its
  header shows the designator and a collapse button; a splitter sets its height (chosen; not in
  the mockup). It is fed only while the dock is open and the panel is expanded. Collapsing it
  while it holds focus follows UD22's Hidden focus rule. A double-clicked part (`PartActivated`)
  opens the dock, expands the panel and focuses the primary field. Changing tabs above it never
  moves its focus or commits a draft.
- **Focus.** Header, search, tree or pane, bottom tabs, then the Inspector: the order on screen.
- **Questions this settles:** UQ26 no longer applies, because no tab switch is needed.
- **Built by U8.2.** Chosen:
  - A tree's cursor
    row carries the focus ring. It starts on the selected row, follows the active design, moves
    on a click, stops at both ends, and moves to the folder when a collapse hides its row.
  - Short docks (UINV12): the Inspector gives way first, down to its 120 minimum, to keep the
    upper panel 160 high. Each pane scrolls and keeps its focused row in view; Project's summary
    card scrolls with the rows, and under a 96 high pane the search field does too.
  - A collapsed Inspector is not fed, so its header shows no designator.
  - The Inspector's height and state belong to the window and are not saved, as UQ25's tab.
  - GPUI redraws a cached view's nested views with it, so a Toolbox repaint (a tab switch, a row
    hover) also redraws an expanded Inspector. That never reaches `SheetView`.
- **Hierarchy's categories and parts, built by U8.3** (`panels::hierarchy::HierarchyPane`). Chosen:
  - Categories start collapsed; designs and "Sheet 1" start expanded. An empty sheet has no
    chevron. Chevrons are kept per open design and are not saved.
  - A part shows its designator, with its value at the right as the sheet draws it. A part
    without a designator shows its value, or its symbol's name, instead. Instruments are placed
    from their own strip, so they are listed under "Other".
  - The highlight follows the selection when exactly one part is selected, as the Inspector
    does. Otherwise "Sheet 1" is highlighted.
  - A search that matches parts lists only those and opens the rows above them. A search that
    matches only a design's name leaves its rows as the chevrons have them. Counts stay totals.
  - The part list is rebuilt when a part, designator, value, symbol or definition changes, not
    on a move, a wire or a save. It is built on the UI thread: on `10k` it takes a fraction of a
    refresh interval (`docs/measurements/U8.3.md`).

- **Project's closed designs, built by U8.4** (`panels::project_files`). Chosen:
  - Under a folder's open designs, in tab order, come its closed ones in natural name order, in
    `text/secondary`. The folder's count and the search cover both.
  - Listed: `.omnia` files directly inside the folder. Not listed: hidden files (as on Home),
    links that lead out of the folder, and an open design under any other of its names.
  - A folder is read when the tab is shown (also when Home, a hidden window or a too small one
    gives it back) and, while it is, when a design is opened, saved or closed; at most two
    folders at a time. A file added by another program appears at the next
    of these. A folder that cannot be read lists only its open designs, without a message.
  - Activating a closed design opens it as `Open…` does, so a file deleted meanwhile gives that
    dialog (UTC-open-bad), and its row goes. The second click of a double click is
    ignored when the first one moved another row under the pointer.
  - Only the rows near those in view are built, so a folder of thousands of designs scrolls like
    a small one. There is no limit on how many are listed.

### UD25 Agent dock. DECIDED (UH6 and HA6, 2026-12-26)

Built by U8.5, except the request card and the approval headings' icon (A6.3).

- **Why.** An agent can attach to the running app (mcp-plan.md 11.6), but nothing in the window
  shows that one is connected, what it did, or how to connect one.
- **What it is.** A right dock that shows an attached agent, what it is waiting for and what it
  has done. It is not a chat: requests are still typed in the agent's own client. The mockup's
  third state shows where a message box could go later; it is not part of this decision.
- **Ownership.** `panels::agent::AgentPanel` draws a view model that `AgentHost` provides.
  Sessions, the log and approvals are mcp-plan.md 11.6.7; the panel holds no agent state.
- **Toggle.** `view.agent`, "Agent", Ctrl+4, in the View menu and row 1, closed by default. The
  toggle carries a badge with the number of requests waiting, whether the panel is open or not.
- **Icon.** Omnia's own `ui/agent.svg`, from `design/agent-icon.svg`: 24 x 24 viewBox, 1.35 px at
  18 px. It is used on the toggle and replaces `cpu` on Tier 1 approval headings, where `cpu`
  resembles the MCU category button.
- **No agent.** The panel shows how to connect: the command to add to an MCP client, with a copy
  button. The command shows the full path of the `omnia` beside the running app, quoted for the
  platform's shell. That names the `omnia` shipped with this app, and works where no package put
  one on the PATH (the Windows installer does). The mockup's short `omnia mcp --attach` is only
  right when `omnia` is on the PATH. It is for the client's settings or as the argument of
  its own "add server" command, not to run by itself: PowerShell would need `&` before a quoted
  path. A client with separate fields takes the path and `mcp --attach` apart, without the quotes.
  In PowerShell a path that holds a `$` needs single quotes instead.
- **Attached.** One block per session with its name, state and Disconnect; the session's
  "Approve undoable edits for this session" checkbox, always visible; the request card; then
  Activity, newest first.
- **Small windows.** When the Toolbox, the Agent dock and a 480 px sheet do not fit, the one
  opened last is shown and the other gives way. As with every dock, giving way keeps the user's
  choice, and the other returns when there is room. At 960 px they take turns; with the Toolbox
  at 260 both fit from 1126 px.
- **Not document data.** Opening, closing or scrolling the panel changes no document (UINV16's
  rule), and nothing in it is written to disk.
- **Focus.** After the sheet and instrument frames, before the instruments strip. A new request
  never takes focus; it is announced to assistive technology as a status.
- **Chosen in U8.5.** A toggle stays checked while its dock gives way, because it shows the user's
  choice; pressing it then brings that dock forward instead of closing it. Activating a part whose
  Toolbox gave way brings the Toolbox forward. With no `omnia` beside the app the panel says so
  instead of showing a command that cannot run. Until A6.3 the setup text says every edit waits for
  approval, without saying where. An entry that names no design shows the client instead. Undo
  first shows the design's tab, then checks the entry again; if it is no longer the last change, a
  toast says nothing was undone. The second press of a double-click on Disconnect or Undo does
  nothing, so it cannot act on the row that moved under the pointer. The state line has the status
  role but is not a live region, which GPUI's stock elements cannot set, so a screen reader may
  not read a new request out by itself. No chrome button offers a press to assistive technology
  yet; that needs its own task (see the U8.5 re-check in the log).

### UD26 Saved project folders on Home. DECIDED (owner, 2026-12-27)

- **A project is a saved folder.** There is no project file and no `.omnia` change (UQ3 stands).
  `projects.ron` (UD10) holds absolute folder paths in the order they were added. Loading it reads
  no listed folder, so an absent drive cannot delay launch (UB1).
- **Contents come from a scan** of the folder and its subfolders (UQ33), within UK19's limits.
  Hidden files and folders are skipped (a leading dot, or the Windows attribute) and symlinked
  folders are not followed. The scan goes level by level, each folder in name order, so a limit
  (counted after a folder's names are listed whole) leaves out the deepest designs and never depends on the system's order. Designs sort by path relative
  to the project, and a design in a subfolder shows that subfolder. Reaching a limit, or a
  subfolder that cannot be read, is shown as "N+ sheets", never as an exact count.
- **Scans run on the background executor**, when Home is shown or refreshed and when a project is
  added. There is no watcher or timer (UB4). Cards appear at once and counts follow. Each
  folder has at most one scan running; a refresh meanwhile scans it again afterwards, so an older
  result never lands last. UK20 limits how many run together, because a dead network drive can hold
  each one until the system gives up.
- **Two groups.** Saved projects first. Then "Recent folders": parent folders of recent files that
  are neither saved nor inside a saved project, each with "Add to projects". Opening or saving a
  design never saves its folder (UQ34). A recent folder is not scanned: its count and its view are
  its recent designs, as before. With no saved project the
  "Recent folders" heading is left out.
- **Project view.** A saved project opens under Projects with its sheet count, search, Grid and
  List, and "All projects". `Recent | Examples` is not shown there. Recovery copies of its designs
  come first. Only the drawn designs are read (UK20).
- **Previews.** Recent files use their stored summary. Other designs are read in the background
  only once their project is opened, one at a time, and kept in memory by path and modified time
  until it is left. An unreadable
  design keeps its card, without artwork.
- **Add folder…** uses the native picker (UG4). Whether the choice is an already saved folder under
  another name (`files::paths_match`) is decided off the UI thread; if so, a toast names the saved
  one. Leaving saved folders out of "Recent folders" compares real paths too, also resolved in the
  background, so another name for a saved folder can show there briefly after launch. With no
  picker the error dialog opens, or a toast if another dialog is open (UD11). **New project** (Ctrl+Shift+N)
  asks for a name and a location and creates the folder; an existing name is an error, never
  reused. A new design started from a project offers that folder in Save As.
- **The New project dialog** (U9.4; no mockup exists, for the owner to look at in UH8) has Name,
  Location with Browse… (UG4), Cancel and Create. Location starts as the folder holding the project
  added last, else the user's Documents or home folder. Only the project's folder is created, never
  a missing location. Names are refused by the same rules on every system, so a project can be
  copied between them: a dot at either end, `/ \ : * ? " < > |`, control characters and Windows
  device names. An error is shown in the dialog, which stays open. Cancelling stops a
  creation that has not started; a folder already made stays on disk, because Omnia never deletes
  one here. The project is listed as soon as its folder exists; whether it is a saved project under
  another name is checked afterwards. Afterwards the new project is shown on Home, also
  when the dialog was opened from the workspace, and open designs stay open.
- **"Started from a project"** means a new design made on Home while a saved project is open there.
  One made in the workspace has no project folder, and a recovered untitled design loses its own.
  The folder is offered without checking that it still exists, as Save As does for a saved design's
  own folder; the native picker then opens elsewhere.
- **Remove from projects**, in the project's view, forgets the path and touches no file.
  A folder that cannot be found keeps its card, marked "Folder not found"; one without permission
  says "Folder can't be read".
- **An unreadable `projects.ron`**, including one with any invalid entry, starts an empty list and a toast (UD11). Because the list cannot
  be rebuilt, the first save after that keeps the old file as `projects.ron.bad`, replacing an
  earlier one.
- **Saving** runs in the background after each change. An older write never replaces a newer one,
  and quitting waits for a change not yet on disk. A failed save shows a toast, keeps the list in
  memory, and is tried again at the next change or on quitting.
- The Toolbox's Project tab is separate: it follows open designs and, by UQ30, does not scan
  subfolders.

## 7. Invariants

Each has a test; the task that adds it is in brackets.

| ID | Rule |
| --- | --- |
| UINV1 | `omnia-app` contains no colour literal: no hex colour and no call to `rgb`, `rgba` or `hsla` in `crates/omnia-app/src` (INV6 extended to the shell). [U1.1] |
| UINV2 | A shell-only change does not notify `SheetView`: menu open, hover and close; toolbar and tab-strip hover; `CommandState` flips; status message, hint and readout updates; toasts; instrument frame open, drag, raise and close. A dock resize paints the sheet at most once per frame. GPUI's own input-modality refresh (UG17) is not a shell notification: it may paint the sheet at most once per switch between mouse and keyboard input (UQ15), and tests count those paints separately from the zero above. [U1.7, U4.1] |
| UINV3 | Every registry action appears in a menu, and every action reachable by mouse has a menu path or a binding. [U1.4] |
| UINV4 | No two bindings share a keystroke in key contexts that can be active together. A letter, digit or Space without a modifier is bound only in `Sheet`, `Dialog` and `TextField`. `Menu` is not a focused context after UQ14 (UD3), so it is not an allowed context here. [U1.4] |
| UINV5 | Invoking a disabled action changes nothing: document revision, files on disk, documents open and `CommandState` are unchanged. Menus and toolbar show exactly `enabled(state)`. [U1.4, U2.5] |
| UINV6 | A document is shown modified exactly when its history cursor differs from its saved cursor; the tab dot, title and `CommandState` agree in the same frame. [U2.1, U2.2] |
| UINV7 | No path loses work silently: closing or quitting with a modified document always passes through the unsaved-changes dialog; Cancel changes nothing; a failed save neither marks the document saved nor alters the existing file. [U2.3, U2.4] |
| UINV8 | Switching tabs, any number of times, leaves each document's camera, selection, tool, undo and redo depth and history cursor unchanged. [U2.2] |
| UINV9 | No repeating timer or animation-frame request exists while nothing changes. The autosave timer exists only while a document has unsaved, un-autosaved changes; the toast timer only while a toast is shown. [U2.7, U1.10] |
| UINV10 | Shell files are deterministic: `prefs.ron`, `recent.ron`, `projects.ron` and `window.ron` round-trip byte for byte, and the same state writes the same bytes. [U2.6, U9.1] |
| UINV11 | Contrast in both themes: each text-on-background pair the shell uses is ≥ 4.5:1 and each meaningful icon or indicator is ≥ 3:1, computed from `omnia-theme` tokens over the list of pairs the shell declares. [U3.6] |
| UINV12 | Focus order is defined and visible: Tab and Shift+Tab cycle menu bar, toolbar row 1 then row 2, the open Toolbox (close button, search field, tree or pane, bottom tabs, then the Inspector's collapse button and fields; a tree is one stop, and the focused row is scrolled into view; UD24, U8.2), sheet, instrument frames, the open Agent dock (close button, then each session's Disconnect and checkbox or the setup's Copy, then each Undo; U8.5), strip, tabs, status bar, the ERC indicator (U6.2), and every stop stays reachable by Tab; Esc closes the topmost layer (menu, popover, dialog, instrument frame) and returns the key target to where it was before that layer opened (UQ14), and, when keyboard traversal had moved real GPUI focus into a frame or dialog, also returns GPUI focus to the sheet. [U4.5] |
| UINV13 | While a dialog is open, no action outside its context runs and no mouse event reaches what is beneath. [U2.4] |
| UINV14 | The shell edits documents only through `SheetCanvas` methods, or `Doc::undo` and `Doc::redo` before U5.1: `omnia-app` outside its tests never calls `Doc::apply` (INV4 holds unchanged). One exception (owner decision 2026-12-07, A4.2): `AppDocHost`'s `DocHost::apply` in `agent_host.rs` makes exactly one call, reached only through `omnia-agent`, which gates it (AINV1, AINV13, AD4; mcp-plan.md 11.6.1). [U2.5, A4.2] |
| UINV15 | Only the active one of the Toolbox's Hierarchy, Visibility and Project panes is mounted: a hidden pane renders 0 times, exposes no focus stop or accessibility node, and holds no GPUI focus (UD22). A collapsed Inspector renders only its header, whose button is its one stop (UD24). [U7.1, U8.2] |
| UINV16 | Toolbox view state is not document data: switching Toolbox tabs, expanding, collapsing or searching the Project tree, and toggling or restoring layers change no document's revision, history cursor, modified state or autosave state, nor its ERC or simulation results, and write nothing to `.omnia` (UD22). A tab switch never commits an Inspector draft (UD24); collapsing the Inspector or closing the Toolbox does, as one ordinary edit and undo step (UD22 Hidden focus, UD12). [U7.1, U7.2, U7.3, U8.2] |

Approved with UD23 to UD25 at UH6; each is in force once the task named in it lands. UD24's
changes to UINV12, UINV15 and UINV16 are made (U8.2), as are UINV12's for the toolbar rows (U8.1)
and the Agent dock (U8.5).

| ID | Rule |
| --- | --- |
| UINV17 | Every toolbar control is drawn at every supported size: at a laid-out width of 948 both rows fit, no two controls overlap, and none is replaced by an overflow button. [U8.1] |
| UINV18 | The Hierarchy lists exactly the active document's parts, each once, in an order that does not depend on insertion or hash-map order. [U8.3] |
| UINV19 | The Agent dock's own updates (a log entry, a badge change, a session attaching or leaving, hover) paint `SheetView` 0 times. Opening or closing it is a dock resize (UB3). [U8.5] |
| UINV20 | Neighbouring controls never look joined: for any two adjacent toolbar buttons, Toolbox tabs or tree rows, with one selected and the other hovered, the drawn fills are at least 2 px apart, and there is no gap in what can be clicked between two buttons of a group or two rows. [U8.1, U8.2, U8.3] |
| UINV21 | A project scan is deterministic and harmless: the same files give the same list whatever order the system returns them in, a stale scan never replaces a newer one, and scanning, adding or removing a project changes no file in the folder. [U9.2, U9.3] |

## 8. Scenarios

Each scenario is a test with this expected result. "Headless" means a simulated-input test that
runs in CI; "golden" means a Windows golden; "bench" means a reference-machine run.

| ID | Steps | Expected |
| --- | --- | --- |
| UTC-new | Ctrl+N twice | Tabs "Untitled 1", "Untitled 2", second active, neither modified; title "Untitled 2 — Omnia". Headless. |
| UTC-open | Ctrl+O, pick `a.omnia` (100 parts) | A loading tab appears in the same frame; then the sheet shows, status counts read "100 parts · …", `a.omnia` heads Recent. Headless. |
| UTC-open-twice | Open `a.omnia`, open it again | One tab; it becomes active. Headless. |
| UTC-open-bad | Open a file with `version:5`; then a truncated file; then a missing recent entry | Each: no tab remains; an error dialog names the file and the reason; for the missing entry the dialog offers "Remove from Recent". Headless. |
| UTC-open-drop | Drop two `.omnia` files and one `.txt` on the window | Two tabs open; one dialog lists the `.txt` as not an Omnia file. Headless. |
| UTC-save-untitled | Edit an untitled document, Ctrl+S, pick `b` | File `b.omnia` written; tab "b", not modified; status "Saved b.omnia". Headless. |
| UTC-save-cancel | Edit an untitled document, Ctrl+S, cancel the picker | Nothing written; still modified; no dialog. Headless. |
| UTC-save-fail | Save to a read-only directory, and over a read-only existing file | Error dialog with Retry, Save As, Cancel; still modified; the existing file's bytes unchanged; no temp file left. Headless. |
| UTC-saved-point | Open, apply A, save, apply B, undo | Not modified. Undo again: modified. Redo: not modified. Headless (after U2.1). |
| UTC-branch | Open, apply A, save, undo, apply B, undo | Modified (the save point's branch was discarded). Headless (after U2.1). |
| UTC-close-dirty | Modify, Ctrl+W, then Cancel / Don't Save / Save | Cancel: tab stays, modified. Don't Save: tab closes, file unchanged. Save: file written, tab closes. Headless. |
| UTC-quit-dirty | Two modified tabs (one untitled), Ctrl+Q, Save All, cancel the picker | Quit stops; both tabs open; the titled one saved, the untitled still modified. Headless. |
| UTC-close-window | One modified tab, window close request | `on_window_should_close` returns false; the dialog shows; Don't Save closes the window and quits. Headless. |
| UTC-recovery | Modify, wait for autosave (timer driven), drop the app without quitting, relaunch | Home shows a Recovered card; Restore opens it modified with the edit present and bound to the original path; Discard deletes both recovery files. Headless with the test clock. |
| UTC-recent | Open 25 different files | `recent.ron` holds 20, newest first; reopening the third restores its camera. Headless. |
| UTC-tabs | Two documents: pan, zoom and select in A; switch to B and back ten times | A's camera, selection, undo depth and cursor equal their values before. Headless; UB6 bench. |
| UTC-menu-keys | F10, Right ×2, Down, Enter on View > Zoom In | View opened by keyboard; Zoom In ran once; GPUI focus stays on the sheet throughout; `SheetView` paints once for the zoom plus at most one modality paint (UQ15): a fresh window starts in mouse modality at the pinned GPUI, so F10 is one switch; 0 modality paints if setup establishes keyboard modality before measurement, and `MenuBar` renders for each move. Headless. |
| UTC-menu-mouse | Hover across all nine menu labels with a menu open, then Esc | Each opens in the next frame; shell-caused sheet paints 0, plus at most one modality paint at the Esc (UQ15). Headless; UB2/UB3 bench. |
| UTC-disabled | With no selection, invoke Delete, Cut, Copy by key, menu and toolbar | Nothing changes (UINV5); items shown disabled. Headless. |
| UTC-type-r | Open the threshold field in Preferences, type "R" and "Ctrl+Z"; with the key target `Sheet`, move in the field with the arrows and press Enter and Esc; then open a menu or popover and, with the field still focused, press the arrows, Enter and Esc again | The field receives the text; no rotate, no document undo. With the key target `Sheet` the arrows, Enter and Esc keep their text-field editing meaning; while a menu or popover is the key target the same keys yield to that overlay instead (UD3, UQ14). Headless. |
| UTC-dock | Ctrl+1, Ctrl+2, Ctrl+3, drag the bottom splitter 100 px over 20 frames | Each toggle drawn next frame; the drag paints the sheet ≤ once per frame; sheet never below 320x240. Headless; bench. |
| UTC-small | Resize to 960x600 at 1.0 and 1.5 | Both toolbar rows show every control (UINV17); tabs scroll; nothing overlaps (`debug_bounds`). Headless; golden. |
| UTC-theme | Switch Graphite → Gray → Match system with the system dark | Every view re-renders once per switch; each open sheet repaints once; the golden equals a fresh start in that theme. Headless; golden; UB7 bench. |
| UTC-scale | Shell at 1.25, change to 1.5 | Image equals a fresh window at 1.5. Golden (with T7.4 for the sheet). |
| UTC-instrument | Open two instruments, drag one 200 px over 30 frames, click the other, Esc | Clicked frame on top and the key target; Esc makes the sheet the key target; GPUI focus stays on the sheet; sheet paints 0 throughout apart from the one modality-switch paint at Esc after the click (UQ15), counted separately. Headless; bench. |
| UTC-toast | Make `prefs.ron` unreadable, launch | Defaults in use; one toast; it expires after 8 s; afterwards no timer exists. Headless. |
| UTC-first-boot | No `prefs.ron`, launch, press Enter | First boot shows; Enter writes `prefs.ron` with defaults and opens Home. Headless. |
| UTC-wiring-prefs | Set follow threshold to 3 in Preferences, restart | The value is in `prefs.ron`; each canvas reports 3; a threshold of 0 in the file is rejected with a toast and the default used. Headless. |
| UTC-idle | Shell, two documents (one modified), fixed readout | 0 frames and 0 renders over 10 s. Bench (UB4). |
| UTC-toolbox-tabs | Ctrl+1; click Visibility, then Project, hovering across the header and tabs; Ctrl+1 twice; click the close button | The dock opens on Hierarchy with the Inspector expanded below. Each click shows only that pane in the next frame, moves no GPUI focus and paints `SheetView` 0 times; hidden panes render 0 times (UINV15). Ctrl+1 twice closes and reopens both panels on Project; the close button closes them too. Each dock toggle paints the sheet at most once per frame (UB3). Headless. |
| UTC-toolbox-activate | With the Inspector collapsed and the Toolbox on Project, click a resistor; double-click it; type a valid resistance and collapse the Inspector; repeat with an invalid value | The click selects without expanding the Inspector, which is not fed. The double-click expands it and focuses the primary field (UD12); the tab stays. Collapsing commits the valid draft as one undo step, drops the invalid one with the document unchanged, and moves focus to the collapse button; no hidden field keeps focus (UINV15). Headless. |
| UTC-layer-visibility | Two documents open; turn each layer off in turn on the active one, then Restore all; switch tabs; restart | Each toggle paints the active sheet once and the other sheet 0 times; hidden text is neither drawn nor hit and the part stays selectable; revision, modified state, undo depth and simulation results unchanged (UINV16). The other document shows the same layers when activated. `prefs.ron` holds the flags, round-trips byte for byte, and a file without the block loads with every layer on (UINV10). Headless. |
| UTC-project-tree | Open `a/x.omnia`, `b/y.omnia`, `a/z.omnia` and an untitled document; on Project activate `y` by its row; search "z"; clear it; close `x` | Groups `a` (x, z), `b` (y), `Unsaved` (Untitled 1), in that order. Activating `y` gives the same active tab, title and status as a tab-strip click. The search shows only `a` and `z` with the active design unchanged; an unmatched search shows the empty state. Closing `x` removes its row. Row hover, expand and search paint `SheetView` 0 times. Headless. |

Approved with UD23 to UD25 at UH6. U8.1 updated UTC-small, and U8.2 the Toolbox scenarios.

| ID | Steps | Expected |
| --- | --- | --- |
| UTC-bars-fit | Resize the window from 1440x900 to 960x600, at 1.0 and 1.5 | Both rows show every control at each size; no overflow button exists; nothing overlaps (`debug_bounds`). Headless; golden. |
| UTC-ground | Click Ground in row 2, then click the sheet | A ground part is placed as one undo step, the same command as Sources > Ground. The button is disabled with no document. Headless. |
| UTC-hierarchy | Open a sheet with R1, R2, R10, C1 and a ground; expand every category; activate R2; delete R1 on the sheet; undo | Categories follow the toolbar order; resistors read R1, R2, R10; activating selects R2 and the camera is unchanged; the row goes and returns with undo, and counts follow. Row hover and expand paint `SheetView` 0 times. Headless. |
| UTC-inspector-panel | Select a resistor, type a valid value without Enter, switch Hierarchy to Visibility; then collapse the Inspector; double-click another part | The tab switch leaves the draft and its focus alone. Collapsing commits it as one undo step and moves focus to the collapse button. The double-click expands the panel and focuses the primary field. Headless. |
| UTC-agent-dock | At 960x600 with the Toolbox open, press Ctrl+4, then Ctrl+1, then widen the window to 1440 | The Agent dock replaces the Toolbox, then the Toolbox replaces it, then both show. The sheet is never narrower than 480 beside the Agent dock. Headless. |
| UTC-agent-setup | Open the Agent dock with no session; press Copy | The clipboard holds a command whose program is an existing file beside the running app, quoted when its path has spaces. Headless. |
| UTC-projects | Save a folder holding 25 designs, 5 of them in a subfolder; open 20 designs elsewhere; restart; rename the folder; remove the project | The card says 25 sheets throughout, including after its designs leave recents. Once renamed it stays, marked "Folder not found". Removing it changes no file. Headless. [U9.2, U9.3] |

## 9. Spikes

Each is small, runs before the work it de-risks, and writes `docs/measurements/U0.x.md`. Spikes
on Orion follow section 2.1 when they time something. All five spikes are complete; full summary
in [docs/measurements/U0-results.md](../measurements/U0-results.md).

| ID | Question | Method | Decides | Outcome |
| --- | --- | --- | --- | --- |
| US1 | Client-drawn chrome. Windows: do drag, double-click, snap layouts and the three buttons work through `window_control_area`? Orion (KDE, Wayland): is `Client` granted; do `start_window_move` and `start_window_resize` work; what inset and shadow are needed? | A bare window with the 36 px bar and resize edges on both machines; the owner tries each gesture once. | UD1's Linux half; if `Client` is refused, the fallback in UD1. | **Pass** (`U0.3`, `UH1` signed 2026-11-29). Orion granted `Client` with live `Tiling` flags; 6 px resize border, move, unmaximize, snaps, min/max, menu and close all passed; Windows native `Server` gestures passed. `UD1` Linux half set to `DECIDED` (keep 36 px bar, 6 px inset, no added shadow). |
| US2 | Does a `deferred` popover inside a `.cached()` view replay and occlude correctly, and does opening it leave the sheet's paint count at 0? | `MenuBar` prototype over the `empty` sheet with paint counters; hover across labels for 300 frames. | Where popovers live (UD2). | **Confirmed** (`U0.4`, 2026-11-17, Windows non-reference). `sheet_paints = 0` over 300 hover frames; `deferred(anchored()...occlude())` replayed without re-render/re-prepaint and occluded sheet input. Popovers stay in `.cached()` `MenuBar` (no move to `ModalLayer`). |
| US3 | What does our code allocate when a cached view with one custom child element re-renders, and does `Readout` paint without allocation once warm? | Counting allocator scope around render and paint of the status bar during the `pan` script. | UD18's design; UB5 feasibility. | **Confirmed with sibling layout** (`U0.4`, 2026-11-17, Windows non-reference). `0` `ours` allocs/frame across subscribe/render/layout/prepaint/paint; no shared-cell fallback needed. Place `Readouts` as a **sibling** `.cached()` view of `StatusBar` so `status_bar_renders = 0`. |
| US4 | `Doc::save` into memory and `Doc::load` at `1k` and `10k` on Orion; size of the file. | Criterion bench in `omnia-bench` over T2.4's generator. | Whether UB10 holds with UI-thread serialisation, or `omnia-doc` needs a snapshot (D8's `DocSnapshot`). | **Pass** (`U0.5`, 2026-11-23, Orion §2.1). `save_10k` (`4,934,135 B`) median p99 `27.314 ms` < `33.3 ms` (`UB10` met); `load_10k` `111.379 ms` stays on background executor (`UD7`). No `DocSnapshot` request needed. |
| US5 | Does `render_to_image` capture deferred layers and the client title bar on Windows? | Golden of a window with an open menu. | Whether shell goldens cover menus and dialogs or need a separate in-tree render. | **Pass** (`U0.3`, 2026-11-17, Windows non-reference, 125%). Captured 36 px bar, controls and open deferred File menu. Capture via window handle without leasing the root entity (`U1.9`). |

## 10. Crates and APIs

All shell code is in `crates/omnia-app`. No new crate: the shell has one consumer, and the canvas
must not depend on it.

```
crates/omnia-app/src/
  main.rs              args: [--frames N] [--home] [paths…] | --version | --help        (U2.3; release)
  lib.rs               open_app, fonts, assets, globals                              (U1.1)
  theme.rs             ActiveTheme, ThemeChoice, color(), observe system appearance  (U1.1, U3.2)
  assets.rs            AssetSource over embedded Tabler icons                        (U1.2)
  actions.rs           actions!, ActionSpec, ACTIONS, CommandState                   (U1.4)
  keymap.rs            default bindings (shell + canvas), conflict test              (U1.4)
  shell.rs             Shell root, Screen, ModalLayer                                (U1.7)
  workspace.rs         Workspace, layout, docks, action handlers                     (U1.7, U2.2)
  document.rs          Document, DocumentEvent, dirty tracking                       (U2.2)
  files.rs             open/save tasks (uses persist::write_atomic), FileError         (U2.3)
  persist.rs           directories, write_atomic, Prefs, RecentFiles, WindowState    (U2.6)
  recovery.rs          autosave timer, recovery files                                (U2.7)
  key_target.rs        KeyTargetRouter, KeyTarget, Nav routing (UD3, UQ14)            (U1.5, U4.5)
  chrome/mod.rs        tab_order constants and sheet-focus helper                    (U4.5)
  chrome/title_bar.rs  TitleBar (bare Home row), window controls                     (U1.5, 0.1)
  chrome/menu_bar.rs   MenuBar, menu popover, keyboard navigation                    (U1.5)
  chrome/toolbar.rs    Toolbar: two rows, active tool                                (U1.6, U8.1)
  chrome/tab_strip.rs  TabStrip, scrolling                                           (U1.7, U4.3)
  status_bar.rs        StatusBar (T1.5's file, extended), hint dropping              (U1.8, U4.3)
  readout.rs           Readout element, Readouts, slot dropping                      (U1.8, U4.3)
  dialogs/             unsaved.rs, error.rs, prefs.rs, shortcuts.rs, about.rs,       (U2.4, U3.3)
                       new_project.rs                                                (U9.4)
  toast.rs             ToastLayer                                                    (U2.4)
  instruments/         strip.rs, layer.rs (InstrumentLayer, FloatingFrame)           (U1.7, U4.1)
  panels/              mod.rs: DockLayout (UK11 arithmetic), Panel, StubPanel        (U1.7, U4.3)
                       inspector.rs: PartInspector (UD12); toolbox.rs: ToolboxPanel,
                       ToolboxTab (U7.1, U8.2); visibility.rs (U7.2); project.rs:
                       ProjectPane, TreeKind (U7.3, U8.2); reveal.rs: focused row
                       in view (U8.2); agent.rs: AgentPanel (U8.5)
  parts/picker.rs      place-strip popovers, "In use" picker                         (U4.2)
  home/                mod.rs, sidebar.rs, cards.rs, plugins.rs, preview.rs          (U3.4, U4.6)
                       projects.rs (scan, saved projects)                            (U9.2)
  first_boot.rs        FirstBootScreen                                               (U3.5)
  widgets/             brand.rs, button.rs, icon.rs, popover.rs, splitter.rs, tooltip.rs,
                       text_field.rs                                                 (U1.3, U3.1)
crates/omnia-app/tests/  shell_*.rs: UTC tests (headless), golden_shell.rs (Windows),
                         small_sizes_golden.rs: 960x600 goldens (Windows, U4.3)
crates/omnia-bench/src/ui.rs   `bench ui`, `--shell` for idle (U2.8), start/run (U1.10)
xtask/src/golden.rs, tests/golden/shell/   golden harness and shell PNGs              (U1.9)
```

Signatures are a sketch: names and shapes to build toward, not a frozen interface.

```rust
// ---- theme.rs ----
pub enum ThemeChoice { Graphite, Gray, System }
impl ThemeChoice {
    pub const fn resolve(self) -> &'static omnia_theme::Theme;          // no window: System is Graphite
    pub const fn resolve_in(self, appearance: gpui::WindowAppearance) -> &'static omnia_theme::Theme;
}
pub const fn theme_for_appearance(appearance: gpui::WindowAppearance) -> &'static omnia_theme::Theme;
pub struct ActiveTheme { pub theme: &'static omnia_theme::Theme, pub choice: ThemeChoice }
impl gpui::Global for ActiveTheme {}
impl ActiveTheme {
    pub const fn new(choice: ThemeChoice) -> Self;
    pub const fn in_appearance(choice: ThemeChoice, appearance: gpui::WindowAppearance) -> Self;
    pub fn install(cx: &mut gpui::App);
}
pub fn set_choice(choice: ThemeChoice, cx: &mut gpui::App);                       // U3.2
pub fn follow_appearance(appearance: gpui::WindowAppearance, cx: &mut gpui::App); // U3.2, UG12
pub fn color(c: omnia_theme::Rgba) -> gpui::Hsla;          // the only token-to-GPUI conversion
pub fn theme(cx: &gpui::App) -> &'static omnia_theme::Theme;

// ---- actions.rs ----
gpui::actions!(omnia, [NewDocument, NewProject, Open, Save, SaveAs, CloseTab, Quit, ShowHome, Preferences,
    Undo, Redo, Cut, Copy, Paste, Delete, SelectAll, ZoomIn, ZoomOut, ZoomArea, ZoomFit,
    ToggleFullScreen, ToggleToolbox, ToggleSpreadsheet, ToggleResults, ToggleAgent, NextTab, PreviousTab,
    RunSimulation, PauseSimulation, StopSimulation, ShowShortcuts, About, FocusMenuBar,
    SelectTool,                            // SelectTool: Place > Select, V in Sheet (0.1 pass, UD23)
    PlaceGround]);                         // PlaceGround: Place > Ground (U8.1, UD23)
#[derive(Clone, PartialEq, gpui::Action)] pub struct OpenRecent { pub index: usize }
#[derive(Clone, PartialEq, gpui::Action)] pub struct SetTheme { pub choice: ThemeChoice }
#[derive(Clone, PartialEq, gpui::Action)] pub struct ToggleInstrument { pub kind: InstrumentKind }
#[derive(Clone, PartialEq, gpui::Action)] pub struct PlacePart { pub symbol: omnia_symbols::SymbolId }

pub enum KeyContext { Shell, Workspace, Sheet, Panel, Dialog, Home, FirstBoot, TextField } // Menu/Instrument removed by U1.5 (UQ14, UD3)
pub struct Binding { pub keys: &'static str, pub context: KeyContext }
pub enum MenuPlace { None, At { menu: TopMenu, group: u8, order: u8 } }
pub struct ActionSpec {
    pub id: &'static str,                                   // stable, e.g. "file.save"
    pub label: &'static str,
    pub icon: Option<&'static str>,                         // Tabler name
    pub menu: MenuPlace,
    pub bindings: &'static [Binding],
    pub build: fn() -> Box<dyn gpui::Action>,
    pub enabled: fn(&CommandState) -> bool,
    pub checked: fn(&CommandState) -> bool,
}
pub static ACTIONS: &[ActionSpec];

#[derive(Clone, Copy, PartialEq, Default)]
pub struct CommandState {
    pub screen: ScreenKind, pub has_document: bool, pub loading: bool,
    pub modified: bool, pub untitled: bool, pub can_undo: bool, pub can_redo: bool,
    pub has_selection: bool, pub has_clip: bool, pub canvas_edits: CanvasEdits,
    pub toolbox: bool, pub spreadsheet: bool, pub results: bool, pub full_screen: bool,
    pub agent: bool, pub agent_waiting: usize,      // the Agent dock's toggle and badge (U8.5)
    pub sim: SimState, pub theme: ThemeChoice,
    pub agent_auto_approve: bool,                   // any agent session; fed by Shell (mcp-plan.md A4.6)
}
pub struct CanvasEdits { pub undo: bool, pub delete: bool, pub clipboard: bool, pub place: bool }
                                                    // which canvas methods exist yet (U5.x flips)
pub enum SimState { Unavailable, Idle, Running, Paused, Failed }

// ---- keymap.rs ----
pub fn default_bindings() -> Vec<gpui::KeyBinding>;        // each ACTIONS binding once, the canvas tool
                                                           // actions' R, X, Y, W included (UD3), plus the
                                                           // Nav* and FocusMenuBar bindings UD3 keeps beside
                                                           // them; nothing from omnia_canvas::keymap
pub fn conflicts(bindings: &[gpui::KeyBinding]) -> Vec<(String, String, String)>; // UINV4
gpui::actions!(omnia, [NavUp, NavDown, NavLeft, NavRight, NavConfirm, NavCancel, NavNext, NavPrev]);
#[derive(Clone, PartialEq, gpui::Action)] pub struct OpenMenu { pub menu: TopMenu } // Alt+letter (UD2)
pub const NAV_KEYS: [&str; 8];          // up down left right enter escape tab shift-tab, in Shell

// ---- key_target.rs (U1.5) ----
pub enum KeyTarget { Sheet, Menu, Popover(PopoverId), Instrument(InstrumentId) }
pub enum Nav { Up, Down, Left, Right, Confirm, Cancel, Next, Prev }
pub type NavHandler = Rc<dyn Fn(Nav, &mut Window, &mut App)>;
impl KeyTargetRouter {                   // a plain entity; changing the target notifies nothing
    pub fn install(window: &mut Window, cx: &mut App) -> Entity<Self>;   // one per window
    pub fn for_window(window: &Window, cx: &App) -> Option<Entity<Self>>;
    pub fn overlay_active(window: &Window, cx: &App) -> bool;            // Menu/Popover active; TextField yields keys
    pub fn target(&self) -> KeyTarget;
    pub fn open(&mut self, target: KeyTarget, owner: impl Into<AnyWeakEntity>,
                handler: NavHandler);    // overlays stack; a dropped owner's layer is skipped
    pub fn close(&mut self, target: KeyTarget) -> bool;
    pub fn close_instruments(&mut self) -> bool;
    pub fn set_sheet_cancel(&mut self, hook: impl Fn(&mut Window, &mut App) + 'static); // T5.2
    pub fn set_sheet_focus(&mut self, handle: &FocusHandle);               // U4.5
    pub fn clear_sheet_focus(&mut self);
    pub fn set_sheet_focus_for_window(window: &Window, handle: &FocusHandle, cx: &mut App);
    pub fn sheet_focus(&self) -> Option<FocusHandle>;
    pub fn focus_sheet(window: &mut Window, cx: &mut App) -> bool;
    pub fn attach(router: &Entity<Self>, root: Div) -> Div;              // capture + bubble Nav*
}

// ---- document.rs ----
pub struct Document { /* doc: Entity<Doc>, canvas: Entity<SheetCanvas>, path: Option<PathBuf>,
                         name: SharedString, saved: HistoryMark, state: DocState */ }
pub enum DocState { Loading, Ready, Saving, Failed }
pub enum HistoryMark { Cursor(u64), Unsaved }
pub enum DocumentEvent {
    Modified(bool), HistoryChanged { can_undo: bool, can_redo: bool },
    CountsChanged { parts: usize, nets: usize }, SelectionChanged(bool),
    Changed, Renamed, Saved, Loaded, Failed(FileError),
}
impl Document {
    pub fn untitled_name(n: u32) -> SharedString;
    pub fn name_for_path(path: &Path) -> SharedString;
    pub fn untitled(n: u32, theme: &'static Theme, cx: &mut Context<Self>) -> Self;
    pub fn loading(path: PathBuf, theme: &'static Theme, cx: &mut Context<Self>) -> Self;
    pub fn loading_named(path: Option<PathBuf>, name: SharedString,
                         theme: &'static Theme, cx: &mut Context<Self>) -> Self;
    pub fn from_doc(doc: Entity<Doc>, path: Option<PathBuf>, name: SharedString,
                    theme: &'static Theme, cx: &mut Context<Self>) -> Self;
    pub fn from_doc_with_camera(doc: Entity<Doc>, path: Option<PathBuf>, name: SharedString,
                                camera: Camera, theme: &'static Theme, cx: &mut Context<Self>) -> Self;
    pub fn from_recovered(doc: Entity<Doc>, path: Option<PathBuf>, name: SharedString,
                          camera: Camera, theme: &'static Theme, cx: &mut Context<Self>) -> Self;
    pub fn doc(&self) -> &Entity<omnia_doc::Doc>;
    pub fn canvas(&self) -> &Entity<omnia_canvas::SheetCanvas>;
    pub fn path(&self) -> Option<&Path>;
    pub fn save_folder(&self) -> Option<&Path>;                            // UD26, U9.4
    pub fn set_save_folder(&mut self, folder: Option<PathBuf>);
    pub fn name(&self) -> &SharedString;
    pub fn state(&self) -> DocState;
    pub fn saved_mark(&self) -> HistoryMark;
    pub fn is_untitled(&self) -> bool;
    pub fn is_modified(&self, cx: &App) -> bool;
    pub fn can_undo(&self, cx: &App) -> bool;
    pub fn can_redo(&self, cx: &App) -> bool;
    pub fn part_count(&self, cx: &App) -> usize;
    pub fn net_count(&self, cx: &App) -> usize;
    pub fn counts(&self, cx: &App) -> (usize, usize);
    pub fn has_selection(&self, cx: &App) -> bool;
    pub fn tab_info(&self, cx: &App) -> TabInfo;
    pub fn finish_loading(&mut self, doc: Entity<Doc>, path: PathBuf, camera: Camera,
                          theme: &'static Theme, cx: &mut Context<Self>);
    pub fn finish_recovering(&mut self, doc: Entity<Doc>, path: Option<PathBuf>, name: SharedString,
                             camera: Camera, theme: &'static Theme, cx: &mut Context<Self>);
    pub fn fail_loading(&mut self, error: FileError, cx: &mut Context<Self>);
    pub fn set_state(&mut self, state: DocState, cx: &mut Context<Self>);
    pub fn mark_saved(&mut self, cx: &mut Context<Self>);
    pub fn mark_saved_at(&mut self, cursor: u64, cx: &mut Context<Self>);
    pub fn fail_saving(&mut self, error: FileError, cx: &mut Context<Self>);
    pub fn set_path(&mut self, path: PathBuf, cx: &mut Context<Self>);
    pub fn sync(&mut self, cx: &mut Context<Self>);
}
impl EventEmitter<DocumentEvent> for Document {}

// ---- chrome/mod.rs, menu_bar.rs, toolbar.rs, tab_strip.rs, status_bar.rs, widgets/button.rs ----
pub mod tab_order {                                                      // UINV12, U4.5
    pub const MENU_BAR: isize = 1_000;
    pub const TOOLBAR_FILE: isize = 2_000;
    pub const TOOLBAR_EDIT: isize = 2_100;
    pub const TOOLBAR_ZOOM: isize = 2_200;
    pub const TOOLBAR_PANELS: isize = 2_300;                             // U8.1
    pub const TOOLBAR_ANALYSIS: isize = 2_400;
    pub const TOOLBAR_SIM: isize = 2_450;
    pub const TOOLBAR_PLACE_STRIP: isize = 2_500;                        // row 2
    pub const TOOLBAR_IN_USE: isize = 2_550;
    pub const TOOLBAR_COMPONENT: isize = 2_560;
    pub const TOOLBAR_DRAW: isize = 2_600;                               // U8.1
    pub const TOOLBAR_ORIENT: isize = 2_650;                             // U8.1
    pub const TOOLBOX_BASE: isize = 2_700;
    pub const SHEET: isize = 3_000;
    pub const INSTRUMENT_FRAME_BASE: isize = 4_000;
    pub const AGENT_BASE: isize = 4_800;                                 // U8.5
    pub const INSTRUMENT_STRIP_BASE: isize = 5_000;
    pub const TAB_BASE: isize = 60_000;
    pub const TAB_NEW: isize = 69_999;
    pub const STATUS_BAR: isize = 80_000;
    pub fn configure_sheet_focus(handle: &FocusHandle);
}
impl MenuBar { pub fn focus_handle(&self) -> &FocusHandle; }             // U4.5
impl Toolbar {
    pub fn action_focus(&self, id: &str) -> Option<&FocusHandle>;        // U4.5
    pub fn analysis_focus(&self) -> &FocusHandle;                        // U4.5
    pub fn set_tool(&mut self, tool: Option<ToolbarTool>, cx: &mut Context<Self>); // U8.1
    pub fn tool(&self) -> Option<ToolbarTool>;                           // U8.1
}
pub enum ToolbarPicker { Analysis }
pub enum ToolbarTool { Select, Wire }                                    // U8.1, UD23
pub const TOOLBAR_PADDING_X: f32 = 10.0;                                 // U4.3, UK3
pub const TOOLBAR_ROW_1_HEIGHT: f32 = 36.0;                              // U8.1, UK16
pub const TOOLBAR_ROW_2_HEIGHT: f32 = 37.0;
pub const PLACE_BUTTON_WIDTH: f32 = 32.0;
pub enum TabStripEvent { Activate(usize), Close(usize) }
impl EventEmitter<TabStripEvent> for TabStrip {}
impl TabStrip {
    pub fn set_tabs(&mut self, tabs: Vec<TabInfo>, active: usize, cx: &mut Context<Self>);
    pub fn set_active(&mut self, active: usize, cx: &mut Context<Self>);
    pub fn set_tab(&mut self, index: usize, info: TabInfo, cx: &mut Context<Self>);
    pub fn set_tab_modified(&mut self, index: usize, modified: bool, cx: &mut Context<Self>);
    pub fn tab_focus(&self, index: usize) -> Option<&FocusHandle>;       // U4.5
    pub fn new_tab_focus(&self) -> Option<&FocusHandle>;                 // U4.5
    pub fn viewport(&self) -> &TabViewport;                              // U4.3
    pub fn scroll_offset(&self) -> f32;                                  // U4.3
}
pub const TAB_CHEVRON_WIDTH: f32 = 24.0;                                 // U4.3, UK5
pub const fn chevron_selector(forward: bool) -> &'static str;            // U4.3
pub struct TabViewport { /* tab extents, content and viewport width */ } // U4.3
impl TabViewport {
    pub fn new(widths: impl IntoIterator<Item = f32>, room: f32) -> Self;
    pub fn overflows(&self) -> bool;
    pub fn width(&self) -> f32;
    pub fn max_offset(&self) -> f32;
    pub fn clamp(&self, offset: f32) -> f32;
    pub fn reveal(&self, offset: f32, index: usize) -> f32;
    pub fn step(&self, offset: f32, forward: bool) -> f32;
}
impl StatusBar { pub fn focus_handle(&self) -> Option<&FocusHandle>; }   // U4.5
impl IconButton {
    pub fn aria_expanded(self, expanded: bool) -> Self;                  // U4.5
    pub fn tab_index(self, tab_index: isize) -> Self;                    // U4.5
}
impl TextButton { pub fn tab_index(self, tab_index: isize) -> Self; }    // U4.5

// ---- files.rs ----
pub enum FileError {
    Read { kind: io::ErrorKind, message: String },
    Invalid(String),
    UnknownSymbol(omnia_symbols::UnknownSymbol),
    NotOmnia,
    Write { kind: io::ErrorKind, message: String },
    PickerUnavailable(String),
    AlreadyOpen(PathBuf),
}
pub enum ErrorAction { Cancel, Retry, SaveAs, RemoveFromRecent }
pub struct FileErrorReport {
    pub title: SharedString, pub path: Option<PathBuf>, pub rejected_paths: Vec<PathBuf>,
    pub file_name: SharedString, pub reason: SharedString, pub detail: Option<SharedString>,
    pub error: FileError, pub actions: Vec<ErrorAction>,
}
pub const OMNIA_EXTENSION: &str = "omnia";
pub fn has_omnia_extension(path: &Path) -> bool;
pub fn ensure_extension(path: PathBuf) -> PathBuf;                  // ".omnia"
pub fn display_file_name(path: &Path) -> SharedString;
pub fn absolutize_path(path: PathBuf) -> PathBuf;
pub fn paths_match(a: &Path, b: &Path) -> bool;
pub fn load_doc_from_bytes(bytes: &[u8], library: &SymbolLibrary) -> Result<omnia_doc::Doc, FileError>;
pub fn load_doc(path: &Path, library: &SymbolLibrary) -> Result<omnia_doc::Doc, FileError>;
pub fn serialize_doc(doc: &omnia_doc::Doc) -> Result<(Vec<u8>, u64), FileError>;
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()>;
// Reuses persist::write_atomic (sibling `.{stem}.{pid}-{stamp}-{seq}.tmp` temp file) rather than duplicating it.
pub fn save_bytes(path: &Path, bytes: &[u8]) -> Result<(), FileError>;

// ---- persist.rs ----
pub enum PersistError { Io(io::Error), Format(String),
                        InvalidWiring(omnia_doc::prefs::InvalidFollowThreshold),
                        InvalidRecent(String), InvalidWindow(String) }
pub enum LoadOutcome<T> { Loaded(T), Missing(T), Unreadable { fallback: T, error: PersistError } }
pub struct Dirs { pub config: PathBuf, pub state: PathBuf }
impl Dirs { pub fn from_env() -> Option<Self>; }                     // UD10
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()>;   // temp in same dir, flush/sync, rename (reused by files.rs)
#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
pub enum SymbolStyle { #[default] Ieee, Iec }
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum SelectModeFile { Enclosed, Intersecting }
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Prefs { pub theme: ThemeChoice, pub symbols: SymbolStyle, pub autosave: bool,
                   pub wiring: WiringPrefsFile,
                   pub visibility: VisibilityPrefsFile }                 // U7.2 (UD14, UD22)
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct VisibilityPrefsFile { pub designators: bool, pub values: bool, pub net_names: bool,
                                 pub pin_numbers: bool, pub grid: bool } // serde default: all true
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct WiringPrefsFile { pub follow_on_move: bool, pub follow_pin_threshold: u16,
                             pub select_mode: SelectModeFile, pub delete_wires_with_part: bool }
impl WiringPrefsFile { pub fn to_prefs(&self) -> Result<omnia_doc::prefs::WiringPrefs, omnia_doc::prefs::InvalidFollowThreshold>; }
pub struct RecentFiles { /* Vec<RecentEntry>, cap UK13 */ }
pub struct RecentEntry { pub path: PathBuf, pub opened: SystemTime, pub center: (i32, i32),
                         pub zoom: f64, pub parts: u32,
                         pub preview: Option<crate::home::preview::PreviewSummary> } // U4.6
pub struct WindowState { pub width: f32, pub height: f32, pub x: Option<f32>, pub y: Option<f32>,
                         pub maximized: bool, pub display: Option<String> }

// ---- workspace.rs ----
pub struct RecentFilesPath(pub PathBuf);
// persist.rs (UD26, U9.1)
pub struct ProjectEntry { pub path: PathBuf }
pub struct ProjectList { /* Vec<ProjectEntry>, order added */ }           // App global
impl ProjectList {
    pub fn entries(&self) -> &[ProjectEntry];
    pub fn contains(&self, path: &Path) -> bool;
    pub fn add(&mut self, path: PathBuf) -> Result<bool, PersistError>;   // false: already saved
    pub fn remove(&mut self, path: &Path) -> bool;
    pub fn load_or_default(path: &Path) -> LoadOutcome<Self>;
    pub fn save(&self, path: &Path) -> Result<(), PersistError>;
}
pub struct ProjectsPath(pub PathBuf);
pub fn set_aside_projects(path: &Path) -> io::Result<()>;                 // projects.ron.bad, U9.3
pub struct PrefsPath(pub PathBuf);
pub struct WindowStatePath(pub PathBuf);
// Note: crate-private `RecentSaver` serializes background `recent.ron` writes under `io_lock`
// with monotonic revision tracking and `flush_pending_recent_save(cx)` in `persist_state_on_close`.
pub enum WorkspaceEvent {
    FileError(FileErrorReport), FileErrorDismissed(u64),
    CloseDirty(Entity<Document>), CloseDirtyCleared,
    QuitDirty(Vec<UnsavedItem>),
    RecoveryOffer(Vec<RecoveryEntry>), RecoveryOfferCleared,
    ShowHome, ShowWorkspace, RecentFilesChanged,
}
impl EventEmitter<WorkspaceEvent> for Workspace {}
pub struct Workspace { /* documents: Vec<Entity<Document>>, active: Option<usize>, chrome entities,
                          toast_layer: Entity<ToastLayer>, docks: DockLayout, command_state: Entity<CommandState> */ }
impl Workspace {
    pub fn with_sheet(self, cx: &mut Context<Self>) -> Self;
    pub fn with_paths(self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Self;
    pub fn with_empty_sheet(self, cx: &mut Context<Self>) -> Self;
    pub fn apply_theme(&mut self, cx: &mut Context<Self>); // U3.2 (UD13): run on ActiveTheme changes
    pub fn show_title(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn new_document(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<Document>>;
    pub fn new_document_in(&mut self, folder: Option<PathBuf>, window: &mut Window,
                           cx: &mut Context<Self>) -> Option<Entity<Document>>;      // UD26, U9.4
    pub fn open_doc(&mut self, doc: Entity<Doc>, path: Option<PathBuf>, name: SharedString,
                    window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<Document>>;
    pub fn open_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn open_paths(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>);
    pub fn open_recent_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>);
    pub fn open_recent_index(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>);
    pub fn save_active(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn save_active_as(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>);
    pub fn force_close_document(&mut self, doc: &Entity<Document>, window: &mut Window, cx: &mut Context<Self>);
    pub fn front_file_error(&self) -> Option<(u64, &FileErrorReport)>;
    pub fn last_file_error(&self) -> Option<&FileErrorReport>;
    pub fn dismiss_file_error(&mut self, cx: &mut Context<Self>);
    pub fn resolve_file_error(&mut self, action: ErrorAction, window: &mut Window, cx: &mut Context<Self>);
    pub fn pending_close_dirty(&self) -> Option<&Entity<Document>>;
    pub fn clear_pending_close_dirty(&mut self);
    pub fn dirty_documents(&self, cx: &App) -> Vec<Entity<Document>>;
    pub fn unsaved_items(&self, docs: &[Entity<Document>], cx: &App) -> Vec<UnsavedItem>;
    pub fn pending_quit(&self) -> bool;
    pub fn clear_pending_quit(&mut self);
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn prompt_quit_dirty(&mut self, dirty: &[Entity<Document>], cx: &mut Context<Self>);
    pub fn resolve_close_dirty(&mut self, choice: UnsavedChoice, window: &mut Window, cx: &mut Context<Self>);
    pub fn resolve_quit(&mut self, choice: UnsavedChoice, window: &mut Window, cx: &mut Context<Self>);
    pub fn persist_state_on_close(&mut self, window: &Window, cx: &mut Context<Self>);
    pub fn finish_quit(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn pending_recovery(&self) -> &[RecoveryEntry];
    pub fn has_active_autosave_timer(&self) -> bool;                       // UINV9
    pub fn sync_autosave_prefs(&mut self, cx: &mut Context<Self>);
    pub fn record_user_input(&self, cx: &App);
    pub fn restore_recovery(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>);
    pub fn restore_all_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn discard_recovery(&mut self, id: &str, cx: &mut Context<Self>);
    pub fn discard_all_recovery(&mut self, cx: &mut Context<Self>);
    pub fn dismiss_recovery_offer(&mut self, cx: &mut Context<Self>);
    pub fn toast_layer(&self) -> Option<&Entity<ToastLayer>>;
    pub fn push_toast(&self, kind: ToastKind, title: impl Into<SharedString>, detail: Option<SharedString>, cx: &mut App) -> Option<u64>;
    pub fn close_overlays(ws: &Entity<Self>, window: &Window, cx: &mut App);
    pub fn focus_handle(&self) -> Option<&FocusHandle>;
    pub fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>);
    pub fn next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn previous_tab(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn place_part(&mut self, symbol: SymbolId, window: &mut Window, cx: &mut Context<Self>);
    pub fn remove_recent_path(&self, path: &Path, cx: &mut Context<Self>);
    pub fn set_screen_kind(&mut self, screen: ScreenKind, cx: &mut Context<Self>);
    pub fn show_home(&mut self, cx: &mut Context<Self>);
    pub fn restore_entry_from_home(&mut self, entry: RecoveryEntry, window: &mut Window, cx: &mut Context<Self>);
    pub fn discard_recovery_entry_from_home(&mut self, entry: RecoveryEntry, cx: &mut Context<Self>);
    pub fn open_template(&mut self, title: SharedString, bytes: &[u8], window: &mut Window, cx: &mut Context<Self>);
    pub fn documents(&self) -> &[Entity<Document>];
    pub fn active_index(&self) -> Option<usize>;
    pub fn active_document(&self) -> Option<&Entity<Document>>;
    pub fn active_counts(&self) -> Option<(usize, usize)>;
}

// ---- shell.rs ----
pub const MODAL_PRIORITY: usize = 100;
pub enum Screen {
    FirstBoot(Entity<FirstBootScreen>),
    Home(Entity<HomeScreen>),
    Workspace(Entity<Workspace>),
}
impl Shell {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self;
    pub fn new_on_home(workspace: Entity<Workspace>, frames_remaining: Option<NonZeroU64>,
                       window: &mut Window, cx: &mut Context<Self>) -> Self;
    pub fn new_on_first_boot(workspace: Entity<Workspace>, frames_remaining: Option<NonZeroU64>,
                             window: &mut Window, cx: &mut Context<Self>) -> Self;
    pub fn home(&self) -> &Entity<HomeScreen>;
    pub fn first_boot(&self) -> Option<&Entity<FirstBootScreen>>;
    pub fn screen(&self) -> &Screen;
    pub fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn show_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn open_preferences_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn open_shortcuts_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn open_about_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn open_new_project_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>); // U9.4
}
pub struct ModalLayer { /* dialog, previous_focus */ }
impl ModalLayer {
    pub fn open(&mut self, dialog: AnyView, cx: &mut Context<Self>);
    pub fn open_dialog(&mut self, dialog: AnyView, focus: FocusHandle,
                       on_cancel: impl Fn(&mut Window, &mut App) + 'static,
                       window: &mut Window, cx: &mut Context<Self>);
    pub fn close(&mut self, cx: &mut Context<Self>) -> bool;
    pub fn close_and_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool;
    pub fn set_restore_focus(&mut self, handle: FocusHandle);
    pub fn is_open(&self) -> bool;
}

// ---- home/mod.rs, home/sidebar.rs, home/cards.rs, home/preview.rs ----
// Home summaries retain optional symbol identity, center, size and orientation per box.
// New previews paint compiled monochrome artwork; old summaries retain box fallback (2026-12-18).
pub const MAX_PREVIEW_PRIMITIVES: usize = 2_000;                          // UD15, U4.6
pub struct PreviewBox { pub min_x: i32, pub min_y: i32, pub max_x: i32, pub max_y: i32 }
impl PreviewBox { pub const fn from_rect(rect: Rect) -> Self; }
pub struct PreviewWire { pub vertical: bool, pub line: i32, pub start: i32, pub end: i32 }
impl PreviewWire { pub fn from_wire(wire: Wire) -> Self; }
pub struct PreviewSummary { pub bounds: PreviewBox, pub boxes: Arc<[PreviewBox]>, pub wires: Arc<[PreviewWire]> }
impl PreviewSummary {
    pub fn from_doc(doc: &Doc) -> Option<Self>;
    pub fn validate(&self) -> Result<(), PersistError>;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
    pub fn paint_quads(&self, bounds: Bounds<Pixels>, scale_factor: f32, ink: Hsla,
                       emit: impl FnMut(PaintQuad));
}
pub struct HomePreviewElement { /* summary: PreviewSummary, ink: Hsla */ }
impl HomePreviewElement { pub fn new(summary: PreviewSummary, ink: Hsla) -> Self; }
impl gpui::Element for HomePreviewElement { /* device-snapped stage/ink quads (D4, D5, INV6) */ }
pub const SIDEBAR_WIDTH: f32 = 288.0;                                     // UK8
pub const SIDEBAR_COLLAPSED_WIDTH: f32 = 76.0;                            // UK8
pub enum HomeSection { Home, Recent, Projects, Library }
pub enum HomeFilter { Recent, Examples }                                  // UK8
pub enum HomeViewMode { Grid, List }
pub struct ProjectFolder { pub path: PathBuf, pub name: SharedString, pub count: usize }
// home/projects.rs (UD26, U9.2)
pub struct ScanLimits { pub depth: usize, pub designs: usize, pub entries: usize }
pub const PROJECT_SCAN_LIMITS: ScanLimits;                                // UK19
pub struct ScannedDesign { pub path: PathBuf, pub modified: Option<SystemTime> }
pub enum ProjectContents { Scanning, Found { designs: Arc<[ScannedDesign]>, complete: bool },
                           Missing, Unreadable }
pub struct SavedProject { pub path: PathBuf, pub name: SharedString, pub contents: ProjectContents }
pub fn scan_project(root: &Path, limits: &ScanLimits) -> ProjectContents;
pub struct TemplateItem { pub id: SharedString, pub title: SharedString, pub subtitle: SharedString,
                          pub icon: &'static str, pub bytes: &'static [u8],
                          pub badge: Option<SharedString> }
pub fn bundled_examples() -> Vec<TemplateItem>;                           // UD15
pub enum HomeEvent {
    NewDesign, OpenPrompt, OpenPaths(Vec<PathBuf>), OpenRecent(PathBuf), OpenRecentIndex(usize),
    RestoreRecovery(RecoveryEntry), DiscardRecovery(RecoveryEntry), RemoveRecent(PathBuf),
    OpenTemplate(TemplateItem), OpenSettings,
    AddFolder, AddProject(PathBuf), RemoveProject(PathBuf),                // UD26, U9.3
    NewProject,                                                            // UD26, U9.4
}
impl EventEmitter<HomeEvent> for HomeScreen {}
impl HomeScreen {
    pub fn new(command_state: Entity<CommandState>, toast_layer: Option<Entity<ToastLayer>>,
               cx: &mut Context<Self>) -> Self;
    pub fn refresh(&mut self, cx: &mut Context<Self>);
    pub fn set_view_mode(&mut self, mode: HomeViewMode, cx: &mut Context<Self>);
    pub fn set_section(&mut self, section: HomeSection, cx: &mut Context<Self>);
    pub fn toggle_project_filter(&mut self, path: PathBuf, cx: &mut Context<Self>);
    pub fn set_templates(&mut self, templates: Vec<TemplateItem>, cx: &mut Context<Self>);
    pub fn set_filter(&mut self, filter: HomeFilter, cx: &mut Context<Self>);
    pub fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>);
    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>);
    pub fn open_plugins(&mut self, window: &Window, cx: &mut Context<Self>); // key target PLUGINS_POPOVER
    pub fn close_plugins(&mut self, cx: &mut Context<Self>);
    pub fn is_first_run(&self) -> bool;
}
pub fn grid_columns(panel_width: f32) -> usize;                           // UD12: 3, 2, 1

// ---- first_boot.rs ----
pub const HERO_WIDTH: f32 = 588.0;                                        // UK9
pub const HERO_INSET: f32 = 12.0;                                         // UK9
pub const HERO_RADIUS: f32 = 18.0;                                        // UK9
pub const SETUP_X: f32 = 640.0;                                           // UK9
pub const SETUP_WIDTH: f32 = 760.0;                                       // UK9
pub const SETUP_GAP: f32 = 40.0;                                          // UK9
pub const SIMULATOR_UNAVAILABLE_TEXT: &str = "Simulator: not available in this build"; // UQ9
pub enum FirstBootEvent { Accept(Prefs) }
impl EventEmitter<FirstBootEvent> for FirstBootScreen {}
impl FirstBootScreen {
    // Layout switches column ratios at total_width < 1440 px / < 1200 px; compact card width
    // triggers at setup_width < 660 px and compact height at total_height < 760 px so all four
    // sections fit at UK1 960x600.
    pub fn new(initial: Prefs, cx: &mut Context<Self>) -> Self;
    pub fn prefs(&self) -> &Prefs;
    pub fn theme_choice(&self) -> ThemeChoice;
    pub fn symbol_style(&self) -> SymbolStyle;
    pub fn builtin_symbol_count(&self) -> usize;
    pub fn set_theme_choice(&mut self, choice: ThemeChoice, cx: &mut Context<Self>);
    pub fn set_symbol_style(&mut self, style: SymbolStyle, cx: &mut Context<Self>);
    pub fn accept(&mut self, cx: &mut Context<Self>);
    pub fn render_count(&self) -> u64;
}

// ---- dialogs/mod.rs, dialogs/unsaved.rs, dialogs/error.rs, dialogs/prefs.rs,
//      dialogs/shortcuts.rs, dialogs/about.rs & dialogs/new_project.rs ----
pub const DIALOG_WIDTH: f32 = 440.0;
pub const DIALOG_RADIUS: f32 = 12.0;
pub struct UnsavedItem { pub name: SharedString, pub path: Option<PathBuf> }
pub enum UnsavedChoice { Save, DontSave, Cancel }
pub struct UnsavedDialogEvent { pub choice: UnsavedChoice }
impl UnsavedDialog {
    pub fn single(item: UnsavedItem, cx: &mut Context<Self>) -> Self;
    pub fn multiple(items: Vec<UnsavedItem>, cx: &mut Context<Self>) -> Self;
    pub fn default_focus(&self) -> &FocusHandle;
    pub fn is_multi(&self) -> bool;
    pub fn items(&self) -> &[UnsavedItem];
    pub fn cancel(&mut self, cx: &mut Context<Self>);
}
impl EventEmitter<UnsavedDialogEvent> for UnsavedDialog {}
pub struct ErrorDialogEvent { pub action: ErrorAction }
impl ErrorDialog {
    pub fn new(report: FileErrorReport, cx: &mut Context<Self>) -> Self;
    pub fn report(&self) -> &FileErrorReport;
    pub fn default_focus(&self) -> &FocusHandle;
    pub fn cancel(&mut self, cx: &mut Context<Self>);
}
impl EventEmitter<ErrorDialogEvent> for ErrorDialog {}
pub const PREFS_DIALOG_WIDTH: f32 = 740.0;
pub const PREFS_DIALOG_HEIGHT: f32 = 580.0;
pub enum PreferencesDialogEvent { Changed(Prefs), Close }
impl PreferencesDialog {
    pub fn new(prefs: Prefs, window: &Window, cx: &mut Context<Self>) -> Self;
    pub fn prefs(&self) -> &Prefs;
    pub fn threshold_field(&self) -> &Entity<TextField>;
    pub fn threshold_error(&self) -> Option<&str>;
    pub fn default_focus(&self) -> &FocusHandle;
    pub fn close(&mut self, cx: &mut Context<Self>);
}
impl EventEmitter<PreferencesDialogEvent> for PreferencesDialog {}
pub const SHORTCUTS_DIALOG_WIDTH: f32 = 500.0;
pub struct ShortcutRow { pub action_id: &'static str, pub label: &'static str, pub bindings: Vec<String> }
pub struct ShortcutGroup { pub menu: Option<TopMenu>, pub title: &'static str, pub rows: Vec<ShortcutRow> }
pub fn registry_shortcuts(os: OperatingSystem) -> Vec<ShortcutGroup>;
pub struct ShortcutsDialogEvent;
impl ShortcutsDialog {
    pub fn new(cx: &mut Context<Self>) -> Self;
    pub fn for_os(os: OperatingSystem, cx: &mut Context<Self>) -> Self;
    pub fn groups(&self) -> &[ShortcutGroup];
    pub fn bindings(&self) -> Vec<(&'static str, &str)>;
    pub fn scroll_handle(&self) -> &ScrollHandle;
    pub fn default_focus(&self) -> &FocusHandle;
    pub fn close(&mut self, cx: &mut Context<Self>);
}
impl EventEmitter<ShortcutsDialogEvent> for ShortcutsDialog {}
pub const ABOUT_DIALOG_WIDTH: f32 = 500.0;
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const THIRD_PARTY_RAW: &str = include_str!("../../../../THIRD_PARTY.md");
pub struct NoticeSection { pub title: String, pub body: String }
pub fn parse_third_party_notices(markdown: &str) -> Vec<NoticeSection>;
pub fn third_party_sections() -> Vec<NoticeSection>;
pub struct AboutDialogEvent;
impl AboutDialog {
    pub fn new(cx: &mut Context<Self>) -> Self;
    pub fn version(&self) -> &'static str;
    pub fn notices(&self) -> &[NoticeSection];
    pub fn scroll_handle(&self) -> &ScrollHandle;
    pub fn default_focus(&self) -> &FocusHandle;
    pub fn close(&mut self, cx: &mut Context<Self>);
}
impl EventEmitter<AboutDialogEvent> for AboutDialog {}
pub enum NewProjectDialogEvent { Created(PathBuf), Cancel }                // UD26, U9.4
impl NewProjectDialog {
    pub fn new(location: Option<&Path>, window: &Window, cx: &mut Context<Self>) -> Self;
    pub fn default_focus(&self, cx: &App) -> FocusHandle;
    pub fn error(&self) -> Option<&str>;
    pub fn cancel(&mut self, cx: &mut Context<Self>);
}
impl EventEmitter<NewProjectDialogEvent> for NewProjectDialog {}

// ---- toast.rs ----
pub const MAX_TOASTS: usize = 3;
pub const TOAST_LIFETIME: Duration = Duration::from_secs(8);
pub const TOAST_WIDTH: f32 = 320.0;
pub const TOAST_RADIUS: f32 = 8.0;
pub enum ToastKind { Info, Warning }
pub struct Toast { pub id: u64, pub kind: ToastKind, pub title: SharedString,
                   pub detail: Option<SharedString>, pub expires_at: Instant }
impl ToastLayer {
    pub fn push(&mut self, kind: ToastKind, title: impl Into<SharedString>,
                detail: Option<SharedString>, cx: &mut Context<Self>) -> u64;
    pub fn dismiss(&mut self, id: u64, cx: &mut Context<Self>) -> bool;
    pub fn clear(&mut self, cx: &mut Context<Self>);
    pub fn toasts(&self) -> &[Toast];
    pub fn has_active_timer(&self) -> bool;                                // UINV9
}

// ---- recovery.rs ----
pub const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(60);       // UK12
pub const INPUT_IDLE_DEFER: Duration = Duration::from_secs(2);         // UK12
pub const GESTURE_RETRY_DELAY: Duration = Duration::from_millis(500);
pub const RECOVERY_META_EXTENSION: &str = "ron";
pub const RECOVERY_LOCK_EXTENSION: &str = "lock";
pub struct RecoveryDir(pub PathBuf);
pub enum RecoveryOrigin { Path(PathBuf), Untitled }
pub struct RecoveryMeta { pub origin: RecoveryOrigin, pub display_name: String, pub saved_at: SystemTime }
pub struct RecoveryEntry { pub id: String, pub meta: RecoveryMeta, pub doc_path: PathBuf, pub meta_path: PathBuf }
pub fn next_recovery_id() -> String;
pub fn recovery_paths(dir: &Path, id: &str) -> (PathBuf, PathBuf);
pub fn recovery_lock_path(dir: &Path, id: &str) -> PathBuf;
pub fn try_lock_recovery_id(dir: &Path, id: &str) -> io::Result<Option<File>>;
pub fn is_recovery_id_locked(dir: &Path, id: &str) -> bool;
pub fn write_recovery_copy(dir: &Path, id: &str, doc_bytes: &[u8], meta: &RecoveryMeta, cancelled: &AtomicBool) -> io::Result<bool>;
pub fn delete_recovery_files(dir: &Path, id: &str);
pub fn scan_recovery_dir(dir: &Path) -> Vec<RecoveryEntry>;
pub fn canvas_has_active_gesture(canvas: &SheetCanvas, cx: &App) -> bool;
pub fn autosave_enabled(cx: &App) -> bool;
pub enum RecoveryAction { Restore(String), Discard(String), RestoreAll, DiscardAll, Later }
pub struct RecoveryDialogEvent { pub action: RecoveryAction }
pub struct RecoveryDialog { /* single/multi launch recovery offer; Restore/Restore All default */ }
impl EventEmitter<RecoveryDialogEvent> for RecoveryDialog {}

// ---- instruments/layer.rs ----
pub struct InstrumentLayer { /* cached frames in z-order; positions relative to sheet */ }
impl InstrumentLayer {
    pub fn new(strip: &Entity<InstrumentStrip>) -> Self;
    pub fn open(&mut self, kind: InstrumentKind, window: &mut Window, cx: &mut Context<Self>);
    pub fn close(&mut self, kind: InstrumentKind, window: &Window, cx: &mut Context<Self>);
    pub fn set_content(&mut self, kind: InstrumentKind, content: AnyView, cx: &mut Context<Self>);
    pub fn clamp_to(&mut self, area: Bounds<Pixels>, cx: &mut Context<Self>);
    pub fn cancel_drag(&mut self);
    pub fn is_open(&self, kind: InstrumentKind) -> bool;
    pub fn top_kind(&self) -> Option<InstrumentKind>;
    pub fn frame_origin(&self, kind: InstrumentKind) -> Option<Point<Pixels>>;
    pub fn open_count(&self) -> usize;
    pub fn render_count(&self) -> u64;
    pub fn frame_focus(&self, kind: InstrumentKind, cx: &App) -> Option<FocusHandle>; // U4.5
    pub fn close_button_focus(&self, kind: InstrumentKind, cx: &App) -> Option<FocusHandle>; // U4.5
}
impl InstrumentStrip {
    pub fn item_focus(&self, kind: InstrumentKind) -> Option<&FocusHandle>; // U4.5
}

// ---- status_bar.rs & readout.rs ----
pub const HINT_MIN_WIDTH: f32 = 160.0;                                   // U4.3, UK6
pub const ERC_RESERVE: f32 = 166.0;                                      // U6.2
pub const HINT_MIN_BAR_WIDTH: f32 = 546.0; // 14 + 192 + 14 + HINT_MIN_WIDTH + ERC_RESERVE
pub fn shows_hint(width: f32) -> bool;                                   // U4.3, UD12
impl StatusBar {
    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>); // Workspace::apply_theme (UD13)
    pub fn theme(&self) -> &'static Theme;
}
impl Readouts {
    pub fn set_theme(&mut self, theme: &'static Theme, cx: &mut Context<Self>); // clears glyph cache on change; Workspace::apply_theme
    pub fn theme(&self) -> &'static Theme;
}
pub struct ReadoutCache { /* one ShapedLine per character in "0123456789.,-%: —·" per size */ }
pub struct Readout { /* text: fixed buffer and droppable-slot offsets, cache: Rc<ReadoutCache>, color: Hsla */ }
impl gpui::Element for Readout { /* layout: fills its view; paint: cached glyph lines, right-aligned, UD12 slots */ }
```

Additions needed outside `omnia-app` (section 14 lists the owning tasks):

```rust
// omnia-doc
impl Doc {
    pub fn history_cursor(&self) -> u64;      // UD6: current state's id; apply → new revision; undo/redo move
    pub fn can_undo(&self) -> bool;
    pub fn can_redo(&self) -> bool;
    pub fn part_count(&self) -> usize;
    pub fn net_count(&self) -> usize;         // Connectivity::net_count
}
// omnia-canvas
pub enum CanvasEvent { Status(CanvasStatus), SelectionChanged }
// T5.2 delivered history as its own event type, so existing exhaustive `CanvasEvent` matches build.
// The gesture owner (OverlayView) and SheetCanvas emit history sealed in opaque CanvasHistoryEvent
// (no public fields, no accessors, opaque Debug); subscribe only through SheetCanvas::subscribe_history
// (canvas-plan.md section 9 contract C1–C4):
//   C1: An OverlayView belongs to one window and stays mounted there while attached to SheetCanvas;
//       remounting it in another window is unsupported.
//   C2: Outside omnia-canvas, history reaches a subscriber only through subscribe_history, which
//       delivers only if the canvas still shows the event's document at delivery time.
//   C3: A SheetCanvas does not subscribe to its own history (subscribe_history also avoids
//       re-borrowing the canvas so it never double-borrow panics).
//   C4: Every gesture commits once to its stamped document/revision while holding capture, or ends
//       with no edit, releasing its capture in the window it took it in and never a newer capture.
pub struct CanvasHistory { pub doc: u64, pub can_undo: bool, pub can_redo: bool, pub cursor: u64 } // new;
// doc: the source document's key (omnia_canvas::tool::doc_key).
impl SheetCanvas {
    pub fn subscribe_history<T: 'static>(canvas: &Entity<Self>, cx: &mut Context<T>,
        on_history: impl FnMut(&mut T, &CanvasHistory, &mut Context<T>) + 'static) -> Subscription; // T5.2
    pub fn is_current_history(&self, history: &CanvasHistory) -> bool;              // T5.2
    pub fn set_overlay(&mut self, overlay: Option<Entity<OverlayView>>, cx: &mut Context<Self>); // T5.2: gesture owner
    // U5.1: mount the gesture owner for overlay rendering, sharing its hitbox with navigation (D7).
    pub fn mount_overlay(&mut self, cx: &mut Context<Self>);
    // Static schematic sheet owned by the mounted gesture owner; mount as a sibling `.cached()`
    // view below `SheetCanvas.cached()` so overlay updates never invalidate it (D7, INV11).
    pub fn static_sheet_view(&self, cx: &App) -> Option<AnyView>;
    // U5.1: end live pointer input before switching tabs (C4, UINV8).
    pub fn end_pointer_input(&mut self, window: &mut Window, cx: &mut Context<Self>);
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool;  // T5.2
    pub fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>);            // T5.2
    pub fn redo(&mut self, window: &mut Window, cx: &mut Context<Self>);            // T5.2
    pub fn delete_selection(&mut self, window: &mut Window, cx: &mut Context<Self>); // T5.3
    pub fn select_all(&mut self, cx: &mut Context<Self>);                           // T5.6 (T4.3 follow-up)
    pub fn cut(&mut self, cx: &mut Context<Self>);                                  // T7.1
    pub fn copy(&self, cx: &mut Context<Self>);                                     // T7.1
    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>);           // T7.1
    pub fn zoom_step(&mut self, steps: i32, window: &mut Window, cx: &mut Context<Self>); // T4.5: K4 steps about the viewport centre
    pub fn set_wiring_prefs(&mut self, prefs: WiringPrefs, cx: &mut Context<Self>); // WD12
    pub fn focus_handle(&self) -> &FocusHandle;                                     // UINV12
}
pub enum Tool { Select, Wire, Place(SymbolId), Label, ZoomArea }                    // ZoomArea: T5.6 (T4.5 follow-up)
```

## 11. Dependencies

The shell uses GPUI and the workspace crates in canvas plan section 10. `U5.2` also uses the
workspace `omnia-parts` crate for catalog-backed placement.

| Crate or asset | Use | Licence |
| --- | --- | --- |
| `gpui`, `gpui_platform` (pinned) | Everything drawn, actions, pickers, tests | Apache-2.0 |
| `toml` 1, `tempfile` 3 (already in the workspace) | U6.4 part manifest and private export staging | MIT or Apache-2.0 |
| `serde`, `ron` (already in the workspace) | `prefs.ron`, `recent.ron`, `projects.ron`, `window.ron`, recovery metadata | MIT or Apache-2.0 |
| `omnia-doc`, `omnia-canvas`, `omnia-theme`, `omnia-symbols` | Documents, sheet, tokens, part list | This repository |
| Tabler Icons 3.19.0, outline (the 13 icons in UD17 and the 12 of the 0.1 visual pass, added to `vendor/tabler-icons/outline/`) | Icons | MIT |
| Chakra Petch, Asimovian (already vendored, `vendor/fonts/chakra-petch/`, `vendor/asimovian/`) | Headers and brand moments (UK7) | SIL OFL 1.1 |
| Inter, Source Code Pro (already vendored) | UI and readouts | SIL OFL 1.1 |
| Code adapted from GPUI's `examples/input.rs` | `TextField` (UD16) | Apache-2.0; attribution added to `THIRD_PARTY.md` |

Directory lookup reads environment variables (UD10) instead of adding a directory crate. Temp
names and recovery ids use the process id, time and a counter instead of a UUID crate.

## 12. Risks

| Risk | Mitigation | Early test |
| --- | --- | --- |
| KDE on Wayland refuses client decorations, or client resize edges feel wrong | UD1 fallback: hide our buttons and keep the menu row under the system title bar | US1 |
| A popover inside a cached view does not replay or occlude correctly | Move popovers into `ModalLayer`'s deferred slot | US2 |
| Shell renders allocate during pan because readouts change each frame | `Readout` element; render-free fallback through a shared cell | US3 |
| Serialising a `10k` document on the UI thread exceeds UB10 | Background serialisation from a `DocSnapshot` (D8) added by the doc lane | US4 |
| `render_to_image` misses deferred layers or chrome | Golden only static screens; check menus by `debug_bounds` and render counters | US5 |
| Two `10k` sheets exceed memory (UB9) | Measure in U5.6; if over, release an inactive canvas's caches on switch away (camera, selection kept) | UB9 run |
| A tab switch to a `10k` sheet misses 50 ms because the incoming sheet paints cold | Keep each canvas's atlas entries warm (shared atlas); if still over, present the sheet at its previous LOD first | UB6 run in U5.6 |
| Theme tokens fail contrast (measured: `text/muted`, Gray `text/secondary` on two backgrounds) | UQ1 default substitutions; owner adjusts tokens in `omnia.figcraft` | U3.6 contrast test |
| Shortcut conflicts appear as canvas and stage 3 add keys | UINV4 test over the whole keymap, run in CI | U1.4 |
| The file-chooser portal is missing on a Linux desktop | `FileError::PickerUnavailable` dialog naming the missing service; files can still be opened by drop or command line | US1 machine check |
| Users lose work to a crash between saves | UD9 recovery copies every 60 s of unsaved work | UTC-recovery |
| GPUI churn changes action, focus or overlay APIs | Facts UG1 to UG19 re-checked at each upgrade (UG19: a cached view's re-render still re-renders the cached views inside it) (canvas plan section 10, step 2) | Upgrade routine |
| Shell work starts before canvas editing exists, then has to change | Shell calls only the canvas methods in section 10; `CanvasEdits` flags enable menu items as each canvas task lands (U5.x) | U2.5 tests with flags off and on |

## 13. Open questions

Each has a default. Build to the default; the owner's dated answer replaces it here.

UH0 was signed on 2026-11-23. The owner delegated the sign-off to the coordinating agent, which
kept every default and approved section 14 as written.

| ID | Question | Default until answered | Answer |
| --- | --- | --- | --- |
| UQ1 | `text/muted` (2.32 to 3.88:1) and Gray `text/secondary` on backdrop (4.25) and inset (4.43) are below 4.5:1. Change the tokens, or change where they are used? | The shell uses the next stronger token wherever a pair it draws would fail (muted → secondary, secondary → primary); UH2 lists every substitution next to the mockup. | Default kept (UH0, 2026-11-23). |
| UQ2 | Command palette? | No. Menus, F10 and Alt+letter cover keyboard reach. | Default kept (UH0, 2026-11-23). |
| UQ3 | Standalone files or a project container (ROADMAP open decision)? | Standalone `.omnia` files, one sheet each. Home's "Projects" are folders. | Default kept (UH0, 2026-11-23). |
| UQ4 | Tab label: file name or a design title stored in the file? | File name without extension. | Default kept (UH0, 2026-11-23). |
| UQ5 | Autosave recovery copies on by default, every 60 s? | Yes. | Default kept (UH0, 2026-11-23). |
| UQ6 | Shell colours not in the `Theme` collection: logo tile, mark, oscilloscope screen, "running" pill, focus ring. | Add to the overlay token file, same value in both themes: `brand/tile` `#F2F2F2`, `brand/mark` `#111112`, `instrument/screen` `#0E0F11`, `focus/ring` = `stage/select`; the pill uses `stage/tag-bg`, `stage/tag-text`, `accent/mint`. A token that appears in `omnia.figcraft` wins. | Default kept (UH0, 2026-11-23). Updated 2026-12-07 (`Screens · 0.1`): locked 0.1 design removes the `brand/tile` background and draws the bare Omnia globe mark in foreground ink (`text/primary`); applied in the 0.1 visual pass (`UK2`): `brand/tile` and `brand/mark` stay in the overlay for the canvas plugin tier but the shell no longer draws them. |
| UQ7 | Home sidebar items for features that do not exist (Templates, Part libraries, Simulation results, account footer)? | Shown disabled with "Not available yet"; the footer omitted. | 2026-12-07, owner (`Screens · 0.1` lock): omit unshipped sidebar entries and the account footer altogether. Home/Projects sidebar shows only live 0.1 sections (`Start`: Home, Projects, New design, Open; `Recent`; `Library`: Omnia basics 116; `v0.1.0 · local library` footer), with `Plugins` (`0.1 preview`) behind the bottom-left star capsule (`UK8`, `UD15`). 2026-12-09, owner (Option B unified sidebar, applied in the 0.1 visual pass): the sidebar keeps only live entries — Home, Projects, Omnia basics (built-in symbol count), a `Recent` list, and Plugins and Settings rows above the footer; `New design` and `Open` move to the main sheet's header. |
| UQ8 | Keep T1.5's cursor readout, which the mockup's status bar does not show? | Keep it, before grid. | Default kept (UH0, 2026-11-23). |
| UQ9 | First boot sections 3 and 4 (libraries, simulator) before those features exist? | Reserved rows listing only what this build has. | 2026-12-03 & 2026-12-07, owner (`Setup · verified 0.1` lock): keep all four sections live in First boot — Appearance, Schematic symbols (`IEEE · ANSI`, `IEC 60617`), Part libraries (`Omnia basics` installed, plus library import rows), and Simulator (`ngspice` stable / `RIS-C` preview), in strict monochrome (`UK9`, `UD15`). 2026-12-27, owner: the library import rows move to after `0.1.0`, because the part picker cannot place parts from a mounted folder yet; `Omnia basics` stays. |
| UQ10 | Guard against two instances editing the same file? | No lock; last save wins. | Default kept (UH0, 2026-11-23). |
| UQ11 | The mockup shows command-key glyphs; the targets are Windows and Linux. | Show "Ctrl+N" style text. | Default kept (UH0, 2026-11-23). |
| UQ12 | IEC symbol preference before an IEC symbol set is compiled? | Stored only; the sheet keeps the built-in set. | Default kept (UH0, 2026-11-23). |
| UQ13 | Print (toolbar, File)? | Shown disabled; no print plan exists. | Default kept (UH0, 2026-11-23). |
| UQ14 | At the pinned revision `Window::focus` calls `refresh()`, which re-renders every cached view, and a mouse-down focuses a focusable element (UG15). Chrome clicks and popovers that take focus would therefore repaint `SheetView`, against UINV2, UB3, UTC-menu-keys and UTC-instrument. Accept the repaint and reword those, or keep pointer input in the chrome from moving focus? | None (raised by U4.2 after UH0's draft). | 2026-11-23 (UH0): keep UINV2, UB3 and their paint counts. Neither a pointer action in the chrome nor F10/Alt+letter calls `Window::focus`; mouse-down focus is suppressed on chrome controls (UG15). The Shell root holds a key target (`Sheet`, `Menu`, `Popover(id)`, `Instrument(id)`); menus, popovers and instrument frames become the key target, not the focused element, and receive arrows, Enter, Esc and Tab through `Nav*` actions bound once in `Shell` and routed by the root's `KeyTarget` router (Esc is no longer a `Sheet` binding; T5.2 provides `SheetCanvas::cancel` instead) (UD2, UD3, UD5; UTC-menu-keys and UTC-instrument reworded to say GPUI focus stays on the sheet, paint counts unchanged). Chrome controls activate from their own mouse-down and mouse-up handlers, never `Div::on_click` (UG16). A focused text field yields navigation keys while an overlay is the key target. GPUI focus moves only for keyboard traversal (Tab, UINV12), for dialogs and text fields, which need the input handler, and when a command starts a canvas tool while focus is outside the sheet (U5.2's `PlacePart`: the tool needs `Sheet`'s bindings; at most one sheet repaint). None of these is a shell-only change under UINV2. If U1.5 finds this cannot be built at the pinned revision, it is set to `blocked (UQ14)` and returns to the owner; the invariants are not reworded to fit. **[U4.5 reconciliation note, 2026-12-03, owner confirmed:** Because `FloatingFrame` in `U4.5` participates in `UINV12` Tab traversal and coexists with open chrome controls (strip items, `tab-new`, the frame close button, the menu bar) without blocking `Tab`/`Shift+Tab`, `Enter`, or arrows, `KeyTargetRouter` narrows `KeyTarget::Instrument(_)` interception in `UD3` to `Nav::Cancel` (`Esc`) only. Pointer clicks and `Esc` still move no GPUI focus (`UTC-instrument` / `UINV2` / `UB3` paint counts unchanged), and `Menu` / `Popover` still intercept every `Nav*` action.**]** |
| UQ15 | GPUI refreshes the whole window when input switches between mouse and keyboard (UG17), so a click then Esc (UTC-instrument), mouse input then F10 (UTC-menu-keys), or Tab then a pointer move repaints `SheetView` once, whatever the chrome does. Accept one sheet repaint per input-modality switch and say so in UINV2, UB3, UTC-menu-keys and UTC-instrument, or patch the pinned GPUI so a modality change refreshes only views that style on it? | Neither: UINV2, UB3 and the UTC rows stay as written. A task whose acceptance check fails only because of the UG17 refresh is set to `blocked (UQ15)`, records the counts with and without the modality-switch frame, and returns to the owner. | 2026-11-23, owner: accept. A switch between mouse and keyboard input may paint `SheetView` at most once (GPUI's refresh, UG17); shell-caused paints stay 0. UINV2, UB3, UTC-menu-keys and UTC-instrument say so, and every test and bench counts these as `modality_paints`, separately from shell paints, asserting `modality_paints <= modality_switches`. "Shell-caused sheet paints" means sheet paints minus modality paints; every roadmap check that says a sheet paint count is 0 means shell-caused paints, with modality paints bounded as above. GPUI is not patched. **2026-12-17, owner: fix the underlying keyboard repaint as U6.5; the existing allowance remains unchanged pending the GPUI upgrade gate.** |
| UQ16 | `U1.10` originally created `crates/omnia-bench/src/ui.rs` and `bench idle --shell`, behind Windows goldens `U1.9`/`UH2`, which would block `U2.8` (and downstream `P3.1`). Decouple `ui.rs` creation so `U2.8` creates `crates/omnia-bench/src/ui.rs` (`open`, `save`, `autosave`, `tabs`) and `bench idle --shell` first, and `U1.10` extends `ui.rs` later? | Keep `U1.10` creating `ui.rs`. | 2026-12-01, owner (PR #179 unblocking thread): decouple. `U2.8` creates `crates/omnia-bench/src/ui.rs` (`open`, `save`, `autosave`, `tabs`) and `bench idle --shell [--docs N] [--modified]`; `U1.10` extends `ui.rs` with `menus`, `panels`, `chrome-hover`, `resize`, and `--shell` for `start`/`run`. |
| UQ17 | Freeze `origin/main` (`38464ef7`, after PRs `#314`, `#316`, `#318`) as the `0.1.0` UI visual baseline before capturing Windows goldens and certifying the remaining Orion UI gates (`U1.10`, `U3.8`, `U4.7`, `U5.5`, `U5.6`), or land the FigCraft Study A Part Inspector refinement (PR `#317`, section `08` of `Screens · 0.1`) first? | Freeze `origin/main` for `0.1.0` and defer Study A to post-`0.1.0`. | 2026-12-11, owner: freeze `origin/main` (`38464ef7`) as the `0.1.0` UI visual baseline and defer Study A Part Inspector polish (`#317`) to post-`0.1.0`. Shipped `0.1.0` visuals (`UK2`, `UK4`, `UK7`–`UK9`, `UD12` `PartInspector`, `UD15` Home Option B, and the 3-instrument right strip) supersede the original `design/mockups/*.png` / `build-omnia.mjs` and the 2026-12-07 floating Home rail. Windows golden baselines (`UB8`, `RC3`) and remaining Orion UI gates target this frozen baseline without further visual churn. **2026-12-12, owner: freeze reopened for the Test Run 1 fixes.** PRs `#325` (source inspector waveform grouping, `UD12`), `#326` (Study A wire-tool and place-strip glyphs, `UK3`, `UK4`), `#327` (softer part selection frame) and `#328` (source label clearance and independent label drag and edit) may change the visual baseline. Once they merge, the Windows golden baselines (`UB8`, `RC3`) are recaptured on the merged `origin/main` and the remaining Orion UI gates target that baseline. The Study A Part Inspector refinement (PR `#317`) stays deferred to post-`0.1.0`. **2026-12-16, owner: implement PR `#322`’s floating XMM1 field meter (`S5.3`), with Windows visual review pending.** **2026-12-17, owner: Design Toolbox direction A locked (`UD22`).** Its build (U7) changes the Toolbox and the Inspector pane, not the docks-closed workspace; when it merges to `main` is `UQ28`, and U7.4 captures its Windows goldens (`UB8`, `RC3` procedure) with the Toolbox closed and open on each tab. **2026-12-27, owner: First boot is brought to its locked design.** PR `#405` rebuilds it to `Setup · verified 0.1` (`UK9`), the only First boot design; its Windows goldens are captured after it merges. **2026-12-27, owner: saved project folders (`UD26`, U9) merge before the tag (`UQ35`).** U9.2 to U9.4 change Home; U9.5 captures its Windows goldens. The rest of the baseline stays as frozen. |
| UQ18 | Where does the component wizard's Export write its `.opart`? | The native save picker (`prompt_for_new_path`, UG4) suggests `<part id>.opart` in the active document's folder, else the home folder. Export never replaces an existing file: if the name is taken it says so and writes nothing. The Exported screen shows the path with Show in folder. | Open (raised by #342 review, 2026-12-15). |
| UQ19 | May the wizard also install the new part into a PQ4 library folder or the open document? | No. Export only writes the file. Review's validation mount is temporary. Installing is a separate, later feature. | Open (raised by #342 review, 2026-12-15). |
| UQ20 | Which licence does an authored part carry? | With a bundled model, its `[license]` (`spdx`, `source`) is copied. With a model file, the `SPDX-License-Identifier` comment in it, if any, is recorded with `source = "model.lib"`; otherwise no `[license]` table is written and Review shows "Not stated". No model, no table. PK11 governs bundled files only and is not applied to exported parts. | Open (raised by #342 review, 2026-12-15). |
| UQ21 | "Part" or "component" in the authoring UI? | "Create component" names the action, the wizard and its result; what is stored, listed and placed stays a "part". | Open (raised by #342 review, 2026-12-15). |
| UQ22 | What does the Toolbox's Project tree contain (UD22)? | Open designs only, grouped by parent folder. Closed files and directory scanning are a later project-browser feature. | Open (proposed in `docs/design-toolbox-plan.md`, 2026-12-17). |
| UQ23 | Where does layer visibility live? | User-level `prefs.ron` values, all on by default. No per-document state and no `.omnia` schema change. | Open (proposed in `docs/design-toolbox-plan.md`, 2026-12-17). |
| UQ24 | What about the study's ERC marks, Probes and Notes rows? | Omitted until their drawing exists on the sheet; then they join the Visibility tab. | Open (proposed in `docs/design-toolbox-plan.md`, 2026-12-17). |
| UQ25 | Does the active Toolbox tab survive relaunch? | No. It belongs to the window and defaults to Hierarchy (UD24; Inspector until U8.2). | Open (proposed in `docs/design-toolbox-plan.md`, 2026-12-17). |
| UQ26 | Does selecting a part switch the Toolbox to Inspector? | Only `PartActivated` (double-click) switches to Inspector and focuses the field. A plain selection does not. | Open (proposed in `docs/design-toolbox-plan.md`, 2026-12-17). |
| UQ27 | What is the Project tab's Instruments count? | Placed parts of the Instrument symbol class in the document, not open floating instrument frames. | Open (proposed in `docs/design-toolbox-plan.md`, 2026-12-17). |
| UQ28 | Does the Design Toolbox (U7) merge before `0.1.0`, given the `UQ17` baseline freeze? | No, as with the deferred Study A Part Inspector refinement: U7.1, U7.2 and U7.3 are built and reviewed now and merge after the `0.1.0` tag. T8.2 may merge earlier, because with every layer on it changes nothing visible. | 2026-12-18, owner: override the post-`0.1.0` hold for U7.1 (PR #379) and merge it with T8.2 (PR #380) once CI is green. U7.2 and U7.3 retain the default hold. **2026-12-27, owner: override the hold for U7.2 (PR #393) and U7.3 (PR #391) too, merging #393 and then #391 before the `0.1.0` tag.** U8 and A6 kept theirs until the owner's later answer the same day (UQ31). |
| UQ29 | Does the floating dock go away completely (UD23)? | Yes. Its working buttons and Ground move to row 2; keeping both would repeat them. | 2026-12-26, owner: approved UD23 at UH6; default kept. |
| UQ30 | Does the Project tab also list closed designs in the same folders (UD24)? The mockup draws them. | No: UQ22's default stands, open designs only. The proposal recommends yes, limited to `.omnia` files directly in the folders of open designs; U8.4 builds it only on a yes. | 2026-12-26, owner at UH6: **yes**, limited as recommended. Once U8.4 lands this replaces UQ22's "open designs only"; subfolders are still not scanned. |
| UQ31 | When do U8 and A6 merge, given the `UQ17` freeze? | After the `0.1.0` tag, and after U7.2 and U7.3. | Default kept at UH6, 2026-12-26. **2026-12-27, owner: lift the hold.** U8 and A6 may be built and merged before the `0.1.0` tag, still after U7.2 and U7.3 and each task's own dependencies. A4.6 is a separate exception (mcp-plan.md AQ19). |
| UQ32 | If UD24 is approved, are Windows goldens still captured for the three-top-tab Toolbox (U7.4)? | No. U8.6 captures the new layout and replaces U7.4 and UH5. If UD24 is declined, U7.4 runs as written. | 2026-12-26, owner: approved UD24 at UH6; default kept, so U7.4 and UH5 are replaced by U8.6 and UH7. |
| UQ33 | Does a saved project include designs in subfolders (UD26)? | No, top level only. | 2026-12-27, owner: **yes**, include subfolders. Bounded by UK19. UQ30 is unchanged for the Toolbox's Project tab. |
| UQ34 | Does opening or saving a design save its folder as a project (UD26)? | No. It shows under "Recent folders" with "Add to projects". | Default kept (owner, 2026-12-27). |
| UQ35 | When does U9 merge, given the `UQ17` freeze? | After the `0.1.0` tag. | 2026-12-27, owner: **before the tag**. Each U9 task merges once reviewed and CI is green. U9.2 to U9.4 change Home, so its Windows goldens are captured again (U9.5, `docs/release-plan.md` RC3). |

## 14. Changes to the canvas and wiring plans

**Applied 2026-11-25 by U0.2** (PR #137; [canvas-plan.md](canvas-plan.md),
[canvas-roadmap.md](canvas-roadmap.md), [wiring-plan.md](wiring-plan.md),
[wiring-roadmap.md](wiring-roadmap.md) and [ROADMAP.md](../../ROADMAP.md) are now the source of
truth for these items).

| Where | Change | Status |
| --- | --- | --- |
| canvas-plan.md section 1 | Out of scope "the libraries UI" stays; add "the application shell: see ui-plan.md". | Applied (2026-11-25) |
| canvas-plan.md section 9, crate list | `omnia-app` line: "window shell; see ui-plan.md section 10". | Applied (2026-11-25) |
| canvas-plan.md section 9, `Doc` | Add `history_cursor`, `can_undo`, `can_redo`, `part_count`, `net_count` (UD6, UD18). | Already present (U2.1, PR #70) |
| canvas-plan.md section 9, `SheetCanvas` | Add `undo`, `redo`, `delete_selection`, `select_all`, `cut`, `copy`, `paste`, `zoom_step`, `set_wiring_prefs`, `focus_handle`; `Tool::ZoomArea`; the event type `CanvasHistory`. | Applied (2026-11-25; `undo`, `redo`, `delete_selection`, `zoom_step`, `focus_handle`, `CanvasHistory` already landed; remaining items sketched for their owning tasks) |
| canvas-plan.md INV6 | "and `omnia-app` (ui-plan.md UINV1)". | Applied (2026-11-25) |
| canvas-plan.md INV11 | "A hover, selection or drag-move change, or any shell-only change (ui-plan.md UINV2), does not notify `SheetView`." | Applied (2026-11-25) |
| canvas-plan.md Q2 | Note UQ6's shell overlay tokens in the same file. | Applied (2026-11-25) |
| canvas-roadmap.md Lanes | New lane `shell` owns `crates/omnia-app/` (ui-roadmap.md); `canvas` keeps `crates/omnia-canvas/`. | Applied (2026-11-25) |
| canvas-roadmap.md T3.2 | The harness (`xtask/src/golden.rs`, the comparison rule, `tests/golden/`) is created by ui-roadmap.md U1.9; T3.2 adds sheet fixtures and its own done-when to it. | Applied as note (T3.2 `done`; landed before U1.9, which extends the shared harness) |
| canvas-roadmap.md T4.3 | Also provide `select_all` (Ctrl+A is bound by the shell, UD3). | Applied as note (T4.3 `done`; `OverlayView::select_all` landed, `SheetCanvas::select_all` assigned to T5.6 before U5.1) |
| canvas-roadmap.md T4.5 | Also provide `zoom_step` and `Tool::ZoomArea` (drag a rectangle, zoom to it with the same animation), used by View and the toolbar. | Applied as note (T4.5 `done`; `zoom_step` landed, `Tool::ZoomArea` assigned to T5.6) |
| canvas-roadmap.md T5.1 | Follow-up for doc lane task U2.1: `history_cursor`, `can_undo`, `can_redo`. | Applied as note (T5.1 `done`; U2.1 landed in PR #70) |
| canvas-roadmap.md T5.2 | Declare the R, X, Y and W actions, resolved in key context `Sheet`; the shell's `ACTIONS` table reuses those types and generates each binding once (UD3). Provide `SheetCanvas::cancel`, which the shell's Esc (`NavCancel`, UD3, UQ14) calls. Ctrl+Z, Ctrl+Y and Del are bound by the shell (UD3), whose handlers call `SheetCanvas::undo`, `redo` and (T5.3) `delete_selection`; T5.2 provides `undo`, `redo` and the event type `CanvasHistory`, emitted sealed in opaque `CanvasHistoryEvent` after every effective edit, a drag's commit included, by the one gesture owner (`OverlayView`) that `SheetCanvas` delegates to while both show one document. Shell preconditions follow canvas-plan.md section 9 contract C1–C4: an `OverlayView` belongs to one window and is not remounted in another (C1); the shell subscribes only through `SheetCanvas::subscribe_history`, which drops an event for a document the canvas no longer shows at delivery (C2); a `SheetCanvas` does not subscribe to its own history (C3); and every gesture either commits once to its stamped document/revision while holding capture or ends with no edit and releases its capture in the window it took it in (C4). The keymap conflict test (UINV4) covers the combined shell keymap. | Applied as note (T5.2 `done`; already delivered in T5.2) |
| canvas-roadmap.md T5.3 | Provide `delete_selection`. | Applied as note (T5.3 `done`; already delivered in T5.3) |
| canvas-roadmap.md T7.1 | Ctrl+C, Ctrl+X, Ctrl+V are bound by the shell; T7.1 provides `cut`, `copy`, `paste`. | Applied (2026-11-25) |
| canvas-roadmap.md T7.3 | The floating frame, drag, stacking and focus come from ui-roadmap.md U4.1. T7.3 supplies the animated stub content inside that frame, keeps `bench run --script pan --instrument` and its done-when; `instrument_host.rs` holds the content only. | Applied (2026-11-25) |
| wiring-roadmap.md W2.3 | Also provide `SheetCanvas::set_wiring_prefs` (the move tool is the first consumer of `WiringPrefs`); ui-roadmap.md U5.4 calls it. | Applied (2026-11-25) |
| wiring-plan.md section 1 | Out of scope "a preferences window, persistence of preferences": add "provided by ui-plan.md UD14". | Applied (2026-11-25) |
| wiring-plan.md WD12 | Add: "Persistence and a settings surface are provided by ui-plan.md UD14. `WiringPrefs` is unchanged; the shell builds it through the checked constructor and applies it with `SheetCanvas::set_wiring_prefs`." | Applied (2026-11-25) |
| ROADMAP.md | Link ui-plan.md and ui-roadmap.md under stages 2 and 4; record UQ3 and UQ5 defaults against the open decisions on files and autosave. | Applied (2026-11-25) |


### S5.3 field meter navigation (2026-12-16)

The owner's implementation request for PR #322 adopts its floating XMM1 design (SD4).
The meter opts into bounded arrow navigation while it is the instrument key target,
without GPUI focus movement (UQ14). Escape cancels a dial gesture first; a subsequent
Escape follows the existing frame routing. Tab/Shift+Tab and Enter retain U4.5 behavior;
other instrument frames retain their existing navigation. The XMM1 body omits the shared
12 px content inset so the PR #322 geometry fits the existing 320 × 220 UK10 frame.
The header, drag/close handling and key target ownership stay in FloatingFrame.

### Design Toolbox layer visibility (2026-12-17)

**Applied 2026-12-17** with the U7 roadmap entries (UD22).

| Where | Change | Status |
| --- | --- | --- |
| canvas-plan.md D5 | Layer visibility: `LayerVisibility`, every flag on by default, a rendering preference outside `Doc`; grid and the four label kinds filtered at draw and hit time; layout kept for the full label set; hidden net labels leave the selection; hover, drag and edit on a hidden label cleared; one sheet repaint per change. | Applied (2026-12-17) |
| canvas-plan.md K9, K14 | Hidden labels take no place under the 700-label cap and are never hit. | Applied (2026-12-17) |
| canvas-plan.md section 9 | `LayerVisibility`; `SheetCanvas::set_layer_visibility` and `layer_visibility`. | Applied (2026-12-17) |
| canvas-roadmap.md | T8.2 Layer visibility, which U7.2 waits for. | Applied (2026-12-17) |
