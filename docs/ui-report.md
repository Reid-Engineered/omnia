# Omnia Application UI: Final Budget and Invariant Report (U5.6 → UH4)

**Status: `needs-human` (awaiting owner sign-off at `UH4` and Windows golden capture under `RC3`).**
All **460/460 timed Orion reference invocations** across all 23 cases (`UB1`–`UB7`, `UB9`, `UB10`,
plus shell-hosted `B1`, `B3`, `B4`, `B5`, `B9`, `B10`) **PASS** at both `100%` and `125%` scaling
with zero warnings, zero unmeasured frames, zero missed refreshes across all 100 traced motion
runs, and zero warm Omnia allocations per frame. **`UB8`** is **PENDING (`Windows RC3`)** because
Linux GPUI has no `render_to_image` and Windows golden baselines await desktop capture via
[`windows-goldens.ps1`](measurements/U5.6/windows-goldens.ps1).

**Honest disclosure of frozen attempt `status.txt: FAIL`:** The automated pre-campaign Linux
`omnia-app --lib` test logs inside [`orion-2026-12-14/`](measurements/U5.6/orion-2026-12-14/)
recorded `395/405` (`10` failures) in `app-lib-tests.txt` and `41/42` (`1` failure) in
`uinv-app-tests.txt`, causing the frozen script's [`status.txt`](measurements/U5.6/orion-2026-12-14/status.txt)
to exit `1` (`FAIL`) and flagging `UB7` in raw [`report-table.md`](measurements/U5.6/orion-2026-12-14/report-table.md)
(where `summarize.py` gated `UB7` on the whole `uinv-app-tests.txt` suite rather than `uinv1_*`,
which passed `3/3`). All `10` Linux lib failures are diagnosed in Section 3 below (`8` from
relative `TMPDIR` in `run.sh` and `2` from pre-existing Linux headless `TestPlatform`
`Decorations::Server` `window-minimize` bounds checks previously documented in
[`U2.8.md`](measurements/U2.8.md)); on the exact same commit `bf22bbb4`, `CI/Standard checks
(windows-latest)` passed `cargo test --workspace` (`405/405` `omnia-app --lib`). The raw Orion
archive is preserved unmodified without retroactively altering `summarize.py` (`AGENTS.md` Hard
Rule 2).

Per `AGENTS.md` Hard Rule 3 and `canvas-plan.md` §2.1, only the Orion reference machine (`Q4`)
certifies performance budgets. Windows CI and golden verification runs are labelled as
non-reference.

## 1. Budget Summary (`UB1`–`UB10`, Orion Reference Machine)

All timed values below come from one frozen 460-invocation Orion campaign at commit
`bf22bbb48d8c56df78d3418eea5554a6baafbf92` (`attempt-429TUO7q`, archived verbatim in
[`docs/measurements/U5.6/orion-2026-12-14/`](measurements/U5.6/orion-2026-12-14/)), ten interleaved
rotating repetitions per case at `100%` (`1920×1080` logical) and `125%` (`1536×864` logical) on
native `eDP-1` `1920×1080 @ 60.008 Hz` with `OMNIA_BENCH_TRACE=1` on all five `run --shell` motion
cases. Values are `100%` / `125%`; brackets in Section 2 give `[min, max]` across the ten
repetitions.

