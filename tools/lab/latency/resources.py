"""Measure a paired synthetic host in a private ARM64 Linux container."""

import contextlib
import json
import os
import shutil
import socket
import subprocess as sp
import sys
import tempfile
import time
from pathlib import Path

from weak import child, now


def process_time(pid):
    fields = (Path("/proc") / str(pid) / "stat").read_text().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


def sample(pid):
    proc = Path("/proc") / str(pid)
    mem = {
        l.split(":")[0]: int(l.split()[1])
        for l in (proc / "smaps_rollup").read_text().splitlines()[1:]
    }
    return {
        "pss": mem["Pss"],
        "pss_file": mem["Pss_File"],
        "pss_anon": mem["Pss_Anon"],
        "rss": mem["Rss"],
        "anon": mem["Anonymous"],
        "fds": len(list((proc / "fd").iterdir())),
        "cpu_ns": int((proc / "schedstat").read_text().split()[0]),
    }


def measure(host, mode, number, sockets, width):
    before = sample(host.pid)
    count = 11520 * 2 // width
    payload = [bytes([(i + n) % 256 for n in range(width)]) for i in range(count)]
    begin = process_time(host.pid)
    start = now()
    peak = dict(before)
    for i, data in enumerate(payload):
        remaining = start + (i + 1) * width / 11520 - now()
        if remaining > 0:
            time.sleep(remaining)
        for sock in sockets:
            sock.sendall(data)
        if i % 90 == 0:
            for key, value in sample(host.pid).items():
                peak[key] = max(peak[key], value)
    expected = b"".join(payload)
    for sock in sockets:
        with sock.makefile("rb", buffering=0) as stream:
            data = bytearray()
            while len(data) < len(expected):
                part = stream.read(len(expected) - len(data))
                assert part
                data.extend(part)
            assert data == expected
    elapsed = now() - start
    total = process_time(host.pid) - begin
    end = sample(host.pid)
    for key, value in peak.items():
        peak[key] = max(value, end[key])
    ns = peak.pop("cpu_ns") - before["cpu_ns"]
    assert ns > 0
    print(
        json.dumps(
            dict(
                mode=mode,
                round=number,
                count=len(sockets),
                width=width,
                ns_per_byte=ns / (len(expected) * len(sockets)),
                cpu=ns / 1e7 / elapsed,
                process_cpu=100 * total / elapsed,
                bps=len(expected) / elapsed,
                **peak,
            )
        ),
        flush=True,
    )


def run(client, server, mode, number, *, separate=False):
    with contextlib.ExitStack() as stack:
        home = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        counts = (1,) if separate else (1, 4, 16)
        if separate:
            client = shutil.copy(client, home / "independent-client")
            assert not os.path.samefile(client, server)
        state, tmp = home / "state", home / "tmp"
        for d in (state, tmp):
            d.mkdir(mode=0o700)
        env = {"HOME": str(home)}
        host, ready = stack.enter_context(
            child(
                [
                    server,
                    "serve",
                    "--bind",
                    "127.0.0.1:0",
                    "--fixture-only",
                    "--no-tui",
                    "--state-dir",
                    state,
                    "--staging-dir",
                    tmp,
                    "--local-admin",
                    "--require-pairing",
                ],
                env,
            )
        )
        endpoint = ready["endpoint"]

        def call(method="status", **kw):
            return json.loads(
                sp.check_output(
                    [server, "rpcd", "--socket", tmp / "admin.sock", "call", method],
                    input=json.dumps(kw).encode(),
                    timeout=4,
                )
            )

        with child([client, "--json", "pair", endpoint, "--name", "test"], env) as (
            pair,
            req,
        ):
            assert call(
                "client",
                action="approve",
                revision=call()["revision"],
                id=req["id"],
                code=req["code"],
            )["ok"]
            assert pair.wait(5) == 0
        forced = mode in ("tcp", "quic")
        if forced:
            assert call("serial_transport", revision=call()["revision"], enabled=True)[
                "ok"
            ]
        initial = sample(host.pid)
        begin = process_time(host.pid)
        time.sleep(0.5)
        process_cpu = 200 * (process_time(host.pid) - begin)
        cpu = (sample(host.pid)["cpu_ns"] - initial.pop("cpu_ns")) / 5e6
        print(
            json.dumps(
                dict(
                    mode=mode,
                    round=number,
                    count=0,
                    cpu=cpu,
                    process_cpu=process_cpu,
                    **initial,
                )
            ),
            flush=True,
        )
        with contextlib.ExitStack() as sessions:
            sockets = []
            for i in range(max(counts)):
                args = [client, "bridge", "serial", f"serial-{i:02d}"]
                if forced:
                    args.extend(["--transport", mode])
                _, info = sessions.enter_context(child(args, env))
                sock = sessions.enter_context(
                    socket.create_connection((info["host"], info["port"]), timeout=5)
                )
                sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                sockets.append(sock)
                if i + 1 in counts:
                    if forced:
                        assert call()["serial_transport"][mode] == len(sockets)
                    for width in (8, 64):
                        measure(host, mode, number, sockets, width)
        for _ in range(50):
            inv = json.loads(
                sp.check_output([client, "--json", "list"], env=env, timeout=5)
            )
            if not any(i.get("operation") for i in inv["interfaces"]):
                break
            time.sleep(0.05)
        assert inv["open_attempts"] == max(counts) and not any(
            i.get("operation") for i in inv["interfaces"]
        )
        assert (
            sum(i["traffic"]["rx_bytes"] for i in inv["interfaces"])
            == sum(counts) * 2 * 2 * 11520
        )


if __name__ == "__main__":
    separate = sys.argv[1] == "--separate-client"
    if separate:
        sys.argv.pop(1)
    for r in range(int(sys.argv[1])):
        for spec in sys.argv[2:][:: (-1 if r % 2 else 1)]:
            run(*spec.split(","), r, separate=separate)
