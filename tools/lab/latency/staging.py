"""Measure logical bytes with real ELF payloads and packaging's simulated owner."""

import gzip
import shutil
import sys
import tarfile
import unittest
from pathlib import Path

import test_release


class Staging(test_release.OpenWrt):
    def test_staging(self):
        def size(tree):
            return sum(
                path.stat().st_size
                for path in tree.rglob("*")
                if path.is_file() and not path.is_symlink()
            )

        template = self.tmp / "setup.sh"
        (self.tmp / "labdock").rename(self.tmp / "owner")
        s = template.read_text().replace('"$bin/labdock" rpcd', "./owner rpcd")
        s = s.replace("./labdock --version", "./owner --version")
        s = s.replace(
            'cmp "$1" "$stage"',
            """cmp "$1" "$stage"
    wc -c <"$stage" >>samples""",
        )
        template.write_text(s)
        candidate = self.tmp / "labdock"
        shutil.copyfile(previous, candidate)
        self.install()
        with tarfile.open(bundle) as archive:
            payload = archive.extractfile("labdock").read()
            candidate.write_bytes(payload)
            extracted = sum(entry.size for entry in archive)
        print("archive plus extraction", bundle.stat().st_size + extracted)
        for data in (previous.read_bytes(), payload):
            print(
                "ELF and gzip -9",
                len(data),
                len(gzip.compress(data, compresslevel=9, mtime=0)),
            )
        samples = self.tmp / "samples"
        samples.write_bytes(b"")
        (self.tmp / "fail-start").touch()
        self.install(ok=False)
        self.assertEqual(self.labdock.read_bytes(), previous.read_bytes())
        self.install()
        self.assertEqual(self.labdock.read_bytes(), payload)
        rollback = list(self.labdock.parent.glob("rollback.????????"))
        self.assertEqual(len(rollback), 1)
        self.assertEqual(max(map(int, samples.read_text().splitlines())), len(payload))
        print("largest .next", len(payload), "retained backup", size(rollback[0]))


if __name__ == "__main__":
    previous, bundle = map(Path, sys.argv[1:])
    unittest.main(argv=[sys.argv[0], "Staging.test_staging"])
