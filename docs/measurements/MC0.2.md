# MC0.2 Compare AVR implementations and review the scope

**Status: `done` (HF1 decided by owner on 2026-12-18).** The owner approved `avr-emulator =0.1.2`
(BSD-3-Clause, no dependencies) with an Omnia-owned ATmega328P device layer under the five
conditions below, confirmed `MCQ1`–`MCQ3` defaults, and accepted the `MCK2` IPC caps (64 KiB
request, 2 MiB binary reply). Five AVR cores ran the same hand-assembled probes on a
development Mac. This is **not the reference machine**: every timing below is diagnostic and
certifies nothing (AGENTS.md hard rule 3).

Ids: MCS1, MCD1–MCD4, MCK1, MCK2, MCINV1, MCINV2, MCTC3, MCTC4, HF1. Defaults relied on: MCQ1
(28-pin DIP, one fixed 1 MHz clock), MCQ2 (raw image only; HEX loading is MC2.1), MCQ3 (digital
preview first). Raw data, probe sources and scripts: [`MC0.2/`](MC0.2/README.md).

## Machine

| Item | Value |
| --- | --- |
| Role | Development laptop, **not Orion**, non-certifying |
| CPU | Apple M1 Max, 10 cores, 32 GiB |
| GPU | Apple M1 Max integrated, 32 cores (unused: all runs are headless) |
| OS | macOS 27.2.1 (26B131), arm64 |
| Display | Built-in 3456×2234 Retina, UI 1920×1080 at 120 Hz (unused) |
| Power | Battery, 54 % and discharging; `pmset powermode 1`; macOS has no governor setting |
| Load | Load average 16.8 / 11.1 / 8.3 at the start (other worktrees building) |
| Toolchains | rustc 1.98.1 (pinned), Apple clang 21.0.0, Node.js 26.14.0 |

The load and battery power explain the wide timing ranges. Snapshots:
`MC0.2/conditions-before.txt` and `MC0.2/conditions-after.txt`.

## Candidates

