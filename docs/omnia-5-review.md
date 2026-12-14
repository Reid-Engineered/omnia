# Omnia 5 · Recording review and implementation plan

13 December 2026 · omnia_5 recording · 34 annotations · Code baseline 1b0d9e87

Start with wiring. A path can look connected while bypassing a component. Prevent the bad edit before relying on ERC to explain it. Next, expose the existing diagnostics and make component moves easier to predict. Finish with current measurement and visual refinements.

This is a proposed backlog for product stages 2–4. The numbers below are local to this review. Existing roadmap IDs identify prior work. No completed tasks are reopened here.

## Evidence across the session

| Time | What the reviewer demonstrated or requested | Work |
| --- | --- | --- |
| 00:00–01:22 · annotations 1–13 | Small place-strip glyphs, especially the resistor. The source polarity marks look crowded under magnification. | 6 |
| 01:22–02:11 · annotations 14–19 | Sources rows look cramped. The same criticism applies across categories and recurs near 05:56. | 7 |
| 02:11–02:45 | Multimeter, Bode plotter and oscilloscope symbols need a consistency pass. The wire icon received positive feedback. | 8 |
| 02:45–03:34 | While arranging five resistors, the designator and value disappear during motion. Text can capture a drag intended for the part. | 4 |
| 03:34–05:36 · annotations 20–21, annotations 22–25 | A line runs through R1. The sketch distinguishes retracing an occupied span from crossing it at one point. Preserve crossings. | 1–2 |
| 05:36–06:56 · annotations 26–32 | A vertical line passes through R4 between both terminals. Inspect connectivity at commit and after undo. A screenshot alone cannot establish stored duplicate segments or the exact ERC error. | 1–2 |
| 06:56–07:45 | While connecting the meter, the reviewer wants the clear down-then-across path when across-first traverses a part. | 2 |
| 07:45–08:37 · annotations 33–34 | The bottom ERC count should open a readable list of electrical problems. | 3 |
| 08:37–09:50 | Ground is added, ERC clears, and XMM1 shows 2.142 V. The reviewer accepts the floating panel staying in place during camera movement. DC I shows a dash at 09:32. | 5, 8 |

Times and annotation numbers refer to the original review bundle. The recording and screenshots are kept outside the repository.

Review method — full-duration local speech transcription, sampled frames across the recording, all annotated screenshots and closer inspection of the wiring and meter sequences. Speech recognition can mishear terms. The written notes and on-screen state resolve the crossing distinction. No live reproduction or performance measurement was performed.

## Proposed changes and acceptance tests

### 1 · P0 · Define and enforce valid wire geometry

**References** — WD4, WD7, T6.1, D2, WINV3, WINV4, WINV10, INV2, TC-move-12/14. Start in `omnia-doc/src/{route,command,follow}.rs` under `crates/`.

First reproduce R1 horizontally and R4 vertically with both pin orders. Record proposed segments, accepted segments and net membership before and after each click. Current WD4 scores body penetration as a penalty. T6.1 merges collinear spans, so normalized storage can conceal a retrace attempt.

- Propose a hard exclusion for wire interiors through symbol bodies. Use transformed symbol geometry, exclude text and selection padding, and allow the intended terminal approach. Test boundary tangency, rotations, mirrors and pins inset from bounds before choosing the exact keepout. A valid external connection between two pins remains possible.
- Classify positive-length shared spans before normalization, including partial, reversed and same-chain retraces. Preserve single-point interior crossings without a junction, intentional endpoint joins and T branches. Keep the low-level union operation for callers that require it. Give interactive drawing a checked command path through `Doc::apply`, revalidated against the current revision.
- Apply the body rule to follow and segment drag candidates. Test moving a body onto a stationary wire and placing or pasting across one. Cover these entry points in separate owning tasks where needed. Preserve opening existing sheets and allow repairs without rejecting unrelated edits.

**Pass** — R1/R4 cannot be bridged through their bodies. Refusal leaves document, indices, connectivity and undo history unchanged. Valid edits undo and redo exactly. Rebuild fixtures in different insertion orders and compare geometry and net membership. Amend WD4 and document the precise D2/T6.1 boundary before changing behavior.

### 2 · P0 · Choose a clear bend and commit the preview

