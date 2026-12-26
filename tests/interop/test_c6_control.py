import asyncio
import json
import unittest
import uuid

from fixture_peer import close, receive, send
from test_service import BIN


class Control(unittest.IsolatedAsyncioTestCase):
    policy = None
    interface = "jtag-c6"
    target = "esp32c6"
    marker = 0x42002D48
    ra = 0x42000018
    sp = 0x4080BCE0
    ram_addr = "0x4080ce80"
    ram = tuple(0xC6000000 ^ ((i * 0x9E3779B9) & 0xFFFFFFFF) for i in range(64))

    def result(self, stop):
        watch = [0, 0, 0, 1 << 18]
        state = {
            "watch": watch,
            "count": 3,
            "heartbeat": [4, 5],
            "errors": 0,
            "reset": 0,
            "reset_status": 0,
        }
        step = {"held": watch, "stepped": watch}
        if stop == 1:
            step["detached"] = True
        else:
            step.update(
                pc=[self.marker, self.marker + 4],
                a0=[41, 42],
                cause=4,
                ra=self.ra,
                sp=self.sp,
                ram=self.ram,
            )
        return {
            "operation": {"before": state, "after": state, "step": step},
            "exit": state,
            "abandoned": False,
        }

    async def asyncSetUp(self):
        self.instance = str(uuid.uuid4())
        self.grant = str(uuid.uuid4())
        self.commands = []
        self.issued = []
        self.lose = False
        self.fixed_nonce = None
        self.features = ["debug_once"]
        self.host = await asyncio.start_server(self.peer, "127.0.0.1", 0)
        self.addr = f"127.0.0.1:{self.host.sockets[0].getsockname()[1]}"
        self.addCleanup(self.host.close)

    async def peer(self, r, w):
        try:
            req = await receive(r)
            if req["op"] == "list":
                await send(
                    w,
                    event="inventory",
                    instance_id=self.instance,
                    fixture_only=False,
                    features=self.features,
                    interfaces=[
                        {
                            "id": self.interface,
                            "identity": self.interface,
                            "target": self.target,
                            "strong_identity": True,
                            "grant": self.grant,
                            "capabilities": ["session"],
                            **({"riscv": self.policy} if self.policy else {}),
                        }
                    ],
                )
                return
            self.issued.append(req)
            for stop in range(1, self.policy["steps"] + 2 if self.policy else 3):
                regs = [0] * 33
                regs[1] = self.ra
                regs[2] = self.sp
                regs[10] = 40 + stop
                regs[32] = self.marker + 4 * (stop - 1)
                nonce = self.fixed_nonce or str(uuid.uuid4())
                await send(
                    w,
                    event="stopped",
                    core=0,
                    stop=stop,
                    registers=regs,
                    pc=regs[32],
                    ram=[] if stop == 1 and not self.policy else self.ram,
                    **(
                        {"riscv": self.policy, "cause": 2 if stop == 1 else 4}
                        if self.policy
                        else {}
                    ),
                    **({"target": self.target} if self.target == "esp32c3" else {}),
                    nonce=nonce,
                    grant=self.grant,
                    instance_id=self.instance,
                )
                cmd = await receive(r)
                self.commands.append(
                    (
                        cmd["op"],
                        cmd["stop"],
                        nonce == cmd["nonce"],
                        cmd["grant"] == self.grant,
                    )
                )
                if self.lose:
                    return
                if cmd["op"] == "detach":
                    await send(
                        w,
                        event="debug_result",
                        grant=self.grant,
                        instance_id=self.instance,
                        interface=self.interface,
                        action="session",
                        released=True,
                        data=self.result(stop),
                    )
                    return
        except (EOFError, ConnectionError, asyncio.IncompleteReadError):
            pass
        finally:
            await close(w)

    async def start(self, *mode):
        p = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.addr,
            *mode,
            self.interface,
            "--target",
            self.target,
            "--grant",
            self.grant,
            stdin=asyncio.subprocess.PIPE,
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )

        async def cleanup():
            if p.returncode is None:
                p.kill()
            await p.wait()

        self.addAsyncCleanup(cleanup)
        return p

    async def test_toolchain_gdb(self):
        p = await self.start("bridge", "debug")
        line = await asyncio.wait_for(p.stdout.readline(), 4)
        if not line:
            self.fail(await p.stderr.read())
        port = json.loads(line)["port"]
        gdb = await asyncio.create_subprocess_exec(
            "riscv64-zephyr-elf-gdb",
            "-nx",
            "-batch",
            "-ex",
            "set architecture riscv:rv32",
            "-ex",
            f"target remote 127.0.0.1:{port}",
            "-ex",
            "p/x $pc",
            "-ex",
            "si",
            "-ex",
            "p/x $pc",
            "-ex",
            "p/x $a0",
            "-ex",
            f"x/wx {self.ram_addr}",
            "-ex",
            "detach",
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.STDOUT,
        )
        out, _ = await asyncio.wait_for(gdb.communicate(), 10)
        self.assertEqual(gdb.returncode, 0, out)
        for value in (
            f"$1 = {self.marker:#x}".encode(),
            f"$2 = {self.marker + 4:#x}".encode(),
            b"$3 = 0x2a",
            f"0x{self.ram[0]:08x}".encode(),
        ):
            self.assertIn(value, out)
        _, err = await asyncio.wait_for(p.communicate(), 4)
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(
            self.commands, [("step", 1, True, True), ("detach", 2, True, True)]
        )

    async def test_native_loss(self):
        self.lose = True
        p = await self.start("debug")
        _out, err = await asyncio.wait_for(
            p.communicate(b'{"op":"step","core":0,"stop":1}\n'), 5
        )
        self.assertIn(b"outcome_unknown", err)
        self.assertNotEqual(p.returncode, 0)
        self.assertEqual(len(self.issued), 1)
        self.assertEqual(self.commands, [("step", 1, True, True)])

    async def test_native_session(self):
        p = await self.start("debug")
        out, err = await asyncio.wait_for(
            p.communicate(
                b'{"op":"step","core":0,"stop":1}\n{"op":"detach","core":0,"stop":2}\n'
            ),
            5,
        )
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(
            [json.loads(r)["event"] for r in out.splitlines()],
            ["stopped", "stopped", "debug_result"],
        )
        self.assertEqual(
            self.commands, [("step", 1, True, True), ("detach", 2, True, True)]
        )

    async def test_marker_result_must_match_observed_registers(self):
        report = self.result(2)
        if self.policy:
            report["pc"] += 4
        else:
            report.get("operation", report)["step"]["a0"] = [44, 45]
        self.result = lambda stop: report
        p = await self.start("debug")
        _, err = await asyncio.wait_for(
            p.communicate(
                b'{"op":"step","core":0,"stop":1}\n{"op":"detach","core":0,"stop":2}\n'
            ),
            5,
        )
        self.assertNotEqual(p.returncode, 0)
        self.assertIn(b"outcome_unknown", err)
        self.assertEqual(len(self.commands), 2)

    async def test_missing_feature_refuses_before_claim(self):
        self.features = []
        p = await self.start("debug")
        await asyncio.wait_for(p.communicate(), 3)
        self.assertNotEqual(p.returncode, 0)
        self.assertFalse(self.issued)

    async def test_repeated_nonce_fences_next_command(self):
        self.fixed_nonce = str(uuid.uuid4())
        p = await self.start("debug")
        _, err = await asyncio.wait_for(
            p.communicate(
                b'{"op":"step","core":0,"stop":1}\n{"op":"detach","core":0,"stop":2}\n'
            ),
            5,
        )
        self.assertNotEqual(p.returncode, 0, err)
        self.assertEqual(self.commands, [("step", 1, True, True)])

    async def test_stale_command(self):
        p = await self.start("debug")
        _, err = await asyncio.wait_for(
            p.communicate(b'{"op":"step","core":0,"stop":2}\n'), 5
        )
        self.assertNotEqual(p.returncode, 0)
        self.assertIn(b"stale", err)
        self.assertFalse(self.commands)


