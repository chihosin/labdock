"""One supervised GDB step on the dedicated C6 application."""

import json
import re
import select
import subprocess
from pathlib import Path

from gates import require


def gdb_once(binary, endpoint, board, grant, evidence):
    cli = [Path(binary).resolve(), "--endpoint", endpoint, "--json"]

    def inventory():
        inv = json.loads(subprocess.check_output([*cli, "list"], timeout=4))
        require(inv["fixture_only"] is False, "unexpected fixture")
        return inv["interfaces"]

    [target] = [v for v in inventory() if v.get("grant") == grant]
    require(
        target["board"] == board and target["capabilities"] == ["session"],
        "wrong grant",
    )
    (evidence / "submitted").touch(exist_ok=False)
    with (
        (evidence / "bridge.stderr").open("xb") as errors,
        subprocess.Popen(
            [
                *cli,
                "bridge",
                "debug",
                target["id"],
                "--target",
                "esp32c6",
                "--grant",
                grant,
            ],
            stdout=subprocess.PIPE,
            stderr=errors,
        ) as bridge,
    ):
        try:
            require(select.select([bridge.stdout], [], [], 15)[0], "missing stop")
            ready = json.loads(bridge.stdout.readline())
            require(
                ready["host"] == "127.0.0.1"
                and ready["grant"] == grant
                and ready["stop"] == 1,
                "wrong bridge",
            )
            print("attached at marker", flush=True)
            gdb = subprocess.run(
                [
                    "riscv64-zephyr-elf-gdb",
                    "-nx",
                    "-batch",
                    "-ex",
                    "set architecture riscv:rv32",
                    "-ex",
                    f"target remote 127.0.0.1:{ready['port']}",
                    "-ex",
                    "p/x $pc",
                    "-ex",
                    "p/x $a0",
                    "-ex",
                    "si",
                    "-ex",
                    "p/x $pc",
                    "-ex",
                    "p/x $a0",
                    "-ex",
                    "x/wx 0x4080ce80",
                    "-ex",
                    "detach",
                ],
                check=False,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                timeout=12,
            )
            (evidence / "gdb.log").write_bytes(gdb.stdout)
            data, _ = bridge.communicate(timeout=15)
            (evidence / "release.json").write_bytes(data)
            require(
                gdb.returncode == bridge.returncode == 0, "check exit independently"
            )
            report = json.loads(data)
            require(
                report["grant"] == grant
                and report["released"]
                and not report["data"]["abandoned"],
                "unknown release",
            )
            record = report["data"]["operation"]["step"]
            values = [
                int(n, 16)
                for n in re.findall(
                    rb"^\$\d+ = (0x[0-9a-f]+)", gdb.stdout, re.MULTILINE
                )
            ]
            require(
                values == [0x42002D48, record["a0"][0], 0x42002D4C, record["a0"][1]]
                and values[3] == (values[1] + 1) % 2**32
                and b"0xc6000000" in gdb.stdout
                and record["cause"] == 4
                and len(record["ram"]) == 64,
                "step mismatch",
            )
            require(
                all(
                    v.get("grant") != grant and not v.get("operation")
                    for v in inventory()
                ),
                "lease or grant retained",
            )
            print("GDB PC, A0, RAM, step cause and release verified", flush=True)
        finally:
            if bridge.poll() is None:
                bridge.terminate()
                bridge.wait(5)


def lose_client(binary, endpoint, board, grant, evidence):
    """Close the local client on the initial stop. Never send a step."""
    import time

    cli = [Path(binary).resolve(), "--endpoint", endpoint, "--json"]
    inv = json.loads(subprocess.check_output([*cli, "list"], timeout=4))
    [target] = [v for v in inv["interfaces"] if v.get("grant") == grant]
    require(
        inv["fixture_only"] is False
        and target["board"] == board
        and target["capabilities"] == ["session"],
        "wrong grant",
    )
    (evidence / "submitted").touch(exist_ok=False)
    with subprocess.Popen(
        [*cli, "debug", target["id"], "--target", "esp32c6", "--grant", grant],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    ) as child:
        try:
            require(
                select.select([child.stdout], [], [], 12)[0], "missing initial stop"
            )
            stop = json.loads(child.stdout.readline())
            require(
                stop["grant"] == grant
                and stop["stop"] == 1
                and stop["registers"][32] == 0x42002D48,
                "wrong stop",
            )
            child.kill()
            print("client lost at breakpoint before any step", flush=True)
            (evidence / "stop.json").write_text(json.dumps(stop))
        finally:
            if child.poll() is None:
                child.terminate()
            child.wait(5)
    for _ in range(30):
        status = json.loads(subprocess.check_output([*cli, "list"], timeout=4))
        require(status["instance_id"] == inv["instance_id"], "instance changed")
        if (
            len(status["interfaces"]) == 1
            and status["interfaces"][0]["id"] == board
            and not status["interfaces"][0].get("operation")
        ):
            return
        time.sleep(0.2)
    raise ValueError("release unconfirmed")