**Depends on 1** — T6.2, W3.1, WD5/6, TC-corner-01..04, INV5, INV11, B10, WINV4, WINV7. Main owner is `omnia-canvas/src/tool/wire.rs`.

Use the same validity check for pointer preview and click. WD6 locks the preferred axis until Space or commit, and already avoids locking onto an overlapping leg when departing from a wire. Keep that clause. Amend it to retain that preference whenever valid, try the other L only when blocked, and keep the original preference for subsequent motion. Space changes preference without bypassing validation. For a blocked straight path or two blocked bends, show the obstruction, keep the anchor and let the user add a waypoint. This limits the first release to existing straight and L previews. Update TC-corner-01..04 if the corner-lock behavior changes.

**Pass** — recreate 07:30 in both directions. The clear vertical-first route previews and commits identically. Test both-clear ties, both-blocked, explicit flip, Escape, chained clicks, snap changes and a document edit between preview and click. Check warm pointer-path allocations.

### 3 · P1 · Show electrical issues above the ERC indicator

**Selected design · 2026-12-13 · S3.1, S3.5, UK6, UK11, UD2, UD3, US2, UQ14, UINV2, UINV12** — Clicking the status dot or count, or activating it from the keyboard, opens an in-window popover above the indicator. Keep the current dock and canvas view in place. Use the same surface, dividers and two-line rows as dropdown E.

<img src="../design/boards/omnia-5-erc-issues.png" width="560" alt="Electrical rules check with two errors, one warning and a highlighted duplicate designator">

- Show errors first, then warnings, with counts and distinct severity icons. Give each issue a short title and a corrective hint. Scroll the list when space is limited, keeping the header and footer visible.
- Activate a row to focus and highlight its component. Cycle through multiple targets on repeated activation. Show sheet-wide issues without a navigation chevron. Never jump to a deleted target.
- Refresh from the active sheet’s debounced ERC results as edits land. Distinguish pending and stale results from a fresh check with no errors or warnings. Keep the popover open when the last issue clears.
- **Open Diagnostics** closes the popover and opens Results → Diagnostics for the full report. Escape dismisses the popover and restores the previous key target, normally the sheet, through `KeyTarget::Popover` (UD3, UQ14). Do not move GPUI focus to the indicator, because that refreshes the window and repaints the sheet (UG15, UINV2). Clicking outside dismisses it.

<img src="../design/boards/omnia-5-erc-clear.png" width="560" alt="ERC clear with no errors or warnings and Open Diagnostics still available">

[Editable FigCraft reference with both states](../design/omnia-5-erc.figcraft)

**Implementation** — Independent of wiring. Reuse the existing diagnostics and row navigation in `omnia-app/src/sim/{erc_bar,results_panel}.rs` and `workspace.rs`. Keyboard activation needs a new UINV12 tab stop in `erc_bar.rs` and `status_bar.rs`, covered in `tests/focus.rs`. The selected pill with its chevron is wider than `ERC_RESERVE` (96 px), so reconcile UK6 and UD12 (`HINT_MIN_BAR_WIDTH`, UTC-small) in the same PR.

**Pass** — Test mouse and keyboard activation before simulation with the dock closed and with Plot visible. Verify issue navigation, live updates with unchanged counts, transition to clear, tab switches, narrow windows, scrolling, dismissal and the footer action. Preserve UINV2 during pointer motion.

### 4 · P1 · Keep labels visible and make drag targets predictable

**Independent** — K14, K15, B10, WD11. Inspect `omnia-canvas/src/{input.rs,selection.rs,sheet/text.rs,overlay.rs,tool/move_.rs}`.

Draw designator and value once at the preview transform, including custom offsets, at zoom levels where text is normally visible. Reuse settled text layout. Preserve pin/wire priority and exact text bounds. Show the hovered drag target. Prefer the body where its visible stroke and a label overlap, and retain an explicit way to move overlapping text independently. Document any hit-order change with K14.

**Pass** — drag a single resistor and a rotated group, with default and moved labels. Verify no flicker, duplicate text or jump on release. Check intentional text-only drag, near misses, cancel and undo at multiple zooms.

### 5 · P1 · Connect current mode to a real branch

**Sequence after 3 for shared workspace ownership** — S3.4, SD4, SD10, HS3, STC-lin-01. Inspect `omnia-app/src/workspace.rs`, `sim/controller.rs` and `instruments/multimeter.rs`.

