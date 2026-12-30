import os
import shutil
import struct
import subprocess
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import probes
import release
import sources


class Release(unittest.TestCase):
    def test_only_reviewed_archives_use_workspace_license(self):
        name = Path("probe-rs-0.32.0.crate")
        self.assertIn(b"Apache License", sources.workspace_notice(name, "MIT OR Apache-2.0"))
        with self.assertRaises(ValueError):
            sources.workspace_notice(name, "MIT")
        with self.assertRaises(ValueError):
            sources.workspace_notice(Path("probe-rs-0.33.0.crate"), "Apache-2.0")

    def test_worktree_rename_preserves_strict_release_inputs(self):
        with tempfile.TemporaryDirectory() as d, patch.object(sources, "ROOT", Path(d)):
            root = Path(d)
            subprocess.run(["git", "init", "-q"], cwd=d, check=True)
            for name in (
                "Cargo.toml",
                "Cargo.lock",
                "build.rs",
                "src/main.rs",
                "LICENSE",
                "install.sh",
                ".agents/skills/labdock/SKILL.md",
                ".agents/skills/labdock/agents/openai.yaml",
                *(
                    f".agents/skills/labdock/{name}.md"
                    for name in ("serial", "flash", "recovery", "debug", "sharing")
                ),
                "packaging/openwrt/setup.sh",
                *probes.INPUTS,
                "src/old.rs",
                "engineering/plans/active/private.md",
            ):
                file = root / name
                file.parent.mkdir(parents=True, exist_ok=True)
                file.touch()
            subprocess.run(["git", "add", "-f", "."], cwd=d, check=True)
            (root / "src/old.rs").rename(root / "src/new.rs")
            with self.assertRaisesRegex(ValueError, "regular source file"):
                sources.project_files(False)
            files = sources.project_files(True)
            self.assertIn(Path("src/new.rs"), files)
            self.assertNotIn(Path("src/old.rs"), files)
            self.assertNotIn(Path("engineering/plans/active/private.md"), files)
            for required in ("build.rs", "src/main.rs", *probes.INPUTS):
                (root / required).unlink()
                with self.assertRaisesRegex(ValueError, "missing release input"):
                    sources.project_files(True)
                (root / required).touch()

    def test_tags(self):
        for tag in ["v1.2.3", "v0.1.0-rc.2", "v1.0.0-beta"]:
            self.assertTrue(release.TAG.fullmatch(tag))
        for tag in [
            "v",
            "v01.2.3",
            "v1.2",
            "v1.2.3-..",
            "v1.2.3-rc.01",
            "v2.0.1/other",
            "v1.2.3\n",
        ]:
            self.assertFalse(release.TAG.fullmatch(tag))

    def test_reject_local_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "labdock"
            binary.write_bytes(
                bytes.fromhex("cffaedfe0c0000010000000002000000")
                + b"/Users/builder/.cargo/registry/src/"
            )
            with self.assertRaisesRegex(ValueError, "build path"):
                release.check_binary(binary, "macos", "arm64")

    def test_only_the_intact_embedded_algorithm_is_exempt(self):
        import hashlib

        header = bytes.fromhex("cffaedfe0c0000010000000002000000")
        blob = b"fixture/home/upstream/data"
        spec = (blob.index(b"/home/"), len(blob), hashlib.sha256(blob).hexdigest())
        with tempfile.TemporaryDirectory() as tmp, patch.object(release, "TI_ALGORITHMS", [spec]):
            binary = Path(tmp) / "labdock"
            binary.write_bytes(header + blob)
            release.check_binary(binary, "macos", "arm64")
            for data in (blob[:-1], blob + b"/home/builder", blob.replace(b"data", b"test")):
                binary.write_bytes(header + data)
                with self.assertRaisesRegex(ValueError, "build path"):
                    release.check_binary(binary, "macos", "arm64")

    def test_linux_segments(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "labdock"
            data = bytearray(120)
            data[:6] = b"\x7fELF\x02\x01"
            struct.pack_into("<H", data, 18, 183)
            struct.pack_into("<Q", data, 32, 64)
            struct.pack_into("<HH", data, 54, 56, 1)
            for flags, size, reason in [(1, 121, "truncated"), (4, 120, "executable")]:
                struct.pack_into("<IIQQQQ", data, 64, 1, flags, 0, 0, 0, size)
                binary.write_bytes(data)
                with self.assertRaisesRegex(ValueError, reason):
                    release.check_binary(binary, "linux", "arm64")

    def test_openwrt_archive_reproducible(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp) / "labdock"
            binary.write_bytes(b"stub")
            archive = Path(tmp) / "labdock-openwrt-arm64.tar.gz"
            with patch("time.time", return_value=1700000000):
                release.openwrt_archive(binary, archive)
            first = release.digest(archive)
            with patch("time.time", return_value=1700000001):
                release.openwrt_archive(binary, archive)
            self.assertEqual(first, release.digest(archive))

    def test_luci_archive_ignores_local_files_and_rejects_links(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            tree = shutil.copytree(release.OPENWRT, root / "openwrt")
            binary = root / "labdock"
            binary.write_bytes(b"stub")
            out = root / "archive.tar.gz"
            local = tree / "luci/root/backup"
            local.write_bytes(b"private")
            with patch.object(release, "OPENWRT", tree):
                release.openwrt_archive(binary, out)
                with tarfile.open(out) as archive:
                    self.assertNotIn("luci/backup", archive.getnames())
                    self.assertEqual(len(archive.getnames()), 7)
                rpc = tree / "luci/root/usr/libexec/rpcd/labdock"
                rpc.unlink()
                rpc.symlink_to(local)
                with self.assertRaisesRegex(ValueError, "linked"):
                    release.openwrt_archive(binary, out)

    def test_reject_wrong_architecture(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "wrong"
            path.write_bytes(b"\x7fELF\x02\x01" + bytes(12) + b"\x3e\0" + bytes(100))
            with self.assertRaisesRegex(ValueError, "architecture"):
                release.check_binary(path, "linux", "arm64")
            with self.assertRaisesRegex(ValueError, "Mach-O"):
                release.check_binary(path, "macos", "x86_64")


class OpenWrt(unittest.TestCase):
    """Exercise the release transaction in a private tree with a simulated owner."""

    def tool(self, name, text):
        path = self.tmp / name
        path.write_text("#!/bin/sh\nset -eu\n" + text)
        path.chmod(0o755)

    def setUp(self):
        self.tmp = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.live = self.tmp / "system"
        self.live.mkdir()
        for directory in [
            "tmp",
            "etc/init.d",
            "usr/lib",
            "usr/bin",
            "lib/functions",
            "www/luci-static",
        ]:
            (self.live / directory).mkdir(parents=True, exist_ok=True)
        (self.live / "lib/functions/procd.sh").touch()
        self.tool("id", "echo 0")
        self.tool("ip", "echo '    inet 100.64.0.8/32'")
        self.tool("sleep", ":")
        self.tool(
            "tr",
            """if [ "$2" = "[:space:]" ]; then echo ' '; else exec /usr/bin/tr "$@"; fi""",
        )
        self.tool("rpcd", ":")
        (self.tmp / "rpcd").rename(self.live / "etc/init.d/rpcd")
        self.tool(
            "labdock.init",
            """
echo "$1" >>events
if [ "$1" = start ]; then
    if [ -f fail-start ]; then rm fail-start; exit 1; fi
    echo "running-$$" >instance
    rm -f drained
fi
""",
        )
        self.tool(
            "jsonfilter",
            """
case "$2" in
    @.tasks) if [ -f active ] || [ -f completed ]; then echo '[ {} ]'; else echo '[ ]'; fi ;;
    '@.tasks[*].state') if [ -f active ]; then echo running; else echo succeeded; fi ;;
    '@.interfaces[*].operation') if [ -f busy ]; then echo serial; fi ;;
    @.pending) if [ -f pending ]; then echo 1; else echo 0; fi ;;
    @.instance) cat instance ;;
    @.revision) echo abc ;;
    @.endpoint) echo 100.64.0.8:48200 ;;
    @.draining) if [ -f drained ]; then echo true; else echo false; fi ;;
    @.ok|@.running) echo true ;;
    *) exit 1 ;;
esac
""",
        )
        self.tool(
            "labdock",
            """
if [ "$1" = --version ]; then exit 0; fi
case "$3" in
    drain) touch drained; echo drain >>events ;;
    stop) echo stopped >>events ;;
esac
echo '{}'
""",
        )
        template = (release.OPENWRT / "setup.sh").read_text()
        template = template.replace("prefix=''", f"prefix='{self.live}'")
        (self.tmp / "setup.sh").write_text(template)
        (self.tmp / "luci").symlink_to(release.OPENWRT / "luci/root")
        self.labdock = self.live / "usr/lib/labdock/labdock"
        self.base = self.live / "etc/labdock"
        self.events = self.tmp / "events"

    def install(self, *args, ok=True):
        result = subprocess.run(
            ["sh", "setup.sh", *args],
            cwd=self.tmp,
            env=os.environ | {"PATH": str(self.tmp) + os.pathsep + os.environ["PATH"]},
            capture_output=True,
            timeout=10,
            check=False,
        )
        self.assertEqual(result.returncode == 0, ok, result.stderr)

    def test_install_upgrade_busy_and_restore(self):
        self.install()
        self.assertEqual(self.events.read_text(), "start\nenable\n")
        self.assertEqual((self.base / "address").read_text(), "100.64.0.8:48200\n")
        self.assertTrue((self.live / "usr/libexec/rpcd/labdock").is_file())
        self.assertEqual(
            (self.live / "usr/bin/labdock").resolve(), self.labdock.resolve()
        )
        saved = self.base / "state/clients.json"
        saved.write_text("preserve")
        self.install()
        original = self.labdock.read_bytes()
        candidate = self.tmp / "labdock"
        candidate.write_bytes(original + b"# updated\n")
        for flag in ["busy", "pending", "active"]:
            (self.tmp / flag).touch()
            self.install(ok=False)
            (self.tmp / flag).unlink()
            self.assertEqual(self.labdock.read_bytes(), original)
        self.assertEqual(self.events.read_text(), "start\nenable\n")
        (self.tmp / "completed").touch()
        (self.tmp / "fail-start").touch()
        self.install(ok=False)
        self.assertEqual(self.labdock.read_bytes(), original)
        self.assertTrue(self.events.read_text().endswith("stop\nstart\n"))
        self.install()
        self.assertTrue(self.events.read_text().endswith("drain\nstopped\nstart\n"))
        self.assertEqual(self.labdock.read_bytes(), candidate.read_bytes())
        self.assertEqual(saved.read_text(), "preserve")

    def test_bad_copy_blocks_upgrade_before_drain(self):
        self.install()
        original = self.labdock.read_bytes()
        (self.tmp / "labdock").write_bytes(original + b"# update\n")
        self.tool(
            "cp",
            """
/bin/cp "$@"
case "${3:-}" in */rollback.*/labdock) echo damaged >>"$3" ;; esac
""",
        )
        self.install(ok=False)
        self.assertEqual(self.events.read_text(), "start\nenable\n")
        self.assertEqual(self.labdock.read_bytes(), original)

    def test_stop_failure_blocks_rollback(self):
        self.install()
        init = self.tmp / "labdock.init"
        init.write_text("#!/bin/sh\nexit 1\n")
        self.install(ok=False)
        self.assertEqual(
            (self.live / "etc/init.d/labdock").read_bytes(), init.read_bytes()
        )
        self.assertEqual(self.events.read_text().count("start\n"), 1)

    def test_changed_backup_never_restarted(self):
        self.install()
        init = self.tmp / "labdock.init"
        init.write_text(
            """#!/bin/sh
if [ "$1" = start ]; then
    file=$(find system/usr/lib/labdock/rollback.* -type f -path '*/usr/lib/labdock/labdock')
    echo damaged >>"$file"
    exit 1
fi
"""
        )
        self.install(ok=False)
        self.assertNotIn(b"damaged", self.labdock.read_bytes())
        self.assertEqual(self.events.read_text().count("start\n"), 1)

    def test_headless_preserves_unrelated_cli(self):
        (self.live / "www/luci-static").rmdir()
        entry = self.live / "usr/bin/labdock"
        entry.write_text("owned by another package")
        self.install()
        self.assertFalse((self.live / "usr/libexec/rpcd/labdock").exists())
        self.assertEqual(entry.read_text(), "owned by another package")

    def test_refuse_unavailable_address(self):
        self.install("100.64.0.99:48200", ok=False)
        self.assertFalse(self.base.exists())
        self.assertFalse(self.events.exists())

    def test_failed_first_start_allows_retry(self):
        (self.tmp / "fail-start").touch()
        self.install(ok=False)
        self.assertFalse(self.labdock.exists())
        self.assertFalse((self.live / "etc/init.d/labdock").exists())
        self.assertFalse((self.live / "usr/libexec/rpcd/labdock").exists())
        self.assertFalse(self.base.exists())
        self.install()
        self.assertTrue(self.labdock.exists())

    def test_reinstall_preserving_configuration(self):
        self.install()
        saved = self.base / "state/clients.json"
        saved.write_text("paired")
        addr = (self.base / "address").read_bytes()
        (self.tmp / "pending").touch()
        self.install("--uninstall", ok=False)
        self.assertTrue(self.labdock.exists())
        (self.tmp / "pending").unlink()
        self.install("--uninstall")
        self.assertFalse(self.labdock.exists())
        self.assertFalse((self.live / "usr/bin/labdock").is_symlink())
        self.assertFalse((self.live / "usr/libexec/rpcd/labdock").exists())
        self.install()
        self.assertEqual(saved.read_text(), "paired")
        self.assertEqual((self.base / "address").read_bytes(), addr)
        self.assertTrue(self.labdock.exists())

    def test_recheck_busy_can_retry_own_drain_only(self):
        self.install()
        self.labdock.write_text(
            self.labdock.read_text().replace("touch drained;", "touch drained busy;")
        )
        self.install(ok=False)
        (self.tmp / "busy").unlink()
        self.install()
        self.assertTrue(self.events.read_text().endswith("stopped\nstart\n"))
        (self.tmp / "drained").touch()
        self.install(ok=False)

    def test_refused_drain_does_not_fill_disk(self):
        self.install()
        with (self.tmp / "labdock").open("a") as f:
            f.write("# next\n")
        (self.tmp / "drained").touch()
        self.install(ok=False)
        self.assertFalse(list(self.labdock.parent.glob("rollback.*")))
        self.assertEqual(self.events.read_text(), "start\nenable\n")

    def test_prune_verified_backups_only(self):
        self.install()
        root = self.labdock.parent
        bad = root / "rollback.abcdefgh"
        bad.mkdir()
        (bad / "labdock").write_text("preserve")
        for _ in range(3):
            with (self.tmp / "labdock").open("a") as f:
                f.write("# next\n")
            self.install()
        self.assertEqual(len(list(root.glob("rollback.*"))), 2)
        self.assertEqual((bad / "labdock").read_text(), "preserve")

    def test_modified_ui_blocks_uninstall(self):
        self.install()
        ui = self.live / "usr/libexec/rpcd/labdock"
        ui.write_text("local changes")
        self.install("--uninstall", ok=False)
        self.assertEqual(ui.read_text(), "local changes")
        self.assertEqual(self.events.read_text(), "start\nenable\n")

    def test_preserved_state_survives_failed_reinstall(self):
        self.install()
        saved = self.base / "state/clients.json"
        saved.write_text("paired")
        self.install("--uninstall")
        (self.tmp / "fail-start").touch()
        self.install(ok=False)
        self.assertEqual(saved.read_text(), "paired")
        self.assertTrue((self.base / "address").is_file())
        self.install()
