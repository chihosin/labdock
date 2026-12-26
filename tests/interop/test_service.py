import json
import os
import signal
import subprocess
import tempfile
import unittest
from pathlib import Path

BIN = Path(os.getenv("LABDOCK_BIN", "target/debug/labdock")).resolve()


class Service(unittest.TestCase):
    def test_fixture(self):
        with tempfile.TemporaryDirectory() as empty:
            env = {"PATH": "", "HOME": empty}
            with subprocess.Popen(
                [BIN, "serve", "--fixture-only", "--bind", "127.0.0.1:0", "--no-tui"],
                cwd=empty,
                env=env,
                stdout=subprocess.PIPE,
                text=True,
            ) as p:
                try:
                    address = json.loads(p.stdout.readline())["endpoint"]
                    cmd = [BIN, "--endpoint", address, "--json", "list"]
                    result = json.loads(
                        subprocess.check_output(cmd, cwd=empty, env=env, timeout=4)
                    )
                    self.assertEqual(result["event"], "inventory")
                    self.assertEqual(result["fixture_only"], True)
                    self.assertEqual(result["open_attempts"], 0)
                    self.assertTrue(result["instance_id"])
                    self.assertFalse(list(Path(empty).iterdir()))
                    self.assertNotEqual(
                        subprocess.call(
                            [BIN, "serve", "--fixture-only", "--bind", address],
                            timeout=3,
                        ),
                        0,
                    )
                finally:
                    p.send_signal(signal.SIGINT)
                    self.assertEqual(p.wait(4), 0)

    def test_default_automatic_publication(self):
        with subprocess.Popen(
            [BIN, "serve", "--no-tui", "--bind", "127.0.0.1:0"],
            stdout=subprocess.PIPE,
            text=True,
        ) as service:
            try:
                ready = json.loads(service.stdout.readline())
                self.assertFalse(ready["fixture_only"])
                listed = json.loads(
                    subprocess.check_output(
                        [BIN, "--endpoint", ready["endpoint"], "--json", "list"],
                        timeout=5,
                    )
                )
                self.assertEqual(listed["mode"], "auto")
                self.assertEqual(listed["instance_id"], ready["instance_id"])
                self.assertTrue(
                    all(row["operation"] is None for row in listed["interfaces"])
                )
                self.assertTrue(
                    all(
                        row["capabilities"] == ["serial"]
                        for row in listed["interfaces"]
                    )
                )
            finally:
                service.terminate()
                service.wait(4)

    def test_malformed_config_reports_json_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            config = Path(tmp) / "config.json"
            for value in ([], [[]], 42, {"interfaces": False}):
                config.write_text(json.dumps(value))
                result = subprocess.run(
                    [BIN, "--json", "serve", "--config", config, "--port", "0"],
                    capture_output=True,
                    timeout=3,
                )
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertEqual(json.loads(result.stderr)["event"], "error")

    def test_refusal(self):
        for args in (
            ["--mode", "manual", "--no-tui", "--bind", "127.0.0.1:0"],
            ["--fixture-only", "--bind", "0.0.0.0:0"],
            ["--fixture-only", "--bind", "192.168.1.1:0"],
        ):
            self.assertNotEqual(subprocess.call([BIN, "serve", *args], timeout=3), 0)

    def test_physical_admission(self):
        selector = "serial-" + "a" * 20
        for args in (
            ["--publish", selector, "--fixture-only"],
            ["--publish", "serial-00"],
            ["--publish", selector, "--bind", "0.0.0.0:0"],
            ["--publish", selector, "--bind", "100.64.0.1:0"],
            ["--publish", selector, "--bind", "192.168.1.2:0"],
        ):
            result = subprocess.run(
                [BIN, "serve", *args], check=False, capture_output=True, timeout=3
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertNotIn(b"unexpected argument", result.stderr)

    def test_legacy_manual_flags(self):
        with subprocess.Popen(
            [BIN, "serve", "--fixture-only", "--local", "--port", "0"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as host:
            try:
                line = host.stdout.readline()
                self.assertTrue(line)
                self.assertTrue(json.loads(line)["endpoint"].startswith("127.0.0.1:"))
            finally:
                if host.poll() is None:
                    host.terminate()
                host.wait(3)
        for flags in (
            ["--bind", "127.0.0.1:0", "--port", "1234"],
            ["--bind", "100.64.1.1", "--local"],
            ["--fixture-only", "--select", "serial-00"],
            ["--mode", "manual", "--select", "fake", "--config", "ignored"],
        ):
            args = [BIN, "serve", *flags]
            proc = subprocess.run(args, check=False, capture_output=True, timeout=3)
            self.assertNotEqual(proc.returncode, 0)

    def test_shared_state_lock(self):
        from fixture_peer import lock_file

        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "service.lock"
            args = [
                BIN,
                "serve",
                "--fixture-only",
                "--local",
                "--port",
                "0",
                "--state-dir",
                directory,
            ]
            lock = lock_file(path)
            try:
                proc = subprocess.run(args, check=False, capture_output=True, timeout=3)
                self.assertNotEqual(proc.returncode, 0)
                self.assertIn(b"busy", proc.stderr)
            finally:
                lock.close()
            with subprocess.Popen(
                args, stdout=subprocess.PIPE, stderr=subprocess.PIPE
            ) as host:
                try:
                    self.assertTrue(host.stdout.readline())
                    with self.assertRaises(BlockingIOError):
                        lock_file(path)
                finally:
                    if host.poll() is None:
                        host.terminate()
                    host.wait(3)
            lock_file(path).close()
