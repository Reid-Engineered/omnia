# Omnia Wiring: Final Budget, Invariant, and Scenario Report (`W4.5` → `HW4`)

**Status: `done` (all budgets `WB1`–`WB6` certified on Orion; `WB7`/`HW3` resolved; `HW4` approved by owner 2026-12-07).**

- **Budgets (`WB1`–`WB7`):** All 6 speed budgets (`WB1`, `WB2`, `WB3`, `WB4`, `WB5`, `WB6`) **PASS** on the Orion reference machine (`W2.5` at `ff24e25` and `W3.7` at `716e5fb`, both 2026-12-06; `W4.5` `WB5` at `8eb5865`, 2026-12-07), along with `T2.7` regressions (`B2`–`B5`, `B9`, `B10 = 0` warm Omnia allocs/frame, `0` missed refreshes across all 220 motion runs). **`WB5`** (`bench hit --sheet 10k --snap`, `< 0.2 ms`) measured **`0.0008 [0.0008, 0.0009] ms`** on Orion (`8eb5865`, worst `0.0491 ms`; `dense` diagnostic `0.0007 [0.0007, 0.0007] ms`, worst `0.0096 ms`). `WB7` (dense refusal rate) first measured `25.50%` (`255/1,000`) in `W2.4`'s deterministic non-reference diagnostic, opening `HW3` at `W4.3` where the owner resolved on 2026-12-06 to keep `WQ7 = Refuse` and set `W4.4` (maze router) to `blocked (not needed)`; Orion (`W2.5`, `ff24e25`) then confirmed the identical **`25.50%`** rate and blocker breakdown across all 10 reference runs.
- **Invariants (`WINV1`–`WINV11`):** **PASS** (`W2.5` ran 10× `PROPTEST_CASES=2560` `omnia-doc --lib` `256/256` on Orion covering `WINV1`, `WINV2`, `WINV4`, `WINV6`, `WINV8`; `W3.7` ran 10× `PROPTEST_CASES=2560` `omnia-doc --lib` `256/256` covering `WINV1`–`WINV4` and `WINV6`–`WINV10` plus `omnia-canvas --lib wd8_rubber_band` `3/3` for `WD8`; `WINV5` and `WINV11` passed deterministic GPUI simulated-input tests in `omnia-canvas` and Orion `W2.5`/`W3.7` drag telemetry; `W4.5` re-ran `omnia-doc --lib` `256/256` and `omnia-canvas --lib` `237/237` on Orion at `8eb5865`).
- **Scenario fixtures (`TC-*`):** **52/52 PASS** on Orion (`8eb5865`, `cargo test --locked -p omnia-wiring-tests -- --nocapture`, `0.14 s`) and on macOS (`a2c4269`).
- **Manual validation (`HW2` / `W4.2`):** Signed off by owner on 2026-12-06 (`12/13` Batch 1 Move scenarios **Same**, `1/13` **Different** on visual/routing quality in `TC-move-11` with electrical connectivity intact, `28/41` remaining `MT` scenarios waived at sign-off based on automated `W4.1` coverage).
- **Owner checkpoint (`HW4`):** Reviewed and approved by owner on **2026-12-07**.
- **Separate open wiring human check:** `W2.3` remains `needs-human` solely for the interactive KDE Wayland `Alt`-drag compositor check on Orion (`2026-12-05` dated owner waiver allowed `W2.4`, `W2.5`, and `U5.4` to proceed).

Per `AGENTS.md` Hard Rule 3 and `canvas-plan.md` §2.1, only the Orion reference machine (`Q4`, Linux Wayland, wgpu/Vulkan) certifies performance budgets. Windows and macOS figures below are labelled as non-reference diagnostics and certify nothing.

---

## 1. Master Summary Table (`WB1`–`WB7`, `WINV1`–`WINV11`, `TC`, `HW2`)

