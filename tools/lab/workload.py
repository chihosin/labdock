"""Paced serial and mixed-workload diagnostics on independent synthetic peers."""

import asyncio
import hashlib
import json
import struct
import subprocess
import time
import uuid
import zlib
from contextlib import asynccontextmanager

from gates import require, stats

clock = time.monotonic_ns


def block(channel, index, size):
    data = struct.pack(">II", channel, index) + bytes([index % 251]) * (size - 12)
    return data + struct.pack(">I", zlib.crc32(data))


def verify(channel, index, data):
    require(
        len(data) >= 12 and struct.unpack(">II", data[:8]) == (channel, index),
        "wrong channel or sequence",
    )
    require(zlib.crc32(data[:-4]) == int.from_bytes(data[-4:], "big"), "CRC")
    return len(data)


async def at(t):
    await asyncio.sleep(max(0, (t - clock()) / 1e9))


async def serial(c, channel, baud, seconds, start):
    from meshbus_remote.protocol import close, decode, encode, receive, send

    name = f"serial-{channel:02}"
    r, w = await c.stream(
        "serial",
        name,
        settings=dict(baudrate=baud, bytesize=8, stopbits=1, parity="N"),
        close_on_gap=True,
    )
    try:
        require((await receive(r))["state"] == "connected", "not connected")
        samples = []
        count = 0
        for i in range(seconds * 50):
            deadline = start + i * 20_000_000
            await at(deadline)
            payload = block(channel, i, baud * (i + 1) // 500 - baud * i // 500)
            t = clock()
            await send(w, op="write", id=i, data=encode(payload))
            ack = await receive(r)
            require(ack["event"] == "ack" and ack["id"] == i, "bad ACK")
            reply = await receive(r)
            require(reply["event"] == "data", "missing echo")
            data = decode(reply["data"])
            count += verify(channel, i, data)
            require(data == payload, "changed bytes")
            samples.append(
                dict(
                    index=i,
                    bytes=len(data),
                    late_ms=(t - deadline) / 1e6,
                    echo_ms=(clock() - t) / 1e6,
                )
            )
        await at(start + seconds * 10**9)
        elapsed = (clock() - start) / 1e9
        item = next(
            row for row in (await c.request("list"))["interfaces"] if row["id"] == name
        )
        require(
            item["traffic"]["rx_bytes"] == item["traffic"]["tx_bytes"] == count,
            "counter mismatch",
        )
        rate = count / elapsed
        require(rate >= 0.95 * baud / 10, "missed diagnostic rate")
        return dict(
            channel=channel,
            baud=baud,
            verified_bytes=count,
            rate=rate,
            samples=samples,
            echo_ms=stats([s["echo_ms"] for s in samples]),
            overruns=sum(s["late_ms"] >= 20 for s in samples),
        )
    finally:
        await close(w)


async def uart(binary, out, seconds):
    from scenarios import server

    async with server(binary, out) as (c, _, _):
        results = []
        for i, baud in enumerate((115200, 460800, 921600)):
            results.append(await serial(c, i, baud, seconds, clock() + 100_000_000))
        return dict(
            channels=results,
            summary=dict(
                rates=[r["rate"] for r in results],
                seconds_per_rate=seconds,
                overruns=sum(r["overruns"] for r in results),
            ),
        )


@asynccontextmanager
async def process(*args):
    proc = await asyncio.create_subprocess_exec(
        *args, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    )
    try:
        yield proc
        proc.stdin.close()
        require(await asyncio.wait_for(proc.wait(), 5) == 0, "client exit")
    finally:
        if proc.returncode is None:
            proc.kill()
            await proc.wait()


async def debugger(binary, c, start, seconds):
    samples = []
    async with process(
        binary,
        "--endpoint",
        "%s:%s" % c.address,
        "--json",
        "debug",
        "probe-fixture",
        "--target",
        "fixture-arm",
    ) as proc:
        ready = json.loads(await proc.stdout.readline())
        stop = ready["stop"]
        for i in range(1, seconds + 1):
            deadline = start + (i - 1) * 10**9
            await at(deadline)
            cmd = dict(
                id=i, core=0, stop=stop, op="step", address=0x20000000, length=256
            )
            t = clock()
            proc.stdin.write(json.dumps(cmd).encode() + b"\n")
            await proc.stdin.drain()
            result = json.loads(await asyncio.wait_for(proc.stdout.readline(), 1))
            require(
                result["id"] == i
                and result["stop"] == stop + 1
                and result["registers"] == [i]
                and result["pc"] == 8 + i * 2
                and bytes.fromhex(result["memory"]) == bytes(range(256)),
                "step mismatch",
            )
            stop = result["stop"]
            samples.append(
                dict(id=i, late_ms=(t - deadline) / 1e6, elapsed_ms=(clock() - t) / 1e6)
            )
            require(clock() < deadline + 10**9, "missed step deadline")
    return samples


async def upload(binary, c, inv, out, start, path, sha):
    uid = str(uuid.uuid4())
    await at(start)
    t = clock()
    async with process(
        binary,
        "--endpoint",
        "%s:%s" % c.address,
        "--json",
        "flash",
        "probe-fixture",
        "--target",
        "nrf54l",
        "--fixture-only",
        "--receipts",
        out / "receipts",
        "--task-id",
        uid,
        "--image",
        str(path) + "@4096",
    ) as proc:
        ready = json.loads(await proc.stdout.readline())
        require(
            ready["event"] == "accepted" and ready["task_id"] == uid, "no acceptance"
        )
    result = await c.request(
        "job", task_id=uid, expected_instance_id=inv["instance_id"], wait_ms=5000
    )
    task = result["task"]
    require(
        task["state"] == "succeeded"
        and task["id"] == uid
        and task["files"][0]["sha256"] == sha,
        "sink mismatch",
    )
    require((await c.request("list"))["fixture_starts"] == 1, "repeated submission")
    return dict(bytes=path.stat().st_size, sha256=sha, elapsed_ms=(clock() - t) / 1e6)


async def mixed(binary, out, seconds):
    from scenarios import server

    path = out / "payload.bin"
    with path.open("xb") as f:
        for i in range(256):
            f.write(bytes([i]) * 65536)
    with path.open("rb") as f:
        sha = hashlib.file_digest(f, "sha256").hexdigest()
    async with (
        server(binary, out) as (c, inv, _),
        server(binary, out, True) as (sink, other, _),
    ):
        require(
            inv["instance_id"] != other["instance_id"] and sink.address != c.address,
            "shared sink",
        )
        start = clock() + 300_000_000
        async with asyncio.TaskGroup() as group:
            ports = [
                group.create_task(serial(c, i, 921600, seconds, start))
                for i in range(4)
            ]
            debug = group.create_task(debugger(binary, c, start, seconds))
            job = group.create_task(
                upload(binary, sink, other, out, start + 10**9, path, sha)
            )
        path.unlink()
        channels = [p.result() for p in ports]
        return dict(
            channels=channels,
            steps=debug.result(),
            upload=job.result(),
            summary=dict(
                seconds=seconds,
                rates=[r["rate"] for r in channels],
                overruns=sum(r["overruns"] for r in channels),
                step_ms=stats([r["elapsed_ms"] for r in debug.result()]),
                upload_ms=job.result()["elapsed_ms"],
            ),
        )
