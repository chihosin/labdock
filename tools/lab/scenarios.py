"""Development-only probes. No external listener, equipment or credentials."""

import asyncio
import json
import platform
import signal
import struct
import subprocess
import time
from contextlib import asynccontextmanager

from gates import require, stats

clock = time.monotonic_ns
CHUNK = 49152


@asynccontextmanager
async def server(binary, out, jobs=False):
    from meshbus_remote.client import Client

    args = [str(binary), "serve", "--bind", "127.0.0.1:0", "--fixture-only", "--no-tui"]
    if jobs:
        args.extend(["--fixture-jobs", str(out / "staging")])
    if platform.system() == "Darwin":
        args = [
            "/usr/bin/sandbox-exec",
            "-p",
            '(version 1)(allow default)(deny iokit-open)(deny file-read* file-write* (regex #"^/dev/(cu|tty|hidraw|bus/usb)"))',
            *args,
        ]
    start = clock()
    env = {"PATH": "", "HOME": str(out)}
    proc = await asyncio.create_subprocess_exec(
        *args, stdout=subprocess.PIPE, cwd=out, env=env
    )
    try:
        ready = json.loads(await asyncio.wait_for(proc.stdout.readline(), 2))
        elapsed = (clock() - start) / 1e6
        require(
            ready["fixture_only"] is True
            and ready["endpoint"].startswith("127.0.0.1:"),
            "unsafe endpoint",
        )
        c = Client(ready["endpoint"], "driver")
        inv = await c.request("list")
        require(
            inv["instance_id"] == ready["instance_id"] and inv["open_attempts"] == 0,
            "wrong service",
        )
        yield c, inv, elapsed
    finally:
        if proc.returncode is None:
            proc.send_signal(signal.SIGINT)
        try:
            require(await asyncio.wait_for(proc.wait(), 4) == 0, "service exit")
        except TimeoutError:
            proc.kill()
            await proc.wait()
            raise


async def startup(binary, out):
    async with server(binary, out) as (client, inv, ready):
        samples = {"list": [], "version": []}
        for i in range(101):
            for key in ["list", "version"] if i % 2 else ["version", "list"]:
                args = (
                    ["--version"]
                    if key == "version"
                    else ["--endpoint", "%s:%s" % client.address, "--json", "list"]
                )
                start = clock()
                proc = await asyncio.create_subprocess_exec(
                    binary,
                    *args,
                    env={"PATH": "", "HOME": str(out)},
                    cwd=out,
                    stdout=subprocess.PIPE,
                )
                data, _ = await asyncio.wait_for(proc.communicate(), 3)
                ms = (clock() - start) / 1e6
                require(proc.returncode == 0, "launch error")
                if key == "list":
                    require(
                        json.loads(data)["instance_id"] == inv["instance_id"],
                        "wrong instance",
                    )
                else:
                    require(data.startswith(b"labdock "), "version")
                samples[key].append(ms)
        case = out / "catalog.json"
        case.write_text(
            json.dumps(dict(case="B01", profile="S", run=out.name, fixture="catalog"))
        )
        catalog = json.loads(
            subprocess.check_output(
                [binary, "lab", "run", "--case-file", case, "--out", out / "catalog"],
                timeout=10,
            )
        )
        targets = catalog["catalog"]["targets"]
        require(
            [t["name"] for t in targets]
            == ["nRF54L15", "esp32c3", "esp32c6", "esp32s3"],
            "catalog",
        )
        require(
            [core["access"]["Xtensa"]["jtag_tap"] for core in targets[-1]["cores"]]
            == [0, 1],
            "S3 taps",
        )
        return dict(
            samples=samples,
            catalog=catalog,
            summary={
                "ready_ms": ready,
                **{k: stats(v[1:]) for k, v in samples.items()},
            },
        )