| ID | Target / Rule (`wiring-plan.md`) | Measured or Verification | Result / Miss |
| --- | --- | --- | :---: |
| **WB1** | One-part follow plan (≤ 9 runs) on `10k`: p99 `< 0.5 ms` | Orion (`W2.5`, `ff24e25`): `0.025 [0.023, 0.026] ms` | **PASS** |
| **WB2** | 100-part follow plan (≤ 256 runs) on `10k`: p99 `< 4 ms` | Orion (`W2.5`, `ff24e25`): `0.735 [0.712, 0.766] ms` | **PASS** |
| **WB3** | `Move` 100 parts with follow on `10k` (`Doc::apply`): p99 `< 2 ms` | Orion (`W2.5`, `ff24e25`): `1.846 [1.825, 1.961] ms` | **PASS** |
| **WB4** | Wired `drag-part` on `1k` and `10k`: `B6` d2p p99 `≤ 16.664 ms`, `B3`/`B4`/`B5`/`B9`/`B10` | Orion (`W2.5`, `ff24e25`): `1k` d2p `1.938` / `1.454 ms` (`100%`/`125%`), frame `1.003` / `0.762 ms`; `10k` d2p `1.942` / `1.444 ms`, frame `1.024` / `0.761 ms`; `B10 = 0`, `0` missed refreshes | **PASS** |
| **WB5** | `snap` on `10k` (`bench hit --sheet 10k --snap`): p99 `< 0.2 ms` | Orion (`W4.5`, `8eb5865`): `10k` `0.0008 [0.0008, 0.0009] ms` (worst `0.0491 ms`); `dense` diagnostic `0.0007 [0.0007, 0.0007] ms` (worst `0.0096 ms`) | **PASS** |
| **WB6** | Segment drag on `dense` (`drag-segment`): `B6` d2p p99 `≤ 16.664 ms`, `B3`/`B5`/`B10` | Orion (`W3.7`, `716e5fb`): d2p `2.145` / `1.564 ms` (`100%`/`125%`), frame `1.131` / `0.826 ms`, worst `1.800` / `1.205 ms`; `B10 = 0`, `0` missed refreshes | **PASS** |
| **WB7** | Random single-part one-grid-step moves on `dense` refused `< 2%` (`HW3` trigger, non-gating) | Orion (`W2.5`, `ff24e25`): `25.50% [25.50%, 25.50%]` (`255/1,000` per run: 194 `wire_end`, 36 `overlap`, 13 `wire_body`, 12 `pin`, 0 `label`, 0 `sheet`) | **TRIGGERED `HW3` → RESOLVED** (`W4.3`: keep `WQ7 = Refuse`; `W4.4` not needed) |
| **WINV1** | Follow keeps connections (direct pin contact excepted, `WQ6`); new connections only at landed pins/ends | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) | **PASS** |
| **WINV2** | Detach changes only what it must (splits at landed pins/ends, merges at vacated points) | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) | **PASS** |
| **WINV3** | Normal form after every wiring command (`INV1`, `INV2`, wire lattice, no redundant collinear points or shared stretches) | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) | **PASS** |
| **WINV4** | Refused command leaves doc equal (ids + revision); `apply` then `undo` restores exact doc (`INV4`) | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) & `omnia-canvas` (`237/237`) | **PASS** |
| **WINV5** | Preview plan drawn for given doc, items, isometry, and policy equals `apply` | `a2c4269` `omnia-canvas` simulated-input suite (`237/237`) + Orion `W2.5`/`W3.7` drag telemetry (`mismatches = 0`) | **PASS** |
| **WINV6** | `plan_follow` is invariant to `items` order and rebuilt doc ids / index iteration order | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) | **PASS** |
| **WINV7** | `snap` highest-class priority, nearest-then-lowest-id tie-break, radius-wins idempotence (`INV9`) | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) | **PASS** |
| **WINV8** | Each affected run appears in a plan exactly once | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) | **PASS** |
| **WINV9** | After follow, every label on an affected run stays on a wire end or pin of the same net with unchanged text | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) | **PASS** |
| **WINV10** | No wire added by planner, segment drag, or router has a foreign end/pin/label in its interior or shares a stretch with a foreign wire | Orion 10× `PROPTEST_CASES=2560` (`W2.5`, `W3.7`) + `a2c4269` `omnia-doc` (`256/256`) | **PASS** |
| **WINV11** | Planning and preview change neither doc revision (`INV5`) nor `SheetView` paint count beyond drag start/end (`INV11`) | Orion `W2.5`/`W3.7` drag telemetry (`revision_changes = 0`, `press = 0`, `lift = 1`, `steady-state = 0`) + `a2c4269` `omnia-canvas` (`237/237`) | **PASS** |
| **TC (W4.1)** | All 52 `TC-*` scenario fixtures (`wiring-plan.md` §8) | Orion (`8eb5865`, `0.14 s`) and macOS (`a2c4269`, `0.08 s`): `52/52` passed | **PASS** |
| **HW2 (W4.2)** | Manual owner validation of `MT` scenarios | Signed off 2026-12-06 (`7d5e434`, macOS): `12/13` Batch 1 **Same**, `1/13` **Different** (`TC-move-11` visual/routing only; connectivity same), `28/41` waived | **SIGNED OFF** (1 visual difference logged) |
| **HW4 (W4.5)** | Final wiring report sign-off | Approved by owner 2026-12-07 after Orion `WB5` certification (`8eb5865`) | **APPROVED** |

