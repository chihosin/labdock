"""Serial, offline functional checks. Never infer a hardware pass."""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

from gates import digest, require

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "packaging"))
import bundle


def validate_tests(log, expected):
    counts = re.findall(r"^Ran (\d+) tests? in ", log, re.MULTILINE)
    require(
        counts == [str(expected)] and log.strip().endswith("\nOK"),
        "missing, failed or skipped tests",
    )


def validate_rust(log):
    counts = re.findall(
        r"^test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out",
        log,
        re.MULTILINE,
    )
    require(
        counts
        and sum(int(row[0]) for row in counts) > 0
        and all(int(n) == 0 for row in counts for n in row[1:]),
        "missing or skipped Rust tests",
    )


def discovery_count(path, env=None, pattern="test*.py"):
    # Match unittest's handling of inherited test methods in a fresh interpreter.
    script = r"""
import sys, unittest
loader = unittest.TestLoader()
suite = loader.discover(sys.argv[1], pattern=sys.argv[2])
if loader.errors:
    sys.exit("\n".join(loader.errors))
print(suite.countTestCases())
"""
    result = subprocess.run(
        [sys.executable, "-c", script, path, pattern],
        env=env,
        check=False,
        capture_output=True,
        text=True,
    )
    require(result.returncode == 0, result.stderr)
    count = int(result.stdout)
    require(count > 0, "empty suite")
    return count


def release_inputs(manifest, source, lock):
    require(
        manifest["source_sha256"] == source and manifest["lock_sha256"] == lock,
        "package inputs changed",
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--name", required=True)
    parser.add_argument(
        "--reference",
        action="store_true",
        help="optional historical comparisons with the Python SDK, UI and west (requires REF and PROTO)",
    )
    parser.add_argument(
        "--image",
        type=Path,
        help="optional approved BIN for the disconnected Docker test",
    )
    args = parser.parse_args()
    require(
        Path.cwd() == ROOT
        and args.name not in ("", ".", "..")
        and Path(args.name).name == args.name,
        "run at the repository root with a package name",
    )
    package = ROOT / "target" / args.name
    bundle.verify(package)
    manifest = json.loads((package / "manifest.json").read_text())
    release_inputs(
        manifest, bundle.source_hash(), digest(Path("Cargo.lock").read_bytes())
    )
    for target, filename in [
        (bundle.LINUX, "linux-arm64/labdock"),
        (bundle.MAC, "macos-arm64/labdock"),
    ]:
        require(
            digest((package / filename).read_bytes()) == manifest[target]["sha256"],
            "binary changed",
        )
    os.umask(0o077)
    (ROOT / ".runs").mkdir(exist_ok=True)
    output = Path(tempfile.mkdtemp(prefix="functional-", dir=ROOT / ".runs"))
    print(output, flush=True)
    record = {
        "package": args.name,
        "sha256sums": digest((package / "SHA256SUMS").read_bytes()),
        "status": "incomplete",
        "hardware": "not run",
        "historical_reference_requested": args.reference,
        "checks": {},
    }
    env = os.environ | {
        # Offline tests must never inherit a paired default workstation.
        "XDG_STATE_HOME": str(output / "client-state"),
        "CARGO_NET_OFFLINE": "true",
        "PYTHONDONTWRITEBYTECODE": "1",
        "LABDOCK_BIN": str(package / "macos-arm64/labdock"),
        "LABDOCK_ARM_BIN": str(package / "linux-arm64/labdock"),
    }

    def check(name, *cmd, expected=None):
        path = output / (name + ".log")
        record["checks"][name] = "incomplete"
        with path.open("xb") as log:
            subprocess.run(
                cmd, env=env, check=True, stdout=log, stderr=subprocess.STDOUT
            )
        if name in ("rust", "driver"):
            validate_rust(path.read_text())
        if expected is not None:
            validate_tests(path.read_text(), expected)
        record["checks"][name] = {
            "status": "local verified",
            "log_sha256": digest(path.read_bytes()),
        }
        print(name, "ok", flush=True)

    try:
        if args.reference:
            from reference import pinned
            from run import check_vectors

            pinned()
            check_vectors()
            record["checks"]["pinned_vectors"] = "local verified"
            check(
                "reference",
                sys.executable,
                "-c",
                "import sys; from pathlib import Path; sys.path.insert(0,'tools/lab'); "
                "import reference; reference.pinned(); print(reference.suites(Path(sys.argv[1])))",
                str(output),
            )
        check(
            "rust",
            "cargo",
            "test",
            "--workspace",
            "--offline",
            "--locked",
            "--",
            "--test-threads=1",
        )
        check(
            "driver",
            "cargo",
            "test",
            "--example",
            "c6",
            "--offline",
            "--locked",
            "--",
            "--test-threads=1",
        )
        suites = [
            ("lab", "tools/lab", "test*.py"),
            ("package", "packaging", "test*.py"),
            ("interop", "tests/interop", "test*.py"),
        ]
        if args.reference:
            suites.append(("legacy_clients", "tests/interop", "reference_*.py"))
        for name, path, pattern in suites:
            count = discovery_count(path, env, pattern)
            check(
                name,
                sys.executable,
                "-m",
                "unittest",
                "discover",
                "-s",
                path,
                "-p",
                pattern,
                expected=count,
            )
        check("linux", "sh", "tools/lab/linux-service.sh")
        check("linux_tui", "sh", "tools/lab/linux-tui.sh")
        check("termios", "sh", "tools/lab/linux-pty.sh")
        if args.image:
            check(
                "program",
                "sh",
                "tools/lab/linux-program.sh",
                str(args.image.resolve(strict=True)),
            )
        else:
            record["checks"]["program"] = "not run"
        bundle.verify(package)
        release_inputs(
            manifest, bundle.source_hash(), digest(Path("Cargo.lock").read_bytes())
        )
        require(
            record["sha256sums"] == digest((package / "SHA256SUMS").read_bytes()),
            "package changed during run",
        )
        record["status"] = "local verified" if args.image else "partial"
    finally:
        (output / "record.json").write_text(json.dumps(record, indent=2) + "\n")
    print(record["status"], "hardware not run")


if __name__ == "__main__":
    main()