class C3Control(Control):
    interface = "jtag-c3"
    target = "esp32c3"
    marker = 0x420031DC
    ra = 0x420008BE
    sp = 0x3FC8A690
    ram_addr = "0x3fc8b798"
    ram = (41,)

    def result(self, stop):
        return {
            "abandoned": False,
            "core": 0,
            "running": True,
            "step": {
                "cause": 4,
                "pc": [self.marker, self.marker + 4],
                "a0": [41, 42],
                "ram": self.ram,
                "sp": self.sp,
                "ra": self.ra,
            }
            if stop == 2
            else {"detached": True},
        }

    async def test_wrong_c3_memory_does_not_authorize_another_command(self):
        self.ram = [42]
        p = await self.start("debug")
        _, err = await asyncio.wait_for(
            p.communicate(
                b'{"op":"step","core":0,"stop":1}\n{"op":"detach","core":0,"stop":2}\n'
            ),
            5,
        )
        self.assertNotEqual(p.returncode, 0)
        self.assertIn(b"outcome_unknown", err)
        self.assertEqual(self.commands, [("step", 1, True, True)])

    async def test_explicit_detach_without_step(self):
        p = await self.start("debug")
        _, err = await asyncio.wait_for(
            p.communicate(b'{"op":"detach","core":0,"stop":1}\n'), 5
        )
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual(self.commands, [("detach", 1, True, True)])


