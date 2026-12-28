"""Device-free lease and loss checks against the packaged Rust CLI."""

import asyncio
import json
import signal
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

from fixture_peer import close, decode, receive, send
from test_service import BIN


class Automatic(unittest.TestCase):
    def test_auto_scoped_grant_without_fixed_selection(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "actions.json"
            board = "serial-" + "c" * 20
            path.write_text(
                json.dumps(
                    {
                        board: {
                            "grant": str(uuid.uuid4()),
                            "serial_sha256": "d" * 64,
                            "action": {"type": "esp_jtag_inspect", "target": "esp32c3"},
                        }
                    }
                )
            )
            path.chmod(0o600)
            with subprocess.Popen(
                [
                    BIN,
                    "serve",
                    "--no-tui",
                    "--bind",
                    "127.0.0.1:0",
                    "--mode",
                    "auto",
                    "--grants",
                    path,
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            ) as service:
                try:
                    line = service.stdout.readline()
                    if not line:
                        self.fail(service.stderr.read())
                    endpoint = json.loads(line)["endpoint"]
                    inv = json.loads(
                        subprocess.check_output(
                            [BIN, "--endpoint", endpoint, "--json", "list"], timeout=5
                        )
                    )
                    self.assertEqual(inv["mode"], "auto")
                    self.assertIn("debug_once", inv["features"])
                    self.assertFalse(any("grant" in i for i in inv["interfaces"]))
                finally:
                    service.terminate()
                    service.wait(4)


class SerialSafety(unittest.IsolatedAsyncioTestCase):
    async def start_cli(self, peer, *args):
        server = await asyncio.start_server(peer, "127.0.0.1", 0)
        self.addAsyncCleanup(server.wait_closed)
        self.addCleanup(server.close)
        p = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            f"127.0.0.1:{server.sockets[0].getsockname()[1]}",
            "--json",
            *args,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )

        async def finish():
            if p.returncode is None:
                p.kill()
            await p.wait()

        self.addAsyncCleanup(finish)
        return p

    async def test_normal_exit_waits_for_owner_to_release(self):
        released = asyncio.Event()

        async def peer(r, w):
            try:
                req = await receive(r)
                if req["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        fixture_only=False,
                        instance_id="11111111-1111-4111-8111-111111111111",
                        features=["serial_close_on_gap"],
                        interfaces=[
                            {
                                "id": "serial-live",
                                "state": "online",
                                "strong_identity": True,
                                "identity": "test",
                            }
                        ],
                    )
                    return
                self.assertEqual(req["expected_identity"], "test")
                await send(w, event="ready")
                await send(w, event="state", state="connected")
                if not await r.read(1):
                    await asyncio.sleep(0.15)
                    released.set()
            except (EOFError, asyncio.IncompleteReadError):
                pass
            finally:
                await close(w)

        proc = await self.start_cli(peer, "serial", "serial-live", "--duration", "0.05")
        _, err = await asyncio.wait_for(proc.communicate(), 3)
        self.assertEqual(proc.returncode, 0, err)
        self.assertTrue(released.is_set())

    async def test_attachment_requires_reselection_after_gap(self):
        opens = []
        inst = str(uuid.uuid4())

        async def peer(r, w):
            try:
                req = await receive(r)
                if req["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        fixture_only=False,
                        instance_id=inst,
                        features=["serial_close_on_gap"],
                        interfaces=[
                            {
                                "id": "serial-live",
                                "state": "online",
                                "identity": "same" if len(opens) < 2 else "changed",
                                "strong_identity": False,
                                "identity_scope": "attachment",
                            }
                        ],
                    )
                else:
                    opens.append(req["op"])
                    await send(w, event="ready")
                    await send(w, event="state", state="connected")
                    await send(w, event="state", state="waiting", reception_gap=True)
            finally:
                await close(w)

        p = await self.start_cli(peer, "serial", "serial-live", "--follow")
        await asyncio.wait_for(p.communicate(), 4)
        self.assertNotEqual(p.returncode, 0)
        self.assertLessEqual(len(opens), 1)

    async def test_rfc2217_unknown_delivery(self):
        for op, data in [
            ("write", b"X"),
            ("configure", bytes([255, 250, 44, 5, 8, 255, 240])),
        ]:
            for loss in (True, False):
                with self.subTest(op=op, loss=loss):
                    received = asyncio.Event()

                    async def peer(r, w, received=received, op=op, loss=loss):
                        try:
                            req = await receive(r)
                            if req["op"] == "list":
                                await send(
                                    w,
                                    event="inventory",
                                    fixture_only=False,
                                    instance_id=str(uuid.uuid4()),
                                    features=["serial_close_on_gap", "serial_control"],
                                    interfaces=[
                                        {
                                            "id": "serial-live",
                                            "state": "online",
                                            "identity": "same",
                                            "strong_identity": True,
                                        }
                                    ],
                                )
                            else:
                                await send(w, event="ready")
                                await send(w, event="state", state="connected")
                                while True:
                                    msg = await receive(r)
                                    if msg["op"] == "ping":
                                        await send(w, event="pong")
                                        continue
                                    self.assertEqual(msg["op"], op)
                                    if op == "write":
                                        self.assertEqual(decode(msg["data"]), b"X")
                                    received.set()
                                    if not loss:
                                        await r.read()
                                    return
                        finally:
                            await close(w)

                    p = await self.start_cli(
                        peer, "bridge", "serial", "serial-live", "--rfc2217"
                    )
                    port = json.loads(await asyncio.wait_for(p.stdout.readline(), 3))[
                        "port"
                    ]
                    _, w = await asyncio.open_connection("127.0.0.1", port)
                    try:
                        w.write(data)
                        await w.drain()
                        await asyncio.wait_for(received.wait(), 3)
                        if not loss:
                            p.terminate()
                        _, err = await asyncio.wait_for(p.communicate(), 3)
                        self.assertNotEqual(p.returncode, 0)
                        self.assertIn(b"delivery_unknown", err)
                    finally:
                        await close(w)


class NativeDebug(unittest.IsolatedAsyncioTestCase):
    async def test_correlated_v2_and_partial_batch(self):

        for mode in ["partial", "cancelled", "halt_only", "wrong_id", "downgrade"]:
            with self.subTest(mode=mode):
                await self.check_mode(mode)

    async def check_mode(self, mode):
        import struct

        grant = str(uuid.uuid4())
        instance = str(uuid.uuid4())
        seen = []
        finished = asyncio.Event()

        async def peer(r, w):
            try:
                req = await receive(r)
                if req["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        instance_id=instance,
                        fixture_only=False,
                        features=["debug_once", "v2_riscv_debug"],
                        interfaces=[
                            {
                                "id": "jtag-a",
                                "identity": "jtag-a",
                                "target": "esp32c3",
                                "strong_identity": True,
                                "grant": grant,
                                "capabilities": ["interactive"],
                                "access": {
                                    "target": "esp32c3",
                                    "halt_only": mode == "halt_only",
                                },
                            }
                        ],
                    )
                    return
                try:
                    if req["op"] != "upgrade":
                        seen.append("wrong_upgrade")
                        return
                    await send(
                        w,
                        event="upgraded",
                        purpose="riscv_debug",
                        version=1 if mode == "downgrade" else 2,
                        instance_id=instance,
                    )
                    corr = 1
                    steps = 0
                    while True:
                        length, kind, i = struct.unpack(">IIQ", await r.readexactly(16))
                        frame = json.loads(await r.readexactly(length - 12))
                        if i != corr or kind != 4 << 24:
                            seen.append("wrong_header")
                            return
                        op = frame.get("command", frame)["op"]
                        seen.append(op)
                        if op == "step":
                            steps += 1
                            if mode == "cancelled":
                                p.send_signal(signal.SIGINT)
                                # Withhold the in-flight reply while the CLI handles SIGINT.
                                await asyncio.sleep(0.1)
                        msg = {
                            "v": 1,
                            "grant": grant,
                            "instance_id": instance,
                            "core": 0,
                            "stop": 1 + steps,
                            "target": "esp32c3",
                            "nonce": str(uuid.uuid4()),
                            "seq": corr - 1,
                            "driver_us": 2,
                        }
                        if op == "debug_once":
                            msg.update(event="stopped", reason="attach")
                            if mode != "halt_only":
                                msg.update(registers=[0] * 33, pc=0)
                        elif op == "step":
                            msg.update(
                                event="stopped", reason="step", registers=[0] * 33, pc=0
                            )
                        elif op == "breakpoint":
                            msg.update(event="rejected", reason="breakpoint_capacity")
                        elif op == "detach":
                            msg.update(
                                event="debug_result",
                                interface="jtag-a",
                                action="interactive",
                                released=True,
                                data={
                                    "steps": steps,
                                    "writes": 0,
                                    "core": 0,
                                    "stop": 1 + steps,
                                    "abandoned": False,
                                    "running": True,
                                    "idcode": 0x5C25,
                                    "seq": corr - 2,
                                },
                            )
                        else:
                            return
                        data = json.dumps(msg).encode()
                        w.write(
                            struct.pack(
                                ">IIQ",
                                len(data) + 12,
                                5 << 24,
                                corr + int(mode == "wrong_id"),
                            )
                            + data
                        )
                        await w.drain()
                        if op == "detach":
                            return
                        corr += 1
                finally:
                    finished.set()
            except (asyncio.IncompleteReadError, ConnectionError):
                pass
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as server:
            p = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                f"127.0.0.1:{server.sockets[0].getsockname()[1]}",
                "--json",
                "debug",
                "jtag-a",
                "--target",
                "esp32c3",
                "--grant",
                grant,
                stdin=-1,
                stdout=-1,
                stderr=-1,
            )
            operations = [
                {"op": "step"},
                {"op": "breakpoint", "address": 0x42000000, "enabled": True},
                {"op": "step"},
            ]
            line = (
                json.dumps(
                    {
                        "op": "batch",
                        "core": 0,
                        "stop": 1,
                        "operations": operations,
                    }
                )
                + "\n"
            )
            out, err = await asyncio.wait_for(p.communicate(line.encode()), 4)
            await asyncio.wait_for(finished.wait(), 1)
            if mode in ("wrong_id", "downgrade"):
                self.assertNotEqual(p.returncode, 0)
                self.assertEqual(seen, [] if mode == "downgrade" else ["debug_once"])
            else:
                self.assertEqual(p.returncode, 0, err)
                frames = list(map(json.loads, out.splitlines()))
                self.assertTrue(frames[-1]["released"])
                if mode in ("partial", "cancelled"):
                    extra = ["breakpoint"] if mode == "partial" else []
                    self.assertEqual(seen, ["debug_once", "step", *extra, "detach"])
                    self.assertEqual(frames[-2]["completed"], 1)
                    self.assertEqual(frames[-2]["stop"], 2)
                    self.assertEqual(
                        frames[-2]["status"], "rejected" if extra else "cancelled"
                    )
                else:
                    self.assertEqual(seen, ["debug_once", "detach"])


