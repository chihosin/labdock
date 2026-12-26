import asyncio
import json
import unittest
import uuid

from fixture_peer import close, receive, send
from test_service import BIN


class Interactive(unittest.IsolatedAsyncioTestCase):
    async def memory_request(self, driver_us, *, delay=False):
        grant, instance = str(uuid.uuid4()), str(uuid.uuid4())
        commands = []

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
                                "id": "jtag-a",
                                "identity": "jtag-a",
                                "target": "esp32c3",
                                "strong_identity": True,
                                "grant": grant,
                                "capabilities": ["interactive"],
                                "access": {"target": "esp32c3"},
                            }
                        ],
                    )
                    return
                seq = 0
                stop = 1
                event = {
                    "event": "stopped",
                    "reason": "attach",
                    "registers": [0] * 32 + [0x42001234],
                    "pc": 0x42001234,
                }
                while True:
                    nonce = str(uuid.uuid4())
                    await send(
                        w,
                        **event,
                        target="esp32c3",
                        core=0,
                        grant=grant,
                        instance_id=instance,
                        nonce=nonce,
                        seq=seq,
                        stop=stop,
                        driver_us=driver_us,
                    )
                    reply = await receive(r)
                    if (
                        reply["nonce"] != nonce
                        or reply["seq"] != seq
                        or reply["stop"] != stop
                    ):
                        return
                    op = reply["command"]
                    commands.append(op["op"])
                    if seq == 0 and delay:
                        await asyncio.sleep(1.15)
                    if op["op"] == "read" and delay:
                        await asyncio.sleep(0.56)
                    if op["op"] == "detach":
                        await send(
                            w,
                            event="debug_result",
                            action="interactive",
                            grant=grant,
                            instance_id=instance,
                            interface="jtag-a",
                            released=True,
                            data={
                                "running": True,
                                "abandoned": False,
                                "seq": seq,
                                "stop": stop,
                                "core": 0,
                                "steps": 20,
                                "writes": 0,
                            },
                        )
                        break
                    if op["op"] == "read":
                        event = {
                            "event": "memory",
                            "address": op["address"],
                            "bytes": [i % 256 for i in range(op["length"])],
                        }
                    else:
                        stop += 1
                        event["reason"] = "step"
                    seq += 1
            except (EOFError, ConnectionError, asyncio.IncompleteReadError):
                pass
            finally:
                await close(w)

        host = await asyncio.start_server(peer, "127.0.0.1", 0)
        self.addCleanup(host.close)
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            f"127.0.0.1:{host.sockets[0].getsockname()[1]}",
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
        ops = [{"op": "step", "core": 0, "stop": i} for i in range(1, 21)]
        ops += [
            {
                "op": "read",
                "address": 0x3FC81200,
                "length": 8193,
                "stop": 21,
                "core": 0,
            },
            {"op": "detach", "core": 0, "stop": 21},
        ]
        out, err = await asyncio.wait_for(
            proc.communicate(b"".join((json.dumps(op) + "\n").encode() for op in ops)),
            10,
        )
        return proc.returncode, out, err, commands

    async def test_invalid_driver_timing_stops_before_the_next_read(self):
        code, _, err, commands = await self.memory_request(2**64 - 1)
        self.assertEqual(code, 1, err)
        self.assertEqual(commands.count("read"), 2)
        self.assertNotIn(b"panicked", err)

    async def test_continuous_steps_and_whole_ram_request(self):
        code, out, err, commands = await self.memory_request(13, delay=True)
        self.assertEqual(code, 0, err)
        self.assertEqual(commands.count("step"), 20)
        frames = [json.loads(line) for line in out.splitlines()]
        self.assertEqual(frames[-2]["bytes"], [n % 256 for n in range(8193)])
        self.assertTrue(frames[-1]["released"])
        self.assertGreaterEqual(frames[1]["elapsed_us"], 0)
        notices = [json.loads(line) for line in err.splitlines()]
        self.assertTrue(
            any(
                n["event"] == "waiting_for_reply" and n["replay"] is False
                for n in notices
            )
        )
        self.assertTrue(
            any(
                n["event"] == "reading_memory"
                and n["completed"] == 8192
                and n["total"] == 8193
                for n in notices
            )
        )
        self.assertEqual(commands.count("read"), 3)
        self.assertEqual(frames[-2]["driver_us"], 39)

    async def test_dropped_step_and_write_are_not_replayed(self):
        instance, grant = str(uuid.uuid4()), str(uuid.uuid4())
        address = 0x4080CE80
        requests = []
        access = {"target": "esp32c6", "write": {"address": address, "length": 4}}

        async def peer(r, w):
            try:
                first = await receive(r)
                requests.append(first["op"])
                if first["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        instance_id=instance,
                        fixture_only=False,
                        features=["debug_once"],
                        interfaces=[
                            {
                                "id": "jtag-c6",
                                "identity": "jtag-c6",
                                "strong_identity": True,
                                "grant": grant,
                                "target": "esp32c6",
                                "capabilities": ["interactive"],
                                "access": access,
                            }
                        ],
                    )
                    return
                await send(
                    w,
                    event="stopped",
                    reason="attach",
                    target="esp32c6",
                    core=0,
                    grant=grant,
                    instance_id=instance,
                    nonce=str(uuid.uuid4()),
                    seq=0,
                    stop=1,
                    driver_us=1,
                    pc=0x42000010,
                    registers=[0] * 32 + [0x42000010],
                )
                if isinstance(op, bytes):
                    requests.append(await r.read(512))
                    return
                requests.append((await receive(r))["command"])
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as host:
            for op in (
                b'{"op":"step"}',
                b" " * 32769 + b"\n",
                b"\xff\n",
                {"op": "step"},
                {"op": "write", "address": address, "bytes": [0, 0, 0, 198]},
            ):
                requests.clear()
                grant = str(uuid.uuid4())
                proc = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    f"127.0.0.1:{host.sockets[0].getsockname()[1]}",
                    "--json",
                    "debug",
                    "jtag-c6",
                    "--target",
                    "esp32c6",
                    "--grant",
                    grant,
                    stdin=-1,
                    stdout=-1,
                    stderr=-1,
                )
                line = (
                    op
                    if isinstance(op, bytes)
                    else (json.dumps(op | {"stop": 1, "core": 0}) + "\n").encode()
                )
                out, err = await asyncio.wait_for(proc.communicate(line), 8)
                self.assertNotEqual(proc.returncode, 0)
                self.assertIn(b"outcome_unknown", err)
                self.assertIn(grant.encode(), err)
                self.assertEqual(
                    [json.loads(x)["event"] for x in out.splitlines()], ["stopped"]
                )
                self.assertEqual(
                    requests,
                    ["list", "debug_once", b"" if isinstance(op, bytes) else op],
                )