async def inventory(binary, out):
    from meshbus_remote.protocol import close, receive, send

    async with server(binary, out) as (c, inv, _):
        require(len(inv["interfaces"]) == 32, "fixture count")
        times = []
        for i in range(10000):
            result = await c.request("list")
            require(result["interfaces"] == inv["interfaces"], "unstable inventory")
            times.append(result["inventory_us"] / 1000)

        async def claim(i):
            r, w = await c.connect()
            try:
                await send(
                    w, op="serial", controller=f"client-{i}", interface="serial-00"
                )
                reply = await receive(r)
                if reply["event"] == "ready":
                    require((await receive(r))["state"] == "connected", "no connection")
                    return w
                require(reply["code"] == "busy", "unexpected claim result")
            except BaseException:
                await close(w)
                raise
            await close(w)

        for _ in range(125):
            owners = [
                w for w in await asyncio.gather(*(claim(i) for i in range(8))) if w
            ]
            require(len(owners) == 1, "contested ownership")
            await close(owners[0])
            async with asyncio.timeout(2):
                while any(
                    row["controller"] for row in (await c.request("list"))["interfaces"]
                ):
                    await asyncio.sleep(0.001)
        result = stats(times)
        require(result["p95"] <= 5 and result["p99"] <= 15, "inventory latency")
        return dict(
            inventory_ms=times, summary=dict(requests=result, attempts=1000, owners=125)
        )


async def duplex(c, inv, mode):
    from fixture_wire import receive, send

    require({"fixture_raw", "v2_echo"} <= set(inv["features"]), "missing feature")
    r, w = await c.connect()
    await send(
        w,
        op="upgrade",
        expected_instance_id=inv["instance_id"],
        version=2,
        purpose=mode,
    )
    reply = await receive(r)
    require(
        reply["event"] == "upgraded"
        and reply["instance_id"] == inv["instance_id"]
        and reply["purpose"] == mode
        and reply["version"] == 2,
        "upgrade",
    )
    return r, w


def blocks(index, size):
    payload = index.to_bytes(8, "big") + bytes(range(256)) * 192
    return payload[:size]


async def transfer(c, inv, mode, seconds):
    from meshbus_remote.protocol import close

    r, w = await duplex(c, inv, mode)
    raw = mode == "raw"
    length = 16 << 20
    full, remainder = divmod(length, CHUNK)
    payloads = [blocks(i, CHUNK) for i in range(full)] + [blocks(full, remainder)]
    packets = []
    for payload in payloads:
        head = struct.pack(">IB3xQ", 12 + len(payload), 1, 0)
        packets.append(bytearray(payload if raw else head + payload))
    count = 0
    seq = 0
    start = clock()
    try:
        while True:
            for packet in packets:
                seq += 1
                struct.pack_into(">Q", packet, 0 if raw else 16, seq)
                if not raw:
                    struct.pack_into(">Q", packet, 8, seq)

            async def transmit():
                for packet in packets:
                    w.write(packet)
                    await w.drain()

            async def verify():
                for packet in packets:
                    require(
                        await r.readexactly(len(packet)) == packet,
                        "incorrect receiver bytes",
                    )

            async with asyncio.TaskGroup() as tasks:
                tasks.create_task(transmit())
                tasks.create_task(verify())
            count += length
            elapsed = (clock() - start) / 1e9
            if elapsed >= seconds:
                break
    finally:
        await close(w)
    return dict(
        seconds=elapsed,
        bytes=count,
        wire_each_way=count + (0 if raw else 16 * seq),
        bytes_per_second=count / elapsed,
    )


async def transport(binary, out, seconds):
    async with server(binary, out) as (c, inv, _):
        pairs = []
        for mode in ["raw", "echo"]:
            await transfer(c, inv, mode, 10 if seconds else 0)
        for i in range(5):
            row = {}
            for mode in ["raw", "echo"] if i % 2 else ["echo", "raw"]:
                row[mode] = await transfer(c, inv, mode, seconds)
                with (out / "windows.jsonl").open("a") as f:
                    print(json.dumps({mode: row[mode]}), file=f)
            row["ratio"] = (
                row["echo"]["bytes_per_second"] / row["raw"]["bytes_per_second"]
            )
            pairs.append(row)
        return dict(
            pairs=pairs,
            summary=dict(
                window_s=seconds,
                ratio=stats([p["ratio"] for p in pairs]),
                overhead=16 / (CHUNK + 16),
            ),
        )


