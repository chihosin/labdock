import unittest

from direct import packet, route


class Direct(unittest.TestCase):
    def test_route(self):
        self.assertEqual(
            route("pong from fixture via [2001:db8::1]:41641 in 16ms"), "direct"
        )
        self.assertEqual(route("pong from fixture via 192.0.2.1:3234 in 2ms"), "direct")
        for other in [
            "pong via DERP(abc) in 100ms",
            "pong via peer-relay(x) in 30ms",
            "timeout",
            "direct",
        ]:
            self.assertNotEqual(route(other), "direct")

    def test_sequence(self):
        block = packet(9, 16, True)
        self.assertEqual(block[:16], bytes.fromhex("0000001c010000000000000000000009"))
        self.assertEqual(block[16:], packet(9, 16, False))
        self.assertNotEqual(block, packet(10, 16, True))

    def test_balanced_order(self):
        from direct import schedule

        orders = list(schedule())
        self.assertEqual(len(orders), 6)
        for mode in (False, True):
            self.assertEqual(sum(o[0][0] == mode for o in orders), 3)
            self.assertEqual(sum(o[1][0] == (12 << 10) for o in orders), 3)
        self.assertEqual(len(set(orders)), 4)

    def test_admission(self):
        from direct import endpoint

        case = dict(
            case="B03",
            fixture="direct-echo",
            profile="D",
            peer="100.64.0.2",
            bind="100.64.0.1:61234",
            ticket="b" * 64,
        )
        self.assertEqual(endpoint(case), ("100.64.0.1", 61234))
        for bad in [
            dict(ticket="abcd"),
            dict(peer="100.64.0.1"),
            dict(bind="127.0.0.1:62123"),
            dict(bind="100.64.0.1:123"),
        ]:
            with self.assertRaises(ValueError):
                endpoint(case | bad)


class Transfer(unittest.IsolatedAsyncioTestCase):
    async def test_sequence_across_windows(self):
        import asyncio

        from direct import transfer

        reader = asyncio.StreamReader()

        class Writer:
            write = reader.feed_data

            async def drain(self):
                pass

        row, seq = await transfer(reader, Writer(), True, 7, 32, 64)
        self.assertEqual((seq, row["verified_bytes"], row["wire_bytes"]), (9, 64, 96))
        reader.feed_data(bytes(48))
        with self.assertRaisesRegex(ValueError, "incorrect payload"):
            await transfer(reader, Writer(), True, seq, 32, 32)

    async def test_interruption_retains_completed_observations_without_ticket(self):
        import json
        import tempfile
        from pathlib import Path
        from unittest.mock import patch

        import direct

        async def broken(case, *, mode, record):
            record("transfer", pair=0, verified_bytes=512)
            raise BrokenPipeError(case["ticket"])

        case = dict(
            case="B03", profile="D", run="interrupted", digest="1" * 64, ticket="f" * 64
        )
        with tempfile.TemporaryDirectory() as d, patch.object(direct, "run", broken):
            out = Path(d) / "result.json"
            with self.assertRaises(BrokenPipeError):
                await direct.measure(case, out, mode="warm")
            self.assertFalse(out.exists())
            log = Path(str(out) + ".jsonl")
            self.assertEqual(log.stat().st_mode & 0o777, 0o600)
            self.assertNotIn(case["ticket"], log.read_text())
            events = [json.loads(line) for line in log.read_text().splitlines()]
            self.assertEqual(
                [e["event"] for e in events], ["begin", "transfer", "failed"]
            )
            self.assertEqual(events[1]["verified_bytes"], 512)
            self.assertEqual(events[-1]["reason"], "BrokenPipeError")
            with self.assertRaises(FileExistsError):
                await direct.measure(case, out, mode="warm")

    async def test_low_volume_mode_is_bounded_and_releases_twelve_sessions(self):
        import asyncio
        import json
        import time
        from unittest.mock import patch

        import direct

        requests = []

        async def serve(r, w):
            n = int.from_bytes(await r.readexactly(4), "big")
            m = json.loads(await r.readexactly(n))
            ack = json.dumps(
                dict(v=1, event="upgraded", version=2, purpose=m["purpose"])
            ).encode()
            w.write(len(ack).to_bytes(4, "big") + ack)
            chunks = []
            while True:
                n = int.from_bytes(await r.readexactly(4), "big")
                data = await r.readexactly(n)
                chunks.append((data[0], n - 12))
                w.write(n.to_bytes(4, "big") + data)
                if data[0] == 3:
                    break
            requests.append(chunks)
            w.close()
            await w.wait_closed()

        srv = await asyncio.start_server(serve, "127.0.0.1", 0)
        async with srv:
            with (
                patch.object(
                    direct, "endpoint", return_value=srv.sockets[0].getsockname()
                ),
                patch.object(
                    direct,
                    "path",
                    side_effect=lambda host: dict(time=time.monotonic(), kind="local"),
                ),
            ):
                result = await direct.run(
                    dict(
                        run="local", digest="0" * 64, peer="127.0.0.1", ticket="f" * 64
                    ),
                    record=lambda *args, **kwargs: None,
                )
        self.assertEqual(requests, [[(1, 16), (3, 0)]] * 12)
        self.assertEqual(result["status"], "blocked")
        self.assertFalse(result["pairs"])
        self.assertEqual(result["summary"]["16"]["count"], 12)

    async def test_bad_upgrade_closes_stream_before_error_is_returned(self):
        import asyncio
        from unittest.mock import AsyncMock, MagicMock, patch

        import direct

        r = asyncio.StreamReader()
        r.feed_data(bytes(4))
        w = MagicMock()
        w.drain = AsyncMock()
        w.wait_closed = AsyncMock()
        with (
            patch.object(direct, "endpoint", return_value=("127.0.0.1", 61000)),
            patch.object(direct, "path", return_value={"time": 0}),
            patch.object(asyncio, "open_connection", return_value=(r, w)),
        ):
            with self.assertRaisesRegex(ValueError, "response size"):
                await direct.run(
                    dict(peer="127.0.0.1", ticket="x"),
                    record=lambda *args, **kwargs: None,
                )
        w.close.assert_called_once()
        w.wait_closed.assert_awaited_once()
