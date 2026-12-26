"""Summarize interactive CLI or GDB JSONL. Keep application wait separate."""

import argparse
import json
import statistics
import struct
from collections import defaultdict
from pathlib import Path

from c6 import block, ram
from gates import require


def summarize(rows):
    groups = defaultdict(list)
    for row in rows:
        if "elapsed_us" not in row:
            continue
        driver, elapsed = row["driver_us"], row["elapsed_us"]
        require(0 <= driver <= elapsed, "invalid response interval")
        kind = row.get("reason") or row["event"]
        if row["event"] == "stopped" and row.get("op") in {
            "read",
            "write",
            "ram",
            "batch",
            "register",
            "step_snapshot",
            "breakpoint",
        }:
            kind = row["op"]
        elif row["event"] == "stopped" and kind == "breakpoint":
            kind = "breakpoint_hit"
        if kind == "running" and row.get("running_ms", 0) > 0:
            kind = "heartbeat"
        groups[kind].append(row)
    report = {}
    for kind, events in groups.items():
        elapsed = [e["elapsed_us"] for e in events]
        worst = max(events, key=lambda e: e["elapsed_us"])
        report[kind] = {
            "count": len(events),
            "min_us": min(elapsed),
            "median_us": statistics.median(elapsed),
            "max_us": max(elapsed),
            "median_driver_us": statistics.median(e["driver_us"] for e in events),
            "slowest": {
                "seq": worst.get("seq"),
                "elapsed_us": worst["elapsed_us"],
                "driver_us": worst["driver_us"],
                "outside_driver_us": worst["elapsed_us"] - worst["driver_us"],
            },
        }
        waits = [e["wait_ms"] for e in events if e.get("wait_ms") is not None]
        if waits:
            report[kind]["wait_ms"] = waits
    require(report, "no timed events")
    return report


def lines(path):
    return [json.loads(s) for s in path.read_text().splitlines()]


def verify_patch(events, data):
    reads = [bytes(e["bytes"]) for e in events if e["event"] == "memory"]
    writes = [(e["address"], e["length"]) for e in events if e["event"] == "written"]
    stops = [(e["reason"], e["pc"]) for e in events if e["event"] == "stopped"]
    require(
        data["steps"] == 1
        and data["writes"] == 2
        and stops[1:] == [("breakpoint", 0x42000010), ("step", 0x42000014)]
        and writes == [(0x4080CE81, 2)] * 2
        and reads == [bytes.fromhex("000000c6"), bytes.fromhex("007d23c6"), ram()],
        "C6 patch, restoration or step mismatch",
    )