def run(case, binary, out, seconds=0):
    import reference

    reference.pinned()
    import images
    import workload

    scenarios = {
        "B01A": images.images,
        "B04": workload.uart,
        "B11": workload.mixed,
        "B01": startup,
        "B02": inventory,
        "B03": transport,
        "B06": native,
        "B09": uploads,
    }
    if case not in scenarios:
        raise FileNotFoundError("scenario unavailable")

    async def execute():
        async with asyncio.timeout(900 if seconds else 120):
            if case in ("B04", "B11"):
                return await scenarios[case](binary, out, seconds or 5)
            if case == "B03":
                return await transport(binary, out, seconds)
            return await scenarios[case](binary, out)

    result = asyncio.run(execute())
    result["status"] = "blocked"
    result["summary"]["coverage"] = "Local subset only. See local.md for missing rows."
    if case == "B03" and seconds and result["summary"]["ratio"]["min"] < 0.8:
        result["status"] = "fail"
    if case == "B06" and result["summary"]["added_median_ms"] > 60:
        result["status"] = "fail"
    return result


async def native(binary, out):
    from meshbus_remote.protocol import close, receive, send

    async with server(binary, out) as (c, inventory, _):
        require("fixture_debug" in inventory["features"], "missing native fixture")
        samples = []
        for delay in (0, 40):
            r, w = await c.connect()
            try:
                await send(
                    w,
                    op="upgrade",
                    version=2,
                    controller="lab",
                    interface="probe-fixture",
                    target="fixture-arm",
                    purpose="fixture_debug",
                    expected_instance_id=inventory["instance_id"],
                )
                ready = await receive(r)
                require(
                    ready["event"] == "upgraded"
                    and ready["instance_id"] == inventory["instance_id"],
                    "wrong session",
                )
                stop = ready["stop"]
                for i in range(1, 1021):
                    cmd = dict(
                        session=ready["session"],
                        stop=stop,
                        op="step",
                        core=0,
                        address=0x20000000,
                        length=256,
                    )
                    body = json.dumps(cmd).encode()
                    req = struct.pack(">IB3xQ", 12 + len(body), 4, i) + body
                    start = clock()
                    if delay:
                        await asyncio.sleep(delay / 2000)
                    w.write(req)
                    await w.drain()
                    size, tag, op = struct.unpack(">IIQ", await r.readexactly(16))
                    require(
                        tag == 5 << 24 and op == i and 12 < size <= 16396, "correlation"
                    )
                    reply = json.loads(await r.readexactly(size - 12))
                    if delay:
                        await asyncio.sleep(delay / 2000)
                    require(
                        reply["session"] == ready["session"]
                        and reply["stop"] == stop + 1
                        and reply["pc"] == 8 + 2 * i
                        and reply["reason"] == "step"
                        and reply["core"] == 0
                        and reply["registers"] == [i]
                        and bytes.fromhex(reply["memory"]) == bytes(range(256)),
                        "step mismatch",
                    )
                    samples.append(
                        dict(
                            delay=delay,
                            op=i,
                            warmup=i <= 20,
                            pc=reply["pc"],
                            elapsed_ms=(clock() - start) / 1e6,
                            backend_ns=reply["backend_ns"],
                        )
                    )
                    stop = reply["stop"]
            finally:
                await close(w)
            async with asyncio.timeout(2):
                while any(
                    row["controller"] for row in (await c.request("list"))["interfaces"]
                ):
                    await asyncio.sleep(0.001)
        summary = {
            str(d): stats(
                [
                    s["elapsed_ms"]
                    for s in samples
                    if s["delay"] == d and not s["warmup"]
                ]
            )
            for d in (0, 40)
        }
        summary["added_median_ms"] = summary["40"]["p50"] - summary["0"]["p50"]
        return dict(samples=samples, summary=summary)


