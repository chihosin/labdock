import asyncio
import json
import subprocess
import unittest

from test_service import BIN


class Debug(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.service = await asyncio.create_subprocess_exec(
            BIN,
            "serve",
            "--fixture-only",
            "--bind",
            "127.0.0.1:0",
            stdout=subprocess.PIPE,
        )
        self.addAsyncCleanup(self.stop, self.service)
        self.address = json.loads(await self.service.stdout.readline())["endpoint"]

    async def stop(self, p):
        if p.returncode is None:
            p.terminate()
        await asyncio.wait_for(p.wait(), 4)

    async def launch(self, *cmd):
        p = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "--json",
            *cmd,
            stdout=subprocess.PIPE,
            stdin=subprocess.PIPE,
        )
        self.addAsyncCleanup(self.stop, p)
        line = await asyncio.wait_for(p.stdout.readline(), 3)
        self.assertTrue(line)
        return p, json.loads(line)

    async def test_native(self):
        p, ready = await self.launch("debug", "probe-fixture", "--target", "fixture-s3")

        async def call(**args):
            p.stdin.write(json.dumps(args).encode() + b"\n")
            return json.loads(await asyncio.wait_for(p.stdout.readline(), 3))

        msg = dict(
            op="step", stop=ready["stop"], core=1, id=1, address=0x20000000, length=256
        )
        result = await call(**msg)
        self.assertEqual(result["registers"], [0, 1])
        self.assertEqual(result["pc"], 10)
        self.assertEqual(len(bytes.fromhex(result["memory"])), 256)
        for bad in [
            msg,
            msg | dict(id=2),
            msg | dict(id=3, stop=result["stop"], length=4097),
            msg | dict(id=4, stop=result["stop"], address=0xFFFFFFF0),
        ]:
            self.assertEqual((await call(**bad))["event"], "error")
        snap = await call(op="registers", stop=result["stop"], id=5, core=0)
        self.assertEqual(snap["registers"], [0, 1])
        self.assertEqual(snap["pc"], 8)
        self.assertEqual(
            (await call(op="continue", id=6, stop=snap["stop"]))["event"], "running"
        )
        halted = await call(op="interrupt", id=7)
        self.assertEqual(halted["event"], "stopped")
        self.assertGreater(halted["stop"], snap["stop"])
        p.stdin.close()
        self.assertEqual(await p.wait(), 0)

    async def test_gdb(self):
        p, ready = await self.launch(
            "bridge", "debug", "probe-fixture", "--target", "fixture-arm"
        )
        gdb = await asyncio.create_subprocess_exec(
            "arm-zephyr-eabi-gdb",
            "-nx",
            "-q",
            "-batch",
            "-ex",
            "set architecture armv7-m",
            "-ex",
            f"target remote 127.0.0.1:{ready['port']}",
            "-ex",
            "stepi",
            "-ex",
            'printf "CHECK %u %u\\n", $r0, $pc',
            "-ex",
            "detach",
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        self.addAsyncCleanup(self.stop, gdb)
        output = (await asyncio.wait_for(gdb.communicate(), 12))[0]
        self.assertIn(b"CHECK 1 10", output)
        self.assertEqual(gdb.returncode, 0, output)
        self.assertEqual(await asyncio.wait_for(p.wait(), 3), 0)

    async def test_bulk(self):
        p, ready = await self.launch(
            "debug", "probe-fixture", "--target", "fixture-arm"
        )
        for i in range(1, 3):
            cmd = dict(
                id=i,
                op="read_bulk",
                address=0x20000000,
                length=65536,
                stop=ready["stop"],
            )
            p.stdin.write(json.dumps(cmd).encode() + b"\n")
            reply = json.loads(await asyncio.wait_for(p.stdout.readline(), 3))
            self.assertEqual(reply["id"], i)
            self.assertEqual(reply["stop"], ready["stop"])
            self.assertEqual(reply["length"], 65536)
            import hashlib

            self.assertEqual(
                reply["sha256"], hashlib.sha256(bytes(range(256)) * 256).hexdigest()
            )

        p.stdin.write(json.dumps(cmd | {"id": 3, "core": 1}).encode() + b"\n")
        error = json.loads(await asyncio.wait_for(p.stdout.readline(), 3))
        self.assertEqual(error["event"], "error")

    async def test_native_breakpoint_capacity(self):
        p, ready = await self.launch(
            "debug", "probe-fixture", "--target", "fixture-arm"
        )
        stop = ready["stop"]
        for i, (address, enabled, event) in enumerate(
            [
                (12, True, "stopped"),
                (14, True, "error"),
                (12, False, "stopped"),
                (14, True, "stopped"),
            ],
            1,
        ):
            msg = {
                "op": "breakpoint",
                "address": address,
                "enabled": enabled,
                "id": i,
                "stop": stop,
            }
            p.stdin.write(json.dumps(msg).encode() + b"\n")
            reply = json.loads(await asyncio.wait_for(p.stdout.readline(), 3))
            self.assertEqual(reply["event"], event)
            if event == "stopped":
                stop = reply["stop"]
