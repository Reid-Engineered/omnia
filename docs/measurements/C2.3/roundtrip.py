#!/usr/bin/env python3
"""C2.3 stdio round trip for `omnia_context` (diagnostic, certifies no budget).

Usage: python3 roundtrip.py PATH/TO/omnia [OUT.json]

Fixed schedule, decided before the first timed call: one `omnia mcp` process per protocol
revision, a 400-part sheet, 50 untimed warm-up calls, then 1,000 timed calls per case, cases
interleaved in a fixed rotation. Each sample is the wall time from writing the request line to
reading the full reply line. Nothing is discarded or retried.
"""
import json, subprocess, sys, time, statistics, platform

BIN = sys.argv[1]
OUT = sys.argv[2] if len(sys.argv) > 2 else None
PARTS, WARM, N = 400, 50, 1000
META = {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {}}
CASES = [  # (name, arguments)
    ("summary", {"doc_id": "d1", "views": []}),
    ("outline-lines-12k", {"doc_id": "d1", "views": [{"outline": {}}]}),
    ("outline-json-12k", {"doc_id": "d1", "views": [{"outline": {}}], "format": "json"}),
    ("outline+findings-lines-32k", {"doc_id": "d1", "views": [{"outline": {}}, {"findings": {}}], "budget": 32768}),
]
ERAS = ["2025-06-18", "2025-11-25", "2026-07-28"]

def session(era):
    p = subprocess.Popen([BIN, "mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=1 << 16)
    state = {"id": 0}
    def send(method, params, wait=True):
        state["id"] += 1
        if era == "2026-07-28":
            params = dict(params, _meta=META)
        msg = {"jsonrpc": "2.0", "id": state["id"], "method": method, "params": params}
        t0 = time.perf_counter_ns()
        p.stdin.write((json.dumps(msg, separators=(",", ":")) + "\n").encode())
        p.stdin.flush()
        while True:
            line = p.stdout.readline()
            t1 = time.perf_counter_ns()
            assert line, "server closed stdout"
            if json.loads(line).get("id") == state["id"]:
                return t1 - t0, len(line), line
    if era != "2026-07-28":
        p.stdin.write((json.dumps({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
            "protocolVersion": era, "capabilities": {}, "clientInfo": {"name": "rt", "version": "1"}}}) + "\n").encode())
        p.stdin.flush()
        p.stdout.readline()
        p.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        p.stdin.flush()
    send("tools/call", {"name": "omnia_new", "arguments": {}})
    ops = [{"op": "place_part", "symbol": "Resistor-IEEE-Standard",
            "at": [(i % 20) * 15240000, (i // 20) * 10160000], "orient": "identity",
            "designator": f"R{i}", "value": "10k"} for i in range(PARTS)]
    send("tools/call", {"name": "omnia_apply", "arguments": {"doc_id": "d1", "expected_revision": 0, "operations": ops}})
    return p, send

def pct(xs, q):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(q * (len(xs) - 1))))]

result = {"host": platform.platform(), "machine": platform.machine(), "python": platform.python_version(),
          "parts": PARTS, "warmup": WARM, "samples_per_case": N, "eras": {}}
for era in ERAS:
    p, send = session(era)
    samples = {name: [] for name, _ in CASES}
    reply_bytes = {}
    for k in range(WARM):
        name, args = CASES[k % len(CASES)]
        send("tools/call", {"name": "omnia_context", "arguments": args})
    for k in range(N * len(CASES)):
        name, args = CASES[k % len(CASES)]
        ns, size, _ = send("tools/call", {"name": "omnia_context", "arguments": args})
        samples[name].append(ns / 1000.0)
        reply_bytes[name] = size
    p.stdin.close(); p.wait()
    result["eras"][era] = {name: {
        "reply_bytes": reply_bytes[name],
        "p50_us": round(statistics.median(v), 1), "p99_us": round(pct(v, 0.99), 1),
        "min_us": round(min(v), 1), "max_us": round(max(v), 1)} for name, v in samples.items()}
    result.setdefault("raw_us", {})[era] = samples
text = json.dumps(result, indent=1)
if OUT:
    open(OUT, "w").write(text)
for era, cases in result["eras"].items():
    for name, r in cases.items():
        print(f"{era:11} {name:28} reply {r['reply_bytes']:6} B  p50 {r['p50_us']:8.1f} us  p99 {r['p99_us']:8.1f} us")
