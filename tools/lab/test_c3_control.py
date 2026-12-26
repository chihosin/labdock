import struct
import unittest

from c3_control import check_step


class Control(unittest.TestCase):
    def test_marker_step_wrap_and_independent_release(self):
        step = {
            "held": [0, 0, 0, 1 << 31],
            "stepped": [0, 0, 0, 1 << 31],
            "a0": [0xFFFFFFFF, 0],
            "ram": [0xFFFFFFFF],
            "pc": [0x420031DC, 0x420031E0],
            "ra": 0x420008BE,
            "sp": 0x3FC8A6C0,
            "cause": 4,
        }

        def row(n):
            return [0x4333524D, n, n + 15, 0]

        data = {
            "core": 0,
            "running": True,
            "step": step,
            "heartbeats": [row(i) for i in range(3, 6)],
        }
        outside = struct.pack("<8I", *row(6), *row(7))
        self.assertEqual(check_step(data, outside), (3, 7))
        for change in [
            {"a0": [0xFFFFFFFF, 1]},
            {"ram": [0]},
            {"cause": 2},
            {"ra": 0},
            {"sp": 1},
            {"stepped": [1, 0, 0, 1 << 31]},
        ]:
            with self.assertRaises(ValueError):
                check_step(data | {"step": step | change}, outside)
        for bad in (
            outside[:-1],
            struct.pack("<8I", *row(1), *row(2)),
            struct.pack("<8I", *row(6), *row(6)),
        ):
            with self.assertRaises(ValueError):
                check_step(data, bad)

    def test_gdb_response_must_confirm_ram_step_and_detach(self):
        from c3_control import check_gdb

        step = {
            "pc": [0x420031DC, 0x420031E0],
            "a0": [41, 42],
            "ra": 0x420008BE,
            "sp": 0x3FC8A690,
            "ram": [41],
        }
        values = [step["pc"][0], step["ra"], step["sp"], 41, step["pc"][1], 42]
        text = "".join(f"${i} = {v:#x}\n" for i, v in enumerate(values, 1))
        text += "0x3fc8b798 <heartbeat>:\t0x00000029\n[Inferior 1 (Remote target) detached]\n"
        check_gdb(text, step)
        for bad in [
            text.replace("0x00000029", "0x0000002a"),
            text.replace("0x420031e0", "0x420031dc"),
            text.replace("detached", "exited"),
        ]:
            with self.assertRaises(ValueError):
                check_gdb(bad, step)

    def test_no_step_exit_rejects_hidden_steps_and_wrong_disposition(self):
        from c3_control import check_no_step

        values = [0, 0, 0, 1 << 31]
        report = {
            "abandoned": True,
            "step": {"detached": True, "held": values, "stepped": values},
        }
        check_no_step(report, True)
        with self.assertRaises(ValueError):
            check_no_step(report, False)
        report["step"]["pc"] = [0x420031DC, 0x420031E0]
        with self.assertRaises(ValueError):
            check_no_step(report, True)

    def test_program_matches_real_write_receipt_and_fresh_boot(self):
        import json

        from c3_control import check_program
        from gates import digest

        image = b"c" * 4096
        action = {
            "type": "esp_program",
            "target": "esp32c3",
            "address": 0,
            "size": len(image),
            "sha256": digest(image),
            "previous_md5": "1" * 32,
            "c3_wake": True,
        }
        payload = {
            "interface": "serial-a",
            "files": [
                {
                    "format": "bin",
                    "address": 0,
                    "size": len(image),
                    "sha256": digest(image),
                }
            ],
            "options": {"target": "esp32c3", "erase_all": False},
        }
        fp = digest(
            json.dumps(
                payload["options"]
                | {"interface": "serial-a", "files": payload["files"]},
                sort_keys=True,
            ).encode()
        )
        receipt = dict(
            **payload,
            state="succeeded",
            task_id="job",
            managed_esp=True,
            strong_identity=True,
            fingerprint=fp,
            target="esp32c3",
        )
        task = dict(
            **payload,
            state="succeeded",
            id="job",
            verification="rom_md5",
            programmed=True,
            fixture_only=False,
            fingerprint=fp,
        )
        boot = struct.pack("<8I", 0x4333524D, 1, 42, 0, 0x4333524D, 2, 43, 0)
        self.assertEqual(check_program(action, receipt, task, image, boot), (1, 2))
        for override in [
            {"programmed": False},
            {"verification": "unknown"},
            {"id": "other"},
            {"options": {"target": "esp32c3", "erase_all": True}},
        ]:
            with self.assertRaises(ValueError):
                check_program(action, receipt, task | override, image, boot)
        with self.assertRaises(ValueError):
            check_program(action, receipt, task, image[:-1], boot)
        with self.assertRaises(ValueError):
            check_program(action, receipt, task, image, boot[16:] + boot[:16])
