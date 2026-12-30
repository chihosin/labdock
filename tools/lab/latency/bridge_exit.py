"""Paired loopback fixture only. Run with PYTHONPATH=tests/interop."""

import argparse
import json
import math
import os
import select
import subprocess
import sys
import threading
import time
import tty
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from unittest.mock import patch

import test_admin
from test_quic import SerialTransport

now = time.monotonic


@contextmanager
def fixture(case, two_ptys):
    if not two_ptys:
        with case.host(paired=True, fixture=True) as host:
            yield host
        return

    adapter = Path(os.environ["LABDOCK_TEST_ADAPTER"]).resolve(strict=True)
    master, slave = os.openpty()
    stopped = threading.Event()

    def reflect():
        while not stopped.is_set():
            if select.select([master], [], [], 0.1)[0]:
                data = os.read(master, 8192)
                assert data and os.write(master, data) == len(data)

    try:
        tty.setraw(slave)
        with ThreadPoolExecutor(max_workers=1) as pool:
            worker = pool.submit(reflect)
            try:
                with (
                    patch.object(test_admin, "BIN", adapter),
                    patch.dict(os.environ, TEST_PTY=os.ttyname(slave)),
                    case.host(paired=True, fixture=True) as host,
                ):
                    yield host
            finally:
                stopped.set()
                worker.result(timeout=2)
    finally:
        os.close(slave)
        os.close(master)


def resources(pid):
    if sys.platform.startswith("linux"):
        root = Path(f"/proc/{pid}")
        return [len(list((root / name).iterdir())) for name in ("fd", "task")]
    files = subprocess.check_output(["lsof", "-nP", "-a", "-p", str(pid), "-Ff"])
    threads = subprocess.check_output(["ps", "-M", "-p", str(pid)])
    return [
        sum(s[1:2].isdigit() for s in files.splitlines()),
        len(threads.splitlines()) - 1,
    ]


def echo(fd, generation, index):
    payload = (
        generation.to_bytes(4, "big") + index.to_bytes(4, "big") + b"\x7d\x7e" * 28
    )
    assert os.write(fd, payload) == len(payload)
    reply = bytearray()
    deadline = now() + 2
    while len(reply) < len(payload):
        assert select.select([fd], [], [], max(0, deadline - now()))[0]
        data = os.read(fd, 8192)
        assert data
        reply.extend(data)
    assert reply == payload


def sample(case, instance, transport, controller=None):
    state = case.call()
    assert state["instance"] == instance and not state["pending"] and not state["tasks"]
    row = next(i for i in state["interfaces"] if i["id"] == "serial-00")
    counts = state["serial_transport"]
    if row["operation"] is None:
        assert not counts["quic"] and not counts["tcp"]
        return True
    assert row["session_state"] == "connected" and row["controller"] == controller
    assert counts[transport] == 1 and counts["tcp"] + counts["quic"] == 1
    return False


def check_trace(folder, args, generation, size):
    transport = args.transport
    path = folder / "pty-0.json"
    local = json.loads(path.read_text())
    assert (
        local["transport"] == local["requested"] == transport and not local["fallback"]
    )
    assert local["rx"]["accepted_bytes"] == local["rx"]["bytes"] == size
    assert local["tx"]["bytes"] == size and local["outcome"] == "closed"
    if transport == "quic":
        assert local["recent"][-1]["stage"] == "close_acknowledged"
    path.unlink()
    path = folder / "server-0.json"
    deadline = now() + 2
    while True:
        try:
            host = json.loads(path.read_text())
            break
        except (FileNotFoundError, json.JSONDecodeError):
            assert now() < deadline
            time.sleep(0.01)
    assert host["generation"] == generation + 1
    assert host["connection"] == local["connection"] and host["transport"] == transport
    assert host["tx"]["bytes"] == host["rx"]["bytes"] == size
    if args.two_ptys:
        assert host["tx"]["accepted_bytes"] == size
    if transport == "quic":
        assert host["outcome"] == "closed"
    path.unlink()


def run(case, host, args, folder):
    case.approve()
    if args.transport == "quic":
        case.enable()
    instance = case.inventory()["instance_id"]
    assert sample(case, instance, args.transport)
    times = {k: [] for k in ("exit", "exit_to_idle", "idle_to_echo", "exit_to_echo")}
    snapshots = []
    controllers = set()
    previous = None
    for generation in range(args.rounds + 1):
        with case.bridge("--transport", args.transport, "--pty") as (proc, info):
            owner = info["controller"]
            assert owner not in controllers
            controllers.add(owner)
            fd = os.open(info["path"], os.O_RDWR | os.O_NOCTTY)
            try:
                tty.setraw(fd)
                echo(fd, generation, 0)
                first = now()
                if previous is not None:
                    exited, idle = previous
                    times["idle_to_echo"].append(first - idle)
                    times["exit_to_echo"].append(first - exited)
                assert not sample(case, instance, args.transport, owner)
                count = 1 if generation == args.rounds else args.calls
                for index in range(1, count):
                    if args.interval:
                        time.sleep(args.interval)
                    echo(fd, generation, index)
                assert not select.select([fd], [], [], 0)[0]
            finally:
                start = now()
                os.close(fd)
            assert proc.wait(2) == 0, proc.stderr.read()
            exited = now()
            if args.delay:
                time.sleep(args.delay)
            while not sample(case, instance, args.transport, owner):
                assert now() - exited < 60, "still busy"
                time.sleep(0.05)
            idle = now()
            previous = exited, idle
            if generation < args.rounds:
                times["exit"].append(exited - start)
                times["exit_to_idle"].append(idle - exited)
            if args.trace:
                check_trace(folder, args, generation, count * 64)
            if generation in (0, args.rounds):
                snapshots.append(resources(host.pid))
    assert case.inventory()["open_attempts"] == args.rounds + 1
    results = {
        "fd_threads": snapshots,
        "over_2s": sum(t > 2 for t in times["exit_to_echo"]),
    }
    for key, values in times.items():
        results[key + "_ms"] = [
            round(1000 * sorted(values)[math.ceil(args.rounds * p) - 1], 3)
            for p in (0.5, 0.95, 1)
        ]
    print(json.dumps(vars(args) | results), flush=True)
    assert not results["over_2s"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rounds", type=int, default=100)
    parser.add_argument("--transport", choices=("tcp", "quic"), default="quic")
    parser.add_argument("--trace", action="store_true")
    parser.add_argument("--two-ptys", action="store_true")
    parser.add_argument("--calls", type=int, default=102)
    parser.add_argument("--interval", type=float, default=0.008)
    parser.add_argument("--delay", type=float, default=0.55)
    args = parser.parse_args()
    if not __debug__ or min(args.rounds, args.calls) < 1:
        parser.error("enable assertions and use positive counts")
    case = SerialTransport()
    case.setUp()
    try:
        folder = case.tmp / "trace"
        folder.mkdir(mode=0o700)
        with (
            patch.dict(
                os.environ, LABDOCK_SERIAL_TRACE=str(folder) if args.trace else ""
            ),
            fixture(case, args.two_ptys) as host,
        ):
            run(case, host, args, folder)
    finally:
        case.doCleanups()
