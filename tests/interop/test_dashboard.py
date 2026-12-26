import json
import subprocess
import unittest

from test_service import BIN


class Dashboard(unittest.TestCase):
    def test_read_only_snapshot(self):
        with subprocess.Popen(
            [BIN, "serve", "--fixture-only", "--bind", "127.0.0.1:0", "--no-tui"],
            stdout=subprocess.PIPE,
        ) as host:
            try:
                endpoint = json.loads(host.stdout.readline())["endpoint"]
                cli = [BIN, "--endpoint", endpoint]
                result = subprocess.run(
                    [*cli, "dashboard", "--once"],
                    check=False,
                    capture_output=True,
                    timeout=4,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(b"serial-00", result.stdout)
                self.assertIn(b"probe-fixture", result.stdout)
                self.assertNotIn(b"\x1b", result.stdout)
                row = json.loads(
                    subprocess.check_output(
                        [*cli, "--json", "dashboard", "--once"], timeout=4
                    )
                )
                self.assertEqual(row["open_attempts"], 0)
                self.assertEqual(row["tasks"], [])
                plain = json.loads(
                    subprocess.check_output([*cli, "--json", "list"], timeout=4)
                )
                self.assertNotIn("tasks", plain)
            finally:
                host.terminate()
                host.wait(4)
