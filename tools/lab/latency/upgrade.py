"""Run with PYTHONPATH=tests/interop and two local, independently built CLIs."""

import json
import socket
import subprocess
import sys
import unittest
import uuid
from unittest.mock import patch

import test_admin


class Upgrade(unittest.TestCase):
    setUp = test_admin.Admin.setUp
    host = test_admin.Admin.host
    call = test_admin.Admin.call
    pairing = test_admin.Admin.pairing
    approve = test_admin.Admin.approve

    def test_state(self):
        with patch.object(test_admin, "BIN", old), self.host(paired=True):
            self.approve()
            address = self.address
        credentials = next(self.home.rglob("hosts.json"))
        receipts = credentials.parent / "receipts"
        receipts.mkdir(mode=0o700)
        sentinel = self.completed_receipt(receipts)
        saved = {
            p: p.read_bytes()
            for p in [credentials, self.state / "clients.json", sentinel]
        }
        for server in (old, new, old, new):
            with (
                patch.object(test_admin, "BIN", server),
                self.host(paired=True, bind=address),
            ):
                for client in (old, new):
                    inventory = json.loads(
                        subprocess.check_output([client, "--json", "list"], timeout=6)
                    )
                    self.assertEqual(inventory["event"], "inventory")
                    self.assertEqual(inventory["instance_id"], self.call()["instance"])
                if server == new:
                    status = self.call()
                    self.assertTrue(
                        self.call(
                            "serial_transport",
                            revision=status["revision"],
                            enabled=not status["serial_transport"]["enabled"],
                        )["ok"]
                    )
                else:
                    with socket.socket(type=socket.SOCK_DGRAM) as udp:
                        udp.bind(("127.0.0.1", int(address.split(":")[1])))
            self.assertTrue(all(p.read_bytes() == b for p, b in saved.items()))

    def completed_receipt(self, folder):
        image = self.tmp / "fixture.bin"
        image.write_bytes(b"abc")
        task = str(uuid.uuid4())
        with subprocess.Popen(
            [
                old,
                "serve",
                "--fixture-only",
                "--bind",
                "127.0.0.1:0",
                "--fixture-jobs",
                self.tmp / "jobs",
            ],
            stdout=-1,
        ) as p:
            try:
                endpoint = json.loads(p.stdout.readline())["endpoint"]
                options = ["--endpoint", endpoint, "--json"]
                subprocess.check_output(
                    [
                        old,
                        *options,
                        "flash",
                        "probe-fixture",
                        "--target",
                        "nrf54l",
                        "--task-id",
                        task,
                        "--image",
                        str(image) + "@0x1000",
                        "--fixture-only",
                        "--receipts",
                        folder,
                    ],
                    timeout=6,
                )
                path = folder / (task + ".json")
                original = None
                for binary in (old, new, old):
                    result = subprocess.check_output(
                        [binary, *options, "job", task, "--wait", "--receipts", folder],
                        timeout=6,
                    )
                    self.assertEqual(json.loads(result)["state"], "succeeded")
                    if original is None:
                        original = path.read_bytes()
                    self.assertEqual(path.read_bytes(), original)
                return path
            finally:
                p.terminate()

    def test_bridge(self):
        for server in (old, new):
            with patch.object(test_admin, "BIN", server), self.host(fixture=True):
                for client in (old, new):
                    with subprocess.Popen(
                        [
                            client,
                            "--endpoint",
                            self.address,
                            "bridge",
                            "serial",
                            "serial-00",
                        ],
                        stdout=-1,
                    ) as p:
                        try:
                            info = json.loads(p.stdout.readline())
                            self.assertEqual(set(info), {"host", "port", "controller"})
                            with socket.create_connection(
                                (info["host"], info["port"]), 3
                            ) as s:
                                s.sendall(b"verified")
                                self.assertEqual(
                                    s.recv(8, socket.MSG_WAITALL), b"verified"
                                )
                            self.assertEqual(p.wait(4), 0)
                        finally:
                            if p.poll() is None:
                                p.terminate()


if __name__ == "__main__":
    old, new = sys.argv[1:]
    unittest.main(argv=[sys.argv[0]])
