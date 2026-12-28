import asyncio
import unittest

from fixture_peer import close, decode, receive, send
from test_service import BIN


class Loss(unittest.IsolatedAsyncioTestCase):
    async def test_unknown_writes_are_never_replayed(self):
        for fault in ("loss", "wrong", "gap", "early"):
            writes = []
            calls = []

            async def peer(r, w, calls=calls, writes=writes, fault=fault):
                try:
                    q = await receive(r)
                    if q["op"] == "list":
                        await send(
                            w,
                            event="inventory",
                            fixture_only=True,
                            instance_id="11111111-1111-4111-8111-111111111111",
                            features=["serial_close_on_gap"],
                        )
                        return
                    calls.append(q)
                    await send(w, event="ready")
                    if fault == "early":
                        return
                    await send(w, event="state", state="connected")
                    block = await receive(r)
                    writes.append(decode(block["data"]))
                    if fault == "wrong":
                        await send(w, event="ack", id="unrelated")
                    if fault == "gap":
                        await send(
                            w, event="state", state="waiting", reception_gap=True
                        )
                finally:
                    await close(w)

            async with await asyncio.start_server(peer, "127.0.0.1", 0) as listener:
                address = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
                for _ in range(10):
                    p = await asyncio.create_subprocess_exec(
                        BIN,
                        "--endpoint",
                        address,
                        "serial",
                        "serial-00",
                        "--command",
                        "once",
                        "--duration",
                        "0.01",
                        stdout=asyncio.subprocess.PIPE,
                        stderr=asyncio.subprocess.PIPE,
                    )
                    _, err = await asyncio.wait_for(p.communicate(), 3)
                    self.assertNotEqual(p.returncode, 0)
                    self.assertIn(
                        b"not_sent" if fault == "early" else b"delivery_unknown", err
                    )
                self.assertEqual(len(calls), 10)
                self.assertEqual(writes, [] if fault == "early" else [b"once\n"] * 10)

    async def test_lost_step_never_replayed(self):
        import json
        import struct
        import uuid

        instance = str(uuid.uuid4())
        sessions = []
        steps = []

        async def peer(r, w):
            try:
                command = await receive(r)
                if command["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        fixture_only=True,
                        instance_id=instance,
                        features=["fixture_debug"],
                    )
                    return
                sid = str(uuid.uuid4())
                sessions.append(sid)
                await send(
                    w,
                    event="upgraded",
                    version=2,
                    purpose="fixture_debug",
                    session=sid,
                    instance_id=instance,
                    stop=1,
                )
                length, kind, ident = struct.unpack(">IIQ", await r.readexactly(16))
                msg = json.loads(await r.readexactly(length - 12))
                steps.append((kind, ident, msg["op"], msg["session"]))
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as listener:
            for _ in range(10):
                addr = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
                p = await asyncio.create_subprocess_exec(
                    BIN,
                    "--json",
                    "--endpoint",
                    addr,
                    "debug",
                    "probe-fixture",
                    "--target",
                    "fixture-arm",
                    stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                )
                data = b'{"id":1,"op":"step","core":0,"stop":1}\n'
                stdout, stderr = await asyncio.wait_for(p.communicate(data), 3)
                self.assertNotEqual(p.returncode, 0)
                self.assertIn(b"outcome_unknown", stderr)
                self.assertEqual(len(stdout.splitlines()), 1)
        self.assertEqual(len(sessions), 10)
        self.assertEqual(steps, [(4 << 24, 1, "step", sid) for sid in sessions])

    async def test_physical_step_lost_result_is_never_repeated(self):
        import uuid

        instance = str(uuid.uuid4())
        grant = str(uuid.uuid4())
        dispatches = []

        async def peer(r, w):
            try:
                req = await receive(r)
                if req["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        instance_id=instance,
                        fixture_only=False,
                        features=["debug_once"],
                        interfaces=[
                            {
                                "id": "jtag-test",
                                "identity": "jtag-test",
                                "strong_identity": True,
                                "target": "esp32c6",
                                "grant": grant,
                                "capabilities": ["step"],
                            }
                        ],
                    )
                else:
                    dispatches.append(req)
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as listener:
            address = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
            p = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                address,
                "debug",
                "jtag-test",
                "--target",
                "esp32c6",
                "--once",
                "step",
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
            )
            _, err = await asyncio.wait_for(p.communicate(), 3)
            self.assertNotEqual(p.returncode, 0)
            self.assertIn(b"outcome_unknown", err)
            self.assertEqual(len(dispatches), 1)
            self.assertEqual(dispatches[0]["expected_instance_id"], instance)
            self.assertEqual(dispatches[0]["expected_identity"], "jtag-test")
            self.assertEqual(dispatches[0]["grant"], grant)

    async def test_monitor_waits_for_usb_identity_despite_reused_tty(self):
        import uuid

        instance = str(uuid.uuid4())
        original = {
            "id": "board",
            "kind": "serial",
            "identity": "usb:unique",
            "strong_identity": True,
            "path": "/dev/ttyACM0",
            "alias": "desk",
            "alias_ambiguous": False,
            "state": "online",
            "discovery_state": "fresh",
        }
        replacement = original | {"id": "another", "identity": "usb:other"}
        returned = original | {"path": "/dev/ttyACM3", "alias": ""}
        scans = [[original], [], [replacement], [replacement, returned]]
        opens = []

        async def peer(r, w):
            try:
                req = await receive(r)
                if req["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        fixture_only=False,
                        instance_id=instance,
                        features=["serial_close_on_gap", "shared_console"],
                        interfaces=scans.pop(0),
                    )
                    return
                opens.append(req)
                settings = {"baudrate": 115200, "dtr": True, "rts": False}
                await send(w, event="ready", interface=req["interface"])
                await send(w, event="state", state="connected", settings=settings)
                await send(
                    w,
                    event="console",
                    session=str(uuid.uuid4()),
                    can_write=False,
                    settings=settings,
                    epoch=0,
                )
                if len(opens) == 1:
                    await send(
                        w,
                        event="state",
                        state="waiting",
                        reception_gap=True,
                        reason="device lost",
                    )
                else:
                    await send(w, event="data", data="YWJj")
                    await receive(r)
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as listener:
            address = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
            p = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                address,
                "serial",
                "desk",
                "--monitor",
                "--duration",
                "1.6",
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
            )
            try:
                out, err = await asyncio.wait_for(p.communicate(), 4)
            finally:
                if p.returncode is None:
                    p.kill()
                    await p.wait()
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(out, b"abc")
        self.assertEqual(scans, [])
        self.assertEqual(len(opens), 2)
        for req in opens:
            self.assertEqual(req["expected_instance_id"], instance)
            self.assertEqual(req["expected_identity"], original["identity"])
            self.assertEqual(req["interface"], "board")
            self.assertEqual(req["console"], "monitor")
            self.assertEqual(req["settings"], {"baudrate": 115200})

    async def test_follow_reselects_only_same_strong_instance(self):
        import uuid

        for replacement in ("other", "weak", "restart"):
            instance = str(uuid.uuid4())
            sessions = []

            async def peer(
                r, w, instance=instance, kind=replacement, sessions=sessions
            ):
                try:
                    req = await receive(r)
                    if req["op"] == "list":
                        change = len(sessions) >= 2
                        await send(
                            w,
                            event="inventory",
                            fixture_only=False,
                            instance_id=str(uuid.uuid4())
                            if change and kind == "restart"
                            else instance,
                            features=["serial_close_on_gap"],
                            interfaces=[
                                {
                                    "id": "serial-live",
                                    "state": "online",
                                    "identity": "new"
                                    if change and kind == "other"
                                    else "same",
                                    "strong_identity": not (change and kind == "weak"),
                                }
                            ],
                        )
                    elif req["op"] == "serial":
                        sessions.append(req)
                        await send(w, event="ready")
                        await send(w, event="state", state="connected")
                        await send(w, event="data", data="YWJj")
                        await send(
                            w, event="state", state="waiting", reception_gap=True
                        )
                finally:
                    await close(w)

            async with await asyncio.start_server(peer, "127.0.0.1", 0) as listener:
                address = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
                p = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    address,
                    "serial",
                    "serial-live",
                    "--follow",
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                )
                try:
                    out, err = await asyncio.wait_for(p.communicate(), 5)
                finally:
                    if p.returncode is None:
                        p.kill()
                        await p.wait()
                self.assertNotEqual(p.returncode, 0)
                self.assertEqual(out, b"abcabc", err)
                self.assertIn(b"gap", err)
                self.assertEqual(len(sessions), 2)
                for req in sessions:
                    self.assertEqual(req["expected_instance_id"], instance)
                    self.assertEqual(req["expected_identity"], "same")
                    self.assertTrue(req["close_on_gap"])

    async def test_bridge_pins_physical_alias_before_open(self):
        import uuid

        instance = str(uuid.uuid4())
        for ambiguous in (False, True, "duplicate"):
            sessions = []

            async def peer(r, w, sessions=sessions, ambiguous=ambiguous):
                try:
                    req = await receive(r)
                    if req["op"] == "list":
                        await send(
                            w,
                            event="inventory",
                            fixture_only=False,
                            instance_id=instance,
                            features=["serial_close_on_gap"],
                            interfaces=[
                                {
                                    "id": "serial-live",
                                    "alias": "A",
                                    "alias_ambiguous": ambiguous is True,
                                    "identity": "board",
                                    "strong_identity": True,
                                    "state": "online",
                                }
                            ]
                            + (
                                [{"id": "serial-live"}]
                                if ambiguous == "duplicate"
                                else []
                            ),
                        )
                    else:
                        sessions.append(req)
                finally:
                    await close(w)

            async with await asyncio.start_server(peer, "127.0.0.1", 0) as listener:
                addr = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
                p = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    addr,
                    "bridge",
                    "serial",
                    "A",
                    stderr=asyncio.subprocess.PIPE,
                )
                _, err = await asyncio.wait_for(p.communicate(), 4)
                self.assertNotEqual(p.returncode, 0)
                if ambiguous:
                    self.assertIn(b"ambiguous", err)
                    self.assertFalse(sessions)
                else:
                    self.assertEqual(len(sessions), 1)
                    self.assertEqual(sessions[0]["interface"], "serial-live")
                    self.assertEqual(sessions[0]["expected_instance_id"], instance)
                    self.assertEqual(sessions[0]["expected_identity"], "board")

    async def test_follow_loss_relay(self):
        import sys
        import uuid
        from pathlib import Path

        sys.path.append(str(Path(__file__).resolve().parents[2] / "tools/lab"))
        from service_serial import follow_gap

        instance = str(uuid.uuid4())
        sessions = []

        async def peer(r, w):
            try:
                req = await receive(r)
                if req["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        fixture_only=False,
                        instance_id=instance,
                        features=["serial_close_on_gap"],
                        interfaces=[
                            {
                                "id": "serial-live",
                                "state": "online",
                                "identity": "fixed",
                                "strong_identity": True,
                            }
                        ],
                    )
                else:
                    sessions.append(req)
                    await send(w, event="ready")
                    await send(w, event="state", state="connected")
                    await r.read()
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as server:
            address = f"127.0.0.1:{server.sockets[0].getsockname()[1]}"
            await follow_gap(BIN, address, "serial-live", instance)
        self.assertEqual(len(sessions), 2)
        self.assertEqual(sessions[0], sessions[1])

    async def test_preconnect_buffer_is_bounded_and_ordered(self):
        import json
        import uuid

        from fixture_peer import encode

        instance = str(uuid.uuid4())
        block = bytes(range(256)) * 128
        for overflow in [False, True]:
            arrived = asyncio.Event()
            requests = []

            async def peer(r, w, overflow=overflow, arrived=arrived, requests=requests):
                try:
                    req = await receive(r)
                    if req["op"] == "list":
                        await send(
                            w,
                            event="inventory",
                            fixture_only=True,
                            instance_id=instance,
                            features=["serial_close_on_gap"],
                        )
                        return
                    requests.append(req)
                    await send(w, event="ready")
                    await send(w, event="state", state="connected")
                    for data in [block, block[::-1]]:
                        await send(w, event="data", data=encode(data))
                    if overflow:
                        await send(w, event="data", data=encode(b"x"))
                    arrived.set()
                    await r.read()
                finally:
                    await close(w)

            async with await asyncio.start_server(peer, "127.0.0.1", 0) as listener:
                addr = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
                p = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    addr,
                    "bridge",
                    "serial",
                    "A",
                    stdout=-1,
                    stderr=-1,
                )
                try:
                    ready = json.loads(await asyncio.wait_for(p.stdout.readline(), 3))
                    await asyncio.wait_for(arrived.wait(), 2)
                    self.assertEqual(requests[0]["expected_instance_id"], instance)
                    if not overflow:
                        r, w = await asyncio.open_connection("127.0.0.1", ready["port"])
                        try:
                            data = await asyncio.wait_for(r.readexactly(65536), 3)
                            self.assertEqual(data, block + block[::-1])
                        finally:
                            await close(w)
                    _, err = await asyncio.wait_for(p.communicate(), 3)
                    self.assertEqual(p.returncode != 0, overflow, err)
                    if overflow:
                        self.assertIn(b"overflow", err)
                finally:
                    if p.returncode is None:
                        p.kill()
                        await p.wait()
