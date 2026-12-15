# Schematic wiring: roadmap for agents

The task list for wiring behaviour. The reference for every `W`-prefixed id used here (`WB`,
`WK`, `M`, `WD`, `WINV`, `TC`, `WQ`) is [wiring-plan.md](wiring-plan.md). Ids without a `W`
(`B`, `K`, `D`, `INV`, `Q`, `T1.1`…) are in [canvas-plan.md](canvas-plan.md) and
[canvas-roadmap.md](canvas-roadmap.md).

This roadmap runs beside the canvas roadmap, not after it. Most tasks here wait for a canvas
task; the table under "Where each task fits" says which.

## How to work a task

The same five steps as the canvas roadmap: pick a `todo` task whose dependencies are `done`,
mark it `doing`, read what **Read** names, do **Do** inside **Owns**, run the checks, mark it
`done` and add a log entry at the end of this file.

Statuses: `todo`, `doing`, `done`, `blocked (reason)`, `needs-human`.

## Rules

Canvas roadmap rules 1 to 12 all apply, with branch names `task/<id>-<slug>`, for example
`task/W1.2-runs`. Four more:

13. **Build from the plan.** The rules are in wiring-plan.md sections 5 to 8. This
    documentation change includes only the two wiring Markdown files (WQ8).
14. **Test the specified result.** A test asserts the result in the `TC` table. Manual
    observations at HW2 are logged; changes to the specified behaviour require owner review.
15. **A shared file has one owner at a time.** Several tasks here extend a file a canvas task
    creates (`snap.rs`, `route.rs`, `command.rs`, `tool/move_.rs`, `tool/wire.rs`,
    `selection.rs`). Do not start such a task until the canvas task is `done` and merged.
16. **Keep both plans true.** If a task changes a constant, decision or signature, update
    wiring-plan.md in the same pull request, and canvas-plan.md too if section 13 of the
    wiring plan lists it.

## Standard checks

The canvas roadmap's: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace`, `cargo deny check`.

## Milestones

| # | Delivers | Gate task | Gated |
| --- | --- | --- | --- |
| W0 | References in the repository, owner decisions, both plans consistent | W0.3 | HW1 |
| W1 | Document-side foundations: preferences, runs, snap rules, validator, route candidates | W1.5 | WINV3, WINV7, WINV10, WB5 |
| W2 | Wires follow moved parts | W2.5 | WB1 to WB4, WB7, WINV1, WINV2, WINV4 to WINV6, WINV8, WINV11 |
| W3 | Wire tool corner, segment drag, rubber-band modes, delete with wires, labels on runs | W3.7 | WB6, WINV9 |
| W4 | Scenario fixtures, manual validation, the router decision, final report | W4.5 | All |

## Where each task fits

| Wiring task | Waits for (canvas) | Can start |
| --- | --- | --- |
| W0.1, W0.2 | nothing | now |
| W1.1, W1.2 | T2.1 (done) | now |
| W1.3 | T4.2 | canvas milestone 4 |
| W1.4, W1.5 | T6.1 (and T2.2 through it) | canvas milestone 6 |
| W2.1, W2.2 | T5.1, plus HW1 | canvas milestone 6 |
| W2.3 | T5.3, T6.2 | after T6.2 |
| W2.4, W2.5 | T5.4, T6.4 | after T6.4 |
| W3.1 | T6.2 | after T6.2 |
| W3.2, W3.3 | T5.1, T5.3 | after W1.4 |
| W3.4 | T4.3 | canvas milestone 4 |
| W3.5 | T5.3 | after W1.2 |
| W3.6 | T7.2 | canvas milestone 7 |
| W4.x | T6.4 | after W3.7 |

## Dependency overview

```
W0.1 -> W0.2 [HW1] -> W0.3
T2.1 -> W1.1, W1.2
T4.2 -> W1.3
T6.1 -> W1.4 -> W1.5
W1.1 + W1.2 + W1.5 + T5.1 + HW1 -> W2.1 -> W2.2 -> W2.3 -> W2.4 -> W2.5
T6.2 + W1.3 -> W3.1
W1.4 + T5.1 -> W3.2 -> W3.3
T4.3 -> W3.4            W1.2 + T5.3 -> W3.5            T7.2 + W2.2 -> W3.6
W3.1 + W3.3 + W3.4 + W3.5 + W3.6 -> W3.7
W3.7 -> W4.1 -> W4.2 [HW2]       W2.4 -> W4.3 [HW3] -> W4.4 (optional)       -> W4.5 [HW4]
```

The `doc` lane tasks (W1.1 to W1.5, W2.1, W2.2, W3.2, the doc half of W3.5 and W3.6) have no
UI framework dependency and can run ahead of the `canvas` lane.

## Human checkpoints

| ID | When | What the owner does |
| --- | --- | --- |
| HW1 | W0.2 | Answers WQ1 (canvas Q6). Answers WQ2 to WQ8 or leaves their defaults. Milestone W2 does not start without a "yes" to WQ1. |
| HW2 | W4.2 | Performs the `TC` scenarios marked "MT" manually and records the observed results. About an hour. |
| HW3 | W4.3 | Reads WB7's measured refusal rate and decides whether the router (W4.4) is built. |
| HW4 | After W4.5 | Reads the final wiring report. |

---

## Milestone W0: references and decisions

### W0.1 Check the reference · done
- Lane: bench · Depends: none · Read: wiring-plan.md section 1 (implementation rule), WQ8
- Do: check that the wiring plan contains the information needed to implement its rules.
- Done when: the plan is self-contained and the implementation rule is recorded.

### W0.2 Owner decisions · done → HW1
- Lane: any · Depends: W0.1 · Read: wiring-plan.md sections 6 and 12
- Owns: wiring-plan.md section 12
- Do: set this task to `needs-human`. The owner answers WQ1 to WQ8. Record each answer in
  section 12 with its date, the way canvas Q4 was recorded.
- Done when: WQ1 has an answer. If it is "no", set W2.1 to W2.5 to `blocked (WQ1)` and log it;
  the rest of the roadmap still stands.

### W0.3 Make both plans agree · done
- Lane: any · Depends: W0.2 · Read: wiring-plan.md section 13
- Owns: canvas-plan.md (Q6, section 9, INV2), canvas-roadmap.md (T4.2, T4.3, T5.1, T6.1, T6.2,
  T6.3, T7.2, dependency overview)
- Do: apply every row of section 13, using the owner's answers from W0.2. Change no canvas
  task that is already `done`; if a row touches one, log it and add a follow-up line to the
  wiring task that will make the change in code.
- Done when: no statement in the canvas files contradicts a `WD`; T6.3 points at W2.1 to W2.5;
  section 13 of the wiring plan is marked applied with the commit.

## Milestone W1: document-side foundations

### W1.1 Wiring preferences · done
- Lane: doc · Depends: T2.1 · Read: WD3, WD12, WK2, WK3, WK10
- Owns: `crates/schematic-doc/src/prefs.rs`
- Do: `SelectMode`, `WiringPrefs` with the WK10 defaults, `FollowPolicy`, and the function
  that turns preferences plus the modifier state into a policy. A threshold below 1 is
  rejected at construction.
- Done when: unit tests cover the defaults, the rejected threshold, and the truth table of
  "does this part follow" over follow on/off, count below/at/above the threshold, and
  modifier up/down (assert all 12 rows).

### W1.2 Runs · done
- Lane: doc · Depends: T2.1 · Read: WD1, WD2, WD3, D2
- Owns: `crates/schematic-doc/src/run.rs`, and a label-by-point lookup in `points.rs` or `doc.rs`
- Do: `Anchor`, `Run`, `Doc::run_through`, `Doc::runs_at`, `Doc::connected_pins`, and
  boundary-point discovery for a set of selected items. A label's point must be findable
  from the point map's side; add the lookup the walk needs. Use the crate-private insert
  functions to build test documents (commands are T5.1).
- Done when: property tests on generated sheets show that every wire belongs to exactly one
  run, a run's interior points are all corners in WD1's sense, and its two ends are anchors;
  `connected_pins` equals a brute-force count (TC-count-01, TC-count-02); for a random
  selection, the affected runs found are the same set whatever the order of the selection
  (WINV8); a criterion bench records `runs_at` on `10k` once T2.4's generator exists (log
  "not measured" until then).

### W1.3 Snap rules · done
- Lane: doc · Depends: T4.2 · Read: WD5, WK4, WINV7
- Owns: `crates/schematic-doc/src/snap.rs` (after T4.2)
- Do: bring `snap` to WD5: the class ranking, inclusive radius, `i64` distance ties then
  lowest id, the body projection moved to a grid point on the segment, and the `Junction`
  class in the result. Add `bench hit --snap`.
- Done when: the WINV7 property test passes, including a variant that rebuilds the same
  sheet with items inserted in reverse and expects the same snap result; TC-snap-01 to
  TC-snap-08 pass as unit tests; `bench hit --sheet 10k --snap` reports p99 < 0.2 ms (WB5;
  reference machine for the gate).
- Follow-up (W0.3, from T4.2): applies WD5 ties, grid-snapped body projection, and the
  `Junction` class to T4.2's `snap.rs` (PR #41).

### W1.4 Normal form and the validator · done
- Lane: doc · Depends: T6.1 · Read: WD4, WD9, WINV3, INV2
- Owns: `crates/schematic-doc/src/route.rs` (after T6.1); W1.4 owner-approved extension
  (2026-11-16): local Delete integration in `command.rs`, existing inverse documentation
  in `undo.rs`, and D2 in canvas-plan.md.
