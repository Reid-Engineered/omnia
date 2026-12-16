#!/usr/bin/env python3
"""Reproducible tokenizer and byte-per-token measurement script for C2.4 (`CQ6`, `CB11`).

Reads the JSONL payload dump (`docs/measurements/C2.4/responses.jsonl` by default), verifies
every payload is pure ASCII, computes deterministic `cl100k_base` pre-tokenization (strict lower
bound on `cl100k_base` BPE tokens) and ASCII structural token statistics, and optionally runs exact
GPT-2 byte-level BPE from a local GGUF model file (`--gguf <path>`).
"""

from __future__ import annotations

import argparse
import json
import re
import statistics
import struct
from collections import defaultdict
from pathlib import Path

# ASCII-equivalent pre-tokenizer regexes (verified pure-ASCII payloads):
# - cl100k_base groups 1..3 ASCII digits (`[0-9]{1,3}`)
# - qwen4 splits single ASCII digits (`[0-9]`)
CL100K_PRE_RE = re.compile(
    r"(?i:'s|'t|'re|'ve|'m|'ll|'d)"
    r"|[^\r\nA-Za-z0-9]?[A-Za-z]+"
    r"|[0-9]{1,3}"
    r"| ?[^\sA-Za-z0-9]+[\r\n]*"
    r"|\s*[\r\n]+"
    r"|\s+(?!\S)"
    r"|\s+"
)
QWEN_PRE_RE = re.compile(
    r"(?i:'s|'t|'re|'ve|'m|'ll|'d)"
    r"|[^\r\nA-Za-z0-9]?[A-Za-z]+"
    r"|[0-9]"
    r"| ?[^\sA-Za-z0-9]+[\r\n]*"
    r"|\s*[\r\n]+"
    r"|\s+(?!\S)"
    r"|\s+"
)
STRUCTURAL_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*|[0-9]{1,3}|[^\sA-Za-z0-9_]|\n")

FAMILY_ORDER = [
    "orientation",
    "attribute",
    "node_incidence",
    "terminal_neighbours",
    "equivalence",
    "absence",
    "edit_verification",
]
SCALE_ORDER = ["hand_built", "generated_100", "generated_1k", "generated_10k"]
FULL_BUDGET_IDS = [
    "gen_1k_orient_summary",
    "gen_1k_orient_outline_paged",
    "gen_10k_orient_summary",
    "gen_10k_orient_outline_paged",
    "gen_10k_abs_sheet_findings_paged",
]


def load_records(path: Path) -> list[dict]:
    records: list[dict] = []
    with path.open("r", encoding="utf-8") as fh:
        for raw_line in fh:
            line = raw_line.strip()
            if not line:
                continue
            if line.startswith("C24_JSONL:"):
                line = line[len("C24_JSONL:") :]
            rec = json.loads(line)
            for field in ("lines_text", "structured_lines_json", "json_rows_text"):
                val = rec[field]
                if not val.isascii():
                    raise ValueError(f"{rec['question_id']} {field} is not pure ASCII")
            records.append(rec)
    return records


