import unittest
import zlib

from c6 import block, ram, validate_image, validate_marker


class Fixture(unittest.TestCase):
    def test_blocks(self):
        packet = block(0x12345678)
        self.assertEqual(len(packet), 64)
        self.assertEqual(packet[:8], b"RMT1xV4\x12")
        self.assertEqual(zlib.crc32(packet[:-4]), int.from_bytes(packet[-4:], "little"))
        self.assertNotEqual(packet, block(0x12345677))

    def test_memory(self):
        data = ram()
        self.assertEqual(len(data), 65536)
        self.assertEqual(data[:8], bytes.fromhex("000000c6b9793758"))

    def test_instruction(self):
        validate_marker(bytes.fromhex("1305150067800000"))
        for data in (b"", bytes(8), bytes.fromhex("1305150067000000")):
            with self.assertRaises(ValueError):
                validate_marker(data)

    def test_wrong_target_or_unbounded_image(self):
        header = bytearray(24)
        header[0] = 0xE9
        header[12] = 13
        for data in [b"", header, header + bytes(2**22), bytes(40)]:
            with self.assertRaises(ValueError):
                validate_image(data)


class HardwareEvidence(unittest.TestCase):
    def test_exit_and_instruction_must_both_match(self):
        from c6_report import step_ms

        watch = [0, 0, 0, 1 << 18]
        before = dict(
            watch=watch, heartbeat=[10, 11], errors=0, count=64, reset_status=0, reset=0
        )
        after = dict(before, heartbeat=[13, 14])
        step = dict(
            pc=[0x42002D48, 0x42002D4C],
            a0=[12, 13],
            sp=0x4080BCE0,
            ra=0x42000018,
            step_ns=2500000,
            cause=4,
            held=watch,
            stepped=watch,
        )
        self.assertEqual(step_ms(before, step, after), 2.5)
        for change in [
            dict(a0=[12, 12]),
            dict(pc=[0x42002D48, 0x42002D50]),
            dict(cause=3),
            dict(held=[0] * 4),
        ]:
            with self.assertRaises(ValueError):
                step_ms(before, step | change, after)
        for change in [dict(reset=4), dict(heartbeat=[1, 2]), dict(watch=[0] * 4)]:
            with self.assertRaises(ValueError):
                step_ms(before, step, after | change)

    def test_incomplete_comparison_and_order(self):
        from c6_report import compare

        first = dict(
            watch=[0, 0, 0, 1 << 18],
            heartbeat=[1, 2],
            errors=0,
            count=5,
            reset=0,
            reset_status=0,
        )
        rows = [
            dict(compressed=flag, ns=50 if flag else 100)
            for flag in [False, True, True, False] * 2
        ]
        run = dict(before=first, after=first | dict(heartbeat=[3, 4]), trials=rows)
        self.assertEqual(compare(run)["rate_ratio"], 2)
        for bad in [
            rows[:6],
            rows[::-1][:4] + rows[:3] + [rows[1]],
            rows[1:] + rows[:1],
        ]:
            with self.assertRaises(ValueError):
                compare(run | dict(trials=bad))


class Session(unittest.TestCase):
    def test_remote_excludes_handshake_and_requires_fresh_data(self):
        from c6_session import summarize

        policy = dict(count=8, watch=[0, 0, 0, 1 << 18], samples=2, step=False)
        initial = dict(
            count=8,
            errors=0,
            heartbeat=[10, 11],
            watch=policy["watch"],
            reset=0,
            reset_status=0,
        )
        case = dict(run="r", policy=policy, digest="d", profile="L", case="B01A")
        report = dict(
            hardware_qualified=False,
            observation=dict(released=True),
            run="r",
            digest="d",
            case="B01A",
            profile="L",
        )
        data = [
            initial,
            {},
            dict(heartbeat=15, count=8, errors=0),
            {},
            dict(heartbeat=22, count=8, errors=0),
            dict(initial, heartbeat=[30, 31]),
        ]
        rows = [
            dict(
                seq=i,
                run="r",
                op=op,
                data=data[i],
                host_ns=1000,
                elapsed_ns=900000000 if i == 0 else 7000000,
            )
            for i, op in enumerate(["open", "ping", "read", "ping", "read", "exit"])
        ]
        report["samples"] = rows
        self.assertEqual(summarize(case, report)["read_ms"]["p95"], 7)
        for bad in [
            dict(seq=12),
            dict(op="step"),
            dict(host_ns=8000000),
            dict(data=dict(data[4], heartbeat=15)),
        ]:
            with self.assertRaises(ValueError):
                summarize(
                    case, report | dict(samples=rows[:4] + [rows[4] | bad] + rows[5:])
                )
        with self.assertRaises(ValueError):
            summarize(case | dict(policy=policy | dict(step=True)), report)

    def test_arrival_change_cancels_both_clock_offsets(self):
        from c6_session import comparison

        reads = []
        pings = []
        for i, op in enumerate(["read", "packed", "packed", "read"]):
            ping = dict(
                sent_ns=1000000000 + i * 50000000, received_ns=5000000000 + i * 50000000
            )
            pings.append(ping)
            usb = dict(
                exchanges=9 if op == "packed" else 23, ns=2000000, max_ns=1000000
            )
            reads.append(
                dict(
                    sent_ns=ping["sent_ns"] + 5000000,
                    received_ns=ping["received_ns"] + 7000000,
                    op=op,
                    elapsed_ns=12000000,
                    host_ns=3000000 if op == "packed" else 5000000,
                    data=dict(usb=usb),
                )
            )
        r = comparison(reads, pings)
        self.assertEqual(r["arrival_shift_ms"]["p50"], 2)
        self.assertEqual(r["host_saving_ms"]["p50"], 2)
        self.assertEqual(r["faster_pairs"], 2)
        reads[1]["data"]["usb"]["exchanges"] = 23
        with self.assertRaises(ValueError):
            comparison(reads, pings)