class PhysicalProtocol(unittest.IsolatedAsyncioTestCase):
    async def test_scoped_v2_and_disjoint_staging_without_devices(self):
        import hashlib
        import struct

        from fixture_peer import Peer

        identity = "no-such-board"
        board = "serial-" + hashlib.sha256(identity.encode()).hexdigest()[:20]
        task = str(uuid.uuid4())
        images = [b"a" * 4096, b"b" * 4096]
        files = [
            {
                "format": "bin",
                "address": a,
                "size": len(b),
                "sha256": hashlib.sha256(b).hexdigest(),
            }
            for a, b in zip((32768, 65536), images)
        ]
        action = {
            "type": "esp_ranges",
            "target": "esp32c3",
            "ranges": [
                {
                    "address": f["address"],
                    "size": f["size"],
                    "sha256": f["sha256"],
                    "previous_md5": "f" * 32,
                }
                for f in files
            ],
        }
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp) / "state"
            state.mkdir(mode=0o700)
            (Path(tmp) / "scratch").mkdir(mode=0o700)
            path = state / "actions.json"
            debug = "serial-" + "c" * 20
            path.write_text(
                json.dumps(
                    {
                        board: {
                            "grant": task,
                            "serial_sha256": "a" * 64,
                            "action": action,
                        },
                        debug: {
                            "grant": str(uuid.uuid4()),
                            "serial_sha256": "d" * 64,
                            "action": {
                                "type": "riscv_debug",
                                "access": {"target": "esp32c3", "halt_only": True},
                            },
                        },
                    }
                )
            )
            path.chmod(0o600)
            args = (
                BIN,
                "serve",
                "--no-tui",
                "--bind",
                "127.0.0.1:0",
                "--publish",
                board,
                "--publish",
                debug,
                "--grants",
                path,
                "--staging-dir",
                Path(tmp) / "scratch",
            )
            proc = await asyncio.create_subprocess_exec(*args, stdout=-1)
            try:
                init = json.loads(await asyncio.wait_for(proc.stdout.readline(), 5))
                peer = Peer(init["endpoint"], "check")
                instance = init["instance_id"]
                r, w = await peer.connect()
                await send(
                    w,
                    op="upgrade",
                    version=2,
                    purpose="riscv_debug",
                    expected_instance_id=instance,
                )
                self.assertEqual((await receive(r))["event"], "upgraded")

                def packet(kind, corr, b):
                    return struct.pack(">IIQ", len(b) + 12, kind << 24, corr) + b

                w.write(
                    packet(
                        4,
                        1,
                        json.dumps(
                            {
                                "v": 1,
                                "op": "debug_once",
                                "action": "interactive",
                                "expected_instance_id": instance,
                            }
                        ).encode(),
                    )
                )
                size, kind, corr = struct.unpack(">IIQ", await r.readexactly(16))
                self.assertEqual((kind, corr), (5 << 24, 1))
                self.assertEqual(
                    json.loads(await r.readexactly(size - 12))["code"], "invalid"
                )
                await close(w)
                req = {
                    "op": "upgrade",
                    "version": 2,
                    "purpose": "managed_esp",
                    "target": "esp32c3",
                    "controller": "test",
                    "interface": board,
                    "expected_identity": identity,
                    "expected_instance_id": instance,
                    "task_id": task,
                }
                for manifest in [files[:1], files]:
                    r, w = await peer.connect()
                    await send(w, files=manifest, **req)
                    result = await receive(r)
                    if len(manifest) == 1:
                        self.assertEqual(result["event"], "error")
                        await close(w)
                        continue
                    self.assertEqual(result["event"], "upgraded")
                    for n, b in enumerate(images):
                        w.write(packet(7, 1, struct.pack(">HQ", n, 0) + b))
                    w.write(packet(8, 1, b""))
                    size, kind, corr = struct.unpack(">IIQ", await r.readexactly(16))
                    self.assertEqual((kind, corr), (9 << 24, 1))
                    self.assertEqual(
                        json.loads(await r.readexactly(size - 12))["event"], "accepted"
                    )
                    await close(w)
                record = await peer.wait_job(task, expected_instance_id=instance)
                self.assertEqual(record["state"], "failed")
                self.assertIs(record["programmed"], False)
                self.assertNotIn("verification", record)
                self.assertEqual(record["files"], files)
                pending = state / ("c6-" + "a" * 64 + ".pending")
                receipt = state / (task + ".json")
                self.assertFalse(pending.exists())
                self.assertEqual(json.loads(receipt.read_bytes())["task"], record)
                proc.kill()
                await proc.wait()

                # Simulate a crash after reservation but before a durable result.
                # Even a fresh grant for this board must be fenced after restart.
                receipt.unlink()
                pending.hardlink_to(state / (task + ".request"))
                marker = pending.read_bytes()
                grants = json.loads(path.read_bytes())
                grants[board]["grant"] = req["task_id"] = str(uuid.uuid4())
                path.write_text(json.dumps(grants))
                stage = Path(tmp) / "scratch" / f"stage-{instance}"
                stage.mkdir(mode=0o700, exist_ok=True)
                stale = stage / str(uuid.uuid4())
                stale.mkdir(mode=0o700)
                kept = stage / str(uuid.uuid4())
                kept.mkdir(mode=0o700)
                (kept / "0").write_bytes(images[0])
                proc = await asyncio.create_subprocess_exec(*args, stdout=-1)
                init = json.loads(await asyncio.wait_for(proc.stdout.readline(), 5))
                self.assertNotEqual(init["instance_id"], instance)
                peer = Peer(init["endpoint"], "restart")
                for expected, code in [
                    (instance, "instance_changed"),
                    (init["instance_id"], "reconcile_required"),
                ]:
                    req["expected_instance_id"] = expected
                    r, w = await peer.connect()
                    await send(w, files=files, **req)
                    result = await receive(r)
                    await close(w)
                    self.assertEqual(result["code"], code)
                self.assertEqual(pending.read_bytes(), marker)
                self.assertFalse(receipt.exists())
                self.assertFalse(stale.exists())
                self.assertEqual((kept / "0").read_bytes(), images[0])
            finally:
                if proc.returncode is None:
                    proc.terminate()
                await proc.wait()