The result helpers accept an optional current trace. The workspace passes None for the recorded differential voltage setup. Two voltage nodes alone do not identify a unique branch. The observed dash is consistent with missing input. It does not establish a solver failure. `collect_run_probes` in `sim/controller.rs` requests only net voltages today, and `omnia-sim` accepts branch-current probes only on voltage-source branches.

Proposed first version — offer an explicit available branch-current trace selector in current modes. Display branch and direction. When unavailable, explain how to obtain a supported trace. Keep voltage leads unchanged. Never silently insert a short, guess a branch or display zero for missing data. SD10 already decides that XMM1 current mode lowers to a V = 0 ammeter, and HS3 tracks that lowering as a follow-up. This selector is an interim step toward SD10 and does not amend it. Request the selected branch current from `collect_run_probes`.

**Pass** — a 5 V source and 10 kΩ load yield 0.5 mA magnitude on the selected source branch, with sign checked against its reference direction. Verify DC (OP) and transient RMS using a known waveform, unsupported analyses, stale results and a removed branch. Repeat through the workspace UI. Return to DC V and verify the original differential reading.

### 6 · P2 · Use concept B for the placement toolbar

**Selected design · 2026-12-13 · UK3, UD17, U4.2** — Increase the 12 placement category icons from 18 to 22 px with a 1.45 px stroke. Keep the 30 × 30 px buttons, 50 px toolbar height, spacing and overflow behavior. Leave the wire tool and other toolbar groups unchanged.

<img src="../design/boards/omnia-5-toolbar.png" width="396" alt="Concept B with 22 px placement icons in the existing toolbar">

Redraw the source circle to give the polarity marks more room and widen the resistor zigzag. The detail below shows both at 3×.

<img src="../design/boards/omnia-5-toolbar-detail.png" width="180" alt="Enlarged source and resistor symbols">

[Editable FigCraft toolbar reference](../design/omnia-5-toolbar.figcraft)

**Implementation** — Scope the size change to the placement strip in `omnia-app/src/chrome/toolbar.rs` and its shared controls. Update the affected SVGs in `omnia-app/assets/ui/` and document the placement exception in UK3 and the 1.45 px stroke in UD17 in the implementation PR. UD17 keeps the twelfth category (`mcu`) on the vendored Tabler `cpu` icon. Concept B draws a custom chip, so add it as a custom SVG and record that in UD17.

**Pass** — Compare with concept B at 1× and 2× in both themes. Check normal, hover, active and disabled states for clipping and legibility. Verify unchanged hit areas and narrow-window overflow.

### 7 · P2 · Use concept E for part dropdowns

**Selected design · 2026-12-13 · U4.2, U3.3, U2.6** — Start with `omnia-app/src/parts/picker.rs`. Group related parts under quiet headings. Give every part a symbol, a left-aligned name and a short description on the second line. Highlight only the active row. Apply this pattern to category menus and shared In Use rows.

<img src="../design/boards/omnia-5-sources.png" width="316" alt="Concept E. Sources groups independent and dependent sources, with a description under each of the seven part names.">

[Editable FigCraft reference](../design/omnia-5-sources.figcraft)

**Preferences** — Add a **Show part descriptions in dropdowns** toggle. Default it to on for new and existing users. When off, collapse every row to a single line and vertically center the icon and name. Keep grouping, order, keyboard navigation and selection unchanged. Save the choice per user in `prefs.ron` under the Wiring category of UD14. Loading an older `prefs.ron` without the field defaults it to on and round-trips deterministically (UINV10).

**Pass** — Compare Sources against concept E at recording scale. Toggle descriptions both ways without restarting, then verify the setting survives relaunch. Check long names, scrolling, screen-edge placement, keyboard navigation, Escape restoring the previous `KeyTarget` without moving GPUI focus (UD3, UQ14) and correct part placement in both modes.

### 8 · P2 · Align instrument symbols and meter presentation

**Needs a human design selection before code · UK4, UK10, UD17, U4.1, S3.2, S3.3, S3.4** — compare strip SVGs, placed instrument symbols and floating views separately against approved design assets. Track missing artwork explicitly. Review XMM1 first, then Bode and scope. The recording requests a refreshed module without specifying a replacement layout. Preserve panel anchoring, terminal locations, polarity, saved identities and probe bindings.

Like items 3, 6 and 7, start implementation only after the owner selects a design for each surface.