| Budget | Target (`ui-plan.md` §2) | Measured on Orion (`100%` / `125%`) | Result |
| --- | --- | --- | :---: |
| **UB1** | Cold start `< 400 ms`; shell share `<= 80 ms`; Home (`20` recent + previews) `< 400 ms` | `start`: `195.4` / `195.3 ms`; `start --shell`: `239.0` / `253.2 ms` (share **`43.6` / `57.9 ms`**); `start --home --recent 20`: **`231.1` / `249.3 ms`** | **PASS** |
| **UB2** | Menus, panels, popovers, dialogs, tabs (`1k`): `d2p` p99 `<= 1R` (`16.664 ms`), frame p99 `< 16.7 ms` (`B3`) | `d2p` p99: menus `3.06` / `2.79`, panels `3.42` / `2.90`, popovers `3.39` / `2.99`, dialogs `6.54` / `6.03`, tabs `4.48` / `3.98 ms`; worst frame p99 `5.85` / `5.41 ms` (`dialogs-1k`); `tabs-1k` `UINV8` `10/10` | **PASS** |
| **UB3** | Isolation: `0` shell/hover sheet paints (`UQ15` bounded), resize `<= 1`/frame, `200 px` drag | `menus-1k`, `chrome-hover-1k`, `instrument-drag-1k`, `hover-1k-shell`: **`0`** shell/hover sheet paints across all 80 reps (`UQ15` ok, drag min `200.0 px`); `resize-1k`: max **`1`** paint/frame | **PASS** |
| **UB4** | Idle (`2` docs, `1` modified, `10 s`): `0` frames, `0` renders, autosave armed, no toast | **`0` frames, `0` renders** in `20/20` reps; `modified_docs == 1`, `toasts == 0`, `toast_timer_armed == false`, `autosave_timer_armed == true` | **PASS** |
| **UB5** | Zero warm Omnia allocs (`pan`/`zoom`/`hover` `1k` & `10k`, readouts updating) + shell-hosted `B3`/`B4`/`B5`/`B10` | `allocs_per_frame.ours.max == 0` in `100/100` reps (`600` readout renders/rep); `1k` p99 `2.03`/`1.55` (`pan`), `1.83`/`1.38` (`zoom`), `1.34`/`1.09 ms` (`hover`, `0` mismatches, `200` `NetHighlight` frames); `10k` p99 `2.45`/`1.95` (`pan`), `2.20`/`1.77 ms` (`zoom`); **`0` missed refreshes** (`0` counted, `0` compositor-side, `10/10` usable traces on every case); worst frame `8.18` (`1k`) / `5.00 ms` (`10k`) | **PASS** |
| **UB6** | Tab switch (`2×10k`): `< 50 ms` p99, `UINV8` preserved (frame-boundary dispatch; `UH4` note below) | `dirty_to_present_ms` p99 **`5.40` / `5.00 ms`** (`dispatch_ms` p99 `0.82` / `0.79 ms`); `UINV8` `10/10` at both scales | **PASS** |
| **UB7** | Theme switch: `0` intervals `> 2.0R` (`1k`) / `> 2.5R` (`10k`), exact `1` sheet paint/switch, `UINV1` | `1k`: worst `1.21R` / `1.18R` (`0` over `2.0R`); `10k`: worst `1.23R` / `1.21R` (`0` over `2.5R`); `0` mismatches, exact `1..=1` sheet paints/switch across `40/40` reps; `uinv1_*` `3/3` pass on Orion (see raw `report-table.md` footnote in Section 3) | **PASS**\* |
| **UB8** | Scale factors (`100%`, `125%`, `150%`, live change; Windows goldens in `RC3`) | Orion `100%` & `125%` timed campaigns pass; `tests/scale.rs` headless `3/3` ok (`1` window parity test skipped on Linux); Windows goldens (`1.0`, `1.25`, `1.5`) & live DirectX/DirectWrite window parity pending `RC3` | **PENDING (Windows RC3)** |
| **UB9** | Memory: `< 300 MB` (shell + `1×10k`), `< 450 MB` (shell + `2×10k`) | Shell + `1×10k` peak **`260.4` / `258.3 MB`** (median `202.6` / `200.9 MB`); shell + `2×10k` (`tabs-10k`) peak **`262.0` / `260.4 MB`** | **PASS** |
| **UB10** | File I/O (`10k`): open worst `<= 50 ms` (`B5`); save & autosave `ui_stall_ms` p99 `< 33.3 ms` + `UINV9` | `open-10k` worst UI frame/gap **`31.4` / `34.1 ms`**; `save-10k` p99 **`18.6` / `19.1 ms`**; `autosave-10k` p99 **`14.0` / `14.0 ms`** + gesture/timer guards ok | **PASS** |

\* *In the unmodified [`orion-2026-12-14/report-table.md`](measurements/U5.6/orion-2026-12-14/report-table.md), `UB7` printed `MISS` solely because `summarize.py` tied `UB7`'s `UINV1` check to the aggregate pass status of `uinv-app-tests.txt` (`41/42`), where all three `uinv1_*` tests passed and the lone failure was `uinv2`'s Linux `window-minimize` lookup (Section 3).*

## 2. Detailed Orion Per-Case Results (`bf22bbb4`)

All numbers below are from [`orion-2026-12-14/summary.txt`](measurements/U5.6/orion-2026-12-14/summary.txt)
(`10` rotating reps per scale, median and `[min, max]` range).

