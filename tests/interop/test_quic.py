"""Paired loopback fixtures only. Run against either Cargo feature set."""

import json
import os
import select
import socket
import subprocess
import time
import tty
import unittest
from contextlib import ExitStack, contextmanager
from unittest.mock import patch

import test_admin
from test_service import BIN


class SerialTransport(unittest.TestCase):
    setUp = test_admin.Admin.setUp
    host = test_admin.Admin.host
    call = test_admin.Admin.call
    pairing = test_admin.Admin.pairing
    approve = test_admin.Admin.approve

    def status(self):
        return self.call()["serial_transport"]

    def change(self, enabled, revision=None):
        start = time.monotonic()
        result = self.call(
            "serial_transport",
            revision=revision or self.call()["revision"],
            enabled=enabled,
        )
        self.assertLess(time.monotonic() - start, 3)
        return result

    def enable(self):
        if not self.status()["available"]:
            self.skipTest("requires --features quic")
        self.assertTrue(self.change(True)["ok"])

    def inventory(self):
        return json.loads(subprocess.check_output([BIN, "--json", "list"], timeout=4))

    def idle(self):
        for _ in range(100):
            status = self.status()
            if not status["tcp"] and not status["quic"]:
                return
            time.sleep(0.02)
        self.fail("lease still active")

    @contextmanager
    def bridge(self, *options, index=0, binary=BIN):
        with subprocess.Popen(
            [binary, "bridge", "serial", f"serial-{index:02d}", *options],
            stdout=-1,
            stderr=-1,
        ) as p:
            try:
                self.assertTrue(select.select([p.stdout], [], [], 4)[0])
                banner = p.stdout.readline()
                if not banner:
                    self.fail(p.stderr.read().decode())
                info = json.loads(banner)
                expected = {"path"} if "--pty" in options else {"host", "port"}
                if "--rfc2217" in options:
                    expected.add("url")
                self.assertEqual(set(info), expected | {"controller"})
                yield p, info
            finally:
                if p.poll() is None:
                    p.terminate()
                p.wait(4)

    def reject(self, *options, index=0):
        result = subprocess.run(
            [BIN, "bridge", "serial", f"serial-{index:02d}", *options],
            check=False,
            capture_output=True,
            timeout=4,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, b"")
        return result.stderr

    def test_off_and_policy(self):
        with self.host(paired=True, fixture=True):
            self.approve()
            state = self.status()
            self.assertFalse(state["enabled"] or state["listening"])
            with socket.socket(type=socket.SOCK_DGRAM) as udp:
                udp.bind(("127.0.0.1", state["port"]))
                self.reject("--transport", "quic")
                self.assertEqual(self.inventory()["open_attempts"], 0)
                with self.bridge():
                    self.assertEqual(self.status()["tcp"], 1)
                self.idle()
                self.assertEqual(self.inventory()["open_attempts"], 1)
                expected = "udp_unavailable" if state["available"] else "unavailable"
                self.assertEqual(self.change(True)["error"], expected)
                self.assertFalse((self.state / "serial-quic.json").exists())
            result = subprocess.run(
                [BIN, "bridge", "debug", "probe-fixture", "--transport", "auto"],
                check=False,
                capture_output=True,
                timeout=4,
            )
            self.assertIn(b"requires bridge serial", result.stderr)

    def test_policy_and_adapters(self):
        with self.host(paired=True, fixture=True):
            self.approve()
            self.enable()
            self.assertNotIn("serial_quic_v1", self.inventory())
            opens = 0
            for policy in ("quic", "tcp", "auto"):
                for adapter in ([], ["--pty"], ["--rfc2217"]):
                    with (
                        self.subTest(policy=policy, adapter=adapter),
                        self.bridge("--transport", policy, *adapter) as (proc, banner),
                        ExitStack() as cleanup,
                    ):
                        data = bytes(range(256))
                        if "url" in banner:
                            import serial

                            self.assertEqual(self.inventory()["open_attempts"], opens)
                            port = cleanup.enter_context(
                                serial.serial_for_url(banner["url"], timeout=3)
                            )
                            port.dtr = True
                            port.rts = False
                            port.baudrate = 115200
                            port.reset_input_buffer()
                            port.write(data)
                            self.assertEqual(port.read(len(data)), data)
                        elif "path" in banner:
                            fd = os.open(banner["path"], os.O_RDWR | os.O_NOCTTY)
                            cleanup.callback(os.close, fd)
                            tty.setraw(fd)
                            os.write(fd, data)
                            self.assertTrue(select.select([fd], [], [], 3)[0])
                            self.assertEqual(os.read(fd, len(data)), data)
                            proc.terminate()
                            self.assertEqual(proc.wait(4), 0)
                        else:
                            peer = cleanup.enter_context(
                                socket.create_connection(
                                    (banner["host"], banner["port"]), 3
                                )
                            )
                            peer.sendall(data)
                            self.assertEqual(
                                peer.recv(len(data), socket.MSG_WAITALL), data
                            )
                        opens += 1
                        if "path" not in banner:
                            self.assertEqual(
                                self.status()["tcp" if policy == "tcp" else "quic"], 1
                            )
                    self.idle()
                    self.assertEqual(self.inventory()["open_attempts"], opens)

    def test_persist_busy_and_rollback(self):
        with self.host(paired=True, fixture=True):
            self.approve()
            revision = self.call()["revision"]
            self.enable()
            self.assertEqual(self.change(False, revision)["error"], "conflict")
            with self.bridge() as (_, info):
                self.assertEqual(self.change(False)["error"], "busy")
                with socket.create_connection((info["host"], info["port"]), 3) as s:
                    s.sendall(b"ok")
                    self.assertEqual(s.recv(2), b"ok")
            self.idle()
            receipt = self.state / "test.pending"
            receipt.write_bytes(b"unchanged")
            self.assertEqual(self.change(False)["error"], "busy")
            self.assertEqual(receipt.read_bytes(), b"unchanged")
            receipt.unlink()
        with self.host(paired=True, fixture=True):
            status = self.status()
            self.assertTrue(status["listening"])
            self.assertTrue(self.change(False)["ok"])
            self.assertFalse(self.status()["listening"])
            with socket.socket(type=socket.SOCK_DGRAM) as udp:
                udp.bind(("127.0.0.1", status["port"]))
        with self.host(paired=True, fixture=True):
            self.assertFalse(self.status()["enabled"])

    def test_pty_hangup_releases_before_fresh_echo(self):
        with self.host(paired=True, fixture=True):
            self.approve()
            transports = ["tcp"]
            if self.status()["available"]:
                self.enable()
                transports.append("quic")
            opens = 0
            instance = self.inventory()["instance_id"]
            for transport in transports:
                for generation in range(2):
                    with self.bridge("--transport", transport, "--pty") as (proc, info):
                        fd = os.open(info["path"], os.O_RDWR | os.O_NOCTTY)
                        try:
                            tty.setraw(fd)
                            self.assertEqual(self.status()[transport], 1)
                            data = bytes([opens, generation, 0x7D, 0x7E])
                            self.assertEqual(os.write(fd, data), len(data))
                            reply = bytearray()
                            while len(reply) < len(data):
                                self.assertTrue(select.select([fd], [], [], 2)[0])
                                chunk = os.read(fd, 256)
                                self.assertTrue(chunk)
                                reply.extend(chunk)
                            self.assertEqual(reply, data)
                        finally:
                            os.close(fd)
                        self.assertEqual(proc.wait(2), 0, proc.stderr.read())
                    self.idle()
                    opens += 1
                    inventory = self.inventory()
                    self.assertEqual(inventory["instance_id"], instance)
                    self.assertEqual(inventory["open_attempts"], opens)
                    self.assertFalse(
                        any(i["operation"] for i in inventory["interfaces"])
                    )

    def test_startup_recovery_and_drain(self):
        setting = self.state / "serial-quic.json"
        setting.mkdir()
        with self.host(paired=True, fixture=True):
            self.assertEqual(self.status()["error"], "storage")
            if not self.status()["available"]:
                return
            self.assertEqual(self.change(True)["error"], "storage")
            self.assertFalse(self.status()["listening"])
            setting.rmdir()
            self.approve()
            self.enable()
        with socket.socket(type=socket.SOCK_DGRAM) as udp:
            udp.bind(("127.0.0.1", 0))
            with self.host(
                paired=True, fixture=True, bind=f"127.0.0.1:{udp.getsockname()[1]}"
            ):
                status = self.status()
                self.assertTrue(status["enabled"])
                self.assertFalse(status["listening"])
                self.assertEqual(status["error"], "udp_unavailable")
                udp.close()
                for _ in range(70):
                    if self.status()["listening"]:
                        break
                    time.sleep(0.1)
                self.assertTrue(self.status()["listening"])
                self.assertTrue(
                    self.call("drain", revision=self.call()["revision"])["ok"]
                )
                self.assertEqual(self.change(False)["error"], "busy")

    def test_headless(self):
        args = [
            BIN,
            "serve",
            "--bind",
            "127.0.0.1:0",
            "--fixture-only",
            "--state-dir",
            self.state,
            "--no-tui",
            "--serial-quic",
        ]
        with self.host(paired=True, fixture=True):
            available = self.status()["available"]
            self.approve()
            address = self.address
        conflict = subprocess.run(
            [*args, "--local-admin", "--staging-dir", self.tmp],
            check=False,
            capture_output=True,
            timeout=3,
        )
        self.assertNotEqual(conflict.returncode, 0)
        if not available:
            result = subprocess.run(args, check=False, capture_output=True, timeout=3)
            self.assertIn(b"unavailable", result.stderr)
            return
        args[3] = address
        with subprocess.Popen(args, stdout=-1) as proc:
            try:
                self.assertEqual(
                    json.loads(proc.stdout.readline())["endpoint"], address
                )
                with self.bridge("--transport", "quic"):
                    self.assertEqual(self.inventory()["open_attempts"], 1)
            finally:
                proc.terminate()
                proc.wait(5)
        setting = self.state / "serial-quic.json"
        setting.write_bytes(b"false")
        result = subprocess.run(args, check=False, capture_output=True, timeout=3)
        self.assertIn(b"conflicting", result.stderr)

    def test_shared_limit_and_revocation(self):
        with self.host(paired=True, fixture=True):
            first = self.approve()
            self.enable()
            home = self.home / "second"
            with self.pairing(home, "second") as (req, proc):
                self.assertTrue(
                    self.call(
                        "client",
                        action="approve",
                        revision=self.call()["revision"],
                        id=req["id"],
                        code=req["code"],
                    )["ok"]
                )
                self.assertEqual(proc.wait(4), 0)
            with ExitStack() as sessions:
                a, _ = sessions.enter_context(self.bridge("--transport", "quic"))
                self.assertIn(b"busy", self.reject("--transport", "tcp"))
                with patch.dict(os.environ, XDG_STATE_HOME=str(home)):
                    second, info = sessions.enter_context(
                        self.bridge("--transport", "quic", index=1)
                    )
                for n in range(2, 16):
                    sessions.enter_context(
                        self.bridge("--transport", "tcp" if n % 2 else "quic", index=n)
                    )
                self.assertEqual(self.status()["quic"], 9)
                for policy in ("quic", "tcp"):
                    self.assertIn(b"busy", self.reject("--transport", policy, index=16))
                    self.assertEqual(self.inventory()["open_attempts"], 16)
                self.assertTrue(
                    self.call(
                        "client",
                        revision=self.call()["revision"],
                        action="revoke",
                        id=first,
                    )["ok"]
                )
                self.assertNotEqual(a.wait(4), 0)
                self.assertIn(b"unpaired", self.reject())
                self.assertIsNone(second.poll())
                with socket.create_connection((info["host"], info["port"]), 3) as s:
                    s.sendall(b"ok")
                    self.assertEqual(s.recv(2), b"ok")
            self.idle()

    @unittest.skipUnless(os.getenv("LABDOCK_LUCI_TEST"), "controlled Chromium test")
    def test_packaged_view(self):
        with self.host(paired=True, fixture=True):
            self.approve()
            if not self.status()["available"]:
                self.skipTest("requires --features quic")
            subprocess.run(
                ["node", "tools/lab/luci-transport.cjs", BIN, self.socket],
                timeout=30,
                check=True,
            )