**Pass** — once a design is selected, compare captures against it at toolbar and schematic sizes. Reopen a wired sheet and verify the same connections and readings while panning and zooming.

### 9 · P1 · Place probes directly on the schematic

**Design follow-up after the recording · SD10, SD11, SK12, ERC005, UK4, UD3, UD17, UINV4** — Activate Probe from the existing drafting dock button, and add a new unmodified P binding scoped to `KeyContext::Sheet`. `window.instrument.probe` has no binding today. Use the selected option 2 icon with the curved lead and staggered V/A. Preserve the button and three-icon instrument strip. Turning the button from an instrument toggle into a placement tool with a Probes inspector updates UK4, UD3, UD17 and UINV4.

<img src="../design/boards/omnia-5-probe-icon.png" width="88" alt="Curved test lead with raised V, slash and lowered A">

[Toolbar SVG](../design/omnia-5-probe.svg) · [Editable FigCraft inspector, readout states and icon](../design/omnia-5-probe.figcraft)

**Selected on-circuit design** — Place the outlined tip directly on the measured wire. Reuse the toolbar probe’s handle, guard and needle silhouette. Keep the V/A lettering on the toolbar only. A single curved cable in the trace color connects the handle to the edge of its readout. Omit marker bubbles, grip details and shading.

![Two voltage probes with color-matched cables and expanded and compact readouts](../design/boards/omnia-5-probe-leads.png)

[Editable FigCraft voltage example · Study A Graphite workspace](../design/omnia-5-probe-leads.figcraft). The displayed traces are illustrative. Its V1 and V2 labels are superseded by PR1 and PR2 below. The same lead treatment applies to branch current, with a separate arrow showing positive direction.

![PR1 measuring loop current in the selected branch](../design/boards/omnia-5-probe.png)

- **Place** — Highlight the target before committing. Voltage measures a net against ground or a chosen reference. Differential measures the first point minus the second. Current requires a branch and a visible direction arrow. If the target is ambiguous, ask the user to choose a branch. Escape cancels incomplete placement.
- **Inspect** — Number probes PR1, PR2 and so on. Match each readout to its inspector row by ID and color. Support renaming, recoloring, hiding and removing probes. Let users drag, pin and collapse a readout independently of its electrical anchor. Open in Results selects the corresponding trace.
- **Measure** — Show the signed reading, peak-to-peak, AC RMS with the DC offset removed, DC component and frequency when available. Reverse changes the arrow and signed values together. Show unavailable data as a dash and mark stale results after edits. Keep live updates local to readouts under SD11.
- **Architecture** — Decide before splitting tasks: whether placed probes persist in `.omnia` (a D2 schema change) or stay session state; which canvas layer draws leads and live readouts so streaming keeps zero SheetView paints and zero warm allocations (SD11, INV11, B10); and how the Probes inspector coexists with the UK11 Toolbox and part inspector. Name the owning crates and files in the roadmap entries.
- **Integrate** — Coordinate with item 5 on branch binding and trace availability. Respect the SK12 channel limit and ERC005 validation. Keep the circuit topology intact when selecting a trace. Any new sensing model requires an explicit simulation plan decision.

**Pass** — The illustrated 6 V loop has 390 Ω, 560 Ω and 1.2 kΩ in series. Expect 2.79 mA rounded, then −2.79 mA on reversal. Steady DC has zero peak-to-peak and AC RMS, with frequency unavailable. Drag and collapse the readout, then pan and zoom. The tip must stay on its target and the cable must follow the card edge without creating an electrical junction. Verify differential polarity, ambiguous branches, deleted targets, stale data and toolbar legibility at 1× and 2×. These are expected values for the mockup, not measured solver results.

## Delivery

Create follow-up entries in the owning roadmaps before implementation. Split by file ownership, one worktree and PR per task. Schedule 1 → 2 first, 3 → 5 for the shared workspace, 9 alongside 5 after agreeing on branch binding, and 4, 6–8 independently where ownership allows. Update plan decisions and signatures in the same PR as their changes. Respect human checkpoints.

Replay the five-resistor session from a blank sheet through ERC, grounding and meter mode changes. Retain before/after screenshots and connectivity assertions. Run all five standard AGENTS checks plus each task’s targeted tests. Use Windows for golden images and Orion for budget certification. Obtain independent review before merge.
