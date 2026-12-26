"""Checks on raw observations. A partial check never grants a hardware pass."""

import hashlib
import json
import math
import re
import statistics


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def fingerprint(payload, expected):
    require(
        digest(json.dumps(payload, sort_keys=True).encode()) == expected,
        "canonical task bytes changed",
    )


def frame(wire):
    n = int.from_bytes(wire[:4], "big")
    require(0 < n <= 262144 and len(wire) == n + 4, "frame length")
    value = json.loads(wire[4:].decode())
    require(
        isinstance(value, dict) and type(value.get("v")) is int and value["v"] == 1,
        "version",
    )
    return value


def stats(values):
    ordered = sorted(values)
    require(
        ordered and all(type(v) in (float, int) and math.isfinite(v) for v in ordered),
        "invalid samples",
    )
    return {
        "count": len(values),
        "min": ordered[0],
        "max": ordered[-1],
        **{
            f"p{p}": ordered[math.ceil(len(values) * p / 100) - 1] for p in (50, 95, 99)
        },
    }


def placement(samples):
    groups = {(m, d): [] for m in ("uart", "bridge", "grouped") for d in (0, 10, 40)}
    seen = set()
    for s in samples:
        key = s["mode"], s["delay"]
        i = s["index"]
        require(
            key in groups and (key, i) not in seen and i in range(9), "sample scope"
        )
        seen.add((key, i))
        require(s["value"] == i + 1, "corrupt echo or wrong step")
        require(s["end"] > s["start"], "timing inversion")
        require(
            s["waves"] > 0 and (key[0] == "bridge" or s["waves"] == 1),
            "wrong exchange count",
        )
        groups[key].append((s["end"] - s["start"]) / 1e6)
    require(len(seen) == 81, "incomplete placement")
    require(stats(groups["grouped", 40])["p50"] < 100, "grouped median")
    return {f"{m}-{d}": stats(v) for (m, d), v in groups.items()}


def match(case, result):
    for key in ("case", "run", "profile", "fixture", "scope", "digest", "instance"):
        require(case.get(key) and case[key] == result.get(key), f"mismatched {key}")


def freeze(reference):
    op = reference["operation"]
    require(
        reference["source"] == "independent"
        and op in {"ram", "registers", "step", "gdb", "attach", "detach"},
        "invalid control",
    )
    runs = reference["samples"]
    require(len(runs) == 5, "five controls required")
    gdb = op in ("gdb", "attach", "detach")
    pooled = op in ("attach", "detach")
    count = 4 if pooled else 100 if gdb or op == "ram" else 1000
    values, waves, times = [], [], []
    for run in runs:
        ms = run["ms"]
        require(len(ms) == count and stats(ms)["min"] > 0, "control timings")
        times.extend(ms)
        if gdb:
            require(
                len(run["waves"]) == count
                and all(type(w) is int and w > 0 for w in run["waves"]),
                "wave counts",
            )
            waves.extend(run["waves"])
        if op == "ram":
            require(run["verified_bytes"] == 65536 * count, "incomplete read")
            values.append(run["verified_bytes"] * 1000 / sum(ms))
        else:
            values.append(stats(ms)["p95"])
    limit = dict(
        profile=reference["profile"],
        operation=op,
        control=digest(json.dumps(reference, sort_keys=True).encode()),
    )
    if op == "ram":
        return limit | {"B/s": math.ceil(statistics.median(values) * 85 / 100)}
    base = stats(times)["p95"] if pooled else statistics.median(values)
    return limit | {
        "ms": math.ceil(base * (110 if gdb else 115) / 100),
        "waves": max(waves, default=None),
    }


def compare(limits, reference, profile, raw, waves=None):
    require(
        limits == freeze(reference) and limits["profile"] == profile, "unfrozen limit"
    )
    require(math.isfinite(raw) and raw > 0, "invalid measurement")
    if "B/s" in limits:
        require(raw >= limits["B/s"], "RAM rate")
    else:
        require(raw <= limits["ms"], "raw p95")
        if limits["waves"] is not None:
            require(
                type(waves) is int and 0 < waves <= limits["waves"], "extra RSP waves"
            )