### `100%` scaling (`s100`, `1920×1080` logical)

| Case | Primary metric (median `[min, max]`) | Frame p99 / worst | Isolation / attribution / checks |
| --- | --- | --- | --- |
| `start` | `195.394 [187.533, 201.006] ms` | — | `UB1` `< 400 ms` |
| `start-shell` | `239.001 [234.486, 258.921] ms` | — | share `43.607 ms` (`<= 80 ms`) |
| `start-home` (`20` recent) | `231.135 [222.303, 235.567] ms` | — | `2,000`-primitive previews |
| `menus-1k` (`240/20`) | `d2p` `3.063 [2.978, 3.238] ms` | `2.397 [2.310, 2.552] ms` | `shell_sheet_paints=0`, `UQ15` ok |
| `panels-1k` (`180/20`) | `d2p` `3.424 [3.168, 3.951] ms` | `2.775 [2.509, 3.183] ms` | `UB2`/`B3` pass |
| `popovers-1k` (`240/20`) | `d2p` `3.385 [3.201, 3.500] ms` | `2.651 [2.515, 2.816] ms` | `UB2`/`B3` pass |
| `dialogs-1k` (`120/20`) | `d2p` `6.537 [6.418, 6.574] ms` | `5.847 [5.726, 5.894] ms` | `UB2`/`B3` pass |
| `chrome-hover-1k` (`600/60`) | `shell_sheet_paints=0` | — | `UQ15` ok |
| `instrument-drag-1k` (`600/60`) | `shell_sheet_paints=0`, travel `>= 200.0 px` | — | `UQ15` ok |
| `resize-1k` (`600/60`) | `max_sheet_paints_per_frame=1` | — | `UB3` `<= 1`/frame |
| `tabs-1k` (`60/10`) | `d2p` `4.477 [4.129, 5.374] ms` | `3.875 [3.529, 4.657] ms` | `UINV8` `10/10` |
| `tabs-10k` (`60/10`) | `d2p` `5.403 [5.034, 6.558] ms` | `dispatch` `0.815 [0.721, 0.858] ms` | `UINV8` `10/10`, mem peak `261.984 MB` |
| `idle-shell` (`2` docs, `10 s`) | `0` frames, `0` renders | — | `modified=1`, `toasts=0`, autosave armed |
| `pan-1k-shell` (`600/60`) | `ours=0`, `readouts=600` | `2.033 [1.981, 2.107]` / `8.184 ms` | `10/10` (`1.5R`), `0` counted, `0` comp |
| `zoom-1k-shell` (`600/60`) | `ours=0`, `readouts=600` | `1.834 [1.812, 1.861]` / `2.728 ms` | `10/10` (`1.5R`), `0` counted, `0` comp |
| `hover-1k-shell` (`600/60`) | `ours=0`, `sheet_paints=0`, `readouts=600` | `1.342 [1.300, 1.436]` / `1.697 ms` | `10/10` (`1.5R`), `0` mismatches, `200` nets |
| `pan-10k-shell` (`600/60`) | `ours=0`, `readouts=600` | `2.445 [2.398, 2.826]` / `4.776 ms` | `10/10` (`2.5R`), `0` counted, `0` comp |
| `zoom-10k-shell` (`600/60`) | `ours=0`, `readouts=600` | `2.201 [2.169, 2.253]` / `5.001 ms` | `10/10` (`2.5R`), `0` counted, `0` comp |
| `theme-1k` (`600/60`) | worst `1.206 [1.163, 1.244] R` | `0` over `2.0R` | `0` mismatches, `1..=1` sheet paints |
| `theme-10k` (`600/60`) | worst `1.232 [1.201, 1.268] R` | `0` over `2.5R` | `0` mismatches, `1..=1` sheet paints |
| `open-10k` (`5/1`) | worst UI frame/gap `31.429 ms` | median `24.068 [22.905, 31.429] ms` | `<= 50.0 ms` (`UB10`/`B5`) |
| `save-10k` (`20/2`) | `ui_stall_ms` `18.555 [18.449, 19.515] ms` | — | `< 33.3 ms` (`UB10`) |
| `autosave-10k` (`20/2`) | `ui_stall_ms` `13.979 [13.781, 19.552] ms` | — | `< 33.3 ms`, gesture/timer guards ok |

### `125%` scaling (`s125`, `1536×864` logical)

