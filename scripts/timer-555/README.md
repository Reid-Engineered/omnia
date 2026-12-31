# 555 timer model: work in progress

The 555 parts (NE555, LM555, SA555, SE555, TLC555, LMC555, ICM7555, NE556) were taken out of
the CC0 catalog in PR #426 at the owner's request, because the model still flips at the wrong
moment in some ngspice runs. This branch keeps the parts, their tests and the experiments.

- The parent commit (`175aa43b`) has the complete parts, model and behaviour cases.
- `w/pushed.lib` is that commit's model library. `w/best-ngspice.lib` is the best ngspice variant.
- `w/review-square-15v.cir` is the reviewer's failing circuit: 10 rises instead of 8.
  Run it from this folder as `ngspice -b w/review-square-15v.cir`.

## What is wrong

1. ngspice accepts a step that jumps the latch from 0 V to 1 V at once (with the default
   `trtol` and `reltol` the error test sits just inside the limit). The step is far longer than
   the latch's time constant, so the latch has no memory for that step and Newton can land on
   the wrong state or halfway between the two.
2. A small capacitor on OUT rings by up to 0.85 V, because the bipolar output stage has no path
   for current flowing into OUT while it is high. That disturbs the next solution.

A Windows CI run also stopped with "Time step too small" at 1.4973 s in
`tlc555 / astable with a load`.

## What helps in ngspice

- `Cq` raised from 0.2 pF to 50 pF, so that edges are resolved.
- Two unused voltage switches that watch THR - CTRL and VLO - TRIG (`Set`, `Ses`): ngspice
  shortens its step as a switch nears its threshold.
- 4 kOhm from OUT to ground in the bipolar model.

`reg.py`, seed 1, random circuits with any bad period or threshold: 184 of 2,000 with
`pushed.lib`, 1 of 1,000 with `best-ngspice.lib`.

## What is still open

RIS-C stops with a convergence error in nearly every circuit when the switches are present
(154 of 160 with a gain of 1000 and `Cq` 15 pF). The probable cause is the high-voltage control
node: RIS-C limits each iteration to 0.5 V per node. Not tested: a control gain of 1 to 10,
current-controlled switches, and RIS-C with only `Cq` and the 4 kOhm load.

Tests also need to check every period and every low level, not only count rises.

## Harnesses

Run from this folder; ngspice must be installed. Build `risc/` with `cargo build --release` for
the RIS-C runs. Each imports only the Python standard library.

- `reg.py LIB N ng|risc [-v]`: every period and threshold, random circuits (`SEED`).
- `st2.py LIB N ng|risc [-v]`, `st4.py`: cycle counts, loads and overshoot.
- `fb.py`, `hf.py`: output peaks and fast astables.
- `sw.py SRC DST CQ GAIN [OLD=>NEW ...]`: writes a variant library into `w/`.
- `dump.py LIB CASE NODE ...`: one `reg.py` case, step by step, into `w/d.lst`.
