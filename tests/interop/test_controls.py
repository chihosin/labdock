"""Control and data sharing one synthetic exclusive lease. No physical I/O."""

import asyncio
import json
import os
import pty
import subprocess
import termios

from test_service import BIN
from test_stream import FixtureService


class Controls(FixtureService):
    async def cli(self, *args, stdin=subprocess.DEVNULL):
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "--json",
            *args,
            stdin=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        self.addAsyncCleanup(self.stop_cli, proc)
        return proc

    async def stop_cli(self, proc):
        if proc.returncode is None:
            proc.terminate()
            await proc.wait()

    async def test_actions_and_lines(self):
        for action in ("reset", "bootloader"):
            proc = await self.cli(
                "serial", "serial-01", "--action", action, "--wiring", "native"
            )
            out, err = await asyncio.wait_for(proc.communicate(), 4)
            self.assertEqual(proc.returncode, 0, err)
            state, ack = map(json.loads, out.splitlines())
            self.assertEqual(state["state"], "connected")
            self.assertEqual(ack["control"]["action"], action)
            self.assertTrue(ack["control"]["simulated"])
            for bit in ("dtr", "rts"):
                self.assertFalse(ack["control"]["settings"][bit])
        proc = await self.cli("serial", "serial-02", "--reset", "--duration", "0.1")
        out, err = await asyncio.wait_for(proc.communicate(), 4)
        self.assertEqual(proc.returncode, 0, err)
        self.assertEqual(json.loads(out.splitlines()[1])["control"]["action"], "reset")
        for args in [
            ("--follow", "--rts"),
            ("--action", "reset", "--dtr"),
            ("--follow", "--reset"),
        ]:
            proc = await self.cli("serial", "serial-03", *args)
            await asyncio.wait_for(proc.communicate(), 2)
            self.assertNotEqual(proc.returncode, 0)

    async def test_keyboard_reset_and_restore(self):
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        old = termios.tcgetattr(slave)
        proc = await self.cli("serial", "serial-00", stdin=slave)
        await asyncio.wait_for(proc.stderr.readline(), 3)
        self.assertIn(b"connected", await asyncio.wait_for(proc.stdout.readline(), 2))
        self.assertTrue(
            json.loads(await asyncio.wait_for(proc.stdout.readline(), 2))["can_write"]
        )
        for key, expected in [
            (18, b'"action":"reset"'),
            (16, b'"action":"bootloader"'),
            (68, b'"dtr":true'),
            (115, b'"rts":false'),
        ]:
            os.write(master, bytes([20, key]))
            self.assertIn(expected, await asyncio.wait_for(proc.stdout.readline(), 3))
        os.write(master, b"\x1d")
        self.assertEqual(await asyncio.wait_for(proc.wait(), 3), 0)
        self.assertEqual(termios.tcgetattr(slave), old)

    async def test_writer_grant_discards_only_input_from_before_the_grant(self):
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        proc = await self.cli("serial", "serial-00", "--monitor", stdin=slave)

        async def event():
            return json.loads(await asyncio.wait_for(proc.stdout.readline(), 3))

        self.assertEqual((await event())["state"], "connected")
        self.assertFalse((await event())["can_write"])
        os.write(master, b"\x14wold")
        self.assertTrue((await event())["can_write"])
        os.write(master, b"!")
        frames = [await event(), await event()]
        self.assertCountEqual([f["event"] for f in frames], ["ack", "data"])
        self.assertEqual(
            next(f["data"] for f in frames if f["event"] == "data"), "IQ=="
        )
        os.write(master, b"\x1d")
        self.assertEqual(await asyncio.wait_for(proc.wait(), 3), 0)

    async def test_rfc2217_pyserial(self):
        import serial

        proc = await self.cli("bridge", "serial", "serial-00", "--rfc2217")
        url = json.loads(await asyncio.wait_for(proc.stdout.readline(), 4))["url"]
        self.assertTrue(url.startswith("rfc2217://127.0.0.1:"))

        def run():
            with serial.serial_for_url(
                url + "?timeout=2", baudrate=115200, timeout=2
            ) as port:
                port.dtr = False
                port.rts = True
                port.rts = False
                port.rtscts = True
                port.rtscts = False
                port.baudrate = 921600
                sample = bytes(range(256)) + b"\xff\xff\x00"
                port.write(sample)
                self.assertEqual(port.read(len(sample)), sample)

        try:
            await asyncio.wait_for(asyncio.to_thread(run), 12)
        except Exception:
            if proc.returncode is not None:
                print(await proc.stderr.read())
            raise
        self.assertEqual(await asyncio.wait_for(proc.wait(), 4), 0)
