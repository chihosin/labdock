import hashlib
import io
from pathlib import Path
import tarfile
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import probes


class PatchedSource(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.name = "probe-rs"
        self.tree = root / "work" / self.name
        self.tree.parent.mkdir()
        (root / "crates").mkdir()
        stem = f"{self.name}-{probes.VERSION}"
        self.archive = root / "crates" / f"{stem}.crate"
        with tarfile.open(self.archive, "w:gz") as crate:
            info = tarfile.TarInfo(f"{stem}/lib.rs")
            info.size = 4
            crate.addfile(info, io.BytesIO(b"old\n"))
        self.diff = root / f"{self.name}.patch"
        self.diff.write_text("--- a/lib.rs\n+++ b/lib.rs\n@@ -1 +1 @@\n-old\n+new\n")
        sha = hashlib.sha256(self.archive.read_bytes()).hexdigest()
        self.enterContext(
            patch.multiple(
                probes,
                ROOT=root,
                PATCHES=root,
                DEST=self.tree.parent,
                CHECKSUMS={self.name: sha},
            )
        )
        self.enterContext(
            patch.object(probes, "urlopen", side_effect=AssertionError("network"))
        )

    def test_offline_rebuild_and_drift(self):
        self.assertEqual(probes.prepare(self.name), self.archive)
        file = self.tree / "lib.rs"
        self.assertEqual(file.read_text(), "new\n")
        before = file.stat().st_ino
        probes.prepare(self.name)
        self.assertEqual(file.stat().st_ino, before)
        file.write_text("changed\n")
        with self.assertRaisesRegex(ValueError, "stale"):
            probes.prepare(self.name, check=True)
        self.assertEqual(file.read_text(), "changed\n")
        probes.prepare(self.name)
        self.diff.write_text(self.diff.read_text().replace("+new", "+another"))
        with self.assertRaisesRegex(ValueError, "stale"):
            probes.prepare(self.name, check=True)

    def test_wrong_archive_stops_before_patch(self):
        self.archive.write_bytes(b"invalid")
        with self.assertRaisesRegex(ValueError, "checksum"):
            probes.prepare(self.name)
        self.assertFalse(self.tree.exists())
