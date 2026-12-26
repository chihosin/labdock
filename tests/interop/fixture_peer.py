"""Loopback probes for the Rust binary, including malformed request tests."""

import asyncio
import fcntl
import hashlib
import json
import sys
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[2] / "tools/lab"))
from fixture_wire import close, decode, encode, receive, send

__all__ = [
    "BridgeError",
    "Peer",
    "close",
    "decode",
    "encode",
    "lock_file",
    "read_receipt",
    "receive",
    "send",
    "task_fingerprint",
]


class BridgeError(Exception):
    def __init__(self, code):
        super().__init__(code)
        self.code = code


def lock_file(path):
    file = path.open("ab")
    try:
        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return file
    except OSError:
        file.close()
        raise


def read_receipt(path):
    return json.loads(path.read_bytes())


def task_fingerprint(interface, files, options):
    payload = {"interface": interface, "files": files, **options}
    return hashlib.sha256(json.dumps(payload, sort_keys=True).encode()).hexdigest()


class Peer:
    def __init__(self, address, controller):
        host, port = address.rsplit(":", 1)
        if host != "127.0.0.1":
            raise ValueError("fixture requires loopback")
        self.port = int(port)
        self.controller = controller

    async def connect(self):
        return await asyncio.open_connection("127.0.0.1", self.port)

    async def request(self, op, **fields):
        reader, writer = await self.connect()
        try:
            await send(writer, op=op, **fields)
            return await self.reply(reader)
        finally:
            await close(writer)

    @staticmethod
    async def reply(reader):
        result = await receive(reader)
        if result["event"] == "error":
            raise BridgeError(result["code"])
        return result

    async def stream(self, op, interface, **fields):
        reader, writer = await self.connect()
        try:
            await send(
                writer, op=op, interface=interface, controller=self.controller, **fields
            )
            if (await self.reply(reader))["event"] != "ready":
                raise AssertionError("missing ready event")
        except BaseException:
            await close(writer)
            raise
        return reader, writer

    async def job(self, uid, **fields):
        response = await self.request("job", task_id=uid, **fields)
        if response["event"] != "task" or response["task"]["id"] != uid:
            raise AssertionError("wrong task")
        return response["task"]

    async def wait_job(self, uid, **fields):
        async with asyncio.timeout(8):
            while True:
                result = await self.job(uid, wait_ms=5000, **fields)
                if result["state"] not in ("uploading", "running"):
                    return result