def verify(root):
    cases = {}
    instances = set()
    packages = {
        "f861ab9aef02e655c01a2bd66281895dcf08356200f588568b1bcfca0b4f3fe8": 15,
        "4f5f2faffa01184b5ade0c6f9ffeb7969fdf6e15195af2b129c09761819be7b4": 13,
        "3a1e8823058a64b666591f5869502fa6cdcb9d8963defd01dff6182910ac4696": 14,
    }
    package = None
    for path in root.glob("*/manifest"):
        m = json.loads(path.read_text())
        require(m["arm"] in packages, "unknown debug build")
        require(package in (None, packages[m["arm"]]), "mixed debug builds")
        package = packages[m["arm"]]
        p = path.parent
        name = m["op"]
        log = (p / "log").read_text().splitlines()
        serial = m["action"]["type"] == "serial"
        ready = json.loads(log[-3 if serial else -4])
        require(
            name not in cases
            and ready["instance_id"] not in instances
            and ready["fixture_only"] is False
            and log[-2:] == ["released", "clean"],
            "duplicate, fixture or incomplete window",
        )
        instances.add(ready["instance_id"])
        cases[name] = (p, m["sel"])
        if serial:
            continue
        end = json.loads(log[-3])
        data = end["data"]
        require(
            end["grant"] == m["grant"]
            and end["instance_id"] == ready["instance_id"]
            and end["action"] == ("session_reset" if name == "r2reg" else "interactive")
            and end["released"] is True
            and data.get("exit", data)["running"] is True
            and data["abandoned"] is (name == "c3loss"),
            "session not reconciled",
        )
        if name == "c3loss":
            require(
                (p / "client_exit").read_text() == "-9"
                and data["writes"] == data["steps"] == 0
                and sum(v["event"] == "rejected" for v in lines(p / "native")) == 3,
                "unexpected effect on loss",
            )
            continue
        require(end == json.loads((p / "result").read_text()), "journal mismatch")
        if name.endswith("native") or name in {"c6patch", "r2reg", "c3pc"}:
            *events, terminal = lines(p / "native")
            require(
                terminal == end
                and all(
                    e["grant"] == m["grant"]
                    and e["instance_id"] == ready["instance_id"]
                    for e in events
                ),
                "native mismatch",
            )
            if name == "r2reg":
                before, edited, restored = (e["registers"] for e in events)
                require(
                    before == restored
                    and edited == before[:3] + [before[3] ^ 0x5A] + before[4:]
                    and data["writes"] == 2
                    and data["power_released"]
                    and data["disconnected"]
                    and data["exit"]["reset_seen"]
                    and data["exit"]["system_reset"]
                    and json.loads((p / "checks").read_text())["post_echo"],
                    "R2 edit or recovery mismatch",
                )
                continue
            if name == "c3pc":
                require(
                    [(e["reason"], e["pc"]) for e in events if e["event"] == "stopped"][
                        1:
                    ]
                    == [
                        ("breakpoint", 0x42000000),
                        ("register", 0x42000000),
                        ("step", 0x42000002),
                    ]
                    and data["steps"] == data["writes"] == 1,
                    "C3 PC edit mismatch",
                )
                continue
            if name == "c6patch":
                verify_patch(events, data)
                continue
            report = summarize(events)
            require(
                data["steps"] == 20
                and data["writes"] == 0
                and report["step"]["count"] == 20
                and report["breakpoint_hit"]["count"] == 2
                and report["heartbeat"]["count"] >= 1
                and report["interrupt"]["count"] == 1,
                "incomplete scenario",
            )
            if name == "c6native":
                require(
                    any(
                        e["event"] == "memory" and bytes(e["bytes"]) == ram()
                        for e in events
                    ),
                    "RAM mismatch",
                )
        else:
            trace = lines(p / "stderr")
            report = summarize(trace)
            text = (p / "gdb").read_text()
            require(
                text.rstrip().endswith("(Remote target) detached]")
                and report["breakpoint_hit"]["count"] == 2,
                "GDB exit",
            )
            if "write" in name:
                old = "87654321" if name.startswith("c3") else "c6000000"
                values = [
                    line.split(" = ")[1]
                    for line in text.splitlines()
                    if line.startswith("$")
                ]
                require(
                    values[1] == values[3]
                    and values[2] == ("0x7654abcd" if package == 15 else "0x1234abcd")
                    and ("0x19a52427" if package == 15 else "0x19a53f27") in text
                    and ("\t0x" + old) in text
                    and data["writes"] == 4
                    and report["written"]["count"] == 2
                    and report["register"]["count"] == 2,
                    "GDB readback",
                )
            if name == "c3interruptgdb":
                require(
                    "SIGINT" in text and report["interrupt"]["count"] == 1,
                    "missing interrupt",
                )
    if package == 14:
        require(set(cases) == {"c6patch", "echo3"}, "missing package 14 window")
        folder, sel = cases["echo3"]
        require(
            sel == cases["c6patch"][1] and (folder / "serial").read_bytes() == block(3),
            "bad C6 observer",
        )
        return {
            "windows": 2,
            "c6patch": summarize(lines(cases["c6patch"][0] / "native")),
        }
    require(
        package in (13, 15) and len(cases) == (15 if package == 13 else 5),
        "missing window",
    )
    seq = 13 if package == 13 else 25
    pairs = (
        [("c3pc", "vpc"), ("c6writegdb", "echo4")]
        if package == 15
        else [
            ("c3native", "vbefore"),
            ("c3native", "vnative"),
            ("c3gdb", "vgdb"),
            ("c3writegdb", "vwrite"),
            ("c3interruptgdb", "vinterrupt"),
            ("c3loss", "vloss"),
            ("c6native", "echo1"),
            ("c6writegdb", "echo2"),
        ]
    )
    for debug, observer in pairs:
        folder, sel = cases[observer]
        require(sel == cases[debug][1], "wrong observer")
        raw = (folder / "serial").read_bytes()
        if observer.startswith("echo"):
            require(raw == block(int(observer[-1])), "bad C6 echo")
        else:
            a, b = struct.iter_unpack("<4I", raw)
            require(
                a[0] == b[0] == 0x47525631
                and a[1] == seq
                and b[1] == seq + 1
                and a[2] != b[2]
                and a[3] == b[3] == 0xABC01234,
                "C3 reset or stall",
            )
            seq += 2
    if package == 15:
        return {
            "windows": 5,
            "c6writegdb": summarize(lines(cases["c6writegdb"][0] / "stderr")),
            **{
                name: summarize(lines(cases[name][0] / "native"))
                for name in ("c3pc", "r2reg")
            },
        }
    return {
        "windows": len(cases),
        **{
            k: summarize(lines(cases[k][0] / "native"))
            for k in ("c3native", "c6native")
        },
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "path",
        type=Path,
        help="JSONL trace, or package 13, 14 or 15 private evidence directory",
    )
    p = parser.parse_args().path
    print(json.dumps(verify(p) if p.is_dir() else summarize(lines(p)), indent=2))
