"""Functional serial checks for an isolated R2 and provisioned C6 pair."""

import base64
import binascii
import json
import os
import select
import socket
import subprocess
import time
import uuid
from pathlib import Path

from c6 import block
from gates import require


def smp(seq):
    token = uuid.uuid4().hex[:16].encode()
    body = bytes([8, 0, 0, 20, 0, 0, seq, 0, 161, 97, 100, 112]) + token
    crc = binascii.crc_hqx(body, 0).to_bytes(2, "big")
    return b"\x06\t" + base64.b64encode(b"\0\x1e" + body + crc) + b"\n", token


def check_reply(data, seq, token):
    lines = data.partition(b"\x06\t")[2].splitlines()
    require(lines and lines[0], "missing SMP reply")
    frame = base64.b64decode(lines[0], validate=True)
    require(
        len(frame) in (32, 33)
        and frame[:10]
        == bytes([0, len(frame) - 2, 9, 0, 0, len(frame) - 12, 0, 0, seq, 0])
        and frame[10:-2] in (b"\xa1arp" + token, b"\xbfarp" + token + b"\xff")
        and binascii.crc_hqx(frame[2:], 0) == 0,
        "invalid target reply",
    )


def execute(binary, address, selected, count):
    cli = [Path(binary).resolve(), "--endpoint", address, "--json"]

    def inventory():
        result = json.loads(subprocess.check_output([*cli, "list"], timeout=5))
        require(result["fixture_only"] is False, "fixture listener")
        rows = {i["id"]: i for i in result["interfaces"]}
        require(set(rows) == set(selected.values()), "publication changed")
        return rows

    def released(device):
        for _ in range(20):
            if inventory()[device]["operation"] is None:
                return
            time.sleep(0.1)
        raise RuntimeError("lease retained")

    require(all(i["state"] == "online" for i in inventory().values()), "offline")
    for name, device in selected.items():
        for seq, pty in enumerate((False, True), 1):
            args = [*cli, "bridge", "serial", device]
            if pty:
                args.append("--pty")
            with subprocess.Popen(args, stdout=subprocess.PIPE) as child:
                try:
                    require(
                        select.select([child.stdout], [], [], 6)[0], "bridge timeout"
                    )
                    ready = json.loads(child.stdout.readline())
                    require(
                        inventory()[device]["operation"] == "serial", "missing lease"
                    )
                    second = subprocess.run(
                        [*cli, "serial", device, "--duration", "0.1"],
                        check=False,
                        capture_output=True,
                        timeout=5,
                    )
                    require(
                        second.returncode and b"busy" in second.stderr, "contention"
                    )
                    if pty:
                        fd = os.open(ready["path"], os.O_RDWR | os.O_NOCTTY)
                        channel = os.fdopen(fd, "r+b", buffering=0)
                    else:
                        channel = socket.create_connection(
                            ("127.0.0.1", ready["port"]), 3
                        )
                    with channel:
                        if name == "r2":
                            payload, token = smp(seq)
                        else:
                            payload = block(count)
                        print(name, "pty" if pty else "tcp", "submit", flush=True)
                        if pty:
                            require(
                                channel.write(payload) == len(payload), "short write"
                            )
                        else:
                            channel.sendall(payload)
                        data = b""
                        while len(data) < 4096:
                            require(select.select([channel], [], [], 4)[0], "no reply")
                            chunk = channel.read(512) if pty else channel.recv(512)
                            require(chunk, "lost channel")
                            data += chunk
                            if name == "r2":
                                if (
                                    b"\x06\t" in data
                                    and b"\n" in data.split(b"\x06\t", 1)[1]
                                ):
                                    check_reply(data, seq, token)
                                    break
                            elif len(data) >= len(payload):
                                require(data == payload, "wrong C6 reply")
                                count += 1
                                break
                        else:
                            raise ValueError("invalid reply")
                        print(name, "verified", flush=True)
                finally:
                    if child.poll() is None:
                        child.terminate()
                    child.wait(4)
            released(device)
    return count


def console_echo(cli, device, seq):
    data, token = smp(seq)
    output = subprocess.check_output(
        [
            *cli,
            "serial",
            device,
            "--duration",
            "1",
            "--command",
            data[:-1].decode("ascii"),
        ],
        timeout=8,
    )
    messages = list(map(json.loads, output.splitlines()))
    require(
        sum(m.get("event") == "ack" and m["id"] == "command" for m in messages) == 1,
        "missing command ACK",
    )
    reply = b"".join(
        base64.b64decode(m["data"], validate=True)
        for m in messages
        if m["event"] == "data"
    )
    check_reply(reply, seq, token)


