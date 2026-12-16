# MC0.2 probe kit

Raw evidence for [`../MC0.2.md`](../MC0.2.md). Nothing here is part of the Omnia build: the
Rust harness has its own empty `[workspace]` table, the Node harness has its own
`package.json`, and the simavr harness is built in a scratch directory.

## Reproduce

```sh
export PATH="$HOME/.cargo/bin:$PATH"          # pinned toolchain from rust-toolchain.toml
bash build.sh /tmp/mc02                       # probes, npm ci, simavr at a pinned revision, cargo build --locked
python3 -I run.py /tmp/mc02                   # functional probes + timing; --no-bench skips timing
bash rss.sh /tmp/mc02 > rss.txt               # peak resident memory per harness
```

Needs git, a C compiler, Node.js with npm and rustup. `build.sh` clones simavr into the work
directory; nothing is installed system-wide.

## Layout

| Path | Content |
| --- | --- |
| `probes/gen_probes.py` | Hand-assembled programs (literal words, each re-derived from its operand fields) and the hand-counted `expected.json` |
| `probes/*.bin`, `*.hex`, `listing.txt` | Generated images and listing |
| `harness/avr8js/` | `probe.mjs`, `package.json`, `package-lock.json` (avr8js 0.21.1) |
| `harness/simavr/` | `probe.c`, `build.sh` (simavr `13d4ed32433ad7a37bb757b7e0f7dbb5373396c0`) |
| `harness/rust/` | `litz`, `avr8rs`, `avremu` binaries over one shared driver (`src/lib.rs`), `Cargo.lock` |
| `traces/<candidate>/<probe>.jsonl` | Raw harness output; `*.stderr.txt` is the candidate's own logging |
| `results.csv` | Verdict per candidate and probe |
| `bench.csv`, `order.txt` | Diagnostic timing, ten repetitions with the candidate order rotated by one each time |
| `conditions-before.txt`, `conditions-after.txt` | Machine snapshot around the timed run |
| `rss.txt` | Peak resident memory, one 10,000,000-cycle run each |
| `deny-licenses.txt` | `cargo deny check licenses` of the Rust harness against the repository `deny.toml` |

## Harness protocol

Every harness takes `<image.bin> <cycles> [--loopback] [--inject C] [--bench]`, loads the raw
image at flash address 0 into an erased 32 KiB flash, and steps **one instruction at a time**
until the cycle counter reaches the limit, a trap or a stall (an instruction that retires no
cycles). After every instruction it reads DDRB and PORTB through the candidate's API and
prints the PB5 drive state (`Z`, `0` or `1`) whenever it changes, at the cycle count after
that instruction. All PD pads start low.

- `--loopback` copies the new PB5 level to the PD2 pad right after the instruction that
  changed it, through the candidate's own input API.
- `--inject C` drives PD2 high before the first instruction that starts at cycle `C` or later.
- `--bench` prints one `bench` line with construction time, run time, cycles, instructions and
  edges, and nothing else.

Line kinds: `init` (state before the first instruction), `edge`, `inject`, `trap` (candidate
fault text), `end` (cycle, PC in words, SP, SREG, CLKPR, r16–r23) and `bench`.

Input API per candidate: AVR8js `AVRIOPort.setPin`, simavr `avr_raise_irq` on the port D pin 2
IRQ, litz-avr `Machine::set_input(2, ..)`, avr8rs `Board::set_input(portd, 2, ..)`. avr-emulator
has no device model, so its harness owns the I/O space and PIND returns the pad immediately;
its input-phase rows describe that host, not the crate.