---

## 2. Orion Reference Machine Measurements (`WB1`–`WB7` & `T2.7`)

### Reference hardware and protocol

All three certified wiring gate campaigns (`W2.5`, `W3.7`, and `W4.5`) ran on the Orion reference laptop under `canvas-plan.md` §2.1 (10 interleaved, rotating repetitions per case; median and `[min, max]` of run p99s):

- **CPU / Memory:** `Intel(R) Core(TM) i5-7300U CPU @ 2.60GHz` (4 logical CPUs, 8 GB RAM)
- **GPU / Driver:** `Intel(R) HD Graphics 620 (KBL GT2)` hardware Vulkan, Intel open-source Mesa driver (`Mesa 26.2.3-arch1.1`)
- **OS / Session:** `Linux orion-laptop 7.2.7-arch1-1 #1 SMP PREEMPT_DYNAMIC x86_64 GNU/Linux`, KDE Wayland
- **Display:** Native `eDP-1` fullscreen `1920×1080 @ 60 Hz` (`1920×1080` logical at `100%`, `1536×864` logical at `125%`)
- **Power / Governor:** AC mains online and `performance` governor on all four CPUs before and after every invocation; Baloo idle; panel awake (`dpms mode for screen eDP-1: on`) and desktop inhibited; binary SHA-256 matched before and after; pinned `rustc 1.98.1 (48a229cea 2026-09-01)`

### 2.1 Certified Orion budgets (`W2.5` at `ff24e25`, `W3.7` at `716e5fb`, `W4.5` at `8eb5865`)

| Budget | Source campaign | Case / metric | 100% | 125% | Limit | Result |
| --- | --- | --- | --- | --- | --- | :---: |
| **WB1** | [`W2.5.md`](measurements/W2.5.md) | `follow --sheet 10k --parts 1` p99 | `0.025 [0.023, 0.026] ms` | — (CPU-only) | `< 0.5 ms` | **PASS** |
| **WB2** | [`W2.5.md`](measurements/W2.5.md) | `follow --sheet 10k --parts 100` p99 | `0.735 [0.712, 0.766] ms` | — (CPU-only) | `< 4 ms` | **PASS** |
| **WB3** | [`W2.5.md`](measurements/W2.5.md) | `follow_move_100_parts_10k_apply` p99 | `1.846 [1.825, 1.961] ms` | — (CPU-only) | `< 2 ms` | **PASS** |
| **WB4** | [`W2.5.md`](measurements/W2.5.md) | `1k-drag-part --wired` d2p p99 / frame p99 / worst | `1.938 [1.910, 1.987]` / `1.003` / `2.980 ms` | `1.454 [1.407, 1.525]` / `0.762` / `2.019 ms` | `≤ 16.664` / `< 16.7` / `≤ 33.3 ms` | **PASS** |
| **WB4** | [`W2.5.md`](measurements/W2.5.md) | `10k-drag-part --wired` d2p p99 / frame p99 / worst / mem | `1.942 [1.855, 2.066]` / `1.024` / `1.633 ms` / `157.508 MB` | `1.444 [1.418, 1.463]` / `0.761` / `1.073 ms` / `156.152 MB` | `≤ 16.664` / `< 33.3` / `≤ 50 ms` / `< 300 MB` | **PASS** |
| **WB5** | [`W4.5/orion-2026-12-07`](measurements/W4.5/orion-2026-12-07/summary.txt) | `hit --sheet 10k --snap` p99 / worst | `0.0008 [0.0008, 0.0009]` / `0.0491 ms` | — (CPU-only) | `< 0.2 ms` | **PASS** |
| **WB6** | [`W3.7.md`](measurements/W3.7.md) | `dense-drag-segment` d2p p99 / frame p99 / worst | `2.145 [2.080, 2.249]` / `1.131` / `1.800 ms` | `1.564 [1.536, 1.641]` / `0.826` / `1.205 ms` | `≤ 16.664` / `< 16.7` / `≤ 33.3 ms` | **PASS** |
| **WB7** | [`W2.5.md`](measurements/W2.5.md) | `follow --sheet dense --refusals` (1,000 moves, seed 42) | `25.50% [25.50%, 25.50%]` (`255/1,000`) | — (CPU-only) | `2%` `HW3` trigger | **Resolved at `W4.3`** |

