"""Two independent S3 core states behind one v2 grant and one stop sequence."""

import asyncio
import json
import struct
import unittest
import uuid

from fixture_peer import close, receive, send
from test_service import BIN


def snapshot(i, n):
    regs = [0] * 16
    regs[1] = [0x3FC90510, 0x3FC925D0][i]
    regs[4] = 40 + n
    return {
        "core": i,
        "pc": [0x40374A90, 0x40374AAF][i] + n * 2,
        "prid": [0xCDCD, 0xABAB][i],
        "windowbase": [4, 15][i],
        "windowstart": [16, 0x8000][i],
        "ps": 0x60025,
        "sp": regs[1],
        "spill": [0] * 4,
        "registers": regs,
        "cause": 1 if n else 32,
        "watch": [0, 0, 0, 0x80000000],
    }


class Dual(unittest.IsolatedAsyncioTestCase):
    async def test_native(self):
        await self.exercise("native")

    async def test_xtensa_threads(self):
        await self.exercise("gdb")

    async def test_gdb_disconnect_does_not_fabricate_detach_or_retry(self):
        await self.exercise("gdb-close")

    async def test_rejects_invalid_stop_and_never_replays(self):
        for cause in (
            "sibling",
            "nonce",
            "budget",
            "stale",
            "loss",
            "heartbeat",
            "core",
            "watch",
        ):
            with self.subTest(cause=cause):
                await self.exercise(cause)

    async def exercise(self, mode):
        grant, instance = str(uuid.uuid4()), str(uuid.uuid4())
        commands = []
        complete = asyncio.Event()
        errors = []

        async def peer(r, w):
            attached = False
            try:
                req = await receive(r)
                if req["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        instance_id=instance,
                        fixture_only=False,
                        features=["debug_once", "v2_s3_dual"],
                        interfaces=[
                            {
                                "id": "jtag-s3",
                                "identity": "jtag-s3",
                                "strong_identity": True,
                                "grant": grant,
                                "target": "esp32s3",
                                "capabilities": ["dual"],
                                "steps": [1, 1],
                            }
                        ],
                    )
                    return
                attached = True
                self.assertEqual(
                    req,
                    {
                        "v": 1,
                        "op": "upgrade",
                        "version": 2,
                        "purpose": "s3_dual",
                        "expected_instance_id": instance,
                    },
                )
                await send(
                    w,
                    event="upgraded",
                    purpose="s3_dual",
                    version=2,
                    instance_id=instance,
                )
                counts = [0, 0]
                nonce = str(uuid.uuid4())
                for corr in range(1, 5):
                    length, kind, number = struct.unpack(
                        ">IIQ", await r.readexactly(16)
                    )
                    self.assertEqual((kind, number), (4 << 24, corr))
                    msg = json.loads(await r.readexactly(length - 12))
                    self.assertEqual(msg["grant"], grant)
                    if corr == 1:
                        self.assertEqual(msg["action"], "dual")
                        self.assertNotIn("core", msg)
                    else:
                        self.assertEqual(msg["nonce"], nonce)
                        self.assertEqual(msg["instance_id"], instance)
                        cmd = msg["command"]
                        self.assertEqual(cmd["stop"], corr - 1)
                        commands.append(cmd["op"] if "core" not in cmd else cmd["core"])
                        if cmd["op"] == "step":
                            counts[cmd["core"]] += 1
                            if mode == "loss":
                                return
                    frame = {"v": 1, "grant": grant, "instance_id": instance}
                    if corr == 4:
                        heartbeats = [[0x5333524D, i, i + 10, i + 20] for i in range(3)]
                        if mode == "heartbeat":
                            heartbeats[-1][-1] = heartbeats[-2][-1]
                        frame.update(
                            event="debug_result",
                            interface="jtag-s3",
                            action="dual",
                            released=True,
                            data={
                                "running": True,
                                "abandoned": False,
                                "steps": counts,
                                "stop": 3,
                                "restored_dcr": [0x600000] * 2,
                                "idcodes": [0x120034E5] * 2,
                                "heartbeats": heartbeats,
                            },
                        )
                    else:
                        cores = [snapshot(i, n) for i, n in enumerate(counts)]
                        if corr == 2:
                            if mode == "sibling":
                                cores[1]["registers"][0] += 1
                            if mode == "watch":
                                cores[0]["watch"][1] = 0x80000000
                        if mode != "nonce":
                            nonce = str(uuid.uuid4())
                        frame.update(
                            event="stopped",
                            target="esp32s3",
                            cores=cores,
                            steps=[1, 1],
                            issued=counts,
                            stop=corr,
                            nonce=nonce,
                        )
                    body = json.dumps(frame).encode()
                    w.write(struct.pack(">IIQ", 12 + len(body), 5 << 24, corr) + body)
                    await w.drain()
            except (asyncio.IncompleteReadError, ConnectionError):
                pass
            except (AssertionError, KeyError, ValueError, TypeError) as exc:
                errors.append(exc)
            finally:
                if attached:
                    complete.set()
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as server:
            cmd = ["bridge", "debug"] if mode.startswith("gdb") else ["debug"]
            proc = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                f"127.0.0.1:{server.sockets[0].getsockname()[1]}",
                "--json",
                *cmd,
                "jtag-s3",
                "--target",
                "esp32s3",
                "--grant",
                grant,
                stdin=-1,
                stdout=-1,
                stderr=-1,
            )
            try:
                if mode == "gdb-close":
                    port = json.loads(
                        await asyncio.wait_for(proc.stdout.readline(), 4)
                    )["port"]
                    reader, writer = await asyncio.open_connection("127.0.0.1", port)
                    try:
                        writer.write(b"$?#3f")
                        await writer.drain()
                        reply = await asyncio.wait_for(reader.readuntil(b"#"), 2)
                        self.assertIn(b"T05thread:1;", reply)
                        await asyncio.wait_for(reader.readexactly(2), 2)
                    finally:
                        await close(writer)
                    data = b""
                elif mode == "gdb":
                    port = json.loads(
                        await asyncio.wait_for(proc.stdout.readline(), 4)
                    )["port"]
                    gdb = await asyncio.create_subprocess_exec(
                        "xtensa-espressif_esp32s3_zephyr-elf-gdb",
                        "-nx",
                        "-batch",
                        "-ex",
                        f"target remote 127.0.0.1:{port}",
                        "-ex",
                        "info threads",
                        "-ex",
                        "thread 1",
                        "-ex",
                        "p/x $prid",
                        "-ex",
                        "set scheduler-locking step",
                        "-ex",
                        "si",
                        "-ex",
                        "thread 2",
                        "-ex",
                        "p/x $prid",
                        "-ex",
                        "si",
                        "-ex",
                        "detach",
                        stdout=-1,
                        stderr=-2,
                    )
                    output, _ = await asyncio.wait_for(gdb.communicate(), 12)
                    self.assertEqual(gdb.returncode, 0, output)
                    for value in (b"0xcdcd", b"0xabab"):
                        self.assertIn(value, output)
                    data = b""
                else:
                    ops = [
                        {"op": "step", "core": 0, "stop": 1},
                        {"op": "step", "core": 1, "stop": 2},
                        {"op": "detach", "stop": 3},
                    ]
                    if mode == "budget":
                        ops[1]["core"] = 0
                    if mode == "stale":
                        ops[1]["stop"] = 1
                    if mode == "core":
                        ops[0]["core"] = 2
                    data = b"".join(json.dumps(x).encode() + b"\n" for x in ops)
                out, err = await asyncio.wait_for(proc.communicate(data), 5)
                await asyncio.wait_for(complete.wait(), 2)
                self.assertFalse(errors, errors)
                if mode in ("native", "gdb"):
                    self.assertEqual(proc.returncode, 0, err)
                    self.assertEqual(commands, [0, 1, "detach"])
                    self.assertTrue(json.loads(out.splitlines()[-1])["released"])
                else:
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertIn(b"outcome_unknown", err)
                    expected = {
                        "core": [],
                        "gdb-close": [],
                        "heartbeat": [0, 1, "detach"],
                    }.get(mode, [0])
                    self.assertEqual(commands, expected)
            finally:
                if proc.returncode is None:
                    proc.kill()
                    await proc.wait()


