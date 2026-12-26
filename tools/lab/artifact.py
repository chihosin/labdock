"""Inspect an unmodified release ELF and record its locked cargo inputs."""

import argparse
import hashlib
import json
import re
import subprocess
from pathlib import Path

from gates import require


def inspect(binary, elf):
    data = binary.read_bytes()
    require(data[:6] == b"\x7fELF\x02\x01" and data[18:20] == b"\xb7\0", "not ARM64 LE")
    require(len(data) <= 25 * 1024 * 1024, "artifact exceeds 25 MiB")
    require(
        not re.search(r"\b(INTERP|NEEDED)\b|\.symtab", elf),
        "dynamic dependency or unstripped",
    )
    require("LOAD" in elf and "AArch64" in elf, "incomplete ELF inspection")
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--readelf", default="readelf")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    target = "aarch64-unknown-linux-musl"
    binary = Path("target") / target / "release/labdock"
    out = args.out
    out.mkdir(mode=0o700)

    def capture(file, *cmd):
        result = subprocess.check_output(cmd, text=True)
        (out / file).write_text(result)
        return result

    elf = capture("elf.txt", args.readelf, "-hW", "-lW", "-dW", "-SW", binary)
    capture(
        "features.txt",
        "cargo",
        "tree",
        "--locked",
        "--target",
        target,
        "-e",
        "features",
    )
    packages = json.loads(
        subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--locked",
                "--format-version",
                "1",
                "--filter-platform",
                target,
            ]
        )
    )["packages"]
    (out / "licenses.tsv").write_text(
        "".join(
            f"{p['name']}\t{p['version']}\t{p['license']}\n"
            for p in packages
            if p["source"]
        )
    )
    report = inspect(binary, elf)
    report["lock"] = hashlib.sha256(Path("Cargo.lock").read_bytes()).hexdigest()
    report["rustc"] = capture("compiler.txt", "rustc", "-vV")
    (out / "artifact.json").write_text(json.dumps(report, indent=2))
    print(report)


if __name__ == "__main__":
    main()
