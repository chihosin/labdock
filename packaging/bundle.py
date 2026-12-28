"""Assemble or check an internal offline candidate from a locked build on macOS."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

import probes
from release import check_binary

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools/lab"))
from artifact import inspect
from gates import digest, require

LINUX = "aarch64-unknown-linux-musl"
MAC = "aarch64-apple-darwin"
PAYLOAD = (
    "linux-arm64/labdock",
    "macos-arm64/labdock",
    "manifest.json",
    "licenses.tsv",
)


def mac_check(header, libraries):
    require(
        header[:8] == bytes.fromhex("cffaedfe0c000001")
        and header[12:16] == b"\x02\0\0\0",
        "expected arm64 Mach-O executable",
    )
    deps = [line.strip().split(" (", 1)[0] for line in libraries.splitlines()[1:]]
    require(
        deps and all(d.startswith(("/usr/lib/", "/System/Library/")) for d in deps),
        "non-system or missing dependency list",
    )


def sums(out):
    return "".join(f"{digest((out / name).read_bytes())}  {name}\n" for name in PAYLOAD)


def seal(out):
    (out / "SHA256SUMS").write_text(sums(out))


def verify(out):
    entries = list(out.rglob("*"))
    require(
        not out.is_symlink() and not any(p.is_symlink() for p in entries),
        "unexpected symlink",
    )
    require(
        {p.relative_to(out).as_posix() for p in entries}
        == {*PAYLOAD, "SHA256SUMS", "linux-arm64", "macos-arm64"},
        "wrong package contents",
    )
    require((out / "SHA256SUMS").read_text() == sums(out), "checksum mismatch")


def source_hash():
    for name in probes.CHECKSUMS:
        probes.prepare(name, check=True)
    value = hashlib.sha256()
    for f in sorted(
        [
            Path("Cargo.toml"),
            Path("build.rs"),
            *map(Path, probes.INPUTS),
            Path("install.sh"),
            Path("packaging/openwrt/setup.sh"),
            *Path(".agents/skills/meshbus-labdock").glob("*.md"),
            Path(".agents/skills/meshbus-labdock/agents/openai.yaml"),
            Path("Cargo.lock"),
            Path(".cargo/config.toml"),
            *Path("src").rglob("*.rs"),
        ]
    ):
        value.update(
            f.as_posix().encode() + b"\0" + hashlib.sha256(f.read_bytes()).digest()
        )
    return value.hexdigest()


def capture(*args):
    return subprocess.check_output(args, text=True)


def build(out, readelf):
    linux = out / PAYLOAD[0]
    mac = out / PAYLOAD[1]
    compiler = capture("rustc", "-vV")
    require(f"host: {MAC}\n" in compiler, "build on Apple silicon")
    source = source_hash()
    cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).resolve()
    flags = [
        f"--remap-path-prefix={cargo_home}=/cargo",
        f"--remap-path-prefix={Path.cwd()}=/labdock",
    ]
    env = os.environ | {"CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags)}
    for target, dest in ((MAC, mac), (LINUX, linux)):
        cmd = [
            "cargo",
            "build",
            "--locked",
            "--offline",
            "--release",
            "--bin",
            "labdock",
        ]
        if target == LINUX:
            cmd += ["--target", target]
        subprocess.run(cmd, env=env, check=True)
        dest.parent.mkdir()
        shutil.copy2(
            Path("target") / (target if target == LINUX else "") / "release/labdock",
            dest,
        )
        check_binary(dest, "linux" if target == LINUX else "macos", "arm64")
    require(source_hash() == source, "source changed during build")
    report = inspect(linux, capture(readelf, "-hW", "-lW", "-dW", "-SW", linux))
    data = mac.read_bytes()
    mac_check(data[:16], capture("otool", "-L", mac))
    version = subprocess.check_output(
        [mac, "--version"], env={"PATH": ""}, text=True
    ).strip()
    manifest = {
        "status": "internal candidate",
        "rustc": compiler,
        "version": version,
        "source_sha256": source,
        "lock_sha256": digest(Path("Cargo.lock").read_bytes()),
        LINUX: report,
        MAC: {"bytes": len(data), "sha256": digest(data)},
    }
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    with (out / "licenses.tsv").open("w") as licenses:
        for target in (MAC, LINUX):
            meta = json.loads(
                capture(
                    "cargo",
                    "metadata",
                    "--offline",
                    "--locked",
                    "--format-version",
                    "1",
                    "--filter-platform",
                    target,
                )
            )
            for pkg in meta["packages"]:
                if pkg["source"] or pkg["name"] in probes.CHECKSUMS:
                    print(
                        target,
                        pkg["name"],
                        pkg["version"],
                        pkg["license"],
                        sep="\t",
                        file=licenses,
                    )
    seal(out)
    verify(out)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--verify", action="store_true")
    parser.add_argument("--readelf", default="llvm-readelf")
    parser.add_argument("--name", default="delivery")
    args = parser.parse_args()
    require(
        args.name
        and args.name not in (".", "..")
        and Path(args.name).name == args.name,
        "use one directory name",
    )
    out = Path("target") / args.name
    if args.verify:
        verify(out)
    else:
        out.parent.mkdir(exist_ok=True)
        require(not out.exists() and not out.is_symlink(), "choose a fresh destination")
        with tempfile.TemporaryDirectory(dir=out.parent) as scratch:
            stage = Path(scratch) / "candidate"
            stage.mkdir()
            build(stage, args.readelf)
            stage.rename(out)
    print(out, digest((out / "SHA256SUMS").read_bytes()))


if __name__ == "__main__":
    main()