def load_gguf_tokenizer(gguf_path: Path) -> tuple[dict[str, str], list[str], list[str]]:
    scalar_sizes = {0: 1, 1: 1, 2: 2, 3: 2, 4: 4, 5: 4, 6: 4, 7: 1, 10: 8, 11: 8, 12: 8}
    with gguf_path.open("rb") as fh:
        if fh.read(4) != b"GGUF":
            raise ValueError(f"{gguf_path} is not a valid GGUF file")
        _ver, _n_tensors, n_kv = struct.unpack("<IQQ", fh.read(20))

        def read_str() -> str:
            (n,) = struct.unpack("<Q", fh.read(8))
            return fh.read(n).decode("utf-8", errors="replace")

        def read_or_skip(vtype: int, keep: bool):
            if vtype in scalar_sizes:
                fh.seek(scalar_sizes[vtype], 1)
                return None
            if vtype == 8:
                if keep:
                    return read_str()
                (n,) = struct.unpack("<Q", fh.read(8))
                fh.seek(n, 1)
                return None
            if vtype == 9:
                et = struct.unpack("<I", fh.read(4))[0]
                cnt = struct.unpack("<Q", fh.read(8))[0]
                if et == 8:
                    if keep:
                        return [read_str() for _ in range(cnt)]
                    for _ in range(cnt):
                        (n,) = struct.unpack("<Q", fh.read(8))
                        fh.seek(n, 1)
                    return None
                if et in scalar_sizes:
                    fh.seek(cnt * scalar_sizes[et], 1)
                    return None
                for _ in range(cnt):
                    read_or_skip(et, False)
                return None
            raise ValueError(f"Unsupported GGUF value type {vtype}")

        meta: dict[str, str] = {}
        tokens: list[str] | None = None
        merges: list[str] | None = None
        want_str = {"tokenizer.ggml.model", "tokenizer.ggml.pre"}
        for _ in range(n_kv):
            key = read_str()
            vt = struct.unpack("<I", fh.read(4))[0]
            if key in want_str:
                meta[key] = read_or_skip(vt, True)
            elif key == "tokenizer.ggml.tokens":
                tokens = read_or_skip(vt, True)
            elif key == "tokenizer.ggml.merges":
                merges = read_or_skip(vt, True)
            else:
                read_or_skip(vt, False)

    if tokens is None or merges is None:
        raise ValueError(f"{gguf_path} missing tokenizer.ggml.tokens or tokenizer.ggml.merges")
    return meta, tokens, merges


class ByteLevelBpeCounter:
    """Exact GPT-2 byte-level BPE token counter backed by GGUF vocab & merge ranks."""

    def __init__(self, gguf_path: Path) -> None:
        meta, tokens, merges = load_gguf_tokenizer(gguf_path)
        self.model = meta.get("tokenizer.ggml.model", "unknown")
        self.pre = meta.get("tokenizer.ggml.pre", "unknown")
        self.vocab_size = len(tokens)
        self.merge_count = len(merges)
        self.multi_digit_vocab = sum(1 for t in tokens if len(t) > 1 and t.isdigit())

        bs = (
            list(range(ord("!"), ord("~") + 1))
            + list(range(ord("¡"), ord("¬") + 1))
            + list(range(ord("®"), ord("ÿ") + 1))
        )
        cs = bs[:]
        n = 0
        for b in range(256):
            if b not in bs:
                bs.append(b)
                cs.append(256 + n)
                n += 1
        self.b2u = dict(zip(bs, (chr(c) for c in cs)))
        self.ranks = {tuple(m.split(" ")): i for i, m in enumerate(merges)}
        self.cache: dict[str, int] = {}

    def _bpe_len(self, token: str) -> int:
        cached = self.cache.get(token)
        if cached is not None:
            return cached
        word = tuple(token)
        if len(word) <= 1:
            self.cache[token] = len(word)
            return len(word)
        pairs = {(word[i], word[i + 1]) for i in range(len(word) - 1)}
        while True:
            bigram = min(pairs, key=lambda p: self.ranks.get(p, float("inf")))
            if bigram not in self.ranks:
                break
            first, second = bigram
            new_word: list[str] = []
            i = 0
            while i < len(word):
                try:
                    j = word.index(first, i)
                    new_word.extend(word[i:j])
                    i = j
                except ValueError:
                    new_word.extend(word[i:])
                    break
                if i < len(word) - 1 and word[i + 1] == second:
                    new_word.append(first + second)
                    i += 2
                else:
                    new_word.append(word[i])
                    i += 1
            word = tuple(new_word)
            if len(word) == 1:
                break
            pairs = {(word[i], word[i + 1]) for i in range(len(word) - 1)}
        res = len(word)
        self.cache[token] = res
        return res

    def count(self, text: str) -> int:
        total = 0
        for chunk in QWEN_PRE_RE.findall(text):
            encoded = "".join(self.b2u[b] for b in chunk.encode("utf-8"))
            total += self._bpe_len(encoded)
        return total


def p95(values: list[float]) -> float:
    ordered = sorted(values)
    pos = 0.95 * (len(ordered) - 1)
    lo = int(pos)
    hi = min(lo + 1, len(ordered) - 1)
    frac = pos - lo
    return ordered[lo] * (1.0 - frac) + ordered[hi] * frac


def fmt_int_or_float(v: float) -> str:
    return f"{int(v):,}" if float(v).is_integer() else f"{v:,.1f}"


def fmt_round_int(v: float) -> str:
    return f"{int(v + 0.5):,}"


