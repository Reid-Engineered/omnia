"""Summarize a U8.3 campaign: the median and range of the run medians and run p99s."""

import csv
import pathlib
import statistics
import sys

out = pathlib.Path(sys.argv[1])
order = [line.split() for line in (out / "order.txt").read_text().splitlines()]
expected = []
for number in range(1, 11):
    cases = ("rename", "label") if number % 2 else ("label", "rename")
    expected += [[str(number), case] for case in cases]
assert order == expected, "ten passes over two cases, rotating"
for case in ("rename", "label"):
    medians, p99s, worst = [], [], 0.0
    for run_pass, name in order:
        if name != case:
            continue
        with open(out / f"{name}-{run_pass}.csv", newline="") as file:
            times = sorted(float(row["ms"]) for row in csv.DictReader(file))
        assert len(times) == 200, f"{name}-{run_pass} is incomplete"
        medians.append(statistics.median(times))
        p99s.append(times[197])  # The 198th of 200: nearest rank.
        worst = max(worst, times[-1])
    assert len(p99s) == 10
    print(
        f"{case}: median of run medians {statistics.median(medians):.4f} ms; "
        f"median of run p99s {statistics.median(p99s):.4f} ms "
        f"(range {min(p99s):.4f} to {max(p99s):.4f}); max {worst:.4f} ms"
    )
