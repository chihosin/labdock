"""Check the S3 service journal against a separate post-release CDC capture."""

import argparse
import itertools
import json
import re
import struct
from pathlib import Path

from gates import require


def check_liveness(inside, outside):
    require(len(inside) == 3 and len(outside) == 32, "missing S3 observations")
    rows = [*inside, *struct.iter_unpack("<4I", outside)]
    for row in rows:
        require(
            len(row) == 4
            and row[0] == 0x5333524D
            and all(type(n) is int and 0 <= n < 2**32 for n in row),
            "invalid S3 heartbeat",
        )
    for a, b in itertools.pairwise(rows):
        require(
            b[1] == a[1] + 1 and a[2] != b[2] and a[3] != b[3],
            "stale core or counter discontinuity",
        )
    return rows[0][1], rows[-1][1]


def check_main_loop(stops):
    # Exact fixture disassembly. ENTRY rotates the window until RETW.N.
    pcs = (
        0x420003A9,
        0x420003AC,
        0x420003AE,
        0x420003B1,
        0x40374ABC,
        0x40374ABF,
        0x40374AC1,
        0x420003B4,
        0x420003B7,
        0x420003BA,
        0x420003BC,
        0x420003BF,
        0x420003C1,
    )
    require(len(stops) == len(pcs) + 1, "incomplete main loop")
    first = pcs.index(stops[0][0])
    for i, (pc, sp, base) in enumerate(stops):
        require(pc == pcs[(first + i) % len(pcs)], "wrong instruction")
        rotated = pc in (0x40374ABF, 0x40374AC1)
        require(
            (sp, base) == ((0x3FC904F0, 6) if rotated else (0x3FC90510, 4)),
            "wrong stack or window",
        )


def check_gdb(output, before, after, steps):
    require(
        "Cannot access memory" not in output
        and output.rstrip().endswith("(Remote target) detached]"),
        "GDB error or missing detach",
    )
    fields = re.findall(r"^\$(\d+) = (0x[\da-f]+|\d+)$", output, re.MULTILINE)
    require(
        [int(n) for n, _ in fields] == list(range(1, 5 + 3 * steps)),
        "missing GDB registers",
    )
    values = [int(v, 0) for _, v in fields]
    require(values.pop(2) == before["prid"], "GDB PRID")
    stops = list(zip(*[iter(values)] * 3, strict=True))
    for seq, state in [(0, before), (-1, after)]:
        require(
            stops[seq] == (state["pc"], state["sp"], state["windowbase"]),
            "GDB registers disagree with receipt",
        )
    require(all(a[0] != b[0] for a, b in itertools.pairwise(stops)), "stale GDB PC")
    if before["prid"] == 0xCDCD and steps == 13:
        check_main_loop(stops)


def check_session(window, result, steps):
    data = result["data"]
    require(data["steps"] == steps and data["abandoned"] is False, "incomplete session")
    if (window / "gdb").exists():
        check_gdb((window / "gdb").read_text(), data["before"], data["after"], steps)
        return
    events = [json.loads(line) for line in (window / "native").read_text().splitlines()]
    require(
        events.pop() == result and len(events) == steps + 1, "native session incomplete"
    )
    require(len({e["nonce"] for e in events}) == len(events), "repeated nonce")
    for i, e in enumerate(events):
        require(
            e["event"] == "stopped"
            and e["stop"] == i + 1
            and e["steps"] == steps
            and e["grant"] == result["grant"]
            and e["instance_id"] == result["instance_id"]
            and e["core"] == data["core"]
            and e["prid"] == data["before"]["prid"]
            and e["watch"] == data["before"]["watch"]
            and (not i or (e["cause"] == 1 and e["pc"] != events[i - 1]["pc"])),
            "native stop mismatch",
        )
    for seq, name in [(0, "before"), (-1, "after")]:
        require(
            data[name].items() <= events[seq].items(),
            "native registers disagree with receipt",
        )


def verify(window, observer):
    def load(folder, name):
        return json.loads((folder / name).read_text())

    manifest = load(window, "manifest")
    post = load(observer, "manifest")
    require(
        manifest["sel"] == post["sel"]
        and manifest["arm"] == post["arm"]
        and window != observer
        and manifest["grant"] != post["grant"],
        "changed device or binary",
    )
    result = load(window, "result")
    logs = (window / "log").read_text().splitlines()
    require(
        logs[-2:] == ["released", "clean"] and result == json.loads(logs[-3]),
        "no matching journal",
    )
    require(
        (observer / "log").read_text().endswith("released\nclean\n"),
        "observer not released",
    )
    grant = manifest["action"]
    core = grant["core"]
    operation = grant["type"].removeprefix("s3_")
    require(
        core in (0, 1)
        and operation in ("step", "snapshot", "session")
        and result["action"] == operation
        and result["grant"] == manifest["grant"]
        and result["released"] is True,
        "wrong action",
    )
    data = result["data"]
    require(
        data["core"] == core
        and data["running"] is True
        and data["restored_dcr"] == 0x600000,
        "unconfirmed exit",
    )
    before = data["before"]
    require(before["cause"] == 32, "unexpected initial stop")
    count = data.get("steps", int(data["step"]))
    require(
        0 <= count <= grant.get("steps", 1)
        and (operation == "session" or count == int(operation == "step")),
        "step count",
    )
    for state in [before] + ([data["after"]] if count else []):
        require(
            state["core"] == core and state["prid"] == [0xCDCD, 0xABAB][core],
            "wrong CPU",
        )
        require(
            len(state["registers"]) == 16
            and state["registers"][1] == state["sp"]
            and state["windowbase"] in range(16),
            "bad register window",
        )
        require(
            state["watch"] == before["watch"] and len(state["watch"]) == 4,
            "watchdog mismatch",
        )
    if count:
        require(data["after"]["cause"] == 1, "unexpected step cause")
    if operation == "session":
        check_session(window, result, grant["steps"])
    interval = check_liveness(data["heartbeats"], (observer / "serial").read_bytes())
    return {
        "core": core,
        "steps": count,
        "sequence": interval,
        "watch": before["watch"],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("window", type=Path)
    parser.add_argument("observer", type=Path)
    args = parser.parse_args()
    print(json.dumps(verify(args.window, args.observer)))
