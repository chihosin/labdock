import asyncio
import json
import subprocess
import unittest
import uuid

from fixture_peer import BridgeError, Peer, close, decode, encode, receive, send
from test_service import BIN


class FixtureService(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.service = await asyncio.create_subprocess_exec(
            BIN,
            "serve",
            "--fixture-only",
            "--bind",
            "127.0.0.1:0",
            "--no-tui",
            stdout=subprocess.PIPE,
        )
        self.addAsyncCleanup(self.stop)
        ready = json.loads(await asyncio.wait_for(self.service.stdout.readline(), 3))
        self.instance = ready["instance_id"]
        self.address = ready["endpoint"]
        self.client = Peer(self.address, "client")

    async def stop(self):
        self.service.terminate()
        self.assertEqual(await asyncio.wait_for(self.service.wait(), 4), 0)


class Stream(FixtureService):
    async def test_serial(self):
        c = self.client
        inv = await c.request("list")
        self.assertEqual(inv["instance_id"], self.instance)
        self.assertEqual(len(inv["interfaces"]), 32)
        r, w = await c.stream(
            "serial", "serial-00", settings={"baudrate": 921600}, close_on_gap=True
        )
        self.addAsyncCleanup(close, w)
        self.assertEqual((await receive(r))["state"], "connected")
        with self.assertRaises(BridgeError) as busy:
            await c.stream("serial", "serial-00")
        self.assertEqual(busy.exception.code, "busy")
        block = bytes(range(256)) * 192
        for i in range(3):
            await send(w, op="write", id=i, data=encode(block))
        for i in range(3):
            self.assertEqual(await receive(r), {"event": "ack", "id": i, "v": 1})
            self.assertEqual(decode((await receive(r))["data"]), block)
        await asyncio.sleep(1.05)
        inv = await c.request("list")
        traffic = next(
            i["traffic"] for i in inv["interfaces"] if i["id"] == "serial-00"
        )
        for k in ("rx", "tx"):
            self.assertEqual(traffic[k + "_bytes"], 3 * len(block))
            self.assertGreater(traffic[k + "_bps"], 0)
        await send(
            w, op="configure", id="x", settings={"parity": "E", "baudrate": 2400}
        )
        self.assertEqual((await receive(r))["id"], "x")
        await send(w, op="write", id=5, data="%%%")
        self.assertEqual((await receive(r))["code"], "protocol")
        self.assertEqual(await r.read(), b"")

    async def test_upgrade(self):
        c = self.client
        fields = {
            "version": 2,
            "purpose": "echo",
            "expected_instance_id": self.instance,
        }
        for bad in [
            {"expected_instance_id": str(uuid.uuid4())},
            {"version": 3},
            {"extra": True},
        ]:
            with self.assertRaises(BridgeError):
                await c.request("upgrade", **(fields | bad))
        r, w = await c.connect()
        self.addAsyncCleanup(close, w)
        await send(w, op="upgrade", **fields)
        self.assertEqual((await receive(r))["event"], "upgraded")

        def frame(i, n):
            return (
                (12 + n).to_bytes(4, "big")
                + bytes([1, 0, 0, 0])
                + i.to_bytes(8, "big")
                + bytes([i]) * n
            )

        expected = frame(1, 16) + frame(2, 49152)
        for b in expected[:20]:
            w.write(bytes([b]))
            await w.drain()
        w.write(expected[20:])
        self.assertEqual(
            await asyncio.wait_for(r.readexactly(len(expected)), 3), expected
        )
        w.write(frame(2, 1)[:16])
        self.assertEqual(await asyncio.wait_for(r.read(), 2), b"")

    async def test_bad_lengths(self):
        for n in (0, 262145, 2**32 - 1):
            r, w = await self.client.connect()
            w.write(n.to_bytes(4, "big"))
            self.assertEqual(await asyncio.wait_for(r.read(), 1), b"")
            await close(w)

    async def test_gap_before_local_accept(self):
        import signal

        p = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "bridge",
            "serial",
            "serial-01",
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            self.assertTrue(await asyncio.wait_for(p.stdout.readline(), 3))
            self.service.send_signal(signal.SIGUSR2)
            _, err = await asyncio.wait_for(p.communicate(), 2)
            self.assertNotEqual(p.returncode, 0)
            self.assertIn(b"gap", err)
        finally:
            if p.returncode is None:
                p.terminate()
                await p.wait()

    async def test_cli_bridges(self):
        import os
        import select
        from pathlib import Path

        block = bytes(range(256)) * 4
        for is_pty in [False, True]:
            p = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                self.address,
                "--json",
                "bridge",
                "serial",
                "serial-01" if is_pty else "serial-02",
                *(["--pty"] if is_pty else []),
                stdout=subprocess.PIPE,
            )
            try:
                line = await asyncio.wait_for(p.stdout.readline(), 3)
                self.assertTrue(line)
                ready = json.loads(line)
                if is_pty:
                    path = Path(ready["path"])
                    self.assertTrue(str(path).startswith(("/dev/tty", "/dev/pts/")))
                    with os.fdopen(
                        os.open(path, os.O_RDWR | os.O_NOCTTY), "r+b", buffering=0
                    ) as port:
                        self.assertEqual(port.write(block), len(block))
                        result = b""
                        while len(result) < len(block):
                            self.assertTrue(select.select([port], [], [], 3)[0])
                            chunk = port.read(2048)
                            self.assertTrue(chunk)
                            result += chunk
                        self.assertEqual(result, block)
                else:
                    r, w = await asyncio.open_connection("127.0.0.1", ready["port"])
                    w.write(block)
                    self.assertEqual(
                        await asyncio.wait_for(r.readexactly(len(block)), 3), block
                    )
                    await close(w)
            finally:
                if p.returncode is None:
                    p.terminate()
                await asyncio.wait_for(p.wait(), 3)

    async def test_raw_control(self):
        r, w = await self.client.connect()
        self.addAsyncCleanup(close, w)
        await send(
            w,
            op="upgrade",
            version=2,
            purpose="raw",
            expected_instance_id=self.instance,
        )
        self.assertEqual((await receive(r))["event"], "upgraded")
        w.write(bytes(range(256)))
        self.assertEqual(
            await asyncio.wait_for(r.readexactly(256), 2), bytes(range(256))
        )

    async def test_fixture_denies_device_requests(self):
        for name in ["/dev/not-a-fixture", "probe-real"]:
            with self.assertRaises(BridgeError):
                await self.client.stream("serial", name)
        inv = await self.client.request("list")
        self.assertEqual(inv["denied_device_requests"], 2)
        self.assertEqual(inv["open_attempts"], 0)

    async def test_console_profile(self):
        import tempfile
        from pathlib import Path

        with tempfile.TemporaryDirectory() as tmp:
            profile = Path(tmp) / "profile.json"
            profile.write_text(
                json.dumps(
                    {
                        "endpoint": "127.0.0.1:1",
                        "interface": "serial-10",
                        "serial": {
                            "baudrate": 2400,
                            "bytesize": 8,
                            "parity": "e",
                            "stopbits": 1,
                            "dtr": True,
                        },
                    }
                )
            )
            cli = await asyncio.create_subprocess_exec(
                BIN,
                "--profile",
                profile,
                "--endpoint",
                self.address,
                "--json",
                "serial",
                "--baudrate",
                "115200",
                "--no-dtr",
                "--command",
                "echo",
                "--duration",
                "0.1",
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            stdout, stderr = await asyncio.wait_for(cli.communicate(), 4)
            self.assertEqual(cli.returncode, 0, stderr)
            state, ack, data = map(json.loads, stdout.splitlines())
            self.assertEqual(state["settings"]["parity"], "E")
            self.assertEqual(state["settings"]["baudrate"], 115200)
            self.assertFalse(state["settings"]["dtr"])
            self.assertEqual(ack["id"], "command")
            self.assertEqual(decode(data["data"]), b"echo\n")

    async def test_fixture_board(self):
        c = self.client
        r, w = await c.stream("serial", "serial-30", settings={})
        self.addAsyncCleanup(close, w)
        self.assertEqual((await receive(r))["state"], "connected")
        with self.assertRaises(BridgeError) as blocked:
            await c.stream("debug", "probe-fixture", target="fixture-arm")
        self.assertEqual(blocked.exception.code, "busy")
        await close(w)
        async with asyncio.timeout(2):
            while any(i["controller"] for i in (await c.request("list"))["interfaces"]):
                await asyncio.sleep(0.01)
        r, w = await c.stream("debug", "probe-fixture", target="fixture-arm")
        self.addAsyncCleanup(close, w)
        with self.assertRaises(BridgeError) as blocked:
            await c.stream("serial", "serial-30", settings={"dtr": True})
        self.assertEqual(blocked.exception.code, "busy")
        r, w = await c.stream("serial", "serial-29", settings={})
        self.addAsyncCleanup(close, w)
        self.assertEqual((await receive(r))["state"], "connected")
        self.assertEqual((await c.request("list"))["open_attempts"], 3)

    async def test_serial_fence(self):
        for fields in (
            {"expected_identity": "other"},
            {"expected_instance_id": str(uuid.uuid4())},
        ):
            r, w = await self.client.connect()
            self.addAsyncCleanup(close, w)
            await send(w, op="serial", controller="c", interface="serial-00", **fields)
            self.assertEqual((await receive(r))["event"], "error")
        self.assertEqual((await self.client.request("list"))["open_attempts"], 0)

    async def test_one_relay_round_trip(self):
        import sys
        from pathlib import Path

        sys.path.append(str(Path(__file__).resolve().parents[2] / "tools/lab"))
        from relay import relayed

        inv = await self.client.request("list")
        for version in (1, 2):
            async with asyncio.timeout(3):
                async with relayed(self.client, inv, version) as echo:
                    first = await echo(16, 0, 0)
                    second = await echo(4096, 5, 5)
                    self.assertEqual((first["id"], second["offset"]), (1, 16))
                    self.assertGreaterEqual(second["elapsed_ms"], 9)

    async def test_console_capture_is_opt_in_and_regular(self):
        import tempfile
        from pathlib import Path

        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)

            async def run(*args):
                proc = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    self.address,
                    "serial",
                    "serial-03",
                    "--command",
                    "capture",
                    *args,
                    cwd=folder,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                )
                out, err = await asyncio.wait_for(proc.communicate(), 3)
                return proc.returncode, out, err

            code, _, _ = await run("--duration", "0")
            self.assertNotEqual(code, 0)
            self.assertEqual((await self.client.request("list"))["open_attempts"], 0)
            code, out, err = await run("--duration", "0.1")
            self.assertEqual((code, out), (0, b"capture\n"), err)
            self.assertFalse(list(folder.iterdir()))
            transcript = folder / "capture.log"
            code, out, err = await run("--log", transcript, "--duration", "0.1")
            self.assertEqual(code, 0, err)
            self.assertEqual(transcript.read_bytes(), b"capture\n")
            self.assertEqual(transcript.stat().st_mode & 0o077, 0)
            link = folder / "link"
            link.symlink_to(transcript)
            code, _, _ = await run("--log", link, "--duration", "0.1")
            self.assertNotEqual(code, 0)
            self.assertEqual(transcript.read_bytes(), b"capture\n")
            import fcntl

            with transcript.open("ab") as current:
                fcntl.flock(current, fcntl.LOCK_EX | fcntl.LOCK_NB)
                code, _, _ = await run("--log", transcript, "--duration", "0.1")
                self.assertNotEqual(code, 0)
            self.assertEqual(transcript.read_bytes(), b"capture\n")
            for limit in ("0", "8"):
                code, _, _ = await run(
                    "--log", transcript, "--log-limit", limit, "--duration", "0.1"
                )
                self.assertNotEqual(code, 0)
            transcript.chmod(0o644)
            code, _, _ = await run("--log", transcript, "--duration", "0.1")
            self.assertNotEqual(code, 0)
            self.assertEqual(transcript.read_bytes(), b"capture\n")
            self.assertEqual((await self.client.request("list"))["open_attempts"], 2)
            transcript.chmod(0o600)
            code, _, err = await run(
                "--log", transcript, "--log-limit", "15", "--duration", "0.1"
            )
            self.assertNotEqual(code, 0)
            self.assertIn(b"incomplete", err)
            self.assertEqual(transcript.read_bytes(), b"capture\n")
            code, _, err = await run(
                "--log", transcript, "--log-limit", "16", "--duration", "0.1"
            )
            self.assertEqual(code, 0, err)
            self.assertEqual(transcript.read_bytes(), b"capture\ncapture\n")
