"""Isolated loopback inventory and UART with independent delivery counters."""

import asyncio
import base64
import json
import os
import tempfile
import uuid
from pathlib import Path


class Host:
    def __init__(self, replies=()):
        self.replies = replies
        self.instance = str(uuid.uuid4())
        self.rows = [
            {
                "id": f"uart-{i}",
                "identity": f"usb-{i}",
                "group_id": f"g{i}",
                "state": "online",
                "strong_identity": True,
                "capabilities": ["serial"],
                "operation": None,
                "discovery_state": "fresh",
                "pending": False,
            }
            for i in range(6)
        ]
        self.features = ["serial_close_on_gap", "shared_console"]
        self.connections = 0
        self.continue_serial = True
        self.calls = []
        self.writes = []
        self.opens = self.tx = self.rx = self.active = 0
        self.failure = None
        self.delay = 0
        self.after_list = None
        self.chunk = 8192

    async def __aenter__(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.env = os.environ | {
            "HOME": str(self.root),
            "XDG_STATE_HOME": str(self.root),
            "XDG_CONFIG_HOME": str(self.root),
        }
        self.server = await asyncio.start_server(self.handle, "127.0.0.1", 0)
        self.addr = f"127.0.0.1:{self.server.sockets[0].getsockname()[1]}"
        return self

    async def __aexit__(self, *args):
        self.server.close()
        await self.server.wait_closed()
        self.temp.cleanup()

    async def read(self, reader):
        n = int.from_bytes(await reader.readexactly(4), "big")
        self.rx += 4 + n
        return json.loads(await reader.readexactly(n))

    async def send(self, w, event, **data):
        buf = json.dumps(dict(v=1, event=event, **data), separators=(",", ":")).encode()
        self.tx += 4 + len(buf)
        w.write(len(buf).to_bytes(4, "big") + buf)
        await w.drain()

    async def handle(self, r, w):
        try:
            self.connections += 1
            q = await self.read(r)
            self.calls.append(q)
            if self.delay:
                await asyncio.sleep(self.delay)
            if q["op"] == "list":
                reuse = self.continue_serial and q.get("then") == "serial"
                await self.send(
                    w,
                    "inventory",
                    continue_serial=reuse,
                    interfaces=self.rows,
                    instance_id=self.instance,
                    features=self.features,
                    draining=False,
                    fixture_only=False,
                )
                if self.after_list:
                    self.after_list()
                if not reuse:
                    return
                q = await self.read(r)
                self.calls.append(q)
            if q["op"] != "serial":
                return await self.other(q, r, w)
            row = next(row for row in self.rows if row["id"] == q["interface"])
            if (
                q.get("expected_identity", row["identity"]) != row["identity"]
                or q.get("expected_instance_id", self.instance) != self.instance
            ):
                return await self.send(w, "error", code="identity_changed")
            self.opens += 1
            self.active += 1
            try:
                await self.send(w, "ready")
                await self.send(w, "state", state="connected")
                await self.stream(r, w)
            finally:
                self.active -= 1
        except (asyncio.IncompleteReadError, ConnectionError):
            pass
        finally:
            w.close()

    async def other(self, q, r, w):
        await self.send(w, "error", code="unsupported")

    async def stream(self, r, w):
        while True:
            cmd = await self.read(r)
            if cmd["op"] == "ping":
                if self.delay:
                    await asyncio.sleep(self.delay)
                await self.send(w, "pong")
                continue
            i = len(self.writes)
            self.writes.append(base64.b64decode(cmd["data"], validate=True))
            if self.delay:
                await asyncio.sleep(self.delay)
            fault = (
                self.failure
                if not isinstance(self.failure, dict)
                else self.failure.get(i + 1)
            )
            if fault == "drop":
                return
            if fault not in ("lost_ack", "early"):
                await self.send(w, "ack", id=cmd["id"])
            if i >= len(self.replies) or fault == "silent":
                continue
            data = self.replies[i]
            if fault == "echo":
                data = b"other\r\n" + data.split(b"\n", 1)[-1]
            for start in range(0, len(data), self.chunk):
                await self.send(
                    w,
                    "data",
                    data=base64.b64encode(data[start : start + self.chunk]).decode(),
                )
            if fault == "early":
                await self.send(w, "ack", id=cmd["id"])