async def uploads(binary, out):
    import hashlib
    import uuid

    from meshbus_remote.receipts import read_receipt

    async with server(binary, out, jobs=True) as (c, inv, _):
        require("fixture_upload" in inv["features"], "fixture upload disabled")
        sizes = [1 << 18, 2 << 20, 16 << 20, 128 << 20]
        samples = []
        for mode in ("v1", "v2"):
            for size in sizes:
                path = out / "input.bin"
                with path.open("wb") as f:
                    for i in range(size // 65536):
                        f.write(i.to_bytes(8, "big") + bytes(65528))
                with path.open("rb") as f:
                    expected = hashlib.file_digest(f, "sha256").hexdigest()
                uid = str(uuid.uuid4())
                start = clock()
                if mode == "v1":
                    await c.flash(
                        "probe-fixture",
                        "nrf54l",
                        [(path, 4096)],
                        task_id=uid,
                        expected_instance_id=inv["instance_id"],
                    )
                else:
                    proc = await asyncio.create_subprocess_exec(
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
                        f"{path}@4096",
                        stdout=subprocess.PIPE,
                    )
                    data = (await proc.communicate())[0]
                    require(
                        proc.returncode == 0 and json.loads(data)["task_id"] == uid,
                        "failed upload",
                    )
                    receipt = read_receipt(out / "receipts" / f"{uid}.json")
                    require(
                        receipt["state"] == "accepted"
                        and receipt["instance_id"] == inv["instance_id"],
                        "receipt",
                    )
                accepted = clock()
                result = await c.request(
                    "job",
                    task_id=uid,
                    expected_instance_id=inv["instance_id"],
                    wait_ms=5000,
                )
                task = result["task"]
                require(
                    result["instance_id"] == inv["instance_id"]
                    and task["id"] == uid
                    and task["fixture_only"]
                    and task["state"] == "succeeded"
                    and task["files"][0]["size"] == size
                    and task["files"][0]["sha256"] == expected,
                    "unverified file",
                )
                samples.append(
                    dict(
                        protocol=mode,
                        size=size,
                        sha256=expected,
                        submit_ms=(accepted - start) / 1e6,
                        terminal_ms=(clock() - start) / 1e6,
                    )
                )
                path.unlink()
        pairs = await paired_uploads(c, inv["instance_id"])
        phases = await completions(c, inv["instance_id"])
        latest = await c.request("list")
        require(
            latest["fixture_starts"] == 120 and latest["fixture_waiters"] == 0,
            "unexpected launch count",
        )
        require(not list((out / "staging").iterdir()), "leaked staging")
        return dict(
            samples=samples,
            phases=phases,
            pairs=pairs,
            summary=dict(
                starts=120,
                paired_bytes_per_second={
                    mode: stats(
                        [
                            p["bytes_per_second"]
                            for p in pairs
                            if not p["warmup"] and p["protocol"] == mode
                        ]
                    )
                    for mode in ["v1", "v2"]
                },
                sizes=sizes,
                protocols=["v1", "v2"],
                commit_to_observation_ms=stats(
                    [p["commit_to_observation_ms"] for p in phases]
                ),
            ),
        )


async def completions(c, instance):
    import hashlib
    import uuid

    from meshbus_remote.protocol import close, encode, receive, send

    records = []
    for i in range(100):
        data = i.to_bytes(16, "big")
        sha = hashlib.sha256(data).hexdigest()
        uid = str(uuid.uuid4())
        fields = dict(task_id=uid, expected_instance_id=instance)
        r, w = await c.connect()
        try:
            await send(
                w,
                op="flash",
                interface="probe-fixture",
                controller="phases",
                target="nrf54l",
                files=[dict(format="bin", address=4096, sha256=sha, size=len(data))],
                **fields,
            )
            require((await receive(r))["event"] == "upload", "admission")
            await send(w, op="chunk", index=0, data=encode(data))
            async with asyncio.TaskGroup() as group:
                poll = group.create_task(c.request("job", wait_ms=5000, **fields))
                async with asyncio.timeout(1):
                    while (await c.request("list"))["fixture_waiters"] != 1:
                        await asyncio.sleep(0.001)
                phase_ms = 2.5 * ((i * 37) % 100)
                await asyncio.sleep(phase_ms / 1000)
                require(not poll.done(), "early reply")
                start = clock()
                await send(w, op="commit")
                response = await poll
                elapsed = (clock() - start) / 1e6
                require((await receive(r))["event"] == "accepted", "not accepted")
                task = response["task"]
                require(
                    response["instance_id"] == instance
                    and task["id"] == uid
                    and task["files"][0]["sha256"] == sha
                    and task["state"] == "succeeded",
                    "terminal mismatch",
                )
                records.append(
                    dict(index=i, phase_ms=phase_ms, commit_to_observation_ms=elapsed)
                )
        finally:
            await close(w)
    return records


async def paired_uploads(c, instance):
    import hashlib
    import uuid

    from meshbus_remote.protocol import close, encode, receive, send

    size = 16 << 20
    chunks = [blocks(i, min(CHUNK, size - i)) for i in range(0, size, CHUNK)]
    digest = hashlib.sha256()
    for b in chunks:
        digest.update(b)
    sha = digest.hexdigest()

    def v1(**msg):
        body = json.dumps(dict(**msg, v=1), separators=(",", ":")).encode()
        return struct.pack(">I", len(body)) + body

    packets = {
        "v1": [v1(op="chunk", index=0, data=encode(b)) for b in chunks]
        + [v1(op="commit")],
        "v2": [
            struct.pack(">IB3xQHQ", len(b) + 22, 7, 1, 0, i * CHUNK) + b
            for i, b in enumerate(chunks)
        ]
        + [struct.pack(">IB3xQ", 12, 8, 1)],
    }
    samples = []
    for i in range(6):
        for mode in ("v2", "v1") if i % 2 else ("v1", "v2"):
            uid = str(uuid.uuid4())
            key = dict(task_id=uid, expected_instance_id=instance)
            op = (
                dict(op="flash")
                if mode == "v1"
                else dict(op="upgrade", purpose="fixture_upload", version=2)
            )
            r, w = await c.connect()
            try:
                await send(
                    w,
                    controller="paired",
                    interface="probe-fixture",
                    target="nrf54l",
                    files=[dict(format="bin", address=4096, sha256=sha, size=size)],
                    **op,
                    **key,
                )
                ready = await receive(r)
                require(
                    ready["task_id"] == uid
                    and ready["instance_id"] == instance
                    and ready["event"] == ("upload" if mode == "v1" else "upgraded"),
                    "wrong admission",
                )
                start = clock()
                for packet in packets[mode]:
                    w.write(packet)
                    await w.drain()
                if mode == "v1":
                    result = await receive(r)
                else:
                    length, kind, corr = struct.unpack(">IIQ", await r.readexactly(16))
                    require(
                        kind == 9 << 24 and corr == 1 and 12 < length <= CHUNK + 12,
                        "bad acceptance",
                    )
                    result = json.loads(await r.readexactly(length - 12))
                elapsed = (clock() - start) / 1e9
                require(
                    result["event"] == "accepted"
                    and result["task_id"] == uid
                    and result["instance_id"] == instance,
                    "wrong acceptance",
                )
                task = (await c.request("job", **key, wait_ms=5000))["task"]
                require(
                    task["state"] == "succeeded"
                    and task["id"] == uid
                    and task["files"][0]["sha256"] == sha,
                    "readback",
                )
                samples.append(
                    dict(
                        protocol=mode,
                        warmup=i == 0,
                        pair=i,
                        size=size,
                        seconds=elapsed,
                        wire_bytes=sum(map(len, packets[mode])),
                        sha256=sha,
                        bytes_per_second=size / elapsed,
                    )
                )
            finally:
                await close(w)
    return samples
