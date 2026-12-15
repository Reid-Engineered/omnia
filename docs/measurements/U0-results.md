# U0.6 — UI spike results (`US1`–`US5`)

Date: 2026-11-30.

Summary of all five milestone `U0` spikes ([ui-plan.md](../plans/ui-plan.md) §9) from
[U0.3.md](U0.3.md), [U0.4.md](U0.4.md) and [U0.5.md](U0.5.md), and the resulting plan decisions.

Reference-machine rule (canvas plan §2.1): only the Orion laptop (Linux, Wayland) certifies a
budget. Windows development machine numbers are recorded and labelled non-reference and certify no
budget.

## Summary table

| Spike | Task | Machine / status | Decides | Key evidence | Outcome |
| --- | --- | --- | --- | --- | --- |
| `US1` | `U0.3` (`UH1` signed 2026-11-29) | Orion reference (`i5-7300U`, `HD Graphics 620`, KDE Plasma Wayland, `1920x1080@60.01Hz`, `1.0`) and Windows dev (non-reference, `i7-14650HX`, `UHD Graphics`, `1920x1200@165Hz`, `1.25`) | `UD1` Linux half (client-drawn 36 px bar vs OS title-bar fallback) | Orion granted `Client` decorations with live `Tiling` flags; 6 px resize border (`1440x900` → `1440x856` → `1440x871`), title-bar move/unmaximize/snaps (`966x1036`, `966x524`), minimize, maximize (`1920x1036`), deferred File menu, and close all passed. Windows granted `Server` with native title-bar drag (`337` move events), double-click, edge/corner resize, min/max, and snap layouts. | **Pass — `UD1` Linux half set to `DECIDED`.** Keep the client-drawn 36 px bar with a 6 px resize inset and unshadowed frame on Linux; keep the `Decorations::Server` fallback only as a runtime guard for compositors that refuse `Client`. |
| `US2` | `U0.4` (2026-11-17) | Windows dev (non-reference, `1440x900` logical / `1800x1125` device at `1.25`, `165 Hz`, pinned GPUI `15d136bf8e72`) | Where popovers live (`UD2`: inside `.cached()` `MenuBar` vs `ModalLayer`) | 300-frame hover across 9 menu labels produced `sheet_paints = 0` and `0` `ours` allocs/frame. `deferred(anchored()...occlude())` popover replayed on root-only notify without re-rendering or re-prepainting (`replay_menu_renders = 0`, `replay_popover_prepaints = 0`, `replay_popover_paints = 1`) and occluded mouse move, middle-drag, and wheel zoom in fresh and replayed frames. | **Confirmed — popovers stay inside `.cached()` `MenuBar` (`UD2`).** No move to `ModalLayer` is needed. Orion `UB2`/`UB3` budgets remain to be certified in `U1.10`. |
| `US3` | `U0.4` (2026-11-17) | Windows dev (non-reference, same setup as `US2`) | `UD18` readout design and `UB5` feasibility | 600-frame `pan` with `FixedText<128>` + cached Source Code Pro `ShapedLine` `Readout`: `0` `ours` allocs / `0` bytes per frame across `subscribe`, `render`, `layout`, `prepaint`, and `paint` (`0` p99 `total` in `paint`). Nesting `Readouts` inside `.cached()` `StatusBar` triggered GPUI's `mark_view_dirty` ancestor walk (`status_bar_renders = 600`); placing them as sibling `.cached()` views gave `status_bar_renders = 0` and saved ~8 GPUI allocs (~6.1 KB)/frame. | **Confirmed with sibling layout (`UD18`).** Keep the `Readout` glyph cache (no shared-cell paint fallback needed), and place static `StatusBar` slots and `Readouts` as **sibling** `.cached()` views in the bottom row (`U1.7`/`U1.8`). Orion `UB5` remains to be certified in `U1.10`. |
| `US4` | `U0.5` (2026-11-23 Orion campaign; 2026-11-17 Windows diagnostic) | Orion reference (`i5-7300U`, Linux `7.2.7-arch1-1`, AC, `performance` governor, 10 rotating passes × 4 cases under §2.1, `main` `0507b1c`) | Whether UI-thread `Doc::save` meets `UB10` (`< 33.3 ms` p99 at `10k`) or needs `DocSnapshot` (`D8`) | Orion `save_10k` (`4,934,135 B`, 10k parts / 20k wires): median p99 `27.314 ms` (range `22.617–54.223 ms`, median p50 `23.999 ms`) < `33.3 ms`. Orion `load_10k`: median p99 `111.379 ms` (range `106.019–116.651 ms`). Windows diagnostic: `save_10k` median p99 `15.082 ms`, `load_10k` `52.954 ms` (`5,079,273 B` with CRLF). | **Pass — `UB10` met on Orion (`UD7`).** UI-thread `Doc::save` stays; `Doc::load` runs on the background executor (`D8`/`UD7`). **No `DocSnapshot` request is logged in the `doc` lane.** |
| `US5` | `U0.3` (2026-11-17) | Windows dev (non-reference, `1920x1200@165Hz`, `1.25` scale, AC, Silent plan) | Whether `render_to_image` covers chrome and deferred popovers (`UD21`) | `1800x1125` PNG ([chrome-menu.png](U0.3/chrome-menu.png)) rendered the 36 px bar, Omnia title, File menu label, three window controls, and open deferred File menu popover with both entries over the content area. Capturing via the window handle without leasing the root entity avoided a GPUI nested entity update. | **Pass — Windows shell goldens cover chrome and deferred popovers (`UD21`).** `U1.9` captures through the window handle without leasing the root entity. |

