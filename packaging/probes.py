"""Prepare the two local Cargo patches without writing to the Cargo registry."""

import argparse
import hashlib
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parents[1]
PATCHES = ROOT / "patches"
DEST = ROOT / ".local/probes"
VERSION = "0.32.0"
CHECKSUMS = {
    "probe-rs": "b86561c00e5b857b2807ff4c41059666d8168aea45c180d02dceaa3d6df32f02",
    "probe-rs-espressif": "5c6d458127eb3f5cddf9990476d1e3f54df3301f80abad0d6493b09bf6756352",
}
INPUTS = ("packaging/probes.py", *(f"patches/{n}.patch" for n in CHECKSUMS))


def archive(name, offline=True):
    filename = f"{name}-{VERSION}.crate"
    cargo = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    cache = DEST / filename
    for path in (
        ROOT / "crates" / filename,
        cache,
        *(cargo / "registry/cache").glob(f"index.crates.io-*/{filename}"),
    ):
        if path.is_file():
            data = path.read_bytes()
            break
    else:
        if offline:
            raise FileNotFoundError(filename)
        url = f"https://static.crates.io/crates/{name}/{filename}"
        with urlopen(url, timeout=60) as response:
            data = response.read()
        path = cache
    if hashlib.sha256(data).hexdigest() != CHECKSUMS[name]:
        raise ValueError(f"invalid upstream checksum: {filename}")
    if path == cache and not path.exists():
        cache.write_bytes(data)
    return path, data


def digest(tree):
    h = hashlib.sha256()
    for path in sorted(tree.rglob("*")):
        if path.is_symlink():
            raise ValueError(f"symlink in patch tree: {path}")
        if path.is_file():
            h.update(path.relative_to(tree).as_posix().encode() + b"\0")
            h.update(hashlib.sha256(path.read_bytes()).digest())
    return h.digest()


def prepare(name, *, offline=True, check=False):
    source, data = archive(name, offline)
    dest = DEST / name
    if dest.is_symlink():
        raise ValueError(f"unexpected probe source link: {dest}")
    with tempfile.TemporaryDirectory(dir=DEST) as tmp:
        tree = Path(tmp) / source.stem
        with tarfile.open(fileobj=io.BytesIO(data)) as crate:
            for entry in crate:
                path = Path(entry.name)
                if (
                    not entry.isfile()
                    or path.parts[0] != source.stem
                    or ".." in path.parts
                ):
                    raise ValueError(f"unexpected crate member: {path}")
                target = Path(tmp) / path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(crate.extractfile(entry).read())
        subprocess.run(
            ["git", "apply", "--whitespace=error", str(PATCHES / f"{name}.patch")],
            cwd=tree,
            check=True,
        )
        if dest.exists() and digest(tree) == digest(dest):
            return source
        if check:
            raise ValueError(
                f"stale or missing {name}, run python3 packaging/probes.py"
            )
        if dest.exists():
            dest.rename(Path(tmp) / "previous")
        tree.rename(dest)
    return source


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    DEST.mkdir(parents=True, exist_ok=True)
    for name in CHECKSUMS:
        prepare(name, offline=args.offline or args.check, check=args.check)
        print(f"Verified {name} {VERSION}")
