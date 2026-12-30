"""Serial diagnostics on isolated loopback connections."""

import asyncio
import json
import os
import select
import signal
import sys
import tempfile
import tty
import unittest
from contextlib import asynccontextmanager
from pathlib import Path

from fixture_peer import close, decode, encode, receive, send
from latency.compare import compare
from test_service import BIN


class SerialTiming(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.folder = Path(scratch.name)

    async def launch(self, *args, trace=True):
        env = {"HOME": str(self.folder), "PATH": ""}
        if trace:
            env["LABDOCK_SERIAL_TRACE"] = str(self.folder)
        proc = await asyncio.create_subprocess_exec(
            BIN, *args, env=env, stdout=-1, stderr=-1
        )
        self.addAsyncCleanup(self.stop, proc)
        ready = await asyncio.wait_for(proc.stdout.readline(), 4)
        return proc, json.loads(ready)

    async def stop(self, proc):
        if proc.returncode is None:
            proc.terminate()
            await asyncio.wait_for(proc.wait(), 4)

    def reports(self):
        reports = []
        for path in self.folder.glob("*.json"):
            self.assertEqual(path.stat().st_mode & 0o077, 0)
            raw = path.read_text()
            for secret in (
                "private-control",
                "serial-00",
                "private-message",
                encode(b"private-message"),
            ):
                self.assertNotIn(secret, raw)
            report = json.loads(raw)
            self.assertLessEqual(len(report["recent"]), 128)
            self.assertLessEqual(len(report["tcp"]), 128)
            self.assertLessEqual(len(report["windows"]), 4)
            for window in report["windows"]:
                self.assertLessEqual(len(window["events"]), 56)
                self.assertLessEqual(len(window["tcp"]), 160)
            reports.append(report)
        return reports

    async def test_reconnect_and_escape(self):
        service, ready = await self.launch(
            "serve", "--fixture-only", "--bind", "127.0.0.1:0", "--no-tui"
        )
        for mode in ("tcp", "rfc2217"):
            args = [] if mode == "tcp" else ["--rfc2217"]
            proc, info = await self.launch(
                "--endpoint",
                ready["endpoint"],
                "--controller",
                "private-control",
                "bridge",
                "serial",
                "serial-00",
                *args,
            )
            r, w = await asyncio.open_connection("127.0.0.1", info["port"])
            self.addAsyncCleanup(close, w)
            if args:
                self.assertEqual(
                    await asyncio.wait_for(r.readexactly(6), 3), b"\xff\xfb\0\xff\xfd\0"
                )
                w.write(b"\xff\xfa,\x0c\x03\xff\xf0")
                self.assertEqual(
                    await asyncio.wait_for(r.readexactly(7), 3),
                    b"\xff\xfa,p\x03\xff\xf0",
                )
            data = b"private-message" + b"\xff" * (2 if args else 1)
            w.write(data)
            self.assertEqual(await asyncio.wait_for(r.readexactly(len(data)), 3), data)
            service.send_signal(signal.SIGUSR2)
            out, err = await asyncio.wait_for(proc.communicate(), 3)
            self.assertNotEqual(proc.returncode, 0, err)
            self.assertEqual(out, b"")
            await close(w)
        await self.stop(service)
        reports = self.reports()
        self.assertEqual(len(reports), 4)
        first = next(r for r in reports if r["side"] == "tcp")
        second = next(
            r for r in reports if r["side"] == "server" and r["generation"] == 2
        )
        with self.assertRaises(ValueError):
            list(compare(second, first))
        servers = {r["connection"]: r for r in reports if r["side"] == "server"}
        self.assertEqual(sorted(r["generation"] for r in servers.values()), [1, 2])
        for r in reports:
            self.assertEqual(r["outcome"], "gap")
            self.assertEqual(r["reception_gaps"], 1)
            self.assertEqual(r["rx"]["bytes"], 16)
            self.assertEqual(r["tx"]["bytes"], 16)
            self.assertEqual(
                servers[r["connection"]]["rx"]["events"], r["rx"]["events"]
            )
            if r["side"] != "server":
                rows = list(compare(servers[r["connection"]], r))
                self.assertTrue(any("ack_us" in row for row in rows))
                self.assertTrue(
                    any(
                        "echo_gap_us" in row and "local_write_us" in row for row in rows
                    )
                )
                self.assertGreaterEqual(r["acks"], 1)
                self.assertGreaterEqual(r["max_pending"], 1)
                self.assertGreaterEqual(r["rx"]["network_reads"], 2)
                tcp = r["tcp"][0]
                if sys.platform == "darwin":
                    self.assertIsInstance(tcp["total_retrans_bytes"], int)
                    self.assertIsNone(tcp["consecutive_timeouts"])
                if sys.platform.startswith("linux"):
                    self.assertIsInstance(tcp["total_retrans_segments"], int)
                    self.assertIsInstance(tcp["consecutive_timeouts"], int)
                if sys.platform in ("darwin", "linux"):
                    self.assertIsInstance(tcp["send_queue_bytes"], int)
                    self.assertGreaterEqual(
                        r["tcp_peaks"]["send_queue_bytes"], tcp["send_queue_bytes"]
                    )
                    self.assertIsInstance(tcp["rtt_us"], int)

    def test_unidentified_reports_cannot_be_joined(self):
        for connection in (None, "", "a" * 32):
            report = {"connection": connection, "windows": [], "recent": []}
            with self.subTest(connection=connection), self.assertRaises(ValueError):
                list(compare(dict(report, side="server"), dict(report, side="pty")))

    async def test_untraced_bridge_omits_trace_id(self):
        async def exchange(r, w):
            await r.read()

        proc, _ = await self.bridge(exchange, trace=False)
        await self.stop(proc)
        self.assertNotIn("trace_id", self.serial_request)
        self.assertEqual(self.reports(), [])

    async def bridge(self, exchange, *options, trace=True):
        async def peer(r, w):
            try:
                request = await receive(r)
                if request["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        fixture_only=True,
                        instance_id="11111111-1111-4111-8111-111111111111",
                        features=["serial_close_on_gap"],
                    )
                    return
                self.serial_request = request
                await send(w, event="ready")
                await send(w, event="state", state="connected")
                await exchange(r, w)
            finally:
                await close(w)

        listener = await self.enterAsyncContext(
            await asyncio.start_server(peer, "127.0.0.1", 0)
        )
        address = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
        return await self.launch(
            "--endpoint",
            address,
            "--controller",
            "private-control",
            "bridge",
            "serial",
            "serial-00",
            *options,
            trace=trace,
        )

    @asynccontextmanager
    async def filled_pty(self, *, ack=True, trace=True):
        data = bytes(range(256)) * 192

        async def exchange(r, w):
            msg = await receive(r)
            if ack:
                await send(w, event="ack", id=msg["id"])
            await send(w, event="data", data=encode(data))
            await r.read()

        proc, info = await self.bridge(exchange, "--pty", trace=trace)
        fd = os.open(info["path"], os.O_RDWR | os.O_NOCTTY)
        with os.fdopen(fd, "r+b", buffering=0) as port:
            tty.setraw(port)
            port.write(b"x")
            # One frame exceeds the PTY queue. Wait for its first bytes without
            # draining them, then confirm the partial write in the trace.
            ready, _, _ = await asyncio.to_thread(select.select, [port], [], [], 3)
            self.assertTrue(ready)
            self.assertIsNone(proc.returncode)
            yield proc, port, data

    async def stalled_pty(self, *, leave=False, ack=True, trace=True):
        async with self.filled_pty(ack=ack, trace=trace) as (proc, port, data):
            start = asyncio.get_running_loop().time()
            if leave:
                port.close()
            else:
                proc.terminate()
            _, err = await asyncio.wait_for(proc.communicate(), 18)
            elapsed = asyncio.get_running_loop().time() - start
        self.assertNotEqual(proc.returncode, 0)
        if trace:
            (report,) = self.reports()
            rx = report["rx"]
            self.assertEqual(rx["bytes"], len(data))
            self.assertGreater(rx["partial_writes"], 0)
            self.assertTrue(0 < rx["accepted_bytes"] < len(data))
            self.assertNotIn("local_written", [e["stage"] for e in report["recent"]])
            self.assertEqual(report["acks"], int(ack))
        self.assertLess(elapsed, 2, err)
        outcome = "local_delivery_incomplete" if ack else "delivery_unknown"
        self.assertIn(outcome.encode(), err)
        if trace:
            self.assertEqual(report["outcome"], outcome)

    async def test_pty_passive_reader_and_interrupt(self):
        async def exchange(r, w):
            await send(w, event="data", data=encode(b"startup"))
            await r.read()

        proc, info = await self.bridge(exchange, "--pty")
        fd = os.open(info["path"], os.O_RDWR | os.O_NOCTTY)
        with os.fdopen(fd, "r+b", buffering=0) as port:
            ready, _, _ = await asyncio.to_thread(select.select, [port], [], [], 3)
            self.assertTrue(ready)
            self.assertEqual(port.read(7), b"startup")
        proc.send_signal(signal.SIGINT)
        self.assertEqual(await asyncio.wait_for(proc.wait(), 2), 0)
        (report,) = self.reports()
        self.assertEqual(report["outcome"], "closed")
        self.assertEqual(report["rx"]["accepted_bytes"], 7)

    async def test_pty_consumer_leaves_during_write(self):
        await self.stalled_pty(leave=True)

    async def test_pty_terminated_during_write(self):
        await self.stalled_pty()

    async def test_pty_pending_ack_during_stop(self):
        await self.stalled_pty(ack=False)

    async def test_pty_stop_without_trace(self):
        await self.stalled_pty(trace=False)

    async def test_slow_pty_reader(self):
        async with self.filled_pty() as (proc, port, data):
            await asyncio.sleep(0.27)
            received = bytearray()
            while len(received) < len(data):
                self.assertTrue(select.select([port], [], [], 3)[0])
                chunk = port.read(8192)
                self.assertTrue(chunk)
                received.extend(chunk)
            self.assertEqual(received, data)
            await self.stop(proc)
        (report,) = self.reports()
        self.assertEqual(report["rx"]["accepted_bytes"], len(data))
        self.assertGreaterEqual(report["rx"]["max_write_us"], 250_000)
        self.assertGreater(report["rx"]["partial_writes"], 0)
        self.assertEqual(report["acks"], 1)

    async def test_delayed_frame_and_lost_ack(self):
        writes = []

        async def exchange(r, w):
            msg = await receive(r)
            writes.append(decode(msg["data"]))
            await asyncio.sleep(0.055)
            await send(w, event="ack", id=msg["id"])
            frame = json.dumps({"event": "data", "v": 1, "data": msg["data"]}).encode()
            w.write(len(frame).to_bytes(4, "big") + frame[:3])
            await w.drain()
            await asyncio.sleep(0.27)
            w.write(frame[3:])
            writes.append(decode((await receive(r))["data"]))

        proc, info = await self.bridge(exchange)
        r, w = await asyncio.open_connection("127.0.0.1", info["port"])
        self.addAsyncCleanup(close, w)
        w.write(b"private-message")
        self.assertEqual(
            await asyncio.wait_for(r.readexactly(15), 3), b"private-message"
        )
        w.write(b"!")
        out, err = await asyncio.wait_for(proc.communicate(), 3)
        self.assertIn(b"delivery_unknown", err)
        self.assertEqual(out, b"")
        self.assertEqual(writes, [b"private-message", b"!"])
        (report,) = self.reports()
        self.assertEqual(report["outcome"], "delivery_unknown")
        self.assertEqual(report["acks"], 1)
        self.assertGreaterEqual(report["max_ack_us"], 50_000)
        self.assertGreaterEqual(report["rx"]["max_network_gap_us"], 250_000)
        self.assertEqual(report["rx"]["events"], 1)
        self.assertEqual(report["rx"]["bytes"], 15)
        self.assertGreater(len(report["tcp"]), 2)
        self.assertTrue(
            any(
                e["stage"] == "network_read" and e["wait_us"] >= 250_000
                for window in report["windows"]
                for e in window["events"]
            )
        )

    async def test_off_and_full_directory(self):
        for trace in (False, True):
            if trace:
                for index in range(32):
                    (self.folder / f"server-{index}.json").write_text("keep")
            proc, ready = await self.launch(
                "serve",
                "--fixture-only",
                "--bind",
                "127.0.0.1:0",
                "--no-tui",
                trace=trace,
            )
            r, w = await asyncio.open_connection(
                "127.0.0.1", int(ready["endpoint"].split(":")[1])
            )
            await send(
                w, op="serial", interface="serial-00", controller="private-control"
            )
            self.assertEqual((await receive(r))["event"], "ready")
            self.assertEqual((await receive(r))["state"], "connected")
            await send(w, op="write", id=7, data=encode(b"private-message"))
            self.assertEqual(await receive(r), {"v": 1, "event": "ack", "id": 7})
            self.assertEqual(decode((await receive(r))["data"]), b"private-message")
            await send(w, op="close")
            self.assertEqual(await asyncio.wait_for(r.read(), 3), b"")
            await close(w)
            await self.stop(proc)
            self.assertEqual(
                [f.read_text() for f in self.folder.glob("*.json")],
                ["keep"] * (32 if trace else 0),
            )
