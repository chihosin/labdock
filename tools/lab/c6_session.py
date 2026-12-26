"""Recompute a single-use C6 session from private case and client receipts."""

import argparse
import json
import struct
from pathlib import Path

from c6 import ram
from c6_report import continuous, step_ms
from gates import require, stats


def comparison(reads, pings):
    require(len(reads) % 2 == 0 and len(reads) == len(pings), "unpaired observations")
    shift = []
    for r, e in zip(reads, pings, strict=True):
        u = r["data"]["usb"]
        require(
            u["exchanges"] == (9 if r["op"] == "packed" else 23)
            and 0 < u["max_ns"] <= u["ns"] <= r["host_ns"],
            "invalid USB accounting",
        )
        require(
            e["received_ns"] < r["received_ns"] and e["sent_ns"] < r["sent_ns"],
            "arrival order",
        )
        shift.append(
            (r["received_ns"] - e["received_ns"] - (r["sent_ns"] - e["sent_ns"])) / 1e6
        )
    saving = []
    for i in range(0, len(reads), 2):
        pair = {r["op"]: r for r in reads[i : i + 2]}
        require(set(pair) == {"packed", "read"}, "missing matched read")
        saving.append((pair["read"]["host_ns"] - pair["packed"]["host_ns"]) / 1e6)
    result = dict(
        arrival_shift_ms=stats(shift),
        host_saving_ms=stats(saving),
        faster_pairs=sum(v > 0 for v in saving),
    )
    for name in ["read", "packed"]:
        group = [r for r in reads if r["op"] == name]
        result[name] = dict(
            client_ms=stats([r["elapsed_ns"] / 1e6 for r in group]),
            host_ms=stats([r["host_ns"] / 1e6 for r in group]),
            usb_ms=stats([r["data"]["usb"]["ns"] / 1e6 for r in group]),
            longest_usb_ms=stats([r["data"]["usb"]["max_ns"] / 1e6 for r in group]),
        )
    return result


def summarize(case, report):
    p = case["policy"]
    require(
        case["case"] == "B01A"
        and case["profile"] == "L"
        and 1 <= p["samples"] <= 100
        and all(report[k] == case[k] for k in ["case", "profile", "digest", "run"])
        and report["hardware_qualified"] is False
        and report["observation"]["released"] is True,
        "scope or release",
    )
    compare = p.get("compare_reads", False)
    require(not compare or not p["step"], "unsafe comparison")
    ops = (
        ["open"]
        + [
            op
            for i in range(p["samples"])
            for op in ("ping", "packed" if compare and i % 4 in (1, 2) else "read")
        ]
        + (["step"] if p["step"] else [])
        + ["exit"]
    )
    rows = report["samples"]
    require(len(rows) == len(ops), "sample count")
    for seq, (op, row) in enumerate(zip(ops, rows, strict=True)):
        require(
            row["run"] == case["run"]
            and row["seq"] == seq
            and row["op"] == op
            and 0 <= row["host_ns"] <= row["elapsed_ns"]
            and row["elapsed_ns"] > 0,
            "order or timing",
        )
    start, end = rows[0]["data"], rows[-1]["data"]
    continuous(start, end)
    require(
        start["count"] == end["count"] == p["count"] and start["watch"] == p["watch"],
        "wrong fixture",
    )
    last = start["heartbeat"][-1]
    reads = rows[2 : 1 + 2 * p["samples"] : 2]
    pings = rows[1 : 1 + 2 * p["samples"] : 2]
    for row in reads:
        data = row["data"]
        require(
            data["count"] == p["count"]
            and data["errors"] == 0
            and last < data["heartbeat"] < end["heartbeat"][0],
            "stale sample",
        )
        last = data["heartbeat"]
    result = dict(
        hardware_qualified=False,
        open_ms=rows[0]["elapsed_ns"] / 1e6,
        exit_ms=rows[-1]["elapsed_ns"] / 1e6,
        ping_ms=stats([r["elapsed_ns"] / 1e6 for r in pings]),
        read_ms=stats([r["elapsed_ns"] / 1e6 for r in reads]),
        read_host_ms=stats([r["host_ns"] / 1e6 for r in reads]),
        paired_residual_ms=stats(
            [
                (r["elapsed_ns"] - r["host_ns"] - e["elapsed_ns"]) / 1e6
                for r, e in zip(reads, pings, strict=True)
            ]
        ),
    )
    if compare:
        result["comparison"] = comparison(reads, pings)
        result["over_100ms"] = []
        for prev, row in zip(rows[1:-2], rows[2:-1], strict=True):
            if row["elapsed_ns"] > 100000000:
                shift = (
                    row["received_ns"]
                    - prev["received_ns"]
                    - (row["sent_ns"] - prev["sent_ns"])
                )
                result["over_100ms"].append(
                    dict(
                        seq=row["seq"],
                        op=row["op"],
                        elapsed_ms=row["elapsed_ns"] / 1e6,
                        host_ms=row["host_ns"] / 1e6,
                        arrival_shift_ms=shift / 1e6,
                    )
                )
    if p["step"]:
        row = rows[-2]
        data = row["data"]
        before, step, after = data["before"], data["step"], data["after"]
        continuous(start, before)
        continuous(after, end)
        require(
            last < before["heartbeat"][0]
            and before["count"] == p["count"]
            and step["step_ns"] <= row["host_ns"]
            and struct.pack("<64I", *step["ram"]) == ram()[:256],
            "instruction snapshot",
        )
        result["step_ms"] = dict(
            instruction=step_ms(before, step, after),
            host=row["host_ns"] / 1e6,
            client=row["elapsed_ns"] / 1e6,
        )
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    root = parser.parse_args().root
    print(
        json.dumps(
            summarize(
                json.loads((root / "case.json").read_text()),
                json.loads((root / "report.json").read_text()),
            ),
            indent=2,
        )
    )
