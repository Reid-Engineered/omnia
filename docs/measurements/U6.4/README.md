# U6.4 component wizard: study comparison

Evidence for the U6.4 done-when check "both themes are checked against the study"
(`design/omnia-component-wizard.figcraft`, UD5). This is a visual diagnostic on a development Mac.
It certifies no budget (AGENTS.md rule 3) and is not a Windows golden.

## What is here

| Path | Contents |
| --- | --- |
| `pairs/<theme>-NN-<screen>.png` | 22 side-by-side sheets: study frame on the left, app render on the right, both at half scale |
| `app-renders/<theme>-NN-<screen>.png` | The 22 app renders at full 1440 × 900 (palette-reduced PNG) |
| `pair.py` | Builds `pairs/` from the study exports and the app renders |

Screens 1–11 are the study frames `1 Details` through `11 Model refused`, in Gray and Graphite.
Frame `0 Workspace` has no wizard and is not compared.

## Provenance

- **App renders:** GPUI `render_to_image` on macOS Metal, 1440 × 900 logical. They were rendered
  on 2026-12-15 at 15:08 from the working tree that became `18066175` ("match component wizard
  visuals to FigCraft study"). The harness that drove them was not committed, so these renders
  cannot be reproduced from the repository.
- **Study frames:** exported from `design/omnia-component-wizard.figcraft` on 2026-12-15 at 1×,
  using the FigCraft CLI (headless). They can be re-exported from the file.
- **Machine:** Apple M1 Max, macOS 27.2.1, built-in Retina display (3456 × 2234), on AC power.
- **Frame 6 (Exported):** the render shows a staged display path. The real native export and
  Finder reveal were checked separately (see "Show in folder" below).
- **Later changes not in the renders:**
  - `69f58d4e` (model browser state and Up/Down navigation). Its only visible change on these
    screens is the incompatible entry's note in frame 9, which now reads "PNP · incompatible
    symbol".
  - The review follow-up PR that adds this folder. Its click-blocking layers are transparent,
    and its truncation applies only to fix-it labels longer than the card.

## Result

Every screen matches the study's structure in both themes, including:
- the card, stepper and footer;
- field layout;
- the anchored pin dropdown (8);
- the nested model card (9);
- the mapping error and fix-it (7, 10);
- the refused-model panel (11);
- the Review table without scrolling (5);
- the Exported screen (6).

The differences that remain are in wording and labels, not layout:

| Screens | Study | App | Status |
| --- | --- | --- | --- |
| 1–5 preview, 2 list | "NPN bipolar transistor" | "BJT (NPN)" | Built-in symbol catalog names; follow-up |
| 1–5 preview | Uncircled NPN artwork | Circled built-in NPN artwork | Accepted: PQ3 requires the built-in artwork |
| 3, 4, 5, 7, 8, 10 | Pin names "Collector / Base / Emitter" | "c / b / e" | Default pin names from the symbol; follow-up |
| 1–5 preview | Pin labels "C / B / E" | "c / b / e" | Same source as the default pin names; follow-up |
| 5 Licence row | "from Omnia basics bjt-gp.lib" | "from bjt-gp.lib" | Follow-up |
| 4, 7, 8, 9, 10, 11 | No mode chips | "No model / Use built-in" chips under the file row | Deliberate (U6.4 log entry) |
| 9 | Breadcrumb "Omnia basics / Transistors / bjt-gp.lib" | File name only | Follow-up |
| 11 | One plain sentence per refused line, for example "Line 2: .control blocks are not allowed." | Rule-coded validator text, for example "PK10: line 2: forbidden SPICE directive `.control`", with `.endc` as its own line | Follow-up. `ui-plan.md` (UD5) specifies "one line per finding (line number and rule)", so a change to the study's sentences must update the plan in the same pull request |

FigCraft reported a missing Chakra Petch font when it exported, so the study's glyph metrics are
approximate. The structural comparison does not depend on them.

## Show in folder

This was checked natively on `e8d0378f` in both themes. Finder opened with the exported `.opart`
selected (see the `2ff1acd1` entry in `ui-roadmap.md`). The later layout change only moved the
button. `u6_4_visual_layout_review_fits_and_mapping_error_stays_inside_card` checks that the
button is drawn, and `u6_4_toolbar_duplicate_pin_recovery_and_export` checks that it exists on the
Exported screen. GPUI's test platform does not implement `reveal_path`.
