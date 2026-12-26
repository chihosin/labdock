import hashlib
import json
import unittest

from gates import compare, fingerprint, frame, freeze, match, placement


class Gates(unittest.TestCase):
    def test_fingerprint_and_frames(self):
        payload = {"interface": "串口😀", "halt": False}
        compact = json.dumps(payload, sort_keys=True, separators=(",", ":")).encode()
        with self.assertRaises(ValueError):
            fingerprint(payload, hashlib.sha256(compact).hexdigest())
        for wire in (b"\0\0\0\x08{}", b'\0\0\0\x07{"v":2}', b"\0\x05\0\0"):
            with self.assertRaises(ValueError):
                frame(wire)

    def test_negative_controls(self):
        samples = [
            dict(mode=m, delay=d, index=i, start=1, end=2000001, waves=1, value=i + 1)
            for m in ("uart", "bridge", "grouped")
            for d in (0, 10, 40)
            for i in range(9)
        ]
        placement(samples)
        for change in (dict(value=0), dict(end=0), dict(index=1)):
            with self.assertRaises(ValueError):
                placement([samples[0] | change, *samples[1:]])
        with self.assertRaises(ValueError):
            placement(samples[:-1])

    def test_scope_and_frozen_controls(self):
        row = dict(
            profile="D",
            instance="a",
            run="r",
            fixture="f",
            scope="s",
            digest="a" * 64,
            case="B07",
        )
        for key in row:
            with self.assertRaises(ValueError):
                match(row, row | {key: "other"})
        ref = dict(
            source="independent",
            operation="gdb",
            profile="D",
            samples=[dict(ms=[485] * 100, waves=[12] * 100)] * 5,
        )
        for bad in (ref | dict(source="candidate"), ref | dict(samples=[])):
            with self.assertRaises(ValueError):
                freeze(bad)
        limits = freeze(ref)
        self.assertEqual(limits["ms"], 534)
        for bad in ({}, limits | dict(profile="L"), limits | dict(ms=999)):
            with self.assertRaises(ValueError):
                compare(bad, ref, "D", 485, 12)
        for ms, waves in ((965, 24), (485, 24), (965, 12)):
            with self.assertRaises(ValueError):
                compare(limits, ref, "D", ms, waves)


class Release(unittest.TestCase):
    def test_soak(self):
        from gates import soak

        minute = dict(rx=5253120, tx=5253120, errors=0)
        row = dict(
            uarts=[minute] * 4,
            rss=12000000,
            cpu=88,
            fd=31,
            workers=1,
            reads=1,
            disconnects=0,
            missed=0,
            errors=0,
        )
        data = [row | dict(minute=i) for i in range(4320)]
        soak(data)
        for change in [
            dict(uarts=[minute] * 3),
            dict(uarts=[minute | dict(rx=5253119)] * 4),
            dict(cpu=101),
            dict(reads=0),
            dict(rss=67108865),
            dict(errors=1),
        ]:
            with self.assertRaises(ValueError):
                soak([data[0] | change, *data[1:]])
        with self.assertRaises(ValueError):
            soak(data[:-1])
        with self.assertRaises(ValueError):
            soak([v | dict(rss=v["rss"] + v["minute"]) for v in data])

    def test_handoff(self):
        from gates import handoff

        row = {
            "endpoint": "loopback",
            "instance": "one",
            "task_id": "example",
            "fingerprint": "abc",
        }
        state = {
            "frozen": True,
            "complete_owners": True,
            "workers": 0,
            "active": 0,
            "uploads": 0,
            "pending": 0,
            "instance": "one",
            "receipts": [row],
            "retained": [row | {"state": "succeeded"}],
            "archives": [row | {"state": "succeeded"}],
        }
        handoff(state)
        for change in [
            {"frozen": False},
            {"complete_owners": False},
            {"workers": 1},
            {"instance": "two"},
            {"receipts": []},
            {"archives": []},
            {"archives": [row | {"state": "running"}]},
            {"retained": [row | {"state": "running"}]},
            {"retained": [row | {"state": "failed"}]},
            {"receipts": [row | {"state": "failed"}]},
            {
                k: [*state[k], state[k][0] | {"fingerprint": "def"}]
                for k in ("receipts", "retained", "archives")
            },
            {"instance": "", "receipts": [], "retained": [], "archives": []},
        ]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                handoff(state | change)


class Report(unittest.TestCase):
    def test_blocked_record_cannot_be_relabelled(self):
        import io
        import tempfile
        from contextlib import redirect_stdout
        from pathlib import Path

        from gates import digest
        from run import report

        with tempfile.TemporaryDirectory() as d, redirect_stdout(io.StringIO()):
            root = Path(d)
            raw = json.dumps({"summary": {}, "status": "blocked"}).encode()
            (root / "raw.json").write_bytes(raw)
            path = root / "record.json"
            value = dict(
                case="B03",
                status="pass",
                profile="S",
                summary={},
                raw_sha256=digest(raw),
            )
            path.write_text(json.dumps(value))
            with self.assertRaises(ValueError):
                report(root)
            path.write_text(json.dumps(value | dict(status="blocked")))
            (root / "raw.json").write_bytes(b"{}")
            with self.assertRaises(ValueError):
                report(root)


class LegacyLedger(unittest.TestCase):
    def test_exact_contracts(self):
        from gates import contracts

        rows = ["one\tverified\topen\tP03\t-", "two\tverified\topen\tP04\t-"]
        contracts(rows, ["two", "one"])
        for changed in (["one"], ["three", "one"], ["two", "two", "one"]):
            with self.assertRaises(ValueError):
                contracts(rows, changed)
        with self.assertRaises(ValueError):
            contracts(rows + rows, ["one", "two"])


class Wire(unittest.IsolatedAsyncioTestCase):
    async def test_version_is_an_integer_in_both_decoders(self):
        import asyncio

        from fixture_wire import receive

        for value in (True, 1.0, "1"):
            data = json.dumps({"v": value}).encode()
            wire = len(data).to_bytes(4, "big") + data
            reader = asyncio.StreamReader()
            reader.feed_data(wire)
            reader.feed_eof()
            with self.assertRaises(ValueError):
                frame(wire)
            with self.assertRaises(ValueError):
                await receive(reader)
