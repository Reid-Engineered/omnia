# Design Toolbox implementation plan

17 December 2026 · selected design: **A · Three tabs** (owner, 2026-12-17)

This proposal accompanies the [Design Toolbox study](../design/omnia-toolbox-variations.figcraft).
The owner locked the three-tab direction on 17 December 2026: the Toolbox dock gets a **Toolbox**
header, an Inspector / Project / Visibility tab bar and one active pane. Directions B and C
remain on the comparison board as alternatives only. The mockup frames are 260 × 718, at the
default `UK11` Toolbox width, and use the existing Theme tokens.
[A · every tab board](../design/boards/omnia-toolbox-a-tabs.png) ·
[all three directions](../design/boards/omnia-toolbox-variations.png).

This is implementation guidance. It changes no shipped UI, document format or solver. The
authoritative entries now live in the plans (2026-12-17): `UD22`, `UK15`, `UINV15`, `UINV16`
and `UQ22`–`UQ28` in [ui-plan.md](plans/ui-plan.md), tasks `U7.1`–`U7.4` and checkpoint `UH5`
in [ui-roadmap.md](plans/ui-roadmap.md), `D5` in [canvas-plan.md](plans/canvas-plan.md) and
task `T8.2` in [canvas-roadmap.md](plans/canvas-roadmap.md). Where this page and a plan
differ, the plan wins.

<img src="../design/boards/omnia-toolbox-a-tabs.png" width="520" alt="A · Three tabs: Inspector, Project and Visibility in Graphite and Gray">

## What exists today

- The Toolbox dock is left of the sheet (`UK11`). Its content is
  [`PartInspector`](../crates/omnia-app/src/panels/inspector.rs), mounted with `StubPanel::set_content`
  ([panels/mod.rs](../crates/omnia-app/src/panels/mod.rs)). `PartInspector` draws its own
  "Inspector" title and 12 px padding. The workspace keeps its handle for selection syncing, the
  double-click `PartActivated` path (`inspect_part`) and tests.
- Selection-target tracking runs only while the Toolbox is open (`UB5`); double-clicking a part
  opens the dock and focuses the primary field. Closing the dock flushes valid inspector drafts.
- One `.omnia` file is one design with one sheet (`UQ3`), and the document has no hierarchical
  sheets (`UQ3`; the parts plan excludes hierarchical sub-sheets). Home's projects are folders
  derived from recent files. The workspace holds open documents in tabs;
  there is no project file or hierarchy model.
- [`SheetView`](../crates/omnia-canvas/src/sheet.rs) draws the grid, wires, symbols, instrument
  parts and the four label kinds in [sheet/text.rs](../crates/omnia-canvas/src/sheet/text.rs):
  designators, values, net labels and pin numbers. Label visibility already follows the K9/D5
  zoom thresholds and the 700-label cap. No layer-visibility state exists.
- Canvas render preferences follow `Prefs` in `prefs.ron` → the workspace's `RenderPrefs` →
  `SheetCanvas` → `OverlayView`/`CachedSheet` → `SheetView`. `always_draw_sprites` and
  `wire_hops` are the existing examples. They are user-level and additive, with serde defaults
  and round-trip coverage (`UINV10`); there are no per-document preferences.
- No ERC marks, placed probe overlays or text notes are drawn on the sheet. ERC has its status
  pill, issues popover and Diagnostics; Probe is an instrument, not a placed probe layer;
  annotations do not exist.

## Locked design and proposed first-release scope

The locked direction is the tab structure and its layout. The first release can show only the
data the product can back:

| Tab | First implementation | Not in this pass |
| --- | --- | --- |
| Inspector | The existing part inspector body: empty, summary and one-part states, fields, scroll and the Enter/Esc footer. | Changes to field semantics or validation. |
| Project | A read-only tree of open designs, grouped by parent folder; the active design's one sheet and its Instrument-class count; selected-sheet summary; search. | Closed files, filesystem scans, a new project file model, hierarchical sheets (`UQ3`), project editing. |
| Visibility | Designators, Values, Net names, Pin numbers and Grid, with a visible count and Restore all. | ERC marks, Probes and Notes until those features draw on the sheet. |