| Case | Primary metric (median `[min, max]`) | Frame p99 / worst | Isolation / attribution / checks |
| --- | --- | --- | --- |
| `start` | `195.285 [188.039, 199.348] ms` | — | `UB1` `< 400 ms` |
| `start-shell` | `253.152 [248.020, 262.416] ms` | — | share `57.867 ms` (`<= 80 ms`) |
| `start-home` (`20` recent) | `249.299 [246.298, 256.548] ms` | — | `2,000`-primitive previews |
| `menus-1k` (`240/20`) | `d2p` `2.788 [2.660, 2.955] ms` | `2.152 [2.045, 2.243] ms` | `shell_sheet_paints=0`, `UQ15` ok |
| `panels-1k` (`180/20`) | `d2p` `2.899 [2.777, 3.926] ms` | `2.265 [2.220, 3.193] ms` | `UB2`/`B3` pass |
| `popovers-1k` (`240/20`) | `d2p` `2.993 [2.838, 3.176] ms` | `2.297 [2.249, 2.417] ms` | `UB2`/`B3` pass |
| `dialogs-1k` (`120/20`) | `d2p` `6.029 [5.968, 6.140] ms` | `5.409 [5.366, 5.534] ms` | `UB2`/`B3` pass |
| `chrome-hover-1k` (`600/60`) | `shell_sheet_paints=0` | — | `UQ15` ok |
| `instrument-drag-1k` (`600/60`) | `shell_sheet_paints=0`, travel `>= 200.0 px` | — | `UQ15` ok |
| `resize-1k` (`600/60`) | `max_sheet_paints_per_frame=1` | — | `UB3` `<= 1`/frame |
| `tabs-1k` (`60/10`) | `d2p` `3.977 [3.842, 4.989] ms` | `3.409 [3.293, 4.301] ms` | `UINV8` `10/10` |
| `tabs-10k` (`60/10`) | `d2p` `4.997 [4.747, 5.804] ms` | `dispatch` `0.793 [0.735, 0.875] ms` | `UINV8` `10/10`, mem peak `260.387 MB` |
| `idle-shell` (`2` docs, `10 s`) | `0` frames, `0` renders | — | `modified=1`, `toasts=0`, autosave armed |
| `pan-1k-shell` (`600/60`) | `ours=0`, `readouts=600` | `1.546 [1.516, 1.731]` / `2.613 ms` | `10/10` (`1.5R`), `0` counted, `0` comp |
| `zoom-1k-shell` (`600/60`) | `ours=0`, `readouts=600` | `1.378 [1.352, 1.406]` / `4.002 ms` | `10/10` (`1.5R`), `0` counted, `0` comp |
| `hover-1k-shell` (`600/60`) | `ours=0`, `sheet_paints=0`, `readouts=600` | `1.093 [1.074, 1.131]` / `1.531 ms` | `10/10` (`1.5R`), `0` mismatches, `200` nets |
| `pan-10k-shell` (`600/60`) | `ours=0`, `readouts=600` | `1.954 [1.893, 1.978]` / `3.162 ms` | `10/10` (`2.5R`), `0` counted, `0` comp |
| `zoom-10k-shell` (`600/60`) | `ours=0`, `readouts=600` | `1.769 [1.740, 1.790]` / `3.019 ms` | `10/10` (`2.5R`), `0` counted, `0` comp |
| `theme-1k` (`600/60`) | worst `1.179 [1.162, 1.200] R` | `0` over `2.0R` | `0` mismatches, `1..=1` sheet paints |
| `theme-10k` (`600/60`) | worst `1.206 [1.182, 1.243] R` | `0` over `2.5R` | `0` mismatches, `1..=1` sheet paints |
| `open-10k` (`5/1`) | worst UI frame/gap `34.067 ms` | median `28.851 [21.594, 34.067] ms` | `<= 50.0 ms` (`UB10`/`B5`) |
| `save-10k` (`20/2`) | `ui_stall_ms` `19.142 [18.318, 21.138] ms` | — | `< 33.3 ms` (`UB10`) |
| `autosave-10k` (`20/2`) | `ui_stall_ms` `13.957 [13.893, 14.840] ms` | — | `< 33.3 ms`, gesture/timer guards ok |

