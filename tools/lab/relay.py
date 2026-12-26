"""Lab S. Delay complete frames in a private, stop-and-wait TCP relay."""

import asyncio
import json
import random
import struct
import time
from contextlib import asynccontextmanager

from fixture_wire import close, decode, encode, receive, send
from gates import require, stats
from scenarios import blocks, duplex, server

clock = time.monotonic_ns


async def frame(reader):
    head = await reader.readexactly(4)
    n = int.from_bytes(head, "big")
    require(0 < n <= 262144, "invalid relay frame")
    return head + await reader.readexactly(n)


@asynccontextmanager
async def relayed(c, inv, version):
    if version == 1:
        upstream, device = await c.stream(
            "serial", "serial-07", settings={}, close_on_gap=True
        )
        require((await receive(upstream))["state"] == "connected", "lease")
    else:
        upstream, device = await duplex(c, inv, "echo")
    delay = asyncio.Queue(maxsize=1)
    accepted = asyncio.get_running_loop().create_future()

    def accept(reader, writer):
        if accepted.done():
            writer.close()
        else:
            accepted.set_result((reader, writer))

    listener = await asyncio.start_server(accept, "127.0.0.1", 0)
    try:
        reader, writer = await asyncio.open_connection(
            "127.0.0.1", listener.sockets[0].getsockname()[1]
        )
        client, down = await accepted
    finally:
        listener.close()

    async def forward():
        while True:
            timing = await delay.get()
            if timing is None:
                return
            request = await frame(client)
            await asyncio.sleep(timing[0] / 1000)
            device.write(request)
            await device.drain()
            reply = await frame(upstream)
            if version == 1:
                reply += await frame(upstream)
            await asyncio.sleep(timing[1] / 1000)
            down.write(reply)
            await down.drain()

    seq = 0
    offset = 0

    async def echo(length, up, back):
        nonlocal seq, offset
        seq += 1
        payload = blocks(seq, length)
        await delay.put((up, back))
        t = clock()
        if version == 1:
            await send(writer, op="write", id=seq, data=encode(payload))
            ack = await receive(reader)
            require(ack["event"] == "ack" and ack["id"] == seq, "wrong ACK")
            result = await receive(reader)
            require(
                result["event"] == "data" and decode(result["data"]) == payload,
                "bad serial data",
            )
        else:
            packet = struct.pack(">IB3xQ", 12 + length, 1, seq) + payload
            writer.write(packet)
            await writer.drain()
            require(await frame(reader) == packet, "v2 bytes or correlation")
        elapsed = (clock() - t) / 1e6
        require(elapsed + 1 >= up + back, "relay skipped delay")
        sample = dict(
            id=seq,
            offset=offset,
            size=length,
            up_ms=up,
            down_ms=back,
            elapsed_ms=elapsed,
        )
        offset += length
        return sample

    try:
        async with asyncio.TaskGroup() as group:
            group.create_task(forward())
            yield echo
            await delay.put(None)
    finally:
        for w in (writer, down, device):
            await close(w)
        await asyncio.wait_for(listener.wait_closed(), 2)


async def faults(c, inv, index, seed):
    samples = []
    rng = random.Random(seed + index)
    async with relayed(c, inv, 2) as echo:
        for jitter in (False, True):
            for rtt in (10, 300, 10):
                end = clock() + 10_000_000_000
                while clock() < end:
                    added = rng.randint(0, 50) if jitter else 0
                    d = (rtt + added) / 2
                    row = await echo(16, d, d)
                    samples.append(
                        row
                        | dict(kind="jitter" if jitter else "transition", base_ms=rtt)
                    )
        for pause in (1000, 5000, 30000):
            samples.append((await echo(4096, 0, pause)) | dict(kind="pause"))
    return samples


async def exercise(binary, out):
    from pathlib import Path

    config = json.loads(Path(__file__).with_name("cases.json").read_bytes())
    schedule = config["faults"]
    require(
        schedule["repeat"] == 10
        and schedule["pause_s"] == [1, 5, 30]
        and schedule["rtt_ms"] == [10, 300, 10]
        and schedule["duration_s"] == 10
        and schedule["jitter_ms"] == [0, 50],
        "changed fault schedule",
    )
    async with server(binary, out) as (c, inv, _):
        stable = {}
        for version in (1, 2):
            async with relayed(c, inv, version) as echo:
                for length in (16, 4096):
                    for rtt in (0, 10, 40, 100):
                        rows = []
                        for _ in range(10):
                            rows.append(await echo(length, rtt / 2, rtt / 2))
                        stable[f"v{version}-{length}-{rtt}"] = rows
        async with asyncio.TaskGroup() as group:
            cases = [
                group.create_task(faults(c, inv, i, schedule["seed"]))
                for i in range(schedule["repeat"])
            ]
        results = [task.result() for task in cases]
        for rows in results:
            require(
                [s["id"] for s in rows] == list(range(1, len(rows) + 1)), "sequence gap"
            )
        return dict(
            stable=stable,
            faults=results,
            seed=schedule["seed"],
            status="blocked",
            summary=dict(
                coverage="Synthetic frame relay only. No packet loss or physical path.",
                stable_ms={
                    k: stats([s["elapsed_ms"] for s in v]) for k, v in stable.items()
                },
                fault_exchanges=[len(rows) for rows in results],
            ),
        )