The study's "Oscillator studies", its sibling designs and the counts are illustrative. The
implementation must not invent project members, sheets, instrument counts or labels that the
document does not have. The reference's project and hierarchy content becomes real when the
project and hierarchy models do.

## 1. Toolbox shell and the Inspector tab

- Add `panels/toolbox.rs` with a `ToolboxPanel` view and make it the Toolbox `StubPanel` content.
  The outer dock keeps `dock-toolbox`, `KeyContext::Panel`, `PANEL_RADIUS` and the `UK11`
  sizing (default 260 wide, resizable 200 to 480, collapsing to keep the sheet at least
  320 × 240); 260 × 718 is only the mockup frame. The new view owns the header, tab bar and pane.
- Header and tabs: "Toolbox" in Chakra Petch SemiBold (`UK7`) with the `view.toolbox` shortcut
  chip taken from the live keymap (`UQ11`), then the Inspector / Project / Visibility tab bar.
  The bar uses the study's inset track and raised active pill. It is a `Role::TabList` of
  `Role::Tab`s with selected state, following the Home filter and Results tabs. Each tab is a
  `UINV12` stop; pointer activation happens on release without moving GPUI focus (`UG15`,
  `UG16`, `UQ14`), and Enter or Space activates a focused tab. Focus stays on the selected tab;
  Tab moves into the pane. No new global shortcuts.
- Split the existing chrome: remove the Inspector title and outer padding from `PartInspector`;
  keep its body, fields, scroll, footer and selectors (`inspector`). The Inspector pane is that
  body. A hidden pane renders zero times and contributes no focus stops; only the active pane is
  mounted. Existing inspector tests keep their behavior except for the moved title.
- State: `ToolboxTab { Inspector, Project, Visibility }` lives in the Toolbox for the window;
  default Inspector. Ctrl+1 keeps its open/close behavior, and reopening keeps the current tab.
  Tab state is not written to `.omnia` or `prefs.ron`.
- Workspace: keep the `PartInspector` handle and add the Toolbox panel. `sync_inspector` and
  `Document::set_track_selection_target` run only while the dock is open and the Inspector tab
  is active (`UB5`). Switching to Inspector syncs the active document. `inspect_part` switches
  to Inspector before focusing the primary field, preserving `UD12`'s double-click behavior.
  Selection changes while Project or Visibility is active do not switch tabs.
- Hidden focus: switching away from a pane that holds GPUI focus uses the close-Toolbox path
  (`flush_valid_drafts`) and never leaves a hidden text field focused. A tab change with focus
  elsewhere leaves focus alone. `UQ14`/`UQ15` account for any window refresh that a necessary
  focus move causes; it is not hidden in a paint count.
- Tests: `tests/focus.rs` and `UINV12` gain the tablist and visible-pane stops; hidden panes
  expose none. Headless tests cover defaults, each tab, only one pane rendering, hidden panes
  rendering zero, selection tracking on/off, `PartActivated`, close/reopen, draft flushing and
  the moved title. Paint tests assert 0 `SheetView` paints for hovering and switching tabs with
  pointer input. Opening or closing the dock resizes the sheet and is held to `UB3`'s at most
  one sheet paint per frame; keyboard entry that moves real focus is held to `UG15`/`UQ14` and
  counted as the refresh it causes, not as zero.

## 2. Layer visibility

Visibility is a rendering preference, not document data. It must not dirty the document, create
undo entries, autosave, or invalidate ERC and simulation results.

- Add a `VisibilityPrefsFile` to `Prefs` with designators, values, net names, pin numbers and
  grid, all defaulting to on. Store it in `prefs.ron`; use serde defaults so older files load and
  round-trip deterministically (`UINV10`). Extend `RenderPrefs` and the canvas sync path. These
  are user-level preferences: one change applies to every open sheet, and only visible sheets
  paint. The Visibility tab is the control surface in this pass.
