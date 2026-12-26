import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from test_service import BIN


class Labels(unittest.TestCase):
    def test_saved_labels_do_not_redirect_offline_or_ambiguous_selectors(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "labels.json"
            labels = {
                "version": 1,
                "interfaces": {
                    "serial-01": {"alias": "Bench A", "board": "uart"},
                    "serial-02": {"alias": "old"},
                    "offline": {"alias": "old"},
                },
                "devices": {
                    "usb-x": {
                        "interfaces": ["probe-offline", "serial-offline"],
                        "alias": "group",
                    }
                },
            }
            path.write_text(json.dumps(labels))
            args = [
                BIN,
                "serve",
                "--fixture-only",
                "--bind",
                "127.0.0.1:0",
                "--labels",
                path,
            ]
            with subprocess.Popen(
                args, stdout=subprocess.PIPE, stderr=subprocess.PIPE
            ) as p:
                try:
                    ready = p.stdout.readline()
                    self.assertTrue(ready)
                    address = json.loads(ready)["endpoint"]
                    cli = [BIN, "--endpoint", address, "--json"]
                    inv = json.loads(subprocess.check_output([*cli, "list"], timeout=3))
                    first, second = [
                        i
                        for i in inv["interfaces"]
                        if i["id"] in ("serial-01", "serial-02")
                    ]
                    self.assertEqual(first["alias"], "Bench A")
                    self.assertEqual(first["board"], "uart")
                    self.assertTrue(second["alias_ambiguous"])
                    for selector, reason in [
                        ("old", "ambiguous"),
                        ("group", "ambiguous"),
                        ("missing", "not_found"),
                        ("Bench A", None),
                    ]:
                        result = subprocess.run(
                            [
                                *cli,
                                "serial",
                                selector,
                                "--command",
                                "hello",
                                "--duration",
                                "0.1",
                            ],
                            capture_output=True,
                            check=False,
                            timeout=3,
                        )
                        if reason:
                            self.assertNotEqual(result.returncode, 0)
                            self.assertIn(reason.encode(), result.stderr)
                        else:
                            self.assertEqual(result.returncode, 0, result.stderr)
                            self.assertIn(b"aGVsbG8K", result.stdout)
                finally:
                    if p.poll() is None:
                        p.terminate()
                    p.wait(3)
            for bad in ("serial-01", "serial-12", " padded", "bad\n"):
                labels["interfaces"]["serial-01"]["alias"] = bad
                path.write_text(json.dumps(labels))
                result = subprocess.run(
                    args, check=False, capture_output=True, timeout=3
                )
                self.assertNotEqual(result.returncode, 0)
