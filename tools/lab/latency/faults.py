"""Exercise failures in the private TUN fixture used by weak.py."""

import json
import os
import select
import signal
import socket
import subprocess as sp
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

from weak import SERVER, Tunnel, child, now


def wait_for(predicate, seconds=5):
    deadline = now() + seconds
    while now() < deadline:
        if predicate():
            return
        time.sleep(0.03)
    raise TimeoutError("expected state not observed")


@contextmanager
def process(args, env):
    with sp.Popen(args, env=env, stdout=-1, stderr=-1) as p:
        try:
            yield p
        finally:
            if p.poll() is None:
                p.kill()
                p.wait()


def run(client, server):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        state, tmp = root / "state", root / "tmp"
        for d in [state, tmp]:
            d.mkdir(mode=0o700)
        env = {"HOME": folder}
        args = [
            server,
            "serve",
            "--bind",
            SERVER + ":0",
            "--fixture-only",
            "--no-tui",
            "--require-pairing",
            "--local-admin",
            "--wait-network",
            "--state-dir",
            state,
            "--staging-dir",
            tmp,
        ]
        with process(args, env) as host:
            assert not select.select([host.stdout], [], [], 0.4)[0]
            net = Tunnel()
            assert select.select([host.stdout], [], [], 5)[0]
            endpoint = json.loads(host.stdout.readline())["endpoint"]

            def call(method="status", **kw):
                return json.loads(
                    sp.check_output(
                        [
                            server,
                            "rpcd",
                            "--socket",
                            tmp / "admin.sock",
                            "call",
                            method,
                        ],
                        input=json.dumps(kw).encode(),
                        timeout=4,
                    )
                )

            def inventory():
                return json.loads(
                    sp.check_output([client, "--json", "list"], env=env, timeout=4)
                )

            def idle():
                return not any(i.get("operation") for i in call()["interfaces"])

            with child([client, "--json", "pair", endpoint, "--name", "test"], env) as (
                pair,
                req,
            ):
                assert call(
                    "client",
                    revision=call()["revision"],
                    action="approve",
                    id=req["id"],
                    code=req["code"],
                )["ok"]
                assert pair.wait(5) == 0
            bridge = [client, "bridge", "serial", "serial-00", "--transport"]
            net.mode = "blocked"
            with child(bridge + ["auto"], env):
                assert call()["serial_transport"]["tcp"] == 1
            wait_for(idle)
            assert net.drops == 0
            assert call("serial_transport", revision=call()["revision"], enabled=True)[
                "ok"
            ]
            with process(bridge + ["quic"], env) as p:
                assert p.wait(3) != 0 and b"timeout" in p.stderr.read()
                assert net.drops > 0
            drops = net.drops
            with process(bridge + ["auto"], env) as p:
                wait_for(lambda: net.drops > drops)
                p.terminate()
                assert p.wait(3) != 0
            net.mode = ""
            time.sleep(0.6)
            assert inventory()["open_attempts"] == 1 and idle()
            print(
                "boot, absent offer, forced silence and cancelled probe passed",
                flush=True,
            )
            for index, policy in enumerate(("tcp", "quic")):
                with process(bridge + [policy], env) as p:
                    assert select.select([p.stdout], [], [], 4)[0]
                    info = json.loads(p.stdout.readline())
                    with socket.create_connection((info["host"], info["port"]), 3) as s:
                        net.mode = "no_reply"
                        s.sendall(b"uncertain")

                        def received(index=index):
                            row = next(
                                i
                                for i in call()["interfaces"]
                                if i["id"] == "serial-00"
                            )
                            return row["traffic"]["rx_bytes"] == 9 * (index + 1)

                        wait_for(received)
                        p.send_signal(signal.SIGTERM)
                        assert p.wait(3) != 0 and b"delivery_unknown" in p.stderr.read()
                        net.mode = ""
                wait_for(idle)
                assert inventory()["open_attempts"] == 2 + index
                print(policy, "lost ACK reported once, no replay", flush=True)
            with process(bridge + ["quic"], env) as p:
                assert select.select([p.stdout], [], [], 4)[0]
                info = json.loads(p.stdout.readline())
                with socket.create_connection((info["host"], info["port"]), 3):
                    net.mode = "blocked"
                    assert p.wait(50) != 0
                    wait_for(idle)
            net.mode = ""
            assert inventory()["open_attempts"] == 4
            print("idle timeout released the lease", flush=True)
            old = socket.if_nametoindex("tailscale0")
            with process(bridge + ["quic"], env) as p:
                assert select.select([p.stdout], [], [], 4)[0]
                assert json.loads(p.stdout.readline())["port"]
                net.stop = True
                net.thread.join(1)
                os.close(net.fd)
                wait_for(lambda: not call()["serial_transport"]["listening"])
                wait_for(idle)
                net = Tunnel(replace=True)
                assert old != socket.if_nametoindex("tailscale0")
                wait_for(lambda: call()["serial_transport"]["listening"], 8)
            with (
                child(bridge + ["quic"], env) as (_, info),
                socket.create_connection((info["host"], info["port"]), 3) as s,
            ):
                s.sendall(b"recovered")
                assert s.recv(9) == b"recovered"
            wait_for(idle)
            assert inventory()["open_attempts"] == 6
            print("new tunnel index recovered, six opens accounted for", flush=True)
            host.terminate()
            assert host.wait(3) == 0
        args[3] = endpoint
        with process(args, env | {"TEST_DROP_READY": "1"}) as host:
            assert select.select([host.stdout], [], [], 5)[0]
            assert json.loads(host.stdout.readline())["endpoint"] == endpoint
            assert call()["serial_transport"]["listening"]
            for count, policy in enumerate(("tcp", "quic", "auto"), 1):
                with process(bridge + [policy], env) as p:
                    assert p.wait(4) != 0 and not p.stdout.read()
                wait_for(idle)
                assert inventory()["open_attempts"] == count
            print("lost ready, single admission per policy", flush=True)
            host.terminate()
            assert host.wait(3) == 0


if __name__ == "__main__":
    run(*sys.argv[1:])