def summarize_counts(vals: list[int]) -> str:
    return (
        f"min={min(vals):,} med={fmt_int_or_float(statistics.median(vals))} "
        f"mean={statistics.mean(vals):,.1f} p95={p95([float(x) for x in vals]):,.1f} "
        f"max={max(vals):,}"
    )


def summarize_ratios(bytes_vals: list[int], tok_vals: list[int]) -> str:
    ratios = [b / t for b, t in zip(bytes_vals, tok_vals)]
    pooled = sum(bytes_vals) / sum(tok_vals)
    return (
        f"min={min(ratios):.3f} med={statistics.median(ratios):.3f} "
        f"mean={statistics.mean(ratios):.3f} p95={p95(ratios):.3f} "
        f"max={max(ratios):.3f} pooled={pooled:.3f}"
    )


def main() -> None:
    default_input = Path(__file__).with_name("responses.jsonl")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--input",
        type=Path,
        default=default_input,
        help="Path to JSONL dump (default: docs/measurements/C2.4/responses.jsonl)",
    )
    parser.add_argument(
        "--gguf",
        type=Path,
        default=None,
        help="Optional path to GGUF file for byte-level BPE measurement",
    )
    args = parser.parse_args()

    records = load_records(args.input)
    unique_qs = len({r["question_id"] for r in records})
    print(f"Records: {len(records)} calls across {unique_qs} unique questions (pure ASCII verified)")

    bpe = ByteLevelBpeCounter(args.gguf) if args.gguf is not None else None
    if bpe is not None:
        print(
            f"GGUF BPE: model={bpe.model} pre={bpe.pre} "
            f"vocab={bpe.vocab_size:,} merges={bpe.merge_count:,} "
            f"multi_digit_vocab={bpe.multi_digit_vocab}"
        )

    channels = [
        ("lines/1 (text)", "lines_text"),
        ("structuredContent (lines)", "structured_lines_json"),
        ("Format::Json (rows)", "json_rows_text"),
    ]

    metrics: dict[str, list[dict]] = {label: [] for label, _ in channels}
    for rec in records:
        for label, key in channels:
            txt = rec[key]
            b = len(txt.encode("utf-8"))
            cl = len(CL100K_PRE_RE.findall(txt))
            st = len(STRUCTURAL_RE.findall(txt))
            qw = bpe.count(txt) if bpe is not None else None
            metrics[label].append(
                {
                    "rec": rec,
                    "bytes": b,
                    "cl100k": cl,
                    "struct": st,
                    "qwen4": qw,
                }
            )

    print("\n== Overall Channel Stats ==")
    for label, _ in channels:
        rows = metrics[label]
        bs = [r["bytes"] for r in rows]
        cls = [r["cl100k"] for r in rows]
        sts = [r["struct"] for r in rows]
        print(f"[{label}]")
        print(f"  UTF-8 bytes:            {summarize_counts(bs)}")
        if bpe is not None:
            qws = [r["qwen4"] for r in rows]
            print(f"  GGUF BPE tokens:        {summarize_counts(qws)}")
            print(f"  GGUF BPE B/tok:         {summarize_ratios(bs, qws)}")
        print(f"  cl100k_base pre (LB):   {summarize_counts(cls)}")
        print(f"  cl100k_base pre B/tok:  {summarize_ratios(bs, cls)}")
        print(f"  Structural tokens:      {summarize_counts(sts)}")
        print(f"  Structural B/tok:       {summarize_ratios(bs, sts)}")

    print("\n== Per-Family Breakdown (lines/1) ==")
    lines_rows = metrics["lines/1 (text)"]
    by_fam: dict[str, list[dict]] = defaultdict(list)
    for row in lines_rows:
        by_fam[row["rec"]["family"]].append(row)
    for fam in FAMILY_ORDER:
        rows = by_fam[fam]
        q_cnt = len({r["rec"]["question_id"] for r in rows})
        bs = [r["bytes"] for r in rows]
        cls = [r["cl100k"] for r in rows]
        cl_rat = [b / c for b, c in zip(bs, cls)]
        line = (
            f"{fam:20s} q={q_cnt:2d} calls={len(rows):2d} "
            f"B={fmt_round_int(statistics.median(bs))}/{fmt_round_int(p95([float(x) for x in bs]))}/{max(bs):,} "
        )
        if bpe is not None:
            qws = [r["qwen4"] for r in rows]
            qw_rat = [b / q for b, q in zip(bs, qws)]
            line += (
                f"bpe_tok={fmt_round_int(statistics.median(qws))}/{fmt_round_int(p95([float(x) for x in qws]))}/{max(qws):,} "
                f"bpe_btok={min(qw_rat):.3f}/{statistics.median(qw_rat):.3f}/"
                f"{statistics.mean(qw_rat):.3f}/{max(qw_rat):.3f} "
            )
        line += (
            f"cl100k_ub={min(cl_rat):.3f}/{statistics.median(cl_rat):.3f}/{max(cl_rat):.3f}"
        )
        print(" ", line)

    print("\n== Per-Sheet-Scale Breakdown (lines/1 + struct/json pooled) ==")
    for scale in SCALE_ORDER:
        idx_rows = [
            i for i, r in enumerate(lines_rows) if r["rec"]["sheet_kind"] == scale
        ]
        q_cnt = len({lines_rows[i]["rec"]["question_id"] for i in idx_rows})
        bs = [lines_rows[i]["bytes"] for i in idx_rows]
        s_bs = [metrics["structuredContent (lines)"][i]["bytes"] for i in idx_rows]
        j_bs = [metrics["Format::Json (rows)"][i]["bytes"] for i in idx_rows]
        msg = (
            f"{scale:15s} q={q_cnt:2d} calls={len(idx_rows):2d} "
            f"B={fmt_round_int(statistics.median(bs))}/{max(bs):,}"
        )
        if bpe is not None:
            qws = [lines_rows[i]["qwen4"] for i in idx_rows]
            qw_rat = [b / q for b, q in zip(bs, qws)]
            s_qws = [metrics["structuredContent (lines)"][i]["qwen4"] for i in idx_rows]
            j_qws = [metrics["Format::Json (rows)"][i]["qwen4"] for i in idx_rows]
            msg += (
                f" bpe_tok={fmt_round_int(statistics.median(qws))}/{max(qws):,}"
                f" bpe_btok={statistics.median(qw_rat):.3f}/{sum(bs) / sum(qws):.3f}"
                f" struct_pooled={sum(s_bs) / sum(s_qws):.3f}"
                f" json_pooled={sum(j_bs) / sum(j_qws):.3f}"
            )
        else:
            cls = [lines_rows[i]["cl100k"] for i in idx_rows]
            cl_rat = [b / c for b, c in zip(bs, cls)]
            s_cls = [metrics["structuredContent (lines)"][i]["cl100k"] for i in idx_rows]
            j_cls = [metrics["Format::Json (rows)"][i]["cl100k"] for i in idx_rows]
            msg += (
                f" cl100k_pre={fmt_round_int(statistics.median(cls))}/{max(cls):,}"
                f" cl100k_ub={statistics.median(cl_rat):.3f}/{sum(bs) / sum(cls):.3f}"
                f" struct_ub={sum(s_bs) / sum(s_cls):.3f}"
                f" json_ub={sum(j_bs) / sum(j_cls):.3f}"
            )
        print(" ", msg)

    print("\n== Full-Budget (~12 KiB) Pages ==")
    by_qid = {r["rec"]["question_id"]: i for i, r in enumerate(lines_rows)}
    for qid in FULL_BUDGET_IDS:
        i = by_qid[qid]
        lr = lines_rows[i]
        sr = metrics["structuredContent (lines)"][i]
        jr = metrics["Format::Json (rows)"][i]
        elided = "Yes" if lr["rec"]["elided"] else "No"
        b = lr["bytes"]
        cl = lr["cl100k"]
        msg = (
            f"{qid:32s} elided={elided:3s} lines_B={b:,} "
            f"cl100k={cl:,} ({b / cl:.3f}) struct_B={sr['bytes']:,} json_B={jr['bytes']:,}"
        )
        if bpe is not None:
            qw = lr["qwen4"]
            msg += (
                f" bpe={qw:,} ({b / qw:.3f})"
                f" struct_bpe={sr['qwen4']:,} json_bpe={jr['qwen4']:,}"
            )
        print(" ", msg)


if __name__ == "__main__":
    main()
