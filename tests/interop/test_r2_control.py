import asyncio
import base64
import hashlib
import json
import unittest
import uuid

from fixture_peer import close, receive, send
from test_service import BIN


class R2Control(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.ids = {"grant": str(uuid.uuid4()), "instance_id": str(uuid.uuid4())}
        self.code = None
        self.edits = {}
        self.r3 = 0
        self.xpsr = 1 << 24
        self.word = bytearray.fromhex("78563412")
        self.actions = []
        self.fault = None
        self.host = await asyncio.start_server(self.peer, "127.0.0.1", 0)
        self.addCleanup(self.host.close)

    async def peer(self, r, w):
        try:
            req = await receive(r)
            if req["op"] == "list":
                await send(
                    w,
                    event="inventory",
                    fixture_only=False,
                    instance_id=self.ids["instance_id"],
                    features=["debug_once"],
                    interfaces=[
                        {
                            "id": "probe-r2",
                            "identity": "probe-r2",
                            "strong_identity": True,
                            "target": "nrf54l15",
                            "grant": self.ids["grant"],
                            "capabilities": ["session"],
                            **self.edits,
                        }
                    ],
                )
                return
            stop = 1
            result = {}
            while True:
                regs = [0] * 17
                regs[3] = self.r3
                regs[15] = 0x20000 + stop * 2
                regs[16] = self.xpsr
                if self.code is not None:
                    regs[13] = 0x20001000
                    regs[14] = 0
                nonce = str(uuid.uuid4())
                await send(
                    w,
                    **self.ids,
                    event="stopped",
                    nonce=nonce,
                    core=0,
                    stop=stop,
                    pc=regs[15],
                    registers=regs,
                    target="nrf54l15",
                    driver_us=1,
                    **result,
                )
                cmd = await receive(r)
                self.actions.append((cmd["op"], cmd["stop"], cmd["nonce"] == nonce))
                if cmd["op"] == "detach":
                    await send(
                        w,
                        **self.ids,
                        event="debug_result",
                        interface="probe-r2",
                        action="session",
                        released=True,
                        data={
                            "entry_halted": False,
                            "writes": sum(
                                a[0] in ("register", "write") for a in self.actions
                            ),
                            "stops": stop,
                            "abandoned": False,
                            "exit": {
                                "running": True,
                                "reset_seen": False,
                                "system_reset": False,
                            },
                            "power_released": True,
                            "disconnected": True,
                        },
                    )
                    return
                if cmd["op"] == "register" and cmd["index"] == 3:
                    self.r3 = cmd["value"]
                    if self.fault == "lost-write":
                        return
                    result = {"data": {"index": 3, "value": self.r3}}
                elif cmd["op"] == "write" and cmd["address"] == 0x20000101:
                    self.word[1:3] = bytes(cmd["bytes"])
                    result = {"data": {"address": 0x20000101, "length": 2}}
                elif cmd["op"] == "read" and self.code is not None:
                    stack = bytes(4) + (0x2000D).to_bytes(4, "little")

                    def byte(at, stack=stack):
                        if 0x20000100 <= at < 0x20000104:
                            return self.word[at - 0x20000100]
                        if 0x20000 <= at < 0x20000 + len(self.code):
                            return self.code[at - 0x20000]
                        if 0x20001000 <= at < 0x20001008:
                            return stack[at - 0x20001000]
                        return 0

                    result = {
                        "data": bytes(
                            byte(cmd["address"] + i) for i in range(cmd["length"])
                        ).hex()
                    }
                elif cmd["op"] == "step" and self.code is not None:
                    stop += 1
                    result = {}
                elif cmd["op"] == "step_snapshot":
                    stop += 1
                    result = {
                        "data": {
                            "request": 1,
                            "registers": [0x20004],
                            "reads": ["abcd"],
                        }
                    }
                elif cmd["op"] == "ram":
                    buf = bytes(range(256)) * 256
                    for n in range(0, len(buf), 4096):
                        await send(
                            w,
                            **self.ids,
                            event="ram_data",
                            stop=stop,
                            core=0,
                            request=2,
                            offset=n if self.fault != "order" else 8,
                            bytes=base64.b64encode(buf[n : n + 4096]).decode(),
                        )
                    digest = (
                        hashlib.sha256(buf).hexdigest() if not self.fault else "f" * 64
                    )
                    result = {
                        "data": {
                            "request": 2,
                            "address": 0x20000100,
                            "size": len(buf),
                            "sha256": digest,
                        }
                    }
                else:
                    return
        except (EOFError, ConnectionError, asyncio.IncompleteReadError):
            pass
        finally:
            await close(w)

    async def run_client(self, fault, edits=None):
        self.fault = fault
        self.actions.clear()
        address = f"127.0.0.1:{self.host.sockets[0].getsockname()[1]}"
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            address,
            "debug",
            "probe-r2",
            "--target",
            "nrf54l",
            "--grant",
            self.ids["grant"],
            stdin=-1,
            stdout=-1,
            stderr=-1,
        )
        commands = [
            {
                "op": "step_snapshot",
                "stop": 1,
                "request": 1,
                "registers": [15],
                "reads": [{"address": 0x20000100, "length": 2}],
            },
            {
                "op": "ram",
                "stop": 2,
                "request": 2,
                "address": 0x20000100,
                "length": 65536,
            },
            {"op": "detach", "stop": 2},
        ]
        if edits is not None:
            commands = edits
        data = "".join(
            json.dumps(dict(cmd, core=0)) + "\n" for cmd in commands
        ).encode()
        out, err = await asyncio.wait_for(proc.communicate(data), 8)
        self.assertEqual(proc.returncode == 0, fault is None, err)
        return [json.loads(line) for line in out.splitlines()]

    async def test_arm_context_comes_from_xpsr_without_extra_requests(self):
        for xpsr, context in (
            (0x41000000, {"ipsr": 0, "kind": "thread"}),
            (0x2100000B, {"ipsr": 11, "kind": "svc"}),
            (0x0100002E, {"ipsr": 46, "kind": "irq", "irq": 30}),
            (0x81000103, {"ipsr": 259, "kind": "irq", "irq": 243}),
        ):
            with self.subTest(xpsr=xpsr):
                self.xpsr = xpsr
                events = await self.run_client(None, [{"op": "detach", "stop": 1}])
                self.assertEqual(events[0]["arm_context"], context)
                self.assertEqual(self.actions, [("detach", 1, True)])

    async def test_native_register_edit_requires_permission_and_no_retry(self):
        cmd = {"op": "register", "index": 3, "value": 71, "stop": 1}
        await self.run_client("denied", [cmd])
        self.assertEqual(self.actions, [])
        self.edits = {"edits": {"registers": True}}
        events = await self.run_client(None, [cmd, {"op": "detach", "stop": 1}])
        self.assertEqual(events[1]["registers"][3], 71)
        self.assertGreaterEqual(events[1]["elapsed_us"], events[1]["driver_us"])
        self.assertEqual(events[-1]["data"]["writes"], 1)
        await self.run_client("lost-write", [cmd])
        self.assertEqual(self.actions, [("register", 1, True)])

    async def test_read_end_digest_and_stop_correlation(self):
        events = await self.run_client(None)
        self.assertEqual(
            self.actions,
            [("step_snapshot", 1, True), ("ram", 2, True), ("detach", 2, True)],
        )
        self.assertEqual(events[1]["data"]["registers"], [0x20004])
        self.assertEqual(
            [msg["offset"] for msg in events if msg["event"] == "ram_data"],
            list(range(0, 65536, 4096)),
        )
        self.assertEqual(events[-2]["data"]["size"], 65536)

    async def test_unverified_ram_is_not_emitted_or_retried(self):
        for fault in ["digest", "order"]:
            events = await self.run_client(fault)
            self.assertFalse(any(msg["event"] == "ram_data" for msg in events))
            self.assertEqual([cmd[0] for cmd in self.actions], ["step_snapshot", "ram"])

    async def test_r2_gdb_backtrace_and_repeated_steps(self):
        import subprocess
        import tempfile
        from pathlib import Path

        with tempfile.TemporaryDirectory() as path:
            root = Path(path)
            source = root / "frames.s"
            source.write_text("""
.syntax unified
.cpu cortex-m33
.thumb
.global nested
.thumb_func
nested:
.cfi_startproc
push {r4,lr}
.cfi_def_cfa_offset 8
.cfi_offset lr,-4
nop
nop
pop {r4,pc}
.cfi_endproc
.global parent
.thumb_func
parent:
.cfi_startproc
bl nested
nop
bx lr
.cfi_endproc
""")
            await asyncio.to_thread(
                subprocess.run,
                ["arm-zephyr-eabi-as", "-g", source, "-o", root / "frames.o"],
                check=True,
            )
            await asyncio.to_thread(
                subprocess.run,
                [
                    "arm-zephyr-eabi-ld",
                    "-Ttext=0x20000",
                    "-e",
                    "parent",
                    root / "frames.o",
                    "-o",
                    root / "frames.elf",
                ],
                check=True,
            )
            await asyncio.to_thread(
                subprocess.run,
                [
                    "arm-zephyr-eabi-objcopy",
                    "-O",
                    "binary",
                    root / "frames.elf",
                    root / "frames.bin",
                ],
                check=True,
            )
            self.code = (root / "frames.bin").read_bytes()
            self.edits = {
                "edits": {
                    "registers": True,
                    "write": {"address": 0x20000100, "length": 4},
                }
            }
            address = f"127.0.0.1:{self.host.sockets[0].getsockname()[1]}"
            bridge = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                address,
                "bridge",
                "debug",
                "probe-r2",
                "--target",
                "nrf54l15",
                "--grant",
                self.ids["grant"],
                stdout=-1,
                stderr=-1,
            )

            async def stop(process):
                if process.returncode is None:
                    process.kill()
                    await process.wait()

            self.addAsyncCleanup(stop, bridge)
            ready = json.loads(await asyncio.wait_for(bridge.stdout.readline(), 4))
            cmd = ["arm-zephyr-eabi-gdb", "-nx", "-batch", root / "frames.elf"]
            for op in [
                f"target remote 127.0.0.1:{ready['port']}",
                "monitor help",
                "monitor show target",
                "monitor show cores",
                "monitor status",
                "bt 2",
                "info threads",
                "set $r3=0x5a7c",
                "p/x $r3",
                "set {unsigned short}0x20000101=0x4567",
                "x/wx 0x20000100",
                "si",
                "si",
                "p/x $pc",
                "monitor status",
                "detach",
            ]:
                cmd.extend(["-ex", op])
            gdb = await asyncio.create_subprocess_exec(*cmd, stdout=-1, stderr=-2)
            self.addAsyncCleanup(stop, gdb)
            out, _ = await asyncio.wait_for(gdb.communicate(), 10)
            self.assertEqual(gdb.returncode, 0, out)
            self.assertRegex(out, rb"#0[^\n]*nested")
            self.assertRegex(out, rb"#1[^\n]*parent")
            self.assertIn(b"help, status, show target, show cores", out)
            self.assertIn(b"Target nrf54l15", out)
            self.assertIn(b"Selected core 0", out)
            self.assertIn(b"Halted at 0x00020002", out)
            self.assertIn(b"Halted at 0x00020006", out)
            self.assertIn(b"= 0x20006", out)
            self.assertIn(b"= 0x5a7c", out)
            self.assertIn(b"0x12456778", out)
            _, err = await asyncio.wait_for(bridge.communicate(), 5)
            self.assertEqual(bridge.returncode, 0, err)
            self.assertEqual(ready["arm_context"], {"ipsr": 0, "kind": "thread"})
            steps = [json.loads(row) for row in err.splitlines() if b'"step"' in row]
            self.assertEqual(
                [s["arm_context"] for s in steps], [ready["arm_context"]] * 2
            )
            self.assertEqual(
                [a for a in self.actions if a[0] != "read"],
                [
                    ("register", 1, True),
                    ("write", 1, True),
                    ("step", 1, True),
                    ("step", 2, True),
                    ("detach", 3, True),
                ],
            )
