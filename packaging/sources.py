"""Collect the matching project, build inputs and unmodified crate sources."""

import gzip
import hashlib
import io
import json
import re
import subprocess
import tarfile
import tomllib
from collections import defaultdict
from pathlib import Path

import probes

ROOT = Path(__file__).resolve().parents[1]
TARGETS = (
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "aarch64-unknown-linux-musl",
    "x86_64-unknown-linux-musl",
)
# Cargo resolves build scripts and their dependencies for the runner.
# Linux runners use GNU for host code, including when targeting macOS.
LINUX_HOSTS = ("aarch64-unknown-linux-gnu", "x86_64-unknown-linux-gnu")


def capture(*cmd):
    return subprocess.check_output(cmd, cwd=ROOT, text=True)


def project_files(worktree):
    flags = ["--cached"]
    if worktree:
        flags.extend(["--others", "--exclude-standard"])
    names = capture("git", "ls-files", "-z", *flags, "--", ".", ":(exclude)engineering/plans/**").split("\0")
    paths = {Path(name) for name in names if name}
    if worktree:
        # --cached also lists the old path of an unstaged rename.
        deleted = capture("git", "ls-files", "-z", "--deleted").split("\0")
        paths.difference_update(Path(name) for name in deleted if name)
    for path in paths:
        if path.parts[0] in (".runs", ".local", "target", "dist") or path.parts[:2] == (
            "engineering",
            "plans",
        ):
            raise ValueError(f"private file in release inputs: {path}")
        if (ROOT / path).is_symlink() or not (ROOT / path).is_file():
            raise ValueError(f"expected a regular source file: {path}")
    for name in (
        "Cargo.toml",
        "Cargo.lock",
        "build.rs",
        *probes.INPUTS,
        "src/main.rs",
        "LICENSE",
        "install.sh",
        ".agents/skills/labdock/SKILL.md",
        ".agents/skills/labdock/agents/openai.yaml",
        *(
            f".agents/skills/labdock/{name}.md"
            for name in ("serial", "flash", "recovery", "debug", "sharing")
        ),
        "packaging/openwrt/setup.sh",
    ):
        if Path(name) not in paths:
            raise ValueError(f"missing release input: {name}")
    return sorted(paths)


def crates():
    patched = {name: probes.prepare(name, check=True) for name in probes.CHECKSUMS}
    selected = set()
    packages = {}
    for target in (*TARGETS, *LINUX_HOSTS):
        data = json.loads(
            capture(
                "cargo",
                "metadata",
                "--all-features",
                "--offline",
                "--locked",
                "--format-version",
                "1",
                "--filter-platform",
                target,
            )
        )
        packages.update({(p["name"], p["version"]): p for p in data["packages"]})
        graph = capture(
            "cargo",
            "tree",
            "--all-features",
            "--offline",
            "--locked",
            "--target",
            target,
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
        )
        for row in graph.splitlines():
            name, version, *_ = row.split()
            if name != "labdock":
                selected.add((name, version.removeprefix("v")))
    lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
    checksums = {(p["name"], p["version"]): p.get("checksum") for p in lock["package"]}
    for name, version in sorted(selected):
        package = packages[name, version]
        if name in patched:
            if (
                version != probes.VERSION
                or package["source"] is not None
                or Path(package["manifest_path"]) != probes.DEST / name / "Cargo.toml"
                or not package["license"]
            ):
                raise ValueError(f"unexpected probe source: {name} {version}")
            yield patched[name], package["license"]
            continue
        if (
            not package["license"]
            or package["source"]
            != "registry+https://github.com/rust-lang/crates.io-index"
        ):
            raise ValueError(f"review dependency {name} {version}")
        registry = Path(package["manifest_path"]).parents[1]
        archive = (
            registry.parents[1] / "cache" / registry.name / f"{name}-{version}.crate"
        )
        if hashlib.sha256(archive.read_bytes()).hexdigest() != checksums[name, version]:
            raise ValueError(f"archive differs from Cargo.lock: {archive.name}")
        yield archive, package["license"]


# These published archives declare Apache-2.0 but omit the workspace license file.
APACHE_ARCHIVES = {
    "basic-udev-0.1.3",
    "deku_derive-0.18.1",
    "docsplay-macros-0.1.2",
    "esp-metadata-generated-0.5.3",
    "parse_int-0.9.0",
    "probe-rs-0.32.0",
    "probe-rs-espressif-0.32.0",
    "probe-rs-target-0.32.0",
}


def workspace_notice(archive, license_id):
    if archive.stem not in APACHE_ARCHIVES or "Apache-2.0" not in license_id.replace("/", " ").split():
        raise ValueError(f"missing notices: {archive.name}")
    return (ROOT / "packaging/LICENSE-APACHE").read_bytes()


def distribute(output, tag, worktree=False):
    name = f"labdock-{tag[1:]}"
    notices = defaultdict(list)
    index = [
        "LabDock third-party notices",
        "LabDock: Copyright (C) 2026 Chiho Sin; GPL-3.0-or-later. See LICENSE.",
        "The matching source archive contains the original .crate files under crates/.",
        "LabDock modifies probe-rs and probe-rs-espressif. See patches/ and packaging/probes.py.",
        "This includes serialport under MPL-2.0 (https://mozilla.org/MPL/2.0/).",
        "See rust/COPYRIGHT-library.html for the Rust standard library and dependencies.",
        "Test-only dependencies are excluded. License choices below are as published.",
        "",
    ]
    with (
        gzip.GzipFile(output / f"{name}-source.tar.gz", "wb", mtime=0) as gz,
        tarfile.open(mode="w", fileobj=gz) as tar,
    ):

        def add(path, data, executable=False):
            info = tarfile.TarInfo(f"{name}/{path}")
            info.size = len(data)
            info.mode = 0o755 if executable else 0o644
            tar.addfile(info, io.BytesIO(data))

        for relative in project_files(worktree):
            path = ROOT / relative
            add(
                relative.as_posix(),
                path.read_bytes(),
                bool(path.stat().st_mode & 0o111),
            )
        for archive, license_id in crates():
            add("crates/" + archive.name, archive.read_bytes())
            index.append(f"{archive.stem}  {license_id}")
            with tarfile.open(archive) as crate:
                files = [
                    f
                    for f in crate
                    if f.isfile()
                    and re.search(
                        "LICEN[SC]E|COPYING|NOTICE|COPYRIGHT",
                        Path(f.name).name,
                        re.IGNORECASE,
                    )
                ]
                if not files:
                    notices[workspace_notice(archive, license_id)].append(
                        f"{archive.stem} (Apache-2.0)"
                    )
                for member in files:
                    notices[crate.extractfile(member).read()].append(member.name)
        notices[(ROOT / "packaging/MUSL-COPYRIGHT").read_bytes()].append("musl 1.2.5")
        rust = Path(capture("rustc", "--print", "sysroot").strip()) / "share/doc/rust"
        add(
            "rust/COPYRIGHT-library.html",
            (rust / "COPYRIGHT-library.html").read_bytes(),
        )
        add("rust/toolchain.txt", capture("rustc", "--version").encode())
        texts = [("\n".join(index) + "\n").encode()]
        for body, labels in notices.items():
            texts.extend(
                [
                    ("\n" + "=" * 72 + "\n" + "\n".join(labels) + "\n\n").encode(),
                    body,
                    b"\n",
                ]
            )
        notice = b"".join(texts)
        add("THIRD-PARTY-NOTICES.txt", notice)
        (output / "THIRD-PARTY-NOTICES.txt").write_bytes(notice)
        (output / "LICENSE").write_bytes((ROOT / "LICENSE").read_bytes())