Cross-reference: `U5.5` animated-instrument hosting (`instrument-anim` and `pan-10k-inst60` at `60 Hz`
inside the full shell) was separately certified **PASS** on Orion on 2026-12-12
([`docs/measurements/U5.5.md`](measurements/U5.5.md)).

## 3. Invariant Verification (`UINV1`–`UINV14`)

Verified on commit `bf22bbb4` across Orion Linux (`orion-2026-12-14/` logs) and `CI/Standard checks
(windows-latest)` (green on PR #336 at `bf22bbb4`, running `cargo test --workspace` including all
`405/405` `omnia-app --lib` tests):

| ID | Rule (`ui-plan.md` §7) | Verified by | Orion (`bf22bbb4`) | Windows CI (`bf22bbb4`) |
| --- | --- | --- | :---: | :---: |
| **UINV1** | No colour literals in `omnia-app/src` | `theme::tests::uinv1_*` (`3/3`) | **PASS** | **PASS** |
| **UINV2** | Shell-only changes never notify `SheetView` (`UQ15`) | `recovery`/`workspace` `uinv2_*` (`2/2`), `shell::tests::uinv2_*`, plus Orion `UB3` (`0` sheet paints across `80/80` runs) | **LIVE PASS** (1 headless Linux fail\*) | **PASS** |
| **UINV3** | Every registry action in a menu; keyboard reachable | `actions::tests::uinv3_*` (`3/3`) + `tests/focus.rs::uinv3_*` | **PASS** | **PASS** |
| **UINV4** | No keymap conflicts; bare keys restricted | `keymap::tests::uinv4_*` (`9/9`) | **PASS** | **PASS** |
| **UINV5** | Disabled actions change nothing | `workspace::tests::uinv5_*`, `first_boot`/`shell` `uinv5` (`3/3`) + `utc_disabled` | **PASS** | **PASS** |
| **UINV6** | Modified state matches history cursor in same frame | `workspace::tests::uinv6_*` + `omnia-doc` `undo::tests` (`5/5`) | **PASS** | **PASS** |
| **UINV7** | No silent work loss on close, quit, or failed save | `utc_close_dirty`, `utc_quit_dirty`, `utc_close_window`, `utc_save_fail` (`4/4`) | **PASS** | **PASS** |
| **UINV8** | Tab switches preserve camera, selection, tool, undo/redo | `workspace::tests::uinv8_*` (`2/2`) + Orion `tabs-1k`/`tabs-10k` (`40/40`) | **PASS** | **PASS** |
| **UINV9** | No repeating timer/frame while idle; autosave/toast bounded | `toast`/`recovery` `uinv9_*` (`2/2`) + Orion `idle-shell` (`20/20`) & `autosave-10k` (`20/20`) | **PASS** | **PASS** |
| **UINV10** | Deterministic `prefs.ron`, `recent.ron`, `window.ron` | `persist`/`recovery` `uinv10_*` (`4/4`) | **PASS** | **PASS** |
| **UINV11** | WCAG contrast `>= 4.5:1` text, `>= 3:1` icons in both themes | `theme::tests::uinv11_*` (`5/5`) | **PASS** | **PASS** |
| **UINV12** | Defined focus order; Esc restores key target & focus | `tests/focus.rs` (`11/11`) + `dialogs/*` `uinv12_*` (`3/3`) | **PASS** | **PASS** |
| **UINV13** | Modal dialogs block outside actions and mouse events | `shell`/`dialogs` `uinv13_*` (`4/4`) | **PASS** | **PASS** |
| **UINV14** | Shell edits documents only via `SheetCanvas` (1 `AppDocHost` exception) | `workspace::tests::uinv14_*` (`2/2`) | **PASS** | **PASS** |

Additional Orion pre-campaign suites:
- `tests/focus.rs`: **11/11 pass**
- `tests/scale.rs` (headless `UB8` / `UTC-scale`): **3/3 ok, 1 skipped** (window half requires `render_to_image`)
- `omnia-doc --lib -- undo::`: **5/5 pass**
- `omnia-bench --features headless --lib -- ui::`: **37/37 pass** (including `headless_run_shell_hover_attributes_zero_allocs_and_zero_sheet_paints`)

### Diagnosis of the 10 pre-campaign Linux `omnia-app --lib` failures in `attempt-429TUO7q`

