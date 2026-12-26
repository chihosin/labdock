import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

import bundle


class Bundle(unittest.TestCase):
    def test_dependency_and_architecture(self):
        header = bytes.fromhex("cffaedfe0c0000010000000002000000")
        bundle.mac_check(
            header, "labdock:\n\t/usr/lib/libSystem.B.dylib (compatibility)\n"
        )
        for prefix, deps in (
            (b"bad", "\t/usr/lib/libSystem.B.dylib"),
            (header, "\t@rpath/libusb.dylib"),
            (header, "\t/usr/local/lib/libusb.dylib"),
            (header, ""),
        ):
            with self.assertRaises(ValueError):
                bundle.mac_check(prefix, "labdock:\n" + deps)

    def test_delivery_contents(self):
        with TemporaryDirectory() as d:
            out = Path(d)
            for path in bundle.PAYLOAD:
                f = out / path
                f.parent.mkdir(exist_ok=True)
                f.write_bytes(b"verified")
            bundle.seal(out)
            bundle.verify(out)
            binary = out / "linux-arm64/labdock"
            binary.write_bytes(b"changed")
            with self.assertRaises(ValueError):
                bundle.verify(out)
            binary.write_bytes(b"verified")
            helper = binary.with_name("helper")
            helper.write_bytes(b"")
            with self.assertRaises(ValueError):
                bundle.verify(out)
            helper.unlink()
            binary.unlink()
            binary.symlink_to(out / "manifest.json")
            with self.assertRaises(ValueError):
                bundle.verify(out)