def soak(rows):
    require(len(rows) == 72 * 60, "incomplete soak")
    for minute, row in enumerate(rows):
        require(row["minute"] == minute and row["reads"] == 1, "missing sample")
        require(len(row["uarts"]) == 4, "missing UART")
        for stream in row["uarts"]:
            require(
                stream["errors"] == 0
                and all(
                    type(stream[k]) is int and stream[k] >= 87552 * 60
                    for k in ("rx", "tx")
                ),
                "UART rate or integrity failure",
            )
        require(
            0 < row["rss"] <= 64 * 1024**2 and 0 <= row["cpu"] <= 100, "resource limit"
        )
        for k in ("disconnects", "missed", "errors"):
            require(row[k] == 0, k)
    medians = [
        statistics.median(r["rss"] for r in rows[i : i + 60])
        for i in range(0, len(rows), 60)
    ]
    require(medians[-1] - medians[0] <= 2 * 1024**2, "RSS growth")
    require(
        not all(b > a for a, b in zip(medians[-6:], medians[-5:])),
        "steady RSS increase",
    )
    for key in ("workers", "fd"):
        require(max(r[key] for r in rows[-60:]) <= max(r[key] for r in rows[:60]), key)
    return medians


def handoff(state):
    require(
        state["frozen"] is True and state["complete_owners"] is True, "admission open"
    )
    for k in ("workers", "active", "uploads", "pending"):
        require(type(state[k]) is int and state[k] == 0, k)

    instance = state["instance"]
    require(isinstance(instance, str) and instance.strip(), "missing instance")

    def index(rows):
        values = {}
        for row in rows:
            require(row["instance"] == instance, "instance changed")
            uid = row["task_id"]
            require(
                all(
                    isinstance(v, str) and v.strip()
                    for v in (uid, row["endpoint"], row["fingerprint"])
                )
                and uid not in values,
                "missing or duplicate task",
            )
            values[uid] = row
        return values

    retained, receipts, archives = (
        index(state[k]) for k in ("retained", "receipts", "archives")
    )
    require(retained.keys() == receipts.keys() == archives.keys(), "incomplete archive")
    for uid, archive in archives.items():
        outcome = archive["state"]
        require(outcome in ("succeeded", "failed"), "unresolved outcome")
        for row in (receipts[uid], retained[uid]):
            require(
                all(row[k] == archive[k] for k in ("endpoint", "fingerprint")),
                "task changed",
            )
        require(retained[uid].get("state") == outcome, "retained result conflict")
        require(
            receipts[uid].get("state")
            in (None, "prepared", "uploading", "accepted", "running", outcome),
            "receipt result conflict",
        )


def campaign(rows, digest_expected, required):
    def sha256(value):
        return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value)

    require(required and sha256(digest_expected), "missing campaign inputs")
    observed = set()
    for row in rows:
        require(
            row["digest"] == digest_expected and row["status"] == "pass",
            "changed or failed run",
        )
        require(
            row["process_count"] == row["sampled_count"] > 0
            and row["unresolved_peaks"] == 0
            and row["errors"] == 0,
            "incomplete counters",
        )
        require(
            row["profile"] in ("D", "L") and row["physical"] is True,
            "synthetic evidence",
        )
        if row["profile"] == "D":
            route = row["route"]
            require(
                len(route) >= 2 and all(r["kind"] == "direct" for r in route), "route"
            )
            require(
                route[0]["s"] <= 0
                and route[-1]["s"] >= row["duration_s"]
                and all(0 < b["s"] - a["s"] <= 30 for a, b in zip(route, route[1:])),
                "route gaps",
            )
        if row["case"] in ("B01A", "B05", "B06", "B07", "B08"):
            require(
                row["approved_limit"]
                and sha256(row.get("reference_sha256"))
                and row["reference_sha256"] != digest_expected,
                "missing independent control",
            )
        observed.add((row["case"], row["fixture"], row["profile"]))
    require(set(required) <= observed, "missing coverage")


def paired_ms(rows, hardware=False):
    seen = set()
    samples = []
    for r in rows:
        require(r["id"] == r["echo_id"] and r["id"] not in seen, "invalid pairing")
        seen.add(r["id"])
        require(
            r["elapsed_ms"] > 0 and r["echo_ms"] > 0 and r["errors"] == 0,
            "missing or failed sample",
        )
        control = r["physical_ms"] if hardware else r["backend_ms"]
        require(control >= 0, "negative duration")
        samples.append(r["elapsed_ms"] - r["echo_ms"] - control)
    return stats(samples)


def contracts(rows, observed):
    expected = []
    for row in rows:
        fields = row.split("\t")
        require(len(fields) == 5 and all(fields), "incomplete legacy disposition")
        expected.append(fields[0])
    require(
        expected
        and len(expected) == len(set(expected))
        and sorted(expected) == sorted(observed),
        "legacy cases changed",
    )