1. **Relative `TMPDIR` in `run.sh` (`8` failures):** `run.sh` exported
   `TMPDIR="docs/measurements/U5.6/attempt-429TUO7q/tmp"` (a relative path rather than
   `"$PWD/$attempt/tmp"`). On Linux `std::env::temp_dir()` returns `$TMPDIR`, causing four
   `agent_ipc::tests::unix_tests::*` tests (`runtime directory must be absolute`), two
   `approval::tests::*` tests, and two `u4_6_*` recent-path tests (`home::tests`,
   `workspace::tests`) to fail. All 8 pass with an absolute `TMPDIR` and passed in Windows CI on
   `bf22bbb4`.
2. **Pre-existing Linux headless `TestPlatform` `Decorations::Server` check (`2` failures\*):**
   `shell::tests::uinv2_chrome_tab_strip_toggle_and_strip_hover_never_paint_the_sheet`
   (`shell.rs:1715`: `window-minimize is not drawn`) and
   `chrome::menu_bar::tests::uk2_debug_bounds_of_the_title_and_menu_bar` (`menu_bar.rs:1861`)
   expect client-drawn window control bounds, which `TitleBar` hides when Linux GPUI's headless
   `TestPlatform` reports `Decorations::Server` (`UD1`/`US1`). This is the exact pre-existing
   Linux test issue documented in [`docs/measurements/U2.8.md`](measurements/U2.8.md); both tests
   passed on Windows CI at `bf22bbb4`, and live `UINV2`/`UB3` isolation passed on Orion across all
   `80/80` `menus-1k`, `chrome-hover-1k`, `instrument-drag-1k`, and `hover-1k-shell` runs.

## 4. Golden Images (`UB8` / `RC3`, Windows Development Machine, Non-Reference)

Linux GPUI has no `render_to_image` (`AGENTS.md`), and hosted Windows CI runs with
`OMNIA_HEADLESS_CI=1`. On 2026-12-08 the owner waived Windows golden PNG baseline captures for
`U1.9` (`UH2` signed 2026-12-05), `U3.2`, `U3.7` (`UH3` signed 2026-12-08), `U4.3`, `U4.4`, and
`U4.6`, and tracked final Windows baseline recapture under `RC3` in
[`docs/release-plan.md`](release-plan.md).

- Currently `tests/golden/shell/` holds only the 12 `agent-approval-*.png` baselines (from before
  the 2026-12-11 `UK4` 3-instrument strip and `UQ17` Test Run 1 visual updates).
- To complete `UB8` and `RC3` on the Windows development machine, run:
  ```powershell
  powershell -NoProfile -ExecutionPolicy Bypass -File docs/measurements/U5.6/windows-goldens.ps1 -Update
  ```
  This recaptures and verifies all 9 baseline golden suites (`sheet`, `overlay`, `golden_shell`,
  `home_firstboot_golden`, `small_sizes_golden`, `agent_approval_golden`, `sim_workspace_golden`,
  `instruments_golden`, `scope_golden`) and verifies all 5 in-memory DirectX/DirectWrite desktop
  suites (`scale`, `theme_golden`, `home_preview_golden`, `fonts`, `icons`).

## 5. Orion Campaign Provenance, Conditions, and Evidence

- **Provenance:** Clean detached checkout of `origin/task/U5.6-ui-report` at
  `bf22bbb48d8c56df78d3418eea5554a6baafbf92` (`crates/omnia-app`, `crates/omnia-canvas`, and
  `crates/omnia-doc` are byte-for-byte identical to `origin/main` `85b63cf3`; only
  `crates/omnia-bench/src/{ui.rs,main.rs}` adds `bench run --shell --script hover` for `UB5`).
  Release binary `target/release/omnia-bench` SHA-256
  `3955a83504a6c26bcfc93f04f08d4e06f2a0defba0167be132ac2eaf820d3269`, identical before and after.
- **Hardware & OS:** Orion laptop (`Lenovo ThinkPad T470`), Intel Core i5-7300U @ 2.60 GHz (2 cores
  / 4 threads, 7.5 GiB RAM), Intel HD Graphics 620 (KBL GT2) on Mesa `26.2.3-arch1.1` Vulkan
  (`is_software_emulated: false`), Arch Linux `7.2.7-arch1-1` (`x86_64`), KDE Plasma Wayland,
  native `eDP-1` `1920×1080 @ 60.008 Hz`, fullscreen at `100%` (`1920×1080`) and `125%`
  (`1536×864`). `rustc 1.98.1` (`48a229cea`).