class DualSnapshot(unittest.IsolatedAsyncioTestCase):
    async def test_register_only_pair_requires_both_cores_and_restoration(self):
        instance, grant = str(uuid.uuid4()), str(uuid.uuid4())
        seen = []

        async def peer(r, w):
            try:
                req = await receive(r)
                if req["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        fixture_only=False,
                        instance_id=instance,
                        features=["debug_once"],
                        interfaces=[
                            {
                                "id": "jtag-s3",
                                "identity": "jtag-s3",
                                "strong_identity": True,
                                "grant": grant,
                                "target": "esp32s3",
                                "capabilities": ["dual-snapshot"],
                            }
                        ],
                    )
                    return
                seen.append(req["action"])
                data = {
                    "idcodes": [0x120034E5] * 2,
                    "running": True,
                    "steps": [0, 0],
                    "restored_dcr": [0x600000] * 2,
                    "cores": [snapshot(i, 0) for i in range(2)],
                }
                for core in data["cores"]:
                    for key in ("watch", "registers", "spill"):
                        del core[key]
                if mode == "swapped":
                    data["cores"].reverse()
                if mode == "resume":
                    data["running"] = False
                if mode == "dcr":
                    data["restored_dcr"][0] |= 1
                if mode == "step":
                    data["steps"][1] = 1
                await send(
                    w,
                    event="debug_result",
                    grant=grant,
                    instance_id=instance,
                    interface="jtag-s3",
                    action="dual-snapshot",
                    released=True,
                    data=data,
                )
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as server:
            for mode in ("swapped", "resume", "dcr", "step", "ok"):
                proc = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    f"127.0.0.1:{server.sockets[0].getsockname()[1]}",
                    "--json",
                    "debug",
                    "jtag-s3",
                    "--target",
                    "esp32s3",
                    "--once",
                    "dual-snapshot",
                    stdout=-1,
                    stderr=-1,
                )
                out, err = await asyncio.wait_for(proc.communicate(), 5)
                self.assertEqual(proc.returncode == 0, mode == "ok", err)
                if mode == "ok":
                    self.assertEqual(
                        json.loads(out)["data"]["cores"][1]["prid"], 0xABAB
                    )
            self.assertEqual(seen, ["dual-snapshot"] * 5)
