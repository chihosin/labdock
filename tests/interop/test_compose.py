import asyncio
import hashlib
import json
import tempfile
import unittest
import uuid
from pathlib import Path

from fixture_peer import close, receive, send
from test_service import BIN


class SectorUpload(unittest.IsolatedAsyncioTestCase):
    async def test_merge_is_bound_to_task_and_preimage(self):
        instance, grant = str(uuid.uuid4()), str(uuid.uuid4())
        observed = asyncio.get_running_loop().create_future()

        async def peer(reader, writer):
            try:
                msg = await receive(reader)
                if msg["op"] == "list":
                    await send(
                        writer,
                        event="inventory",
                        instance_id=instance,
                        fixture_only=False,
                        features=["managed_c6"],
                        interfaces=[
                            {
                                "id": "serial-test",
                                "identity": "test",
                                "strong_identity": True,
                                "capabilities": ["managed_c6"],
                                "program_grant": grant,
                            }
                        ],
                    )
                    return
                await send(
                    writer,
                    event="upgraded",
                    version=2,
                    purpose="managed_c6",
                    instance_id=instance,
                    task_id=grant,
                )

                async def frame():
                    length = int.from_bytes(await reader.readexactly(4), "big")
                    return await reader.readexactly(length)

                data = await frame()
                commit = await frame()
                observed.set_result((msg, data, commit))
                response = json.dumps(
                    {
                        "v": 1,
                        "event": "accepted",
                        "instance_id": instance,
                        "task_id": grant,
                    }
                ).encode()
                writer.write(
                    (12 + len(response)).to_bytes(4, "big")
                    + bytes([9])
                    + bytes(10)
                    + b"\1"
                    + response
                )
                await writer.drain()
            finally:
                await close(writer)

        server = await asyncio.start_server(peer, "127.0.0.1", 0)
        self.addCleanup(server.close)
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            baseline = bytes(range(256)) * 16
            (directory / "old.bin").write_bytes(baseline)
            (directory / "patch.bin").write_bytes(b"hey")
            endpoint = f"127.0.0.1:{server.sockets[0].getsockname()[1]}"
            cmd = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                endpoint,
                "flash",
                "serial-test",
                "--target",
                "esp32c6",
                "--grant",
                grant,
                "--receipts",
                directory / "receipts",
                "--preserve-from",
                f"{tmp}/old.bin@0x10000",
                "--image",
                f"{tmp}/patch.bin@0x10080",
                "--image",
                f"{tmp}/patch.bin@0x10002",
                stdout=-1,
                stderr=-1,
            )
            _, err = await asyncio.wait_for(cmd.communicate(), 8)
            self.assertEqual(cmd.returncode, 0, err)
            request, data, commit = await asyncio.wait_for(observed, 1)
            receipt = json.loads(
                (directory / "receipts" / (grant + ".json")).read_text()
            )
            expected = baseline[:2] + b"hey" + baseline[5:128] + b"hey" + baseline[131:]
            self.assertEqual(
                data, bytes([7]) + bytes(10) + b"\1" + bytes(10) + expected
            )
            self.assertEqual(commit, bytes([8]) + bytes(10) + b"\1")
            self.assertEqual(request["previous_md5"], hashlib.md5(baseline).hexdigest())
            self.assertEqual(
                request["previous_md5"], receipt["options"]["previous_md5"]
            )
            self.assertEqual(
                request["files"],
                [
                    {
                        "format": "bin",
                        "address": 65536,
                        "size": 4096,
                        "sha256": hashlib.sha256(expected).hexdigest(),
                    }
                ],
            )
            self.assertEqual(request["files"], receipt["files"])
            self.assertEqual(receipt["state"], "accepted")