Across both motion campaigns (`W2.5`: 120 motion runs; `W3.7`: 100 motion runs):
- **`B10` (warm Omnia heap allocations/frame):** **`0`** across all wired part drags, segment drags, and `T2.7` pan/zoom runs (resolving the `T7.5` `B10` drag-part miss via PR #263).
- **Missed-refresh attribution:** **`0` counted misses** across all 220 motion runs (`1.5R` for `1k`/segment drag, `2.5R` for `10k`).
- **`T2.7` regression summary (`W2.5` / `W3.7`):** `B2` paired startup delta `40.650–53.326 ms` (`< 300 ms`), `B3` `1k-pan`/`1k-zoom` `1.187–2.847 ms` (`< 16.7 ms`), `B4` `10k-pan`/`10k-zoom` `1.680–5.425 ms` (`< 33.3 ms`), `B5` worst frame `≤ 7.963 ms` (`≤ 50 ms`), and `B9` private memory peaked at `180.406 MB` (`< 300 MB`).
- **Evidence archives:** [`docs/measurements/W2.5.md`](measurements/W2.5.md) (`ff24e25`, PR #267), [`docs/measurements/W3.7.md`](measurements/W3.7.md) (`716e5fb`, PR #265 & #268), and [`docs/measurements/W4.5/orion-2026-12-07/`](measurements/W4.5/orion-2026-12-07/summary.txt) (`8eb5865`). No wiring runtime code changed between `ff24e25` and `8eb5865`.

### 2.2 `WB5` (`snap` on `10k`) — Certified Orion Campaign (`8eb5865`) and Diagnostics

Executed on Orion on **2026-12-07** (`8eb586548a8c98639d96a4d529e2352bd9ba57ac`, clean checkout, `owner-run.sh --remote`, `omnia-bench` SHA-256 `8beb884babd8652a1e27077f635926886193fa2672abf0ce15af8f7f7a8d703f` matched before and after, AC mains online, `performance` governor across all 4 CPUs with `powersave` restored on exit, Baloo idle, DPMS on, `busy_processes: []`):

| Case | Sheet | Timed classes (`pin`/`end`/`jct`/`body`/`grid`) | Orion Med `p50` (ms) | Orion Med `p99` (ms) | `p99` Range (10 passes) | Worst `max` (ms) | Limit | Result |
| --- | --- | --- | ---: | ---: | --- | ---: | :---: | :---: |
| `hit-10k-snap` (`WB5`) | `10k` | `9,845 / 7,253 / 0 / 0 / 2,902` | `0.0003` | **`0.0008`** | `[0.0008, 0.0009]` | `0.0491` | `< 0.2 ms` | **PASS** |
| `hit-dense-snap` (diagnostic) | `dense` | `5,721 / 11,130 / 424 / 0 / 2,725` | `0.0003` | **`0.0007`** | `[0.0007, 0.0007]` | `0.0096` | info | **PASS** |

- **Post-timing Orion checks (`8eb5865`):** `omnia-wiring-tests` **52/52 passed** (`0.14 s`), `omnia-doc --lib` **256/256 passed** (`91.87 s`), `omnia-canvas --lib` **237/237 passed** (`27.37 s`).
- **Validator note:** During the live run, `gate.py`'s `verify_journal` raised `ValueError` because it looked for `"run"`/`"returncode"` instead of the `"case"`/`"exit"` keys written by `docs/measurements/W3.7/gate.py::write_record` (imported as `reference`; preserved unmodified in `owner-run.log` and `conditions.txt`). After aligning those two key names and tightening type/timestamp validation in `gate.py` and `test_gate.py`, `python3 -B docs/measurements/W4.5/gate.py summarize docs/measurements/W4.5/orion-2026-12-07/gate` verified all 20 reports, all 40 chronological before/after condition snapshots, binary provenance, and frozen workload counts with **`Verdict: pass`** (archived in [`summary.txt`](measurements/W4.5/orion-2026-12-07/summary.txt)).

Earlier non-reference single-pass diagnostics (certify nothing; kept for cross-platform reference):

| Machine (non-reference) | Commit | Sheet | Timed classes (`pin`/`end`/`jct`/`body`/`grid`) | `p50` (ms) | `p99` (ms) | `max` (ms) | Source |
| --- | --- | --- | --- | ---: | ---: | ---: | --- |
| Windows 11 Home (`10.0.26200`), Intel Core i7-14650HX, 31.6 GB RAM, AC, Silent scheme, `rustc 1.98.1` | `W1.3` (`1f9b6de`+) | `10k` | `9,845 / 7,253 / 0 / 0 / 2,902` | `0.0002` | `0.0003` | `0.0092` | [`W1.3.md`](measurements/W1.3.md) |
| Windows 11 Home (`10.0.26200`), Intel Core i7-14650HX | `W1.3` (`1f9b6de`+) | `dense` | `5,721 / 11,130 / 424 / 0 / 2,725` | `0.0002` | `0.0004` | `0.0312` | [`W1.3.md`](measurements/W1.3.md) |
| macOS `27.2.1` (`26B131`), Apple M1 Max (32 GB RAM), Built-in Retina `3456×2234`, Battery (`39%`, discharging), governor N/A, `rustc 1.98.1` | `a2c4269` (`origin/main`) | `10k` | `9,845 / 7,253 / 0 / 0 / 2,902` | `0.0001` | `0.0003` | `0.0030` | `W4.5` local diagnostic |
| macOS `27.2.1` (`26B131`), Apple M1 Max (32 GB RAM) | `a2c4269` (`origin/main`) | `dense` | `5,721 / 11,130 / 424 / 0 / 2,725` | `0.0002` | `0.0003` | `0.0022` | `W4.5` local diagnostic |

As documented in [`W1.3.md`](measurements/W1.3.md), `junction` and `wire_body` are structurally unreachable on the fixed `10k` stress sheet (`unreachable_classes = ["junction", "wire_body"]`), while `dense` exercises `junction` (`424` timed samples, `1,417` total probes) and unit tests cover both `junction` and `wire_body` directly.

### 2.3 `WB7` and `HW3` router decision (`W4.3` / `W4.4`)

- `W2.4`'s deterministic `bench follow --sheet dense --refusals --seed 42 --moves 1000` non-reference diagnostic first measured `25.50%` (`255/1,000` refusals: `194` `wire_end`, `36` `overlap`, `13` `wire_body`, `12` `pin`, `0` `label`, `0` `sheet`), exceeding the `2%` `HW3` trigger. At `W4.3` (2026-12-06, PR #261), the owner reviewed the blocker breakdown (predominantly `dense`'s packed 12-ray pin stubs where target endpoints collide with existing wire ends rather than routing congestion) and decided to **keep `WQ7 = Refuse`** and mark **`W4.4` (maze router) `blocked (not needed)`**.
- Orion (`W2.5`, `ff24e25`, 10 reference runs) subsequently confirmed the identical **`25.50%`** (`255/1,000`) refusal rate and exact blocker breakdown on every run.

---

## 3. Invariant Verification (`WINV1`–`WINV11`)

Every invariant in `wiring-plan.md` §7 passed: `W2.5` (`ff24e25`) ran 10× `PROPTEST_CASES=2560` `omnia-doc --lib` (`256/256`, explicitly verifying `WINV1`, `WINV2`, `WINV4`, `WINV6`, `WINV8`), `W3.7` (`716e5fb`) ran 10× `PROPTEST_CASES=2560` `omnia-doc --lib` (`256/256`, covering `WINV1`–`WINV4` and `WINV6`–`WINV10`) plus `omnia-canvas --lib wd8_rubber_band` (`3/3`, `WD8`), `WINV5` and `WINV11` passed deterministic GPUI simulated-input tests in `omnia-canvas` and Orion `W2.5`/`W3.7` drag telemetry, and the full `omnia-doc` and `omnia-canvas` suites passed on `origin/main` (`a2c4269`, pinned `rustc 1.98.1`):

- **Orion 10× property runs (`PROPTEST_CASES=2560`):**
  - `W2.5` (`ff24e25`): `cargo test --locked -p omnia-doc --lib` — **256/256 passed** (`0` failed, `0` ignored) in `1338.31 s`.
  - `W3.7` (`716e5fb`): `cargo test --locked -p omnia-doc --lib` — **256/256 passed** (`1214.46 s`); `cargo test --locked -p omnia-canvas --lib wd8_rubber_band` — **3/3 passed** (`0.52 s`).
- **Fresh `origin/main` (`a2c4269`) runs (macOS, Apple M1 Max, pinned `rustc 1.98.1`):**
  - `cargo test --locked -p omnia-doc --lib`: **256/256 passed** (`50.73 s`).
  - `cargo test --locked -p omnia-doc --tests`: **38/38 non-ignored passed** (`follow_alloc` `4/4`, `route_alloc` `1/1`, `index_alloc` `7/7`, `change_contract` `2/2`, `net_delta` `10/10`, `plugin_ext` `14/14`; `add_wires_timing` `1` ignored).
  - `cargo test --locked -p omnia-canvas --lib`: **237/237 passed** (`12.71 s`), covering `WINV5`, `WINV11`, `WD8`, `TC-snap-09`, `TC-corner-01..04`, `TC-del-01..03`, `TC-move-13`, `W3.3`, and `W3.5`.

| Invariant | Primary tests | Result |
| --- | --- | :---: |
| `WINV1` | `omnia-doc`: `w22_winv1_winv2_winv4_inv10_random_sheets_moves_and_reorientations`, `t5_5_transform_geometry_follow_inv4_inv10`, `winv1_follow_avoids_floating_labels_and_never_shorts` | **PASS** |
| `WINV2` | `omnia-doc`: `w22_winv1_winv2_winv4_inv10_random_sheets_moves_and_reorientations`, `w22_detach_merges_collinear_wires_at_vacated_pin_winv3`, `tc_move_14_landed_pin_and_wire_end_split_body_inv4_inv10` | **PASS** |
| `WINV3` | `omnia-doc`: `winv3_inv4_inv10_add_delete_sequences`, `w32_winv3_winv4_segment_drag_properties`, `winv3_delete_merges_only_vacated_points_and_restores_exact_ids` | **PASS** |
| `WINV4` | `omnia-doc`: `w22_winv1_winv2_winv4_inv10_random_sheets_moves_and_reorientations`, `w32_winv3_winv4_segment_drag_properties`, `tc_move_13_follow_refusal_preserves_redo_and_batch_allocations`; `omnia-canvas`: `w2_3_command_refused_scopes_move_reorient_and_non_move_plus_capture_winv4` | **PASS** |
| `WINV5` | `omnia-canvas`: `w2_3_winv5_simulated_drag_preview_wires_equal_commit_tc_move_01_04_05_06_07_11_15`, `w2_3_winv5_tc_move_04_and_06_07_simulated`, `w2_3_winv5_tc_move_17_selected_wire_and_part`; Orion `W2.5`/`W3.7` drag telemetry `mismatches = 0` | **PASS** |
| `WINV6` | `omnia-doc`: `t5_5_winv6_winv8_rigid_transform_and_labels`, `winv6_winv8_rigid_reorientation_and_labels`, `winv6_winv8_different_ids_and_multiple_selected_parts`, `winv6_winv8_selection_and_rebuilt_incidence` | **PASS** |
| `WINV7` | `omnia-doc`: `winv7_matches_brute_force_and_reverse_insertion`, `inv9_dense_off_grid_geometry`, `tc_snap_01`–`08` | **PASS** |
| `WINV8` | `omnia-doc`: `affected_runs_ignore_selection_order`, `runs_partition_wires`, `connected_pins_matches_brute_force`, `reconstruction_keeps_run_order`, `run_between_two_selected_parts_is_found_once` | **PASS** |
| `WINV9` | `omnia-doc`: `w3_6_winv9_winv6_random_labelled_runs_and_pin_labels`, `t7_2_add_label_on_wire_interior_splits_and_undoes_inv4_inv10_wd9` | **PASS** |
| `WINV10` | `omnia-doc`: `w15_winv10_route_properties_and_oracle`, `w15_route_is_deterministic`, `wd4_blockers_rule_priority_direction_and_index_order` | **PASS** |
| `WINV11` | `omnia-canvas`: `w2_3_winv11_wired_drag_paints_sheet_twice_and_wd11_skips_subgrid_replan`, `w3_3_sheet_view_paints_exactly_twice_per_segment_drag`; Orion `W2.5`/`W3.7` drag telemetry (`revision_changes = 0`, `press = 0`, `lift = 1`, `steady-state = 0`) | **PASS** |

---

## 4. Scenario Fixture Suite (`TC-*`, `W4.1`)

Executed on `origin/main` (`a2c4269`) via `cargo test --locked -p omnia-wiring-tests -- --nocapture` (`0.08 s`): **52/52 passed, 0 failed**.

| Group | Scenarios | Count | Result | Notes from `a2c4269` run |
| --- | --- | ---: | :---: | --- |
| Move & follow | `TC-move-01`–`TC-move-17` | 17 | **17/17 PASS** | `TC-move-13` refused (`Pin { part: PartId(3), pin: 0 }`), doc unchanged; `TC-move-04`/`05` `Alt` override, `TC-move-06`–`08` rigid, `TC-move-11` rotate, `TC-move-12` dogleg, `TC-move-14` split, `TC-move-15` junction, `TC-move-16` direct pins, `TC-move-17` wire+part |
| Pin counting | `TC-count-01`, `TC-count-02` | 2 | **2/2 PASS** | `connected_pins = 9` (pins, not nets) and `connected_pins = 1` (3 ends on 1 pin) |
| Snapping | `TC-snap-01`–`TC-snap-09` | 9 | **9/9 PASS** | Class priority, distance/id tie-breaking, exact radius, body grid projection, and `TC-snap-09` `25%`/`800%` zoom invariance (`2 zoom(s) × 8 probe(s)`) |
| Wire corner | `TC-corner-01`–`TC-corner-04` | 4 | **4/4 PASS** | Initial dominant axis (tie horizontal), persistence on axis flip, `Space` corner flip |
| Segment drag | `TC-seg-01`–`TC-seg-04` | 4 | **4/4 PASS** | Middle stretch, pin jog, `TC-seg-03` refused (`Pin { part: PartId(1), pin: 0 }`, doc unchanged), zero-length neighbour collapse |
| Rubber-band | `TC-band-01`–`TC-band-09` | 9 | **9/9 PASS** | 4 drag directions × `Intersecting`/`Enclosed`, plus `Shift` additive selection |
| Wire labels | `TC-label-01`–`TC-label-04` | 4 | **4/4 PASS** | Translate, re-route nearest lattice point, detach unchanged, net split on delete |
| Part delete | `TC-del-01`–`TC-del-03` | 3 | **3/3 PASS** | `delete_wires_with_part` on/off and 3-way junction collinear merge |
| **Total** | All `wiring-plan.md` §8 scenarios | **52** | **52/52 PASS** | Zero failures |

---

## 5. `HW2` Manual Scenario Validation and Differences (`W4.2`)

Full session record: [`docs/measurements/W4.2.md`](measurements/W4.2.md) (signed off by owner 2026-12-06; debug `omnia-app` at `7d5e434` on macOS `27.2.1` / Apple M1 Max, non-reference functional/UX check only).

- **Executed:** All 13 Batch 1 Move scenarios (`TC-move-01`–`08`, `11`, `12`, `14`–`16`), including both `WK3` `Alt` (`Option`) checks (`TC-move-04`, `TC-move-05`).
- **Outcome:** **12/13 Same**, **1/13 Different** (`TC-move-11`, visual/routing quality only — connectivity matched spec), **28/41 Waived** by owner sign-off based on passing automated `W4.1` `TC` fixtures and GPUI simulated-input tests.
- **Recorded differences and UX observations (no code changes under wiring rule 14):**
  1. **`TC-move-11` (`inverting-amp.omnia`, `R1` 90° rotation) — pin-stub approach overlap and symbol collision:** Rotating `R1` 90° preserved electrical connectivity to both `P1` and `P2`, matching the connectivity spec. Visually, pin 1's re-routed wire (`(-22.86, 0) -> (-17.78, 0) -> (-17.78, -1.27)` mm) entered horizontally into the middle of pin 1's vertical stub and doubled back up the stub (leaving a T-like protrusion), and vertical `R1` overlapped `D1` above it. `WD4` avoided the occupied `x = -22.86 mm` column used by `D1`'s wire; pin-stub exit-direction tie-breaking and in-place rotation symbol-overlap avoidance are currently unspecified and recorded as candidates for post-roadmap UX polish.
  2. **Additional UX observation (`inverting-amp.omnia`, `U1` horizontal drag) — half-grid vertical snap jump:** Dragging `U1` straight right produced a `±1.27 mm` vertical jump because OpAmp pins sit on the `HALF_GRID_NM` lattice (`y = ±3.81 mm`) while `K2` snaps anchor pin 0 onto the `2.54 mm` `GRID_NM` lattice in `crates/omnia-canvas/src/tool/move_.rs`. Reviewed by owner at sign-off; no code change made.

---

## 6. Reproducing `WB5` and Remaining Wiring Human Check

### 6.1 Reproducing or replaying the Orion `WB5` campaign (`W4.5`)

To reproduce the certified `WB5` campaign from a clean Orion checkout in the local Wayland session (lid open, panel unlocked, AC connected, coding agents and user apps closed):

```sh
bash docs/measurements/W4.5/owner-run.sh --check
bash docs/measurements/W4.5/owner-run.sh
```

`owner-run.sh` defaults to `OWNER_RUN_REF=origin/main`. It builds `omnia-bench --release`, runs 10 interleaved rotating repetitions of `hit --sheet 10k --snap` (`WB5`) and `hit --sheet dense --snap` via [`docs/measurements/W4.5/gate.py`](measurements/W4.5/gate.py) under canvas plan §2.1 conditions, and runs `omnia-wiring-tests`, `omnia-doc --lib`, and `omnia-canvas --lib` on the measured commit afterwards.

Replay and unit-test verification against the archived `8eb5865` evidence:

```sh
python3 -B docs/measurements/W4.5/test_gate.py -v
python3 -B docs/measurements/W4.5/gate.py summarize docs/measurements/W4.5/orion-2026-12-07/gate
```

### 6.2 `W2.3` Orion `Alt`-drag session check (waived 2026-12-07)

[`docs/measurements/W2.3.md`](measurements/W2.3.md) retains the interactive KDE Wayland `Alt`-drag procedure for Orion (confirming the compositor does not intercept `Alt + left-drag` before `omnia-app` receives `ModifiersChangedEvent` and `MouseUpEvent`). On **2026-12-07**, the owner waived this interactive Orion check to keep development momentum (to be revisited later if needed), closing `W2.3` as `done` alongside the passing automated `WINV5`/`WINV11`/`TC-move-04`/`TC-move-05`/`TC-move-13`/`B10 = 0` suite, `72/72` overlay goldens, and `W4.2` macOS interactive checks.
