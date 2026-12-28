import asyncio
import json
import os
import tempfile
import unittest
import uuid
from pathlib import Path

from fixture_peer import close, lock_file, read_receipt, receive, send, task_fingerprint
from test_service import BIN


class TaskClient(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.uid = str(uuid.uuid4())
        self.instance = str(uuid.uuid4())
        self.path = self.home / "state/meshbus-labdock/receipts" / (self.uid + ".json")
        self.row = {
            "id": "serial-r2",
            "identity": "physical",
            "strong_identity": True,
            "alias": "my-r2",
            "alias_ambiguous": False,
            "program_grant": self.uid,
            "capabilities": ["managed_r2"],
        }
        self.concurrent = None
        self.requests = []
        self.retained = None
        self.answers = []
        self.scope = {"fixture_only": False}
        self.host = await asyncio.start_server(self.peer, "127.0.0.1", 0)
        self.addCleanup(self.host.close)
        self.endpoint = self.host.sockets[0].getsockname()
        self.address = f"{self.endpoint[0]}:{self.endpoint[1]}"

    async def peer(self, r, w):
        try:
            req = await receive(r)
            if req["op"] == "list":
                await send(
                    w,
                    event="inventory",
                    instance_id=self.instance,
                    **self.scope,
                    interfaces=[self.row],
                    features=["managed_r2", "task_summary"],
                )
                return
            self.requests.append(req)
            if req["op"] == "upgrade" and self.retained is not None:
                receipt = read_receipt(self.path)
                task = {
                    k: receipt[k]
                    for k in ("fingerprint", "files", "options", "interface")
                }
                task.update(
                    {
                        "id": self.uid,
                        "controller": "old",
                        "state": "succeeded",
                        "verification": "rram_readback",
                        "programmed": False,
                        "fixture_only": False,
                    }
                )
                await send(
                    w,
                    event="task",
                    instance_id=self.instance,
                    task=task | self.retained,
                )
                self.extra.set_result(await r.read())
            if req["op"] == "job" and self.answers:
                if self.concurrent is not None:
                    self.concurrent()
                await send(
                    w, event="task", instance_id=self.instance, task=self.answers.pop(0)
                )
        finally:
            await close(w)

    async def cli(self, *args, prefix=()):
        proc = await asyncio.create_subprocess_exec(
            *prefix,
            BIN,
            "--endpoint",
            self.address,
            *args,
            stdout=-1,
            stderr=-1,
            env=os.environ | {"XDG_STATE_HOME": str(self.home / "state")},
        )
        out, err = await asyncio.wait_for(proc.communicate(), 5)
        return proc.returncode, out, err

    async def test_flash_pins_alias_before_upload_and_never_resubmits(self):
        profile = self.home / "profile.json"
        profile.write_text(json.dumps({"interface": "my-r2", "target": "nrf54l"}))
        image = self.home / "app.bin"
        image.write_bytes(bytes(16))
        args = [
            "--profile",
            profile,
            "flash",
            "--grant",
            self.uid,
            "--image",
            str(image) + "@0xec000",
        ]
        self.row["alias_ambiguous"] = True
        self.assertNotEqual((await self.cli(*args))[0], 0)
        self.assertFalse(self.path.exists())
        self.row["alias_ambiguous"] = False
        code, _, err = await self.cli(*args)
        self.assertNotEqual(code, 0)  # deliberate disconnect before upload
        self.assertEqual(len(self.requests), 1, err)
        req = self.requests[0]
        self.assertEqual(
            (req["interface"], req["expected_identity"], req["target"]),
            ("serial-r2", "physical", "nrf54l15"),
        )
        self.assertEqual(read_receipt(self.path)["interface"], "serial-r2")
        self.assertEqual(self.path.parent.stat().st_mode & 0o077, 0)
        self.assertNotEqual((await self.cli(*args))[0], 0)
        self.assertEqual(len(self.requests), 1)

    def task(self):
        data = {
            "interface": self.row["id"],
            "files": [
                {"address": 0x20000, "format": "bin", "size": 16, "sha256": "1" * 64}
            ],
            "options": {"target": "nrf54l15"},
            "fixture_only": False,
        }
        data["fingerprint"] = task_fingerprint(
            data["interface"], data["files"], data["options"]
        )
        self.path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        with self.path.open("x") as file:
            json.dump(
                {
                    **data,
                    "version": 1,
                    "task_id": self.uid,
                    "endpoint": self.endpoint,
                    "instance_id": self.instance,
                    "controller": "test",
                    "state": "prepared",
                    "managed_r2": True,
                },
                file,
            )
        self.path.chmod(0o600)
        return {
            **data,
            "id": self.uid,
            "state": "succeeded",
            "programmed": False,
            "verification": "rram_readback",
        }

    async def test_short_receipt_write_preserves_original_and_removes_partial(self):
        self.answers = [self.task()]
        before = self.path.read_bytes()
        code, _, _ = await self.cli(
            "job",
            self.uid,
            prefix=("sh", "-c", 'trap "" XFSZ && ulimit -f 0 && exec "$@"', "sh"),
        )
        self.assertNotEqual(code, 0)
        self.assertFalse(self.answers)
        self.assertEqual(self.path.read_bytes(), before)
        self.assertEqual(
            set(self.path.parent.iterdir()),
            {self.path, self.path.parent / "receipts.lock"},
        )

    async def test_instance_only_query_requires_full_verified_physical_result(self):
        data = {
            "interface": "serial-r2",
            "files": [
                {"address": 0xEC000, "format": "bin", "size": 16, "sha256": "1" * 64}
            ],
            "options": {"target": "nrf54l15"},
        }
        task = dict(
            **data,
            id=self.uid,
            state="succeeded",
            fixture_only=False,
            verification="rram_readback",
            programmed=False,
            fingerprint=task_fingerprint(**data),
        )
        for change in (
            {"programmed": None},
            {"verification": "rom_md5"},
            {"fixture_only": True},
            {"files": []},
            {"summary": "false"},
            {},
        ):
            with self.subTest(change=change):
                self.answers = [task | change]
                code, out, err = await self.cli(
                    "job", self.uid, "--expected-instance-id", self.instance
                )
                if change:
                    self.assertNotEqual(code, 0)
                    self.assertFalse(out)
                else:
                    self.assertEqual(code, 0, err)
                    self.assertEqual(json.loads(out), task)
                self.assertFalse(self.path.exists())

        changed = data | {"interface": "serial-other"}
        self.answers = [
            task | {"state": "running"},
            task | changed | {"fingerprint": task_fingerprint(**changed)},
        ]
        code, out, err = await self.cli(
            "job", self.uid, "--expected-instance-id", self.instance, "--wait"
        )
        self.assertNotEqual(code, 0)
        self.assertFalse(out)
        self.assertIn(b"outcome_unknown", err)
        self.assertFalse(self.answers)

    async def test_receipt_and_summary_fallback(self):
        task = self.task()
        self.answers = [
            {
                "id": self.uid,
                "state": "running",
                "summary": True,
                "fingerprint": task["fingerprint"],
            },
            task | {"state": "running"},
            task,
        ]
        code, out, err = await self.cli("job", self.uid, "--wait")
        self.assertEqual(code, 0, err)
        self.assertEqual(json.loads(out), task)
        self.assertEqual(
            [r.get("summary_until_terminal") for r in self.requests], [True, True, None]
        )
        self.assertEqual(read_receipt(self.path)["state"], "succeeded")

    async def test_rejects_inconsistent_and_terminal_summaries(self):
        task = self.task()
        for invalid in [
            {"state": "running", "fingerprint": "0" * 64},
            {"state": "succeeded"},
        ]:
            self.answers = [task | {"summary": True} | invalid, task]
            self.assertNotEqual((await self.cli("job", self.uid, "--wait"))[0], 0)
            self.assertEqual(self.answers, [task])
            self.assertEqual(read_receipt(self.path)["state"], "prepared")

    async def test_failed_and_interrupted_return_failure_with_result(self):
        task = self.task()
        for state in ("failed", "interrupted"):
            record = task | {"state": state}
            self.answers = [record]
            code, out, _ = await self.cli("job", self.uid)
            self.assertEqual(json.loads(out), record)
            self.assertEqual(code, 1)
            self.assertEqual(read_receipt(self.path)["state"], state)
            self.path.unlink()
            self.task()

    async def test_terminal_receipt_rejects_a_pending_summary(self):
        task = self.task()
        self.answers = [task]
        self.assertEqual((await self.cli("job", self.uid))[0], 0)
        self.answers = [task | {"state": "running", "summary": True}, task]
        self.assertNotEqual((await self.cli("job", self.uid, "--wait"))[0], 0)
        self.assertEqual(self.answers, [task])

    async def test_explicit_instance_cannot_bypass_default_receipt(self):
        self.answers = [self.task() | {"fingerprint": "0" * 64}]
        self.assertNotEqual(
            (await self.cli("job", self.uid, "--expected-instance-id", self.instance))[
                0
            ],
            0,
        )
        self.assertEqual(read_receipt(self.path)["state"], "prepared")

    async def test_range_evidence_required_and_preserved_across_recovery(self):
        files = [
            {"format": "bin", "address": i, "size": 4096, "sha256": "1" * 64}
            for i in (0x2000, 0x10000)
        ]
        task = self.task()
        data = read_receipt(self.path)
        del data["managed_r2"]
        options = {"target": "esp32s3"}
        fingerprint = task_fingerprint(task["interface"], files, options)
        for record in (task, data):
            record.update(files=files, options=options, fingerprint=fingerprint)
        data["managed_esp"] = True
        self.path.write_text(json.dumps(data))
        task.update(verification="rom_md5", programmed=True)
        high = {"index": 1, "address": 0x10000, "state": "started"}
        verified = high | {"state": "verified"}
        low = {"index": 0, "address": 0x2000, "state": "unchanged"}
        progress = [high, verified, low]
        archive = self.home / "result.json"

        def report(**changes):
            return json.dumps(
                {
                    "v": 1,
                    "event": "task",
                    "instance_id": self.instance,
                    "task": task | changes,
                }
            )

        async def recover(**changes):
            archive.write_text(report(**changes))
            return (await self.cli("job", self.uid, "--archive", archive))[0]

        for bad in [
            {},
            {"ranges": [high, low]},
            {"ranges": [low, high, verified]},
            {"ranges": [high, verified, low, low]},
            {"ranges": [high, verified, low | {"address": 0}]},
            {"ranges": progress, "programmed": False},
        ]:
            self.assertNotEqual(await recover(**bad), 0, bad)
            self.assertEqual(read_receipt(self.path)["state"], "prepared")
        other = str(uuid.uuid4())
        skipped = [high | {"state": "unchanged"}, low]
        self.answers = [task | {"id": other, "ranges": skipped, "programmed": False}]
        code, _, err = await self.cli(
            "job", other, "--expected-instance-id", self.instance
        )
        self.assertEqual(code, 0, err)
        self.answers = [task | {"ranges": progress}]
        self.assertEqual((await self.cli("job", self.uid))[0], 0)
        self.assertEqual(read_receipt(self.path)["ranges"], progress)
        self.assertEqual(await recover(ranges=progress), 0)
        code, out, err = await self.cli(
            "--json", "--summary", "job", self.uid, "--archive", archive
        )
        self.assertEqual(code, 0, err)
        self.assertEqual(json.loads(out)["verified_addresses"], [0x10000])
        self.assertLessEqual(len(out), 1024)
        alternate = [
            high | {"state": "unchanged"},
            low | {"state": "started"},
            low | {"state": "verified"},
        ]
        self.assertNotEqual(await recover(ranges=alternate), 0)
        self.assertEqual(read_receipt(self.path)["ranges"], progress)

        journal = self.home / "journal"
        journal.mkdir(mode=0o700)
        (journal / f"{self.uid}.request").write_text(
            json.dumps(
                {
                    "operation": "program",
                    "run": self.uid,
                    "instance_id": self.instance,
                    "fingerprint": fingerprint,
                    "serial_sha256": "a" * 64,
                }
            )
        )
        marker = journal / ("c6-" + "a" * 64 + ".pending")
        marker.write_bytes((journal / f"{self.uid}.request").read_bytes())
        args = ("--json", "job", self.uid, "--archive", journal)
        original = self.path.read_bytes()
        for count in range(len(progress) + 1):
            if count:
                item = progress[count - 1]
                path = journal / f"{self.uid}.range-{item['index']}-{item['state']}"
                path.write_text(json.dumps(item))
            code, out, err = await self.cli(*args)
            self.assertNotEqual(code, 0)
            self.assertFalse(out)
            info = json.loads(err)
            self.assertEqual(info.get("observed_ranges"), progress[:count], info)
            self.assertEqual(info["task_id"], self.uid)
            self.assertIs(info["replay"], False)
            self.assertEqual(self.path.read_bytes(), original)
        marker.write_text("{}")
        code, _, err = await self.cli(*args)
        self.assertNotEqual(code, 0)
        self.assertNotIn("observed_ranges", json.loads(err))
        marker.unlink()
        (journal / f"{self.uid}.json").write_text(report(ranges=progress))
        self.assertEqual((await self.cli(*args))[0], 0)
        extra = journal / f"{self.uid}.range-0-started"
        extra.write_text(json.dumps(low | {"state": "started"}))
        self.assertNotEqual((await self.cli(*args))[0], 0)
        extra.unlink()
        path = journal / f"{self.uid}.range-1-verified"
        path.write_text(json.dumps(high))
        self.assertNotEqual((await self.cli(*args))[0], 0)
        path.unlink()
        self.assertNotEqual((await self.cli(*args))[0], 0)
        self.assertEqual(read_receipt(self.path)["ranges"], progress)

    async def test_recovery_rejects_terminal_summary_in_offline_archive(self):
        task = self.task() | {"fixture_only": False, "state": "failed", "summary": True}
        archive = self.home / "result.json"
        archive.write_text(
            json.dumps(
                {"v": 1, "event": "task", "instance_id": self.instance, "task": task}
            )
        )
        code, out, _ = await self.cli("job", self.uid, "--archive", archive)
        self.assertNotEqual(code, 0)
        self.assertFalse(out)
        self.assertEqual(read_receipt(self.path)["state"], "prepared")

    async def test_receipt_update_waits_for_another_local_writer(self):
        task = self.task()
        self.answers = [task]
        with lock_file(self.path.parent / "receipts.lock") as lock:
            asyncio.get_running_loop().call_later(0.2, lock.close)
            code, out, err = await self.cli("job", self.uid)
        self.assertEqual(code, 0, err)
        self.assertEqual(json.loads(out), task)
        self.assertEqual(read_receipt(self.path)["state"], task["state"])

    async def test_wait_does_not_lock_other_tasks_or_overwrite_competing_result(self):
        task = self.task()
        self.answers = [task]

        def intervene():
            try:
                lock = lock_file(self.path.parent / "receipts.lock")
            except BlockingIOError:
                return
            try:
                self.path.write_text(
                    json.dumps(read_receipt(self.path) | {"state": "interrupted"})
                )
            finally:
                lock.close()

        self.concurrent = intervene
        code, out, _ = await self.cli("job", self.uid, "--wait")
        self.assertNotEqual(code, 0)
        self.assertFalse(out)
        self.assertEqual(read_receipt(self.path)["state"], "interrupted")

    async def test_relative_xdg_uses_home_and_ignores_cwd(self):
        task = self.task()
        self.answers = [task]
        state = self.home / ".local/state"
        state.parent.mkdir()
        self.path.parents[2].rename(state)
        proc = await asyncio.create_subprocess_exec(
            BIN,
            "--endpoint",
            self.address,
            "job",
            self.uid,
            cwd=self.home,
            stdout=-1,
            stderr=-1,
            env=os.environ | {"HOME": str(self.home), "XDG_STATE_HOME": "ignored"},
        )
        out, err = await asyncio.wait_for(proc.communicate(), 5)
        self.assertEqual(proc.returncode, 0, err)
        self.assertEqual(json.loads(out), task)
        self.assertFalse((self.home / "ignored").exists())

    async def test_wait_persists_validated_progress_before_terminal(self):
        task = self.task()
        self.answers = [
            {
                "id": self.uid,
                "summary": True,
                "state": "running",
                "fingerprint": task["fingerprint"],
            },
            task | {"state": "uploading"},
            task,
        ]
        states = []
        self.concurrent = lambda: states.append(read_receipt(self.path)["state"])
        code, out, err = await self.cli("job", self.uid, "--wait")
        self.assertEqual(code, 0, err)
        self.assertEqual(states, ["prepared", "running", "running"])
        self.assertEqual(json.loads(out), task)
        self.assertEqual(read_receipt(self.path)["state"], "succeeded")

    async def retained_task(self, change, wait=True):
        self.retained = change
        self.extra = asyncio.get_running_loop().create_future()
        image = self.home / "test.bin"
        image.write_bytes(bytes(16))
        result = await self.cli(
            "flash",
            "my-r2",
            "--target",
            "nrf54l",
            "--grant",
            self.uid,
            "--image",
            str(image) + "@0xec000",
            *(["--wait"] if wait else []),
        )
        self.assertEqual([req["op"] for req in self.requests], ["upgrade"])
        self.assertEqual(await asyncio.wait_for(self.extra, 3), b"")
        return result

    async def test_terminal_before_eviction_needs_no_second_query(self):
        code, out, err = await self.retained_task({})
        self.assertEqual(code, 0, err)
        self.assertEqual(json.loads(out)["controller"], "old")
        self.assertIs(read_receipt(self.path)["programmed"], False)

    async def test_wrong_retained_options_never_confirm_submission(self):
        code, out, _ = await self.retained_task({"options": {"target": "wrong"}})
        self.assertNotEqual(code, 0)
        self.assertFalse(out)
        self.assertEqual(read_receipt(self.path)["state"], "prepared")

    async def test_failed_retained_task_without_wait(self):
        code, out, _ = await self.retained_task({"state": "failed"}, wait=False)
        self.assertEqual(code, 1)
        self.assertEqual(json.loads(out)["state"], "failed")
        self.assertEqual(read_receipt(self.path)["state"], "failed")
