"""Recompute C6 observations without opening hardware or trusting saved rates."""

import argparse
import json
from pathlib import Path

from c6 import block
from gates import digest, require, stats


def continuous(first, second):
    require(
        first["watch"] == second["watch"]
        and len(first["watch"]) == 4
        and first["reset_status"] == second["reset_status"] == 0
        and first["reset"] == second["reset"]
        and first["errors"] == second["errors"] == 0,
        "state change",
    )
    a, b = first["heartbeat"]
    c, d = second["heartbeat"]
    require(a < b < c < d and first["count"] <= second["count"], "discontinuity")


def step_ms(before, step, after):
    continuous(before, after)
    require(
        step["held"] == step["stepped"] == before["watch"]
        and before["count"] == after["count"],
        "state during step",
    )
    a, b = step["a0"]
    require(
        step["pc"] == [0x42002D48, 0x42002D4C]
        and step["ra"] == 0x42000018
        and 0x4080AD60 <= step["sp"] < 0x4080BD60
        and b == (a + 1) & 0xFFFFFFFF
        and step["cause"] == 4
        and step["step_ns"] > 0,
        "wrong instruction",
    )
    return step["step_ns"] / 1e6


def stream_summary(run):
    ram = run["ram"]
    snapshots = [run["before"], ram["before"], ram["after"], run["after"]]
    for a, b in zip(snapshots, snapshots[1:]):
        continuous(a, b)
    require(
        ram["after"]["count"] > ram["before"]["count"]
        and ram["bytes"] == 65536
        and ram["ram_ns"] > 0,
        "concurrent RAM",
    )
    times = run["ns"]
    seconds = run["elapsed_ns"] / 1e9
    require(
        seconds >= 60
        and len(times) > 0
        and min(times) > 0
        and sum(times) <= run["elapsed_ns"]
        and snapshots[0]["count"] == 128
        and snapshots[-1]["count"] == 128 + len(times),
        "stream accounting",
    )
    return dict(
        frames=len(times),
        seconds=seconds,
        bytes_per_direction=len(times) * 64,
        verified_Bps=len(times) * 64 / seconds,
        echo_ms=stats([n / 1e6 for n in times]),
        ram_ms=ram["ram_ns"] / 1e6,
        overlapping_frames=ram["after"]["count"] - ram["before"]["count"],
        process_cpu_s=run["cpu_us"] / 1e6,
        maxrss_kib=run["rss_kib"],
    )


def compare(run):
    a, b = run["before"], run["after"]
    continuous(a, b)
    require(a["count"] == b["count"], "unexpected traffic")
    rows = run["trials"]
    order = [False, True, True, False] * 2
    require(
        len(rows) == 8
        and all(
            row["compressed"] is expected and row["ns"] > 0
            for expected, row in zip(order, rows, strict=True)
        ),
        "comparison order",
    )
    raw = [row["ns"] / 1e6 for row in rows if not row["compressed"]]
    packed = [row["ns"] / 1e6 for row in rows if row["compressed"]]
    return dict(
        raw_ms=raw,
        compressed_ms=packed,
        raw_KiBs=256000 / sum(raw),
        compressed_KiBs=256000 / sum(packed),
        rate_ratio=sum(raw) / sum(packed),
    )


def report(root, stream, comparison, final):
    def load(name, file="report.json"):
        return json.loads((root / name / file).read_text())

    names = ["burn3", "echo1", "observe1", "step1", "echo2", "observe2"]
    if stream:
        names.append(stream)
    if comparison:
        names.append(comparison)
    if final:
        names.append(final)
    manifests = {name: load(name, "inputs.json") for name in names}
    require(
        len({m["selection.json"] for m in manifests.values()}) == 1, "mixed selection"
    )
    require(
        manifests["burn3"]["fixture.bin"]
        == "34283b6c36edf5fc3d6c39c43b8a59e20aa6845b1f3dade724390886f6988c5a",
        "wrong fixture",
    )
    result = dict(
        hardware_qualified=False,
        status="diagnostic",
        binaries={n: m["c6"] for n, m in manifests.items()},
    )
    for name in names:
        log = (root / f"{name}.log").read_text()
        released = " released" in log
        if not released and name == "stream1":
            released = (root / "after-stream.log").read_text().splitlines()[
                -1
            ] == "released"
            result["postcheck"] = (
                "Separate owner check after load guard stopped the SSH script"
            )
        require(
            released
            and all(v in log for v in (manifests[name]["c6"], "ended 0", " clean")),
            "missing cleanup",
        )
        if name == "burn3":
            require(
                "C6 confirmed" in log and "ROM checksum matched" in log,
                "image verification",
            )
        if name.startswith(("observe", "step", "stream", "compare")):
            require(
                "dmcontrol=00000000" in log and "idcode=0000dc25" in log,
                "wrong TAP or active debug",
            )
        if name.startswith(("burn", "echo", "stream")):
            require("tty restored" in log, "missing restoration")
    for index, name in enumerate(("echo1", "echo2")):
        echo = load(name)
        require(
            echo["verified"] == 4096
            and len(echo["ns"]) == 64
            and min(echo["ns"]) > 0
            and digest(b"".join(block(i + 64 * index) for i in range(64)))
            == manifests[name]["blocks"],
            "echo mismatch",
        )
        result[name] = stats([n / 1e6 for n in echo["ns"]])
    a, b = load("observe1"), load("observe2")
    record = load("step1")
    continuous(a, record["before"])
    continuous(record["after"], b)
    require(
        a["count"] == record["before"]["count"] == 64 and b["count"] == 128,
        "unexpected frame count",
    )
    result["step_ms"] = step_ms(**record)
    if stream:
        sample = load(stream)
        continuous(b, sample["before"])
        result["stream"] = stream_summary(sample)
        b = sample["after"]
    if comparison:
        pair = load(comparison)
        continuous(b, pair["before"])
        result["comparison"] = compare(pair)
        b = pair["after"]
    if final:
        first, record, echo, last = [
            load(final, f"{part}.json")
            for part in ("first", "second", "third", "fourth")
        ]
        log = (root / f"{final}.log").read_text()
        require(
            log.count("dmcontrol=00000000") == 3
            and log.count("idcode=0000dc25") == 3
            and log.count(" closed") == 4
            and "tty restored" in log,
            "exit evidence missing",
        )
        continuous(b, first)
        continuous(first, record["before"])
        continuous(record["after"], last)
        start = first["count"]
        require(
            start == b["count"] == record["before"]["count"]
            and echo["verified"] == 1024
            and len(echo["ns"]) == 16
            and min(echo["ns"]) > 0
            and digest(b"".join(block(i) for i in range(start, start + 16)))
            == manifests[final]["blocks"]
            and last["count"] == start + 16,
            "sequence after step",
        )
        result["exit"] = dict(
            step_ms=step_ms(**record), verified_frames=16, expected_next=last["count"]
        )
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--stream")
    parser.add_argument("--comparison")
    parser.add_argument("--final")
    args = parser.parse_args()
    print(
        json.dumps(
            report(args.directory, args.stream, args.comparison, args.final), indent=2
        )
    )
