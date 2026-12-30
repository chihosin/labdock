"""Two-PTY serial benchmark. Only run inside the networkless test container."""

import contextlib
import fcntl
import heapq
import json
import os
import random
import select
import socket
import struct
import subprocess as sp
import sys
import tempfile
import threading
import time
import tty
from pathlib import Path

now = time.monotonic
SERVER = "100.64.0.1"
CLIENT = "100.64.0.2"
CASES = {
    "clean": 60,
    "key": 30,
    "jitter": 30,
    "loss1": 80,
    "loss3": 80,
    "loss5": 80,
    "request": 5,
    "tail": 5,
    "down50": 2,
    "down100": 2,
    "down250": 2,
    "down500": 2,
    "reorder": 10,
}


class Tunnel:
    def __init__(self, replace=False):
        assert os.environ.get("LABDOCK_ISOLATED") == "1"
        assert socket.if_nameindex() == [(1, "lo")]
        self.fd = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
        fcntl.ioctl(self.fd, 0x400454CA, struct.pack("16sH", b"tailscale0", 0x1001))
        for args in [
            "link set tailscale0 mtu 1280 up",
            f"addr add {SERVER}/32 dev tailscale0",
            f"addr add {CLIENT}/32 dev tailscale0",
            "rule add pref 10 lookup local",
            "rule del pref 0",
            "rule add pref 1 iif lo lookup 100",
            f"route add {SERVER} dev tailscale0 src {CLIENT} table 100",
            f"route add {CLIENT} dev tailscale0 src {SERVER} table 100",
        ]:
            if not replace or not args.startswith("rule "):
                sp.run(["ip", *args.split()], check=True)
        self.mode = ""
        self.stop = False
        self.arm = ""
        self.until = 0
        self.packets = self.drops = self.udp = 0
        self.thread = threading.Thread(target=self.relay, daemon=True)
        self.thread.start()

    def relay(self):
        queue = []
        while not self.stop:
            while queue and queue[0][0] <= now():
                os.write(self.fd, heapq.heappop(queue)[1])
            wait = max(0, queue[0][0] - now()) if queue else 0.05
            if not select.select([self.fd], [], [], wait)[0]:
                continue
            pkt = os.read(self.fd, 65536)
            if pkt[0] >> 4 != 4 or pkt[9] not in (6, 17):
                continue
            assert len(pkt) <= 1280
            self.packets += 1
            mode = self.mode
            udp = pkt[9] == 17
            self.udp += int(udp)
            targeted = (
                self.arm == "tail"
                and pkt[15] == 1
                and len(pkt) > 190
                or self.arm == "request"
                and pkt[15] == 2
                and len(pkt) > 120
            )
            if targeted:
                self.arm = ""
            if (
                targeted
                or now() < self.until
                or (mode == "blocked" and udp)
                or (mode == "no_reply" and pkt[15] == 1)
                or mode.startswith("loss")
                and random.random() < int(mode[4:]) / 100
            ):
                self.drops += 1
                continue
            delay = 0.007
            if mode.startswith("loss") or mode == "jitter":
                delay += random.uniform(0, 0.003)
            if mode == "reorder" and self.packets % 3 == 0:
                delay += 0.014
            heapq.heappush(queue, (now() + delay, pkt))


def read(fd, data):
    stamps = []
    while data:
        assert select.select([fd], [], [], 5)[0], "missing bytes"
        chunk = os.read(fd, len(data))
        stamps.append(now())
        assert chunk and data.startswith(chunk), "byte mismatch"
        data = data[len(chunk) :]
    return stamps


@contextlib.contextmanager
def child(args, env):
    with sp.Popen(args, env=env, stdout=-1) as proc:
        try:
            assert select.select([proc.stdout], [], [], 8)[0], "startup timeout"
            yield proc, json.loads(proc.stdout.readline())
        finally:
            if proc.poll() is None:
                proc.terminate()
            assert proc.wait(6) == 0, (args, proc.returncode)


