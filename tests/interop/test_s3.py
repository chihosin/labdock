import asyncio
import json
import unittest
import uuid

from fixture_peer import close, receive, send
from test_service import BIN


class S3(unittest.IsolatedAsyncioTestCase):
    async def test_explicit_core_and_response_binding(self):
        instance, grant = str(uuid.uuid4()), str(uuid.uuid4())
        dispatched = []
        reported = 1

        async def peer(r, w):
            try:
                msg = await receive(r)
                if msg["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        instance_id=instance,
                        fixture_only=False,
                        features=["debug_once"],
                        interfaces=[
                            {
                                "id": "jtag-s3",
                                "identity": "jtag-s3",
                                "strong_identity": True,
                                "target": "esp32s3",
                                "core": 1,
                                "grant": grant,
                                "capabilities": ["step"],
                            }
                        ],
                    )
                else:
                    dispatched.append(msg.get("core"))
                    await send(
                        w,
                        event="debug_result",
                        instance_id=instance,
                        grant=grant,
                        action="step",
                        interface="jtag-s3",
                        released=True,
                        data={
                            "core": reported,
                            "running": True,
                            "step": True,
                            "before": {"core": 1, "pc": 100},
                            "after": {"core": 1, "pc": 102, "cause": 1},
                        },
                    )
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as host:
            addr = f"127.0.0.1:{host.sockets[0].getsockname()[1]}"
            for core, reported, accepted in [
                (None, 1, False),
                (0, 1, False),
                (1, 0, False),
                (1, 1, True),
            ]:
                args = [] if core is None else ["--core", str(core)]
                proc = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    addr,
                    "--json",
                    "debug",
                    "jtag-s3",
                    "--target",
                    "esp32s3",
                    "--once",
                    "step",
                    *args,
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                )
                out, err = await asyncio.wait_for(proc.communicate(), 5)
                self.assertEqual(proc.returncode == 0, accepted, (out, err))
                if accepted:
                    self.assertEqual(json.loads(out)["data"]["core"], 1)
        self.assertEqual(dispatched, [1, 1])

    async def test_native_and_xtensa_toolchain(self):
        for core in (1, 0):
            with self.subTest(core=core):
                await self.exercise_core(core)

    async def test_loss_never_replays_or_implicitly_detaches(self):
        for cause in ("eof", "step-loss", "wrong-core", "bad-stop", "gdb-close"):
            with self.subTest(cause=cause):
                await self.exercise_core(1, cause)

    async def exercise_core(self, core, fault=None):
        instance, grant = str(uuid.uuid4()), str(uuid.uuid4())
        dispatched = []

        async def peer(r, w):
            try:
                msg = await receive(r)
                if msg["op"] == "list":
                    await send(
                        w,
                        event="inventory",
                        instance_id=instance,
                        fixture_only=False,
                        features=["debug_once"],
                        interfaces=[
                            {
                                "id": "jtag-s3",
                                "identity": "jtag-s3",
                                "strong_identity": True,
                                "target": "esp32s3",
                                "core": core,
                                "grant": grant,
                                "capabilities": ["session"],
                                "steps": 2,
                            }
                        ],
                    )
                    return
                dispatched.append(msg["core"])
                for stop, pc in enumerate((0x40374AAF, 0x40374AB1, 0x40374AB3), 1):
                    nonce = str(uuid.uuid4())
                    regs = [0] * 16
                    regs[0] = 0 if core else 0x8037609A
                    regs[1] = 0x3FC925D0 if core else 0x3FC90510
                    regs[4] = 40 + min(1, stop - 1)
                    await send(
                        w,
                        event="stopped",
                        target="esp32s3",
                        instance_id=instance,
                        grant=grant,
                        stop=stop,
                        core=core,
                        pc=pc,
                        prid=(0xCDCD, 0xABAB)[core],
                        windowbase=15 if core else 4,
                        windowstart=0x8000 if core else 16,
                        ps=0x60025 if core else 0x60620,
                        sp=regs[1],
                        spill=[0] * 4 if core else [0, 0x3FC90540, 0, 0] + [0] * 28,
                        registers=regs,
                        cause=32 if stop == 1 else 1,
                        nonce=nonce,
                        steps=2,
                    )
                    cmd = await receive(r)
                    dispatched.append(
                        (cmd["core"], cmd["op"], cmd["stop"], cmd["nonce"] == nonce)
                    )
                    if fault == "step-loss":
                        return
                    if cmd["op"] == "detach":
                        await send(
                            w,
                            event="debug_result",
                            instance_id=instance,
                            grant=grant,
                            interface="jtag-s3",
                            action="session",
                            released=True,
                            data={
                                "abandoned": False,
                                "core": core,
                                "running": True,
                                "steps": stop - 1,
                            },
                        )
                        return
            except (ConnectionError, asyncio.IncompleteReadError, EOFError):
                pass
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as host:
            addr = f"127.0.0.1:{host.sockets[0].getsockname()[1]}"
            modes = [("debug",), ("bridge", "debug")]
            if fault:
                modes = [modes[int(fault == "gdb-close")]]
            for mode in modes:
                dispatched.clear()
                proc = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    addr,
                    *mode,
                    "jtag-s3",
                    "--target",
                    "esp32s3",
                    "--core",
                    str(core),
                    "--grant",
                    grant,
                    stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                )
                if fault:
                    if fault == "gdb-close":
                        banner = json.loads(
                            await asyncio.wait_for(proc.stdout.readline(), 4)
                        )
                        _, sock = await asyncio.open_connection(
                            "127.0.0.1", banner["port"]
                        )
                        sock.close()
                        await sock.wait_closed()
                    command = {
                        "op": "step",
                        "stop": 2 if fault == "bad-stop" else 1,
                        "core": 0 if fault == "wrong-core" else core,
                    }
                    data = (
                        b""
                        if fault in ("eof", "gdb-close")
                        else json.dumps(command).encode() + b"\n"
                    )
                    _, err = await asyncio.wait_for(proc.communicate(data), 5)
                    self.assertNotEqual(proc.returncode, 0)
                    expected = [core]
                    if fault == "step-loss":
                        expected.append((core, "step", 1, True))
                    self.assertEqual(dispatched, expected)
                    for token in (
                        b"outcome_unknown",
                        grant.encode(),
                        b"do not replay",
                        b"halted",
                    ):
                        self.assertIn(token, err)
                    continue
                if len(mode) == 1:
                    data = b"".join(
                        json.dumps({"core": core, "stop": i, "op": op}).encode() + b"\n"
                        for i, op in enumerate(["step", "step", "detach"], 1)
                    )
                    out, err = await asyncio.wait_for(proc.communicate(data), 5)
                    self.assertEqual(proc.returncode, 0, err)
                    self.assertEqual(
                        [json.loads(line)["pc"] for line in out.splitlines()[:-1]],
                        [0x40374AAF, 0x40374AB1, 0x40374AB3],
                    )
                else:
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
                        "p/x $pc",
                        "-ex",
                        "p/x $a1",
                        "-ex",
                        "p/x $a4",
                        "-ex",
                        "si",
                        "-ex",
                        "p/x $a4",
                        "-ex",
                        "si",
                        "-ex",
                        "p/x $pc",
                        "-ex",
                        "detach",
                        stdout=asyncio.subprocess.PIPE,
                        stderr=asyncio.subprocess.STDOUT,
                    )
                    out, _ = await asyncio.wait_for(gdb.communicate(), 10)
                    _, err = await asyncio.wait_for(proc.communicate(), 4)
                    self.assertEqual(proc.returncode, 0, (err, out))
                    self.assertEqual(gdb.returncode, 0, out)
                    self.assertNotIn(b"Cannot access memory", out)
                    for value in [
                        b"$1 = 0x40374aaf",
                        b"$2 = 0x3fc925d0" if core else b"$2 = 0x3fc90510",
                        b"$3 = 0x28",
                        b"$4 = 0x29",
                        b"$5 = 0x40374ab3",
                    ]:
                        self.assertIn(value, out)
                self.assertEqual(
                    dispatched,
                    [
                        core,
                        (core, "step", 1, True),
                        (core, "step", 2, True),
                        (core, "detach", 3, True),
                    ],
                )
