"""Run the real CLI with a disposable HOME and local GitHub responses."""

import hashlib
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from test_service import BIN


class Installation(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.env = os.environ | {
            "HOME": str(self.home),
            "PATH": str(self.home) + os.pathsep + os.environ["PATH"],
        }
        self.entry = self.home / ".local/bin/labdock"
        self.skill = self.home / ".agents/skills/meshbus-labdock"
        self.curl = self.home / "curl"
        self.curl.write_text("""#!/bin/sh
for url do :; done
echo "$url" >> "$HOME/requests"
case "$url" in
    https://github.com/chihosin/labdock/releases/*/SHA256SUMS) cat "$HOME/release" ;;
    https://labdock.chihosin.ink/channels/*.json*) cat "$HOME/index" ;;
    https://github.com/chihosin/labdock/releases/download/*-builds/v*-install.sh) cat "$HOME/script" ;;
    https://github.com/chihosin/labdock/releases/download/*/install.sh) cat "$HOME/script" ;;
    *) exit 22 ;;
esac
""")
        self.curl.chmod(0o700)
        self.script = self.home / "script"
        self.script.write_text('echo "$1" > "$HOME/executed"\n')
        self.metadata("99.0.0")

    def metadata(self, version):
        digest = hashlib.sha256(self.script.read_bytes()).hexdigest()
        (self.home / "release").write_text(
            f"{digest}  install.sh\n{digest}  labdock-{version}-source.tar.gz\n"
        )

    def index(self, version):
        (self.home / "index").write_text(json.dumps({
            "schema": 1,
            "version": version,
            "sha256": hashlib.sha256(self.script.read_bytes()).hexdigest(),
        }, separators=(",", ":")))

    def test_channels(self):
        self.install()
        for channel in ("main", "nightly"):
            target = f"0.1.0-{channel}.489.1.g" + "a" * 40
            self.index(target)
            args = ("update", "--channel", channel)
            check = self.cli(*args, "--check")
            self.assertEqual(check["target"], target)
            self.assertTrue(check["available"])
            self.assertFalse((self.home / "executed").exists())
            self.assertEqual(self.cli(*args)["channel"], channel)
            (self.home / "executed").unlink()
            self.assertIn(f"/{channel}-builds/v{target}-install.sh", (self.home / "requests").read_text())
            self.index("1.2.3")
            self.cli(*args, ok=False)
            self.index(target)
            self.script.write_text('touch "$HOME/executed"\n# changed ' + channel)
            self.cli(*args, ok=False)
            self.assertFalse((self.home / "executed").exists())
        self.assertNotIn("api.github.com", (self.home / "requests").read_text())

    def test_ambiguous_checksums(self):
        self.install()
        sums = self.home / "release"
        sums.write_text(sums.read_text() * 2)
        self.cli("update", "--channel", "stable", ok=False)
        self.assertFalse((self.home / "executed").exists())

    def cli(self, *args, ok=True):
        if "--json" not in args:
            args = ("--json", *args)
        p = subprocess.run(
            [self.entry if self.entry.exists() else BIN, *args],
            check=False,
            env=self.env,
            capture_output=True,
            timeout=10,
        )
        self.assertEqual(p.returncode == 0, ok, p.stderr)
        return json.loads(p.stdout if ok else p.stderr)

    def install(self):
        subprocess.run(
            ["sh", "install.sh", "--binary", BIN],
            env=self.env,
            capture_output=True,
            check=True,
        )

    def test_update(self):
        self.install()
        self.assertTrue(self.cli("update", "--channel", "stable", "--check")["available"])
        self.assertFalse((self.home / "executed").exists())
        self.assertEqual(self.cli("update", "--channel", "stable")["event"], "updated")
        self.assertEqual((self.home / "executed").read_text().strip(), "--user")
        (self.home / "executed").unlink()
        self.script.write_text('touch "$HOME/executed"\n')
        self.cli("update", "--channel", "stable", ok=False)
        self.assertFalse((self.home / "executed").exists())
        self.metadata("0.0.0")
        current = subprocess.check_output([BIN, "--version"], text=True).split()[1]
        channel = current.partition("-")[2].split(".")[0]
        if channel in ("main", "nightly"):
            self.index(current)
        self.assertFalse(self.cli("update")["available"])
        self.assertFalse((self.home / "executed").exists())
        self.cli("update", "--version", "0.0.0")
        self.assertTrue((self.home / "executed").exists())
        self.assertIn("/download/v0.0.0/", (self.home / "requests").read_text())
        self.metadata("1.0.0-rc.1")
        self.cli("update", "--channel", "stable", ok=False)
        self.cli("update", "--version", "0.0.2", ok=False)
        self.cli("update", "--version", "v1.0.0-rc.1")
        self.cli("uninstall")
        self.assertFalse(self.entry.is_symlink())

    def test_local_actions(self):
        self.install()
        for cmd in [["uninstall"], ["update"], ["skill", "install"]]:
            self.cli("--endpoint", "127.0.0.1:1", *cmd, ok=False)
        self.assertTrue(self.entry.exists())
        self.assertFalse(self.skill.exists())
        self.assertFalse((self.home / "requests").exists())
        self.assertTrue(self.cli("update", "--channel", "stable", "--check", "--json")["available"])

    def test_unmanaged(self):
        self.cli("uninstall", ok=False)
        self.cli("update", "--channel", "stable", ok=False)
        self.assertFalse((self.home / "executed").exists())
        self.assertTrue(self.cli("update", "--channel", "stable", "--check")["available"])

    def test_skill(self):
        for _ in range(2):
            self.cli("skill", "install")
            for file in [
                "SKILL.md",
                "agents/openai.yaml",
                "serial.md",
                "flash.md",
                "recovery.md",
                "debug.md",
                "sharing.md",
            ]:
                self.assertEqual(
                    (self.skill / file).read_bytes(),
                    (Path(".agents/skills/meshbus-labdock") / file).read_bytes(),
                )
        self.cli("skill", "uninstall")
        self.assertFalse(self.skill.exists())
        self.cli("skill", "install")
        (self.skill / "SKILL.md").write_text("my edits")
        self.cli("skill", "install", ok=False)
        self.cli("skill", "uninstall", ok=False)
        self.assertEqual((self.skill / "SKILL.md").read_text(), "my edits")
        self.assertFalse((self.home / "requests").exists())
