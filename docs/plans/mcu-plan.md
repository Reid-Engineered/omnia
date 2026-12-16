# MCU support in Omnia

**First target — ATmega328P (8-bit AVR), selected by the owner on 2026-12-15.**
The proposed first demo uses one 28-pin DIP device. Place it from Microcontrollers,
wire power and ground, connect PB5 to PD2, load a prebuilt Intel HEX file and run
for 100 µs. Select the net in Results to see the output edges. Firmware reads PD2
and echoes it on PB0. Disconnect the wire and the input diagnostic should explain
why the echo stopped. This proves the firmware can observe the schematic.

This is a [Stage 6 proposal](../../ROADMAP.md), outside the analog v1 scope in the
[simulation plan](sim-plan.md) §1. Only the target is settled. The defaults below
guide the [implementation roadmap](mcu-roadmap.md) pending review. No runtime,
device compatibility or performance result is claimed.

## Delivery boundaries

| Deliverable | What a user can do | Limit shown in the UI |
| --- | --- | --- |
| Schematic | Place, inspect, wire, rotate, copy and reopen the device | Schematic only |
| Digital preview | Run an image from reset, inspect pin values over time, stop and reproduce the run | One device, ideal digital nets, fixed power, documented instruction and register coverage |
| Transient replay | Drive a passive load with recorded output edges and compare voltages in both analog engines | One-way drive, no analog feedback |
| Closed-loop experiment | Return a threshold crossing to firmware and observe a new drive edge | Requires a separate solver feasibility decision |

A user can keep the schematic even when no emulator is installed. Defer other
packages, boards, bootloaders, source editing, compilation, hardware programming,
debug probes, multiple CPUs and third-party device extensions. No plugin runtime
is required. The [plugin plan](plugin-plan.md) ED5 does not reserve storage for MCU images.

## MCD1 · Package and pin identity

