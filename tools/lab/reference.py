"""Only synthetic targets. The exported SDK runs in its own interpreter."""

import asyncio as aio
import json
import os
import pty
import select
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import asynccontextmanager
from pathlib import Path

import meshbus_remote.client as client
from export import REV
from gates import contracts, digest, require
from meshbus_remote import jobs, protocol, receipts, serial_session
from meshbus_remote.inventory import Interface
from meshbus_remote.server import Service

ROOT = Path(__file__).resolve().parents[2]
REF = Path(os.environ["REF"]).resolve()
REMOTE = REF / "scripts/remote"
HOST = "127.0.0.1"
clock = time.monotonic_ns


def pinned():
    require((REF / "revision").read_text() == REV, "wrong export")
    for name, module in sys.modules.copy().items():
        if name.startswith("meshbus_remote"):
            require(
                Path(module.__file__).resolve().is_relative_to(REMOTE / "src"),
                "wrong import",
            )


def suites(out):
    from meshbus.resources import code_files, provenance, resource_inputs

    package = REF / "scripts/meshbus"
    meta = provenance()
    require(
        meta["code_files"] == code_files(package / "src/meshbus")
        and meta["inputs"] == resource_inputs(package, Path(os.environ["PROTO"])),
        "stale UI resources",
    )

    def names(suite):
        for case in suite:
            if isinstance(case, unittest.TestSuite):
                yield from names(case)
            else:
                yield case.id()

    observed = []
    cases = []
    for directory, keyword, count in [
        (REMOTE / "tests", None, 151),
        (package / "tests/python", "remote", 4),
    ]:
        loader = unittest.TestLoader()
        loader.testNamePatterns = ["*remote*"] if keyword else None
        suite = loader.discover(
            str(directory), "test_ui_session.py" if keyword else "test*.py"
        )
        observed.extend(names(suite))
        with (out / f"{count}.log").open("w") as log:
            result = unittest.TextTestRunner(stream=log, verbosity=2).run(suite)
        require(
            result.wasSuccessful() and result.testsRun == count and not result.skipped,
            f"reference suite: inspect {count}.log",
        )
        cases.append(count)
        pinned()
    ledger = ROOT / "engineering/plans/active/rust-rewrite/legacy-cases.tsv"
    contracts(ledger.read_text().splitlines()[1:], observed)
    return cases


def vectors():
    interface = "probe-例😀"
    files = jobs.validate_files(
        [dict(format="bin", address=0, size=3, sha256=digest(b"abc"))], "probe"
    )
    tasks = []
    for packet in (
        {},
        {"cmsis_dap_limit_packets": False},
        {"cmsis_dap_limit_packets": True},
    ):
        options = jobs.target_options(dict(target="nrf54l", **packet), "probe")
        payload = dict(interface=interface, files=files, **options)
        tasks.append(
            dict(
                payload=payload,
                canonical=json.dumps(payload, sort_keys=True),
                fingerprint=jobs.task_fingerprint(interface, files, options),
            )
        )
    settings = serial_session.validate_settings(
        dict(baudrate=2400, parity="E", bytesize=8, stopbits=1, dtr=False, rts=False)
    )
    frames = [
        dict(op="list"),
        dict(event="ack", id="w1"),
        dict(op="configure", settings=settings, id="c1"),
        dict(
            event="error", code="instance_changed", message="service instance changed"
        ),
    ]
    uid = "00000000-0000-4000-8000-000000000001"
    instance = "00000000-0000-4000-8000-000000000002"
    item = Interface(
        "probe-fixture", "probe", "Fixture", "synthetic", "fixture", True
    ).public()
    with tempfile.TemporaryDirectory() as private:
        file = Path(private) / (uid + ".json")
        normalized = jobs.target_options(dict(target="nrf54l"), "probe")
        receipts.create_receipt(
            file,
            endpoint=("127.0.0.1", 48200),
            instance_id=instance,
            interface=item,
            controller="test",
            target="nrf54l",
            files=files,
            options=normalized,
        )
        receipts.record_state(file, "accepted")
        receipt = receipts.read_receipt(file)
        store = jobs.Jobs(Path(private), instance_id=instance)
        record = dict(
            id=uid,
            interface=item["id"],
            controller="test",
            state="running",
            created=1,
            started=2,
            files=files,
            options=normalized,
            fingerprint=jobs.task_fingerprint(item["id"], files, normalized),
        )
        store.save(record)
        summary = store.get(uid, summary_until_terminal=True)
        store.save(
            record | dict(state="succeeded", finished=3, exit_code=0, message="fixture")
        )
        terminal = store.get(uid, summary_until_terminal=True)
    return dict(
        interface=item,
        receipt=receipt,
        summary=summary,
        terminal=terminal,
        tasks=tasks,
        valid=[
            (len(data).to_bytes(4, "big") + data).hex()
            for f in frames
            for data in [json.dumps(f | {"v": 1}, separators=(",", ":")).encode()]
        ],
        invalid=["00000000", "00040001", "000000077b2276223a327d", "000000087b7d"],
    )