| Candidate | Exact revision | Language | Licence | Device model |
| --- | --- | --- | --- | --- |
| [AVR8js](https://github.com/wokwi/avr8js) | npm `0.21.1` (git `bee6f0a94e0e27786f6bc21aee3c775849fb50fd`, 2026-08-31) | TypeScript | MIT, no runtime npm dependencies | CPU plus ATmega328P peripherals |
| [simavr](https://github.com/buserror/simavr) | git `13d4ed32433ad7a37bb757b7e0f7dbb5373396c0` (2026-11-19) | C | GPL-3.0 | Many AVR parts, including the ATmega328P |
| [litz-avr](https://github.com/Litz-Sim/litz) | crates.io `0.17.0`, sha256 `2f3ef067df0496a6cd821cd370e7c2d624c37349e12453a79d474b917070f041` | Rust | Apache-2.0; 288-package dependency graph | ATmega328P and three other parts |
| [avr8rs](https://github.com/michaelnavazhylau/avr8rs) | crates.io `0.1.1`, sha256 `ce547f620e51e0cc935b07c05e43fa8025ffed9a0951c4e582f8f58271576b4f` | Rust | MIT, port derived from AVR8js; no dependencies | AVR8js peripheral set |
| [avr-emulator](https://github.com/isaiahpettingill/avr-emulator) | crates.io `0.1.2`, sha256 `73f62d78d04996723c44571fa6f2ba32a882631c2aec8e03712bd5bc186110d1` | Rust, `no_std`, no heap | BSD-3-Clause; no dependencies | **CPU only**: the host supplies memory, I/O and pins |

MCS1 names AVR8js as a candidate and simavr as a reference only. The three Rust crates came from
a crates.io search for AVR emulators. Two other crates were noted and not run:
`avr-simulator` (MIT wrapper that links GPL-3.0 simavr) and `avr` 0.0.3 (last release 2021).
QEMU's AVR target was not installed on this machine and was not evaluated.

## Probes

Each probe was hand-assembled from the AVR Instruction Set Manual and written as literal words.
`gen_probes.py` re-derives each word from its operand fields as a cross-check. Cycles are counted
from reset: an instruction that starts at cycle *c* and takes *n* cycles completes at boundary
*c + n*, and I/O writes take effect at that boundary.

| Probe | Program | Hand-counted expectation |
| --- | --- | --- |
| MCTC3 | `sbi DDRB,5` then a loop of `sbi PORTB,5` / `cbi PORTB,5` / `rjmp` | PB5 driven low at 2, rising edges at 4, 10, 16 … 100, falling edges at 6, 12 … 96: period 6, two cycles high, four low |
| Loopback (MCTC4 phase) | PB5 wired to PD2; `sbi DDRB,5`, `sbi PORTB,5`, then `in PIND` at cycles 4, 5, 6 | r16 = 0, r17 = r18 = 0x04 |
| External input | Eight `in PIND` in cycles 0–7; the harness drives PD2 high at boundary 3 | r16–r19 = 0, r20–r23 = 0x04 |
| Reset | `in` SPL, SPH, SREG, DDRB, PORTB | 0xFF, 0x08, 0, 0, 0 (SP = RAMEND 0x08FF) |
| Unsupported operations | Reserved words 0x0001 and 0xFFFF; EIJMP, DES, ELPM and SPM Z+ (not on the ATmega328P); STS to 0x0900 (one past RAMEND); a CLKPR clock change | Report each one. MCD3 requires a trap on first use of an unsupported operation or clock change |

The input-phase expectation is the proposed MCINV2 phase. A change on a pad at boundary *c* is
visible to a read in cycle *c + 1* or later. This follows the datasheet's software-assigned pin
read, which needs one NOP between `out PORTx` and `in PINx` (DS40002061B §14.2.4). No candidate
or physical capture independently confirms it. MC1.3 owns that capture.

## Results

Verdicts from `MC0.2/results.csv`, raw rows in `MC0.2/traces/`:

| Probe | AVR8js | simavr | litz-avr | avr8rs | avr-emulator |
| --- | --- | --- | --- | --- | --- |
| MCTC3 | **differs**: period 5, high 1 | match | match | **differs**: period 5, high 1 | match |
| Loopback | r16 = 0x04 (0-cycle) | r16 = 0x04 (0-cycle) | r16 = 0x04 (0-cycle) | r16 = 0x04 (0-cycle) | host-defined (0-cycle in this harness) |
| External input | r19 = 0x04 (0-cycle) | r19 = 0x04 (0-cycle) | r19 = 0x04 (0-cycle) | r19 = 0x04 (0-cycle) | host-defined |
| Reset SP / SREG / ports | match with `sramBytes = 2048`; the constructor default of 8192 gives SP 0x20FF | match | match | match | **SP = 0**: the host must set SP |
| Reserved 0x0001 | silent, one cycle | trap (`AVR_CORE_BAD_OPCODE`) | trap (`UnknownOpcode`) | silent | trap (`Reserved`) |
| Reserved 0xFFFF | silent | silent (decoded as SBRS) | trap | silent | trap |
| EIJMP | silent jump | trap, PC stays | silent jump | silent jump | silent jump |
| DES | silent | trap | trap | silent | trap (`Unsupported`, profile AVRe+) |
| ELPM | silent | trap | trap | silent | silent (allowed by the AVRe+ profile) |
| SPM Z+ | silent | trap | silent | silent | trap (`Unsupported`) |
| STS 0x0900 | silent | silent | trap (`DataOutOfBounds`) | silent | host-defined (ignored by this harness) |
| CLKPR change | stored, no effect | stored, no effect | modelled: later cycles are charged at the divided clock | stored, no effect | host-defined |

Key findings:

1. **MCTC3 timing.** simavr, litz-avr and avr-emulator reproduce the hand count exactly through
   cycle 100. AVR8js charges CBI one cycle. The instruction set manual gives two cycles on AVRe
   cores such as the ATmega328P, and one cycle on AVRxm, AVRxt and AVRrc. As a result, AVR8js
   produces a 5-cycle period with one cycle high. avr8rs inherits the same timing from its
   AVR8js derivation. simavr is the second reference for MCTC3 and agrees with the hand count.
2. **No candidate models the input synchronizer.** Every core lets a read in the same cycle see
   a new pad level. The MCINV2 sampling delay must therefore live in Omnia's adapter, whichever
   core is chosen. Instruction-granular stepping makes the rule exact for 1-cycle reads (`IN`).
   The read cycle inside multi-cycle instructions that read PINx (`LDS`, `LD`, `SBIC`, `SBIS`)
   is not documented in the datasheet. Keep it open for MC1.3.
3. **Unsupported operations.** No candidate traps all eight cases, and none traps a clock
   change. AVR8js and avr8rs report nothing: unknown words run as one-cycle no-ops. Device
   gating is incomplete in all three that trap. EIJMP runs silently on the ATmega328P in
   litz-avr and avr-emulator. ELPM runs in avr-emulator, whose AVRe+ profile accepts it.
   SPM Z+ runs in litz-avr. MCD3's trap-at-first-use rule therefore needs an Omnia-side opcode
   and register gate for every candidate.
4. **Reset assumptions.** SP must equal RAMEND (0x08FF). AVR8js derives SP from a constructor
   argument whose default (8192 bytes) does not match the ATmega328P. avr-emulator leaves SP at
   0 for the host to set. No candidate defines register-file contents at reset (all zero here).
   The datasheet does not specify them, so MCINV1 must fix them in the profile.

## Licence and maintenance

| Candidate | Distribution obligations if bundled | `deny.toml` | Activity (as of 2026-12-15) |
| --- | --- | --- | --- |
| AVR8js | MIT notice; plus a JavaScript runtime and its notices for all four release targets | n/a (npm) | 77 npm releases; 13 commits from 3 authors in the last 12 months; last release 2026-08-31 |
| simavr | GPL-3.0: corresponding source and GPL terms for the worker binary | not allowed (no GPL in the allow-list) | 81 commits from 12 authors in the last 12 months; last commit 2026-11-19 |
| litz-avr | Apache-2.0 NOTICE, plus 287 transitive packages | **fails**: 31 rejections. 30 are `Apache-2.0 WITH LLVM-exception` (wasmtime and cranelift via `litz-board` → `litz-part-wasm`); one is `BSD-3-Clause AND ECL-2.0` (`dune-core` via `litz-spice`). See `MC0.2/deny-licenses.txt` | First release 2026-11-22; 31 releases in 23 days |
| avr8rs | MIT notice, including the retained AVR8js notice | passes | Two releases, both on 2026-10-09; 212 downloads |
| avr-emulator | BSD-3-Clause notice | passes | Three releases, all on 2026-08-11; 396 downloads |

Only the three Rust crates were checked against `deny.toml`, in the harness crate outside the
workspace. Nothing entered the shipping `Cargo.lock`. `THIRD_PARTY.md` is unchanged because no
dependency is added before HF1. The licence of an accepted core is logged by the task that adds
it (MC1.0).

## Supported operating systems

| Candidate | Built and run here | Windows 10/11 x86_64 | Linux x86_64 | macOS arm64 / x86_64 |
| --- | --- | --- | --- | --- |
| AVR8js | macOS arm64 | Needs a bundled JS runtime | Same | Same |
| simavr | macOS arm64, with the Makefile's Homebrew check bypassed (`HOMEBREW_PREFIX=/nonexistent`) | Makefile has an MSYS2 path only; not run | Primary platform upstream; not run | arm64 run; x86_64 not run |
| litz-avr | macOS arm64 | Not run; wasmtime must also build for each target | Not run | arm64 run |
| avr8rs, avr-emulator | macOS arm64 | Pure Rust with no dependencies; expected to build, not run | Same | Same |

Only macOS arm64 was exercised. The other three release targets in
[release-plan.md](../release-plan.md) §2 need the chosen core built in CI before HF2.

## Worker, IPC and resource limits (diagnostic)

Ten repetitions with the candidate order rotated by one each time (`MC0.2/order.txt`), fixed
before the first run. Each run stepped MCTC3 for **10,000,000 cycles** (the MCK2 maximum) one
instruction at a time, reading PB5 after every instruction. Medians with ranges:

| Candidate | Run for 10 M cycles | Mcycle/s | 1,024-cycle slice | Process start to exit (0 cycles) | Peak RSS |
| --- | --- | --- | --- | --- | --- |
| AVR8js (Node.js) | 0.329 s (0.176–0.741) | 30.4 | 34 µs | 158.5 ms (121.7–339.8) | 55.1 MB |
| simavr | 0.171 s (0.156–0.404) | 58.3 | 18 µs | 10.6 ms (4.1–16.0) | 2.1 MB |
| litz-avr | 3.505 s (1.869–6.325) | 2.85 | 359 µs | 10.5 ms (3.8–27.2) | 11.1 MB |
| avr8rs | 3.169 s (2.349–4.761) | 3.16 | 325 µs | 10.6 ms (5.4–23.7) | 2.7 MB |
| avr-emulator | 0.482 s (0.383–1.073) | 20.8 | 49 µs | 10.5 ms (5.7–16.0) | 2.0 MB |

Implications for MCD3 and MCK2, to be confirmed on Orion:

- **Cancellation.** MCK2 checks every 1,024 cycles. Here that slice takes 18–359 µs, so
  cooperative cancellation latency is well below a frame on every candidate. Each core steps
  from the host, one instruction per call, so a worker can yield at any instruction boundary
  and at every port write.
- **Trace cap before cycle cap.** MCTC3 toggles every 2–4 cycles, so 100,000 pin changes are
  reached at about 300,000 cycles. The trace limit, not the 10 M cycle limit, ends the run.
  The harness emits a JSON row of about 55 bytes per edge, so a full trace is about 5.5 MB as
  JSON lines. A fixed binary row (u64 cycle, u32 net key, u8 pin, u8 state: 14 bytes) would
  be 1.4 MB. Proposal for HF1: cap a reply at 2 MiB and the request at 64 KiB, which holds the
  32 KiB MCK1 flash plus topology, and use a binary row format.
- **JS runtime cost.** The Node.js worker adds about 150 ms to start (this Homebrew build links
  a 60.9 MB `libnode` dylib) and about 53 MB of memory per run. A Node.js runtime would also
  need to be bundled and notice-checked on four targets.
- **Wall-time limit.** The slowest candidate needs about 3.5 s here for 10 M cycles, and
  avr-emulator about 0.5 s. Set the limit from Orion numbers on the chosen core (MC2.4).

## Candidate gaps

- **AVR8js**: CBI timing on AVRe; no report for unknown or unsupported opcodes; SP depends on a
  constructor argument; 0-cycle input phase; needs a JavaScript runtime in the worker.
- **simavr**: GPL-3.0, so reference only as MCS1 already says; 0-cycle input phase; 0xFFFF runs
  as SBRS; out-of-range STS and CLKPR run silently; Windows build not shown.
- **litz-avr**: dependency graph fails `deny.toml` and pulls a WebAssembly runtime; first
  released 2026-11-22, with 31 releases since; EIJMP and SPM Z+ not gated for the ATmega328P; 0-cycle input phase;
  slowest stepping here.
- **avr8rs**: inherits AVR8js CBI timing and silent opcodes; dynamic value-based API; slow;
  both releases on one day.
- **avr-emulator**: CPU only, so Omnia writes the device layer: SRAM bounds, SP reset, GPIO and
  the input phase. EIJMP and ELPM pass the AVRe+ profile; all releases on one day and one
  crates.io owner.

## Recommendation for HF1

A viable core exists, so implementation is not blocked. Recommended: **avr-emulator `=0.1.2`
(BSD-3-Clause, no dependencies) as the CPU, with an Omnia-owned ATmega328P device layer** in
`omnia-mcu`, run inside the MCD3 worker.

Reasons:

- It meets MCTC3 exactly.
- It passes `deny.toml` with no transitive code.
- It returns typed decode errors.
- It adds no runtime.
- It is the fastest permissively licensed Rust candidate here.
- Its host-owned I/O bus is where MCD3 needs control: an exact list of supported registers,
  traps on every unmodelled register and clock change, write-one-to-toggle, and the MCINV2
  sampling phase. None of the candidates provides that phase.

The device layer is the work MCS1 already estimated for a small Rust implementation of the
fixture subset. The decoder and executor (about 2,500 lines of library source) come from the
crate. Timers and interrupts (MC3.1) are host work: the crate provides only `interrupt_entry`.

Conditions attached to the recommendation:

1. Pin the exact version.
2. Gate EIJMP, EICALL, ELPM and other AVRe+ instructions the ATmega328P lacks in the adapter,
   and test each one.
3. Set SP to RAMEND at reset.
4. Keep a fork contingency, which the BSD licence permits, because the crate has one crates.io
   owner.
5. Keep simavr as the second reference for MC1.3 traces, never bundled.

Alternatives, if the owner prefers a fuller peripheral model now:

- **litz-avr's chip code**, if upstream splits it from `litz-board`. The current graph fails
  `deny.toml`.
- **AVR8js**, but only with a CBI fix, an opcode gate and a bundled JS runtime.

Questions for the owner at HF1: which core and licence; whether the MCQ1–MCQ3 defaults stand;
the MCK2 trace and IPC caps proposed above; whether a zero-dependency CPU crate with one
crates.io owner is acceptable with a fork contingency; and the input phase (pending MC1.3 capture).

## Deviations and limits

- **No physical capture.** MCTC3 has a second reference (simavr). The input phase has only the
  datasheet. MC1.3 owns hardware or second-reference traces.
- **One OS.** Only macOS arm64 was run. The other OS columns come from build files and
  dependency structure.
- **Timing conditions.** Timing ran on battery under heavy background load, a diagnostic run
  that certifies nothing. Rerunning on Orion takes two commands: `bash build.sh <work-dir>`,
  then `python3 -I run.py <work-dir>`.
- **avr-emulator rows marked host-defined** describe the minimal harness host, not the crate.
- **Post-run lint edits.** After the timed run, two harness lines changed to satisfy clippy:
  `is_multiple_of` in `avr8rs.rs` and `as_chunks` in `avremu.rs`'s image setup. Behaviour is
  unchanged. A rerun of every functional probe produced byte-identical traces and
  `results.csv`.