- Add `LayerVisibility` (the same five flags, all on by default) to `omnia-canvas`. Thread it
  through `SheetCanvas`, `OverlayView`, `CachedSheet` and `SheetView` the same way `wire_hops`
  travels today, including the push-before-overlay tracking. Every `SheetView` used by the live
  sheet, overlay, drag/follow labels and cached sheet must see the same value.
- Filter at draw and hit time:
  - `draw_background` skips grid dots when grid is off; the paper stays.
  - `sheet/text.rs` excludes designator, value, net-label and pin-number candidates by flag.
    Label layout is still computed for the complete label set so other labels do not move;
    hidden labels do not enter K9's shared 700-label cap, the overlay follow/drag text, or hit
    testing. `K9`/`D5` zoom thresholds and the label caps still apply to what remains visible.
  - Hiding designators or values removes only the text; the part remains selectable and its pins
    still hit. Hiding net labels makes them unselectable; clear a selected net label when its
    layer goes off. Hidden text never starts a drag or edit. Clear a hover, drag or edit that
    targets a label whose layer just turned off.
- Toggling writes one preference and requests one repaint of the active sheet. Other open sheets
  adopt the value and paint when they become active. The operation must not change the document,
  undo history, save state or simulation results.
- UI: checkboxes (`Role::CheckBox`) in the study's groups, with the visible-layer count and
  Restore all. The rows for ERC marks, Probes and Notes are added when those drawing features
  exist; the first release shows only the five backed layers. Restore all sets the backed flags
  to on.
- Tests: canvas tests for each label kind, the grid, hit testing, the cap and LOD thresholds, the
  overlay/cached-sheet agreement and the absence of new warm allocations; app tests for preference
  defaults, round trips, backward compatibility and applying to every open canvas without
  document or simulation side effects. Paint tests assert one sheet repaint per toggle and no
  additional repaint for checkbox hover; moving focus between checkboxes is held to the
  `UG15`/`UQ14` refresh.

## 3. Project tab

The tree is derived UI, not a project file.

- Inputs: the open `Document`s in tab order, their cached names, paths, counts and the active
  index; the active document's Instrument-class part count. The workspace feeds the cached
  project view on tab changes and the relevant `DocumentEvent`s. It must not read `Doc` per paint
  or scan a directory.
- Group open designs by parent directory and name each group by the folder. Keep groups in order
  of first appearance in the tab list. Untitled designs share one synthetic group. The tree shows
  only open designs; it never shows or opens a closed file.
- Rows: folder rows with a count of open designs; design rows with the active design's mint dot;
  and, under the active design, one Sheet 1 row (`UQ3`) and an Instruments row counting
  Instrument-class parts. Use the same Instrument classification as the sheet's instrument
  drawing, not the floating instrument frames. The active design auto-expands; the active sheet
  row is selected. The `Sheet` summary card uses the active part/net counts and the file name.
  "Sheet 1" and "schematic" are UI labels until sheets have names. If a count is unavailable,
  hide it rather than showing a placeholder.
- Interaction: a design row activates that design through the existing `Workspace::activate`
  path, which is also what the tab strip calls. Chevrons only expand or collapse. There is no
  rename, close, create or drag in this tree. The search field filters folder, design and sheet
  names; it never changes the active design. An empty result shows a quiet empty state.
- Keyboard and accessibility: use the `Tree` and `TreeItem` roles that the pinned GPUI
  re-exports from AccessKit, with button roles for chevrons. Folder and design rows,
  and the search field, are `UINV12` stops; Enter or Space activates, Left/Right
  expands or collapses, and row pointer activation moves no focus (`UQ14`). Collapsed rows
  contribute no stops. The search field is a normal text field and takes focus when clicked.
- Tests: grouping and order (including cross-folder, untitled, closed tab, rename and count
  changes); activation matches a tab-strip click; search; focused, collapsed and hidden rows;
  no sheet paints on hover, expand or search; the empty state; both themes; goldens.

## Plan changes before implementation

