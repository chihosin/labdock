import hashlib
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from test_service import BIN


def record(offset, kind, data):
    payload = bytes([len(data)]) + offset.to_bytes(2, "big") + bytes([kind]) + data
    return ":" + (payload + bytes([-sum(payload) & 255])).hex() + "\n"


class ProgramImage(unittest.TestCase):
    def test_esp_hex_uses_absolute_offsets_and_preserves_exact_sectors(self):
        with tempfile.TemporaryDirectory() as root:
            image = Path(root) / "app.ihex"
            base = Path(root) / "base.bin"
            old = bytes(range(256)) * 16
            base.write_bytes(old)
            prefix = record(0, 4, b"\0\x3f")
            end = record(0, 1, b"")
            first = record(0xF001, 0, b"xyz")
            last = record(0xFFFE, 0, b"!!")
            image.write_text(prefix + last + first + end)
            for chip in ("esp32c3", "esp32c6", "esp32s3"):
                args = [
                    BIN,
                    "image",
                    "--target",
                    chip,
                    image,
                    "--preserve-from",
                    f"{base}@0x3ff000",
                ]
                result = json.loads(subprocess.check_output(args))
                self.assertEqual(result["address"], 0x3FF000)
                self.assertEqual(result["previous_md5"], hashlib.md5(old).hexdigest())
                self.assertEqual(
                    result["sha256"],
                    hashlib.sha256(old[:1] + b"xyz" + old[4:-2] + b"!!").hexdigest(),
                )
            for bad in (
                prefix + first + first + end,
                prefix + last,
                prefix + last + end + first,
                prefix + record(0xFFFF, 0, b"xy") + end,
                prefix + last.replace("21", "31", 1) + end,
            ):
                image.write_text(bad)
                self.assertNotEqual(
                    subprocess.run(args, check=False, capture_output=True).returncode, 0
                )

    def test_esp_hex_zero_must_pass_boot_and_chip_validation(self):
        with tempfile.TemporaryDirectory() as root:
            image = Path(root) / "boot.hex"
            data = bytearray(4096)
            data[:4] = bytes([0xE9, 1, 2, 0x20])
            data[12], data[28], data[47] = 13, 4, 0xEF
            image.write_text(
                "".join(record(i, 0, data[i : i + 32]) for i in range(0, 4096, 32))
                + record(0, 1, b"")
            )
            result = json.loads(
                subprocess.check_output([BIN, "image", "--target", "esp32c6", image])
            )
            self.assertEqual(result["sha256"], hashlib.sha256(data).hexdigest())
            for chip in ("esp32c3", "nrf54l15"):
                self.assertNotEqual(
                    subprocess.run(
                        [BIN, "image", "--target", chip, image],
                        check=False,
                        capture_output=True,
                    ).returncode,
                    0,
                )

    def test_hex_and_bin_use_same_grant_bytes_and_refuse_holes(self):
        with tempfile.TemporaryDirectory() as root:
            image = Path(root) / "test.hex"
            raw = Path(root) / "test.bin"
            data = bytes(range(16))
            raw.write_bytes(data)
            prefix = record(0, 4, b"\0\x0e") + record(0xC000, 0, data[:8])
            suffix = record(0, 1, b"")
            image.write_text(prefix + record(0xC008, 0, data[8:]) + suffix)
            cmd = [BIN, "image", "--target", "nrf54l"]
            for arg in [image, str(raw) + "@0xec000"]:
                result = json.loads(subprocess.check_output([*cmd, arg]))
                self.assertEqual(result["address"], 0xEC000)
                self.assertEqual(result["sha256"], hashlib.sha256(data).hexdigest())
                self.assertEqual(result["size"], 16)
            for offset in (0xC007, 0xC009):
                image.write_text(prefix + record(offset, 0, data[8:]) + suffix)
                self.assertNotEqual(
                    subprocess.run(
                        [*cmd, image], check=False, capture_output=True
                    ).returncode,
                    0,
                )

    def test_c6_requires_valid_header_segments_and_whole_sectors(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "boot.bin"
            cmd = [BIN, "image", "--target", "esp32c6", str(path) + "@0"]
            data = bytearray(4096)
            data[:4] = bytes([0xE9, 1, 2, 0x20])
            data[4:8] = data[24:28] = (0x40800000).to_bytes(4, "little")
            data[12] = 13
            data[28] = 4
            data[47] = 0xEF
            path.write_bytes(data)
            result = json.loads(subprocess.check_output(cmd))
            self.assertEqual(result["size"], len(data))
            for i in [0, 3, 12, 28, 32, 47]:
                data[i] ^= 16 if i == 3 else 1
                path.write_bytes(data)
                self.assertNotEqual(
                    subprocess.run(cmd, check=False, capture_output=True).returncode, 0
                )
                data[i] ^= 16 if i == 3 else 1
            path.write_bytes(data[:-1])
            self.assertNotEqual(
                subprocess.run(cmd, check=False, capture_output=True).returncode, 0
            )

    def test_elf_uses_physical_address_and_rejects_wrong_cpu_or_truncation(self):
        import struct

        with tempfile.TemporaryDirectory() as root:
            elf = Path(root) / "marker.elf"
            cmd = [BIN, "image", "--target", "nrf54l15", elf]
            payload = bytes(range(16))
            header = struct.pack(
                "<16sHHIIIIIHHHHHH",
                b"\x7fELF\1\1\1",
                2,
                40,
                1,
                0,
                52,
                0,
                0,
                52,
                32,
                1,
                0,
                0,
                0,
            )
            segment = struct.pack("<8I", 1, 84, 0x20000000, 0xEC000, 16, 16, 5, 4)
            elf.write_bytes(header + segment + payload)
            out = json.loads(subprocess.check_output(cmd))
            self.assertEqual(out["address"], 0xEC000)
            self.assertEqual(out["sha256"], hashlib.sha256(payload).hexdigest())
            for malformed in (
                header[:18] + b"\xf3" + header[19:] + segment + payload,
                header + segment + payload[:-1],
            ):
                elf.write_bytes(malformed)
                self.assertNotEqual(
                    subprocess.run(cmd, check=False, capture_output=True).returncode, 0
                )

    def test_sector_overlay_preserves_neighbors_only_with_an_exact_base(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            base = root / "base.bin"
            piece = root / "piece.bin"
            second = root / "second.bin"
            original = bytes(range(256)) * 16
            base.write_bytes(original)
            piece.write_bytes(b"abc")
            second.write_bytes(b"END")
            cmd = [BIN, "image", "--target", "esp32c6"]
            a = f"{piece}@0x10007"
            b = f"{second}@0x10ffd"
            opt = ["--preserve-from", f"{base}@0x10000"]
            result = json.loads(subprocess.check_output([*cmd, *opt, b, a]))
            self.assertEqual(result["address"], 0x10000)
            self.assertEqual(result["size"], 4096)
            self.assertEqual(result["previous_md5"], hashlib.md5(original).hexdigest())
            expected = original[:7] + b"abc" + original[10:-3] + b"END"
            self.assertEqual(result["sha256"], hashlib.sha256(expected).hexdigest())
            for bad in [
                [a, b],
                [*opt, a, a],
                [*opt, a, f"{piece}@0x11001"],
                [*opt, a, f"{piece}@0x10006"],
            ]:
                self.assertNotEqual(
                    subprocess.run(
                        [*cmd, *bad], check=False, capture_output=True
                    ).returncode,
                    0,
                )
            base.write_bytes(original + b"\xff" * 4096)
            self.assertNotEqual(
                subprocess.run(
                    [*cmd, *opt, a], check=False, capture_output=True
                ).returncode,
                0,
            )

    def test_contiguous_multiple_inputs_are_one_exact_grant(self):
        with tempfile.TemporaryDirectory() as root:
            part = Path(root) / "part.bin"
            part.write_bytes(bytes(range(8)))
            cmd = [BIN, "image", "--target", "nrf54l15"]
            result = json.loads(
                subprocess.check_output([*cmd, f"{part}@0xec008", f"{part}@0xec000"])
            )
            self.assertEqual(result["size"], 16)
            self.assertEqual(
                result["sha256"], hashlib.sha256(bytes(range(8)) * 2).hexdigest()
            )
