"""Exercise the user installer in a disposable HOME."""

import hashlib
import os
import subprocess
import tempfile
import unittest
from pathlib import Path


class UserInstall(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory())) / "home dir"
        self.home.mkdir()
        self.entry = self.home / ".local/bin/labdock"
        self.root = self.home / ".local/share/meshbus-labdock"
        self.binary = self.home / "build"

    def install(self, *args, ok=True):
        p = subprocess.run(
            ["sh", "install.sh", *args],
            env=os.environ | {"HOME": str(self.home)},
            capture_output=True,
            timeout=5,
            check=False,
        )
        self.assertEqual(p.returncode == 0, ok, p.stderr)
        return p

    def test_upgrade_repeat_and_rollback(self):
        state = self.home / ".local/state/meshbus-labdock/hosts.json"
        state.parent.mkdir(parents=True)
        state.write_bytes(b"existing credentials")
        for version in ["a", "b", "b", "a"]:
            self.binary.write_text(f"#!/bin/sh\necho labdock {version}\n")
            self.install("--binary", self.binary)
            self.assertEqual(self.entry.read_bytes(), self.binary.read_bytes())
            self.assertEqual(state.read_bytes(), b"existing credentials")
        self.assertEqual(len(list((self.root / "releases").iterdir())), 2)
        self.assertTrue(self.entry.is_symlink())
        self.assertTrue((self.root / "current").is_symlink())
        self.binary.write_text("#!/bin/sh\nexit 2\n")
        self.install("--binary", self.binary, ok=False)
        self.assertIn("labdock a", self.entry.read_text())

    def test_collision(self):
        self.entry.parent.mkdir(parents=True)
        self.entry.write_text("existing")
        self.install("--binary", self.entry, ok=False)
        self.assertEqual(self.entry.read_text(), "existing")

    def test_checksum_before_execution(self):
        targets = ["linux-arm64", "macos-arm64", "linux-x86_64", "macos-x86_64"]
        for target in targets:
            binary = self.home / target / "labdock"
            binary.parent.mkdir()
            binary.write_text('#!/bin/sh\ntouch "$HOME/executed"\necho labdock test\n')
        sums = self.home / "SHA256SUMS"
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        sums.write_text("".join(f"{digest}  {t}/labdock\n" for t in targets))
        pin = hashlib.sha256(sums.read_bytes()).hexdigest()
        self.install("--bundle", self.home, "--sha256", "0" * 64, ok=False)
        self.assertFalse((self.home / "executed").exists())
        self.install("--bundle", self.home, "--sha256", pin)
        self.assertTrue((self.home / "executed").exists())
        (self.home / "executed").unlink()
        for binary in self.home.glob("*-*/labdock"):
            binary.write_text(binary.read_text() + "# modified\n")
        self.install("--bundle", self.home, "--sha256", pin, ok=False)
        self.assertFalse((self.home / "executed").exists())

    def test_prune_uninstall_and_path_conflict(self):
        from unittest.mock import patch

        other = self.home / "other"
        other.mkdir()
        old = other / "labdock"
        old.write_text("#!/bin/sh\necho old")
        old.chmod(0o755)
        state = self.home / ".local/state/meshbus-labdock/hosts.json"
        state.parent.mkdir(parents=True)
        state.write_text("paired")
        with patch.dict(
            os.environ, PATH=f"{other}:{self.entry.parent}:" + os.environ["PATH"]
        ):
            for version in "abcc":
                self.binary.write_text(f"#!/bin/sh\necho labdock {version}\n")
                p = self.install("--binary", self.binary)
                self.assertIn(os.fsencode(old), p.stderr)
        releases = self.root / "releases"
        self.assertEqual(len(list(releases.iterdir())), 2)
        foreign = releases / ("d" * 64)
        foreign.mkdir()
        (foreign / "labdock").write_text("foreign")
        self.install("--uninstall")
        self.assertFalse(self.entry.is_symlink())
        self.assertFalse((self.root / "current").is_symlink())
        self.assertEqual(list(releases.iterdir()), [foreign])
        self.assertTrue(old.exists())
        self.assertEqual(state.read_text(), "paired")
        self.install("--binary", self.binary)

    def test_unmanaged_current_link(self):
        self.root.mkdir(parents=True)
        current = self.root / "current"
        current.symlink_to(self.home)
        self.binary.write_text("#!/bin/sh\necho labdock test\n")
        self.install("--binary", self.binary, ok=False)
        self.install("--uninstall", ok=False)
        self.assertEqual(current.readlink(), self.home)

    def test_install_lock(self):
        self.root.mkdir(parents=True)
        (self.root / "install.lock").mkdir()
        self.binary.write_text("#!/bin/sh\necho labdock version\n")
        self.install("--binary", self.binary, ok=False)
        self.assertFalse(self.entry.is_symlink())
