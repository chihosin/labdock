import argparse
import asyncio
import json
import os
import platform
import subprocess
import sys
import tempfile
import traceback
from datetime import datetime, timezone
from pathlib import Path

from export import REV
from gates import digest, frame, match, placement, require, stats

ROOT = Path(__file__).resolve().parents[2]


def now():
    return datetime.now(timezone.utc).isoformat()


def load(path):
    return json.loads(path.read_text())


def check_vectors():
    import reference

    expected = load(ROOT / "tests/vectors/v1/contracts.json")
    require(expected == reference.vectors(), "SDK vector drift")
    for wire in expected["valid"]:
        frame(bytes.fromhex(wire))
    for wire in expected["invalid"]:
        try:
            frame(bytes.fromhex(wire))
        except ValueError:
            continue
        raise ValueError("accepted invalid frame")


def b00(data):
    require(data["suites"] == [151, 4], "missing tests")
    require(len(data["controls"]) == 9 and data["cold"], "missing startup rows")
    for s in data["samples"]:
        if s["mode"] != "uart":
            require(s["requests"] > 0, "missing RSP traffic")
    return placement(data["samples"]) | {
        name: stats([row[name] for row in data["controls"]])
        for name in ("loaded", "cold", "upload", "poll")
    }


def measure(args, out):
    if args.relay:
        require(
            args.case == "B03" and args.profile == "S" and not args.window,
            "relay requires B03 S",
        )
    if args.profile != "S":
        if not args.case_file or not args.evidence:
            raise FileNotFoundError("requires private case and Pi record")
        case, record = load(args.case_file), load(args.evidence)
        match(case, record)
        require(
            case["case"] == args.case and case["profile"] == args.profile,
            "wrong case or profile",
        )
        raise FileNotFoundError("physical row validator pending, no qualification")
    if args.endpoint or args.case_file or args.evidence:
        raise ValueError("S uses local fixtures only")
    if args.case == "B00":
        import reference

        reference.pinned()
        check_vectors()
        tests = reference.suites(out)
        return asyncio.run(reference.run(out)) | dict(suites=tests)
    if not args.binary or not args.binary.is_file():
        raise FileNotFoundError("missing development binary")
    import scenarios

    if args.relay:
        import reference
        import relay

        reference.pinned()

        async def execute():
            async with asyncio.timeout(150):
                return await relay.exercise(args.binary.resolve(), out)

        return asyncio.run(execute())
    return scenarios.run(args.case, args.binary.resolve(), out, args.window)


def report(out):
    record = load(out / "record.json")
    if "raw_sha256" in record:
        raw = (out / "raw.json").read_bytes()
        require(digest(raw) == record["raw_sha256"], "corrupt evidence")
        data = json.loads(raw)
        if record["case"] != "B00":
            require(
                record["status"] == data["status"]
                and record["summary"] == data["summary"],
                "altered result",
            )
    if record["status"] == "pass":
        require(
            "raw_sha256" in record
            and record["profile"] == "S"
            and record["case"] == "B00",
            "unqualified row",
        )
        require(b00(data) == record["summary"], "summary mismatch")
    print(json.dumps(record, indent=2))
    return {"pass": 0, "fail": 1, "blocked": 2}[record["status"]]


def main():
    parser = argparse.ArgumentParser()
    sub = parser.add_subparsers(required=True, dest="op")
    check = sub.add_parser("check")
    check.add_argument(
        "--case", required=True, choices=[f"B{i:02}" for i in range(13)] + ["B01A"]
    )
    check.add_argument("--profile", required=True, choices=list("SLDR"))
    check.add_argument("--out", type=Path, required=True)
    check.add_argument("--endpoint")
    check.add_argument("--relay", action="store_true")
    check.add_argument("--window", type=int, choices=[0, 60], default=0)
    for key in ("case-file", "evidence", "binary"):
        check.add_argument("--" + key, type=Path)
    sub.add_parser("report").add_argument("--input", type=Path, required=True)
    args = parser.parse_args()
    if args.op == "report":
        return report(args.input)
    os.umask(0o077)
    base = args.out.resolve()
    require(
        not base.is_relative_to(ROOT) or base.is_relative_to(ROOT / ".runs"),
        "use private output",
    )
    base.mkdir(parents=True, exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix=args.case + "-", dir=base))
    print(out, flush=True)
    record = dict(
        case=args.case,
        profile=args.profile,
        run=out.name,
        started=now(),
        python=platform.python_version(),
        host=platform.system() + "-" + platform.machine(),
        sdk=REV,
        command=sys.argv[1:],
        status="blocked",
    )

    def git(*args):
        return subprocess.run(
            ["git", "-C", str(ROOT), *args], text=True, capture_output=True, check=False
        ).stdout.strip()

    record["revision"] = git("rev-parse", "--verify", "HEAD") or "new"
    record["dirty"] = bool(git("status", "--porcelain"))
    sources = sorted(
        p
        for folder in ("src", "tools/lab", "tests")
        for p in (ROOT / folder).rglob("*")
        if p.suffix in (".py", ".rs", ".ld", ".S", ".json")
    )
    record["source_digest"] = digest(
        json.dumps(
            {
                str(p.relative_to(ROOT)): digest(p.read_bytes())
                for p in [ROOT / "Cargo.toml", ROOT / ".cargo/config.toml", *sources]
            },
            sort_keys=True,
        ).encode()
    )
    for key, path in [("binary", args.binary), ("lock", ROOT / "Cargo.lock")]:
        if path and path.is_file():
            record[key] = digest(path.read_bytes())
    try:
        raw = measure(args, out)
        data = json.dumps(raw, allow_nan=False).encode()
        (out / "raw.json").write_bytes(data)
        record["raw_sha256"] = digest(data)
        record["summary"] = b00(raw) if args.case == "B00" else raw["summary"]
        record["status"] = "pass" if args.case == "B00" else raw["status"]
    except (FileNotFoundError, ImportError, KeyError) as exc:
        record["reason"] = str(exc) or type(exc).__name__
        (out / "failure.log").write_text(traceback.format_exc())
    except Exception as exc:
        record.update(status="fail", reason=str(exc) or type(exc).__name__)
        (out / "failure.log").write_text(traceback.format_exc())
    record["ended"] = now()
    (out / "record.json").write_text(json.dumps(record, indent=2))
    return report(out)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, ValueError, KeyError, TypeError) as exc:
        print(exc, file=sys.stderr)
        sys.exit(2)
