"""Exercise the Rust service lifecycle with only CLI clients and a synthetic device."""

import json
import signal
import subprocess
import tempfile
import time
import unittest
from contextlib import contextmanager
from pathlib import Path

from test_service import BIN


class Restart(unittest.TestCase):
    def test_drain_and_reopen_without_replaying_a_job(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            env = {"PATH": "", "HOME": tmp}
            receipts = root / "receipts"
            state = root / "state"
            state.mkdir(mode=0o700)
            image = root / "sample.bin"
            image.write_bytes(b"sample")

            @contextmanager
            def service(endpoint, stage):
                with subprocess.Popen(
                    [
                        BIN,
                        "serve",
                        "--fixture-only",
                        "--no-tui",
                        "--bind",
                        endpoint,
                        "--state-dir",
                        state,
                        "--fixture-jobs",
                        root / stage,
                    ],
                    stdout=-1,
                    cwd=tmp,
                    env=env,
                ) as proc:
                    try:
                        import select

                        self.assertTrue(select.select([proc.stdout], [], [], 4)[0])
                        yield proc, json.loads(proc.stdout.readline())
                    finally:
                        if proc.poll() is None:
                            proc.terminate()
                        try:
                            self.assertEqual(proc.wait(4), 0)
                        except subprocess.TimeoutExpired:
                            proc.kill()
                            raise

            def run(*args):
                return subprocess.run(
                    [BIN, "--endpoint", address, "--json", *args],
                    env=env,
                    cwd=tmp,
                    capture_output=True,
                    timeout=5,
                )

            def success(*args):
                result = run(*args)
                self.assertEqual(result.returncode, 0, result.stderr)
                return json.loads(result.stdout)

            with service("127.0.0.1:0", "first") as (server, initial):
                address = initial["endpoint"]
                before = success("list")
                task = success(
                    "flash",
                    "probe-fixture",
                    "--target",
                    "nrf54l",
                    "--fixture-only",
                    "--image",
                    f"{image}@0",
                    "--receipts",
                    receipts,
                    "--wait",
                )
                self.assertEqual(task["state"], "succeeded")
                server.send_signal(signal.SIGUSR1)
                deadline = time.monotonic() + 4
                while not success("list")["draining"]:
                    self.assertLess(time.monotonic(), deadline)
                denied = run("serial", "serial-01", "--command", "refuse")
                self.assertNotEqual(denied.returncode, 0)
                self.assertIn(b"busy", denied.stderr)
                query = ["job", task["id"], "--receipts", receipts]
                self.assertEqual(success(*query), task)
                receipt = receipts / (task["id"] + ".json")
                original = receipt.read_bytes()

            with service(address, "second") as (_, current):
                self.assertEqual(current["endpoint"], address)
                self.assertNotEqual(current["instance_id"], initial["instance_id"])
                after = success("list")
                self.assertFalse(after["draining"])
                self.assertEqual(
                    {x["id"] for x in before["interfaces"]},
                    {x["id"] for x in after["interfaces"]},
                )
                rejected = run(*query)
                self.assertNotEqual(rejected.returncode, 0)
                self.assertIn(b"instance_changed", rejected.stderr)
                self.assertEqual(receipt.read_bytes(), original)
                self.assertEqual(success("list")["fixture_starts"], 0)