- Do: `check_new_wires` (WD4's three validity rules, returning the `Blocker`); make T6.1's
  merge keep a point that carries a label; a debug-only `Doc::assert_normal_form` used by
  every later wiring test.
- Done when: the WINV3 property test passes over random `AddWires` and `Delete` sequences;
  a test plants each kind of blocker (foreign pin, foreign end, overlap, off-sheet) and gets
  the matching `Blocker`; a wire that only crosses a foreign wire's interior is accepted and
  the two stay in different nets (INV2).

### W1.5 Route candidates · done
- Lane: doc · Depends: W1.4 · Read: WD4, WK1, WK5, WK6, WINV10
- Owns: `crates/schematic-doc/src/route.rs`
- Do: `route(doc, a, b, first_leg, out)`: enumerate WD4's candidates in order, validate each,
  score, return the winner or the blocker of the best-scoring invalid candidate. No
  allocation once `out` and the scratch buffers have capacity.
- Done when: property tests show that every returned route is orthogonal, on the lattice,
  in normal form, connects exactly `a` and `b`, and passes `check_new_wires` (WINV10); the
  same inputs always give the same route; hand-built cases cover straight, each L, an L
  blocked by a pin so the other L wins, both L blocked so a dogleg wins, and a part body in
  the way (TC-move-12); a criterion bench records the time for one `route` on `10k` and on
  `dense`.

## Milestone W2: wires follow moved parts

HW1 answered WQ1 "yes" on 2026-11-16 (W0.2); this milestone is unblocked.

### W2.1 The follow planner · done
- Lane: doc · Depends: W1.1, W1.2, W1.5, T5.1, HW1 · Read: WD2, WD3, WINV6, WINV8
- Owns: `crates/schematic-doc/src/follow.rs`
- Do: `Isometry`, `FollowPlan`, `FollowError`, `plan_follow`. Steps in WD3's order: boundary
  points, affected runs, rigid, policy, follow, detach. Sort runs by a key taken from
  geometry (their boundary point, then far end), not from ids or input order. Labels are
  W3.6; here a run's labels are carried through rigid moves and otherwise left in place.
- Done when: the WINV6 and WINV8 property tests pass; unit tests reproduce TC-move-01 to
  TC-move-13 and TC-move-15 to TC-move-17 at plan level (the plan's wires and fates, no
  command yet); `plan_follow` on a selection with no boundary points returns an empty plan
  and allocates nothing.

### W2.2 Move and Reorient with follow · done
- Lane: doc · Depends: W2.1 · Read: WD3, WINV1, WINV2, WINV4, INV4, INV10
- Owns: `crates/schematic-doc/src/command.rs`, `undo.rs` (after T5.1)
- Scope approved 2026-11-17: mechanical caller migrations in document tests and the
  command benchmark, plus the WB3 benchmark. Windows checks only; no Orion runs.
- Scope extended 2026-11-23: the owner ran the Orion WB3 campaigns, and the WB3
  optimisation changed `follow.rs`, `route.rs`, `index.rs`, `points.rs` and `run.rs`
  (owned by W1.1, W1.5 and W2.1, all `done`) on this task's branch, merged at the
  owner's direction (PR #115).
- Implementation, property/allocation checks, and Orion WB3 reference campaign complete.
  The 2026-11-23 round 2 Orion campaign (`29d25b2`) measured a median pass p99 of
  1.815 ms (range 1.658–2.475 ms, median p50 1.531 ms), passing WB3's < 2 ms budget
  (down from 51.151 ms baseline and 3.813 ms round 1). See `docs/measurements/W2.2.md`.
- Do: `Move` and `Reorient` carry a `FollowPolicy`; `apply` calls `plan_follow`, applies the
  plan and the move as one change, splits wires under landed pins and ends (TC-move-14),
  normalises, and pushes one inverse that restores every removed wire under its old id. A
  `FollowError` returns before anything changes.
- Done when: property tests pass over random sheets and random moves and reorientations for
  WINV1 (compare the partition of pins before and after, in follow mode), WINV2 (detach
  mode), WINV4 (refusals and undo, ids included) and INV10 after every step; a criterion
  bench shows a `Move` of 100 parts with follow on `10k` under 2 ms (WB3; reference machine
  for the gate).
- Follow-up (W0.3, from T5.1): adds `follow: FollowPolicy` to T5.1's merged `Command::Move`
  and `Command::Reorient` (until W2.2, every run detaches).

### W2.3 Move tool: preview, modifier, refusal · done (Orion Alt-drag check waived by owner 2026-12-07)
- Lane: canvas · Depends: W2.2, T5.3, T6.2 · Read: WD11, WD12, WK3, WK7, WINV5, WINV11, D7, ui-plan.md UD14
- Owns: `crates/schematic-canvas/src/tool/move_.rs` (after T5.3), `overlay/follow.rs`, and `SheetCanvas::set_wiring_prefs` in `input.rs` (coordinator-widened 2026-11-26: `crates/omnia-canvas/src/tool.rs`, `overlay.rs`, `overlay/ghosts.rs`, `sheet/lod.rs`, `sheet/symbols.rs`, `lib.rs`, `tests/golden/tests/overlay.rs`, `tests/golden/overlay-follow-*.png`, `docs/measurements/W2.3.md`, `wiring-plan.md`, `canvas-plan.md`)
- Do: call `plan_follow` when the snapped delta, the orientation (R, X, Y during the drag)
  or the modifier changes; draw the plan in the overlay; hide replaced wires with the
  dragged items at drag start; read the modifier from the mouse-up event for the command;
  draw a refused plan in `mark/conflict` with the blocker outlined; treat mouse-up on a
  refused plan as cancel. Above WK7, ghosts only. Also provide `SheetCanvas::set_wiring_prefs`
  (the move tool is the first consumer of `WiringPrefs`; [ui-roadmap.md](ui-roadmap.md) U5.4 calls it).
- Done when: simulated-input tests show the wires in the overlay at the last preview equal
  the document's wires after mouse-up (WINV5); the revision is unchanged through the drag
  and `SheetView` paints exactly twice (WINV11); Alt at mouse-up flips the result
  (TC-move-04, TC-move-05); TC-move-13 leaves the revision unchanged; goldens show a follow
  preview and a refused one in both themes. On the reference machine, check that Alt during
  a drag reaches the app under the reference desktop session and log the result.

### W2.4 Follow benchmarks · done
- Lane: bench · Depends: W2.3, T5.4 · Read: wiring-plan.md sections 2 and 10 (bench additions)
- Owns: `crates/schematic-bench/src/follow.rs`, the `--wired` option of `drag-part`
- Do: `bench follow` in both forms and `bench run --script drag-part --wired`. The stress
  sheets need wires attached to parts for this to mean anything: check T2.4's generators
  and log the share of parts with at least one run.
- Done when: all three write their JSON unattended on `1k`, `10k` and `dense`; the refusal
  report lists blocker kinds; raw numbers are in `docs/measurements/W2.4.md`.

### W2.5 Gate: milestone W2 · done
- Lane: bench · Depends: W2.4, T6.4
- Do: run and record:

  | Budget | Command | Pass |
  | --- | --- | --- |
  | WB1 | `bench follow --sheet 10k --parts 1` | p99 < 0.5 ms |
  | WB2 | `bench follow --sheet 10k --parts 100` | p99 < 4 ms |
  | WB3 | criterion, `Move` of 100 parts with follow | < 2 ms |
  | WB4 | `bench run --sheet 1k --script drag-part --wired` and `--sheet 10k` | dirty-to-present p99 ≤ one refresh; frame p99 within B3, B4 |
  | WB7 | `bench follow --sheet dense --refusals` | recorded; over 2% opens HW3, it does not fail the gate |

  Then the WINV1, WINV2, WINV4, WINV6 and WINV8 property tests at 10× the default case
  count, and the canvas T2.7 table again.
- Done when: WB1 to WB4 pass on the reference machine; otherwise record and set
  `needs-human`. If WB4 misses with the preview on, lower WK7 until it passes, record the
  value that fits, and update the plan; do not relax the budget.

## Milestone W3: wire editing and selection

### W3.1 Wire tool: first corner and snap markers · done
- Lane: canvas · Depends: T6.2, W1.3 · Read: WD5, WD6
- Owns: `crates/schematic-canvas/src/tool/wire.rs`, `overlay/snap_marker.rs` (after T6.2)
- Do: choose the first leg per WD6; keep Space as the flip; one marker shape per snap class
  including `Junction`, all in `stage/snap`.
- Done when: simulated-input tests pass for TC-corner-01 to TC-corner-04 and TC-snap-09;
  goldens show each marker kind in both themes; the preview still costs no `SheetView`
  paint.

### W3.2 Segment drag command · done
- Lane: doc · Depends: W1.4, T5.1 · Read: WD7, WINV4
- Owns: `crates/schematic-doc/src/command.rs` (the `DragSegment` variant), `route.rs` (a pure
  `plan_segment_drag` the tool can call for its preview)
- Do: move the segment by `offset` at right angles to its axis; stretch corner neighbours;
  insert a jog at a pin or junction end; move a free end; validate every changed segment
  with `check_new_wires`; normalise; one inverse restoring ids.
- Done when: unit tests pass for TC-seg-01 to TC-seg-04; property tests show that after any
  accepted drag the partition of pins is unchanged, the document is in normal form (WINV3),
  and undo restores it exactly (WINV4); a refused drag returns the `Blocker` and changes
  nothing.

### W3.3 Segment drag tool · done
- Lane: canvas · Depends: W3.2, T5.3 · Read: WD7, WD11
- Owns: `crates/schematic-canvas/src/tool/segment.rs` (widened 2026-11-25 for integration hooks:
  `mod segment;` and `DraggingSegment` dispatch/tests in `crates/omnia-canvas/src/tool.rs`,
  segment-drag hidden-item sync/preview/C4 dispatch in `crates/omnia-canvas/src/overlay.rs`,
  segment-drag accepted/refused/`Blocker` ghost rendering in
  `crates/omnia-canvas/src/overlay/ghosts.rs`, the `drag-segment` bench script in
  `crates/omnia-bench/src/{drag_segment.rs,driver.rs,harness.rs,lib.rs,main.rs,scripts.rs}`,
  the refused-state golden case/PNGs in `tests/golden/tests/overlay.rs` and
  `tests/golden/overlay-segment-drag-refused-*.png`, and plan signature/layout updates in
  `canvas-plan.md` and `wiring-plan.md`)
- Do: dragging one selected wire segment in the select tool starts a segment drag, not a
  move; the overlay shows the planned wires; a refusal shows `mark/conflict` and the
  outlined blocker; Esc cancels. Add the `drag-segment` bench script.
- Done when: simulated-input tests cover an accepted drag, a refused one, Esc, and undo;
  `SheetView` paints exactly twice per drag; a golden shows the refused state.

### W3.4 Rubber-band modes · done
- Lane: canvas (tool), doc (query) · Depends: T4.3 · Read: WD8, WQ3
- Owns: `crates/schematic-canvas/src/selection.rs` (after T4.3), `Doc::query_within` and
  `Doc::query_touching` in `crates/schematic-doc/src/doc.rs` (via `SpatialIndex::query_filtered`
  in `crates/schematic-doc/src/index.rs`)
- Do: both modes from the preference; a normalised box; Shift adds. `query_within` filters
  items wholly inside; `query_touching` filters items touched (symbol bounds for parts).
- Done when: TC-band-01 to TC-band-09 pass as simulated-input tests; a property test shows
  `query_within` equal to a brute-force scan; the INV11 test still passes.

### W3.5 Delete with wires · done
- Lane: doc, canvas · Depends: W1.2, T5.3 · Read: WD10, WQ4
- Owns: `crates/schematic-doc/src/command.rs` (the `with_wires` flag), the Del and Cut handlers
  in `crates/schematic-canvas/src/tool.rs` (coordinator-widened 2026-11-25: `DeleteSelection`
  gesture/rubber-band guard and removed-hover prune in `crates/schematic-canvas/src/overlay.rs`)
- Do: with the flag set, `Delete` also removes every run starting at a deleted part's pin,
  then normalises what is left. The tool sets the flag from the preference.
- Done when: TC-del-01 to TC-del-03 pass; undo restores parts and wires with their ids
  (INV4); INV10 holds after delete and after undo.
- Handoff: Cut does not exist yet; canvas T7.1 (Ctrl+X) owns it. Its delete half must pass
  `delete_wires_with_part` the way `ToolRequest::DeleteSelection` does (WD10: Cut behaves
  like Delete; one command, one undo step).

### W3.6 Labels ride their runs · done
- Lane: doc, canvas · Depends: T7.2, W2.2 · Read: WD9, WINV9
- Owns: `crates/schematic-doc/src/follow.rs` (label placement), `crates/schematic-canvas/src/tool/label.rs`
  (split on placement), widened to `crates/omnia-doc/src/route.rs` (validate label-induced splits
  during route candidate selection), `crates/omnia-canvas/src/{tool.rs,tool/move_.rs,sheet.rs,
  sheet/text.rs,overlay.rs,overlay/ghosts.rs,overlay/follow.rs}` (hide affected run/pin labels at lift-off,
  plan unwired pin-label drags, and paint moved/stationary label text with zero warm allocations),
  and `wiring-plan.md` (W3.6 preview note)
- Do: placing a label on a wire body splits the wire there; `plan_follow` fills
  `FollowPlan::labels` per WD9 and splits the new run at each label; the preview draws
  moved labels.
- Done when: the WINV9 property test passes; TC-label-01 to TC-label-04 pass; INV10 holds
  through each.

### W3.7 Gate: milestone W3 · done
- Lane: bench · Depends: W3.1, W3.3, W3.4, W3.5, W3.6
- Owns: `docs/measurements/W3.7.md`, `docs/measurements/W3.7/`, and the `#[cfg(test)]`
  `proptest_config` scaling updates in `crates/omnia-doc/src/{follow.rs,route.rs,run.rs}`
- Do: `bench run --sheet dense --script drag-segment` (WB6: dirty-to-present p99 ≤ one
  refresh); every `WINV` property test at 10× the default case count; the W2.5 table and
  the canvas T2.7 table again.
- Done when: all pass on the reference machine; otherwise record and set `needs-human`.

## Milestone W4: scenarios, manual validation, the router

### W4.1 Scenario fixtures · done
- Lane: bench · Depends: W3.7 · Read: wiring-plan.md section 8
- Owns: `tests/wiring/`
- Do: one RON fixture per `TC` row with the action and the expected document, and one test
  that runs them all through real commands. Scenarios already covered as unit tests are
  still included here: this is the list the owner reads.
- Done when: every `TC` row has a fixture and passes; the test prints a table of id and
  result.

### W4.2 Manual scenario validation · done → HW2
- Lane: bench · Depends: W4.1 · Read: rule 14
- Owns: `docs/measurements/W4.2.md`
- Do: write the checklist of the "MT" scenarios as steps a person can follow in the
  schematic editor. TC-move-04 and TC-move-05 explicitly check Alt (WK3). Set
  `needs-human`.
  The owner performs the scenarios and records the observed results. Then tabulate:
  scenario, specified result, observed result, same or different, and whether an existing
  `WD` explains each difference.
- Done when: the table exists. Differences that no `WD` explains are listed for the owner;
  nothing is changed in code by this task.

### W4.3 Router decision · done → HW3
- Lane: any · Depends: W2.4 · Read: wiring-plan.md section 9, WB7, WQ7
- Do: report the measured refusal rate and the blocker kinds from W2.4. If it is over 2%,
  set `needs-human` for the owner to choose: build W4.4, switch WQ7 to detach on failure,
  or accept the rate.
- Done when: the decision is in the log. At or under 2%, set W4.4 to
  `blocked (not needed)`.

### W4.4 Maze router · not needed (W4.3 / HW3 kept WQ7 = Refuse)
- Lane: doc · Depends: W4.3 says build · Read: wiring-plan.md section 9, WK9, WINV10
- Owns: `crates/schematic-doc/src/maze.rs`
- Do: the search in section 9, called by `route` only after every WD4 candidate fails.
- Done when: WINV10 holds for every routed path; `bench follow --refusals` on `dense` is at
  or under 2%; WB1, WB2 and WB4 still pass, or the router is restricted to commit time and
  that is recorded in the plan.

### W4.5 Final wiring report · done (`HW4` approved 2026-12-07)
- Lane: bench · Depends: W4.2, W4.3 (and W4.4 if built)
- Owns: `docs/wiring-report.md`, `docs/measurements/W4.5/` (`owner-run.sh`, `gate.py`, `test_gate.py`)
- Do: measure WB1 to WB7 on the reference machine, run every `WINV` test and the `TC`
  fixtures. Write one table: id, measured or pass, miss. Add the HW2 differences.
- Done when: the report exists. A miss is reported as a miss, with the measurement.

---

### W5.1 Checked drawing geometry · done
- Lane: doc, canvas · Depends: W4.5, T6.1 · Read: WD4–6, WINV3, D2, INV2 and #331 item 1
- Owns: omnia-doc route, command, clip and follow, canvas gestures and overlay, agent blocker
  schemas and CLI transcript fixtures, bench blocker reports and AB3 compatibility, plus
  associated regression tests including TC-move-05, the app and circuit movement fixtures.
- Done when: checked drawing refuses body penetration and retraces atomically while preserving crossings, joins and low-level union. Route, follow and drag share the body rule.

### W5.2 Clear bend choice and preview/commit parity · done
- Lane: canvas · Depends: W5.1, W3.1 · Read: WD4–6, WINV4, WINV7, INV5, B10, INV11 and #331 item 2
- Owns: `crates/omnia-canvas/src/tool/wire.rs`, the wire-preview obstruction hook in
  `overlay.rs` and `overlay/snap_marker.rs`, the `flip_wire_corner` signature in `tool.rs`, the
  `flip_corner` call in `tests/wiring/src/lib.rs` and the WD6 amendment.
- Done when: the 07:30 recording previews and commits the clear vertical-first route in both
  directions; tests cover both-clear ties, both-blocked, explicit flip, Escape, chained clicks,
  snap changes and a document edit between preview and click; warm pointer moves allocate nothing.

### W5.3 Terminal departure and deliberate continuation · done
- Lane: canvas · Depends: W5.2 · Read: WD4–6, WINV4, WINV7, INV5, B10, INV11, the Omnia_5
  feedback (`docs/omnia-5-review.md`)
- Owns: `crates/omnia-canvas/src/tool/wire.rs`, wire dispatch and T6.2 integration test in `tool.rs`, WD4 and WD6.
- Done when: pin starts prefer the outward axis in all 8 orientations and equidistant pins fall
  back to M10 (TC-corner-05, TC-corner-06), Space and clear-route fallback work, Shift-click on
  R1 connects and continues to R2 while hovering never connects (TC-chain-01), Shift-click on
  wire targets ends and on grid continues (TC-chain-02), and refused clicks and undo preserve
  the expected chain (TC-chain-03). Tests: `w53_tc_corner_05_terminal_axis_in_all_orientations`,
  `w53_tc_corner_06_equal_face_distance_falls_back_to_m10`,
  `w53_shift_click_chains_only_accepted_pins`, `w53_tc_chain_02_shift_click_on_wire_targets_and_grid`.

## Log

Append one entry per finished or blocked task. Newest last.

```
<date> <task id> <status> — what was done; numbers with hardware; deviations from the plan;
                             anything the next task needs to know.
```

2026-11-16 plan — wiring-plan.md and wiring-roadmap.md record the design decisions and
scenarios for wiring. Nothing measured; WB1 to WB3 and WB7 are chosen figures. The canvas
files are not yet changed (W0.3). Milestone W2 waits on HW1.

2026-11-16 W1.1 done — implemented SelectMode, checked WiringPrefs and FollowPolicy,
                             preference-to-policy capture and WD3 part/wire decisions in
                             crates/omnia-doc/src/prefs.rs; one-line public module registration.
                             Six unit tests cover defaults, zero rejection in both constructors,
                             valid threshold bounds, custom threshold, captured policy, moved
                             wires and all 12 explicit part-follow truth-table rows. Full
                             cargo test --workspace passes (59 doc unit tests + 3 allocation
                             tests); fmt --all --check, workspace all-targets clippy -D warnings,
                             cargo deny check (existing dependency warnings), diff check pass.
                             No performance measurement or new dependencies. Ambiguities:
                             WK10's true is conditional on Q6 yes; unanswered Q6/WQ1 means
                             follow defaults false until HW1, WQ3 Enclosed and WQ4 false.
                             Alt inverts the entire WD3 conjunction, including threshold;
                             rigid translation stays the follow planner's responsibility.
                             Sketch threshold fields made private with checked constructors
                             and read accessors to prevent zero; counts use usize without
                             narrowing. WD12/API sketch updated under rule 16. W1.2-owned
                             files untouched; W2 remains gated on HW1.

2026-11-16 W0.1 done — every WD, WK, WINV, WB, TC, WQ and M id is defined exactly once in
wiring-plan.md and every reference in either wiring file resolves, including the references
into canvas-plan.md and canvas-roadmap.md (B, K, D, INV, Q, T, HW ids); no dangling or
ambiguous references found. The Read lists of W1.1 to W4.5 were checked against what each
task must build and test: types, signatures and constants are in wiring-plan.md sections 3,
6, 7, 8 and 10, and the expected TC results are in section 8. Two Read lists were missing
the section that defines what the task implements, fixed here: W1.1 now also reads WD3 and
WK3 (the follow-policy rule and the modifier its 12-row truth table asserts) and W1.2 now
also reads WD3 (where `connected_pins` is defined). A note near the top of wiring-plan.md
now states that `schematic-doc`/`schematic-canvas`/`schematic-bench` mean this repo's
`omnia-doc`/`omnia-canvas`/`omnia-bench` crates. The implementation rule (wiring-plan.md
section 1, WQ8) is recorded, so the plan is self-contained. Open items for the owner, not
decided here: (a) wiring-plan.md section 1 says commands, connectivity, the spatial index
and routing do not exist in the doc crate, but canvas-roadmap.md marks T2.2 and T4.1 done
and T5.1 needs-human, and crates/omnia-doc/src already holds command.rs, undo.rs,
connectivity.rs, index.rs and snap.rs — the sentence needs rewording, wording left to the
owner; (b) W3.2 names a pure `plan_segment_drag` for the tool preview but section 10 of the
plan sketches no signature for it; (c) W1.5 says to return the blocker of the best-scoring
invalid candidate, but WD4 defines the score comparison only for valid candidates — applying
the same order to invalid ones is assumed, not stated. Nothing measured; docs only.

2026-11-16 W0.2 done — HW1: the owner answered WQ1 yes (wires follow, milestone W2
unblocked), WQ3 Intersecting (Enclosed as the option), WQ4 no, WQ7 refuse, and kept the
defaults for WQ2 (Alt), WQ5 (no; revisit after W2.3), WQ6 (no) and WQ8 (no). Recorded in
wiring-plan.md section 12. WK10 now states the answered defaults; `WiringPrefs::default()`
in crates/omnia-doc/src/prefs.rs follows it. W0.1 open item (c) resolved in WD4: with no
valid candidate, the same comparison ranks the invalid ones and the refusal reports the
lowest-scoring one's first failed rule, walking from `a`. Items (a) and (b) go to W0.3 and
W3.2. Canvas Q6, section 9 and the canvas roadmap are W0.3's.

2026-11-16 W0.3 done — applied wiring-plan.md section 13 and the W0.2/HW1 owner answers to
canvas-plan.md (Q6 answered Yes -> WD3 and W2.1–W2.5; section 9 updated for FollowPolicy on
Move/Reorient, DragSegment, Delete.with_wires, FollowError/Blocker, Snap::Junction, WD5 snap
class/ties/body projection, Doc::query_within; INV2 label-keeping merge) and
canvas-roadmap.md (dependency overview, T4.3 WD8/WQ3 Intersecting default, minimal T6.1
Read/Do reference to WD4/WD9 keeping status/log untouched, T6.2 WD5/WD6, T6.3 -> W2.1–W2.5,
T7.2 WD9 wire-body split). Left T4.2 (`done`) and T5.1 (`needs-human`, PR #29 merged)
unchanged in substance, adding pointer notes and follow-ups on W1.3 (PR #41 open, not yet
merged) and W2.2. Fixed W0.1 open item (a) in wiring-plan.md section 1 and marked section 13
applied (`commit: see PR`). Docs only; nothing measured.

2026-11-16 W1.2 done — `crates/omnia-doc/src/run.rs`: `Anchor`, `Run`, `Boundary`,
`Doc::run_through`, `Doc::runs_at`, `Doc::connected_pins`, `Doc::boundary_points` and
`Doc::affected_runs`; `Points::at` in `points.rs`; `Doc::labels_at` in `doc.rs`, and a
read-only `Connectivity::labels_at` in `connectivity.rs` (see below). Property tests
on generated sheets (built with the crate-private inserts) check that every wire is in exactly
one run, interior points are WD1 corners, ends are anchors, corner labels are collected,
`connected_pins` equals a brute-force count, and boundary points and affected runs are the same
for any order of the selection, each run once (WINV8). TC-count-01 and TC-count-02 are unit
tests. `runs_at` on `10k`: 232 to 247 ns mean, p99 0.8 µs per point; on `dense`: 1.05 to
1.21 µs mean, p99 2.7 µs (two runs; i7-14650HX, Windows 11, AC; not the reference machine;
docs/measurements/W1.2.md). The first run's 23.7 ms `dense` max did not recur.
Resolved toward WD1/WD2, and recorded in wiring-plan.md section 10: (1) one anchor kind per
point in the order Boundary, Pin, Junction, FreeEnd, so a pin on a junction is a `Pin`
(lowest part and pin); (2) a new `Anchor::Closed` for a closed loop of corners, which has no
anchor; both ends are its least point, and only `run_through` reports it; (3) `Anchor::Pin`
carries `pin: usize`, as `Doc::pins` and `Snap::Pin` do; (4) WD2 boundaries need a
selection-aware walk, so `boundary_points` and `affected_runs` were added and `runs_at` stays
selection-free (empty at a corner); (5) `connected_pins` counts a pin when its point holds a wire
end, another pin (the same part's included) or a label, reading WD3's "anything" literally.
Review follow-up (PR #38): (a) `runs_at` and `affected_runs` sort their result by `a`, `b`,
the first wire's far point, then its id, and the loop/both-boundary dedup also prefers the lesser
first step before ids, so delete+undo and save/load (which reorder a point's incidence list)
give the same ordered result; property-tested by rebuilding each generated sheet both ways.
(b) Labels are now read from the connectivity point store's per-point label list (the "point
map's side" the task asks for): one new `pub(crate)` read-only accessor,
`Connectivity::labels_at`, in `connectivity.rs`, a small ownership extension beyond this task's
files; no new label-maintenance code (the existing `add_label`/`remove_label` calls in every
insert, remove, restore, `Move`, `Reorient`, undo, redo and load path keep it current, as a
property test over those edits checks). The walk no longer queries the spatial index or
allocates a scratch vector per call. `Doc::labels_at` now fills `Vec<LabelId>`, not
`Vec<ItemId>`; wiring-plan.md section 10 updated (rule 16). (c) The run test helper now
deduplicates and asserts each wire occurs exactly once, closed runs included.

2026-11-16 W1.3 done — brought `crates/omnia-doc/src/snap.rs` to WD5: `Pin` > `WireEnd`/`Junction`
> `WireBody` > `Grid`, inclusive `i64` Euclidean radius, ties by distance then lowest id then
coordinates, the body target moved along the segment to a grid point on it, and
`Snap::Junction { at }`. Kept `Snap::Pin::pin: usize` (matching `Doc` storage and canvas plan
section 9; wiring-plan.md section 10 says so). Review fixes (PR #41): owner decision 2026-11-16
"radius wins": removed T4.2's settle loop, so a pin, end, junction or body result is never
beyond the radius. INV9 is reworded in canvas-plan.md (owner-approved change of the
invariant, not a weakened check; property ranges unchanged): snapping the result again
returns it unless a higher-class target lies within the radius of the result. Recorded in
WD5, WINV7, wiring-plan.md section 13, the canvas plan section 9 comment and a dated T4.2
note. The INV9 property tests (snap.rs, and T4.2's in crates/omnia-doc/src/hit.rs) assert the
reworded invariant exactly. The WINV7 oracle is now independent: it ranks a flat list of
every target of every class over all items. Regressions: 50% zoom junction one grid from a
pin, one-grid stub at 50% and half-grid stub at 100% (cursor 0.1 mm off the free end gives
`WireEnd`; exactly at the free end the pin is at the radius and wins), WireBody ties in both
id and index orders (dropping the id from the tie key fails it). WD5 now states the
half-grid body rule, no body target without a grid point on the segment, and the shared
end/junction class ranked by lowest `WireId`. `bench hit --snap` probes every class and
reports `probe_classes`, timed `classes` and `unreachable_classes`. On `10k` junction and
wire body cannot occur at all (half-grid stubs from pins; generator unchanged). The test
requires every other class non-zero there. Non-reference Windows dev machine (i7-14650HX, AC,
not the reference machine): `10k` p50 0.0002 ms, p99 0.0003 ms (timed 9,845 pin / 7,253
end / 0 / 0 / 2,902 grid); `dense` p99 0.0004 ms (junction 424). The WB5 gate is pending on
the reference machine. Raw JSON and hardware in docs/measurements/W1.3.md. Standard checks
(fmt, both clippy runs, cargo test --workspace, cargo deny) pass locally; no check weakened.

2026-11-16 W1.4 done - route.rs now provides check_new_wires and Blocker (WD4,
WINV10), plus the debug/test-only Doc::assert_normal_form (INV1, INV2, WINV3, WD9).
Validation queries each segment through the spatial index, collecting only local contacts;
no whole-document copy or scan. Rule priority applies across the candidate, then segment
order from a, then distance along that segment, geometry, kind and lowest id/index.
Coincident pins precede ends. Own-end coordinates exempt pins/ends but never overlaps.
Sheet also reports off-lattice or malformed segments; Pin uses usize, matching Doc::pins
without narrowing. Section 10 records these API clarifications for W1.5. No WQ defaults
changed. Pure interior crossings pass validation and remain different nets (INV2).
T6.1 already kept labelled points: no replacement of that behavior was needed; a touched
label regression verifies both AddWires splitting and retention through Delete.
Owner-approved scope extension: command.rs shares the existing wire-plan executor with
Delete, and undo.rs documents reuse of ReplaceWires. Delete merges only at the fixed
endpoints of deleted wires, after all removals; exactly two collinear ends and no pin/label
permit a join. Multiple eligible joins are united in deterministic order, keeping the
lowest id. No traversal into distant legacy chains or document-wide repair. Undo reverses
merges before restoring deleted items; redo restores exactly the same ids (INV4). D2 in
canvas-plan.md records this rule. Deleting only parts/labels introduces no merge points.
Tests: 128-case WINV3 property over lattice AddWires/wire-Delete sequences with random pins
and labels, exact undo/redo ids and INV10 rebuild checks after every step; blocker kinds,
rule precedence, reversed traversal/index order, own ends, multi-point Delete determinism,
label preservation and unrelated legacy geometry. Move remains outside normal-form
assertions, with the existing mixed-edit INV4/INV10 properties retained unchanged in range.
All five standard checks PASS locally on Windows: fmt, workspace all-target clippy,
scene-counts/readback bench clippy, workspace tests (103 doc tests plus allocation tests
and Windows rendering tests), cargo deny (existing dependency warnings); diff check passes.
No new dependencies, performance measurement or budget certification. Concurrent timing
re-freeze files in docs/measurements/command-boundary/ were read only, never edited.
Delete overhead changes may affect doc_10k_wire_delete, doc_chain_20k_delete and
doc_label_bridge_delete. By fixture inspection none gains a merge: the 10k leaf retains
a pin at its anchor and no end at its free tip; chain deletion opens a gap with one end
per side; bridge deletion leaves one end at each corner. Re-freeze those three cases on
the final binary even though their resulting geometry does not change.

2026-11-16 W1.5 done - route.rs: `route(doc, a, b, first_leg, scratch, out)` with a
caller-owned `RouteScratch` (signature change from the sketch; section 10 updated), `Axis`,
`DOGLEG_REACH_NM` (WK5), `DOGLEG_CAP` (WK6), and `check_new_wires_in`, which takes the query
buffer so validation allocates nothing warm (`check_new_wires` delegates to it). Candidates
in WD4 order (straight 0; L along first_leg 1, other L 2; doglegs 3..), each scored
(body segments, bends, crossings, length, number), sorted in place, validated in score order
through W1.4's validator; the first valid wins, else the blocker of the lowest-scoring
candidate (the same comparison ranks the invalid ones, as WD4 says). WD4's "first rule that
fails, walking its segments from a" and W1.4's "rule priority before segment order" agree
under the reading that the rule is chosen first and the walk picks within it; W1.4's
function is used unchanged in that respect. Deviation for owner review: WD4 rule 2 now
covers the run's corners (vertices that are not own ends). Without it a corner on a foreign
pin, wire end or wire body passed validation and AddWires would connect a third net, which
breaks the done-when "connects exactly a and b" and TC-move-08's rigid check. Added
`Blocker::WireBody(WireId)` for a corner on a foreign wire's interior; WD4 and section 10
record it. One W1.4 test case changed accordingly (its chained corner sat on a foreign
body); its rule-precedence intent is kept with unchained wires, and new cases cover a corner
on a pin, end and body. Enumeration choices recorded in WD4: doglegs by grid steps from a,
H-V-H before V-H-V, towards b first (lesser coordinate when level), within the ends' span
widened by WK5, zero-length shapes skipped and not counted, doglegs also when the straight
exists; body count uses open interiors (edges do not count). Tests: hand-built straight,
each L, L blocked by a pin (and by a pin on its corner), both Ls blocked so a dogleg wins,
level ends round a U, TC-move-12 body in the way, bends before crossings, refusal ranking
(including a case where a dogleg outranks both invalid Ls), candidate order and the WK6 cap
against an independent enumeration. Properties (256 cases each): every route matches an
enumeration/scoring oracle (whole-sheet scan, no index; production validator reused)
in result and blocker; is orthogonal, on the
lattice, a chain from a to b, passes check_new_wires (WINV10); adding it keeps normal form
and INV10 and joins exactly the nets at a and b; and the same route comes back with a fresh
or warm scratch and on the sheet rebuilt in reverse id order. tests/route_alloc.rs (new
integration test, needed for the counting allocator) shows zero allocations warm. Bench
(crates/omnia-bench/benches/route.rs, diagnostic, non-reference Windows machine i7-14650HX,
battery, power scheme Silent): `10k` mean 23.2 us, per-call p50 14.0 us, p99 274 us;
`dense` mean 51.2 us, p50 42.3 us, p99 455 us (every dense case refused: the moved pin sits
on its own rays, the worst case). docs/measurements/W1.5.md. For W2.1: callers remove the
run being replaced from the document view before routing, as for check_new_wires; a lone
label (not on a pin or end, which WD9 does not produce) is not a blocker.

2026-11-16 W1.5 review fixes - WD4 scores off-sheet candidates using a sheet-clipped
index query and the original segment geometry. Invalid candidates retain body and crossing
penalties, preserving refusal ranking. A regression compares every candidate against the
whole-sheet scoring oracle at all four sheet edges and asserts the specified pin blocker.
Clarified that enumeration and scoring are independent but validity and blocker selection
reuse check_new_wires; no independent-validator claim. No budget or default changed.
All five standard checks pass locally on Windows after the review fixes: fmt, workspace clippy, feature bench clippy, workspace tests and cargo deny (existing warnings only). No check weakened; no measurements run.
2026-11-16 W3.4 doing (doc half: query_within done; tool half waits T4.3) — implemented the
doc half of WD8 in crates/omnia-doc/src/doc.rs (`Doc::query_within` and `Doc::query_touching`)
and crates/omnia-doc/src/index.rs (`pub(crate) SpatialIndex::query_filtered`, sharing cell
traversal and generation-stamp deduplication with `query` via `query_with`, pre-filtering
candidates by `bounds.intersects(area)`). Removed `SpatialIndex::query_within` (unused
outside `Doc`; an envelope-only `query_within` on `SpatialIndex` would invite misuse for
selection). `Doc::query` remains unchanged (index envelope `body ∪ pins` for picking and
snapping). Both `Doc::query_within` (WD8 Enclosed) and `Doc::query_touching` (WD8
Intersecting) normalise `area` internally, clear `out` once, allocate nothing once `out` has
capacity, use inclusive edges (`contains_rect` / `intersects`), and count parts by clamped
world symbol bounds (`Doc::part_body`, pins excluded), wires by segment, and labels by
anchor point. Updated `wiring-plan.md` section 10 and `canvas-plan.md` section 9 under rule
16. Unit tests and independent brute-force property tests in `index.rs` and `doc.rs` cover
varied `local_bounds`/`local_pins`, clamped near-limit parts, body-vs-pin-stub regressions,
degenerate zero-area boxes, and all four drag directions; allocation tests in
`crates/omnia-doc/tests/index_alloc.rs` prove zero allocation once warm for both methods
with parts having external pins. For the tool half in `crates/omnia-canvas/src/selection.rs`
(blocked on `T4.3`): call `Doc::query_touching` for `SelectMode::Intersecting` and
`Doc::query_within` for `SelectMode::Enclosed`. Nothing measured. Standard checks passed
locally: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`,
`cargo test --workspace`, and `cargo deny check` (existing dependency warnings).

2026-11-16 W3.5 doing (doc half: Delete with_wires done; tool half waits T5.3) -
Command::Delete now carries { items, with_wires }, matching wiring-plan.md section 10
and canvas-plan.md section 9 exactly (rule 16; no signature deviation). WD10 uses
W1.2 Doc::runs_at at every selected part pin before any removal, deduplicating shared
runs and explicitly selected wires. The expansion adds wire ids; unselected labels stay.
The false policy preserves existing behavior (WQ4 owner answer: No, 2026-11-16).
W1.4 plan_delete_merges and the existing inverse executor normalize only at the fixed
endpoints of removed wires; no document-wide pass or traversal beyond far anchors.
TC-del-01/02 cover bent runs ending at another pin and both flag values; TC-del-03
covers a junction whose surviving collinear wires merge. Additional tests cover shared
runs, explicit wire selection, and atomic rejection. A 128-case property generates
sheets with bends, junctions, pins and labels plus random part/wire selections, runs
both policies and reversed selection orders, and checks normal form, INV4 exact ids
through undo/redo, and INV10 against a connectivity rebuild.
Owner-authorized compile-only migrations use with_wires: false in run.rs (four sites)
and route.rs (eight sites). The route.rs sites are:
- unrelated_add_preserves_move_delete_and_duplicate_non_normal_states: branch delete;
- wd4_blockers_rule_priority_direction_and_index_order: WireId(0) delete;
- winv3_delete_merges_only_vacated_points_and_restores_exact_ids: reversed branches,
  forward branches, labelled branch, and unrelated WireId(2) deletes (four sites);
- winv3_inv4_inv10_add_delete_sequences: selected live wire delete;
- local_add_with_features_and_mixed_edits: selected live wire delete.
No other route.rs changes. There are no Delete construction sites in the current
canvas or bench crates. The frozen command-boundary runner's three constructors
(doc_10k_wire_delete, doc_chain_20k_delete, doc_label_bridge_delete) changed only to
compile with with_wires: false; fixtures, schedule and timed operation are unchanged.
No new dependencies, timing campaign or budget certification. Del/Cut integration
remains for T5.3; W3.5 is not done. All five standard checks PASS locally on
Windows: cargo fmt --all --check; workspace all-target clippy with -D warnings;
bench all-target clippy with scene-counts,readback and -D warnings; cargo test
--workspace (107 doc tests plus allocation and Windows rendering tests); cargo deny
check (existing dependency warnings). The frozen runner also passes cargo check
--locked with its own manifest and the worktree target directory; no timed run.
Diff check passes. No thresholds, ranges, lints or budgets weakened.
WD10 does not explicitly specify implicit corner-label deletion; unselected labels
are retained, consistent with existing wire Delete behavior, for owner review.
2026-11-17 W2.1 done - owner exception dated 2026-11-17 explicitly authorizes W2.1
implementation while T5.1 was awaiting Orion timing. Before this task completed, PR #57
landed the reference evidence and marked T5.1 done; this task does not alter that status;
no timing campaign or budget certification was performed. Implemented Isometry, RunFate,
FollowPlan, FollowError and plan_follow in follow.rs, with lib.rs exports (WD2/WD3/WD4).
Geometry-ordered affected runs see final moved parts/selected wires, every reserved final
endpoint and already planned output. Rigid ignores the modifier; policy is unanimous over
boundary parts using pre-command connected-pin counts; failed rigid detach restarts with
the unchanged run present. Blockers map back to original identities. Planning changes no
document state; refusal clears the output. Rigid corner labels move once, explicitly
selected labels remain the caller's responsibility, and rerouted placement remains W3.6.
Section 10 records these API contracts. Defaults retained: WQ1 yes, WQ2 Alt, WQ5 no old
shape preservation, WQ6 no wire between separating direct pins, WQ7 refuse.
Functional done-when passes: TC-move-01..13,15..17 plan-level scenarios; two 128-case
WINV6/WINV8 properties covering selection/incidence order and different ids on rebuilt
sheets; free-end reservation and detached-geometry regressions; cold and reused empty-
boundary zero-allocation test including selected wires (tests/follow_alloc.rs). All five
standard checks PASS locally on Windows: fmt, workspace all-target clippy, feature bench
clippy, cargo test --workspace (133 doc unit tests plus integration/allocation and window
rendering checks), cargo deny (existing dependency warnings). Diff check and added-doc/PR
reference scan pass. No dependencies or checks weakened. Nonempty planning currently
allocates a full private validation view and scratch per call; the warm-allocation goal
beyond empty boundaries is unmet. Performance and WB1/WB2/WB7 remain unmeasured for W2.4;
command integration/landed splitting belongs to W2.2. Parent arranges independent review;
review points are endpoint reservations/blocker remapping, rigid/detach restarts, unanimous
policy and final-geometry validation. No subagents used; no merge performed.

2026-11-17 W2.1 independent review follow-up - strengthened TC-move-08 removal checks,
TC-move-10 symmetric threshold placement and detached-wire preservation, and WINV6/WINV8
rigid reorientation/label/incidence-order coverage (128 cases). Added a WD3 regression
for a selected part and wire sharing a boundary: the part policy applies there; the
wire-only fallback applies when no selected part owns that boundary. Corrected the
historical T5.1 exception note to acknowledge the reference result already on main.
Review objections about free-end reservations and source ids were checked against WD3
(the far end stays) and section 10 (temporary blockers map to original run ids); those
contracts are unchanged. Synthetic endpoint pins preserve real-pin precedence because
their ids follow all original part slots. Collapsed runs still end at selected geometry.
Global selected-item sheet errors remain Blocker::Sheet; command validation owns these
errors, as the empty-boundary contract already specifies. No checks or policies weakened.
Review follow-up validation on Windows: all five standard checks passed again (fmt, both clippy invocations, workspace tests including follow_alloc, cargo deny); no measurements run.

2026-11-17 W3.2 done — implemented `Command::DragSegment { wire, offset }` and
`CommandError::Segment(Blocker)` in `crates/omnia-doc/src/command.rs`, and
`SegmentDragPlan` plus `plan_segment_drag` in `crates/omnia-doc/src/route.rs`
(resolving W0.1 open item (b) in `wiring-plan.md` section 10 under rule 16).
`plan_segment_drag` offsets a horizontal segment in `y` (`+offset` = `+y`) and a
vertical segment in `x` (`+offset` = `+x`); stretches or shrinks perpendicular
2-wire corner neighbours (`WD7`), clamping a neighbour shrink at zero length so the
neighbour disappears and collinear legs merge (`TC-seg-04`); inserts a perpendicular
jog at pin, junction, or collinear-labelled endpoints (`TC-seg-02`); keeps corner
labels connected (`WD9`); and moves free endpoints with the segment without
exempting them from `WD4` pin/end/body checks. Every changed segment is validated
in walk order from `a`'s side to `b`'s side via `check_new_wires` (ignoring the
replaced segments), locally normalised (`WINV3`, including vacated corner points),
and applied through the shared `apply_wire_plan` / `UndoOp::ReplaceWires` inverse
machinery so undo/redo restores exact `WireId`s (`WINV4`, `INV4`). A zero-offset
drag is a history-preserving no-op; the planner returns an empty plan for a missing
wire, while the command rejects it with `MissingItem`. Unit tests cover `TC-seg-01` to
`TC-seg-04`, T-junction jogs/refusals, labelled corners, and no-op history
preservation; a 128-case `proptest` checks `plan_segment_drag` vs
`Command::DragSegment`, refusal atomicity, unchanged pin net partition, normal form
(`WINV3`), `INV10`, and exact undo/redo (`WINV4`) across random sheets and drags.
All five standard checks pass locally on Windows (`cargo fmt --all --check`,
workspace clippy, `scene-counts,readback` bench clippy, `cargo test --workspace`,
and `cargo deny check`). Nothing measured; `W3.3` can call `plan_segment_drag`
directly for overlay previews.

2026-11-17 W3.2 independent review fixes - labelled-corner shrink now retains the
shortened far leg under its existing id and adds a separate jog to the old label,
instead of dropping the far leg (WD7/WD9). Both pieces pass WD4 validation. Tests
cover a real far pin, both stored endpoint orders, both axes, stretch/shrink and
exact undo/redo (WINV4). Reject off-lattice offsets before zero-length clamping,
with an atomic-refusal regression. Combined the clamp conditions to fix
if_same_then_else without suppressing the lint. Corrected planner versus command
missing-wire behavior above. The earlier five-check claim was contradicted by
independent review at the original head; this entry records the correction.
Review-fix validation on Windows: all five standard checks passed; after preserving the original b-side validation traversal direction, both clippy commands and all W3.2/TC-seg scenarios passed again. No measurements or budget verdicts.


2026-11-17 W2.2 - needs-human (WB3 uncertified). `Move` and `Reorient`
carry `FollowPolicy` and run WD3 planning before editing. Follow refusal preserves
serialized state, revision, reserved ids and redo; a failed batch rolls back prior
edits and allocations. Apply combines selected geometry, rigid labels, affected
runs, landed-pin/end splits (TC-move-14) and local normalisation into one inverse
batch restoring exact wire ids (WINV4, INV4). Selected-wire interior pin/end
contacts and overlaps are refused; ordinary interior crossings remain disconnected
(WINV1). Rerouted label placement remains W3.6. Added 128-case generated sheet,
move and reorientation tests for WINV1/WINV2/WINV4/INV10, plus refusal, landing,
rigid-label and mixed-selection/consumed-wire-id roundtrips. Caller and benchmark
scope expansion was approved by the owner. The allocation fixture retains the
64-wire and zero-allocation workload without depending on overlapping moved
geometry; the mixed-edit property retains its ranges and checks atomic refusals.
All five standard checks pass locally on Windows: fmt, both clippy configurations,
workspace tests and deny (existing advisory warnings only). The WB3 benchmark
reloads a pristine seed-42 10k sheet outside each apply timer to prevent reserved-id
growth; its Windows smoke check passes. No timed campaign or budget verdict;
owner prohibited Orion runs. Evidence: docs/measurements/W2.2.md. Independent
review found selected-wire interior capture (including a replaced run's fixed
far end) and benchmark fixture growth; these were fixed with regression coverage
before PR creation.

2026-11-17 W2.2 review fixes - needs-human (WB3 uncertified). Independent review findings
addressed. Owner answers 2026-11-17: normal form wins over WINV2 at vacated points (WD3,
WINV2 updated in wiring-plan.md); the route.rs mixed-edit and index_alloc.rs test changes
are approved. Selected-wire capture now refuses with `CommandError::Capture` (plan
signature updated) under every policy. Moved parts', wires' and labels' old points are
merged after the move in both modes, and normal form is asserted in detach mode. The route
property checks refusals against a brute-force capture oracle in both directions; the W2.2
property adds random foreign obstacles, a direct WINV1 check and planner/command refusal
agreement. Follow-ups for W2.1's owner (follow.rs, not changed here): `plan_follow` can
refuse an identity transform that the command treats as inert, and it scales
quadratically with selected wires (286 ms planning for 8000 wires, debug, Windows,
diagnostic only). Evidence: docs/measurements/W2.2.md.

2026-11-17 W2.2 second review round - needs-human (WB3 uncertified). A second independent
review found five items; all addressed in command.rs with plan updates (WD3, `CommandError`
signature). Moved labels split the wire body they land on (WD9). New
`CommandError::OffLattice` refuses taking an on-lattice end off the lattice or landing an
off-lattice pin/label on a wire body (WK1, WINV3). Capture blockers rank from the wire's low
corner (determinism). The W2.2 property moves one or two parts and generates direct pin
contacts; under follow only pairs with a foreign pin left behind at such a contact
are exempt. A lattice wire may not come to cover an off-lattice label, and `OffLattice`
names the lowest violating point (re-check follow-ups). Legacy off-lattice ends may not
split lattice wires, and exempt pairs must still gain no connection (final re-check). Two fixtures kept legal under the lattice rule: the
route mixed-edit oracle predicts `OffLattice` exactly, and index_alloc moves by one lattice
step; assertions unchanged. Open for the owner: at a point holding a selected pin, a
foreign pin and a wire end, the run follows the moved pin and the foreign pin loses its
wired connection; WINV1 does not say which side keeps the wire. For the AddWires/T6.1
owner: `AddWires` still accepts off-lattice ends. Evidence: docs/measurements/W2.2.md.
2026-11-23 W2.2 Orion campaign - blocked (WB3 fails). Owner-approved section 2.1 run on Orion, done remotely by the coordinating agent: per-apply sampling added to the WB3 bench and the frozen `docs/measurements/W2.2/run.sh` committed (`6729f8e`) before the timed run; ten passes of 100 applies of a follow-enabled `Move` of 100 parts on seed-42 `Parts10k`. Median of pass p99s 51.151 ms (range 46.770-84.264) against WB3's < 2 ms; median p50 about 42 ms. AC and `performance` governor held in every snapshot; Baloo suspended. Threshold unchanged. Next: profile `Doc::apply(Move { follow })` on `Parts10k` in a doc-lane follow-up. Evidence: `docs/measurements/W2.2/orion-2026-11-23/`.
2026-11-23 W3.4 done — completed the canvas/tool half of WD8/WQ3 rubber-band selection on top of T4.3. `crates/omnia-canvas/src/selection.rs` adds `SelectionState::from_prefs` and `SelectionState::apply_prefs` driven from `WiringPrefs::select_mode` (`SelectMode::Intersecting` WQ3/WK10 default, `SelectMode::Enclosed` option), with `SelectionState::default` delegating to `WiringPrefs::default()`, plus unit coverage for live `WiringPrefs` updates and excluding label text extents (WD8). `crates/omnia-canvas/src/overlay.rs` adds `OverlayView::with_prefs` and `OverlayView::apply_prefs` (`OverlayView::new` delegates to `WiringPrefs::default()`), plus nine GPUI simulated-input tests (`tc_band_01_nw_to_se_intersecting` through `tc_band_09_shift_adds_to_existing_selection`) covering all four drag directions × both modes over a half-covered part and Shift-add without clearing existing selection, asserting `OverlayEvent::SelectionChanged` and unchanged `SheetView` paint count (INV11). Updated `canvas-plan.md` section 9 under rule 12/16. Verified all five standard checks locally on Windows (`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback -- -D warnings`, `cargo test --workspace` with `CARGO_INCREMENTAL=0 -j 1`, including `omnia-canvas` 58/58 unit tests, `omnia-doc` 163/163 unit tests incl. `query_within_and_touching_match_independent_brute_force` + 6/6 `index_alloc`, and `omnia-golden` sheet/overlay tests, and `cargo deny check` with existing dependency warnings); no checks weakened; no measurements run.
2026-11-23 W2.2 WB3 optimisation - needs-human (WB3 awaiting Orion re-run). Root cause: `plan_follow` copied the whole sheet into a fresh document view on every call, and `route` scored every candidate before validating. The view is now layered over the document (moved selection, reservations and planned wires only; same ids as a full copy; stamp-free index reads), `route` scores lazily against an exact lower bound with validity from the same query (same answer as WD4's full sort), the point map uses `FxHashMap`, and `plan_add_wires` drops per-point index queries and per-line maps. Public signatures unchanged; wiring-plan.md wording updated. Equivalence: a temporary side-by-side harness found identical plans and errors on 50,000 random cases and on `Parts10k` after each router change; permanent view-vs-copy and stamp-free query properties added. Windows diagnostic (i7-14650HX, non-reference, interleaved before/after, 3x100 applies): p50 20.4 to 1.24 ms, median p99 22.9 to 1.49 ms. Scaling by Orion's old ratio (about 2.06x) suggests about 3.1 ms p99, so the re-run may still fail. Bench workload, threshold and tests unchanged. Evidence: docs/measurements/W2.2.md, `docs/measurements/W2.2/windows-2026-11-23-wb3-perf/`.

2026-11-23 W2.2 WB3 Orion re-run - blocked (WB3 fails). Owner-authorized section 2.1
campaign on `09ac197` completed all ten passes of 100 applies. Median of pass p99s
3.813 ms (range 2.704-4.255 ms), against WB3's < 2 ms. Median of pass p50s 2.483 ms.
AC and all four `performance` governors held in every snapshot. The desktop indexer
was recorded during the run. Evidence: `docs/measurements/W2.2/orion-2026-11-23-wb3-perf/`.

2026-11-23 W2.2 WB3 round 2 optimisation & Orion campaign - done (WB3 passes). Commit
`29d25b2` (touching only `command.rs`, `follow.rs`, `index.rs`, `points.rs`, `route.rs`,
and `run.rs`; zero CQ10 files touched, zero `#[allow]`) inlined spatial cell bounds with
stamp-free visitors, replaced `View` hash sets/maps with bitsets, flat cell overlays, and
separate reservation lists, added per-run `LocalObstacles` snapshots for Stage 2 doglegs,
packed point-map ends inline (`PackedEnd`/`PointEnds`), and specialised follow wire
addition (`plan_follow_add_wires`). Verified with `cargo fmt --all --check`,
`cargo clippy -p omnia-doc --all-targets -- -D warnings`, `cargo test -p omnia-doc`
(168/168 unit & proptests, `change_contract` 2/2, `follow_alloc` 1/1, `index_alloc` 6/6,
`route_alloc` 1/1), and `follow_command --test`. Frozen section 2.1 Orion campaign
(`docs/measurements/W2.2/run.sh`, 10 passes x 100 applies on seed-42 `Parts10k`, AC power
and `performance` governor on all 4 CPUs across all 20 snapshots, desktop indexer
suspended during run): median of pass p99s **1.815 ms** (range 1.658-2.475 ms), median of
pass p50s 1.531 ms — **WB3 (< 2.0 ms) passes** (down from 51.151 ms baseline and 3.813 ms
round 1). Evidence: `docs/measurements/W2.2/orion-2026-11-23-wb3-perf-pass/` and
`docs/measurements/W2.2.md`.

2026-11-23 W2.2 review fixes - done. Review of round 2 (`29d25b2`) found no
correctness defect. A throwaway differential test compared `route_on` on the layered
view against a full copy over 6,000 cases (about 560,000 routes, with doglegs, refusals,
reservations and the large-box fallback all reached) and agreed on every one. That check
is now permanent in `w22_view_reads_as_the_full_copy`: routes, refusals and validator
verdicts through `visit_segment`/`collect_box`, before and after `finish_reservations`, at
local and large-box spans; property ranges and case count unchanged. Also: removed an
empty branch in the `route_on` fallback, corrected the `PointEnds` comment and the
`W2.2.md` inline-capacity note (3 ends), qualified the stale 2026-11-17 "no Orion runs"
paragraph, and brought `wiring-plan.md`'s `RouteScratch` and view-allocation wording up
to date (wiring rule 16). The roadmap scope line now records the 2026-11-23 extension.
`cargo fmt --all --check`, `cargo clippy -p omnia-doc --all-targets -- -D warnings` and
`cargo test -p omnia-doc` pass locally on Orion; workspace checks run in CI.

2026-11-25 W3.5 done - tool half of Delete with wires (WD10, WQ4 default No). T5.3 had
already wired `ToolRequest::DeleteSelection` in `overlay.rs` to read
`prefs().delete_wires_with_part` when it builds `Command::Delete`. The audit traced every
canvas Delete path: the Del key (`ToolMachine::delete`, then
`OverlayView::action_delete`), `OverlayView::delete_selection` and
`SheetCanvas::delete_selection` (through the gesture owner). All of them reach that one
request, so each reads the preference current at the Delete, and a change made through
`OverlayView::apply_prefs` reaches all of them. Del during a drag, a placement or the
wire tool is still ignored. A stale or empty selection still gives no command. One gap
was found and fixed in `OverlayView::on_doc_change`: when a Delete with wires removed the
wire under the pointer, the overlay cleared its hover but the tool kept
`ToolState::Hovering` on the removed id. The tool's hover mirror is now cleared only when
the hovered item no longer exists, so a drag commit still ends in `Idle` as before (INV5
test unchanged). The rest is doc comments on `ToolRequest::DeleteSelection`,
`ToolMachine::set_prefs` and `OverlayView::apply_prefs`. `omnia-doc` is unchanged.
New simulated-input GPUI tests in `tool.rs` go through the Del key on a focused
`OverlayView` with a `SheetCanvas` attached:
- `tc_del_01_*` (flag on): R1 and both runs from its pins are removed, up to C1's pin and
  a free end. W3 beyond C1 and the label stay with their ids.
- `tc_del_02_*` (flag off): only R1 is removed, and every wire keeps its id.
- `tc_del_03_*`: a run that ends on a junction is removed, and the two collinear wires left
  there merge into (-6,6)-(6,6) with no junction.
Each test checks one revision step, exactly one `CanvasHistory` event, an empty
selection, exact live wires, INV10 (an independent `Connectivity::rebuild_with_parts`
oracle plus brute-force junctions) after delete, undo and redo, and INV4 exact-id
`content_eq` through Ctrl+Z and Ctrl+Y. `w3_5_every_delete_path_reads_the_current_preference`
toggles the preference with `apply_prefs` across the key, overlay and canvas paths.
`w3_5_del_mid_drag_is_ignored_and_hover_on_a_removed_run_clears` covers Del mid-drag and
the hover regression; with the fix removed, it fails with `Hovering(Wire(WireId(1)))`.
Handoff: Cut does not exist yet, because canvas T7.1 creates Ctrl+X. Its delete half must
pass `delete_wires_with_part` the same way (WD10: Cut behaves like Delete, as one command
and one undo step). This is recorded on W3.5 above. All five standard checks pass locally
on Windows: fmt; workspace all-target clippy; bench clippy with scene-counts,readback;
cargo test --workspace (647 passed, 0 failed, 3 ignored); cargo deny check. The first test
attempt hit transient "can't find crate" build errors, and a clean re-run fixed them. Diff
check and the rule-1 scan pass. Nothing was measured, and no thresholds, ranges, lints or
budgets were weakened.

2026-11-25 W3.5 review fixes - done. Addressed independent review findings B1-B4 and N1-N2
under coordinator-widened ownership of `crates/omnia-canvas/src/overlay.rs` (`is_rubber_banding`,
`ToolHost::request(ToolRequest::DeleteSelection)` gesture/rubber-band guard, and removed-hover
prune in `on_doc_change`). Guarded direct `OverlayView::request(ToolRequest::DeleteSelection)`
against non-`Idle`/`Hovering` tool states (B1) and both `OverlayView::action_delete` and
`ToolRequest::DeleteSelection` against live pointer rubber-band drags (`is_rubber_banding()`,
B2, preserving `INV5`). Updated `assert_inv10` and `DelRig::delete_roundtrip` in `tool.rs` to
verify deleted `WireId`s return `net_of == None` and to compare `net_at` over the union of
pre- and post-Delete fixture points (N1); tightened `tc_del_02_*` to assert surviving `PartId(1)`
and labels match `original` by id and value (N2); added `w3_5_direct_delete_request_is_ignored_during_active_gestures`
and `w3_5_delete_is_ignored_during_rubber_band_drag`; removed the attribution footer from PR
#139 (B4). Local checks passed (recorded in PR #139).

2026-11-25 W3.3 done — implemented the segment drag tool (`WD7`, `WD11`, `WINV3`, `WINV4`,
`INV5`, `INV6`, `INV11`). Added `crates/omnia-canvas/src/tool/segment.rs` with
`SegmentDragGesture`, `SegmentPreview`, and perpendicular `GRID_NM`-snapped `segment_offset`.
Widened ownership beyond `tool/segment.rs` (recorded in **Owns** above): `tool.rs` (`mod segment;`,
`ToolState::DraggingSegment`, `pointer_move_with_doc`, `pointer_up_with_doc`, single-wire segment
drag dispatch, and simulated-input GPUI tests), `overlay.rs` (lift-off hiding of the dragged
segment plus directly attached corner neighbours so `SheetView` paints exactly twice per drag
even across accepted/zero/shrink-to-zero/refused transitions, `set_segment_drag_preview`, and C4
gesture-end routing), `overlay/ghosts.rs` (`GhostPreview::Segment` rendering planned wires or
`mark/conflict` attempted wires plus outlined `Blocker::{Pin,WireEnd,WireBody,Overlap}` using
`omnia-theme` tokens only, with zero warm Omnia allocations verified in B10 test), `omnia-bench`
(`drag_segment.rs`, `driver.rs`, `harness.rs`, `lib.rs`, `main.rs`, `scripts.rs` adding
`--script drag-segment` for native and headless runs), and `tests/golden/tests/overlay.rs` plus
six `overlay-segment-drag-refused-{graphite,gray}-{100,125,150}.png` goldens (all 30 overlay
goldens match with 0 pixel differences on Windows; tolerances unchanged). Two pre-W3.3 wire-drag
tests in `tool.rs` were updated to reflect W3.3's single-wire dispatch without weakening
assertions (`t5_2_a_drag_does_not_survive_a_document_swap` now verifies `DraggingSegment` on
`WireId(0)`, and `t5_3_r_x_y_during_a_drag_commit_one_transform` uses a two-item selection
`[WireId(1), LabelId(0)]` sharing the same `(3, 2)` pivot). Headless Windows diagnostic smoke
(`bench run --sheet dense --script drag-segment --frames 20 --warmup 5 --headless`, non-reference):
`sheet_paints: 0`, `press_sheet_paints: 0`, `lift_sheet_paints: 1`, `mismatches: 0`,
`revision_changes: 0`, `allocs_per_frame.ours.max: 0.0`. No `omnia-doc` signatures changed; WB6
remains to be certified on Orion at W3.7. All five standard checks, wiki unit tests,
`git diff --check`, and Rule-1 scan pass locally on Windows.

2026-11-25 W3.3 review fixes - done. Addressed independent review findings on PR #143: updated
`canvas-plan.md` (`ToolState::DraggingSegment`, `SegmentDragGesture`, `SegmentPreview`,
`segment_offset`, `ToolMachine::{pointer_move_with_doc,pointer_up_with_doc}`, and
`OverlayView::set_segment_drag_preview` under rule 16) and `wiring-plan.md` (listing
`drag_segment.rs` for `drag-segment` under W3.3); added `DraggingSegment` to the `tool.rs` state
table, documented doc-less `pointer_move`/`pointer_up` behavior, documented the fixed hidden-set
trade-off (`INV11` vs collinear merge partners) in `tool/segment.rs`, removed leftover
`middle` in `w3_3_segment_drag_esc_and_c4_end_paths_cancel_cleanly`, and added
`t5_2_a_part_drag_does_not_survive_a_document_swap` so `ToolState::Dragging` retains document-swap
coverage. Local checks re-verified after merging `origin/main` (`16615cd`).

2026-11-26 W2.3 needs-human — implemented live move follow preview, mid-drag modifier and
reorientation updates, refusal handling, and `SheetCanvas::set_wiring_prefs` (`WD3`, `WD4`,
`WD11`, `WD12`, `WK3`, `WK7`, `WINV4`, `WINV5`, `WINV11`, `D7`, `INV4`, `INV5`, `INV6`,
`INV11`, `K6`, `K9`, `C2`, `C4`, `B10`, `UD14`) under coordinator-widened ownership recorded in
**Owns** above. `crates/omnia-canvas/src/tool/move_.rs` adds `FOLLOW_PREVIEW_CAP = 256`,
`FollowPreview`, and `DragGesture` (computing boundary points and affected runs once at drag
start, holding a fixed lift-off `hidden_items()` set across `items ∪ affected_wires` so
`SheetView` paints strictly twice per drag under `WINV11` and 0 times on clicks, caching
`plan_follow` calls on `(delta, by, alt)`, skipping `plan_follow` at identity and above
`FOLLOW_PREVIEW_CAP`, exposing `preview_wires` / `preview_junctions` / `for_preview`, and
formatting refusal notices). `tool.rs` removes the pre-W2.3 `DragGesture` duplicate, wires
`pointer_down_with_radii_and_modifiers`, `pointer_move_with_radii_and_alt`, `set_drag_modifier`,
`reorient_with_doc`, `pointer_up_inner` (`WK3` commit-time `alt`, refusal cancel +
`CanvasNotice` via `ToolRequest::Notice` / `ToolHost::command_refused`), and
`OverlayView::action_reorient`. `overlay/follow.rs` and `overlay/ghosts.rs` paint surviving
unaffected wires and restored `K6` junction dots in `stage/ink`, planned `plan.add` wires in
ghost ink + halo, and refused ghosts plus moved/stationary `Blocker` pins/wires in
`mark/conflict` using `omnia-theme` tokens only (`INV6`, 0 warm Omnia heap allocations verified
in `w2_3_b10_warm_follow_paint_makes_zero_omnia_allocations`). `overlay.rs` and `input.rs`
attach `on_modifiers_changed` onto both focused roots so `Alt` updates live previews when either
`OverlayView` or `SheetCanvas` holds focus, expose `SheetCanvas::{wiring_prefs,
set_wiring_prefs, last_notice}` and `OverlayView::{wiring_prefs, set_move_preview,
last_notice}`, and forward C2-filtered `EventEmitter<CanvasNotice>` notices without modifying
`CanvasEvent`. Added unit/GPUI simulated-input tests covering `WINV5`, `WINV11`, `WD11`,
`TC-move-01/04/05/06/07/11/13/15`, `WK7`, `set_wiring_prefs`, and C2 filtering, plus
`overlay-follow-preview` and `overlay-follow-refused` golden cases (`72/72` match at 0 pixel
differences on Windows). Updated `wiring-plan.md` §10 and `canvas-plan.md` §9 (noting for
W2.4/W2.5 that `on_mouse_move` wraps `pointer_move_with_radii_and_alt` in `run_omnia` where
nonempty `plan_follow` currently allocates its view/scratch). Status is `needs-human` awaiting
the Orion Linux/Wayland desktop check that mid-drag `Alt` reaches `omnia-app`
(`docs/measurements/W2.3.md`).

2026-11-26 W2.3 review fixes — needs-human. Addressed PR #155 independent review
findings: (1) P1-1 — corrected `docs/measurements/W2.3.md` to match `WK10`
(`follow_pin_threshold = 10` instead of `8`, noting `inverting-amp.ron` covers
`TC-move-05` via `R1` while interactive `TC-move-04` needs a `>= 10`-connected-pin
part); (2) P2-3 — extended `DragGesture` (`affected_labels` for rigid-eligible runs with
`Anchor::Boundary` at both ends, `plan_labels_sorted`, `preview_labels`, fixed lift-off
`hidden_items`, and `DragFollowCache` boxing so `ToolState` stays compact without
`#[allow]`) and `overlay/follow.rs` / `overlay/ghosts.rs` so non-selected rigid-run
corner labels (`plan.labels`) hide once at lift-off (`WINV11`) and preview as outline +
dot at their translated positions (with stationary anchor dots on rigid refusal and zero
warm Omnia heap allocations in `B10`; moved label text belongs to W3.6), while
non-rigid run labels stay unhidden in `SheetView` with their text intact; (3) P2-4 —
scoped `ToolHost::command_refused` in `tool.rs` to `Command::{Move, Transform, Reorient}`
using `RefusalVerb::{Move, Reorient}` in `tool/move_.rs` so non-move refusals stay
silent and idle reorient refusals report `"Reorient refused: ..."` without the move-only
`Alt` detach hint; (4) P2-2 — documented in `wiring-plan.md` §10 that
`CommandError::{Capture, OffLattice, OutOfBounds}` are currently validated at commit in
`Doc::apply` (follow-up dry-run validator needed in `omnia-doc` outside W2.3's
ownership) while adding GPUI coverage proving `Capture` refusals preserve `WINV4` and
emit `"Move refused: ..."`; (5) nits — documented doc-less `ToolMachine::{pointer_move,
reorient, pointer_up}` follow behavior in `tool.rs` and added `TC-move-17` (selected
wire + part) plus a non-rigid labelled-run regression test. Status stays `needs-human`
for the Orion Linux/Wayland `Alt`-during-drag session check (`docs/measurements/W2.3.md`).

2026-11-26 W3.1 done — verified and completed W3.1 (wire tool first corner and snap markers: `WD5`, `WD6`, `WK1`, `WK4`, `M10`, `INV5`, `INV6`, `INV11`, `K14`, `B10`, `TC-corner-01..04`, `TC-snap-09`). Confirmed `T6.2` already implemented the `WD6` first-leg choice/lock/Space-flip state in `crates/omnia-canvas/src/tool/wire.rs` and the five distinct `stage/snap` marker shapes (`Pin`, `WireEnd`, `Junction`, `WireBody`, `Grid`, using `omnia-theme` tokens only) in `crates/omnia-canvas/src/overlay/snap_marker.rs`, plus the 30 wire-preview/snap-marker goldens across both themes (`graphite`, `gray`) at 100%/125%/150% in `tests/golden/tests/overlay.rs`. Added GPUI simulated-input tests in `crates/omnia-canvas/src/tool/wire.rs` (`tc_corner_01_to_04_simulated_input_and_zero_sheet_paints`, `tc_snap_09_simulated_input_25_and_800_zoom_zero_sheet_paints`) verifying `TC-corner-01..04` (right -> horizontal, up -> vertical, diagonal tie -> horizontal, lock until Space flip, fresh leg per segment, zero `CachedSheet` notifies / zero pointer `SheetView` paints) and `TC-snap-09` (identical snap-class selection at 8 px inside / `Grid` fallback at 12 px outside across 25% and 800% zoom for `Pin`, `WireEnd`, `Junction`, and `WireBody` with zero `SheetView` paints). No files outside W3.1's `Owns` were modified. All five standard checks (`fmt`, workspace clippy, bench clippy with `scene-counts,readback`, `cargo test --workspace` incl. `omnia-golden`, `cargo deny check`) plus `git diff --check` pass locally on Windows; no checks weakened; no reference measurements run.

2026-11-26 W3.6 done — implemented WD9 label placement on rerouted runs, splitting of
planned rerouted segments at placed label coordinates, moved-part pin-riding labels, and
follow-preview painting of all moved labels. `crates/omnia-doc/src/follow.rs` adds
`has_pin_labels`, `collect_pin_labels_only`, `nearest_lattice_point_on_run` (Manhattan
nearest lattice point on the new run, breaking ties toward the unmoved end `b` when
present and then `(x, y)`), and `split_wires_at_points` (splitting `wires` at each
placed corner label before inserting into `View` and `FollowPlan::add`), plus moves
non-selected labels sitting on moved parts' pins with those pins (keeping zero allocations
on the empty-boundary/pin-label-free fast path). Widened ownership to
`crates/omnia-canvas/src/overlay/follow.rs` so `paint_follow_preview` renders every
moved label in `plan_labels_sorted` (rigid corners, rerouted corners, and pin-riding
labels) while retaining stationary `ink_secondary` dots for hidden `affected_labels` on
refusal/detach (`B10` zero warm Omnia allocations). `crates/omnia-doc/src/command.rs` was
left untouched (it already consumes `FollowPlan::labels` and splits on `AddLabel`).
Added `w3_6_winv9_winv6_random_labelled_runs_and_pin_labels` (128-case `WINV9`/`WINV6`/
`WINV4`/`INV10`/`WINV3` property test) and `w3_6_tc_label_01`–`04` in `follow.rs`,
`w3_6_wd9_wire_body_split_on_lattice_and_half_grid_and_tc_label_04` in `tool/label.rs`,
and `w3_6_b10_warm_rerouted_and_pin_label_follow_paint_makes_zero_omnia_allocations` in
`overlay/follow.rs`. All five standard checks (`cargo fmt --all --check`, workspace
all-target `clippy -D warnings`, `omnia-bench` `--features scene-counts,readback`
`clippy -D warnings`, `cargo test --workspace`, `cargo deny check`) and Rule-1 scan pass
locally on Windows; no budgets certified or thresholds weakened.

2026-11-26 W3.6 done (review of #160 addressed) — fixed all independent review findings: (B1)
removed `tie_along` from `nearest_lattice_point_on_run` so reroute ties break strictly by
Manhattan distance to unmoved end `b` then `(x, y)`, with dogleg regression
`w3_6_b1_dogleg_tie_break_uses_coordinates_without_along_distance`; (B2) added
`route_on_checked` in `crates/omnia-doc/src/route.rs` so rerouted runs with riding corner
labels validate label-induced segment splits during WD4 candidate selection (rejecting
candidates whose label split lands on a crossing foreign wire body), with regression
`w3_6_b2_label_split_on_foreign_crossing_is_rejected_and_nets_stay_separate`; (B3)
widened `affected_labels` in `tool/move_.rs` to collect all affected run corner labels
(rigid and rerouted) plus moved-part pin labels at lift-off (`WINV11`), enabled
`plan_follow` for unwired pin-label drags, and exposed `TextCache::paint_follow_net_labels`
so `overlay/follow.rs` paints cached K8/K9/K11 label text for both moved and stationary
hidden labels (culling stationary text by glyph bounds rather than the 16 px marker margin
and enforcing K9's global 700-label cap + `(font size, y, x, id)` priority across sheet +
overlay by deferring runner-up sheet candidates to the overlay without extra `SheetView`
repaints) with zero warm Omnia allocations (`B10`), updating `wiring-plan.md` and tests in
`tool/move_.rs`, `tool.rs`, `sheet/text.rs`, and `overlay/follow.rs`; (N1) strengthened
the `WINV4` refusal check in `follow.rs` from `content_eq` to full `Doc` `PartialEq`.
Merged `origin/main` (keeping `W3.1` and `W3.6` entries in order). All five standard
checks pass locally.

2026-11-28 W3.7 needs-human — prepared the Milestone W3 Orion reference campaign (`WB6` +
`T2.7` table, canvas plan §2.1: 10 rotating interleaved repetitions at 100% and 125%, 140
invocations) in `docs/measurements/W3.7/{gate.py,owner-run.sh,test_gate.py,order.json}`
(15/15 gate unit tests passing) and recorded single-pass non-reference Windows diagnostics
(incomplete under §2.1's ten-repetition protocol; certifies nothing) in
`docs/measurements/W3.7.md` and `docs/measurements/W3.7/windows-diag/` (including
`run.ps1`, observed `order.json`, raw JSON reports, and before/after condition snapshots;
i7-14650HX, Intel UHD Graphics driver `32.0.101.7088`, Windows 11 Home `10.0.26200`,
`1536×864` logical / `1920×1080` device at `scale_factor = 1.25`, `60.0 Hz`, battery
43%→40%, `Silent` scheme). Wired the existing `#[cfg(test)]` `crate::proptest_config`
helper onto the four remaining `ProptestConfig::with_cases(...)` blocks in
`crates/omnia-doc/src/{follow.rs,route.rs,run.rs}` (zero production code changed; defaults
unchanged) so `PROPTEST_CASES=2560` scales every `WINV` property test to ≥10× its default.
10× Windows results: `PROPTEST_CASES=2560 cargo test --locked -p omnia-doc --lib` passed
238/238 (`597.24 s`, covering `WINV1`–`WINV4`, `WINV6`–`WINV10` at 10×–26.7×),
`PROPTEST_CASES=2560` `wd8_rubber_band` passed 3/3 (`0.98 s`), `WINV5`/`WINV11`
simulated-input tests passed in `cargo test --workspace`, and the `WB3`
`follow_command --test` smoke check passed. Windows release diagnostics (`600` warmup +
`600` frames): `dense-drag-segment` `d2p` p99 `5.210 ms`, `frame_ms` p99 `0.838 ms`,
`sheet_paints = 0`, `press_sheet_paints = 0`, `lift_sheet_paints = 1`, `revision_changes =
0`, traced attribution `PASS` (`0` counted misses); `1k-pan` `2.042 ms`, `1k-zoom`
`2.796 ms`, `10k-pan` `3.002 ms`, `10k-zoom` `4.235 ms` (all four `T2.7` cases `ours.max =
0`). Two findings/deferrals recorded for owner review before Orion certification: (1)
`W2.4`/`W2.5` benches (`WB1`, `WB2`, `WB4`, `WB7`) do not exist yet (blocked behind `W2.3`
`needs-human`) and are deferred until `W2.4`/`W2.5` land; (2) `dense-drag-segment`
observed `allocs_per_frame.ours.max = 41` on Windows (Orion pending; `W3.3`'s `0.0` was a
headless smoke result captured before `T6.2` [`715061a`, merged in `7337b30`] first wrapped
`on_mouse_move` pointer moves in `run_omnia`, with `W2.3` [`0e875ba`] later changing the
call inside that existing wrapper to `pointer_move_with_radii_and_alt`, where
`plan_segment_drag_inner` allocates per snapped offset change; `B10` left strict at `== 0`
in `gate.py`). All five standard checks pass locally on Windows; status left `needs-human`.

2026-12-05 W4.1 done — started under explicit 2026-12-05 owner waiver while `W3.7` remains
`needs-human` on Orion (all `W3.1`–`W3.6` code is `done` on `main`; no `HW2` checkpoint
crossed). Added workspace test crate `tests/wiring/` (`omnia-wiring-tests`, registered in
root `Cargo.toml` and `Cargo.lock` with zero new external dependencies) containing 52 human-readable
RON scenario fixtures in `tests/wiring/fixtures/` (`TC-move-01`..`TC-move-17`,
`TC-count-01`..`TC-count-02`, `TC-snap-01`..`TC-snap-09`, `TC-corner-01`..`TC-corner-04`,
`TC-seg-01`..`TC-seg-04`, `TC-band-01`..`TC-band-09`, `TC-label-01`..`TC-label-04`,
`TC-del-01`..`TC-del-03`) and runner `tests/wiring/tests/scenarios.rs` executing every
fixture through real `Doc::apply` commands, `omnia_doc::{plan_follow, snap, connected_pins,
plan_segment_drag}` and pure `omnia_canvas::{Camera, SelectionState, DragGesture,
SegmentDragGesture, WireGesture}` state machines without a GUI window, checking `WINV3`
normal form, `WINV4` refusal/undo/redo round-trips, net connectivity, and printing an `id` /
`result` summary table (`52/52` passed). Relied on `WK10` / `WQ1`–`WQ7` defaults
(`follow_on_move = true`, `follow_pin_threshold = 10`, `Alt` invert, `select_mode =
Intersecting`, `delete_wires_with_part = false`, refuse on no route). Local checks on macOS
(dev host, non-reference, `rustc 1.100.1`): `cargo fmt -p omnia-wiring-tests --check`,
`cargo clippy -p omnia-doc -p omnia-canvas -p omnia-wiring-tests --all-targets -- -D
warnings`, `cargo test -p omnia-wiring-tests -- --nocapture` (`52/52` fixtures pass),
`OMNIA_HEADLESS_CI=1 cargo test -p omnia-doc -p omnia-canvas -p omnia-wiring-tests`, `cargo
deny check`, `python3 -m unittest discover -s .github/wiki`, and `git diff --check` all
pass (zero `#[allow]`/`#[expect]`); full `windows-latest` CI (including `omnia-bench`,
`omnia-plugin`/`omnia-agent` clippy, and `omnia-golden` Windows renders) left to CI.

2026-12-05 W2.3 needs-human — Owner granted a dated 2026-12-05 waiver past `W2.3` so direct downstream tasks (`W2.4` and `U5.4`; `W2.5` still waits for `W2.4` to be `done`) may start while `W2.3` remains `needs-human` pending the interactive Orion KDE Wayland `Alt`-drag check.

2026-12-06 W2.4 done — started under the explicit `2026-12-05` owner waiver past `W2.3` (`needs-human`; `T5.4` is `done`). Implemented `bench follow` (`crates/omnia-bench/src/follow.rs`, `lib.rs`, `main.rs`) in both `--parts N [--moves M]` (`WB1`, `WB2`) and `--refusals` (`WB7`) forms with `Blocker`-kind breakdown (`pin`, `wire_end`, `wire_body`, `label`, `overlap`, `sheet`), plus `bench run --script drag-part --wired` (`WB4`; `crates/omnia-bench/src/{drag_part.rs,main.rs,scripts.rs}`) choosing a wired part (`part_has_attached_run`) and applying `WK10` follow preferences (`follow_on_move = true`, `follow_pin_threshold = 10`). Preserved `parts-plan.md` `PD11` (`generate.rs` untouched; `stress_sheet_fingerprints_stay_fixed_across_symbol_additions` passes): T2.4's stress sheets already attach wires at `def.pins[0]` for `100%` of parts (`1k`: `1,000/1,000`, 2 runs/part; `10k`: `10,000/10,000`, 2 runs/part; `dense`: `1,000/1,000`, 4 runs/part). Added unit tests for determinism and `compare` compatibility, wired-part share, `Blocker`-kind reporting, `--wired` part selection skipping unwired center parts, and headless `--wired` follow preview (`plan_calls > 0`, `INV5`, `INV11`). Non-reference macOS release diagnostics (`Apple M1 Max`, 10 CPUs, 32-core GPU, macOS `27.2.1`, `1728×1117` @ `2.0x` `120 Hz`, battery `56%`, `rustc 1.98.1`, `docs/measurements/W2.4.md` + `docs/measurements/W2.4/*.json`; certifies no Orion budget): `follow --parts 1` p50/p99 `0.0020/0.0109 ms` (`1k`), `0.0056/0.0342 ms` (`10k`), `0.0147/0.1196 ms` (`dense`); `--parts 100` p50/p99 `0.2605/12.0037 ms` (`1k`), `0.3125/10.2099 ms` (`10k`, 35/1000 refusals), `0.3049/3.9852 ms` (`dense`, 1000/1000 refusals); `--refusals` `0.0%` (`1k`), `0.1%` (`10k`, `wire_end: 1`), `25.5%` (`dense`, `255/1000`: `pin: 12`, `wire_end: 194`, `wire_body: 13`, `overlap: 36`, `label: 0`, `sheet: 0`); headless `drag-part --wired` (`60` warmup + `600` frames) gave `sheet_paints = 0`, `press = 0`, `lift = 1`, `plan_calls = 660`, `transitions = 600`, `mismatches = 0`, `revision_changes = 0`, `allocs_per_frame.ours.max = 45/45/63` (`1k`/`10k`/`dense`; `plan_follow` inside `run_omnia` per `wiring-plan.md` §10); native macOS `bench run` runs exited `0` after drawing all frames (`gpui_macos` `cx.quit()` terminates via AppKit before `harness::run_app` returns to write `--json`, so Orion/Windows captures `WB4` native timing in `W2.5`). Local checks (`rustc 1.98.1`): `cargo fmt --all --check`, `cargo clippy -p omnia-doc -p omnia-canvas -p omnia-wiring-tests --all-targets -- -D warnings`, `cargo clippy -p omnia-bench --all-targets --features scene-counts,readback` / `--features headless` (zero warnings in touched files; 2 pre-existing macOS-only `dead_code` warnings in `spike/plugin_surface.rs`), `cargo test -p omnia-bench --lib` (`78/82` pass, 1 ignored, 3 pre-existing macOS `ek10_*` failures in `spike/plugin_surface.rs`), `cargo test -p omnia-bench --lib --features headless headless_drag_part_wired` (`1/1`), `OMNIA_HEADLESS_CI=1 cargo test -p omnia-doc -p omnia-canvas -p omnia-wiring-tests` (`236` + `2` + `3` + `256` + `35` + `2` = `534` pass), `cargo deny check`, `python3 -m unittest discover -s .github/wiki` (`35/35`), `git diff --check`, and zero `#[allow]`/`#[expect]` added; `windows-latest` workspace clippy/tests left to CI.
2026-12-06 W4.3 done — recorded W2.4's deterministic `bench follow --refusals` (`seed = 42`, `moves = 1000`, non-reference Apple M1 Max macOS diagnostics in `docs/measurements/W2.4.md` and `docs/measurements/W2.4/follow-{1k,10k,dense}-refusals.json`; certifies no Orion budget) refusal rates and blocker-kind breakdowns: `1k` `0.00%` (`0/1000`), `10k` `0.10%` (`1/1000`: `wire_end: 1`), and `dense` `25.50%` (`255/1000`: `wire_end: 194`, `overlap: 36`, `wire_body: 13`, `pin: 12`, `label: 0`, `sheet: 0`). Because the geometry-deterministic `dense` refusal rate (`25.50%`) exceeds WB7's 2% threshold (`WK8`), this diagnostic prompted the owner's 2026-12-06 `HW3` decision: accept the refusal rate, keep `WQ7 = Refuse`, and mark `W4.4` `blocked (not needed)` (per wiring-roadmap.md rule 16, updated `wiring-plan.md` section 9 and section 12 `WQ7`). Orion `W2.5` will still confirm `WB7` on the reference machine per canvas plan §2.1. Verified locally with `python3 -m unittest discover -s .github/wiki`, `git diff --check`, and Rule 1 scan; Rust/Cargo standard checks left to CI (docs-only change).

2026-12-06 W4.2 needs-human — created the HW2 manual scenario validation checklist, pre-flight guide, and results tabulation template in `docs/measurements/W4.2.md` covering all 41 expanded `MT: yes` scenarios from `wiring-plan.md` §8 (31 MT rows, with `TC-corner-01..03`, `TC-band-01..08`, and `TC-del-01, 02` expanded to individual scenario IDs and all 11 `MT: no` rows excluded). Included explicit step-by-step `Alt` modifier verification (`WK3`, live `ModifiersChangedEvent` preview toggle and `Alt`-held-at-mouse-up commit) for `TC-move-04` (`>= 10` connected pins) and `TC-move-05` (`< 10` connected pins, using a fixture-matched sheet so neither pin reconnects to its old wire), `WK10` / `WQ1`–`WQ7` default settings (`follow_on_move = true`, `follow_pin_threshold = 10`, `select_mode = Intersecting`, `delete_wires_with_part = false`, `WQ7 = Refuse`), pre-flight notes for `.omnia` extension handling (`tests/golden/inverting-amp.ron` copy vs scratch sheets vs Appendix A fixture-matched `.omnia` templates covering 9/10-pin, label, `TC-move-01`/`05`/`15`, `TC-snap-01`/`05`/`07`, and `TC-del-01`–`03` topologies while `PlaceNetLabel` stays disabled), explicit wire-chain `Esc`/diagonal-step rules for `TC-corner-01..03`, and the five-column HW2 results table (`Scenario`, `Specified result`, `Observed result`, `Same or different`, `Explaining WD`) plus `Unexplained differences (for owner review)`. Docs only; nothing in code changed (`rule 14`). Verified programmatically that all 41 MT scenarios appear in both the checklist and results table (and zero `MT: no` scenarios appear), `python3 -m unittest discover -s .github/wiki` (`35/35`), `git diff --check`, and Rule 1 neutral-reference scan; `HW2` owner execution pending.

2026-12-06 W2.5 todo (pre-gate fix on `fix/W2.5-follow-perf-allocs`; W2.5 status unchanged) — Added `FollowScratch` / `plan_follow_in` (`wiring-plan.md` §10): the boundary, flat affected-run buffers (`Doc::affected_runs_flat` into `AffectedRunsBuf`, so output sorting never permutes heap allocations across slots), final-geometry view buffers, `RouteScratch` (created on the first nonempty-boundary call), and `split_wires_at_points` buffers (copying `out` back into `wires` via `clear` + `extend_from_slice` so neither vector drops capacity) persist across calls, and `plan_follow` calls `plan_follow_in` with a fresh scratch. Internal buffers grow lazily when routing, `Alt`/orientation changes, or busier junctions first exercise them; once `FollowScratch` and `DragGesture`'s preview buffers (`FollowPlan`, junction-candidate, preview-junction, and spatial-query scratch buffers, e.g. `query_scratch`) hold sufficient capacity for the exercised path, subsequent accepted, detached, and refused preview steps allocate nothing. `ToolMachine` owns one and `DragGesture::update_preview_in` / `set_alt_in` plan through it on pointer move, `Alt`, mid-drag reorient and the final preview check in `pointer_up_inner` (release commit cloning and `format_follow_refusal` stay release-only outside the drag-motion loop). `B10`: `tests/follow_alloc.rs` (empty boundary, pin labels only, rigid with corner label, rerouted with riding label, spilled six-segment run with two labels plus a pin label, detach restart, caged refusal, reorient, first-repeat sort-swap regression `b10_first_repeat_zero_alloc_when_sort_swaps_short_and_spilled_run`, and label-heavy split regression `b10_first_repeat_zero_alloc_on_label_heavy_split`) asserts `0` warm allocations and equality with cold `plan_follow` at every step; `b10_warm_follow_drag_makes_zero_heap_allocations` verifies cold `plan_follow` equality during warm-up and `0` allocations, preview state, and replan activity on the measured pass; non-reference headless `drag-part --wired` diagnostics (Apple M1 Max, 10 CPUs, macOS 27.2.1, `rustc 1.98.1`, `--locked --release`; certifies no budget) now give `allocs_per_frame.ours.max = 0.0` on `1k`/`10k`/`dense` (was `45/45/63`), with `plan_calls = 660`, `refused_frames = 27/0/380`, `press = 0`, `lift = 1`, `mismatches = 0`, `revision_changes = 0` unchanged. Qualified `docs/measurements/W2.4.md` line 60 so its `WB2` tail note is stated as a hypothesis consistent with what W2.4's aggregate JSON recorded; WD4 routing/scoring logic and `bench follow` are unchanged, and Orion `W2.5` certifies `WB2` under canvas plan §2.1. Planner semantics are bit-for-bit unchanged: `Debug` dumps of every `FollowPlan`/`FollowError` over 1,000 moves of `1k`/`10k`/`dense` × `--parts 1`/`100` match `origin/main` for cold `plan_follow` and for one warm scratch shared across all moves, and `bench follow` `accepted`/`refused`/`blocker_kinds`/`runs_per_plan` match on all nine `--parts`/`--refusals` cases. `bench follow` still measures cold `plan_follow` and is unchanged.

2026-12-06 W2.5 needs-human — Prepared the 200-invocation Orion gate (`docs/measurements/W2.5/{gate.py,owner-run.sh}`) for WB1–WB4, WB7, and T2.7 with frozen binaries, ten rotating repetitions per case, raw evidence, and eDP-1 DPMS wake verification before inhibition. The hardware-independent syntax and order self-check and synthetic replay passed. On the non-reference macOS Apple M1 Max with Rust 1.98.1, `PROPTEST_CASES=2560 cargo test --locked -p omnia-doc --lib` passed 256/256, including WINV1, WINV2, WINV4, WINV6, and WINV8 at 2,560 cases per listed property. See `docs/measurements/W2.5.md` for commands and results. Orion timing and the same-commit 10× WINV run await the owner. HW3 is resolved with WQ7 = Refuse and W4.4 blocked (not needed).

2026-12-06 W3.7 needs-human — Archived the Orion reference campaign on `716e5fb`
(Core i5-7300U, Intel HD Graphics 620 Mesa Vulkan, Linux `7.2.7-arch1-1` Wayland,
native `eDP-1` 1920×1080 at 60 Hz, AC, `performance` governor). WB6 dirty-to-present
median run p99 was 2.145 ms [2.080, 2.249] at 100% and 1.564 ms [1.536, 1.641] at 125%
against a 16.664 ms refresh. T2.7 passed at both scales, with zero counted missed
refreshes and zero maximum Omnia allocations per frame across all 100 motion runs.
The live gate exited 2 during post-collection summarization because its startup schema
predated UB1's `"shell": false` field. The corrected validator replayed all 140
invocations with exit 0. The original exit and logs are preserved. The earlier
`2026-12-07T01:00:43Z` attempt is archived as incomplete after DPMS blanked the panel
during the 13m02s cold build. On the measured commit, `PROPTEST_CASES=2560` passed
256/256 `omnia-doc --lib` tests and 3/3 `omnia-canvas --lib wd8_rubber_band` tests.
See `docs/measurements/W3.7.md` for the tables and evidence. The W2.5 Orion table
remains pending.

2026-12-06 W4.2 done — owner signed off `HW2` after running all 13 Batch 1 Move scenarios on macOS with an Apple M1 Max and debug `omnia-app` build `7d5e434`. Twelve matched the specified result. `TC-move-11` kept electrical connectivity and showed a pin-stub approach overlap and symbol collision on rotation. Logged that difference and the `U1` half-grid snap jump in `docs/measurements/W4.2.md`. The owner waived manual execution of the remaining 28 scenarios at sign-off based on the passing automated `W4.1` `TC` suite. No code changed under rule 14, and the session certifies no timed budget. Local checks covered `cargo fmt --all --check`, all 35 wiki unit tests, `git diff --check`, all 41 scenario rows and checklist states, absence of pending placeholders in the results, and the Hard Rule 1 neutral-reference scan.

2026-12-06 W2.5 done — The 200-invocation Orion gate passed at release commit
`ff24e25b7b3adc328a84b0cef2fb19cc6fa20963` with `rustc 1.98.1` on the Intel Core
i5-7300U at 2.60 GHz (four logical CPUs), Intel HD Graphics 620 (KBL GT2) hardware
Vulkan with the Intel open-source Mesa driver, and Linux `7.2.7-arch1-1` Wayland.
Native `eDP-1` ran fullscreen at 1920×1080 and 60 Hz (1920×1080 logical at 100%,
1536×864 at 125%), with AC and all four governors at `performance` before and
after each invocation. WB1, WB2 and WB3 median run p99s in ms were
0.025 [0.023, 0.026], 0.735 [0.712, 0.766], and 1.846 [1.825, 1.961].
WB4 1k dirty-to-present p99s were 1.938 [1.910, 1.987] and 1.454 [1.407, 1.525]
at 100% and 125%. WB4 10k values were 1.942 [1.855, 2.066] and
1.444 [1.418, 1.463], all within 16.664445 ms. The 1k and 10k drag frame p99
medians were 1.003 / 1.024 ms at 100% and 0.762 / 0.761 ms at 125%. INV5 and
INV11 recorded zero revision changes and zero motion or press sheet paints.
D7 recorded one lift paint per drag. WB7 recorded 25.50% refusals (255/1,000,
with 194 wire-end, 36 overlap, 13 wire-body, 12 pin, zero label and zero sheet
blockers). HW3 already resolved to keep WQ7 = Refuse.
T2.7 passed B2–B5, B9 and B10 at both scales. B2 paired medians were 50.768 and
53.326 ms. B3 pan/zoom frame p99 medians were 1.725/2.815 and 1.187/2.255 ms.
B4 pan/zoom medians were 2.233/5.419 and 1.680/5.335 ms. B5 worst frames across
drag, pan and zoom were 4.119/3.021 ms for 1k and 5.915/7.127 ms for 10k.
B9 private memory peaked at 180.406 MB at 100% and 177.484 MB at 125%.
Across all 120 motion runs, B10 recorded zero maximum Omnia allocations per
frame and attribution counted zero missed refreshes. Same-commit 10× WINV
(WINV1, WINV2, WINV4, WINV6, WINV8) passed 256/256 with zero failures and zero
ignored in 1338.31 s. See `docs/measurements/W2.5.md` for the full tables and
archive. Verified with the pinned `cargo fmt --all --check`, gate self-check,
byte-exact archive replay (exit 0), 35 wiki tests, `git diff --check`, and the
Hard Rule 1 neutral-reference scan. Remaining Rust workspace checks left to CI.

2026-12-07 W3.7 done — all Milestone W3 gate requirements pass on Orion.
W2.5 certified the Orion table (WB1–WB4, WB7, T2.7 and 10× WINV on `ff24e25`)
and W3.7 recorded passing WB6, T2.7 and 10× WINV on `716e5fb`.
See [W3.7 measurement record](docs/measurements/W3.7.md).

2026-12-07 W4.5 needs-human — wrote the final wiring report in `docs/wiring-report.md` consolidating certified Orion results from `W2.5` (`ff24e25`: `WB1` `0.025 ms`, `WB2` `0.735 ms`, `WB3` `1.846 ms`, `WB4` `1k`/`10k` `1.938`/`1.942 ms` at 100% and `1.454`/`1.444 ms` at 125%, `WB7` `25.50%` resolved at `W4.3` to keep `WQ7 = Refuse` / `W4.4` not needed) and `W3.7` (`716e5fb`: `WB6` `2.145`/`1.564 ms`, `B10 = 0`, `0` missed refreshes across all 220 motion runs, 10× `WINV` `PROPTEST_CASES=2560`), `HW2` differences from `W4.2` (`12/13` Same, `TC-move-11` visual/routing difference with connectivity intact, `U1` half-grid snap note, `28/41` waived), and fresh `origin/main` (`a2c4269`) verification (`52/52` `omnia-wiring-tests` `TC` fixtures, `256/256` `omnia-doc --lib`, `38/38` non-ignored `omnia-doc --tests`, `237/237` `omnia-canvas --lib`). Added the one-command Orion `WB5` campaign runner and validator in `docs/measurements/W4.5/{owner-run.sh,gate.py,test_gate.py}` (`10/10` unit tests passed, `bash -n` passed). Non-reference macOS diagnostic (`Apple M1 Max`, `32 GB RAM`, `macOS 27.2.1`, battery `39%` discharging, `rustc 1.98.1`, commit `a2c4269`; certifies nothing) measured `hit --sheet 10k --snap` p99 `0.0003 ms` (max `0.0030 ms`) and `dense` p99 `0.0003 ms` (max `0.0022 ms`). Left `needs-human → HW4` because `WB5` has not yet been measured on Orion (`AGENTS.md` Hard Rule 3) and `HW4` awaits owner review of the completed report. Local checks (macOS, pinned `rustc 1.98.1` via `~/.cargo/bin`): `cargo +1.98.1 fmt --all --check`, `cargo test --locked -p omnia-wiring-tests -- --nocapture` (`52/52`), `cargo test --locked -p omnia-doc --tests` (`256` lib + `38` integration, `1` ignored), `cargo test --locked -p omnia-canvas --lib` (`237/237`), `python3 -B docs/measurements/W4.5/test_gate.py -v` (`10/10`), `bash -n docs/measurements/W4.5/owner-run.sh`, `python3 -m unittest discover -s .github/wiki` (`35/35`), `cargo deny check bans licenses sources` (`advisories` flags two pre-existing upstream `serde_json` advisories on `origin/main`, untouched here), `git diff --check`, and Hard Rule 1 scan passed; full workspace Clippy and Windows test matrix left to CI. Next: run `bash docs/measurements/W4.5/owner-run.sh` on Orion, archive `WB5`, and close `W4.5`/`HW4`.

2026-12-07 W4.5 done — certified `WB5` on Orion (`8eb586548a8c98639d96a4d529e2352bd9ba57ac`, Intel Core i5-7300U, Intel HD 620, Arch Linux 7.2.7 KDE Wayland, `eDP-1` 1920×1080 @ 60 Hz 100%, AC mains online, `performance` governor on all 4 CPUs with `powersave` restored on exit, Baloo idle, DPMS on, `omnia-bench` SHA-256 `8beb884babd8652a1e27077f635926886193fa2672abf0ce15af8f7f7a8d703f` matched before and after) via `docs/measurements/W4.5/owner-run.sh --remote` (10 rotating passes): `hit-10k-snap` (`WB5`) median p99 `0.0008 [0.0008, 0.0009] ms` (p50 `0.0003 ms`, worst `0.0491 ms`, limit `< 0.2 ms` → PASS) and `hit-dense-snap` diagnostic median p99 `0.0007 [0.0007, 0.0007] ms` (p50 `0.0003 ms`, worst `0.0096 ms`). Post-timing Orion verification on `8eb5865` passed: `omnia-wiring-tests` `52/52` (`0.14 s`), `omnia-doc --lib` `256/256` (`91.87 s`), `omnia-canvas --lib` `237/237` (`27.37 s`). Fixed `docs/measurements/W4.5/gate.py` (`verify_journal` checking exact types for `"case"`/`"exit"` matching `docs/measurements/W3.7/gate.py::write_record` plus chronological `time_utc` ordering) and `test_gate.py` (`11/11` pass); replayed `gate.py summarize docs/measurements/W4.5/orion-2026-12-07/gate` (`Verdict: pass`, archived with all 20 JSONs and logs in `docs/measurements/W4.5/orion-2026-12-07/`). Updated `docs/wiring-report.md` and recorded owner `HW4` approval (`2026-12-07`), closing `W4.5` as `done`. Verified locally: `python3 -B docs/measurements/W4.5/test_gate.py -v` (`11/11`), `python3 -B docs/measurements/W4.5/gate.py summarize docs/measurements/W4.5/orion-2026-12-07/gate` (exit 0), `bash -n docs/measurements/W4.5/owner-run.sh`, `python3 -m unittest discover -s .github/wiki` (`35/35`), `git diff --check` clean on edited code/docs (raw Orion transcripts/conditions preserved verbatim), and Hard Rule 1 scan; Rust workspace checks left to CI.

2026-12-07 W2.3 done — owner waived the remaining interactive Orion Linux/Wayland `Alt`-during-drag desktop session check to keep development momentum (revisiting later if needed); recorded the dated waiver in `docs/measurements/W2.3.md` (automated `WINV5`/`WINV11`/`TC-move-04`/`TC-move-05`/`TC-move-13`/`B10 = 0` tests, `72/72` overlay goldens, and `W4.2` macOS interactive `Option`/`Alt` checks already pass). Updated `W4.4` heading from `blocked (not needed)` to `not needed (W4.3 / HW3 kept WQ7 = Refuse)` so the wiki counts the declined optional router consistently with `T6.3`'s `replaced` status and reports the wiring roadmap 100% done (`24/24`, `1` other). Verified locally: `python3 -m unittest discover -s .github/wiki` (`35/35`), `build_wiki.py` render check (Wiring `100%`, `all done`), `git diff --check`, and Hard Rule 1 scan.

2026-12-13 W5.1 done — #331 item 1. WD4, D2, T6.1, INV2 and WINV3. Checked canvas drawing
rejects retraces and body penetration before union. Follow, segment drag, interactive placement
and paste check transformed bodies. The low-level union and load paths remain available.
TC-move-05 covers a tangent detach and a separate regression covers the original blocked step.
Updated AINV11 schemas and transcripts. AB3 now moves attached stubs with four movable parts
on the same stress sheets. Its previous certification does not cover the revised workload.
Local macOS checks passed for all 52 wiring scenarios, affected suites, allocation tests,
doctests, formatting, both Clippy runs and dependency policy. The workspace run was not green.
The toast expiry failure reproduced on main, and Windows golden checks remain for CI.
No budget certified.
Review (Gemini 4 Neon, 2026-12-14): inset terminals now escape through any face on their
outer side of the body centre (WD4 amended), so XMM, XSC and XBP accept upward leads in all
orientations. Moved-wire, paste and stationary-wire blockers rank by geometry before id, and
checked placement validates before testing the body. Follow-up, not in W5.1: the padded
150-unit instrument bounds still refuse wires up to about 7 mm above the drawn case.

2026-12-13 W5.2 done — #331 item 2. WD6 (amended), WD4, WINV4, WINV7, INV5, B10, INV11. The WD6 first leg is
now a preference: preview and click share the `DrawWires` check, try the other L only when the
preference is blocked, and keep the preference for later motion. A blocked straight path or two
blocked bends keep the anchor and reuse the WD7 refusal ghost. Space no longer bypasses
validation. Builds on W5.1 (#334, merged). Tests TC-bend-01 to TC-bend-04 (unit and
simulated input) and a warm-path allocation test. Local macOS checks only; Windows goldens left
to CI. No budget certified.

2026-12-14 W5.3 blocked (macOS workspace tests) — WD4, WD5, WD6, WINV4, INV5, B10.
Omnia_5 terminal starts use transformed pin geometry. Shift-click connects and continues
without implicit connections on hover. Space, collision fallback and per-click undo remain.
Pinned Rust 1.98.1 on macOS arm64 passed fmt, both Clippy commands, deny and 276 canvas
and wiring tests, including the simulated chain and warm allocation check. No budget run.
Workspace tests failed at the manual toast dismissal in omnia-app shell.rs:2371, also in
isolation. A supplementary no-fail-fast run showed agent approval golden differences on
macOS and was stopped early. Leave those UI checks to Windows CI. No baselines changed.

2026-12-14 W5.3 done — Review fixes after the independent review by Claude Sonnet 5.5 (WD6,
M10, TC-corner-01..06, TC-chain-01..03). Windows CI ("Standard checks (windows-latest)") passed
on the earlier head 45194c2f, so the macOS-only workspace failures there were not caused by this
change. Merge waits for green CI on the current head; if it fails, the status goes back to
`blocked`. TC-corner-01..03 now state a non-terminal start; new rows TC-corner-05/06 and
TC-chain-01..03 specify the pin face axis, the equidistant fallback and the Shift-click chain,
and the tests cite them. The first WD6 bullet points to the W5.3 rule, and the M10 reference
row is restored to its original text. New tests run all 8 orientations of an asymmetric body
with an off-face pin, the equidistant tie, Shift-click on a wire end, junction, wire body and
grid (it fails if Shift continues from a non-pin target), and hover across both pins with no
edit. Space before the first leg is locked now flips the doc-aware choice, including the
terminal preference; `for_preview` documents that it uses the document-free rule. Checks
(macOS arm64, certifies nothing): `cargo fmt --all --check`, both standard Clippy commands and
`cargo test -p omnia-canvas` pass. Workspace tests and `cargo deny` left to CI.

2026-12-14 W5.3 done — Re-review fixes after the Claude Sonnet 5.5 re-review (WD6, §8,
TC-corner-06, TC-chain-03). The §8 introduction now says that the W5.3 rows TC-corner-05/06 and
TC-chain-01..03 are covered by the named `omnia-canvas` tests, not by `tests/wiring/` fixtures.
Fixtures for them, and the "all 52 TC scenarios" count in `tests/wiring/src/lib.rs` and
`docs/measurements/W4.2.md`, are left to the owner of `tests/wiring/`. WD6 and TC-corner-06
now define the M10 fallback as equal nearest-face distance on both axes or a pin centred on both,
and `w53_tc_corner_06_equal_face_distance_falls_back_to_m10` adds the centred-on-both case in
all 8 orientations. The refused Shift-click in `w53_shift_click_chains_only_accepted_pins` now
names its blockers. Checks (macOS arm64, certifies nothing): `cargo fmt --all --check`, both
standard Clippy commands and `cargo test -p omnia-canvas` pass; Windows CI on this head pending.
