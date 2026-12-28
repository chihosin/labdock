import asyncio
import json
import unittest

from agent_peer import Host
from test_service import BIN


class Workflows(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.h = await self.enterAsyncContext(Host())

    async def cli(self, *args, ok=True, limit=1024, before=(), data=None):
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--json",
            "--summary",
            "--endpoint",
            self.h.addr,
            *before,
            *args,
            env=self.h.env,
            stdin=-1,
            stdout=-1,
            stderr=-1,
        )
        out, err = await asyncio.wait_for(proc.communicate(data), 10)
        self.assertEqual(err, b"")
        self.assertEqual(len(out.splitlines()), 1)
        self.assertLessEqual(len(out), limit)
        self.assertEqual(proc.returncode == 0, ok, out)
        return json.loads(out)

    async def test_client_capabilities(self):
        h = self.h
        result = await self.cli("capabilities")
        self.assertEqual(result["scope"], "client")
        self.assertIn("expect-uint", result["serial"])
        self.assertIn("strong-id", result["serial"])
        self.assertIn("verify", result["job"])
        self.assertIn("jobs", result["summary"])
        self.assertFalse(h.calls)
        self.assertFalse(list(h.root.rglob("record.json")))

    async def test_strong_steps(self):
        h = self.h
        row = h.rows[0]
        h.replies = [b"query\nvalue\n> "]
        args = ["--strong-id", "--steps", "-"]
        data = json.dumps(
            [
                {
                    "seq": 1,
                    "send": "query",
                    "expect": "value",
                    "end": "> ",
                    "fail": "ERROR",
                    "timeout_ms": 300,
                }
            ]
        ).encode()
        original = row.copy()
        for changes in [
            {"strong_identity": False, "identity_scope": "attachment"},
            {"discovery_state": "stale"},
            {"pending": True},
            {"pending": None},
            {"operation": "debug"},
            {"capabilities": []},
        ]:
            row.update(changes)
            await self.cli("serial", "uart-0", *args, data=data, ok=False)
            row.update(original)
        row.update(alias="alias", alias_ambiguous=False)
        await self.cli("serial", "alias", *args, data=data, ok=False)
        self.assertEqual((h.opens, h.writes), (0, []))
        before = h.connections
        v = await self.cli("serial", "uart-0", *args, data=data)
        self.assertEqual((v["completed"], h.connections - before, h.opens), (1, 1, 1))
        self.assertEqual(h.calls[-1]["expected_identity"], row["identity"])
        self.assertEqual(h.calls[-1]["expected_instance_id"], h.instance)
        self.assertEqual(h.writes, [b"query\n"])

    async def test_dynamic_uint(self):
        h = self.h
        args = ["serial", "uart-0", "--command", "status nonce", "--end", "> "]
        uint = ["--expect-uint", "count"]
        for extra in (
            ["--expect-uint", "count="],
            ["--expect-uint", ""],
            [*uint, "--expect", "count="],
            [*uint, "--steps", "-"],
        ):
            await self.cli(*args, *extra, ok=False)
        self.assertFalse(h.connections)
        h.chunk = 1
        h.failure = "early"
        for number in (0, 49060, 2**64 - 1):
            raw = f"status nonce\r\n\x1b[32mcount={number}\x1b[0m\n> ".encode()
            h.replies = [raw]
            h.writes.clear()
            r = await self.cli(*args, *uint)
            self.assertEqual(h.writes, [b"status nonce\n"])
            self.assertEqual(
                (r["value"], r["completed"], r["cleanup"]), (number, 1, "closed")
            )
            self.assertNotIn("nonce", str(r))
            self.assertEqual(r, await self.cli("run", r["run"]))
            self.assertEqual(
                next(h.root.rglob(r["run"])).joinpath("rx.bin").read_bytes(), raw
            )
        h.failure = None
        for body in [
            "count=",
            "count=+7",
            "count=-1",
            "count=１２",
            "count=18446744073709551616",
            "count=1.2",
            "count=42x",
            "count=1\ncount=2",
            "old\ncount=2",
            "counts=12",
        ]:
            h.writes.clear()
            h.replies = [f"status nonce\n{body}\n> ".encode()]
            v = await self.cli(*args, *uint, ok=False)
            self.assertEqual(v["error"], "unattributed")
            self.assertNotIn("value", v)
        h.chunk = 8192
        h.replies = [b"status nonce\ncount=23\n> "]
        h.writes.clear()
        r = await self.cli(*args, "--expect", "count=", ok=False)
        self.assertEqual(r["error"], "unattributed")
        for fault in ("lost_ack", "silent", "drop", "echo"):
            h.writes.clear()
            h.failure = fault
            r = await self.cli(*args, *uint, before=["--timeout-ms", "200"], ok=False)
            self.assertNotIn("value", r)
            self.assertEqual(h.writes, [b"status nonce\n"])
        h.failure = None
        h.writes.clear()
        h.replies = [b"status nonce\ncount=23\n> ERROR"]
        h.chunk = len(h.replies[0]) - 5
        v = await self.cli(*args, *uint, ok=False)
        self.assertEqual(v["error"], "application_failure")
        self.assertNotIn("value", v)

    async def test_selection(self):
        h = self.h
        h.rows[0].update(alias="测" * 5000, alias_ambiguous=False)
        result = await self.cli("list", "uart-0")
        self.assertEqual(result["devices"][0]["id"], "uart-0")
        self.assertNotIn("usb-0", str(result))
        self.assertEqual(len((await self.cli("list", limit=4096))["devices"]), 6)
        run = result["run"]
        self.assertEqual(result, await self.cli("run", run))
        self.assertEqual(len(h.calls), 2)
        h.rows[0]["identity"] = "replacement"
        await self.cli(
            "serial",
            "uart-0",
            "--duration",
            ".01",
            before=["--selection", run],
            ok=False,
        )
        self.assertFalse(h.opens)
        h.rows[1]["id"] = "uart-0"
        await self.cli("list", "uart-0", ok=False)
        path = next(h.root.rglob(run)) / "record.json"
        path.write_text("{}")
        await self.cli("run", run, ok=False)

    async def test_seven(self):
        h = self.h
        steps = [
            {
                "seq": i,
                "send": f"read {i}",
                "expect": f"value {i}",
                "fail": "ERROR",
                "end": "> ",
                "timeout_ms": 150,
            }
            for i in range(1, 8)
        ]
        h.replies = [
            f"read {i}\r\n\x1b[32mvalue {i}\x1b[0m\n> ".encode() for i in range(1, 8)
        ]
        h.chunk = 1
        h.failure = "early"

        async def attempt(ok):
            h.writes.clear()
            return await self.cli(
                "serial",
                "uart-1",
                "--steps",
                "-",
                data=json.dumps(steps).encode(),
                ok=ok,
            )

        r = await attempt(True)
        self.assertEqual(r["completed"], 7)
        self.assertEqual(h.opens, 1)
        self.assertEqual(h.connections, 1)
        self.assertEqual(h.writes, [(s["send"] + "\n").encode() for s in steps])
        self.assertEqual(next(h.root.rglob("rx.bin")).read_bytes(), b"".join(h.replies))
        h.chunk = 8192
        for i in (1, 4, 7):
            for f in ("lost_ack", "drop", "echo", "silent"):
                h.failure = {i: f}
                r = await attempt(False)
                self.assertEqual(len(h.writes), i)
                self.assertEqual(r["completed"], i - 1)
                self.assertEqual(
                    r["error"],
                    {
                        "silent": "application_timeout",
                        "lost_ack": "delivery_unknown",
                        "echo": "unattributed",
                        "drop": "delivery_unknown",
                    }[f],
                )
        steps[-1]["seq"] = 4
        await attempt(False)
        self.assertEqual(h.writes, [])

    async def test_negative(self):
        h = self.h
        for reply in (
            b"ok\n> ",
            b"cmd\nok\n> ERROR",
            b"cmd\nok\nwrong> ",
            b"cmd\n> ",
            b"cmd\nlog: ok\n> ",
        ):
            h.replies = [reply]
            await self.cli(
                "serial",
                "uart-1",
                "--command",
                "cmd",
                "--expect",
                "ok",
                "--fail",
                "ERROR",
                "--end",
                "> ",
                ok=False,
                before=["--timeout-ms", "100"],
            )
        h.after_list = lambda: h.rows[1].update(identity="swapped")
        await self.cli("serial", "uart-1", "--duration", "0.1", ok=False)
        self.assertEqual(h.opens, 5)

    async def test_background(self):
        async def stream(r, w):
            await self.h.send(w, "data", data="YWJjZA==")
            await r.read()

        self.h.stream = stream
        start = await self.cli(
            "serial", "uart-2", "--monitor", "--duration", "6", "--background"
        )
        uid = start["run"]
        a = await self.cli("capture", uid, "--limit", "2", "--wait-ms", "2000")
        self.assertEqual(a["data"], "YWI=")
        b = await self.cli("capture", uid, "--cursor", a["cursor"])
        self.assertEqual(b["data"], "Y2Q=")
        await self.cli("capture", uid, "--cursor", "bad", ok=False)
        end = await self.cli("capture", uid, "--stop", "--wait-ms", "3000")
        self.assertEqual(end["state"], "stopped")
        self.assertFalse(self.h.active)

    async def test_plan(self):
        import hashlib
        import uuid

        h = self.h
        specs = []
        layout = {"version": 1, "target": "esp32c3", "ranges": []}
        for a, n in [(0, 42224), (0x20000, 216590)]:
            b = bytearray(n)
            if not a:
                b[0], b[1], b[3], b[12], b[28], b[47] = 233, 1, 32, 5, 4, 239
            f = h.root / f"{a}.bin"
            f.write_bytes(b)
            specs.append(f"{f}@{a}")
            layout["ranges"].append(
                {
                    "address": a,
                    "end": (a + n + 4095) // 4096 * 4096,
                    "sha256": hashlib.sha256(b).hexdigest(),
                    "tail": "erase_ff",
                }
            )
        plan = h.root / "plan"
        args = ["image", "--target", "esp32c3", "--plan", plan, *specs]
        r = await self.cli(*args, ok=False)
        self.assertEqual(r["error"], "needs_layout")
        self.assertFalse(plan.exists())
        policy = h.root / "layout"
        policy.write_text(json.dumps(layout))
        await self.cli(*args, "--layout", policy)
        ranges = json.loads(plan.read_bytes())["ranges"]
        self.assertEqual(
            [(s["address"], s["end"], s["padding"]) for s in ranges],
            [(0, 45056, 2832), (131072, 348160, 498)],
        )
        grant = str(uuid.uuid4())
        h.rows[0].update(
            id="serial-test",
            program_grant=grant,
            program_ranges=2,
            capabilities=["serial", "managed_esp"],
        )
        h.features.append("managed_esp")
        query = ["flash", "serial-test", "--grant", grant, "--plan", plan, "--check"]
        self.assertEqual((await self.cli(*query, ok=False))["check"], "unknown")
        h.features.append("program_check")

        async def check(q, r, w):
            self.assertEqual(q["op"], "program_check")
            self.assertEqual(
                [f["sha256"] for f in q["files"]], [f["sha256"] for f in ranges]
            )
            await h.send(
                w, "program_check", approved=True, task_id=grant, instance_id=h.instance
            )

        h.other = check
        for _ in range(100):
            self.assertEqual((await self.cli(*query))["check"], "ready")
        left, right = await asyncio.gather(self.cli(*query), self.cli(*query))
        self.assertEqual(left["check"], right["check"])
        self.assertFalse(list(h.root.rglob("receipts.lock")))
        missing = await self.cli(
            "flash", "serial-test", "--plan", plan, "--check", ok=False
        )
        self.assertEqual(missing.get("check"), "blocked")
        wrong = await self.cli(
            "flash",
            "serial-test",
            "--grant",
            str(uuid.uuid4()),
            "--plan",
            plan,
            before=["--selection", left["run"]],
            ok=False,
        )
        self.assertEqual(wrong["error"], "invalid_plan")
        bypass = await self.cli(
            "flash",
            "serial-test",
            "--target",
            "esp32c3",
            "--grant",
            grant,
            "--image",
            specs[0],
            before=["--selection", left["run"]],
            ok=False,
        )
        self.assertEqual(bypass["error"], "invalid_plan")
        h.rows[0]["identity"] = "new-identity"
        await self.cli(
            *query[:-1], "--wait", before=["--selection", left["run"]], ok=False
        )
        h.rows[0]["identity"] = "usb-0"
        current = plan.read_bytes()
        changed = json.loads(current)
        changed["ranges"][1]["sha256"] = "b" * 64
        plan.write_text(json.dumps(changed))
        await self.cli(*query, ok=False)
        plan.write_bytes(current)
        h.rows[0]["operation"] = "serial"
        self.assertEqual((await self.cli(*query, ok=False))["check"], "blocked")
        h.rows[0]["operation"] = None
        f.write_bytes(b"other")
        await self.cli(*query, ok=False)
        self.assertTrue(all(q["op"] in ["list", "program_check"] for q in h.calls))
        self.assertFalse(h.opens)

    async def test_recovery(self):
        import uuid

        from fixture_peer import task_fingerprint

        h = self.h
        files = [
            {"address": x, "size": 4096, "format": "bin", "sha256": "a" * 64}
            for x in (0, 8192)
        ]
        options = {"target": "esp32s3"}
        fingerprint = task_fingerprint("serial-test", files, options)
        uid = str(uuid.uuid4())
        addr, port = h.addr.split(":")
        receipt = {
            "endpoint": [addr, int(port)],
            "instance_id": h.instance,
            "task_id": uid,
            "version": 1,
            "fingerprint": fingerprint,
            "files": files,
            "options": options,
            "interface": "serial-test",
            "state": "failed",
            "identity": "dev",
            "strong_identity": True,
            "fixture_only": False,
        }
        path = h.root / (uid + ".json")
        original = json.dumps(receipt)
        path.write_text(original)
        proof = {
            k: receipt[k]
            for k in ("instance_id", "task_id", "identity", "fingerprint", "interface")
        }
        proof.update(
            source="independent",
            ranges=[
                {"address": f["address"], "size": f["size"], "sha256": f["sha256"]}
                for f in files
            ],
        )
        data = h.root / "proof"

        async def verify():
            data.write_text(json.dumps(proof))
            return await self.cli(
                "job", uid, "--receipts", h.root, "--verify", data, ok=False
            )

        import fcntl

        with (h.root / "receipts.lock").open("wb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            try:
                self.assertEqual((await asyncio.wait_for(verify(), 1))["error"], "busy")
            finally:
                fcntl.flock(lock, fcntl.LOCK_UN)
        full = await verify()
        self.assertEqual(full["content"], "matches")
        self.assertEqual(full["covered_bytes"], 8192)
        proof["fingerprint"] = "f" * 64
        self.assertNotIn("content", await verify())
        proof["fingerprint"] = fingerprint
        proof["instance_id"] = str(uuid.uuid4())
        self.assertNotIn("content", await verify())
        proof["instance_id"] = h.instance
        last = proof["ranges"].pop()
        partial = await verify()
        self.assertEqual(partial["content"], "unknown")
        self.assertEqual(partial["covered_bytes"], 4096)
        proof["ranges"].append(last)
        proof["ranges"][0].update(sha256="b" * 64, before="b" * 64)
        proof["ranges"][1].update(before="b" * 64)
        self.assertEqual((await verify())["change"], "partial")
        proof["identity"] = "wrong"
        self.assertNotIn("content", await verify())
        self.assertEqual(path.read_text(), original)
        self.assertFalse(h.calls)

    async def test_batch(self):
        import uuid

        from fixture_peer import task_fingerprint

        h = self.h
        h.features += ["task_summary", "task_wait"]
        ids = [str(uuid.uuid4()) for _ in range(8)]

        async def other(q, r, w):
            i = ids.index(q["task_id"])
            if i == 2:
                return await h.send(w, "error", code="busy")
            if i == 4:
                await asyncio.sleep(2)
            files = [
                {"format": "bin", "address": 4096, "size": 4096, "sha256": "a" * 64}
            ]
            options = {"target": "esp32c6"}
            task = {
                "id": ids[i],
                "fixture_only": False,
                "interface": "serial-test",
                "files": files,
                "options": options,
                "fingerprint": task_fingerprint("serial-test", files, options),
                "state": "failed" if i == 1 else "succeeded",
                "verification": "rom_md5",
                "programmed": False,
            }
            await h.send(w, "task", instance_id=h.instance, task=task)

        h.other = other
        manifest = h.root / "jobs"
        for n in (1, 6, 8):
            h.calls.clear()
            manifest.write_text(
                json.dumps(
                    [
                        {"endpoint": h.addr, "instance_id": h.instance, "task_id": x}
                        for x in ids[:n] + ids[:1]
                    ]
                )
            )
            r = await self.cli(
                "jobs", manifest, ok=n == 1, before=["--timeout-ms", "350"], limit=4096
            )
            self.assertEqual(sum(q["op"] == "list" for q in h.calls), 1)
            self.assertEqual(len(r["jobs"]), n)
            self.assertEqual(len([q for q in h.calls if q["op"] == "job"]), n)
            self.assertEqual(r["jobs"][0]["state"], "succeeded")
            if n > 1:
                self.assertEqual(
                    [x["state"] for x in r["jobs"][1:5]],
                    ["failed", "busy", "succeeded", "pending"],
                )

    async def test_after_flash(self):
        import base64
        import uuid

        from fixture_peer import task_fingerprint

        h = self.h
        for fault in ("ok", "silent", "lost", "swapped", "partial"):
            grant = str(uuid.uuid4())
            h.rows[0].update(
                id="serial-test",
                program_grant=grant,
                capabilities=["serial", "managed_c6"],
            )
            h.features = [
                "serial_close_on_gap",
                "shared_console",
                "monitor_handoff",
                "managed_c6",
                "program_check",
            ]
            f = h.root / "test.bin"
            f.write_bytes(bytes(range(256)) * 16)
            plan = h.root / (grant + ".plan")
            await self.cli("image", "--target", "esp32c6", "--plan", plan, f"{f}@4096")
            committed = asyncio.Event()
            task = {}
            commits = []

            async def stream(r, w, fault=fault, committed=committed):
                if not committed.is_set():
                    await h.send(w, "data", data=base64.b64encode(b"BOOT\n").decode())
                    await committed.wait()
                    await h.send(
                        w,
                        "state",
                        state="paused",
                        reception_gap=True,
                        reason="programming",
                    )
                elif fault in ("ok", "partial"):
                    await h.send(
                        w,
                        "data",
                        data=base64.b64encode(
                            b"BOOT\r\n" if fault == "ok" else b"OOT\n"
                        ).decode(),
                    )
                await r.read()

            async def other(
                q,
                r,
                w,
                grant=grant,
                fault=fault,
                task=task,
                committed=committed,
                commits=commits,
                f=f,
            ):
                if q["op"] == "program_check":
                    return await h.send(
                        w,
                        "program_check",
                        approved=True,
                        instance_id=h.instance,
                        task_id=grant,
                    )
                if q["op"] == "job":
                    return await h.send(w, "task", instance_id=h.instance, task=task)
                self.assertEqual(q["op"], "upgrade")
                await h.send(
                    w,
                    "upgraded",
                    version=2,
                    purpose="managed_c6",
                    instance_id=h.instance,
                    task_id=grant,
                )

                async def frame():
                    return await r.readexactly(
                        int.from_bytes(await r.readexactly(4), "big")
                    )

                self.assertEqual((await frame())[22:], f.read_bytes())
                self.assertEqual((await frame())[0], 8)
                commits.append(grant)
                committed.set()
                if fault == "lost":
                    return
                if fault == "swapped":
                    h.rows[0]["identity"] = "new"
                h.rows[0].pop("program_grant")
                o = {
                    "baudrate": 460800,
                    "frequency": 4000000,
                    "target": "esp32c6",
                    "halt": False,
                    "erase_all": False,
                }
                task.update(
                    id=grant,
                    options=o,
                    files=q["files"],
                    interface=q["interface"],
                    state="succeeded",
                    fingerprint=task_fingerprint(q["interface"], q["files"], o),
                    fixture_only=False,
                    verification="rom_md5",
                    programmed=True,
                )
                ack = json.dumps(
                    {
                        "v": 1,
                        "event": "accepted",
                        "instance_id": h.instance,
                        "task_id": grant,
                    }
                ).encode()
                w.write(
                    (12 + len(ack)).to_bytes(4, "big")
                    + b"\x09"
                    + bytes(10)
                    + b"\x01"
                    + ack
                )
                await w.drain()

            h.stream = stream
            h.other = other
            result = await self.cli(
                "flash",
                "serial-test",
                "--grant",
                grant,
                "--plan",
                plan,
                "--wait",
                "--boot",
                "BOOT",
                "--boot-ms",
                "550",
                ok=fault == "ok",
                before=["--timeout-ms", "2000"],
            )
            self.assertEqual(commits, [grant])
            self.assertEqual(result["task_id"], grant)
            if fault == "lost":
                self.assertEqual(result["status"], "unknown")
                self.assertIsNone(result["upload"]["confirmed"])
            else:
                self.assertEqual(result["task_state"], "succeeded")
                self.assertEqual(
                    result["boot"], "observed" if fault == "ok" else "unknown"
                )
                self.assertEqual(result["health"], "unknown")

    async def test_debug(self):
        import uuid

        from test_debug_control import Control

        h = self.h
        h.features.append("debug_once")
        grant = str(uuid.uuid4())
        h.rows[0].update(
            id="jtag-test",
            identity="jtag-test",
            target="esp32c6",
            grant=grant,
            capabilities=["step"],
        )
        data = Control().result(2) | {"memory": "ab" * 65536}

        async def other(q, r, w):
            await h.send(
                w,
                "debug_result",
                instance_id=h.instance,
                interface="jtag-test",
                action="step",
                grant=grant,
                released=True,
                data=data,
            )

        h.other = other
        cmd = ["debug", "jtag-test", "--target", "esp32c6", "--once", "step"]
        r = await self.cli(*cmd, "--check")
        self.assertEqual(r["check"], "ready")
        self.assertTrue(all(q["op"] == "list" for q in h.calls))
        v = await self.cli(*cmd, limit=2048)
        self.assertEqual(v["health"], "unknown")
        self.assertEqual(v["pc"], Control.marker + 4)
        self.assertNotIn("ababab", str(v))
        self.assertEqual(
            len(
                json.loads((next(h.root.rglob(v["run"])) / "record.json").read_bytes())[
                    "data"
                ]["detail"]["debug"]["data"]["memory"]
            ),
            131072,
        )

        async def no_space(q, r, w):
            pending = next(
                path
                for path in h.root.rglob("record.json")
                if json.loads(path.read_bytes())["data"]["summary"]["status"]
                == "incomplete"
            )
            pending.unlink()
            pending.mkdir()
            await other(q, r, w)

        h.other = no_space
        failed = await self.cli(*cmd, ok=False)
        self.assertEqual(failed["outcome"], "succeeded")
        self.assertFalse(failed["evidence_complete"])
        h.other = other
        data["breakpoints"] = [123]
        await self.cli(*cmd, ok=False)

        async def drop(q, r, w):
            pass

        h.other = drop
        v = await self.cli(*cmd, ok=False)
        self.assertEqual(v["delivery"], "unknown")
        self.assertEqual(len([q for q in h.calls if q["op"] == "debug_once"]), 4)

    async def test_cancel(self):
        import os
        import signal

        h = self.h
        steps = [
            {
                "seq": i,
                "send": f"q{i}",
                "expect": f"r{i}",
                "end": "> ",
                "fail": "ERR",
                "timeout_ms": 2000,
            }
            for i in range(1, 8)
        ]
        for at in (1, 4, 7):
            h.writes.clear()
            seen = asyncio.Event()

            async def stream(r, w, at=at, seen=seen):
                import base64

                for i in range(1, at + 1):
                    q = await h.read(r)
                    while q["op"] == "ping":
                        await h.send(w, "pong")
                        q = await h.read(r)
                    h.writes.append(q["id"])
                    if i == at:
                        seen.set()
                        await r.read()
                        return
                    await h.send(w, "ack", id=i)
                    await h.send(
                        w,
                        "data",
                        data=base64.b64encode(f"q{i}\nr{i}\n> ".encode()).decode(),
                    )

            h.stream = stream
            p = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                h.addr,
                "--json",
                "--summary",
                "serial",
                "uart-0",
                "--steps",
                "-",
                stdin=-1,
                stdout=-1,
                stderr=-1,
                env=h.env,
            )
            p.stdin.write(json.dumps(steps).encode())
            p.stdin.close()
            await asyncio.wait_for(seen.wait(), 3)
            os.kill(p.pid, signal.SIGINT)
            out, err = await asyncio.wait_for(p.communicate(), 4)
            self.assertFalse(err)
            res = json.loads(out)
            self.assertEqual(res["error"], "cancelled")
            self.assertEqual(res["cleanup"], "closed")
            self.assertNotEqual(p.returncode, 0)
            self.assertEqual(h.writes, list(range(1, at + 1)))
            self.assertEqual(res["completed"], at - 1)
            self.assertEqual(res["delivery"], "unknown")

    async def test_private_runs(self):
        v, w = await asyncio.gather(
            self.cli("list", "uart-0"), self.cli("list", "uart-0")
        )
        self.assertNotEqual(v["run"], w["run"])
        for r in (v, w):
            path = next(self.h.root.rglob(r["run"]))
            self.assertEqual(path.stat().st_mode & 0o077, 0)
            self.assertEqual((path / "record.json").stat().st_mode & 0o077, 0)
            self.assertEqual(await self.cli("run", r["run"]), r)
        self.h.replies = [b"go\nok\n> "]
        v = await self.cli(
            "serial", "uart-0", "--command", "go", "--expect", "ok", "--end", "> "
        )
        log = next(self.h.root.rglob("rx.bin"))
        log.write_bytes(b"other")
        await self.cli("run", v["run"], ok=False)

    async def test_preflight(self):
        h = self.h
        for i in range(100):
            self.assertEqual(
                (await self.cli("serial", "uart-0", "--check"))["check"], "ready"
            )
        await asyncio.gather(
            *(self.cli("serial", "uart-0", "--check") for _ in range(2))
        )
        self.assertEqual((len(h.calls), h.opens, len(h.writes)), (102, 0, 0))
        self.assertTrue(all(x["op"] == "list" for x in h.calls))
        h.rows[0]["discovery_state"] = "stale"
        self.assertEqual(
            (await self.cli("serial", "uart-0", "--check", ok=False))["check"],
            "unknown",
        )
        h.rows[0].update(discovery_state="fresh", pending=True)
        self.assertEqual(
            (await self.cli("serial", "uart-0", "--check", ok=False))["check"],
            "blocked",
        )

    async def test_timeout(self):
        p = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.h.addr,
            "--json",
            "--summary",
            "--timeout-ms",
            "100",
            "serial",
            "uart-0",
            "--steps",
            "-",
            stdin=-1,
            stdout=-1,
        )
        await asyncio.wait_for(p.wait(), 2)
        self.assertEqual(json.loads(await p.stdout.read())["error"], "timeout")
        self.assertFalse(self.h.calls)
        self.h.replies = [f"q{i}\nr{i}\n> ".encode() for i in range(7)]
        self.h.delay = 0.06
        steps = [
            {
                "seq": i + 1,
                "send": f"q{i}",
                "expect": f"r{i}",
                "end": "> ",
                "fail": "ERR",
                "timeout_ms": 2000,
            }
            for i in range(7)
        ]
        v = await self.cli(
            "serial",
            "uart-0",
            "--steps",
            "-",
            before=["--timeout-ms", "245"],
            ok=False,
            data=json.dumps(steps).encode(),
        )
        self.assertLess(v["completed"], 7)
        self.assertLess(len(self.h.writes), 7)
        self.assertEqual(v["cleanup"], "closed")

    async def test_receipt_contention(self):
        import fcntl
        import uuid

        h = self.h
        h.features += ["managed_c6", "program_check"]
        f = h.root / "image.bin"
        f.write_bytes(bytes(4096))
        plan = h.root / "plan"
        await self.cli("image", "--target", "esp32c6", "--plan", plan, f"{f}@4096")
        for delay, budget, expected in ((0.05, 2000, 1), (1, 100, 0), (1, 2000, 0)):
            uid = str(uuid.uuid4())
            h.rows[0].update(
                id="serial-test",
                program_grant=uid,
                capabilities=["serial", "managed_c6"],
            )
            with (h.root / "receipts.lock").open("wb") as lock:

                async def other(q, r, w, lock=lock, delay=delay, uid=uid):
                    if q["op"] == "program_check":
                        fcntl.flock(lock, fcntl.LOCK_EX)
                        asyncio.get_running_loop().call_later(delay, lock.close)
                        await h.send(
                            w,
                            "program_check",
                            approved=True,
                            instance_id=h.instance,
                            task_id=uid,
                        )

                h.other = other
                result = await self.cli(
                    "flash",
                    "serial-test",
                    "--grant",
                    uid,
                    "--plan",
                    plan,
                    "--receipts",
                    h.root,
                    before=["--timeout-ms", str(budget)],
                    ok=False,
                )
            actions = [
                q for q in h.calls if q["op"] == "upgrade" and q.get("task_id") == uid
            ]
            self.assertEqual(len(actions), expected, result)
            if not expected:
                self.assertEqual(result["delivery"], "not_sent")
                self.assertEqual(
                    result["error"], "timeout" if budget == 100 else "busy"
                )
                self.assertFalse((h.root / (uid + ".json")).exists())

    async def test_upload_failures(self):
        import hashlib
        import uuid

        h = self.h
        parts = [bytes([i + 1]) * 98304 for i in range(2)]
        specs = []
        for i, b in enumerate(parts):
            f = h.root / f"piece-{i}.bin"
            f.write_bytes(b)
            specs.append(f"{f}@{4096 + i * 131072}")
        plan = h.root / "plan"
        await self.cli("image", "--target", "esp32s3", "--plan", plan, *specs)
        h.features += ["managed_esp", "program_check"]
        for stop in range(7):
            uid = str(uuid.uuid4())
            h.rows[0].update(
                id="serial-test",
                program_grant=uid,
                program_ranges=2,
                capabilities=["serial", "managed_esp"],
            )
            received = []

            async def other(q, r, w, stop=stop, uid=uid, received=received):
                if q["op"] == "program_check":
                    return await h.send(
                        w,
                        "program_check",
                        approved=True,
                        instance_id=h.instance,
                        task_id=uid,
                    )
                self.assertEqual(q["op"], "upgrade")
                self.assertEqual(
                    [f["sha256"] for f in q["files"]],
                    [hashlib.sha256(b).hexdigest() for b in parts],
                )
                if stop == 0:
                    return
                await h.send(
                    w,
                    "upgraded",
                    version=2,
                    purpose=q["purpose"],
                    instance_id=h.instance,
                    task_id=uid,
                )
                for i in range(min(stop, 5)):
                    data = await r.readexactly(
                        int.from_bytes(await r.readexactly(4), "big")
                    )
                    received.append(data[0])
                    if i < 4:
                        self.assertEqual(
                            data[22:], parts[i // 2][i % 2 * 49152 :][:49152]
                        )
                if stop == 6:
                    rec = next(h.root.rglob(uid + ".json"))
                    rec.write_text("{}")
                    reply = json.dumps(
                        {
                            "v": 1,
                            "event": "accepted",
                            "instance_id": h.instance,
                            "task_id": uid,
                        }
                    ).encode()
                    w.write(
                        (12 + len(reply)).to_bytes(4, "big")
                        + b"\x09"
                        + bytes(10)
                        + b"\x01"
                        + reply
                    )
                    await w.drain()

            h.other = other
            result = await self.cli(
                "flash",
                "serial-test",
                "--grant",
                uid,
                "--plan",
                plan,
                "--wait",
                ok=False,
            )
            self.assertEqual(received, ([7] * 4 + [8])[:stop])
            self.assertEqual(result["task_id"], uid)
            self.assertFalse(result["replay"])
            self.assertEqual(result["delivery"], "accepted" if stop == 6 else "unknown")
            self.assertEqual(
                result["upload"]["confirmed"], 196608 if stop == 6 else None
            )
            self.assertIsNone(result["upload"]["written"])
            self.assertEqual(
                sum(q.get("task_id") == uid and q["op"] == "upgrade" for q in h.calls),
                1,
            )

    async def test_limits(self):
        h = self.h
        files = []
        for i in range(17):
            f = h.root / f"part-{i}.bin"
            f.write_bytes(bytes([i]) * 4096)
            files.append(f"{f}@{4096 + 8192 * i}")
        for n in range(2, 17):
            v = await self.cli("image", "--target", "esp32c6", *files[:n])
            self.assertEqual(v["ranges"], n)
        for bad in (files, [files[0], files[0]], [f"{f}@4194304"]):
            await self.cli("image", "--target", "esp32c6", *bad, ok=False)
        self.assertFalse(h.calls)

    async def test_collector_loss(self):
        import uuid

        h = self.h
        uid = str(uuid.uuid4())
        start = asyncio.Event()

        async def stream(r, w):
            await h.send(w, "data", data="YWJjZA==")
            start.set()
            await r.read()

        h.stream = stream
        args = [
            BIN,
            "--json",
            "--summary",
            "--endpoint",
            h.addr,
            "serial",
            "uart-1",
            "--monitor",
            "--duration",
            "20",
            "--background",
        ]
        proc = await asyncio.create_subprocess_exec(
            *args, env=h.env | {"LABDOCK_COLLECTOR": uid}, stdout=-1, stderr=-1
        )
        try:
            await asyncio.wait_for(start.wait(), 2)
            await asyncio.sleep(0.08)
            a = await self.cli("capture", uid, "--until", "bc", "--wait-ms", "1000")
            self.assertTrue(a["matched"])
        finally:
            if proc.returncode is None:
                proc.kill()
            await proc.communicate()
        result = await self.cli("capture", uid, ok=False)
        self.assertTrue(result["gap"])
        self.assertFalse(h.active)
        b = await self.cli(*args[5:])
        await self.cli("capture", b["run"], "--cursor", a["cursor"], ok=False)
        await self.cli("capture", b["run"], "--stop", "--wait-ms", "2000")
        path = next(h.root.rglob(b["run"])) / "rx.bin"
        path.write_bytes(b"xxxx")
        await self.cli("capture", b["run"], ok=False)
        path.rename(path.with_suffix(".old"))
        path.write_bytes(b"abcd")
        await self.cli("capture", b["run"], ok=False)
        self.assertFalse(h.active)

    async def test_replay_and_late_failure(self):
        import base64

        h = self.h
        for old in (True, False):
            writes = []

            async def stream(r, w, old=old, writes=writes):
                async def send(data):
                    await h.send(w, "data", data=base64.b64encode(data).decode())

                if old:
                    await send(b"read\nvalue\n> ")
                while True:
                    q = await h.read(r)
                    if q["op"] == "ping":
                        await h.send(w, "pong")
                        continue
                    writes.append(q)
                    await h.send(w, "ack", id=q["id"])
                    if not old:
                        await send(b"read\nvalue\n> ")
                        await send(b"ERROR\n")

            h.stream = stream
            r = await self.cli(
                "serial",
                "uart-0",
                "--command",
                "read",
                "--expect",
                "value",
                "--end",
                "> ",
                ok=False,
                before=["--timeout-ms", "500"],
            )
            self.assertEqual(len(writes), int(not old))
            self.assertEqual(r["delivery"], "not_sent" if old else "acknowledged")
            self.assertEqual(
                r["error"], "unattributed" if old else "application_failure"
            )

    async def test_debug_families(self):
        import uuid

        from test_s3_dual import snapshot

        h = self.h
        h.features.append("debug_once")
        for chip, op, data in (
            (
                "nrf54l15",
                "digest",
                {
                    "running": True,
                    "address": 0x20000,
                    "size": 4096,
                    "sha256": "a" * 64,
                    "power_released": True,
                    "disconnected": True,
                },
            ),
            (
                "esp32s3",
                "step",
                {
                    "running": True,
                    "core": 1,
                    "step": True,
                    "before": snapshot(1, 0),
                    "after": snapshot(1, 1),
                },
            ),
        ):
            grant = str(uuid.uuid4())
            h.rows[0].update(
                id="probe-test",
                identity="probe-test",
                target=chip,
                core=1,
                grant=grant,
                capabilities=[op],
            )

            async def other(q, r, w, grant=grant, data=data, op=op):
                await h.send(
                    w,
                    "debug_result",
                    instance_id=h.instance,
                    interface="probe-test",
                    action=op,
                    grant=grant,
                    released=True,
                    data=data,
                )

            h.other = other
            cmd = ["debug", "probe-test", "--target", chip, "--once", op]
            if op == "step":
                cmd += ["--core", "1"]
            check = await self.cli(*cmd, "--check")
            v = await self.cli(*cmd, before=["--selection", check["run"]])
            self.assertEqual(v["health"], "unknown")
            self.assertTrue(v["running"] and v["released"])
            if op == "step":
                self.assertEqual(v["pc"], data["after"]["pc"])
            h.rows[0]["grant"] = str(uuid.uuid4())
            await self.cli(*cmd, before=["--selection", check["run"]], ok=False)
        self.assertEqual(sum(q["op"] == "debug_once" for q in h.calls), 2)

    async def test_batch_limits(self):
        import uuid

        h = self.h
        f = h.root / "batch"
        entry = {"endpoint": h.addr, "instance_id": h.instance}
        f.write_text(
            json.dumps([entry | {"task_id": str(uuid.uuid4())} for _ in range(9)])
        )
        await self.cli("jobs", f, ok=False)
        self.assertFalse(h.calls)
        f.write_text(json.dumps([entry | {"task_id": str(uuid.uuid4())}]))
        h.instance = str(uuid.uuid4())
        self.assertEqual(
            (await self.cli("jobs", f, ok=False))["jobs"][0]["state"],
            "instance_changed",
        )
        self.assertEqual([q["op"] for q in h.calls], ["list"])

    async def test_fresh_selection(self):
        import uuid

        h = self.h
        row = h.rows[0]
        row.update(strong_identity=False, identity_scope="attachment")
        for field in ("identity", "instance", "group_id"):
            pick = await self.cli("list", "uart-0", "--capability", "serial")
            if field == "instance":
                h.instance = str(uuid.uuid4())
            else:
                row[field] = str(uuid.uuid4())
            r = await self.cli(
                "serial",
                "uart-0",
                "--duration",
                ".01",
                before=["--selection", pick["run"]],
                ok=False,
            )
            self.assertEqual(r["error"], "identity_changed")
        self.assertFalse(h.opens)
