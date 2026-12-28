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
    https://api.github.com/repos/chihosin/labdock/releases/*) cat "$HOME/release" ;;
    https://github.com/chihosin/labdock/releases/download/*/install.sh) cat "$HOME/script" ;;
    *) exit 22 ;;
esac
""")
        self.curl.chmod(0o700)
        self.script = self.home / "script"
        self.script.write_text('echo "$1" > "$HOME/executed"\n')
        self.metadata("99.0.0")

    def metadata(self, version, prerelease=False):
        (self.home / "release").write_text(
            json.dumps(
                {
                    "tag_name": "v" + version,
                    "draft": False,
                    "prerelease": prerelease,
                    "assets": [
                        {
                            "name": "install.sh",
                            "digest": "sha256:"
                            + hashlib.sha256(self.script.read_bytes()).hexdigest(),
                        }
                    ],
                }
            )
        )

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
        self.assertTrue(self.cli("update", "--check")["available"])
        self.assertFalse((self.home / "executed").exists())
        self.assertEqual(self.cli("update")["event"], "updated")
        self.assertEqual((self.home / "executed").read_text().strip(), "--user")
        (self.home / "executed").unlink()
        self.script.write_text('touch "$HOME/executed"\n')
        self.cli("update", ok=False)
        self.assertFalse((self.home / "executed").exists())
        self.metadata("0.0.0")
        self.assertFalse(self.cli("update")["available"])
        self.assertFalse((self.home / "executed").exists())
        self.cli("update", "--version", "0.0.0")
        self.assertTrue((self.home / "executed").exists())
        self.assertIn("/tags/v0.0.0", (self.home / "requests").read_text())
        self.metadata("1.0.0-rc.1", True)
        self.cli("update", ok=False)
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
        self.assertTrue(self.cli("update", "--check", "--json")["available"])

    def test_unmanaged(self):
        self.cli("uninstall", ok=False)
        self.cli("update", ok=False)
        self.assertFalse((self.home / "executed").exists())
        self.assertTrue(self.cli("update", "--check")["available"])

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
