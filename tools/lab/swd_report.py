"""Validate paired DPIDR trials and surrounding SMP echoes without USB access."""

import argparse
import json
from pathlib import Path

from gates import digest, require, stats
from router import local


def compare(observation):
    rows = observation["trials"]
    require(
        observation["operation"] == "r2-swd-id"
        and observation["dpidr"] == 0x6BA02477
        and observation["requested_hz"] == 4000000
        and observation["reads_per_trial"] == 8
        and observation["disconnected"] is True,
        "wrong operation or unknown exit",
    )
    require(
        [row["packets"] for row in rows] == [8, 1, 1, 8] * 8
        and all(type(row["ns"]) is int and row["ns"] > 0 for row in rows),
        "incomplete or unmatched trials",
    )
    single, grouped = ([r["ns"] for r in rows if r["packets"] == n] for n in [8, 1])
    wins = sum(b < a for a, b in zip(single, grouped, strict=True))
    a = stats(single)["p50"]
    b = stats(grouped)["p50"]
    return dict(
        eight_packets_us=stats([n / 1000 for n in single]),
        one_packet_us=stats([n / 1000 for n in grouped]),
        median_reduction_pct=100 * (a - b) / a,
        retain_for_study=wins >= 12 and b * 10 < a * 9,
        faster_pairs=wins,
        aggregate_ratio=sum(single) / sum(grouped),
    )


def pin_samples(observation):
    samples = observation["samples"]
    require(
        observation["operation"] == "r2-pins"
        and observation["dpidr"] == 0x6BA02477
        and observation["targetid"] in (0x289, 0x201C0289)
        and (observation.get("initial_ctrl", 0) & 0xFC0000B3) == 0
        and observation["disconnected"] is True
        and len(samples) == 8
        and all(type(v) is int and 0 <= v <= 255 for v in samples),
        "missing or invalid SWJ pin samples",
    )
    return dict(high_count=sum(v >> 7 for v in samples), samples=samples)


def pin_evidence(observation):
    require(
        observation["operation"] == "r2-pin-reset"
        and observation["dpidr"] == 0x6BA02477
        and observation["targetid"] == 0x00000289
        and observation["pin_levels"] == [1, 0, 1]
        and observation["disconnected"] is True
        and observation["termios_restored"] is True
        and observation["dtr_rts_during_open"] == 6
        and type(observation["startup_marker"]) is bool
        and (not observation["startup_marker"] or observation["bytes_observed"] > 0),
        "unconfirmed pin or terminal exit",
    )
    return dict(
        boot_observed=observation["startup_marker"],
        targetid=hex(observation["targetid"]),
    )


def report(root, c6=None):
    outputs = []
    selection = None
    runs = set()
    manifest = json.loads((root / "manifest.json").read_text())
    names = ["before", "swd", "after"]
    require(
        ("tdo.json" in manifest) == (c6 is not None),
        "C6 manifest and selection must be paired",
    )
    if c6 is not None:
        names.append("tdo")
    for name in names:
        raw = (root / f"{name}.json").read_bytes()
        require(digest(raw) == manifest[name + ".json"], "wrong case bytes")
        case = json.loads(raw)
        if selection is None:
            selection = case["selection"]
        expected = c6 if name == "tdo" else selection
        require(
            expected == case["selection"] and len(expected["serial_sha256"]) == 64,
            "selection changed",
        )
        if name == "tdo":
            require(
                case["fixture"] == "esp-tdo"
                and c6["serial_sha256"] != selection["serial_sha256"],
                "wrong C6 case",
            )
        elif name == "swd":
            require(
                case["fixture"] in ("r2-swd-id", "r2-pin-reset", "r2-pins"),
                "wrong SWD case",
            )
        else:
            require(
                case["fixture"] == "r2-echo" and case["baud"] == 115200,
                "wrong serial case",
            )
        row = json.loads((root / f"run-{name}.json").read_text())
        require(
            all(row[k] == case[k] for k in ["run", "digest", "case", "profile"])
            and row["observation"]["operation"] == case["fixture"]
            and row["digest"] == manifest["remote"]
            and row["case"] == "B01A"
            and row["profile"] == "L"
            and row["hardware_qualified"] is False
            and row["run"] not in runs,
            "receipt mismatch",
        )
        runs.add(row["run"])
        outputs.append(row["observation"])
    before, swd, after, *extra = outputs
    require(
        before["initial_baud_code"] == after["initial_baud_code"],
        "line settings changed",
    )
    if swd["operation"] == "r2-pin-reset":
        require(
            swd["initial_baud_code"] == before["initial_baud_code"],
            "pin window baud mismatch",
        )
        result = pin_evidence(swd)
    elif swd["operation"] == "r2-pins":
        result = pin_samples(swd)
    else:
        result = compare(swd)
    data = dict(
        hardware_qualified=False,
        swd=result,
        echo_ms=[local(u)["ms"] for u in (before, after)],
    )
    if extra:
        data["tdo"] = local(extra[0])
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path)
    parser.add_argument("--c6-selection", type=Path)
    args = parser.parse_args()
    c6 = json.loads(args.c6_selection.read_bytes()) if args.c6_selection else None
    print(json.dumps(report(args.root, c6), indent=2))
