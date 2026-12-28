import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from test_image import record
from test_service import BIN

sys.path.append(str(Path(__file__).resolve().parents[2] / "tools/lab"))
from images import make_elf


class Lab(unittest.TestCase):
    def execute(self, case, ok=True):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            file = root / "case.json"
            file.write_text(json.dumps(dict(profile="S", run="unit") | case))
            result = subprocess.run(
                [BIN, "lab", "run", "--case-file", file, "--out", root / "out"],
                capture_output=True,
                text=True,
                timeout=15,
            )
            if not ok:
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse((root / "out/record.json").exists())
                return
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(result.stdout)

    def test_catalog(self):
        result = self.execute(dict(case="B01", fixture="catalog"))
        golden = Path(__file__).resolve().parents[1] / "fixtures/catalog.json"
        self.assertEqual(result["catalog"], json.loads(golden.read_text()))
        targets = result["catalog"]["targets"]
        self.assertEqual(
            [x["name"] for x in targets], ["nRF54L15", "esp32c3", "esp32c6", "esp32s3"]
        )
        self.assertEqual([x["name"] for x in targets[-1]["cores"]], ["cpu0", "cpu1"])
        self.assertFalse(result["hardware_qualified"])
        self.execute(dict(case="B01", fixture="catalog", device="/dev/tty"), False)

    def test_images(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / "fixture.elf"
            case = dict(case="B01A", fixture="image", image=str(file))
            for size in [2 << 20, 128 << 20]:
                make_elf(file, size)
                result = self.execute(case)
                self.assertEqual(
                    result["segments"],
                    [
                        dict(
                            address=4096,
                            size=4,
                            sha256="9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
                        )
                    ],
                )
            for offset, addr in [
                (0xFFFFFFFF, 4096),
                (128, 0xFFFFFFFE),
                (128, 0),
                (128, 0x20000000),
            ]:
                make_elf(file, 2 << 20, offset, addr)
                self.execute(case, False)

    def test_usb_binding(self):
        observation = dict(
            device="hub1-port2",
            generation=4,
            vid=6790,
            pid=20513,
            interface=3,
            serial="4142",
            transport="bulk",
        )
        case = dict(
            case="B01A",
            fixture="identity",
            observation=observation,
            candidates=[observation],
            opened=observation,
        )
        self.assertEqual(self.execute(case)["selection"], "unique_fixture")
        for mismatch in (
            dict(device="replacement"),
            dict(generation=5),
            dict(interface=4),
            dict(transport="hid"),
            dict(serial="AB"),
        ):
            self.execute(case | dict(opened=observation | mismatch), False)
        for serial in ("4142", "AB"):
            other = observation | dict(device="unpublished", serial=serial)
            self.execute(case | dict(candidates=[other, observation]), False)
        weak = observation | dict(serial="")
        self.execute(
            case | dict(observation=weak, candidates=[weak], opened=weak), False
        )

    def test_hex_segment_limit_counts_ranges_not_alternating_records(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / "fixture.hex"
            case = dict(case="B01A", fixture="image", image=str(file))
            eof = record(0, 1, b"")
            file.write_text(
                "".join(
                    record(base + offset, 0, b"x")
                    for offset in range(2049)
                    for base in (4096, 8192)
                )
                + eof
            )
            segments = self.execute(case)["segments"]
            self.assertEqual(
                [(s["address"], s["size"]) for s in segments],
                [(4096, 2049), (8192, 2049)],
            )
            file.write_text(
                "".join(record(4096 + i * 2, 0, b"x") for i in range(4097)) + eof
            )
            self.execute(case, False)

    def test_hex_and_bin(self):
        with tempfile.TemporaryDirectory() as tmp:
            file = Path(tmp) / "fixture.hex"
            case = dict(case="B01A", fixture="image", image=str(file))
            a = record(4096, 0, b"test")
            b = record(0, 4, b"\x00\x01") + record(4, 0, b"demo")
            eof = record(0, 1, b"")
            file.write_text(a + b + eof)
            segments = self.execute(case)["segments"]
            self.assertEqual(
                [(s["address"], s["size"]) for s in segments], [(4096, 4), (65540, 4)]
            )
            for text in [
                a + a + eof,
                a,
                a + eof + b,
                a.replace("74", "75") + eof,
                record(0, 4, b"\xff\xff") + a + eof,
                record(0, 0, b"test") + eof,
                a.replace(":04", ":+4") + eof,
            ]:
                with self.subTest(text=text):
                    file.write_text(text)
                    self.execute(case, False)
            file = file.with_suffix(".bin")
            file.write_bytes(b"test")
            case.update(image=str(file))
            self.assertEqual(
                self.execute(case | dict(address=4096))["segments"], segments[:1]
            )
            for bad in [
                {},
                dict(address=0),
                dict(address=0x17FFFD),
                dict(address=2**64 - 1),
            ]:
                self.execute(case | bad, False)