- **Timing & execution:** `2026-12-14T21:12:15Z`–`2026-12-14T22:27:54Z` (`1h 15m 39s` total,
  including automated test suites, single release build, and `460` timed invocations). Run remotely
  under `kde-inhibit --power --screenSaver --colorCorrect --notifications` with Baloo suspended
  (`balooctl6 suspend`), display awake (`kscreen-doctor --dpms on`), and no SSH polling during the
  timed window; `powersave` governors and Baloo were restored immediately after completion.
- **Condition snapshots:** All **`920/920`** per-run `.before.txt` / `.after.txt` snapshots inside
  `raw-reports.tar.gz` verified `Mains:1` (AC), `performance` governor on all 4 CPUs, `edp_dpms=On`,
  and Baloo idle/inactive (`bad=0`).
- **Replay:** Extracting `raw-reports.tar.gz` into a copy of `orion-2026-12-14/` named
  `attempt-429TUO7q` and running `python3 -B docs/measurements/U5.6/summarize.py <dir>` exits `1`
  and reproduces [`summary.txt`](measurements/U5.6/orion-2026-12-14/summary.txt) byte-for-byte.

**Evidence archive (`docs/measurements/U5.6/orion-2026-12-14/`):**
[summary](measurements/U5.6/orion-2026-12-14/summary.txt) ·
[report-table](measurements/U5.6/orion-2026-12-14/report-table.md) ·
[status](measurements/U5.6/orion-2026-12-14/status.txt) ·
[machine](measurements/U5.6/orion-2026-12-14/machine.txt) ·
[planned-order](measurements/U5.6/orion-2026-12-14/planned-order.txt) ·
[order](measurements/U5.6/orion-2026-12-14/order.txt) ·
[binary-before](measurements/U5.6/orion-2026-12-14/binary-before.sha256) /
[after](measurements/U5.6/orion-2026-12-14/binary-after.sha256) ·
[conditions-before](measurements/U5.6/orion-2026-12-14/conditions-before.txt) /
[after](measurements/U5.6/orion-2026-12-14/conditions-after.txt) ·
[app-lib-tests](measurements/U5.6/orion-2026-12-14/app-lib-tests.txt) ·
[uinv-app-tests](measurements/U5.6/orion-2026-12-14/uinv-app-tests.txt) ·
[focus-tests](measurements/U5.6/orion-2026-12-14/focus-tests.txt) ·
[scale-tests](measurements/U5.6/orion-2026-12-14/scale-tests.txt) ·
[doc-undo-tests](measurements/U5.6/orion-2026-12-14/doc-undo-tests.txt) ·
[bench-ui-tests](measurements/U5.6/orion-2026-12-14/bench-ui-tests.txt) ·
[raw-reports.tar.gz](measurements/U5.6/orion-2026-12-14/raw-reports.tar.gz)
(SHA-256 `a99dde08ed57ce067218b90799bcd06a0eb1349c8c412b9beaa713f76a578e1b`).

## 6. Owner Review Items for `UH4`

1. **Scope note (`AGENTS.md` step 4):** Accept the `bench run --shell --script hover` addition in
   `crates/omnia-bench/src/{ui.rs,main.rs}` alongside `U5.6`.
2. **`UB6` frame-boundary dispatch note:** `TabsDriver` dispatches `Workspace::next_tab` at frame
   boundaries inside `on_next_frame` and measures `dirty_to_present_ms` (`5.40` / `5.00 ms` p99,
   `dispatch_ms` `0.82` / `0.79 ms` p99 vs `< 50 ms`; ~9× headroom), omitting mid-frame input
   arrival wait (carried from `U2.8.md:48`). Accept as sufficient for `UB6` or request a mid-frame
   injection follow-up.
3. **`UB8` / `RC3` & Linux test log:** Run `windows-goldens.ps1 -Update` on Windows to close
   `UB8`/`RC3`, and confirm whether `U5.6` / `UH4` can close once `UB8` goldens land (with `UINV1`–
   `UINV14` verified by Windows CI `405/405` + Orion live `UB3`/`uinv1_*`/`focus`/`scale`/`undo`,
   leaving the relative-`TMPDIR` fix in `run.sh` and the 2 Linux headless `window-minimize` test
   assumptions as clean follow-ups rather than re-running the 75-minute Orion campaign).
