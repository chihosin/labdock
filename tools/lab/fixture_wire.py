"""Bounded JSON frames for the loopback test peers."""

import asyncio
import base64
import json


async def send(writer, **fields):
    payload = json.dumps({"v": 1, **fields}).encode()
    if len(payload) > 256 * 1024:
        raise ValueError("oversized test frame")
    writer.write(len(payload).to_bytes(4, "big") + payload)
    await asyncio.wait_for(writer.drain(), 5)


async def receive(reader):
    async with asyncio.timeout(10):
        size = int.from_bytes(await reader.readexactly(4), "big")
        if not 0 < size <= 256 * 1024:
            raise ValueError("invalid frame size")
        data = json.loads(await reader.readexactly(size))
        if (
            not isinstance(data, dict)
            or type(data.get("v")) is not int
            or data["v"] != 1
        ):
            raise ValueError("invalid control frame")
        return data


def encode(data):
    return base64.b64encode(data).decode("ascii")


def decode(data):
    return base64.b64decode(data, validate=True)


async def close(writer):
    writer.close()
    try:
        await asyncio.wait_for(writer.wait_closed(), 3)
    except ConnectionError:
        pass
