"""One supervised same-image C6 handoff on an approved isolated listener."""

import json
import select
import signal
import subprocess
import time

from gates import require


def execute(cli, board, grant, args):
    owner = [*cli, "--controller", "lab-monitor"]
    with subprocess.Popen(
        [*owner, "serial", board, "--follow", "--handoff-grant", grant],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        bufsize=0,
    ) as monitor:

        def next_event():
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                require(
                    select.select(
                        [monitor.stdout], [], [], max(0, deadline - time.monotonic())
                    )[0],
                    "monitor event timeout",
                )
                packet = json.loads(monitor.stdout.readline())
                if packet["event"] not in ("data", "pong"):
                    return packet
            raise RuntimeError("no matching event")

        try:
            require(next_event().get("state") == "connected", "missing initial monitor")
            task = json.loads(
                subprocess.check_output(
                    [*owner, "flash", board, "--grant", grant, *args], timeout=45
                )
            )
            require(
                task["id"] == grant
                and task["state"] == "succeeded"
                and task["programmed"] is False
                and task["verification"] == "rom_md5",
                "unexpected verification",
            )
            paused = next_event()
            require(
                paused["state"] == "paused" and paused["reception_gap"] is True,
                "missing pause",
            )
            require(next_event()["event"] == "gap", "gap not reported")
            require(next_event()["state"] == "connected", "monitor not restored")
        finally:
            if monitor.poll() is None:
                monitor.send_signal(signal.SIGINT)
                try:
                    monitor.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    monitor.kill()
                    monitor.wait()
        require(monitor.returncode == 0, "unconfirmed monitor exit")
        return task
