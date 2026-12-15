# XMM1 field meter implementation brief

This proposal accompanies the floating and schematic Multimeter masters on the Components
page of [omnia.figcraft](../design/omnia.figcraft). It describes follow-up work after the
[UQ17 visual freeze](plans/ui-plan.md). It leaves the shipped UI, document format and solver
unchanged. [SD4 and SD10](plans/sim-plan.md) govern measurement behavior.

## What works today

[MultimeterView](../crates/omnia-app/src/instruments/multimeter.rs) already selects five
modes, formats SI values and accepts a MultimeterReading. The S3.6
[workspace](../crates/omnia-app/src/workspace.rs) supplies completed voltage results, passing
no branch-current trace. The first implementation can replace the buttons and LCD while
retaining that path. Selecting a mode must never display a design sample as a measurement.

## 1. Floating instrument and dial

Keep the UK10 frame at 320 × 220 logical pixels. Reuse its header, drag handling, close
button and key routing. Coordinates below include the header. Convert to the content
element's local coordinates once, accounting for the frame border and header.

- Draw the 160 × 148 LCD at (15, 54) inside a recessed bezel. Keep the olive glass and
  charcoal housing in both themes. Define colors in omnia-theme (UINV1). Right-align the
  signed number and unit on separate lines. Fit the widest signed value by measuring the
  formatted glyphs and reducing type size before clipping a sign or decimal point.
- Center the selector at (250, 128), radius 38. Put labels 56 px from the center.
  The orange index and highlighted label always represent the same selected mode.
  Expose the full mode name and selected state to accessibility clients. Preserve existing
  mode selector IDs for input tests.

| Clockwise from top | Label | Existing mode | LCD |
| ---: | --- | --- | --- |
| −114° | V⎓ | DcV | DC · V |
| −57° | V∿ | AcV | AC RMS · V |
| 0° | A⎓ | DcI | DC · A |
| 57° | A∿ | AcI | AC RMS · A |
| 114° | Ω | Resistance | RESISTANCE · Ω |

A new meter starts at DC volts. Keep the selected mode per sheet and placed part while
its frame is closed. Clear it when the part is removed. Keep transient gesture state on
the view. Do not add undo entries for display changes.

1. A primary press on a label arms it. Release over the same label selects it. A press on
   the knob begins a captured drag. Ignore the inner 10 px where direction is unstable.
2. Compute the clockwise angle with `atan2(x − cx, cy − y)`. During drag, unwrap successive
   angles across ±180° and clamp to the end stops. Ignore a new press in the lower dead
   sector outside ±142.5°. Never jump from Ω to DC volts across the bottom.
3. Preview the nearest detent, keeping the previous one at an exact midpoint. Require
   3° past a midpoint to reverse during drag. Preview the matching cached reading or a
   dash. Release commits once, even outside the knob. Escape, capture loss, tab change
   or close cancels the preview. No solver work runs on pointer motion.
4. With the instrument as key target, arrows step one detent and stop at the ends.
   Escape outside a gesture returns to the sheet. Follow UQ14 and UG16 for pointer
   activation. Keep sheet focus stable and consume handled events before canvas tools.
   Notify only when visible state changes. Schedule no idle animation.

## 2. Reading and scale

Use the existing extraction and formatting helpers. For voltage use V(+) − V(−) before
computing statistics. Preserve S3.6 grounded-terminal handling, including a grounded
positive lead reversing DC polarity, and the existing positive-only ground reference.
Reject mismatched transient time grids. A missing signal is distinct from measured zero.

| Result | DC | AC RMS |
| --- | --- | --- |
| Operating point or DC sweep | Final finite bias sample if the last sample is valid | Unavailable |
| Transient | Time-weighted mean | Time-weighted RMS after subtracting the mean |
| Complex frequency sweep | Unavailable | Unavailable |

Use four significant digits and the existing SI prefix rules. For the proposed AUTO
scale choose the smallest full scale in the 1, 2, 5 × 10ⁿ series covering the absolute
reading. Use the same prefix for the range and reading. At zero use one base unit.
Fill `round(40 × abs(value) / full_scale)` segments, clamped to 0…40. Keep the sign on
the number. For 12.48 V this gives 20 V and 25 segments. For −316 mV it gives 500 mV
and 25 segments. Never infer a range from formatted text.

Show a dash and clear the bar for absent, invalid or incompatible results. Give a short
reason in the LCD status area, such as “Run transient” or “No current trace”. Reserve
OL for a confirmed open or overload. Keep stale results visibly marked under SQ7/XD7.
Clear when the controller drops the result. Reject late results from a different sheet,
part, run generation or measurement configuration.

## 3. Measurement work beyond the view

**Current (SD10).** Carry the committed measurement family through the
[controller](../crates/omnia-app/src/sim/controller.rs) into
[IR lowering](../crates/omnia-sim/src/ir.rs). Voltage retains the SQ5 input model.
Current replaces that load with a zero-volt sense source between + and −. Bind its
branch trace by part ID, positive from + to −, consistently on both engines. Diagnose
unconnected or identical terminals and conflicting ideal sources before solving.
Explain that the ammeter goes in series before switching to this configuration.

Changing electrical family invalidates incompatible results and requires a new explicit
Run. During a run defer the family change until stopped. Switching DC/AC within a family
only reselects a statistic. Closing the panel must not change circuit loading. Until
branch binding ships, current modes show “No current trace” with an empty bar.

**Resistance requires a measurement decision.** The existing helper can compute |V/I|
for a supplied pair of traces. The ammeter's own zero-volt drop cannot measure the
resistance across its terminals. Keep Ω unavailable in the workspace until the simulation
plan defines excitation and source handling. A proposed first scope is an isolated,
unpowered linear resistor network in a separate solve with known test current and
R = |ΔV/Itest|. Reject powered or unsupported networks. Distinguish a confirmed open
from solver failure. Never inject a test source into the user's document or normal run.

**Sheet symbol.** Keep the existing + and − wiring anchors and hit targets. Use the
compact LCD for the same signed value, prefix, range and status. A live sheet readout
needs a separate overlay and paint-isolation review under UB3. Keep the symbol static
until that path is available. Never bake 12.48 V into an unmeasured schematic.

## Verification before shipping

- Extend S3.4 unit tests for every detent, wraparound, dead zone, range boundaries,
  negative values, zero, unavailable data and OL. A 3 V offset plus a 2 V peak sine
  over complete periods should give 3 V DC and approximately 1.414 V AC RMS.
- Extend the GPUI mode test for label clicks, drag outside, cancellation, keyboard
  routing and repeated selection. Assert zero SheetView and OverlayView paints for
  dial interaction (UB3), no focus transfer and no extra simulation starts.
- Extend S3.6 integration coverage for reversed leads, edits, tab switches and late
  results. Once SD10 is wired, test 5 V through 1 kΩ in series with XMM1 on both
  RIS-C and ngspice. Expect +5 mA and −5 mA after reversing the meter.
- Review Graphite and Gray at 100%, 125% and 150% on Windows, including negative
  readings and unavailable states. Run the repository checks for each implementation
  PR. Only Orion can certify performance budgets.