class InterruptedOpen(unittest.IsolatedAsyncioTestCase):
    async def test_only_one_serial_connection_after_partial_read(self):
        import asyncio
        import uuid

        from fixture_peer import close, receive, send

        connections = []

        async def peer(reader, writer):
            connections.append(writer)
            try:
                if len(connections) == 1:
                    self.assertEqual((await receive(reader))["op"], "list")
                    await send(
                        writer,
                        event="inventory",
                        instance_id=str(uuid.uuid4()),
                        fixture_only=True,
                        features=["serial_close_on_gap"],
                    )
                else:
                    await reader.readexactly(5)
                    writer.transport.abort()
            finally:
                await close(writer)

        async with await asyncio.start_server(peer, "127.0.0.1", 0) as server:
            endpoint = f"127.0.0.1:{server.sockets[0].getsockname()[1]}"
            proc = await asyncio.create_subprocess_exec(
                BIN,
                "--endpoint",
                endpoint,
                "bridge",
                "serial",
                "serial-00",
                stdout=-1,
                stderr=-1,
            )
            try:
                stdout, _ = await asyncio.wait_for(proc.communicate(), 5)
                self.assertNotEqual(proc.returncode, 0)
                self.assertFalse(stdout)
                self.assertEqual(len(connections), 2)
            finally:
                if proc.returncode is None:
                    proc.kill()
                    await proc.wait()