## Plan updates applied by `U0.6`

1. **`UD1` ([ui-plan.md](../plans/ui-plan.md) §6):** status changed from `DECIDED (Linux part HYPOTHESIS until US1)` to `DECIDED`, recording `US1`/`UH1` (2026-11-29) confirmation of `Client` decorations with a 6 px resize inset and unshadowed frame on KDE Plasma Wayland.
2. **`UD2` ([ui-plan.md](../plans/ui-plan.md) §6):** confirmed that `deferred` popovers with `.occlude()` stay inside `.cached()` `MenuBar` rather than moving to `ModalLayer`.
3. **`UD18` and architecture/ownership notes ([ui-plan.md](../plans/ui-plan.md) §5, `UD4`, `UD18`):** confirmed `Readout` glyph caching meets zero-allocation without the shared-cell paint fallback, and specified that `Readouts` is placed as a **sibling** `.cached()` view next to the static `.cached()` `StatusBar` in the bottom row so GPUI's `mark_view_dirty` ancestor walk keeps `status_bar_renders = 0`.
4. **Spikes table ([ui-plan.md](../plans/ui-plan.md) §9):** added an `Outcome` column recording settled results for `US1`–`US5`.
5. **Doc lane (`DocSnapshot`):** no request logged because `US4` passed `UB10` on Orion (`27.314 ms` < `33.3 ms`).

## Handoffs to downstream tasks

- **`U1.5` (Title bar and menu bar):** build the 36 px client-drawn bar per `UD1` with a 6 px Linux resize inset and no added shadow, keeping the `Decorations::Server` fallback for compositors that refuse `Client`, and keep menu popovers as `deferred(anchored()...occlude())` inside `.cached()` `MenuBar` per `US2`.
- **`U1.7` / `U1.8` (Workspace layout and Status bar):** place the static `.cached()` `StatusBar` slots and the `.cached()` `Readouts` view as **siblings** in the bottom row (not nested) so per-frame `CanvasEvent::Status` updates keep `status_bar_renders = 0`.
- **`U1.9` (Workspace goldens):** invoke Windows `render_to_image` through the window handle without leasing the root entity, matching `U0.3`'s working readback path.
- **`U1.10` (Gate: milestone U1):** certify `UB2`, `UB3`, and `UB5` on Orion (`US2` and `US3` were measured on the non-reference Windows machine).

## Source reports

- [docs/measurements/U0.3.md](U0.3.md) — `US1` (`UH1` Orion + Windows gesture sessions) and `US5` (Windows readback PNG and logs).
- [docs/measurements/U0.4.md](U0.4.md) — `US2` (cached menu bar and deferred popover occlusion/replay) and `US3` (`Readout` allocation scopes and nested vs sibling layout).
- [docs/measurements/U0.5.md](U0.5.md) — `US4` (Orion reference §2.1 campaign and Windows diagnostic benchmark for `Doc::save` / `Doc::load`).
