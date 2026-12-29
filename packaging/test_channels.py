"""Test the public installer, rolling indexes and retention without GitHub access."""

import hashlib
import io
import json
import os
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

import channels
from release import ROOT, digest


def build(channel, run=23):
    return f"v0.1.0-{channel}.{run}.1.g" + "a" * 40


def files(tag):
    return {
        f"{tag}-{name}": {
            "state": "uploaded", "size": 100, "digest": "sha256:" + "b" * 64, "id": name
        } for name in channels.names(tag)
    }


class Channels(unittest.TestCase):
    def test_dispatch(self):
        env = {
            "GITHUB_REF": "refs/heads/main", "GITHUB_REF_TYPE": "branch",
            "GITHUB_RUN_ID": "23", "GITHUB_RUN_ATTEMPT": "1", "GITHUB_SHA": "a" * 40,
        }
        for event, manual, expected in (
            ("push", "", "main"), ("workflow_dispatch", "true", "nightly"),
            ("workflow_dispatch", "false", ""), ("schedule", "", "nightly"),
            ("pull_request", "", ""),
        ):
            with patch.dict(os.environ, env | {"GITHUB_EVENT_NAME": event, "NIGHTLY": manual}):
                with redirect_stdout(io.StringIO()) as result:
                    channels.identify()
                self.assertIn(f"channel={expected}\n", result.getvalue())
                if expected:
                    self.assertIn(f"-{expected}.23.1.g", result.getvalue())

    def test_incomplete_and_mismatched_builds(self):
        tag = build("main")
        release = {"name": "LabDock " + tag}
        assets = files(tag)
        with self.assertRaises(ValueError):
            channels.index("nightly", release, assets)
        assets[tag + "-LICENSE"]["digest"] = None
        with self.assertRaises(ValueError):
            channels.index("main", release, assets)

    def test_retire_only_older_assets_after_public_switch(self):
        tag = build("main")
        release = {"name": "LabDock " + tag, "draft": False}
        old = build("main", 22)
        assets = files(tag) | files(old) | files(build("main", 24)) | files(build("nightly", 21))
        for name in assets:
            assets[name]["id"] = name
        assets[old + "-other"] = {"id": "unrelated"}
        data = channels.index("main", release, assets)
        with (
            patch.dict(os.environ, {"DEPLOYED_MAIN": hashlib.sha256(data.encode()).hexdigest(),
                                    "DEPLOYED_NIGHTLY": ""}),
            patch.object(channels, "find_release", return_value=release),
            patch.object(channels, "assets", return_value=assets),
            patch.object(channels, "gh_public", return_value="stale") as public,
            patch.object(channels, "api") as api,
        ):
            with self.assertRaises(ValueError):
                channels.retain()
            api.assert_not_called()
            public.return_value = data
            channels.retain()
            self.assertCountEqual([a.args[0] for a in api.call_args_list],
                                  ["releases/assets/" + name for name in files(old)])

    def test_bootstrap(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            curl = d / "curl"
            curl.write_text("""#!/bin/sh
set -eu
while [ "$1" != -o ]; do shift; done
case "$3" in
    https://github.com/chihosin/labdock/releases/latest/download/SHA256SUMS) cp sums "$2" ;;
    https://labdock.chihosin.ink/channels/"$CHANNEL".json) cp index "$2" ;;
    https://github.com/chihosin/labdock/releases/download/"$ASSET") cp script "$2" ;;
    *) exit 22 ;;
esac
""")
            curl.chmod(0o700)
            script = d / "script"
            script.write_text('echo "$@" > installed\n')
            checksum = digest(script)
            (d / "sums").write_text(f"{checksum}  install.sh\n{checksum}  labdock-0.1.0-source.tar.gz\n")
            for channel in ("stable", "main", "nightly"):
                tag = build(channel)
                assets = files(tag)
                assets[tag + "-install.sh"]["digest"] = "sha256:" + checksum
                if channel == "stable":
                    args = []
                    asset = "v0.1.0/install.sh"
                else:
                    args = ["--channel", channel]
                    asset = f"{channel}-builds/{tag}-install.sh"
                    data = channels.index(channel, {"name": "LabDock " + tag}, assets)
                    self.assertEqual(json.loads(data)["version"], tag[1:])
                    (d / "index").write_text(data)
                cmd = ["sh", ROOT / "docs/public/install.sh", *args, "--user"]
                env = os.environ | {"CHANNEL": channel, "ASSET": asset,
                                    "PATH": tmp + os.pathsep + os.environ["PATH"]}
                subprocess.run(cmd, env=env, cwd=d, check=True)
                installed = d / "installed"
                self.assertEqual(installed.read_text().strip(), "--user")
                installed.unlink()
                original = script.read_bytes()
                script.write_bytes(original + b"# different")
                result = subprocess.run(cmd, env=env, cwd=d, capture_output=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(b"checksum mismatch", result.stderr)
                self.assertFalse(installed.exists())
                script.write_bytes(original)

    def test_recovery_binds_all_jobs_to_the_same_attempt(self):
        import reassemble

        tag = build("nightly")
        sha = "a" * 40
        run = dict(id=23, run_attempt=1, event="schedule", head_sha=sha, head_branch="main",
                   head_repository={"full_name": channels.REPO}, path=".github/workflows/release.yml")
        jobs = [dict(name=f"build (runner, target, labdock-{system}-{arch})",
                     head_sha=sha, run_attempt=1, conclusion="success")
                for system in ("linux", "macos") for arch in ("arm64", "x86_64")]
        self.assertEqual(reassemble.validate(run, jobs, tag), sha)
        for wrong in [jobs[1:], jobs[1:] + [jobs[0] | {"run_attempt": 2}],
                      jobs[1:] + [jobs[0] | {"conclusion": "cancelled"}]]:
            with self.assertRaises(ValueError):
                reassemble.validate(run, wrong, tag)
        for wrong in [run | {"event": "pull_request"}, run | {"head_branch": "other"},
                      run | {"head_repository": {"full_name": "other/fork"}}]:
            with self.assertRaises(ValueError):
                reassemble.validate(wrong, jobs, tag)
