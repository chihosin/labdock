"""Check a private physical control window offline. Never access a device."""

import argparse
import hashlib
import json
from pathlib import Path
from uuid import UUID

from gates import require


def read(path):
    return json.loads(path.read_bytes())


def programming(directory, grant, request, result, family, changed=True):
    task = result["task"]
    uid = grant["grant"]
    receipt = read(directory / "receipts" / (uid + ".json"))
    action = grant["action"]
    require(
        request["operation"] == "program"
        and request["serial_sha256"] == grant["serial_sha256"]
        and request["fingerprint"] == task["fingerprint"] == receipt["fingerprint"]
        and request["instance_id"] == result["instance_id"] == receipt["instance_id"]
        and task["id"] == uid == receipt["task_id"]
        and task["state"] == receipt["state"] == "succeeded"
        and task["programmed"] is changed
        and ("programmed" not in receipt or receipt["programmed"] is changed)
        and (
            "verification" not in receipt
            or receipt["verification"] == task["verification"]
        )
        and receipt["options"] == task["options"]
        and task["fixture_only"] is False
        and receipt["managed_" + family] is True
        and action["type"] == family + "_program"
        and task["verification"] == {"r2": "rram_readback", "c6": "rom_md5"}[family]
        and task["options"]["target"] == {"r2": "nrf54l15", "c6": "esp32c6"}[family]
        and task["files"]
        == receipt["files"]
        == [
            dict(format="bin", **{k: action[k] for k in ["address", "size", "sha256"]})
        ],
        "unconfirmed programming receipt",
    )
    # Full uploads bind the ROM precondition only in the grant.
    if "previous_md5" in task["options"]:
        previous = task["options"]["previous_md5"]
        require(
            isinstance(previous, str) and previous == action.get("previous_md5"),
            "wrong preservation preimage",
        )
    return action


def debug(result, grant, action, stops, abandoned=False):
    data = result["data"]
    held = abandoned or action == "held_hold"
    reset = action.endswith("_reset")
    require(
        result["event"] == "debug_result"
        and result["action"] == action
        and result["grant"] == grant["grant"]
        and result["released"] is True
        and data["abandoned"] is abandoned
        and data["stops"] == stops
        and data["power_released"] is True
        and data["disconnected"] is True
        and data["final_ctrl"] & 0xFC0000B3 == 0
        and data["exit"]["system_reset"] is reset
        and data["exit"]["reset_seen"] is reset
        and data["exit"]["running"] is not held
        and (not held or data["held_verified"] is True)
        and data.get("entry_halted", False) == action.startswith("held_"),
        "unconfirmed debug exit",
    )


def verify(directory, kind):
    manifest = read(directory / "manifest.json")
    lines = (directory / "log").read_text().splitlines()
    require("clean" in lines and "reconcile" not in lines, "incomplete cleanup")
    single = kind in ("gdb", "interrupt")
    count = (
        1
        if single or kind in ("snapshot", "verify", "handoff")
        else 3
        if kind == "hold"
        else 2
    )
    ids, instances, boards = set(), set(), set()
    actions, registers = [], []
    for i in range(count):
        path = directory / ("grants.json" if single else f"grant{i}.json")
        ((board, grant),) = read(path).items()
        uid = str(UUID(grant["grant"]))
        prefix = "remote" if single else uid
        request = read(directory / (prefix + ".request"))
        result = read(directory / (prefix + (".result" if single else ".json")))
        require(
            request["case_sha256"]
            == manifest[path.name]
            == hashlib.sha256(path.read_bytes()).hexdigest()
            and request["run"] == uid,
            "wrong grant",
        )
        require(not list(directory.glob("*.pending")), "unresolved marker")
        ids.add(uid)
        instances.add(UUID(result["instance_id"]))
        boards.add((board, grant["serial_sha256"]))
        if kind in ("verify", "handoff"):
            if kind == "handoff":
                check = read(directory / "handoff.json")
                require(
                    all(
                        check[k] is True
                        for k in (
                            "connected",
                            "paused",
                            "gap",
                            "reconnected",
                            "clean_interrupt",
                        )
                    )
                    and result["task"]["controller"] == "lab-monitor",
                    "monitor handoff not confirmed",
                )
            programming(directory, grant, request, result, "c6", False)
            require(
                "previous_md5" in result["task"]["options"], "missing sector preimage"
            )
        elif kind in ("r2", "c6"):
            actions.append(programming(directory, grant, request, result, kind))
        elif kind == "snapshot":
            debug(result, grant, "session_reset", 2)
            checks = read(directory / "checks.json")
            require(
                all(
                    checks[k] is True
                    for k in ["code_match", "step", "ram_match", "post_echo"]
                )
                and checks["pc_after"] == 0x8DABC,
                "missing native snapshot evidence",
            )
        elif kind == "hold":
            debug(result, grant, ("session", "held_hold", "held_reset")[i], 1, i == 0)
            if i:
                frame, end = map(
                    json.loads, (directory / f"session{i}").read_text().splitlines()
                )
                require(
                    frame["grant"] == uid
                    and frame["stop"] == 1
                    and end == result
                    and frame["instance_id"] == result["instance_id"]
                    and len(frame["registers"]) == 17,
                    "wrong reentry",
                )
                registers.append(frame["registers"])
        else:
            debug(
                result,
                grant,
                *({"gdb": ("session", 3), "interrupt": ("session_reset", 2)}[kind]),
            )
            trace = (directory / "gdb").read_text()
            require(read(directory / "end") == result, "GDB result differs")
            require(
                "SIGINT" in trace
                if kind == "interrupt"
                else all(x in trace for x in ("breakpoint", "0x8dabc", "0x8dac0")),
                "missing GDB observations",
            )
    require(
        len(ids) == len(instances) == count and len(boards) == 1,
        "non-distinct sessions or wrong board",
    )
    if registers:
        require(registers[0] == registers[1], "halted state changed")
    if actions:
        a, b = actions
        require(
            a["sha256"] != b["sha256"]
            and a["size"] == b["size"]
            and a["address"] == b["address"],
            "wrong restoration range",
        )
        if kind == "r2":
            require(
                a["sha256"] == b["previous_sha256"]
                and b["sha256"]
                == a["previous_sha256"]
                == hashlib.sha256(b"\xff" * 16).hexdigest(),
                "wrong restoration bytes",
            )
    return {
        "kind": kind,
        "receipts": count,
        "binary": manifest["remote"],
        "status": "archive verified",
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "kind",
        choices=[
            "gdb",
            "interrupt",
            "hold",
            "snapshot",
            "verify",
            "handoff",
            "r2",
            "c6",
        ],
    )
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    print(json.dumps(verify(args.directory, args.kind)))
