"""Check complete weak.py runs and emit aggregate timings without serial data."""

import json
import math
import sys
from collections import defaultdict

from weak import CASES


def rank(values, percentile):
    return sorted(values)[math.ceil(len(values) * percentile / 100) - 1]


def stats(rounds):
    assert sorted(rounds) == list(range(5))
    pooled = [n for values in rounds.values() for n in values]
    median = [rank(v, 50) for v in rounds.values()]
    p95 = [rank(v, 95) for v in rounds.values()]
    return [
        len(pooled),
        *(
            round(t, 3)
            for t in (
                rank(pooled, 50),
                rank(pooled, 95),
                rank(pooled, 99),
                max(pooled),
                min(median),
                max(median),
                min(p95),
                max(p95),
            )
        ),
        sum(t >= 250 for t in pooled),
    ]


def weak(rows):
    sessions = defaultdict(dict)
    totals = defaultdict(lambda: [0, 0])
    results = defaultdict(dict)
    for row in rows:
        mode, r = row["mode"], row["round"]
        case = row.get("case", "setup" if "cold" in row else "end")
        session = sessions[mode, r]
        assert case not in session
        session[case] = row
        if case == "end":
            assert row["released"]
            for name, value in (row.get("setup") or {}).items():
                results[mode, "setup", name[:-3]][r] = [value / 1000]
            continue
        pair = totals[mode, case]
        pair[0] += row["packets"]
        pair[1] += row["drops"]
        if case == "setup":
            results[mode, case, "cold"][r] = [row["cold"]]
            results[mode, case, "status"][r] = row["status"]
            continue
        for i, name in enumerate(["first", "complete", "gap"]):
            results[mode, case, name][r] = [values[i] for values in row["timings"]]
    assert sessions
    for (mode, _), s in sessions.items():
        counts = (
            CASES
            if mode in ("quic", "tcp") or "tail" in s
            else {"clean": 3 if mode in ("blocked", "newold", "oldnew") else 60}
        )
        assert set(s) == (set(counts) | {"setup", "end"})
        assert sum(counts.values()) == s["end"]["acks"]
        assert all(len(s[k]["timings"]) == n for k, n in counts.items())
        if "tail" in s:
            for k in ("tail", "request"):
                assert s[k]["drops"] == counts[k]
        if mode == "blocked":
            assert s["setup"]["drops"] > 0
    yield [
        "mode",
        "case",
        "ms",
        "n",
        "p50",
        "p95",
        "p99",
        "max",
        "min_p50",
        "max_p50",
        "min_p95",
        "max_p95",
        "ge250",
        "packets",
        "drops",
    ]
    for key, rounds in results.items():
        yield [*key, *stats(rounds), *totals[key[:2]]]


def resources(rows):
    grouped = defaultdict(list)
    for row in rows:
        grouped[row["mode"], row["count"], row.get("width", 0)].append(row)
    fields = ["cpu", "pss", "rss", "anon", "fds", "ns_per_byte", "bps"]
    if "process_cpu" in rows[0]:
        fields.append("process_cpu")
    if "pss_file" in rows[0]:
        fields.extend(["pss_file", "pss_anon"])
    yield [
        "mode",
        "sessions",
        "width",
        *(f"{k}_{p}" for k in fields for p in ["min", "median", "max"]),
    ]
    for key, group in grouped.items():
        assert sorted(row["round"] for row in group) == list(range(5))
        values = []
        for field in fields:
            samples = [r[field] for r in group if field in r]
            values.extend(
                [round(rank(samples, p), 3) for p in (1, 50, 100)]
                if samples
                else ["-"] * 3
            )
        yield [*key, *values]


if __name__ == "__main__":
    with open(sys.argv[1]) as f:
        source = [json.loads(line) for line in f]
    for out in (resources if "cpu" in source[0] else weak)(source):
        print(*out, sep="\t")