def run(net, client, server, mode, round_id, cases):
    with contextlib.ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        state, tmp = root / "state", root / "tmp"
        for d in (state, tmp):
            d.mkdir(mode=0o700)
        master, slave = os.openpty()
        tty.setraw(slave)
        for fd in (slave, master):
            stack.callback(os.close, fd)
        env = {"HOME": str(root), "LABDOCK_SERIAL_TRACE": str(root)}
        service, ready = stack.enter_context(
            child(
                [
                    server,
                    "serve",
                    "--bind",
                    SERVER + ":0",
                    "--fixture-only",
                    "--no-tui",
                    "--state-dir",
                    state,
                    "--staging-dir",
                    tmp,
                    "--local-admin",
                    "--require-pairing",
                ],
                env | {"TEST_PTY": os.ttyname(slave)},
            )
        )
        address = ready["endpoint"]

        def call(method="status", **kw):
            return json.loads(
                sp.check_output(
                    [server, "rpcd", "--socket", tmp / "admin.sock", "call", method],
                    input=json.dumps(kw).encode(),
                    timeout=4,
                )
            )

        def change(method, **kw):
            result = call(method, revision=call()["revision"], **kw)
            assert result["ok"], result

        with child([client, "--json", "pair", address, "--name", "test"], env) as (
            pair,
            req,
        ):
            change("client", action="approve", id=req["id"], code=req["code"])
            assert pair.wait(5) == 0
        if mode in ("tcp", "quic", "blocked", "auto", "oldnew"):
            change("serial_transport", enabled=True)
        stats = []
        for _ in range(10):
            start = now()
            assert call()["ok"]
            stats.append((now() - start) * 1000)
        args = [client, "bridge", "serial", "serial-00", "--pty"]
        if mode in ("tcp", "quic"):
            args.extend(["--transport", mode])
        net.mode = "blocked" if mode == "blocked" else ""
        before = net.packets, net.drops, net.udp
        start = now()
        local = None
        try:
            with child(args, env) as (bridge, banner):
                cold = (now() - start) * 1000
                local = os.open(banner["path"], os.O_RDWR | os.O_NOCTTY)
                tty.setraw(local)
                print(
                    json.dumps(
                        {
                            "mode": mode,
                            "round": round_id,
                            "cold": cold,
                            "status": stats,
                            "packets": net.packets - before[0],
                            "drops": net.drops - before[1],
                        }
                    ),
                    flush=True,
                )
                for case, count in cases.items():
                    net.mode = case
                    p, d = net.packets, net.drops
                    timings = []
                    for i in range(count):
                        req = random.randbytes(1 if case == "key" else 64)
                        a, b = random.randbytes(26), random.randbytes(128)
                        if case == "request":
                            net.arm = case
                        start = now()
                        if case.startswith("down"):
                            net.until = start + int(case[4:]) / 1000
                        assert os.write(local, req) == len(req)
                        read(master, req)
                        os.write(master, a)
                        due = now() + 0.009
                        stamps = []
                        if select.select([local], [], [], 0.009)[0]:
                            stamps = read(local, a)
                        time.sleep(max(0, due - now()))
                        if case == "tail":
                            net.arm = case
                        os.write(master, b)
                        stamps += read(local, b if stamps else a + b)
                        assert not net.arm
                        timings.append(
                            [
                                1000 * t
                                for t in (
                                    stamps[0] - start,
                                    stamps[-1] - start,
                                    max(
                                        y - x for x, y in zip([start] + stamps, stamps)
                                    ),
                                )
                            ]
                        )
                    net.mode = ""
                    print(
                        json.dumps(
                            {
                                "mode": mode,
                                "round": round_id,
                                "case": case,
                                "timings": timings,
                                "packets": net.packets - p,
                                "drops": net.drops - d,
                            }
                        ),
                        flush=True,
                    )
                time.sleep(0.25)
                assert (
                    bridge.poll() is None
                    and service.poll() is None
                    and net.thread.is_alive()
                )
        finally:
            if local is not None:
                os.close(local)
        report = json.loads((root / "pty-0.json").read_bytes())
        if mode in ("base", "newold", "oldnew", "tcp", "disabled", "off", "q2"):
            assert net.udp == before[2]
        if mode in ("quic", "blocked"):
            assert net.udp > before[2]
        if mode == "blocked":
            assert report["fallback"] == "udp_silent"
        if "transport" in report:
            assert report["requested"] == (mode if mode in ("quic", "tcp") else "auto")
            assert report["side"] == "pty"
            assert bool(report["quic"]) == (mode in ("quic", "auto"))
        assert report["acks"] == sum(cases.values()), report["acks"]
        assert report.get("transport", "tcp") == (
            "quic" if mode in ("quic", "auto") else "tcp"
        )
        for _ in range(50):
            if (root / "server-0.json").exists():
                break
            time.sleep(0.1)
        other = json.loads((root / "server-0.json").read_bytes())
        assert other["connection"] == report["connection"] and report["connection"]
        inv = json.loads(
            sp.check_output([client, "--json", "list"], env=env, timeout=5)
        )
        assert inv["open_attempts"] == 1 and not any(
            i.get("operation") for i in inv["interfaces"]
        )
        print(
            json.dumps(
                {
                    "mode": mode,
                    "round": round_id,
                    "acks": report["acks"],
                    "udp": net.udp - before[2],
                    "setup": report.get("setup"),
                    "released": True,
                }
            ),
            flush=True,
        )


if __name__ == "__main__":
    net = Tunnel()
    for r in range(int(sys.argv[1])):
        for spec in sys.argv[2:][:: (-1 if r % 2 else 1)]:
            client, server, mode, scope = spec.split(",")
            random.seed(100 + r)
            cases = CASES if scope == "full" else {"clean": int(scope)}
            run(net, client, server, mode, r, cases)
