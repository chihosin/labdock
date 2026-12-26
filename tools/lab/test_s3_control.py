import struct
import unittest

from s3_control import check_liveness


class Control(unittest.TestCase):
    def test_independent_exit_must_follow_the_same_boot(self):
        inside = [[0x5333524D, n, n, 2 * n] for n in (10, 11, 12)]

        def pair(first=13, left=13, right=26):
            return struct.pack(
                "<8I", 0x5333524D, first, left, right, 0x5333524D, first + 1, 14, 28
            )

        self.assertEqual(check_liveness(inside, pair()), (10, 14))
        for stale in [
            pair(1),
            pair(12),
            pair(left=12),
            pair(right=24),
            pair(right=28),
            pair()[:-1],
            pair() + b"x",
        ]:
            with self.assertRaises(ValueError):
                check_liveness(inside, stale)
        inside[1][0] = 0x4333524D
        with self.assertRaises(ValueError):
            check_liveness(inside, pair())

    def test_gdb_must_match_both_stops_and_confirm_detach(self):
        from s3_control import check_gdb

        first = {"pc": 10, "sp": 100, "prid": 7, "windowbase": 2}
        last = dict(first, pc=13)
        values = [10, 100, 7, 2, 11, 100, 2, 13, 100, 2]
        capture = "".join(f"${i} = {n:#x}\n" for i, n in enumerate(values, 1))
        ok = capture + "[Inferior 1 (Remote target) detached]\n"
        for bad in [
            capture,
            ok.replace("0xb", "0xa"),
            ok.replace("0xd", "0xf"),
            "Cannot access memory\n" + ok,
        ]:
            with self.assertRaises(ValueError):
                check_gdb(bad, first, last, 2)
        check_gdb(ok, first, last, 2)

    def test_full_main_loop_requires_the_rotated_window(self):
        from s3_control import check_main_loop

        pcs = [
            0x420003C1,
            0x420003A9,
            0x420003AC,
            0x420003AE,
            0x420003B1,
            0x40374ABC,
            0x40374ABF,
            0x40374AC1,
            0x420003B4,
            0x420003B7,
            0x420003BA,
            0x420003BC,
            0x420003BF,
            0x420003C1,
        ]
        frames = [(pc, 0x3FC90510, 4) for pc in pcs]
        with self.assertRaises(ValueError):
            check_main_loop(frames)
        for i in (6, 7):
            frames[i] = (pcs[i], 0x3FC904F0, 6)
        check_main_loop(frames)
        with self.assertRaises(ValueError):
            check_main_loop(frames[:-1])
        frames[8] = frames[9]
        with self.assertRaises(ValueError):
            check_main_loop(frames)


class Watchdog(unittest.TestCase):
    def test_reset_requires_device_evidence_and_both_cores(self):
        from s3_watchdog import SAMPLE, check_watchdog

        report = {
            "event": "debug_result",
            "action": "dual-snapshot",
            "released": True,
            "data": {
                "running": True,
                "steps": [0, 0],
                "idcodes": [0x120034E5] * 2,
                "restored_dcr": [0x600000] * 2,
                "cores": [
                    {"core": i, "prid": prid, "cause": 32}
                    for i, prid in enumerate((0xCDCD, 0xABAB))
                ],
            },
        }
        rows = []
        for i in range(10):
            enabled = 1 <= i < 8
            rows.append(
                [
                    0x33544457,
                    i % 8 + 1,
                    i,
                    i,
                    21 if i < 8 else 7,
                    int(1 <= i < 6),
                    0xE0038000 if enabled else 0,
                    0,
                    0,
                    0x84B00000,
                    40000 << 16 if enabled else 0,
                    4000 if enabled else 0,
                ]
            )

        def capture():
            return [SAMPLE.pack(*row) for row in rows]

        check_watchdog(capture(), report)
        for i, field in [(0, 0), (2, 6), (3, 7), (4, 11), (6, 5), (8, 4), (9, 3)]:
            with self.subTest(sample=i, field=field), self.assertRaises(ValueError):
                frames = capture()
                rows[i][field] ^= 1
                frames[i] = SAMPLE.pack(*rows[i])
                rows[i][field] ^= 1
                check_watchdog(frames, report)
        with self.assertRaises(ValueError):
            check_watchdog(capture(), report | {"released": False})
