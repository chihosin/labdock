"""Verify the R2 single-use session using private, local evidence only."""

import argparse
import json
from pathlib import Path
from uuid import UUID

from gates import digest, require
from router import local


def analyze(obs):
    reset = obs["operation"] == "r2-system-reset"
    require(
        (reset or obs["operation"] == "r2-ficr")
        and obs["system_reset"] is reset
        and obs["reset_seen"] is reset
        and obs["dpidr"] == 0x6BA02477
        and (
            obs["targetid"] == 0x289
            or (not reset and obs["targetid"] in (0x001C0289, 0x201C0289))
        )
        and obs["ap_idr"] == 0x84770001
        and obs["part"] == 0x54B15
        and obs["variant"] not in (0, 0xFFFFFFFF, 0x41414142)
        and obs["ram_kib"] == 256
        and obs["rram_kib"] == 1524
        and obs["cpuid"] & 0xFF0FFFF0 == 0x410FD210,
        "unexpected chip or operation",
    )
    if "initial_ctrl" in obs or "final_ctrl" in obs:
        require(
            (obs["initial_ctrl"] | obs["final_ctrl"]) & 0xFC0000B3 == 0,
            "power readback",
        )
    w = obs["watch_before"]
    require(
        obs["disconnected"] is True
        and obs["power_released"] is True
        and obs["running"] is True
        and (obs["entry"] | obs["exit"]) & 0xA0003 == 0
        and obs["exit"] & (1 << 25) == 0
        and len(w) == 4
        and w == obs["watch_after"]
        and all(type(x) is int and 0 <= x <= 0xFFFFFFFF for x in w)
        and (reset or obs["cause_before"] == obs["cause_after"]),
        "unconfirmed exit or watchdog change",
    )
    before, after = obs["before"], obs["after"]
    require(
        before["initial_baud_code"] == after["initial_baud_code"]
        and before["operation"] == after["operation"] == "r2-echo",
        "UART session mismatch",
    )
    if reset:
        require(
            w[0] == w[2] == 0
            and obs["cpuid"] == 0x411FD210
            and obs["variant"] == 0x41414330
            and obs["termios_restored"] is True
            and obs["dtr_rts_during_open"] == 6
            and obs["initial_baud_code"] == before["initial_baud_code"]
            and type(obs["startup_marker"]) is bool
            and (not obs["startup_marker"] or obs["bytes_observed"] > 0),
            "invalid reset observation",
        )
    return dict(
        hardware_qualified=False,
        operation=obs["operation"],
        part=hex(obs["part"]),
        variant=hex(obs["variant"]),
        cpuid=hex(obs["cpuid"]),
        watchdogs=w,
        reset_reasons=[obs["cause_before"], obs["cause_after"]],
        uart_boot_banner=obs.get("startup_marker"),
        echo_ms=[local(row)["ms"] for row in (before, after)],
    )


def report(root, receipts):
    raw = (root / "case.json").read_bytes()
    case = json.loads(raw)
    manifest = json.loads((root / "manifest.json").read_bytes())
    row = json.loads((root / "report.json").read_bytes())
    run = case["run"]

    require(str(UUID(run)) == run and UUID(run).int != 0, "invalid run")
    request = json.loads((receipts / f"{run}.request").read_bytes())
    require(
        row == json.loads((receipts / f"{run}.json").read_bytes())
        and all(row[key] == case[key] for key in ("run", "case", "profile", "digest"))
        and request["run"] == run
        and request["case_sha256"] == digest(raw) == manifest["case.json"]
        and request["operation"] == case["fixture"] == row["observation"]["operation"]
        and row["case"] == "B01A"
        and row["profile"] == "L"
        and row["hardware_qualified"] is False
        and row["digest"] == manifest["remote"],
        "incident or receipt mismatch",
    )
    return analyze(row["observation"])


def compare_exit(first, reset, second, post):
    analyze(reset)
    analyze(post)
    require(
        first["run"] != second["run"]
        and first["selection"] == second["selection"]
        and reset["operation"] == "r2-system-reset"
        and post["operation"] == "r2-ficr"
        and all(
            reset[k] == post[k]
            for k in (
                "dpidr",
                "ap_idr",
                "cpuid",
                "variant",
                "part",
                "ram_kib",
                "rram_kib",
            )
        )
        and reset["watch_after"] == post["watch_before"]
        and reset["cause_after"] == post["cause_before"]
        and "initial_ctrl" in post
        and "final_ctrl" in post,
        "unmatched reset and later observation",
    )
    return dict(
        matching_exit=True,
        hardware_qualified=False,
        ctrl_stat=[hex(post[k]) for k in ("initial_ctrl", "final_ctrl")],
        sreq_transition=not (reset["cause_before"] & 64)
        and bool(reset["cause_after"] & 64),
        uart_boot_banner=reset["startup_marker"],
    )


def paired(first, second, receipts):
    result = report(first, receipts)
    result["post"] = report(second, receipts)

    def pair(root):
        return (
            json.loads((root / "case.json").read_bytes()),
            json.loads((root / "report.json").read_bytes())["observation"],
        )

    result["exit"] = compare_exit(*pair(first), *pair(second))
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--receipts", type=Path, required=True)
    parser.add_argument("--post", type=Path)
    args = parser.parse_args()
    result = (
        paired(args.root, args.post, args.receipts)
        if args.post
        else report(args.root, args.receipts)
    )
    print(json.dumps(result, indent=2))
