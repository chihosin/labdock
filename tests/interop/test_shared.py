"""Shared serial console on a synthetic UART, including simultaneous readers."""

import asyncio
import json
import os
import pty
import signal
import termios

from fixture_peer import BridgeError, Peer, close, decode, encode, receive, send
from test_service import BIN
from test_stream import FixtureService


def bind(state):
    return {key: state[key] for key in ("session", "epoch")}


class Shared(FixtureService):
    async def attach(self, mode="monitor", session=None, label="same"):
        peer = Peer(self.address, label)
        r, w = await peer.stream(
            "serial",
            "serial-00",
            console=mode,
            close_on_gap=True,
            session=session,
            settings={"baudrate": 115200} if session is None else {},
            expected_instance_id=self.instance,
            expected_identity="serial-00",
        )
        self.addAsyncCleanup(close, w)
        self.assertEqual((await receive(r))["state"], "connected")
        info = await receive(r)
        self.assertEqual(info["event"], "console")
        return r, w, info

    async def test_invalid_attachment_never_opens_a_port(self):
        fields = dict(
            console="monitor",
            expected_instance_id=self.instance,
            expected_identity="serial-00",
            settings={},
            close_on_gap=True,
            session=None,
        )
        for change in ({"session": 7}, {"close_on_gap": False}):
            with (
                self.subTest(change=change),
                self.assertRaisesRegex(BridgeError, "invalid"),
            ):
                _, w = await self.client.stream(
                    "serial", "serial-00", **(fields | change)
                )
                await close(w)
        self.assertEqual((await self.client.request("list"))["open_attempts"], 0)
        _, _, current = await self.attach()
        fields.update(session=current["session"], settings={"baudrate": 9600})
        with self.assertRaisesRegex(BridgeError, "invalid"):
            _, w = await self.client.stream("serial", "serial-00", **fields)
            await close(w)

    async def test_tail_replay_and_reset(self):
        ar, aw, a = await self.attach("interactive")
        payload = b"x" * 4096 + b"y" * 16384
        await send(aw, op="write", id=1, data=encode(payload), **bind(a))
        received = b""
        while len(received) < len(payload):
            frame = await receive(ar)
            if frame["event"] == "data":
                received += decode(frame["data"])
        self.assertEqual(received, payload)
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "--json",
            "serial",
            "serial-00",
            "--watch",
            "--replay",
            "--duration",
            "0.2",
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        out, err = await asyncio.wait_for(proc.communicate(), 4)
        self.assertEqual(proc.returncode, 0, err)
        frames = [json.loads(line) for line in out.splitlines()]
        self.assertEqual(
            [
                frame["event"]
                for frame in frames
                if frame["event"] in ("history", "data")
            ],
            ["history"],
        )
        peer = Peer(self.address, "reader")
        br, bw = await peer.stream(
            "serial",
            "serial-00",
            console="watch",
            close_on_gap=True,
            session=a["session"],
            settings={},
            expected_instance_id=self.instance,
            expected_identity="serial-00",
            replay=True,
        )
        self.addAsyncCleanup(close, bw)
        await receive(br)
        state = await receive(br)
        self.assertFalse(state["can_write"])
        history = await receive(br)
        self.assertTrue(history["truncated"])
        self.assertEqual(decode(history["data"]), payload[-16384:])
        await send(bw, op="close")
        await send(aw, op="close")
        await br.read()
        await ar.read()
        cr, cw, c = await self.attach()
        await send(cw, op="replay", **bind(c))
        empty = await receive(cr)
        self.assertEqual(empty["event"], "history")
        self.assertEqual(empty["data"], "")
        self.assertFalse(empty["truncated"])

    async def test_one_open_one_writer(self):
        with self.assertRaisesRegex(BridgeError, "no_active_console"):
            await self.attach("watch")
        self.assertEqual((await self.client.request("list"))["open_attempts"], 0)
        ar, aw, a = await self.attach()
        self.assertIsNone(a["writer"])
        with self.assertRaisesRegex(BridgeError, "session_changed"):
            await self.attach("watch", "stale")
        br, bw, b = await self.attach("watch", a["session"])
        self.assertEqual((await receive(ar))["observers"], 2)
        for op in ("write", "configure", "control", "purge"):
            await send(bw, **bind(b), op=op, id=1, data=encode(b"bad"))
            self.assertEqual((await receive(br))["code"], "read_only")
        await send(bw, **bind(b), op="writer", action="request")
        b = await receive(br)
        a = await receive(ar)
        self.assertTrue(b["can_write"])
        self.assertFalse(a["can_write"])
        await send(bw, **bind(b), op="write", id=3, data=encode(b"hello"))
        self.assertEqual((await receive(br))["id"], 3)
        for r in ar, br:
            self.assertEqual(decode((await receive(r))["data"]), b"hello")
        inv = await self.client.request("list")
        self.assertEqual(inv["open_attempts"], 1)
        self.assertEqual(
            next(i for i in inv["interfaces"] if i["id"] == "serial-00")["traffic"][
                "tx_bytes"
            ],
            5,
        )
        self.assertEqual(
            next(i for i in inv["interfaces"] if i["id"] == "serial-00")["console"][
                "observers"
            ],
            1,
        )
        with self.assertRaisesRegex(BridgeError, "busy"):
            await self.client.stream("serial", "serial-00")
        await close(bw)
        free = await receive(ar)
        self.assertIsNone(free["writer"])
        await send(aw, **bind(free), op="writer", action="request")
        self.assertTrue((await receive(ar))["can_write"])
        await close(aw)
        async with asyncio.timeout(3):
            while any(
                i["operation"]
                for i in (await self.client.request("list"))["interfaces"]
            ):
                await asyncio.sleep(0.01)

    async def test_handoff_and_stale_input(self):
        ar, aw, a = await self.attach("interactive")
        br, bw, b = await self.attach("watch", a["session"])
        await receive(ar)
        for action in ("deny", "cancel", "accept"):
            await send(bw, **bind(b), op="writer", action="request")
            pending = await receive(ar)
            self.assertTrue((await receive(br))["requested"])
            await send(
                bw if action == "cancel" else aw,
                **bind(a),
                op="writer",
                action=action,
                request_id=pending["request_id"],
            )
            old = a
            a, b = await receive(ar), await receive(br)
            self.assertEqual(b["can_write"], action == "accept")
        await send(aw, **bind(old), op="write", id=4, data=encode(b"late"))
        self.assertEqual((await receive(ar))["code"], "stale_writer")
        await send(bw, **bind(b), op="writer", action="release")
        self.assertIsNone((await receive(ar))["writer"])
        self.assertFalse((await receive(br))["can_write"])
        self.service.send_signal(signal.SIGUSR2)
        for r in ar, br:
            self.assertTrue((await receive(r))["reception_gap"])

    async def test_first_client_exits_and_competing_claims(self):
        ar, aw, a = await self.attach("interactive")
        br, bw, b = await self.attach("watch", a["session"])
        await receive(ar)
        cr, cw, _ = await self.attach("monitor", a["session"])
        await receive(ar)
        await receive(br)
        await close(aw)
        b, c = await receive(br), await receive(cr)
        await asyncio.gather(
            *[
                send(w, **bind(state), op="writer", action="request")
                for w, state in ((bw, b), (cw, c))
            ]
        )
        states = [await receive(r) for r in (br, cr)]
        self.assertEqual(sum(i["can_write"] for i in states), 1)
        loser = br if not states[0]["can_write"] else cr
        self.assertEqual((await receive(loser))["code"], "stale_writer")
        self.assertEqual((await self.client.request("list"))["open_attempts"], 1)

    async def reader(self, *args):
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "--json",
            "serial",
            "serial-00",
            *args,
            stdin=asyncio.subprocess.DEVNULL,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )

        async def stop():
            if proc.returncode is None:
                proc.terminate()
            await asyncio.wait_for(proc.wait(), 4)

        self.addAsyncCleanup(stop)

        async def until(event):
            async with asyncio.timeout(4):
                while True:
                    raw = await proc.stdout.readline()
                    if not raw:
                        self.fail(await proc.stderr.read())
                    frame = json.loads(raw)
                    if frame["event"] == event:
                        return frame

        return until, await until("console")

    async def test_parallel_monitors_reopen_one_port(self):
        first, a = await self.reader("--monitor", "--baudrate", "460800")
        second, b = await self.reader("--monitor")
        watch, c = await self.reader("--watch", "--replay")
        self.assertEqual([a["session"]] * 2, [b["session"], c["session"]])
        await watch("history")
        self.service.send_signal(signal.SIGUSR2)
        clients = [first, second, watch]
        for read in clients:
            self.assertTrue((await read("gap"))["reconnecting"])
        states = [await read("console") for read in clients]
        self.assertEqual(len({s["session"] for s in states}), 1)
        for state in states:
            self.assertNotEqual(state["session"], a["session"])
            self.assertFalse(state["can_write"])
            self.assertEqual(state["settings"]["baudrate"], 460800)
        self.assertEqual((await self.client.request("list"))["open_attempts"], 2)

    async def test_watch_does_not_reopen_after_loss(self):
        _, _, a = await self.attach()
        watch, _ = await self.reader("--watch")
        self.service.send_signal(signal.SIGUSR2)
        await watch("gap")
        await asyncio.sleep(0.6)
        self.assertEqual((await self.client.request("list"))["open_attempts"], 1)
        _, _, b = await self.attach()
        self.assertNotEqual(a["session"], b["session"])
        self.assertEqual((await watch("console"))["session"], b["session"])

    async def test_dashboard_monitor_and_return(self):
        busy, owner = await self.client.stream("serial", "serial-01")
        self.addAsyncCleanup(close, owner)
        self.assertEqual((await receive(busy))["state"], "connected")
        master, slave = pty.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        saved = termios.tcgetattr(slave)
        os.set_blocking(master, False)
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "dashboard",
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=os.environ | {"TERM": "xterm-256color"},
        )

        async def expect(text, key=b""):
            if key:
                os.write(master, key)
            buf = b""
            async with asyncio.timeout(5):
                while text not in buf:
                    try:
                        buf += os.read(master, 65536)
                    except BlockingIOError:
                        await asyncio.sleep(0.01)

        try:
            await expect(b"serial-00")
            await expect(b"serial-01", b"/serial-01\r")
            await expect(b"exclusive operation", b"M")
            self.assertEqual((await self.client.request("list"))["open_attempts"], 1)
            await send(owner, op="close")
            await busy.read()
            await expect(b"serial-00", b"/\x15serial-00\r")
            await expect(b"Watching", b"m")
            await expect(b"[History", b"h")
            await expect(b"Take input", b" ")
            await expect(b"Interactive", b"\x1b[Hw")
            await expect(b"shell-qwh", b"shell-qwh")
            # The VT screen consumes control bytes. Verify delivery at the UART.
            await expect(b"after-interrupt", b"\x03after-interrupt")
            row = next(
                i
                for i in (await self.client.request("list"))["interfaces"]
                if i["id"] == "serial-00"
            )
            self.assertEqual(
                row["traffic"]["rx_bytes"], len(b"shell-qwh\x03after-interrupt")
            )
            self.service.send_signal(signal.SIGUSR2)
            await expect(b"Reconnecting")
            await expect(b"Watching", b"\x14wdo-not-send")
            current = await self.client.request("list")
            new = next(i for i in current["interfaces"] if i["id"] == "serial-00")
            self.assertIsNone(new["console"]["writer"])
            self.assertNotEqual(new["console"]["session"], row["console"]["session"])
            self.assertEqual(new["traffic"]["rx_bytes"], row["traffic"]["rx_bytes"])
            await expect(b"Interactive", b"\x14w")
            await expect(b"after-reboot", b"after-reboot")
            await expect(b"Watching", b"\x14w")
            await expect(b"Console detached", b"q")
            await expect(b"Watching", b"M")
            self.service.send_signal(signal.SIGUSR2)
            await expect(b"Reconnecting")
            await expect(b"Console detached", b"\x1d")
            os.write(master, b"q")
            self.assertEqual(await asyncio.wait_for(proc.wait(), 3), 0)
            self.assertEqual(saved, termios.tcgetattr(slave))
        finally:
            if proc.returncode is None:
                proc.kill()
                await proc.wait()

    async def test_no_transfer_during_unacknowledged_control(self):
        ar, aw, a = await self.attach("interactive")
        br, bw, b = await self.attach("watch", a["session"])
        await receive(ar)
        await send(
            aw,
            **bind(a),
            op="control",
            id=1,
            control={"action": "reset", "wiring": "native"},
        )
        await send(aw, **bind(a), op="writer", action="release")
        self.assertEqual((await receive(ar))["code"], "busy")
        self.assertEqual((await receive(ar))["id"], 1)
        await send(bw, **bind(b), op="writer", action="request")
        pending = await receive(ar)
        self.assertTrue((await receive(br))["requested"])
        await close(bw)
        self.assertIsNone((await receive(ar))["requester"])
        await send(
            aw,
            **bind(a),
            op="writer",
            action="accept",
            request_id=pending["request_id"],
        )
        self.assertEqual((await receive(ar))["code"], "expired")

    async def test_watch_never_opens_or_changes_lines(self):
        for flags in (
            [],
            ["--reset"],
            ["--command", "text"],
            ["--dtr"],
            ["--follow"],
            ["--baudrate", "1200"],
        ):
            proc = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                self.address,
                "serial",
                "serial-00",
                "--watch",
                *flags,
                stdin=asyncio.subprocess.DEVNULL,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
            )
            _, err = await asyncio.wait_for(proc.communicate(), 3)
            self.assertNotEqual(proc.returncode, 0)
            if not flags:
                self.assertIn(b"no_active_console", err)
        self.assertEqual((await self.client.request("list"))["open_attempts"], 0)
