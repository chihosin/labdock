"""Assemble flat GitHub release assets from four native, tested executables."""

import argparse
import gzip
import hashlib
import re
import shutil
import struct
import tarfile
from pathlib import Path

import sources

ROOT = Path(__file__).resolve().parents[1]
OPENWRT = ROOT / "packaging/openwrt"
ARCHES = ("arm64", "x86_64")
SYSTEMS = ("linux", "macos")
VERSION = r"(?:0|[1-9][0-9]*)"
IDENTIFIER = rf"(?:{VERSION}|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
TAG = re.compile(
    rf"v{VERSION}\.{VERSION}\.{VERSION}(?:-{IDENTIFIER}(?:\.{IDENTIFIER})*)?"
)
ROLLING = re.compile(
    rf"v{VERSION}\.{VERSION}\.{VERSION}-(main|nightly)\.([1-9][0-9]*)\.([1-9][0-9]*)\.g([0-9a-f]{{40}})"
)
REPO = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


# probe-rs 0.32 includes paths inside three precompiled TI flash algorithms.
# Only the exact upstream machine code at the measured path offset qualifies.
TI_ALGORITHMS = (
    (5968, 7648, "d340db39774819faf81f7b054ecc43145565a2d300fd42f1189b5ca405220ae5"),
    (6132, 7684, "4152ea98166434ae2ae1f5a67f8350648c37fc7431b1867e9daec07257527672"),
    (7220, 8772, "b1c90decb1047b7b241b1b0abfef3f0050511fcffdd20c5857d041893f2c5488"),
)


def upstream_algorithm(data, pos):
    for offset, size, expected in TI_ALGORITHMS:
        start = pos - offset
        if start >= 0 and hashlib.sha256(data[start:start + size]).hexdigest() == expected:
            return True
    return False


def check_binary(path, system, arch):
    """Catch mixed-up runners and dynamically linked Linux binaries."""
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"missing binary {path}")
    data = path.read_bytes()
    if b"/Users/" in data or b"/private/var/folders/" in data or any(
        not upstream_algorithm(data, match.start()) for match in re.finditer(b"/home/", data)
    ):
        raise ValueError(f"private build path in {path.name}")
    if system == "macos":
        cpu = 0x0100000C if arch == "arm64" else 0x01000007
        magic, actual, _, kind = struct.unpack_from("<4I", data)
        if (magic, actual, kind) != (0xFEEDFACF, cpu, 2):
            raise ValueError(f"wrong Mach-O architecture or type: {path}")
        return
    machine = 183 if arch == "arm64" else 62
    if (
        data[:6] != b"\x7fELF\x02\x01"
        or struct.unpack_from("<H", data, 18)[0] != machine
    ):
        raise ValueError(f"wrong ELF architecture: {path}")
    offset = struct.unpack_from("<Q", data, 32)[0]
    size, count = struct.unpack_from("<HH", data, 54)
    if size != 56 or not count or offset + count * size > len(data):
        raise ValueError("invalid program headers")
    executable = False
    for i in range(count):
        kind, flags, start, _, _, length = struct.unpack_from(
            "<IIQQQQ", data, offset + size * i
        )
        if start + length > len(data):
            raise ValueError("truncated ELF segment")
        if kind == 1 and flags & 1 and length:
            executable = True
        if kind == 3:
            raise ValueError("Linux binary requires an interpreter")
        if kind == 2:
            for key, _ in struct.iter_unpack("<QQ", data[start : start + length]):
                if key == 1:
                    raise ValueError("Linux binary requires a shared library")
    if not executable:
        raise ValueError("missing executable segment")


def openwrt_archive(binary, path):
    files = {
        "labdock": binary,
        "setup.sh": OPENWRT / "setup.sh",
        "meshbus-labdock.init": OPENWRT / "meshbus-labdock.init",
    }
    luci = OPENWRT / "luci/root"
    for name in (
        "usr/libexec/rpcd/meshbus.labdock",
        "usr/share/luci/menu.d/luci-app-meshbus-labdock.json",
        "usr/share/rpcd/acl.d/luci-app-meshbus-labdock.json",
        "www/luci-static/resources/view/meshbus/labdock.js",
    ):
        files["luci/" + name] = luci / name
    if any(p.is_symlink() or not p.is_file() for p in files.values()):
        raise ValueError("missing or linked OpenWrt component")
    # Keep the installer pins stable when rebuilding the same release inputs.
    with (
        gzip.GzipFile(path, "wb", mtime=0) as compressed,
        tarfile.open(
            fileobj=compressed, mode="w", format=tarfile.USTAR_FORMAT
        ) as archive,
    ):
        for name, source in files.items():
            info = tarfile.TarInfo(name)
            info.size = source.stat().st_size
            info.mode = 0o700 if name in ("labdock", "setup.sh") else 0o600
            with source.open("rb") as f:
                archive.addfile(info, f)


def assemble(source, output, repo, tag, worktree=False):
    if not REPO.fullmatch(repo) or not TAG.fullmatch(tag):
        raise ValueError("invalid repository or release tag")
    output.mkdir(parents=True, exist_ok=False)
    for arch in ARCHES:
        for system in SYSTEMS:
            name = f"labdock-{system}-{arch}"
            check_binary(source / name, system, arch)
            shutil.copyfile(source / name, output / name)
            (output / name).chmod(0o755)
        openwrt_archive(
            output / f"labdock-linux-{arch}", output / f"labdock-openwrt-{arch}.tar.gz"
        )
    # Bind the installer to immutable version URLs, even when fetched via latest.
    cases = "\n".join(
        f"        {p.name}) echo {digest(p)} ;;" for p in sorted(output.iterdir())
    )
    script = (ROOT / "install.sh").read_text()
    if script.count("# RELEASE_HASHES") != 1 or script.count("release_url=''") != 1:
        raise ValueError("unknown installer template")
    build = ROLLING.fullmatch(tag)
    ref = f"{build[1]}-builds" if build else tag
    prefix = f"{tag}-" if build else ""
    url = f"https://github.com/{repo}/releases/download/{ref}"
    script = script.replace("release_version=''", f"release_version='{tag[1:]}'")
    script = script.replace("release_prefix=''", f"release_prefix='{prefix}'")
    script = script.replace("release_url=''", f"release_url='{url}'").replace(
        "        # RELEASE_HASHES", cases
    )
    (output / "install.sh").write_text(script)
    (output / "install.sh").chmod(0o755)
    sources.distribute(output, tag, worktree)
    sums = "".join(f"{digest(p)}  {p.name}\n" for p in sorted(output.iterdir()))
    (output / "SHA256SUMS").write_text(sums)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--worktree",
        action="store_true",
        help="include untracked inputs for private local testing",
    )
    args = parser.parse_args()
    assemble(args.source, args.output, args.repo, args.tag, args.worktree)
