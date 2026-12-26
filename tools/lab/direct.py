"""Private, bounded Tailscale diagnostic for the B03 echo-only listener."""

import argparse
import asyncio
import ipaddress
import json
import os
import re
import stat
import struct
import subprocess
import time
from contextlib import asynccontextmanager, suppress

from gates import require, stats


def route(text):
    tail = re.search(r" via (\[[a-fA-F0-9:]+\]|[0-9.]+):[0-9]+ in ", text)
    if tail and "relay" not in text.lower() and "derp" not in text.lower():
        ipaddress.ip_address(tail[1].strip("[]"))
        return "direct"
    return "other"


def packet(seq, size, framed):
    data = (
        seq.to_bytes(8, "big") + (bytes(range(256)) * ((size + 255) // 256))[: size - 8]
    )
    return (struct.pack(">IB3xQ", 12 + size, 1, seq) if framed else b"") + data


def path(host):
    started = time.monotonic()
    ping = subprocess.check_output(
        ["tailscale", "ping", "--c=1", "--timeout=3s", host],
        timeout=6,
        text=True,
        stderr=subprocess.PIPE,
    )
    status = json.loads(
        subprocess.check_output(
            ["tailscale", "status", "--json"], timeout=6, stderr=subprocess.PIPE
        )
    )
    (peer,) = [p for p in status["Peer"].values() if host in p.get("TailscaleIPs", [])]
    require(
        peer.get("CurAddr") and not peer.get("PeerRelay") and route(ping) == "direct",
        "not a confirmed direct path",
    )
    return dict(time=started, kind="direct")


def schedule():
    for i in range(6):
        order = (True, False) if i % 2 else (False, True)
        chunks = (12 << 10, 48 << 10) if i in (1, 2, 5) else (48 << 10, 12 << 10)
        yield order, chunks


async def transfer(r, w, framed, seq, chunk, amount):
    packets = [
        packet(seq + i, min(chunk, amount - x), framed)
        for i, x in enumerate(range(0, amount, chunk))
    ]

    async def send():
        for data in packets:
            w.write(data)
            await w.drain()

    async def verify():
        for data in packets:
            require(await r.readexactly(len(data)) == data, "incorrect payload")

    t = time.monotonic_ns()
    async with asyncio.timeout(8):
        tasks = [asyncio.create_task(op()) for op in (send, verify)]
        try:
            await asyncio.gather(*tasks)
        finally:
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
    elapsed = (time.monotonic_ns() - t) / 1e9
    return dict(
        elapsed_s=elapsed,
        verified_bytes=amount,
        wire_bytes=sum(map(len, packets)),
        mbps=amount * 8 / elapsed / 1e6,
    ), seq + len(packets)


def endpoint(case):
    host, port = case["bind"].split(":")
    network = ipaddress.ip_network("100.64.0.0/10")
    require(
        case["case"] == "B03"
        and case["profile"] == "D"
        and case["fixture"] == "direct-echo"
        and ipaddress.ip_address(host) in network
        and ipaddress.ip_address(case["peer"]) in network
        and case["peer"] != host
        and re.fullmatch(r"[0-9a-f]{64}", case["ticket"])
        and 49152 <= int(port) <= 65535,
        "invalid endpoint",
    )
    return host, int(port)


async def run(case, *, mode="smoke", record):
    require(mode in ("smoke", "cold", "warm"), "unknown mode")
    smoke = mode == "smoke"
    warm = mode == "warm"
    host, port = endpoint(case)
    routes = []

    def sample(force=False):
        if force or not routes or time.monotonic() - routes[-1]["time"] >= 18:
            routes.append(path(host))
            record("path", kind="direct")

    @asynccontextmanager
    async def connect(framed):
        r, w = await asyncio.wait_for(
            asyncio.open_connection(host, port, local_addr=(case["peer"], 0)), 4
        )
        try:
            async with asyncio.timeout(4):
                msg = dict(
                    v=1,
                    op="upgrade",
                    purpose="echo" if framed else "raw",
                    version=2,
                    ticket=case["ticket"],
                )
                data = json.dumps(msg).encode()
                w.write(struct.pack(">I", len(data)) + data)
                await w.drain()
                n = int.from_bytes(await r.readexactly(4), "big")
                require(0 < n < 1024, "invalid response size")
                ack = json.loads(await r.readexactly(n))
                require(
                    ack
                    == dict(v=1, event="upgraded", version=2, purpose=msg["purpose"]),
                    "invalid echo peer",
                )
            yield r, w
        except BaseException:
            w.transport.abort()
            raise
        finally:
            w.close()
            with suppress(ConnectionError, TimeoutError):
                await asyncio.wait_for(w.wait_closed(), 2)

    async def close(r, w, seq, framed):
        if framed:
            end = struct.pack(">IB3xQ", 12, 3, seq)
            w.write(end)
            await w.drain()
            require(await r.readexactly(16) == end, "close ack")

    sample()
    start = time.monotonic()
    latency = {}
    sizes = [16] * 12 if smoke else ([] if warm else [16, 4096])
    count = 1 if smoke else 1020
    for size in sizes:
        async with connect(True) as (r, w):
            times = []
            for i in range(1, count + 1):
                sample()
                message = packet(i, size, True)
                t = time.monotonic_ns()
                w.write(message)
                await w.drain()
                require(await r.readexactly(len(message)) == message, "echo mismatch")
                times.append((time.monotonic_ns() - t) / 1e6)
            await close(r, w, count + 1, True)
        latency.setdefault(str(size), []).extend(times)
        record("latency", size=size, latency_ms=times)

    pairs = []
    warmups = []
    for index, (order, chunks) in enumerate(() if smoke else schedule()):
        if not warm:
            if index == 5:
                break
            chunks = (49152,)
        rows = {
            chunk: dict(chunk=chunk, pair=index, first="v2" if order[0] else "raw")
            for chunk in chunks
        }
        for framed in order:
            sample()
            async with connect(framed) as (r, w):
                seq = 1
                protocol = "v2" if framed else "raw"
                if warm:
                    observation, seq = await transfer(
                        r, w, framed, seq, 49152, 512 << 10
                    )
                    warmups.append(dict(pair=index, mode=protocol, **observation))
                    record("warmup", **warmups[-1])
                for chunk in chunks:
                    sample()
                    rows[chunk][protocol], seq = await transfer(
                        r, w, framed, seq, chunk, (1536 if warm else 1024) << 10
                    )
                    record(
                        "transfer",
                        pair=index,
                        mode=protocol,
                        chunk=chunk,
                        **rows[chunk][protocol],
                    )
                await close(r, w, seq, framed)
        for row in rows.values():
            row["ratio"] = row["v2"]["mbps"] / row["raw"]["mbps"]
            pairs.append(row)
    duration = time.monotonic() - start
    sample(True)
    require(
        all(0 < b["time"] - a["time"] <= 30 for a, b in zip(routes, routes[1:])),
        "route sampling gap",
    )
    for row in routes:
        row["time"] -= start
    summary = {k: stats(v if smoke else v[20:]) for k, v in latency.items()}
    for size in sorted({row["chunk"] for row in pairs}):
        rows = [row for row in pairs if row["chunk"] == size]
        summary[f"chunk_{size}"] = dict(
            raw_mbps=stats([r["raw"]["mbps"] for r in rows]),
            v2_mbps=stats([r["v2"]["mbps"] for r in rows]),
            ratio=stats([r["ratio"] for r in rows]),
        )
    return dict(
        case="B03",
        profile="D",
        run=case["run"],
        digest=case["digest"],
        route=routes,
        mode=mode,
        duration_s=duration,
        status="blocked",
        reason="router diagnostic with short transfer windows",
        latency_ms=latency,
        pairs=pairs,
        warmups=warmups,
        summary=summary,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case-file", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--mode", choices=["smoke", "cold", "warm"], default="smoke")
    args = parser.parse_args()
    with os.fdopen(
        os.open(args.case_file, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    ) as src:
        st = os.fstat(src.fileno())
        require(
            stat.S_ISREG(st.st_mode)
            and st.st_uid == os.getuid()
            and not st.st_mode & 0o077
            and st.st_size <= 4096,
            "expected private case",
        )
        case = json.load(src)
    endpoint(case)

    asyncio.run(measure(case, args.out, mode=args.mode))


def create(path):
    return os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w")


async def measure(case, out, *, mode):
    if os.path.lexists(out):
        raise FileExistsError(out)
    with create(f"{out}.jsonl") as log:

        def record(event, **fields):
            row = dict(
                event=event,
                utc_ns=time.time_ns(),
                monotonic_ns=time.monotonic_ns(),
                **fields,
            )
            log.write(json.dumps(row) + "\n")
            log.flush()

        record("begin", run=case["run"], digest=case["digest"], mode=mode)
        try:
            async with asyncio.timeout(110):
                result = await run(case, mode=mode, record=record)
            with create(out) as f:
                json.dump(result, f)
        except BaseException as exc:
            record("failed", reason=type(exc).__name__)
            raise
        record("completed", status=result["status"])
        return result


if __name__ == "__main__":
    main()
