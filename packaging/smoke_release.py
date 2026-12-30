"""Run a generated installer with local assets instead of a network connection."""

import hashlib
import json
import os
import platform
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path

import probes
from release import ARCHES, ROLLING, SYSTEMS, digest


def smoke(dist, tag):
    expected = {f"labdock-{system}-{arch}" for system in SYSTEMS for arch in ARCHES}
    expected.update(f"labdock-openwrt-{arch}.tar.gz" for arch in ARCHES)
    base = f"labdock-{tag[1:]}"
    source = f"{base}-source.tar.gz"
    expected.update(
        ["install.sh", "SHA256SUMS", source, "LICENSE", "THIRD-PARTY-NOTICES.txt"]
    )
    assert {p.name for p in dist.iterdir()} == expected
    with tarfile.open(dist / source) as tar:

        def read(name):
            return tar.extractfile(f"{base}/{name}").read()

        assert all(
            m.isfile()
            and m.name.startswith(base + "/")
            and ".." not in Path(m.name).parts
            for m in tar
        )
        assert len(tar.getnames()) == len(set(tar.getnames()))
        for f in ("LICENSE", "THIRD-PARTY-NOTICES.txt"):
            assert read(f) == (dist / f).read_bytes()
        package = tomllib.loads(read("Cargo.toml").decode())["package"]
        assert package["name"] == "labdock"
        assert package["authors"] == ["Chiho Sin"]
        assert package["license"] == "GPL-3.0-or-later"
        for f in (
            "build.rs",
            *probes.INPUTS,
            "src/main.rs",
            "packaging/openwrt/setup.sh",
            ".agents/skills/labdock/SKILL.md",
            ".agents/skills/labdock/agents/openai.yaml",
            *(
                f".agents/skills/labdock/{name}.md"
                for name in ("serial", "flash", "recovery", "debug", "sharing")
            ),
            "rust/COPYRIGHT-library.html",
        ):
            assert read(f)
        lock = tomllib.loads(read("Cargo.lock").decode())
        checksums = {
            f"{p['name']}-{p['version']}.crate": p.get("checksum")
            for p in lock["package"]
        }
        for name, checksum in probes.CHECKSUMS.items():
            filename = f"{name}-{probes.VERSION}.crate"
            assert checksums[filename] is None
            checksums[filename] = checksum
        crates = [
            Path(n).name for n in tar.getnames() if n.startswith(base + "/crates/")
        ]
        assert any(n.startswith("serialport-") for n in crates)
        for dependency in ("probe-rs", "probe-rs-target", "probe-rs-espressif", "espflash", "unescaper", "quinn", "rustls", "rcgen", "ring"):
            expected = {
                f"{p['name']}-{p['version']}.crate"
                for p in lock["package"] if p["name"] == dependency
            }
            assert expected and expected.issubset(crates), dependency
        notices = read("THIRD-PARTY-NOTICES.txt")
        assert b"Copyright (C) 2026 Chiho Sin; GPL-3.0-or-later" in notices
        assert read("packaging/LICENSE-APACHE") in notices
        for name in crates:
            assert (Path(name).stem + "  ").encode() in notices
            assert hashlib.sha256(read("crates/" + name)).hexdigest() == checksums[name]

    for arch in ARCHES:
        with tarfile.open(dist / f"labdock-openwrt-{arch}.tar.gz") as tar:
            assert all(i.isfile() for i in tar)
            assert len(tar.getnames()) == 7
            menu_path = "luci/usr/share/luci/menu.d/luci-app-labdock.json"
            menu = json.load(tar.extractfile(menu_path))
            route = menu["admin/services/labdock"]
            assert route["title"] == "LabDock"
            assert route["action"] == {"type": "view", "path": "labdock"}
            assert route["depends"]["acl"] == ["luci-app-labdock"]
            assert tar.getmember(
                "luci/www/luci-static/resources/view/labdock.js"
            )
            assert tar.getmember("luci/usr/libexec/rpcd/labdock")
            assert hashlib.sha256(
                tar.extractfile("labdock").read()
            ).hexdigest() == digest(dist / f"labdock-linux-{arch}")
            subprocess.run(
                ["sh", "-n"], input=tar.extractfile("setup.sh").read(), check=True
            )

    script = (dist / "install.sh").read_bytes()
    with tempfile.TemporaryDirectory() as folder:
        tmp = Path(folder)
        curl = tmp / "curl"
        curl.write_text("""#!/bin/sh
set -eu
while [ "$1" != -o ]; do shift; done
case "$3" in
    https://github.com/*/releases/download/"$TAG"/"$PREFIX"*) ;;
    *) exit 1 ;;
esac
asset=${3##*/}
cp "$DIST/${asset#"$PREFIX"}" "$2"
if [ -n "${CORRUPT:-}" ]; then echo corrupt >>"$2"; fi
""")
        curl.chmod(0o755)
        build = ROLLING.fullmatch(tag)
        env = os.environ | {
            "HOME": folder,
            "PATH": folder + os.pathsep + os.environ["PATH"],
            "DIST": str(dist.resolve()),
            "TAG": f"{build[1]}-builds" if build else tag,
            "PREFIX": f"{tag}-" if build else "",
        }
        entry = tmp / ".local/bin/labdock"
        for _ in range(2):
            subprocess.run(
                ["sh", "-s", "--", "--user"], env=env, input=script, check=True
            )
        version = subprocess.check_output([entry, "--version"], text=True, env=env)
        assert version.strip() == f"labdock {tag[1:]}"
        help_text = subprocess.check_output([entry, "--help"], text=True, env=env)
        assert help_text.startswith("LabDock ")
        before = entry.resolve()
        failed = subprocess.run(
            ["sh", "-s", "--", "--user"],
            env=env | {"CORRUPT": "1"},
            input=script,
            capture_output=True,
            check=False,
        )
        assert failed.returncode and b"checksum mismatch" in failed.stderr
        assert entry.resolve() == before
        print("Verified release installer on", platform.system(), platform.machine())


if __name__ == "__main__":
    smoke(Path(sys.argv[1]), sys.argv[2])