def debug_window(binary, address, ids, grants, evidence):
    cli = [Path(binary).resolve(), "--endpoint", address, "--json"]

    def inventory():
        result = json.loads(subprocess.check_output([*cli, "list"], timeout=5))
        require(result["fixture_only"] is False, "unexpected fixture")
        return result["interfaces"]

    console_echo(cli, ids["r2"], 3)
    for name, target, action in (
        ("r2", "nrf54l15", "inspect"),
        ("c6", "esp32c6", "step"),
    ):
        board = ids[name]
        grant = grants[board]["grant"]
        [probe] = [i for i in inventory() if i.get("grant") == grant]
        require(probe["board"] == board and probe["target"] == target, "wrong binding")
        args = [*cli, "debug", probe["id"], "--target", target, "--once", action]
        print(name, action, "submitting once", flush=True)
        (evidence / (name + ".submitted")).touch(exist_ok=False)
        data = subprocess.check_output(args, timeout=40)
        (evidence / (name + ".json")).write_bytes(data)
        record = json.loads(data)
        require(record["released"] is True and record["grant"] == grant, "no release")
        obs = record["data"]
        if name == "r2":
            require(
                obs["part"] == 0x54B15
                and obs["cpuid"] == 0x411FD210
                and obs["running"]
                and not obs["system_reset"]
                and obs["watch_before"] == obs["watch_after"]
                and obs["power_released"]
                and obs["disconnected"],
                "R2 state",
            )
            console_echo(cli, ids["r2"], 4)
        else:
            step = obs["operation"]["step"]
            require(
                step["pc"] == [0x42002D48, 0x42002D4C]
                and step["cause"] == 4
                and step["a0"][1] == (step["a0"][0] + 1) % 2**32
                and len(step["ram"]) == 64
                and obs["exit"]["errors"] == 0,
                "C6 step state",
            )
        require(
            all(i.get("grant") != grant for i in inventory()), "grant still published"
        )
        print(name, "exit verified", flush=True)


async def follow_gap(binary, address, device, instance):
    """Forward list and monitor handshakes. Cut one TCP stream after connected."""
    import asyncio
    import signal

    upstream_host, port = address.rsplit(":", 1)
    sessions = []
    active = set()
    failures = []

    async def frame(reader):
        head = await reader.readexactly(4)
        size = int.from_bytes(head, "big")
        require(0 < size <= 262144, "length")
        payload = await reader.readexactly(size)
        return json.loads(payload), head + payload

    async def forward(reader, writer):
        active.add(asyncio.current_task())
        remote = None
        try:
            req, raw = await frame(reader)
            require(req["op"] in ("list", "serial"), "unexpected client request")
            if req["op"] == "serial":
                require(
                    req["interface"] == device
                    and req["expected_identity"]
                    and req["expected_instance_id"] == instance
                    and req["close_on_gap"],
                    "wrong monitor",
                )
                sessions.append(req)
                require(
                    len(sessions) <= 2 and sessions[-1] == sessions[0],
                    "monitor changed",
                )
            reply, remote = await asyncio.open_connection(upstream_host, int(port))
            remote.write(raw)
            await remote.drain()
            expected = ["inventory"] if req["op"] == "list" else ["ready", "state"]
            for event in expected:
                row, data = await frame(reply)
                require(row["event"] == event, "unexpected reply")
                if event == "inventory":
                    require(
                        row["instance_id"] == instance and row["fixture_only"] is False,
                        "wrong service",
                    )
                if event == "state":
                    require(row["state"] == "connected", "unavailable")
                writer.write(data)
                await writer.drain()
            if req["op"] == "serial" and len(sessions) == 2:
                require(not await reader.read(1), "unexpected monitor input")
        except (OSError, EOFError, ValueError, KeyError) as e:
            failures.append(e)
        finally:
            if remote:
                remote.close()
            writer.close()
            active.remove(asyncio.current_task())

    async with (
        asyncio.timeout(9),
        await asyncio.start_server(forward, "127.0.0.1", 0) as server,
    ):
        local = server.sockets[0].getsockname()[1]
        child = await asyncio.create_subprocess_exec(
            binary,
            "--endpoint",
            f"127.0.0.1:{local}",
            "--json",
            "serial",
            device,
            "--follow",
            stdout=asyncio.subprocess.PIPE,
        )
        try:
            for event in ("state", "gap", "state"):
                data = await child.stdout.readline()
                require(
                    data and json.loads(data)["event"] == event, "missing gap or reopen"
                )
            child.send_signal(signal.SIGINT)
            require(await child.wait() == 0, "monitor exit")
            if active:
                await asyncio.gather(*active)
            if failures:
                raise failures[0]
            require(len(sessions) == 2, "open count")
        finally:
            if child.returncode is None:
                child.terminate()
                await child.wait()
            for task in active:
                task.cancel()
