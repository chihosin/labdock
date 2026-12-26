"""Keyboard-driven acceptance on a real controlling PTY without a USB open."""

import fcntl
import json
import os
import pty
import re
import select
import socket
import struct
import subprocess
import tempfile
import termios
import time
import unittest
from contextlib import contextmanager
from pathlib import Path

from test_service import BIN


class Terminal(unittest.TestCase):
    @contextmanager
    def screen(self, *args):
        master, slave = pty.openpty()
        old = termios.tcgetattr(slave)
        self.fd = master
        self.resize(24, 110)
        self.data = b""
        try:
            with subprocess.Popen(
                [BIN, *args], stdin=slave, stdout=slave, stderr=slave
            ) as proc:
                try:
                    self.proc = proc
                    yield
                    end = time.monotonic() + 4
                    while proc.poll() is None and time.monotonic() < end:
                        if select.select([master], [], [], 0.05)[0]:
                            self.data += os.read(master, 8192)
                    self.assertEqual(proc.poll(), 0, self.data[-350:])
                    self.assertEqual(termios.tcgetattr(slave), old)
                finally:
                    if proc.poll() is None:
                        proc.kill()
        finally:
            os.close(slave)
            os.close(master)

    def resize(self, h, w):
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack("HHHH", h, w, 0, 0))

    def expect(self, text, keys=b""):
        if keys:
            self.data = b""
            os.write(self.fd, keys)
        end = time.monotonic() + 3
        # A truecolor screen can span several PTY reads. Wait for the end
        # of the matching frame before making assertions on the other rows.
        while text not in self.data or (
            b"\x1b[H" in self.data and self.data.rfind(b"\x1b[J") < self.data.find(text)
        ):
            if not select.select([self.fd], [], [], max(0, end - time.monotonic()))[0]:
                self.fail(f"{text!r} missing in {self.data[-190:]!r}")
            self.data += os.read(self.fd, 8192)
        return self.data

    def test_dashboard_layout_focus_and_edit_recovery(self):
        with tempfile.TemporaryDirectory() as state:
            args = (
                "serve",
                "--fixture-only",
                "--state-dir",
                state,
                "--bind",
                "127.0.0.1:0",
            )
            with self.screen(*args):
                self.expect(b"LOCAL ONLY")
                for marker in [
                    b"RX",
                    b"TX",
                    b"1 Devices",
                    b"2 Tasks",
                    b"3 Log",
                    b"following latest",
                ]:
                    self.expect(marker)
                self.expect(b"serial-04", b"/serial-04\r")
                self.expect(b"Alias:", b"tldde")
                self.expect(b"alias matches an ID", b"serial-03\r")
                self.expect(b"Board:", b"\x15" + "测试台".encode() + b"\t")
                self.expect(b"Alias saved", b"Dev Kit\r")
                self.expect(b"Shortcuts", b"?")
                self.expect(b"LOCAL ONLY", b"\x1b")
                self.expect(b"draining", b"q")
                os.write(self.fd, b"q")
            with self.screen(*args):
                self.expect(b"serial-00")
                self.resize(16, 64)
                self.expect("测试台".encode(), b"/dev kit\r")
                self.expect(b"serial-04")
                self.expect(b"Dev Kit")
                self.expect(b"Device details   serial-04", b"\r")
                self.expect(b"LOCAL ONLY", b"\x1b")
                self.expect(b"draining", b"q")
                os.write(self.fd, b"q")

    def test_slow_terminal_does_not_stall_owner(self):
        with self.screen("serve", "--fixture-only", "--bind", "127.0.0.1:0"):
            data = self.expect(b"serial-00")
            endpoint = re.search(rb"127\.0\.0\.1:\d+", data)[0].decode()
            self.resize(65, 180)
            # Fill the PTY output queue without consuming any frames.
            for key in b"jkjkjkjkjkjk":
                os.write(self.fd, bytes([key]))
                time.sleep(0.065)
            result = subprocess.check_output(
                [BIN, "--endpoint", endpoint, "--json", "list"], timeout=2
            )
            self.assertEqual(json.loads(result)["open_attempts"], 0)
            self.proc.terminate()
            self.assertEqual(self.proc.wait(2), 0)

    def test_workspace_navigation_and_resize(self):
        with self.screen("serve", "--fixture-only", "--bind", "127.0.0.1:0"):
            self.expect(b"Selected interface")
            self.expect(b"Serial traffic")
            self.expect(b"fixture:serial-04", b"/serial-04\r")
            self.expect(b"Follow latest", b"\x1b[C")
            self.expect(b"Event details", b"\x1b[C\r")
            self.expect(b"3 Log", b"\x1b")
            self.expect(b"Follow latest", b"\x1b[Z")
            self.expect(b"Edit labels", b"\x1b[De")
            self.expect(b"fixture:serial-04", b"\x1b")
            self.resize(9, 42)
            self.expect(b"2 Tasks", b"t")
            self.expect(b"serial-04", b"d")
            self.resize(26, 118)
            self.expect(b"Selected interface", b"r")
            self.expect(b"fixture:serial-04")
            self.expect(b"draining", b"q")
            os.write(self.fd, b"q")

    def test_wide_tasks_usb_tree_and_log_time(self):
        uid = "aff20bda-9f8b-45c7-893c-c19823506040"
        board = "serial-0123456789abcdef0123"
        common = {
            "group_id": board,
            "usb_path": "1-1.4.3",
            "usb_functions": ["CDC", "CMSIS-DAP"],
            "state": "online",
        }
        data = json.dumps(
            {
                "event": "inventory",
                "v": 1,
                "instance_id": "test",
                "interfaces": [
                    common | {"id": "probe-dap", "kind": "probe"},
                    common
                    | {
                        "id": board,
                        "kind": "serial",
                        "name": "FoBE CMSIS-DAP CDC",
                        "alias": "bench A",
                        "path": "/dev/ttyACM0",
                        "traffic": {"rx_bps": 144, "tx_bps": 75},
                    },
                    {
                        "id": "serial-1234567890abcdef3e2d",
                        "kind": "serial",
                        "name": "USB Single Serial (1a86:55d3)",
                        "usb_model": "1a86:55d3",
                        "usb_path": "1-1.5",
                        "state": "online",
                        "operation": "serial",
                    },
                ],
                "history": [
                    {
                        "id": uid,
                        "state": "succeeded",
                        "interface": board,
                        "archived": True,
                        "created": 1,
                        "finished": 6.3,
                    }
                ],
                "tasks": [],
            }
        ).encode()
        with socket.socket() as server:
            server.bind(("127.0.0.1", 0))
            server.settimeout(4)
            server.listen()
            address = "127.0.0.1:" + str(server.getsockname()[1])
            with self.screen("--endpoint", address, "dashboard"):
                self.resize(55, 260)
                client, _ = server.accept()
                with client, client.makefile("rb") as stream:
                    stream.read(int.from_bytes(stream.read(4), "big"))
                    client.sendall(len(data).to_bytes(4, "big") + data)
                raw = self.expect(b"ttyACM0")
                frame = re.sub(
                    rb"\x1b\[[0-9;]*[a-zA-Z]", b"", raw.split(b"\x1b[H")[-1]
                ).decode()
                self.assertEqual(frame.split("/", 1)[0].strip(), "LabDock")
                row = next(line for line in frame.splitlines() if "5.3s" in line)
                for label in (uid, board, "↶", "✓"):
                    self.assertIn(label, row)
                self.assertNotIn("succeeded", row)
                self.assertIn("Bus 1 › Hub 1 › Hub 4 › Port 3", frame)
                self.assertIn("CDC + CMSIS-DAP", frame)
                device = next(
                    line.split("│")[1]
                    for line in frame.splitlines()
                    if "CDC+DAP" in line
                )
                self.assertEqual(device.split(), ["›", "●", "bench", "A", "CDC+DAP"])
                serial = next(
                    line.split("│")[1]
                    for line in frame.splitlines()
                    if "USB Single" in line
                )
                self.assertEqual(
                    serial.split(), ["◆", "USB", "Single", "Serial", "Serial"]
                )
                self.assertEqual(serial.rindex("Serial"), device.index("CDC+DAP"))
                self.assertIn("2 devices", frame)
                self.assertNotIn("probe-dap", frame)
                self.assertRegex(frame, r"\d\d:\d\d:\d\d  Attached")
                self.assertGreater(frame.count("⢸"), 6)
                self.expect(b"probe-dap", b" ")
                os.write(self.fd, b"q")

    def test_offline_viewer_reconnect_and_pinned_task(self):
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            sock.settimeout(4)
            addr = "127.0.0.1:" + str(sock.getsockname()[1])

            def reply(*ids):
                client, _ = sock.accept()
                with client, client.makefile("rb") as stream:
                    size = int.from_bytes(stream.read(4), "big")
                    request = json.loads(stream.read(size))
                    self.assertTrue(request["include_tasks"])
                    tasks = [
                        {"id": x, "state": "running", "interface": "serial-test"}
                        for x in ids
                    ]
                    msg = json.dumps(
                        {
                            "v": 1,
                            "event": "inventory",
                            "interfaces": [],
                            "tasks": tasks,
                            "history": [
                                {
                                    "id": "saved-job",
                                    "state": "succeeded",
                                    "archived": True,
                                    "interface": "serial-test",
                                    "verification": "rom_md5",
                                }
                            ],
                        }
                    ).encode()
                    client.sendall(len(msg).to_bytes(4, "big") + msg)

            sock.listen()
            with self.screen("--endpoint", addr, "dashboard"):
                # Explicit disconnect is deterministic even if the OS drops a SYN.
                client, _ = sock.accept()
                client.close()
                self.expect(b"STALE")
                reply("recent-job", "older-job")
                self.expect(b"recent-job")
                self.expect(b"saved-job", b"t")
                self.expect(b"pinned", b"j")
                reply("newest-job", "recent-job", "older-job")
                self.expect(b"newest-job")
                self.expect(b"Task details   older-job", b"\r")
                self.expect(b"pinned", b"\x1b")
                self.expect(b"following latest", b"\x1b")
                self.expect(b"Task details   newest-job", b"\r")
                self.expect(b"READ ONLY", b"\x1b")
                os.write(self.fd, b"q")

    def test_owner_and_viewer(self):
        with self.screen("serve", "--fixture-only", "--bind", "127.0.0.1:0"):
            data = self.expect(b"Devices")
            endpoint = re.search(rb"127\.0\.0\.1:\d+", data)[0].decode()
            self.expect(b"No tasks", b"2")
            self.expect(b"Listening", b"3")
            self.resize(14, 86)
            self.expect(b"Alias", b"1/serial-03\re")
            self.expect(b"Bench 3", b"Bench 3\r")
            cmd = [BIN, "--endpoint", endpoint]
            self.assertIn(
                b"Bench 3", subprocess.check_output([*cmd, "list"], timeout=4)
            )
            viewer = Terminal()
            with viewer.screen("--endpoint", endpoint, "dashboard"):
                viewer.expect(b"Bench 3")
                viewer.expect(b"No tasks", b"2")
                os.write(viewer.fd, b"q")
            self.assertIn(
                b"Bench 3", subprocess.check_output([*cmd, "list"], timeout=4)
            )
            self.expect(b"draining", b"q")
            os.write(self.fd, b"q")

    def test_selector_cancel_and_headless(self):
        with self.screen("serve", "--bind", "127.0.0.1:0"):
            self.expect(b"Auto")
            self.expect(b"draining", b"q")
            os.write(self.fd, b"q")
        with self.screen("serve", "--mode", "manual", "--bind", "127.0.0.1:0"):
            self.expect(b"Publish")
            self.expect(b"Search", b"/")
            self.expect(b"Publish", b"\x1b")
            os.write(self.fd, b"q")
        with self.screen(
            "serve", "--fixture-only", "--no-tui", "--bind", "127.0.0.1:0"
        ):
            self.assertNotIn(b"\x1b[", self.expect(b'"ready"'))
            # SIGTERM uses the same cleanup path as an unattended supervisor.
            self.proc.terminate()

    def test_owner_can_restore_paused_device(self):
        identity = "serial-" + "0" * 20
        with (
            tempfile.TemporaryDirectory() as state,
            self.screen(
                "serve",
                "--publish",
                identity,
                "--state-dir",
                state,
                "--bind",
                "127.0.0.1:0",
            ),
        ):
            frame = self.expect(identity.encode())
            address = re.search(rb"127\.0\.0\.1:\d+", frame)[0].decode()

            def published():
                return json.loads(
                    subprocess.check_output(
                        [BIN, "--endpoint", address, "--json", "list"], timeout=4
                    )
                )["interfaces"]

            self.expect(b"Pause USB device", b"p")
            self.expect(b"Enable", b"y")
            self.assertEqual(published(), [])
            self.expect(b"Enable USB device", b"p")
            self.expect(b"Device enabled", b"y")
            self.assertEqual([r["id"] for r in published()], [identity])
            self.expect(b"draining", b"q")
            os.write(self.fd, b"q")

    def test_alias_survives_restart_and_clear(self):
        with tempfile.TemporaryDirectory() as state:
            for before, change in [(None, b"Desk 7"), ("Desk 7", b""), ("", None)]:
                with self.screen(
                    "serve",
                    "--fixture-only",
                    "--state-dir",
                    state,
                    "--bind",
                    "127.0.0.1:0",
                ):
                    frame = self.expect(b"serial-00")
                    addr = re.search(rb"127\.0\.0\.1:\d+", frame)[0].decode()
                    if before is not None:
                        inv = json.loads(
                            subprocess.check_output(
                                [BIN, "--endpoint", addr, "list"], timeout=4
                            )
                        )
                        self.assertEqual(
                            next(
                                r for r in inv["interfaces"] if r["id"] == "serial-03"
                            )["alias"],
                            before,
                        )
                    if change is not None:
                        self.expect(b"Alias:", b"/serial-03\re")
                        self.expect(b"Alias saved", b"\x15" + change + b"\r")
                        self.assertEqual(
                            (Path(state) / "aliases.json").stat().st_mode & 0o777, 0o600
                        )
                    self.expect(b"draining", b"q")
                    os.write(self.fd, b"q")

    def test_composite_and_task_inspector(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            sample = base / "sample.bin"
            sample.write_bytes(b"fixture")
            with self.screen(
                "serve",
                "--fixture-only",
                "--fixture-jobs",
                base / "jobs",
                "--bind",
                "127.0.0.1:0",
            ):
                frame = self.expect(b"serial-00")
                addr = re.search(rb"127\.0\.0\.1:\d+", frame)[0].decode()
                grouped = self.expect(b"fixture-composite", b"/probe-fixture\r")
                self.assertIn(b"serial-30", grouped)
                folded = self.expect(b"serial-30", b" ")
                self.assertNotIn(
                    b"probe-fixture", folded.split(b"\x1b[H")[-1].split(b"\n")[4]
                )
                expanded = self.expect(b"probe-fixture", b" ")
                self.assertIn(
                    b"probe-fixture", expanded.split(b"\x1b[H")[-1].split(b"\n")[4]
                )
                task = json.loads(
                    subprocess.check_output(
                        [
                            BIN,
                            "--endpoint",
                            addr,
                            "--json",
                            "flash",
                            "probe-fixture",
                            "--target",
                            "nrf54l",
                            "--fixture-only",
                            "--image",
                            str(sample) + "@0",
                            "--receipts",
                            base / "receipts",
                            "--wait",
                        ],
                        timeout=6,
                    )
                )
                self.expect(task["id"].encode(), b"2")
                info = self.expect(b"Verification", b"\r")
                self.assertIn(b"synthetic", info)
                self.assertIn(b"7 bytes", info)
                self.assertIn(b"Boot", info)
                self.expect(b"succeeded", b"\x1b")
                self.expect(b"draining", b"q")
                os.write(self.fd, b"q")