Use the [device family datasheet, DS40002061B, pinout and I/O ports](https://ww1.microchip.com/downloads/en/DeviceDoc/ATmega48A-PA-88A-PA-168A-PA-328-P-DS-DS40002061B.pdf#page=12)
and [target documentation](https://www.microchip.com/en-us/product/atmega328p?tab=documents).
Record the exact revision used for each conformance fixture. Keep the part number
visible in the description and search terms. Use a generic catalog key such as
`mcu-8-dip28`, designator prefix `U`, and original artwork.

| Physical pin | Label in increasing pin order | Static role |
| --- | --- | --- |
| 1 | PC6 / RESET | Input in the reset-enabled profile |
| 2–6 | PD0 through PD4 | Bidir |
| 7, 20 | VCC, AVCC | Power |
| 8, 22 | GND, GND | Ground |
| 9–10 | PB6 / XTAL1, PB7 / XTAL2 | Bidir, reserved in preview |
| 11–13 | PD5 through PD7 | Bidir |
| 14–19 | PB0 through PB5 | Bidir |
| 21 | AREF | Passive reference, unused in preview |
| 23–28 | PC0 through PC5 | Bidir |

Append a stable `SymbolClass::Component` ID. Test all 28 lead endpoints on K2's
lattice, label readability and hit targets before committing to the symbol size.
Keep the default definition in the shared catalog. Use [parts](parts-plan.md)
PD3, PD5, PK5 and PD11 with `sim.kind = "none"`. Existing files and symbol IDs
must round-trip unchanged. A future board gets its own pin map.

The digital runner accepts only a validated embedded definition matching the
reviewed profile's canonical hash, symbol and complete pin table. Register new
hashes explicitly when definitions change. Resolve stored index → package number
→ port and bit → net through the same snapshot's [circuit bindings](context-plan.md)
(C1.9, CD13, CD18). Never infer a device from a label, designator or source ID.
Keep runtime direction and function selection out of static pin roles.

## MCD2 · Firmware and run lifecycle

In the inspector, show package, clock, supported functions, **Load HEX**,
**Replace**, **Clear** and image digest. Before Run, show the selected instance,
duration and any unsupported connections. Start only on explicit **Run MCU**.
Attach validated bytes in memory to the open document lineage and live instance
identity. Revalidate on revision changes. Clear on removal, replacement of the
part, close or reload. Undo of deletion requires reattachment. Copy never clones
the attachment. Failed replacement preserves the prior valid image.

For the first release, do not persist paths, bytes or executable state. Reopening
prompts for a new selection. No automatic build, network fetch, shell or host
execution. Persisting firmware later needs a separate portability, recovery and
redistribution decision under RQ5 and PD3. Any future document edits use `Doc::apply`.

Proposed **MCK1** limits are 256 KiB of input text and 32 KiB of flash. Accept
Intel HEX data, extended segment/linear addressing and one final EOF. Check
record lengths, checksums, address arithmetic, overlaps, reset-vector presence
and bounds before replacing the attachment. Reject other records with line and
reason. Fill gaps with 0xFF. Hash the normalized flash image with SHA-256.
Distinguish flash byte addresses from AVR program-counter word addresses in errors.

## MCD3 · Execution and evidence

Build a GPUI-free `omnia-mcu` library and a separate bounded worker process.
The app's simulation controller owns cancellation, revision checks and presentation.
The worker receives a versioned, size-checked request containing the immutable
digital topology, profile, image, clock, cycle limit and trace selection. It
receives no project path or document mutation interface. Process separation
contains crashes. Review OS resource limits and file/network restrictions before
shipping. Treat firmware and worker replies as untrusted.

**MCS1** compares reuse of an emulator with a small Rust implementation of
the fixture subset. Evaluate [AVR8js](https://github.com/wokwi/avr8js) as a
candidate, including the cost of its JavaScript runtime. Consider
[simavr](https://github.com/buserror/simavr) as an independent development
reference only. Neither is approved for bundling. Compare the work needed to
reach timers and interrupts as well as the first demo.

Record exact revisions, licences including
transitive code, distribution obligations, platform support, reset state, cycle
counts, interrupt behavior, GPIO hooks, bounded stepping and cancellation.
Require independent expected traces from hand-counted instructions and a second
reference or physical capture. Reject a backend that cannot report unsupported
operations or yield at observable I/O boundaries. Log licences before adding
dependencies and pass `cargo deny`. No backend is preselected.

**MCS1 evidence (MC0.2, 2026-12-15, pending HF1).** [MC0.2](../measurements/MC0.2.md) ran
the same probes on AVR8js, simavr, litz-avr, avr8rs and avr-emulator. MCTC3 matched on simavr,
litz-avr and avr-emulator. AVR8js and its port avr8rs charge CBI one cycle. No core models
input synchronization, and none traps every unsupported instruction or a clock change. The
adapter therefore owns the MCINV2 phase and the MCD3 traps for any core. The proposed phase,
pending MC1.3 capture: a pad change at cycle boundary *c* is visible to reads in cycle *c + 1*
or later (DS40002061B §14.2.4). The recommendation is avr-emulator (BSD-3-Clause, no
dependencies) as the CPU, with an Omnia ATmega328P device layer. The owner decides at HF1.

The adapter resets from flash, advances to the next I/O event or cycle deadline,
accepts sampled inputs and reports changed drives, cycle, PC and faults. Start
with reset, CPU, SRAM, stack and GPIO registers DDRx, PORTx and PINx. Publish
an exact coverage matrix including flag behavior, input synchronization and
write-one-to-toggle. Trap unsupported instructions, register effects, interrupts
and clock changes at first use. A subset must be labelled as such.

**MCK2** proposes an ideal 1 MHz CPU clock, reset at cycle zero, 100 cycles by
default, at most 10 million cycles and 100,000 recorded pin changes per run.
Use integer cycles and convert to seconds only for display or solver input.
Stop visibly at a trace limit, retaining an incomplete result. Check cancellation
at least every 1,024 cycles and on blocked IPC. Bound message sizes and queues,
terminate an unresponsive worker and discard late replies by run ID. Pin down
wall-time and memory limits from MCS1 before distribution.

**MCINV1** requires identical ordered traces across repeated runs, insertion
orders and pause/resume for a fixed profile, core version, initial state, image
and topology. Record those inputs plus lineage, revision, clock, stop reason and
run ID with results. Edits cancel the run and mark prior results stale (SQ7).
Never update a newer run with stale events. Restart always resets volatile state.

## MCD4 · Digital connectivity

Validate power using declared ground evidence (CK4, SK10) on both ground pins
and the same ideal +5 V rail on VCC and AVCC. This is a topology check. There
is no supply-current, brownout or oscillator model. Assume released RESET and
leave AREF and reserved clock pins open. Reject external circuitry on those pins,
additional MCUs, analog loads and unsupported sources in digital preview.
List each blocker with instance, pin, net and remedy. Allow direct wires, probes
and ideal rail ties. Preserve ordinary analog ERC and lowering, including ERC009
for a connected unmodelled component. Use a separate digital preflight so an
unrelated unsupported part can never disappear from a run.

**MCINV2** resolves all changes at one cycle as a batch. Apply drive changes,
resolve each net once, then feed pad values through the target's input sampling
delay before the next eligible read. Order trace rows by cycle, stable net key,
instance and physical pin. Never feed a late change back into an earlier read.
Test AVR input latency against the datasheet and record the chosen phase in MCS1.

| Active drives | Digital result |
| --- | --- |
| Only high impedance | Z, diagnose an attempted sample of an unresolved input |
| Internal pull-up only | 1, weak |
| Matching strong drives, with or without pull-ups | Strong level wins |
| Strong 0 and strong 1 | X, stop with both drivers and cycle |

A port read samples a byte. Define the fixture so every input bit read has a
driver or pull-up, including unused bits. Report unresolved bits as a mask.
Results show cycle, time, pin, net, drive and sampled value. Export the same
ordered transitions to CSV. Keep digital states distinct from volts.

## MCD5 · Analog path and later peripherals

The current [SimEngine API](../../crates/omnia-sim/src/engine.rs) starts a complete
analysis. It offers no shared solver stepping contract. Use a separate transient
replay request after digital preview. Classify a supported load explicitly,
record unloaded output events, then lower the load and a finite-impedance
piecewise-linear source into both engines. Carry the pin-to-source map into errors.
Start replay at the first driven level and expose the original cycle offset.
Require a known initial level, positive rise/fall times shorter than the closest
edge separation and a declared source resistance. Reject Z, contention, feedback,
unsupported loads and oversized waveforms. Label the idealized assumptions.
Leave ordinary OP, DC, AC and TRAN behavior unchanged.

**MCS2** must demonstrate public APIs for advancing to an event, locating a crossing,
retaining capacitor state, changing drive and resuming on both engines. Specify
thresholds, hysteresis, simultaneous-event order, error bounds and a limit on
zero-time iterations before testing. Compare against an analytic RC crossing.
If either engine cannot meet the contract, keep one-way replay and record the
missing API. Do not restart a transient from zero at every edge.

After GPIO, prioritize timer compare and interrupts, then PWM and UART transmit.
Require a cycle-counted interrupt fixture, duty-cycle trace and decoded byte
respectively. Schedule UART receive, SPI, TWI, ADC, EEPROM, watchdog, sleep,
fuses and additional targets separately. ADC needs a defined reference and
sampling model. No general board or framework compatibility claim follows from blink.

## Acceptance fixtures

| ID | Setup and required result |
| --- | --- |
| MCTC1 | Place two instances, rotate, wire pin 19, copy, undo and reopen. PB5 stays on the intended net. One embedded definition is shared. Old sheet fingerprints stay fixed. |
| MCTC2 | Missing EOF, checksum error, overlap, out-of-range write and oversized input each fail atomically. Equivalent record order yields the same digest. |
| MCTC3 | Set DDRB5, then loop over SBI PORTB,5 / CBI PORTB,5 / RJMP to SBI. At 1 MHz, successive rising edges are six cycles apart with two cycles high and four low. Compare exact cycles after initialization. |
| MCTC4 | Wire pin 19 to pin 4, echo PD2 on pin 14 after the documented sampling delay. Open the wire with PD2 pull-up off and expect Z on PD2 at read. Force opposite strong drives and expect X at the conflict cycle. |
| MCTC5 | Remove AVCC, replace ground by a GND label alone, or request a second MCU. Each blocks digital Run. Analog ERC009 still blocks an ordinary connected MCU. |
| MCTC6 | Cancel a tight loop, edit during execution, crash the worker, exceed the trace cap and inject an old reply. No hang, file mutation or stale publication. A fresh run reproduces MCTC3. |
| MCTC7 | For a 0–5 V step through 1 kΩ total into 1 µF initially at 0 V, the ideal step reaches about 3.161 V after 1 ms. Use the exact finite-ramp solution for the replay fixture and freeze sample times and tolerances before comparing engines. |

## Open defaults

- **MCQ1** proposes the 28-pin DIP and one fixed-clock device for the first release.
- **MCQ2** proposes explicit session-only HEX loading. ELF and saved bindings follow a separate format review.
- **MCQ3** proposes a digital preview first. Replay and closed-loop simulation have independent acceptance gates.
