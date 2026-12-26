import asyncio
import json
import unittest
import uuid

from fixture_peer import close, receive, send
from test_service import BIN


class RomEntry(unittest.IsolatedAsyncioTestCase):
    async def test_bound_digest_rejects_a_different_chip_without_replay(self):
        instance = str(uuid.uuid4())
        dispatched = []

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
                        interfaces=[device],
                    )
                    return
                dispatched.append((req["grant"], req["action"]))
                await send(
                    w,
                    event="debug_result",
                    instance_id=instance,
                    grant=grant,
                    interface=device["id"],
                    action="rom-reset",
                    released=True,
                    data={
                        "address": 65536,
                        "size": 4096,
                        "reset": True,
                        "chip": chip,
                        "md5": "1" * 32,
                    },
                )
            finally:
                await close(w)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as host:
            for expected, chip, ok in [
                (None, "esp32c3", True),
                ("esp32c3", "esp32c3", True),
                ("esp32c6", "esp32c3", False),
                ("esp32c3", "esp32c6", False),
                ("esp32s3", "esp32s3", True),
                ("esp32s3", "esp32c3", False),
            ]:
                grant = str(uuid.uuid4())
                device = {
                    "id": "jtag-test",
                    "identity": "jtag-test",
                    "strong_identity": True,
                    "target": "esp",
                    "grant": grant,
                    "capabilities": ["rom-reset"],
                    "address": 65536,
                    "size": 4096,
                }
                if expected:
                    device["wake_target"] = expected
                dispatched.clear()
                proc = await asyncio.create_subprocess_exec(
                    BIN,
                    "--endpoint",
                    f"127.0.0.1:{host.sockets[0].getsockname()[1]}",
                    "--json",
                    "debug",
                    device["id"],
                    "--target",
                    "esp",
                    "--once",
                    "rom-reset",
                    stdout=-1,
                    stderr=-1,
                )
                out, err = await asyncio.wait_for(proc.communicate(), 8)
                self.assertEqual(dispatched, [(grant, "rom-reset")])
                self.assertEqual(proc.returncode == 0, ok, err)
                if ok:
                    self.assertEqual(json.loads(out)["data"]["chip"], chip)
                else:
                    self.assertIn(b"outcome_unknown", err)
                    self.assertIn(grant.encode(), err)
                    self.assertEqual(out, b"")
