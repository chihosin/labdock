import asyncio
import hashlib
import json
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

from fixture_peer import (
    BridgeError,
    Peer,
    close,
    decode,
    encode,
    receive,
    send,
    task_fingerprint,
)
from test_service import BIN


class Tasks(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.s = await asyncio.create_subprocess_exec(
            BIN,
            "serve",
            "--fixture-only",
            "--bind",
            "127.0.0.1:0",
            "--fixture-jobs",
            self.root / "private",
            stdout=subprocess.PIPE,
        )
        self.addAsyncCleanup(self.stop)
        line = await asyncio.wait_for(self.s.stdout.readline(), 3)
        self.assertTrue(line, "no isolated job service")
        ready = json.loads(line)
        self.instance = ready["instance_id"]
        self.address = ready["endpoint"]
        self.c = Peer(self.address, "test")
        self.uid = str(uuid.uuid4())
        self.path = self.root / "test.bin"
        self.path.write_bytes(b"abc")
        self.files = [
            {
                "address": 4096,
                "format": "bin",
                "size": 3,
                "sha256": hashlib.sha256(b"abc").hexdigest(),
            }
        ]
        self.fields = {
            "interface": "probe-fixture",
            "controller": "test",
            "target": "nrf54l",
            "files": self.files,
            "task_id": self.uid,
            "expected_instance_id": self.instance,
        }

    async def stop(self):
        if self.s.returncode is None:
            self.s.terminate()
        await asyncio.wait_for(self.s.wait(), 4)

    async def submit(self, **changes):
        fields = self.fields | changes
        r, w = await self.c.connect()
        try:
            await send(w, op="flash", **fields)
            ready = await self.c.reply(r)
            if ready["event"] == "task":
                return ready["task"]["id"]
            self.assertEqual(ready["event"], "upload")
            await send(w, op="chunk", index=0, data=encode(self.path.read_bytes()))
            await send(w, op="commit")
            accepted = await self.c.reply(r)
            self.assertEqual(accepted["event"], "accepted")
            self.assertEqual(accepted["instance_id"], self.instance)
            return accepted["task_id"]
        finally:
            await close(w)

    async def test_retained(self):
        self.assertEqual(await self.submit(), self.uid)
        job = await self.c.wait_job(self.uid, expected_instance_id=self.instance)
        self.assertEqual(
            job["fingerprint"],
            task_fingerprint(
                "probe-fixture",
                self.files,
                {
                    "target": "nrf54l",
                    "frequency": 4000000,
                    "baudrate": 460800,
                    "halt": False,
                    "erase_all": False,
                },
            ),
        )
        self.assertEqual(job["state"], "succeeded")
        self.assertTrue(job["fixture_only"])
        with self.assertRaises(BridgeError) as invalid:
            await self.c.request(
                "job", task_id=self.uid, summary_until_terminal="false"
            )
        self.assertEqual(invalid.exception.code, "invalid")
        await self.submit()
        self.assertEqual((await self.c.job(self.uid))["finished"], job["finished"])
        with self.assertRaises(BridgeError) as conflict:
            await self.submit(cmsis_dap_limit_packets=False)
        self.assertEqual(conflict.exception.code, "conflict")
        with self.assertRaises(BridgeError) as stale:
            await self.c.job(self.uid, expected_instance_id=str(uuid.uuid4()))
        self.assertEqual(stale.exception.code, "instance_changed")
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "--json",
            "job",
            self.uid,
            "--expected-instance-id",
            self.instance,
            stdout=subprocess.PIPE,
        )
        record = json.loads((await proc.communicate())[0])
        self.assertEqual(record["fingerprint"], job["fingerprint"])
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 1)

    async def test_lost_acceptance(self):
        r, w = await self.c.connect()
        await send(w, op="flash", **self.fields)
        self.assertEqual((await receive(r))["event"], "upload")
        await send(w, op="chunk", index=0, data=encode(b"abc"))
        await send(w, op="commit")
        await close(w)
        job = await self.c.wait_job(self.uid, expected_instance_id=self.instance)
        self.assertEqual(job["state"], "succeeded")
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 1)

    async def test_bad_hash(self):
        r, w = await self.c.connect()
        await send(w, op="flash", **self.fields)
        self.assertEqual((await receive(r))["event"], "upload")
        await send(w, op="chunk", index=0, data=encode(b"abd"))
        self.assertEqual((await receive(r))["code"], "invalid")
        await close(w)
        self.assertEqual((await self.c.job(self.uid))["state"], "failed")
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 0)

    async def test_flash_wait_reports_one_verified_terminal_task(self):
        folder = self.root / "receipts"
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "--json",
            "flash",
            "probe-fixture",
            "--target",
            "nrf54l",
            "--image",
            str(self.path) + "@0",
            "--receipts",
            folder,
            "--fixture-only",
            "--wait",
            stdout=asyncio.subprocess.PIPE,
            stderr=asyncio.subprocess.PIPE,
        )
        data, err = await asyncio.wait_for(proc.communicate(), 5)
        self.assertEqual(proc.returncode, 0, err)
        task = json.loads(data)
        self.assertEqual(task["state"], "succeeded")
        self.assertEqual(
            json.loads((folder / (task["id"] + ".json")).read_text())["state"],
            "succeeded",
        )
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 1)

    async def test_v2_128_mib_boundary_and_cleanup(self):
        folder = self.root / "boundary"
        size = 128 << 20
        for length in [size + 1, size]:
            with self.path.open("wb") as file:
                file.truncate(length)
                file.seek(length - 1)
                file.write(b"!")
            proc = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                self.address,
                "--json",
                "flash",
                "probe-fixture",
                "--target",
                "nrf54l",
                "--image",
                str(self.path) + "@0",
                "--receipts",
                folder,
                "--fixture-only",
                "--wait",
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
            )
            data, err = await asyncio.wait_for(proc.communicate(), 60)
            if length > size:
                self.assertNotEqual(proc.returncode, 0)
                self.assertEqual((await self.c.request("list"))["fixture_starts"], 0)
                continue
            self.assertEqual(proc.returncode, 0, err)
            task = json.loads(data)
            self.assertEqual(task["state"], "succeeded")
            self.assertEqual(task["files"][0]["size"], length)
            self.assertEqual((await self.c.request("list"))["fixture_starts"], 1)
            self.assertEqual(list((self.root / "private").iterdir()), [])

    async def test_v2_receipt(self):
        from fixture_peer import read_receipt

        folder = self.root / "receipts"
        self.path.write_bytes(bytes(range(256)) * 1024)
        args = [
            BIN,
            "--endpoint",
            self.address,
            "--json",
            "flash",
            "probe-fixture",
            "--target",
            "nrf54l",
            "--task-id",
            self.uid,
            "--image",
            str(self.path) + "@0x1000",
            "--fixture-only",
            "--receipts",
            folder,
        ]

        async def invoke(args):
            proc = await asyncio.create_subprocess_exec(
                *args, stdout=subprocess.PIPE, stderr=subprocess.PIPE
            )
            stdout, stderr = await asyncio.wait_for(proc.communicate(), 10)
            return proc.returncode, stdout, stderr

        code, stdout, stderr = await invoke(args)
        self.assertEqual(code, 0, stderr)
        self.assertEqual(json.loads(stdout)["task_id"], self.uid)
        path = folder / (self.uid + ".json")
        receipt = read_receipt(path)
        self.assertEqual(receipt["instance_id"], self.instance)
        self.assertEqual(path.stat().st_mode & 0o077, 0)
        self.assertEqual(receipt["state"], "accepted")
        self.assertNotEqual((await invoke(args))[0], 0)
        query = [
            BIN,
            "--endpoint",
            self.address,
            "--json",
            "job",
            self.uid,
            "--wait",
            "--receipts",
            folder,
        ]
        for tamper in (
            {"fingerprint": "0" * 64},
            {"state": "failed"},
            {"instance_id": str(uuid.uuid4())},
            {"files": self.files},
        ):
            path.write_text(json.dumps(receipt | tamper))
            before = path.read_bytes()
            code, _, _ = await invoke(query)
            self.assertNotEqual(code, 0)
            self.assertEqual(path.read_bytes(), before)
        path.write_text(json.dumps(receipt))
        code, stdout, stderr = await invoke(query)
        self.assertEqual(code, 0, stderr)
        self.assertEqual(json.loads(stdout)["state"], "succeeded")
        self.assertEqual(read_receipt(path)["state"], "succeeded")
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 1)

    async def test_four_streams_debug_and_upload_during_drain(self):
        import signal

        streams = []
        for i in range(4):
            r, w = await self.c.stream("serial", f"serial-{i:02}", close_on_gap=True)
            self.addAsyncCleanup(close, w)
            self.assertEqual((await receive(r))["state"], "connected")
            streams.append((r, w))

        debug = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "--json",
            "debug",
            "probe-fixture",
            "--target",
            "fixture-s3",
            stdin=-1,
            stdout=-1,
        )
        self.addAsyncCleanup(debug.communicate)
        stopped = json.loads(await asyncio.wait_for(debug.stdout.readline(), 3))

        async def echo(index, reader, writer, seq):
            payload = bytes([index, seq, 255, 0]) * 256
            await send(writer, op="write", id=seq, data=encode(payload))
            self.assertEqual(await receive(reader), {"v": 1, "event": "ack", "id": seq})
            self.assertEqual(decode((await receive(reader))["data"]), payload)

        for seq in (1, 2):
            uid = str(uuid.uuid4())
            fields = self.fields | {
                "interface": "serial-04",
                "target": "esp32c3",
                "task_id": uid,
            }
            r, w = await self.c.connect()
            self.addAsyncCleanup(close, w)
            await send(w, op="flash", **fields)
            self.assertEqual((await receive(r))["event"], "upload")
            await send(w, op="chunk", index=0, data=encode(b"abc"))
            inv = await self.c.request("list")
            active = {
                i["id"]: i["operation"] for i in inv["interfaces"] if i["operation"]
            }
            self.assertEqual(
                active,
                {
                    **{f"serial-{i:02}": "serial" for i in range(4)},
                    "probe-fixture": "debug",
                    "serial-04": "upload",
                },
            )
            if seq == 2:
                self.s.send_signal(signal.SIGUSR1)
                async with asyncio.timeout(2):
                    while not (await self.c.request("list"))["draining"]:
                        await asyncio.sleep(0.005)
                with self.assertRaises(BridgeError) as denied:
                    await self.submit(interface="serial-05", target="esp32c3")
                self.assertEqual(denied.exception.code, "busy")

            debug.stdin.write(
                json.dumps(
                    {"op": "step", "id": seq, "stop": stopped["stop"], "core": 1}
                ).encode()
                + b"\n"
            )
            await asyncio.gather(
                *(echo(i, *stream, seq) for i, stream in enumerate(streams))
            )
            stopped = json.loads(await asyncio.wait_for(debug.stdout.readline(), 3))
            self.assertEqual(stopped["registers"], [0, seq])
            await send(w, op="commit")
            result = await receive(r)
            if seq == 1:
                self.assertEqual(result["event"], "accepted")
            else:
                self.assertEqual(result["code"], "busy")
            record = await self.c.wait_job(uid, expected_instance_id=self.instance)
            self.assertEqual(record["state"], "succeeded" if seq == 1 else "failed")
            self.assertEqual((await self.c.request("list"))["fixture_starts"], 1)

        debug.stdin.close()
        self.assertEqual(await asyncio.wait_for(debug.wait(), 3), 0)
        for _, w in streams:
            await close(w)
        async with asyncio.timeout(2):
            while any(
                i["operation"] for i in (await self.c.request("list"))["interfaces"]
            ):
                await asyncio.sleep(0.005)

    async def test_drain(self):
        import signal

        await self.submit()
        self.s.send_signal(signal.SIGUSR1)
        async with asyncio.timeout(2):
            while not (await self.c.request("list"))["draining"]:
                await asyncio.sleep(0.005)
        with self.assertRaises(BridgeError) as denied:
            await self.submit(task_id=str(uuid.uuid4()))
        self.assertEqual(denied.exception.code, "busy")
        record = await self.c.wait_job(self.uid, expected_instance_id=self.instance)
        self.assertEqual(record["state"], "succeeded")
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 1)

    async def test_missing_commit(self):
        r, w = await self.c.connect()
        await send(w, op="flash", **self.fields)
        self.assertEqual((await receive(r))["event"], "upload")
        await send(w, op="chunk", index=0, data=encode(b"abc"))
        await close(w)
        task = await self.c.wait_job(self.uid, expected_instance_id=self.instance)
        self.assertEqual(task["state"], "failed")
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 0)

    async def test_wrong_offset(self):
        r, w = await self.c.connect()
        await send(w, op="upgrade", version=2, purpose="fixture_upload", **self.fields)
        self.assertEqual((await receive(r))["event"], "upgraded")
        import struct

        w.write(struct.pack(">IB3xQHQ", 25, 7, 1, 0, 1) + b"abc")
        await w.drain()
        try:
            await asyncio.wait_for(r.read(), 2)
        except ConnectionResetError:
            pass
        await close(w)
        task = await self.c.wait_job(self.uid, expected_instance_id=self.instance)
        self.assertEqual(task["state"], "failed")
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 0)

    async def test_one_pending_waiter_per_active_upload(self):
        uploads = {}
        for i in range(1, 9):
            uid = str(uuid.uuid4())
            r, w = await self.c.connect()
            self.addAsyncCleanup(close, w)
            fields = self.fields | dict(
                interface=f"serial-{i:02}", target="esp32c3", task_id=uid
            )
            await send(w, op="flash", **fields)
            self.assertEqual((await receive(r))["event"], "upload")
            uploads[uid] = w

        waits = asyncio.gather(
            *(self.c.request("job", task_id=uid, wait_ms=5000) for uid in uploads)
        )
        try:
            async with asyncio.timeout(2):
                while (await self.c.request("list"))["fixture_waiters"] != len(uploads):
                    if waits.done():
                        await waits
                        self.fail("job wait ended before commit")
                    await asyncio.sleep(0.01)
            with self.assertRaises(BridgeError) as denied:
                await self.c.request("job", task_id=next(iter(uploads)), wait_ms=5000)
            self.assertEqual(denied.exception.code, "busy")
            for w in uploads.values():
                await send(w, op="chunk", index=0, data=encode(b"abc"))
                await send(w, op="commit")
            for uid, result in zip(uploads, await asyncio.wait_for(waits, 3)):
                self.assertEqual(result["task"]["id"], uid)
                self.assertEqual(result["task"]["state"], "succeeded")
            self.assertEqual((await self.c.request("list"))["fixture_waiters"], 0)
        finally:
            waits.cancel()
            await asyncio.gather(waits, return_exceptions=True)

    async def test_eviction_retains_active(self):
        r, w = await self.c.connect()
        self.addAsyncCleanup(close, w)
        await send(w, op="flash", **self.fields)
        self.assertEqual((await receive(r))["event"], "upload")
        ids = []
        for i in range(256):
            uid = str(uuid.uuid4())
            ids.append(uid)
            await self.submit(interface="serial-02", target="esp32c3", task_id=uid)
            result = await self.c.request("job", task_id=uid, wait_ms=5000)
            self.assertEqual(result["task"]["state"], "succeeded")
        with self.assertRaises(BridgeError) as evicted:
            await self.c.job(ids[0])
        self.assertEqual(evicted.exception.code, "not_found")
        self.assertEqual((await self.c.job(ids[1]))["state"], "succeeded")
        self.assertEqual((await self.c.job(self.uid))["state"], "uploading")
        self.assertEqual((await self.c.request("list"))["fixture_starts"], 256)

    async def test_v2_lost_acceptance_recovers_only_by_query(self):
        import struct

        forwarded = []
        accepted = []
        failures = []

        async def proxy(r, w):
            upstream = None
            try:
                u, upstream = await self.c.connect()
                command = await receive(r)
                forwarded.append(command["op"])
                await send(upstream, **command)
                header = await receive(u)
                await send(w, **header)
                if header["event"] != "upgraded":
                    return
                while True:
                    raw = await r.readexactly(4)
                    n = struct.unpack(">I", raw)[0]
                    self.assertLessEqual(n, 49174)
                    payload = await r.readexactly(n)
                    upstream.write(raw + payload)
                    await upstream.drain()
                    if payload[0] == 8:
                        break
                length, kind, corr = struct.unpack(">IIQ", await u.readexactly(16))
                self.assertEqual((kind, corr), (9 << 24, 1))
                result = json.loads(await u.readexactly(length - 12))
                self.assertEqual(result["event"], "accepted")
                accepted.append(result["task_id"])
                if bad_version:
                    corrupted = json.dumps(result | {"v": 2}).encode()
                    w.write(
                        struct.pack(">IIQ", 12 + len(corrupted), kind, corr) + corrupted
                    )
                    await w.drain()
            except (
                AssertionError,
                OSError,
                ValueError,
                EOFError,
                KeyError,
                struct.error,
            ) as e:
                failures.append(repr(e))
            finally:
                if upstream is not None:
                    await close(upstream)
                await close(w)

        async with await asyncio.start_server(proxy, "127.0.0.1", 0) as listener:
            endpoint = f"127.0.0.1:{listener.sockets[0].getsockname()[1]}"
            receipts = self.root / "lost"

            async def invoke(*args):
                p = await asyncio.create_subprocess_exec(
                    BIN,
                    "--json",
                    "--endpoint",
                    endpoint,
                    *args,
                    "--receipts",
                    receipts,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                )
                out, err = await asyncio.wait_for(p.communicate(), 5)
                return p.returncode, out, err

            for i in range(11):
                bad_version = i == 10
                uid = str(uuid.uuid4())
                code, out, err = await invoke(
                    "flash",
                    "probe-fixture",
                    "--task-id",
                    uid,
                    "--target",
                    "nrf54l",
                    "--fixture-only",
                    "--image",
                    f"{self.path}@4096",
                )
                self.assertFalse(failures)
                self.assertNotEqual(code, 0)
                self.assertIn(b"outcome_unknown", err)
                signal = json.loads(err)
                self.assertEqual(signal["task_id"], uid)
                self.assertEqual(signal["recover_with"], "job")
                self.assertIs(signal["replay"], False)
                self.assertEqual(accepted[-1], uid)
                file = receipts / f"{uid}.json"
                self.assertEqual(json.loads(file.read_text())["state"], "uploading")
                code, out, err = await invoke("job", uid, "--wait")
                self.assertEqual(code, 0, err)
                self.assertEqual(json.loads(out)["state"], "succeeded")
                self.assertEqual(json.loads(file.read_text())["state"], "succeeded")
                self.assertEqual(
                    (await self.c.request("list"))["fixture_starts"], i + 1
                )
        self.assertEqual(forwarded, ["list", "upgrade", "list", "job"] * 11)

    async def test_retained_terminal_reply_read_once_without_reupload(self):
        uid = await self.submit()
        task = await self.c.wait_job(uid, expected_instance_id=self.instance)
        self.assertEqual(task["state"], "succeeded")
        folder = self.root / "second"
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "flash",
            "probe-fixture",
            "--target",
            "nrf54l",
            "--image",
            str(self.path) + "@4096",
            "--fixture-only",
            "--task-id",
            uid,
            "--wait",
            "--receipts",
            folder,
            stdout=-1,
            stderr=-1,
        )
        out, err = await asyncio.wait_for(proc.communicate(), 5)
        self.assertEqual(proc.returncode, 0, err)
        self.assertEqual(json.loads(out), task)
        self.assertEqual(
            json.loads((folder / (uid + ".json")).read_bytes())["state"], "succeeded"
        )


