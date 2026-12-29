"""Smoke-test the matching architecture from a trusted Actions run on a Mac."""

import argparse
import hashlib
import io
import os
import platform
import subprocess
import sys
import tempfile
import tomllib
import zipfile
from pathlib import Path

from channels import REPO, api, require
from release import ARCHES, ROLLING, ROOT, TAG, check_binary, digest


def download(run_id, sha, asset):
    route = f"actions/runs/{run_id}"
    run = api(route)
    require(
        run["head_repository"]["full_name"] == REPO
        and run["path"] == ".github/workflows/release.yml"
        and run["head_sha"] == sha
        and run["id"] == run_id
        and run["event"] in ("push", "schedule", "workflow_dispatch")
        and (run["head_branch"] == "main" or TAG.fullmatch(run["head_branch"])),
        "expected a trusted main or tag build of the checked-out commit",
    )
    items = api(f"{route}/artifacts?name={asset}")["artifacts"]
    require(len(items) == 1, f"expected a single {asset} artifact")
    item = items[0]
    require(
        item["name"] == asset
        and not item["expired"]
        and item["workflow_run"]["id"] == run_id
        and item["workflow_run"]["head_sha"] == sha,
        "unexpected artifact origin",
    )
    data = subprocess.check_output(
        ["gh", "api", f"repos/{REPO}/actions/artifacts/{item['id']}/zip"], timeout=120
    )
    require(
        "sha256:" + hashlib.sha256(data).hexdigest() == item["digest"],
        "Actions archive checksum mismatch",
    )
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        require(archive.namelist() == [asset], "unexpected archive contents")
        return run, archive.read(asset)


def check_version(run, version):
    base = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    tag = "v" + version
    if run["head_branch"] != "main":
        require(tag == run["head_branch"] == "v" + base, "unexpected tag version")
    elif run["event"] == "workflow_dispatch" and version == base:
        return  # Manual rehearsal without publication.
    else:
        match = ROLLING.fullmatch(tag)
        channel = "main" if run["event"] == "push" else "nightly"
        require(
            match
            and version.startswith(base.split("-")[0] + "-")
            and match[1] == channel
            and int(match[2]) == run["id"]
            and int(match[3]) == run["run_attempt"]
            and match[4] == run["head_sha"],
            "unexpected development version",
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run_id", type=int)
    args = parser.parse_args()
    arch = platform.machine()
    require(sys.platform == "darwin" and arch in ARCHES, "run on an arm64 or x86_64 Mac")
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    asset = "labdock-macos-" + arch
    run, data = download(args.run_id, sha, asset)
    with tempfile.TemporaryDirectory() as tmp:
        binary = Path(tmp) / asset
        binary.write_bytes(data)
        check_binary(binary, "macos", arch)
        binary.chmod(0o700)
        if arch == "arm64":
            subprocess.run(["codesign", "--verify", binary], check=True)
        env = {"HOME": tmp, "TMPDIR": tmp, "PATH": os.environ["PATH"], "LABDOCK_BIN": str(binary)}
        label = subprocess.check_output(
            [binary, "--version"], env=env, text=True, timeout=10
        ).strip()
        require(label.startswith("labdock "), "unexpected version output")
        check_version(run, label.removeprefix("labdock "))
        for command in ("pair", "serve"):
            subprocess.run(
                [binary, command, "--help"],
                cwd=tmp,
                env=env,
                check=True,
                stdout=subprocess.DEVNULL,
                timeout=10,
            )
        subprocess.run(
            [
                sys.executable,
                "-m",
                "unittest",
                "discover",
                "-s",
                "tests/interop",
                "-p",
                "test_installation.py",
            ],
            cwd=ROOT,
            env=env,
            check=True,
            timeout=90,
        )
        print(f"{asset}  {label}  run={args.run_id}  commit={sha}  sha256={digest(binary)}")


if __name__ == "__main__":
    main()