- `ui-plan.md`: add the locked A direction and a new `UD` decision for the tabbed Toolbox, its
  state and these rules; extend the `UD12` Inspector bullet and the `UD4` file tree; add the new
  selectors; add the `UINV12` stops; record the visibility preferences and the Visibility tab as
  their control surface; add the defaults below as open questions if the owner wants them
  tracked; update `UQ17` and the visual-baseline note.
- `ui-roadmap.md`: create the follow-up entries for the tasks below, with `Read` including this
  plan and the FigCraft study.
- `canvas-plan.md` and `canvas-roadmap.md`: record layer visibility's interaction with K9/D5,
  the 700-label cap, hit testing and the propagation path; create the canvas entry.
- Keep the study as the visual reference and use only existing Theme tokens. The Windows shell
  goldens (`UB8`, `RC3`) need recapturing on Windows after the tabs land. Reference runs remain
  the Orion owner's.

## Suggested delivery split

Create the roadmap entries before implementation. Split by file ownership so each PR is
independently reviewable; every PR uses one worktree and updates the plan rows it implements.

| Order | Lane | Scope | Depends on | Main ownership |
| --- | --- | --- | --- | --- |
| 1 | app | Toolbox shell, header, tab bar, Inspector pane refactor, workspace tab state, focus tests | nothing | `panels/toolbox.rs` (new), `panels/inspector.rs`, `panels/mod.rs`, `workspace.rs`, `tests/focus.rs` |
| 2 | canvas | `LayerVisibility` filters for the grid, four label kinds, hit tests and overlay/cached sheet | none; agree the type first | `crates/omnia-canvas/src/lib.rs`, `input.rs`, `sheet.rs`, `sheet/text.rs`, `overlay.rs` |
| 3 | app | visibility preferences, canvas sync, Visibility tab, checkboxes and Restore all | 1, 2 | `persist.rs`, `workspace.rs`, `panels/toolbox.rs`, `panels/visibility.rs` (new), a checkbox widget if none is reusable |
| 4 | app | Project tree, search, sheet summary and navigation | 1 | `panels/project.rs` (new), `workspace.rs`, read-only `document.rs` getters if missing, `tests/focus.rs` |

The shell can merge before the panes are populated if Project and Visibility show a quiet empty
state; do not ship invented rows or nodes in the meantime. The canvas work and the Project tab
can run in parallel after their interfaces are agreed.

## Verification before shipping

- Every implementation PR runs the five standard AGENTS checks and adds the focused tests above.
  It preserves the `UB3`, `UB5`, `UINV2` and `UQ14` paint and focus counts.
- Recapture the shell goldens on Windows in both themes at 100%, 125% and 150%, with the Toolbox
  closed and open on each tab. Do not use macOS or Linux renders as golden evidence.
- A visibility toggle paints the active sheet once; switching tabs and hovering do not paint it,
  and moving through the project tree paints it no more than the `UG15` focus refresh allows.
  If a shell repaint budget is affected, run the relevant benchmark campaign on the reference
  machine; only Orion certifies a budget.
- Obtain independent review from a different person or model before merge.

## Proposed defaults

These are proposed defaults for the implementation. They are now `UQ22`–`UQ27` in
[ui-plan.md](plans/ui-plan.md) (2026-12-17), with `UQ28` added for the merge timing; the owner
can replace them before code starts.

| Question | Proposed default |
| --- | --- |
| What does the Project tree contain? | Open designs only, grouped by parent folder. Closed files and directory scanning are a later project-browser feature. |
| Where does layer visibility live? | User-level `prefs.ron` values, all on by default. No per-document state and no `.omnia` schema change. |
| What about the ERC marks, Probes and Notes rows? | Omitted until their drawing exists; then they join the Visibility tab. |
| Does the active tab survive relaunch? | No. It belongs to the window and defaults to Inspector. |
| Does selecting a part switch tabs? | Only `PartActivated` (double-click) switches to Inspector and focuses the field. A plain selection does not. |
| What is the Instruments count? | Instrument-class placed parts in the document, not open floating instrument frames. |