class PhysicalUpload(unittest.TestCase):
    def test_requires_explicit_grant_and_rejects_fixture_mode(self):
        for args, reason in (
            ([], b"--grant"),
            (["--fixture-only", "--grant", str(uuid.uuid4())], b"cannot be used"),
        ):
            proc = subprocess.run(
                [
                    BIN,
                    "--endpoint",
                    "127.0.0.1:1",
                    "flash",
                    "serial-physical",
                    "--target",
                    "esp32c6",
                    "--image",
                    "unused@0",
                    "--receipts",
                    "unused",
                    *args,
                ],
                check=False,
                capture_output=True,
                timeout=3,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn(reason, proc.stderr)

    def test_archive_recovers_without_contact_or_replay(self):
        with tempfile.TemporaryDirectory() as root:
            directory = Path(root)
            task_id, instance = str(uuid.uuid4()), str(uuid.uuid4())
            interface = "serial-0123456789abcdef0123"
            files = [{"address": 0, "format": "bin", "size": 3, "sha256": "0" * 64}]
            options = {"target": "esp32c6"}
            fingerprint = hashlib.sha256(
                json.dumps(
                    dict(interface=interface, files=files, **options), sort_keys=True
                ).encode()
            ).hexdigest()
            task = {
                "id": task_id,
                "interface": interface,
                "files": files,
                "options": options,
                "fingerprint": fingerprint,
                "state": "succeeded",
                "verification": "rom_md5",
                "programmed": False,
                "fixture_only": False,
            }
            receipt = {
                "task_id": task_id,
                "instance_id": instance,
                "interface": interface,
                "files": files,
                "options": options,
                "fingerprint": fingerprint,
                "version": 1,
                "state": "accepted",
                "endpoint": ["127.0.0.1", 1],
            }
            path = directory / (task_id + ".json")
            path.write_text(json.dumps(receipt))
            archive = directory / "result.json"
            cmd = [
                BIN,
                "--endpoint",
                "127.0.0.1:1",
                "job",
                task_id,
                "--archive",
                archive,
                "--receipts",
                directory,
            ]
            state = directory / "state"
            state.mkdir(mode=0o700)
            request = state / (task_id + ".request")
            report = state / (task_id + ".json")
            marker = state / ("c6-" + "f" * 64 + ".pending")
            issued = {
                "operation": "program",
                "run": task_id,
                "instance_id": instance,
                "fingerprint": fingerprint,
                "serial_sha256": "f" * 64,
            }
            request.write_text(json.dumps(issued))
            result = {"event": "task", "v": 1, "instance_id": instance, "task": task}
            marker.hardlink_to(request)

            def recover(reason):
                proc = subprocess.run(
                    [*cmd[:-3], state, *cmd[-2:]],
                    check=False,
                    capture_output=True,
                    timeout=3,
                )
                if reason:
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertIn(reason, proc.stderr)
                    self.assertEqual(json.loads(path.read_text()), receipt)
                else:
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    self.assertEqual(json.loads(proc.stdout), task)

            recover(b"outcome_unknown")
            report.write_text(json.dumps(result))
            recover(b"outcome_unknown")
            marker.unlink()
            for wrong in (
                {"instance_id": str(uuid.uuid4())},
                {"fingerprint": "bad"},
                {"operation": "step"},
                {"serial_sha256": "../wrong"},
            ):
                request.write_text(json.dumps(issued | wrong))
                recover(b"journal mismatch")
            request.write_text(json.dumps(issued))
            recover(None)
            saved = json.loads(path.read_text())
            self.assertEqual(saved["state"], "succeeded")
            self.assertIs(saved["programmed"], False)
            self.assertEqual(saved["verification"], "rom_md5")
            archive.write_text(
                json.dumps(result | {"task": task | {"programmed": True}})
            )
            conflict = subprocess.run(cmd, check=False, capture_output=True, timeout=3)
            self.assertNotEqual(conflict.returncode, 0)
            self.assertIn(b"terminal receipt conflict", conflict.stderr)
            self.assertEqual(json.loads(path.read_text()), saved)
            path.write_text(json.dumps(receipt))
            for wrong in (
                {"fingerprint": "bad"},
                {"id": str(uuid.uuid4())},
                {"state": "running"},
                {"verification": None},
                {"fixture_only": True},
                {},
            ):
                archive.write_text(
                    json.dumps(
                        {
                            "event": "task",
                            "v": 1,
                            "instance_id": instance,
                            "task": task | wrong,
                        }
                    )
                )
                proc = subprocess.run(cmd, check=False, capture_output=True, timeout=3)
                if wrong:
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertEqual(json.loads(path.read_text()), receipt)
                else:
                    self.assertEqual(proc.returncode, 0, proc.stderr)
                    self.assertEqual(json.loads(path.read_text())["state"], "succeeded")
