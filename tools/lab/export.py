"""Export only the pinned SDK inputs into a private, empty directory."""

import hashlib
import json
import subprocess
import sys
import tarfile
from pathlib import Path

REV = "27cea6cd48bbe0d9ca66a72c4233aa2731095714"


def export(sdk, out):
    out.mkdir(mode=0o700, parents=True)
    with subprocess.Popen(
        [
            "git",
            "-C",
            sdk,
            "archive",
            REV,
            "scripts/remote",
            "scripts/meshbus",
            "scripts/west-commands.yml",
            "apps/meshbus/VERSION",
        ],
        stdout=subprocess.PIPE,
    ) as proc:
        with tarfile.open(fileobj=proc.stdout, mode="r|") as archive:
            archive.extractall(out, filter="data")
        if proc.wait():
            raise RuntimeError("SDK export failed")
    resources = Path("build/meshbus-cli/resources")
    meta = (sdk / resources / "provenance.json").read_bytes()
    for name, expected in json.loads(meta)["resource_files"].items():
        if name not in (
            "protocol.json",
            "app_icon.png",
            "APACHE-LICENSE",
            "templates/native.cmake",
            "templates/arduboy.cmake",
        ):
            raise ValueError("unknown resource")
        data = (sdk / resources / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != expected:
            raise ValueError("corrupt UI resource")
        path = out / resources / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    (out / resources / "provenance.json").write_bytes(meta)
    (out / "revision").write_text(REV)


if __name__ == "__main__":
    export(Path(sys.argv[1]), Path(sys.argv[2]))
