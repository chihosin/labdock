import asyncio
import json
import sys
import tempfile
import unittest
from pathlib import Path

from test_service import BIN

sys.path.append(str(Path(__file__).resolve().parents[2] / "tools/lab"))
from gates import handoff
from reference import fixture, pinned


class Legacy(unittest.IsolatedAsyncioTestCase):
    maxDiff = None

    async def test_read_during_external_drain(self):
        pinned()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            async with fixture(root) as (c, _, service):
                service.delay = 0.35
                address = "{}:{}".format(*c.address)

                async def command(*args):
                    cli = await asyncio.create_subprocess_exec(
                        BIN,
                        "--endpoint",
                        address,
                        "--json",
                        *args,
                        stdout=asyncio.subprocess.PIPE,
                        stderr=asyncio.subprocess.PIPE,
                    )
                    stdout, stderr = await asyncio.wait_for(cli.communicate(), 5)
                    self.assertEqual(cli.returncode, 0, stderr)
                    return json.loads(stdout)

                inv = await command("list")
                self.assertEqual(inv["instance_id"], service.instance_id)
                path = root / "fixture.bin"
                path.write_bytes(b"fixture")
                frozen = False

                async def submit():
                    if frozen:
                        raise PermissionError("submissions frozen")
                    return await c.flash(
                        "probe-p",
                        "nrf54l",
                        [(path, 4096)],
                        expected_instance_id=service.instance_id,
                    )

                uid = await submit()
                frozen = True
                with self.assertRaises(PermissionError):
                    await submit()
                query = ["job", uid, "--expected-instance-id", service.instance_id]
                pending = await command(*query)
                self.assertIn(pending["state"], ["uploading", "running"])
                record = await command(*query, "--wait")
                self.assertEqual(record["state"], "succeeded")
                archive = root / "archive.json"
                archive.write_text(json.dumps(record))
                saved = json.loads(archive.read_bytes())
                self.assertEqual(
                    saved, await c.job(uid, expected_instance_id=service.instance_id)
                )
                self.assertFalse(service.leases)
                self.assertEqual(list(service.jobs.records), [uid])

                def key(task):
                    return {
                        "endpoint": address,
                        "instance": service.instance_id,
                        "task_id": task["id"],
                        "state": task["state"],
                        "fingerprint": task["fingerprint"],
                    }

                handoff(
                    {
                        "frozen": frozen,
                        "complete_owners": True,
                        "workers": len(service.leases),
                        "active": 0,
                        "uploads": 0,
                        "pending": 0,
                        "instance": service.instance_id,
                        "receipts": [key(pending)],
                        "retained": [key(service.jobs.get(uid))],
                        "archives": [key(saved)],
                    }
                )

    async def test_python_receipt_and_rust_recovery(self):
        import uuid

        from meshbus_remote import jobs, receipts

        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            async with fixture(out) as (c, _, service):
                service.delay = 0.01
                image = out / "test.bin"
                image.write_bytes(b"abc")
                uid = str(uuid.uuid4())
                path = out / f"{uid}.json"
                settings = jobs.target_options({"target": "nrf54l"}, "probe")

                def prepare(files):
                    receipts.create_receipt(
                        path,
                        endpoint=c.address,
                        instance_id=service.instance_id,
                        interface={
                            "id": "probe-p",
                            "identity": "p",
                            "strong_identity": True,
                        },
                        controller=c.controller,
                        target="nrf54l",
                        files=files,
                        options=settings,
                    )

                await c.flash(
                    "probe-p",
                    "nrf54l",
                    [(image, 0)],
                    task_id=uid,
                    before_upload=prepare,
                )
                proc = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    "{}:{}".format(*c.address),
                    "--json",
                    "job",
                    uid,
                    "--receipts",
                    out,
                    "--wait",
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                )
                stdout, stderr = await asyncio.wait_for(proc.communicate(), 5)
                self.assertEqual(proc.returncode, 0, stderr)
                self.assertEqual(json.loads(stdout)["state"], "succeeded")
                self.assertEqual(receipts.read_receipt(path)["state"], "succeeded")

    async def test_rollback_reuses_only_drained_endpoint(self):
        import os
        import select
        import uuid

        from meshbus_remote.protocol import close, decode, encode, receive, send

        pinned()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            async with fixture(root) as (c, _, old):
                address = "{}:{}".format(*c.address)
                port = c.address[1]
                inventory = await c.request("list")
                args = [BIN, "serve", "--fixture-only", "--bind", address, "--no-tui"]
                conflict = await asyncio.create_subprocess_exec(
                    *args, stderr=asyncio.subprocess.PIPE
                )
                _, err = await asyncio.wait_for(conflict.communicate(), 4)
                self.assertNotEqual(conflict.returncode, 0, err)
                self.assertFalse(old.leases)
                self.assertFalse(old.jobs.records)
            async with asyncio.timeout(15):
                candidate = await asyncio.create_subprocess_exec(
                    *args, stdout=asyncio.subprocess.PIPE
                )
                try:
                    ready = json.loads(await candidate.stdout.readline())
                    self.assertNotEqual(ready["instance_id"], inventory["instance_id"])
                    self.assertEqual(ready["endpoint"], address)
                    self.assertNotEqual(
                        [v["id"] for v in (await c.request("list"))["interfaces"]],
                        [v["id"] for v in inventory["interfaces"]],
                    )
                    check = await asyncio.create_subprocess_exec(
                        BIN,
                        "--endpoint",
                        address,
                        "job",
                        str(uuid.uuid4()),
                        "--expected-instance-id",
                        old.instance_id,
                        stderr=asyncio.subprocess.PIPE,
                    )
                    _, err = await check.communicate()
                    self.assertNotEqual(check.returncode, 0)
                    self.assertIn(b"instance_changed", err)
                finally:
                    if candidate.returncode is None:
                        candidate.terminate()
                    await candidate.wait()
                async with fixture(root, port=port) as (client, master, restored):
                    self.assertEqual(client.address, c.address)
                    inv = await client.request("list")
                    self.assertNotIn(
                        inv["instance_id"], [old.instance_id, ready["instance_id"]]
                    )
                    for attr in ("mode", "features"):
                        self.assertEqual(inv[attr], inventory[attr])

                    def ids(inv):
                        return {
                            (v["id"], v["identity"], v["kind"])
                            for v in inv["interfaces"]
                        }

                    self.assertEqual(ids(inv), ids(inventory))
                    self.assertFalse(restored.jobs.records)
                    reader, writer = await client.stream(
                        "serial", "serial-s", settings={}
                    )
                    try:
                        self.assertEqual((await receive(reader))["state"], "connected")
                        await send(writer, op="write", data=encode(b"ok"), id=1)
                        self.assertEqual((await receive(reader))["event"], "ack")
                        self.assertTrue(select.select([master], [], [], 1)[0])
                        self.assertEqual(os.read(master, 2), b"ok")
                        self.assertEqual(os.write(master, b"yes"), 3)
                        self.assertEqual(
                            decode((await receive(reader))["data"]), b"yes"
                        )
                    finally:
                        await close(writer)
