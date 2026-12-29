import hashlib
import io
import os
import subprocess
import sys
import tempfile
import tomllib
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

import check_macos
from channels import REPO
from release import ROOT


class Darwin(unittest.TestCase):
    def test_hid_abi_version(self):
        # Recheck the declarations and framework imports on any hidapi update.
        lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
        hid = [p["version"] for p in lock["package"] if p["name"] == "hidapi"]
        self.assertEqual(hid, ["2.6.7"])

    @unittest.skipUnless(sys.platform == "darwin", "local Mac SDK comparison")
    def test_hid_objects_match_system_headers(self):
        home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
        sources = list(home.glob("registry/src/*/hidapi-2.6.7"))
        if not sources:
            self.skipTest("run cargo fetch --locked to populate the local hidapi source")
        with tempfile.TemporaryDirectory() as tmp:
            local = Path(tmp)
            for header in (
                "CoreFoundation/CoreFoundation",
                "IOKit/IOKitLib",
                "IOKit/hid/IOHIDKeys",
                "IOKit/hid/IOHIDManager",
                "IOKit/usb/USBSpec",
            ):
                path = local / (header + ".h")
                path.parent.mkdir(parents=True, exist_ok=True)
                path.symlink_to(ROOT / "packaging/darwin/hid.h")
            for target in ("arm64-apple-macos11.0", "x86_64-apple-macos10.15"):
                cmd = [
                    "xcrun",
                    "clang",
                    "-target",
                    target,
                    "-Os",
                    "-ffunction-sections",
                    "-fdata-sections",
                    "-fPIC",
                    "-Ietc/hidapi/hidapi",
                    "-c",
                    "etc/hidapi/mac/hid.c",
                ]
                for name, flags in (("sdk", []), ("local", ["-I", tmp])):
                    subprocess.run([*cmd, *flags, "-o", local / name], check=True, cwd=sources[0])
                self.assertEqual(
                    check_macos.digest(local / "sdk"),
                    check_macos.digest(local / "local"),
                    f"hidapi object differs with the system SDK for {target}",
                )

    def test_artifact_origin_and_content(self):
        asset = "labdock-macos-arm64"
        buf = io.BytesIO()
        with zipfile.ZipFile(buf, "w") as archive:
            archive.writestr(asset, b"test")
        data = buf.getvalue()
        run = {
            "id": 42,
            "head_sha": "a" * 40,
            "head_repository": {"full_name": REPO},
            "head_branch": "main",
            "event": "push",
            "path": ".github/workflows/release.yml",
        }
        item = {
            "id": 23,
            "name": asset,
            "expired": False,
            "workflow_run": run,
            "digest": "sha256:" + hashlib.sha256(data).hexdigest(),
        }
        for other in [
            run | {"event": "pull_request"},
            run | {"head_sha": "b" * 40},
            run | {"head_repository": {"full_name": "other/fork"}},
        ]:
            with (
                patch.object(check_macos, "api", return_value=other),
                self.assertRaises(ValueError),
            ):
                check_macos.download(42, run["head_sha"], asset)
        for payload in (data, data + b"corrupt"):
            with (
                patch.object(check_macos, "api", side_effect=[run, {"artifacts": [item]}]),
                patch.object(subprocess, "check_output", return_value=payload),
            ):
                if payload == data:
                    self.assertEqual(
                        check_macos.download(42, run["head_sha"], asset), (run, b"test")
                    )
                else:
                    with self.assertRaisesRegex(ValueError, "checksum"):
                        check_macos.download(42, run["head_sha"], asset)

    def test_version_matches_run(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
        run = {
            "id": 42,
            "head_sha": "a" * 40,
            "head_branch": "main",
            "event": "push",
            "run_attempt": 1,
        }
        build = version.split("-")[0] + "-main.42.1.g" + run["head_sha"]
        check_macos.check_version(run, build)
        check_macos.check_version(run | {"head_branch": "v" + version}, version)
        check_macos.check_version(run | {"event": "schedule"}, build.replace("-main.", "-nightly."))
        for bad in (version, build[:-1] + "b", build.replace(".42.", ".24.")):
            with self.assertRaises(ValueError):
                check_macos.check_version(run, bad)
