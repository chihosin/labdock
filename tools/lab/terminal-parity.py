"""Replay the same keyboard input on macOS and isolated Linux ARM64 PTYs.

Run from the repository root with a release bundle name. Only synthetic
devices are served. Compare complete ANSI frames after normalizing the
ephemeral port, observation timestamps and line endings.
"""

import argparse
import fcntl
import os
import pty
import re
import select
import shutil
import struct
import subprocess
import tempfile
import termios
import time
import unicodedata
from pathlib import Path


def cell_len(s):
    return sum(
        2 if unicodedata.east_asian_width(c) in "WF" else 1
        for c in s
        if not unicodedata.combining(c)
    )


def capture(pair, w, h, linux, mode):
    env = os.environ.copy()
    env.update(
        TERM="xterm-256color",
        COLORTERM="truecolor" if mode == "rgb" else "",
        NO_COLOR="1" if mode == "mono" else "",
    )
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", h, w, 0, 0))
    argv = [pair / "macos-arm64/labdock"]
    if linux:
        argv = [
            "docker",
            "run",
            "-it",
            "--rm",
            "--network",
            "none",
            "--env",
            "COLORTERM",
            "--env",
            "NO_COLOR",
            "--env",
            "TERM",
            "--platform",
            "linux/arm64",
            "--read-only",
            "--cap-drop=ALL",
            "--user",
            "65534:65534",
            "--security-opt=no-new-privileges",
            "--cpus",
            "1",
            "--memory",
            "256m",
            "--pull=never",
            "--mount",
            f"type=bind,src={(pair / 'linux-arm64/labdock').resolve()},dst=/labdock,readonly",
            "--entrypoint",
            "/labdock",
            "node:22-bookworm-slim",
        ]
    argv.extend(["serve", "--fixture-only", "--bind", "127.0.0.1:0"])
    snapshots = []
    with subprocess.Popen(
        argv,
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
    ) as proc:
        try:
            for title, keys, marker in [
                ("devices", b"", b"serial-00"),
                ("filter", b"/probe-fixture\r", b"/probe-fixture"),
                ("detail", b"\r", b"Device details"),
                ("back", b"\x1b", b"probe-fixture"),
                ("labels", b"e", b"Edit labels"),
                ("board", "\t\x15测试台".encode(), "测试台".encode()),
                ("cancel", b"\x1b", b"1 Devices"),
                ("tasks", b"\x1b[C", b"No tasks"),
                ("events", b"\x1b[C", b"Listening"),
                ("event details", b"\r", b"Event details"),
                ("previous", b"\x1b[Z", b"No tasks"),
                ("help", b"?", b"Shortcuts"),
                ("drain", b"1q", b"draining"),
            ]:
                if keys:
                    os.write(master, keys)
                data = b""
                end = time.monotonic() + 6
                while time.monotonic() < end:
                    if select.select([master], [], [], 0.15)[0]:
                        data += os.read(master, 65536)
                    current = data.split(b"\x1b[H")[-1]
                    if b"\x1b[J" in current and marker in current:
                        break
                else:
                    raise RuntimeError((w, h, title, data[-250:]))
                frame = re.sub(
                    rb"127\.0\.0\.1:\d+",
                    b"127.0.0.1:48200",
                    current.split(b"\x1b[J")[0].replace(b"\r", b""),
                )
                frame = re.sub(rb"\d{2}:\d{2}:\d{2}", b"00:00:00", frame)
                # OffsetDateTime includes up to nine fractional digits.
                # Keep the rendered title, styles, message and row width.
                if title == "event details":
                    frame, count = re.subn(
                        rb"\d{4}-\d{2}-\d{2} \d{1,2}:\d{2}:\d{2}\.\d+ \+00:00:00  Listening +",
                        lambda m: b"2000-01-01 00:00:00 +00:00:00  Listening".ljust(
                            len(m[0])
                        ),
                        frame,
                    )
                    assert count == 1
                lines = frame.splitlines()
                if mode == "mono":
                    assert b"38;" not in frame and b"48;" not in frame
                else:
                    assert (b"38;2;" if mode == "rgb" else b"38;5;") in frame
                assert len(lines) == h, (len(lines), h)
                for line in lines:
                    plain = re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", line).decode()
                    assert cell_len(plain) == w - 1, (w, plain)
                snapshots.append((title, frame))
            os.write(master, b"q")
            assert proc.wait(5) == 0
        finally:
            if proc.poll() is None:
                os.write(master, b"qq")
                time.sleep(0.2)
                if proc.poll() is None:
                    proc.kill()
            os.close(master)
            os.close(slave)
    return snapshots


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle")
    args = parser.parse_args()
    pair = Path("target") / args.bundle
    if (
        not (pair / "macos-arm64/labdock").is_file()
        or not (pair / "linux-arm64/labdock").is_file()
    ):
        parser.error("missing release pair")
    # A release built with umask 077 is owner-only. Give the isolated
    # container user an executable copy without changing the bundle.
    with tempfile.TemporaryDirectory(dir=pair.parent) as workspace:
        private = Path(workspace)
        binary = private / "linux-arm64/labdock"
        binary.parent.mkdir()
        shutil.copyfile(pair / "linux-arm64/labdock", binary)
        binary.chmod(0o755)
        compare(pair, private)


def compare(pair, private):
    for w, h, mode in [
        (110, 28, "rgb"),
        (80, 24, "rgb"),
        (64, 16, "rgb"),
        (80, 24, "256"),
        (80, 24, "mono"),
    ]:
        a = capture(pair, w, h, False, mode)
        b = capture(private, w, h, True, mode)
        for left, right in zip(a, b, strict=True):
            if left != right:
                raise AssertionError(f"Frame differs at {w}x{h} {mode}, {left[0]}")
        print(f"Matched {w}x{h} {mode}, {len(a)} screens including ANSI styles")


if __name__ == "__main__":
    main()
