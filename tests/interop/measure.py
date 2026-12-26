"""Compare two release binaries locally. Run with Python 3.11+ on macOS or Linux."""

import asyncio
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from fixture_peer import Peer, close, encode, receive, send
from test_image import record


async def console(ready, readers):
    peer = Peer(ready["endpoint"], "bench")
    streams = []
    try:
        session = None
        for _ in range(readers):
            reader, writer = await peer.stream(
                "serial",
                "serial-00",
                console="watch" if session else "interactive",
                expected_instance_id=ready["instance_id"],
                expected_identity="serial-00",
                session=session,
                settings={},
                close_on_gap=True,
            )
            streams.append((reader, writer))
            assert (await receive(reader))["state"] == "connected"
            for rx, _ in streams:
                state = await receive(rx)
                assert state["event"] == "console"
                session = state["session"]
        rx, tx = streams[0]
        for seq in range(256):
            payload = encode(bytes([seq]) * 8192)
            await send(
                tx,
                op="write",
                session=session,
                epoch=state["epoch"],
                id=seq,
                data=payload,
            )
            assert await receive(rx) == {"v": 1, "event": "ack", "id": seq}
            for rx, _ in streams:
                assert await receive(rx) == {"v": 1, "event": "data", "data": payload}
            rx = streams[0][0]
    finally:
        for _, writer in streams:
            await close(writer)


def sample(binary, case, root, expected):
    fixture = case.startswith("echo")
    args = (
        ["serve", "--fixture-only", "--no-tui", "--bind", "127.0.0.1:0"]
        if fixture
        else ["image", "--target", "esp32c6", root / case]
    )
    start = time.monotonic()
    with subprocess.Popen(
        [binary, *args], stdout=-1, env=os.environ | {"XDG_STATE_HOME": str(root)}
    ) as proc:
        try:
            reply = json.loads(proc.stdout.readline())
            if fixture:
                assert reply["fixture_only"]
                asyncio.run(console(reply, int(case[-1])))
            else:
                assert reply == expected
        finally:
            if fixture:
                proc.terminate()
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
        assert proc.returncode == 0
        return {
            "ms": (time.monotonic() - start) * 1000,
            "cpu_ms": (usage.ru_utime + usage.ru_stime) * 1000,
            "rss_kib": usage.ru_maxrss / (1024 if sys.platform == "darwin" else 1),
        }


def compare(before, after):
    data = bytes(range(256)) * 8192
    expected = dict(
        address=65536,
        format="bin",
        size=len(data),
        sha256=hashlib.sha256(data).hexdigest(),
    )
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "image.bin").write_bytes(data)
        with (root / "image.hex").open("w") as f:
            for i in range(0, len(data), 16):
                if i % 65536 == 0:
                    f.write(record(0, 4, (1 + i // 65536).to_bytes(2, "big")))
                f.write(record(i % 65536, 0, data[i : i + 16]))
            f.write(record(0, 1, b""))
        for case in ("image.hex", "image.bin@65536", "echo1", "echo8"):
            for i in range(8):
                for label, binary in [("before", before), ("after", after)][
                    :: (-1) ** i
                ]:
                    result = sample(binary, case, root, expected)
                    if i:
                        print(
                            json.dumps(dict(case=case, version=label, run=i, **result)),
                            flush=True,
                        )


if __name__ == "__main__":
    compare(*sys.argv[1:])
