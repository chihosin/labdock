"""Verify the S3 MWDT0 fixture's independent serial capture and snapshot."""

import argparse
import itertools
import json
import struct
from pathlib import Path

from gates import require

SAMPLE = struct.Struct("<12I")
TG0WDT_SYS_RESET = 7


def check_watchdog(frames, report):
    require(len(frames) == 10, "incomplete watchdog window")
    rows = []
    for frame in frames:
        require(len(frame) == SAMPLE.size, "incomplete watchdog sample")
        row = SAMPLE.unpack(frame)
        require(row[0] == 0x33544457, "unexpected watchdog fixture")
        rows.append(row)
    before, armed, _, _, _, _, expired, _, reboot, _ = rows
    require(before[5] == 0 and before[6] >> 31 == 0, "watchdog already active")
    require(
        armed[6] == 0xE0038000 and armed[10:] == (40000 << 16, 4000),
        "unexpected MWDT0 action or timeout",
    )
    require(
        all(row[4] == before[4] and row[6:] == armed[6:] for row in rows[1:8])
        and all(row[5] == 1 for row in rows[1:6])
        and expired[5] == rows[7][5] == 0,
        "watchdog changed or feeding continued",
    )
    require(
        before[7:10] == armed[7:10]
        and reboot[1] == 1
        and reboot[4] == TG0WDT_SYS_RESET
        and reboot[5:] == before[5:]
        and reboot[4:] == rows[9][4:],
        "missing watchdog reset or failed restoration",
    )
    for boot in (rows[:8], rows[8:]):
        for left, right in itertools.pairwise(boot):
            require(
                right[1] == left[1] + 1 and right[2] != left[2] and right[3] != left[3],
                "sample gap or stalled core",
            )
    data = report.get("data", {})
    require(
        report.get("event") == "debug_result"
        and report.get("action") == "dual-snapshot"
        and report.get("released") is True
        and data.get("running") is True
        and data.get("steps") == [0, 0]
        and data.get("idcodes") == [0x120034E5] * 2
        and data.get("restored_dcr") == [0x600000] * 2
        and [
            (v.get("core"), v.get("prid"), v.get("cause"))
            for v in data.get("cores", [])
        ]
        == [(0, 0xCDCD, 32), (1, 0xABAB, 32)],
        "unconfirmed paired snapshot",
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("capture", type=Path)
    root = parser.parse_args().capture
    check_watchdog(
        [(root / f"{n}.bin").read_bytes() for n in range(1, 11)],
        json.loads((root / "report").read_bytes()),
    )
    print(
        "MWDT0 configuration, paired snapshot, reset cause and both counters verified"
    )
