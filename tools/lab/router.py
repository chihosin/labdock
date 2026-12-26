"""Recompute the paired OpenWrt cold diagnostic from private observations."""

import argparse
import json
from pathlib import Path

from gates import require, stats


def cold(pairs):
    require(len(pairs) == 5, "expected five paired transfers")
    rates = {"raw": [], "v2": [], "ratio": []}
    for pair in pairs:
        for mode, headers in [("raw", 0), ("v2", 22 * 16)]:
            row = pair[mode]
            require(
                row["verified_bytes"] == 1 << 20
                and row["wire_bytes"] == (1 << 20) + headers
                and row["elapsed_s"] > 0,
                "transfer accounting",
            )
            rates[mode].append(8 * (1 << 20) / row["elapsed_s"] / 1e6)
        rates["ratio"].append(rates["v2"][-1] / rates["raw"][-1])
    return {k: stats(v) for k, v in rates.items()}


def local(obs):
    mode = obs["operation"]
    if mode in ("r2-inspect", "r2-echo", "c6-listen"):
        require(obs["dtr_rts_during_open"] == 6, "unexpected line state")
    if mode == "r2-inspect":
        require(
            obs["stable"] is True
            and obs["canonical"] is True
            and obs["echo"] is True
            and obs["baud_code"] == 13,
            "unexpected terminal settings",
        )
        return {}
    if mode in ("r2-echo", "c6-listen"):
        require(obs["termios_restored"] is True, "unconfirmed restore")
    if mode == "c6-listen":
        require(obs["bytes"] > 0, "no input")
        return dict(received=obs["bytes"])
    if mode == "r2-echo":
        require(obs["baud"] == 115200, "unexpected baud")
    elif mode == "dap-info":
        require(
            obs["capabilities"] & 1
            and obs["packet_size"] == 64
            and obs["packet_count"] > 0,
            "unexpected probe",
        )
    elif mode == "esp-tdo":
        require(
            0 <= obs["tdo_high"] <= 100
            and obs["base_khz"] > 0
            and 0 < obs["div_min"] <= obs["div_max"],
            "unexpected TDO or descriptor",
        )
    else:
        raise ValueError("unknown operation")
    values = obs["ns"]
    require(
        len(values) == (20 if mode == "r2-echo" else 100)
        and all(type(n) is int and n > 0 for n in values),
        "invalid timing",
    )
    return dict(ms=stats([v / 1e6 for v in values]))


def report(root):
    raw = json.loads((root / "direct.json").read_text())
    require(
        (raw["case"], raw["profile"], raw["status"]) == ("B03", "D", "blocked")
        and raw["run"].endswith("-6"),
        "unexpected campaign",
    )
    out = dict(status="blocked", hardware_qualified=False, digest=raw["digest"])
    first = None
    for i, name in enumerate(
        ("r2-inspect", "r2-echo", "r2-inspect", "c6-listen", "dap-info", "esp-tdo")
    ):
        entry = json.loads((root / f"{i}-{name}.json").read_text())
        obs = entry["observation"]
        require(
            entry["run"] == raw["run"][:-1] + str(i)
            and entry["digest"] == raw["digest"]
            and entry["case"] == "B01A"
            and entry["profile"] == "L"
            and entry["hardware_qualified"] is False
            and obs["operation"] == name,
            "mixed evidence",
        )
        if i == 0:
            first = obs
        if i == 2:
            require(obs == first, "terminal state changed")
        out[name] = local(obs)
    routes = raw["route"]
    require(
        routes
        and routes[0]["time"] <= 0
        and routes[-1]["time"] >= raw["duration_s"] > 0
        and all(r["kind"] == "direct" for r in routes)
        and all(0 < b["time"] - a["time"] <= 30 for a, b in zip(routes, routes[1:])),
        "unverified route",
    )
    for size in ("16", "4096"):
        times = raw["latency_ms"][size]
        require(
            len(times) == 1020 and min(times) > 0, "incomplete latency observations"
        )
        out[size] = stats(times[20:])
    out["throughput"] = cold(raw["pairs"])
    return out


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    print(json.dumps(report(parser.parse_args().directory), indent=2))