@asynccontextmanager
async def fixture(out, *, port=0):
    master, slave = pty.openpty()
    items = [
        Interface("serial-s", "serial", "PTY", os.ttyname(slave), "s", True),
        Interface("probe-p", "probe", "QEMU", "synthetic", "p", True),
    ]

    async def launch(spec, lock_fd, *, cwd):
        if spec["operation"] == "debug":
            args = [
                sys.executable,
                "-c",
                """
import subprocess,sys
p = subprocess.Popen(['qemu-system-arm','-M','lm3s6965evb','-display','none',
    '-serial','none','-qmp','stdio','-S','-gdb','tcp:127.0.0.1:'+sys.argv[1],
    '-kernel',sys.argv[2]],stdin=subprocess.PIPE,stdout=subprocess.PIPE)
import json
json.loads(p.stdout.readline())
for cmd in ('qmp_capabilities','query-status'):
    p.stdin.write(json.dumps(dict(execute=cmd)).encode()+bytes([10]))
    p.stdin.flush()
    if 'return' not in json.loads(p.stdout.readline()): sys.exit(1)
print('GDB_READY', flush=True)
p.wait()
""",
                str(spec["port"]),
                str(out / "step.elf"),
            ]
        else:
            args = [sys.executable, "-c", f"import time;time.sleep({service.delay})"]
        return await aio.create_subprocess_exec(
            *args, cwd=cwd, start_new_session=True, stdout=aio.subprocess.PIPE
        )

    service = Service(
        items,
        out / "state",
        scanner=lambda: (items, []),
        launcher=launch,
        lock_directory=out / "locks",
    )
    try:
        port = await service.start(HOST, port)
        yield client.Client(f"{HOST}:{port}", "lab"), master, service
    finally:
        await service.stop(force=True)
        os.close(master)
        os.close(slave)


async def controls(c, out, service):
    artifact = out / "zeros.bin"
    artifact.write_bytes(bytes(2**21))
    timings = []
    for i in range(10):
        row = {}
        for mode in ["loaded", "cold"] if i % 2 else ["cold", "loaded"]:
            start = clock()
            if mode == "cold":
                proc = await aio.create_subprocess_exec(
                    sys.executable,
                    str(REMOTE / "remote.py"),
                    "--endpoint",
                    f"{HOST}:{c.address[1]}",
                    "--json",
                    "list",
                    stdout=aio.subprocess.PIPE,
                )
                answer = json.loads((await proc.communicate())[0])
                require(proc.returncode == 0, "CLI list failed")
            else:
                answer = await c.request("list")
            require(
                answer["instance_id"] == service.instance_id
                and len(answer["interfaces"]) == 2,
                "inventory mismatch",
            )
            row[mode] = (clock() - start) / 1e6
        service.delay = i * 0.025
        start = clock()
        uid = await c.flash(
            "probe-p",
            "nrf54l",
            [(artifact, 0)],
            expected_instance_id=service.instance_id,
        )
        row["upload"] = (clock() - start) / 1e6
        result = await c.wait_job(uid, expected_instance_id=service.instance_id)
        row["poll"] = (time.time() - result["finished"]) * 1000
        require(
            result["state"] == "succeeded"
            and result["files"][0]["sha256"] == digest(artifact.read_bytes()),
            "synthetic job",
        )
        timings.append(row)
    artifact.unlink()
    return timings


async def echoes(c, master):
    r, w = await c.stream("serial", "serial-s", settings={})
    rows = []
    try:
        require(
            protocol.check(await protocol.receive(r))["state"] == "connected",
            "UART readiness",
        )
        for d in (0, 10, 40):
            for i in range(9):
                token = (i + 1).to_bytes(16, "big")
                start = clock()
                await aio.sleep(d / 2000)
                await protocol.send(w, op="write", data=protocol.encode(token), id=i)
                ack = protocol.check(await protocol.receive(r))
                require(ack["event"] == "ack" and ack["id"] == i, "wrong ACK")
                require(
                    select.select([master], [], [], 2)[0]
                    and os.read(master, 16) == token
                    and os.write(master, token) == 16,
                    "wrong PTY bytes",
                )
                data = protocol.decode(
                    protocol.check(await protocol.receive(r))["data"]
                )
                await aio.sleep(d / 2000)
                require(data == token, "wrong echo")
                rows.append(
                    dict(
                        mode="uart",
                        delay=d,
                        index=i,
                        start=start,
                        end=clock(),
                        waves=1,
                        value=int.from_bytes(data, "big"),
                    )
                )
    finally:
        await protocol.close(w)
    return rows


