import asyncio
import json
import unittest
import uuid

from fixture_peer import close, receive, send
from test_service import BIN


class BridgeReady(unittest.IsolatedAsyncioTestCase):
    async def exercise(self, mode):
        grant, instance = str(uuid.uuid4()), str(uuid.uuid4())
        attached = asyncio.Event()
        resume = asyncio.Event()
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
                                "alias": "lab-c3",
                                "alias_ambiguous": False,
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
                commands.append((req["op"], req["interface"], req["expected_identity"]))
                attached.set()
                await resume.wait()
                await send(
                    w,
                    event="stopped",
                    reason="attach",
                    registers=[0] * 32 + [0x42001234],
                    pc=0x42001234,
                    target="esp32c3",
                    core=0,
                    grant=grant,
                    instance_id=instance,
                    nonce=str(uuid.UUID(int=0) if mode == "nil" else uuid.uuid4()),
                    seq=0,
                    stop=2 if mode == "stale" else 1,
                    driver_us=1,
                )
                if mode in ("detach", "counts"):
                    commands.append((await receive(r))["command"]["op"])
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
                            "seq": 0,
                            "stop": 1,
                            "core": 0,
                            "steps": 0,
                            "writes": 1 if mode == "counts" else 0,
                        },
                    )
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as server:
            endpoint = f"127.0.0.1:{server.sockets[0].getsockname()[1]}"
            p = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                endpoint,
                "--json",
                "bridge",
                "debug",
                "lab-c3",
                "--target",
                "esp32c3",
                "--grant",
                grant,
                stdout=-1,
                stderr=-1,
            )
            ready = asyncio.create_task(p.stdout.readline())
            requested = asyncio.create_task(attached.wait())
            try:
                await asyncio.wait(
                    [ready, requested], timeout=3, return_when=asyncio.FIRST_COMPLETED
                )
                self.assertFalse(ready.done(), "bridge announced before verified stop")
                self.assertTrue(attached.is_set())
                resume.set()
                line = await asyncio.wait_for(ready, 3)
                if mode in ("stale", "nil"):
                    self.assertEqual(line, b"")
                elif mode in ("detach", "counts"):
                    banner = json.loads(line)
                    self.assertEqual((banner["stop"], banner["grant"]), (1, grant))
                    r, w = await asyncio.open_connection(banner["host"], banner["port"])
                    try:

                        async def monitor(command):
                            body = b"qRcmd," + command.hex().encode()
                            w.write(
                                b"$" + body + b"#" + f"{sum(body) % 256:02x}".encode()
                            )
                            frame = await asyncio.wait_for(r.readuntil(b"#"), 2)
                            reply = frame.removeprefix(b"+$")[:-1]
                            self.assertEqual(
                                await r.readexactly(2),
                                f"{sum(reply) % 256:02x}".encode(),
                            )
                            w.write(b"+")
                            return reply

                        self.assertEqual(
                            await monitor(b"show target"),
                            b"Target esp32c3\n".hex().encode(),
                        )
                        self.assertEqual(
                            await monitor(b"status"),
                            b"Halted at 0x42001234\n".hex().encode(),
                        )
                        for denied in [
                            b"reset",
                            b"step",
                            b"halt",
                            b"unlock",
                            b"status;go",
                            b"status\x00",
                            b"shell ls",
                            b"show map",
                        ]:
                            self.assertEqual(await monitor(denied), b"E01")
                        w.write(b"$D#44")
                        response = await asyncio.wait_for(r.read(), 3)
                        self.assertEqual(b"$OK#" in response, mode == "detach")
                    finally:
                        await close(w)
                code = await asyncio.wait_for(p.wait(), 3)
                self.assertEqual(code == 0, mode == "detach", await p.stderr.read())
                self.assertEqual(
                    commands,
                    [("debug_once", "jtag-a", "jtag-a")]
                    + (["detach"] if mode in ("detach", "counts") else []),
                )
            finally:
                resume.set()
                requested.cancel()
                if p.returncode is None:
                    p.kill()
                    await p.wait()
                await ready

    async def test_waits_for_stop_and_detaches(self):
        await self.exercise("detach")

    async def test_mismatched_write_count_is_not_released(self):
        await self.exercise("counts")

    async def test_stale_stop_never_advertises(self):
        await self.exercise("stale")

    async def test_nil_nonce_never_advertises(self):
        await self.exercise("nil")

    async def test_remote_loss_while_waiting_for_gdb(self):
        await self.exercise("loss")