class Application(Control):
    interface = "jtag-application"
    target = "esp32c3"
    marker = 0x42004002
    ram_addr = "0x3fc82000"
    ram = (0xFEED0001, 22)

    async def asyncSetUp(self):
        await super().asyncSetUp()
        self.policy = {
            "target": self.target,
            "breakpoint": self.marker,
            "steps": 2,
            "address": int(self.ram_addr, 0),
            "words": 2,
        }

    def result(self, stop):
        return {
            "abandoned": False,
            "running": True,
            "steps": stop - 1,
            "core": 0,
            "riscv": self.policy,
            "pc": self.marker + 4 * (stop - 1),
        }

    async def test_two_steps(self):
        p = await self.start("debug")
        _, err = await p.communicate(
            b'{"op":"step","core":0,"stop":1}\n{"op":"step","core":0,"stop":2}\n{"op":"detach","core":0,"stop":3}\n'
        )
        self.assertEqual(p.returncode, 0, err)
        self.assertEqual([c[0] for c in self.commands], ["step", "step", "detach"])

    async def test_peripheral_window_is_rejected_before_claim(self):
        self.policy = self.policy | {"address": 0x60000000}
        p = await self.start("debug")
        await p.communicate()
        self.assertNotEqual(p.returncode, 0)
        self.assertFalse(self.issued)


class OneShot(unittest.IsolatedAsyncioTestCase):
    async def test_bound_identity_and_confirmed_result(self):
        instance = str(uuid.uuid4())
        calls = []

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
                        interfaces=[row],
                    )
                    return
                calls.append(req)
                await send(
                    w,
                    event="debug_result",
                    grant=row["grant"],
                    instance_id=instance,
                    interface=row["id"],
                    action=action,
                    released=True,
                    data=data,
                )
            finally:
                await close(w)

        valid = Control().result(2)
        state = valid["exit"]
        async with await asyncio.start_server(peer, "127.0.0.1", 0) as host:
            for action, change, data, dispatch, success in [
                ("step", {"strong_identity": False}, valid, False, False),
                ("step", {"identity": "other"}, valid, False, False),
                ("step", {}, {}, True, False),
                ("step", {}, valid | {"exit": state | {"errors": 1}}, True, False),
                ("step", {}, valid, True, True),
                ("inspect", {}, {}, True, False),
            ]:
                with self.subTest(action=action, change=change, success=success):
                    calls.clear()
                    target, name = (
                        ("esp32c6", "jtag-c6")
                        if action == "step"
                        else ("nrf54l15", "probe-r2")
                    )
                    row = {
                        "id": name,
                        "identity": name,
                        "target": target,
                        "strong_identity": True,
                        "grant": str(uuid.uuid4()),
                        "capabilities": [action],
                    } | change
                    p = await asyncio.create_subprocess_exec(
                        BIN,
                        "--endpoint",
                        f"127.0.0.1:{host.sockets[0].getsockname()[1]}",
                        "debug",
                        name,
                        "--target",
                        target,
                        "--once",
                        action,
                        stdout=-1,
                        stderr=-1,
                    )
                    out, err = await asyncio.wait_for(p.communicate(), 3)
                    self.assertEqual(len(calls), int(dispatch))
                    self.assertEqual(p.returncode == 0, success, err)
                    self.assertEqual(bool(out), success)