async def steps(c, out, mode, delay):
    r, w = await c.stream("debug", "probe-p", target="cortex_m")
    count = 0
    active = False

    async def bridge(local, peer):
        async def uplink():
            nonlocal count
            while data := await local.read(32768):
                count += data.count(b"$")
                if active and mode == "bridge":
                    await aio.sleep(delay / 2000)
                await protocol.send(w, op="write", data=protocol.encode(data))

        async def downlink():
            while True:
                frame = protocol.check(await protocol.receive(r))
                if active and mode == "bridge":
                    await aio.sleep(delay / 2000)
                peer.write(protocol.decode(frame["data"]))
                await peer.drain()

        tasks = [aio.create_task(f()) for f in (uplink, downlink)]
        try:
            await aio.wait(tasks, return_when=aio.FIRST_COMPLETED)
        finally:
            for task in tasks:
                task.cancel()
            await aio.gather(*tasks, return_exceptions=True)
            peer.close()
            await protocol.close(w)

    listener = await aio.start_server(bridge, HOST, 0)
    port = listener.sockets[0].getsockname()[1]
    gdb = await aio.create_subprocess_exec(
        "arm-zephyr-eabi-gdb",
        "-q",
        "-nx",
        str(out / "step.elf"),
        stdin=aio.subprocess.PIPE,
        stdout=aio.subprocess.PIPE,
        stderr=aio.subprocess.STDOUT,
    )

    async def command(line):
        gdb.stdin.write((line + "\n").encode())
        return await aio.wait_for(gdb.stdout.readuntil(b"(gdb) "), 10)

    async def step():
        await command("stepi")
        return int((await command('printf "%u\\n", $r0')).splitlines()[0])

    async def grouped(reader, writer):
        try:
            while await reader.read(1) == b"S":
                await aio.sleep(delay / 2000)
                value = await step()
                await aio.sleep(delay / 2000)
                writer.write(value.to_bytes(4, "big"))
                await writer.drain()
        finally:
            writer.close()

    control = await aio.start_server(grouped, HOST, 0)
    cr, cw = await aio.open_connection(HOST, control.sockets[0].getsockname()[1])
    control.close()
    rows = []
    try:
        await aio.wait_for(gdb.stdout.readuntil(b"(gdb) "), 10)
        await command("set pagination off")
        await command("set confirm off")
        result = await command(f"target remote {HOST}:{port}")
        require(b"start" in result, repr(result))
        active = True
        for i in range(9):
            before = count
            start = clock()
            if mode == "grouped":
                cw.write(b"S")
                value = int.from_bytes(await aio.wait_for(cr.readexactly(4), 10), "big")
            else:
                value = await step()
            rows.append(
                dict(
                    mode=mode,
                    delay=delay,
                    index=i,
                    start=start,
                    end=clock(),
                    value=value,
                    requests=count - before,
                    waves=1 if mode == "grouped" else count - before,
                )
            )
    finally:
        active = False
        cw.close()
        await control.wait_closed()
        listener.close()
        if gdb.returncode is None:
            gdb.stdin.write(b"quit\n")
            try:
                await aio.wait_for(gdb.wait(), 3)
            except TimeoutError:
                gdb.kill()
                await gdb.wait()
        await aio.wait_for(listener.wait_closed(), 3)
        await protocol.close(w)
    return rows


async def run(out):
    pinned()
    subprocess.run(
        [
            "arm-zephyr-eabi-gcc",
            "-mthumb",
            "-mcpu=cortex-m3",
            "-nostdlib",
            "-T",
            ROOT / "tests/fixtures/step.ld",
            "-Wl,-e,start",
            "-g",
            ROOT / "tests/fixtures/step.S",
            "-o",
            out / "step.elf",
        ],
        check=True,
    )
    async with fixture(out) as (c, master, service):
        timings = await controls(c, out, service)
        rows = await echoes(c, master)
        for d in (0, 10, 40):
            for mode in ("bridge", "grouped"):
                rows.extend(await steps(c, out, mode, d))
                async with aio.timeout(5):
                    while service.leases:
                        await aio.sleep(0.01)
    return dict(samples=rows, cold=timings[0], controls=timings[1:])
