"""Recovery from an earlier physical instance with no attached test hardware."""

import json
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

from fixture_peer import task_fingerprint
from test_service import BIN


class RestartHistory(unittest.TestCase):
    def test_previous_instance_requires_matching_journal_and_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            board = "serial-" + "a" * 20
            uid, previous = str(uuid.uuid4()), str(uuid.uuid4())
            files = [{"address": 0, "format": "bin", "size": 4096, "sha256": "d" * 64}]
            options = {"target": "esp32s3"}
            fp = task_fingerprint(board, files, options)
            task = {
                "id": uid,
                "interface": board,
                "files": files,
                "options": options,
                "fixture_only": False,
                "fingerprint": fp,
                "state": "succeeded",
                "verification": "rom_md5",
                "programmed": True,
                "created": 10,
                "finished": 11,
            }
            request = {
                "operation": "program",
                "run": uid,
                "fingerprint": fp,
                "instance_id": previous,
                "serial_sha256": "b" * 64,
            }
            (root / f"{uid}.request").write_text(json.dumps(request))
            result = root / f"{uid}.json"
            result.write_text(
                json.dumps(
                    {"v": 1, "event": "task", "instance_id": previous, "task": task}
                )
            )
            with subprocess.Popen(
                [
                    BIN,
                    "serve",
                    "--no-tui",
                    "--bind",
                    "127.0.0.1:0",
                    "--state-dir",
                    root,
                ],
                stdout=subprocess.PIPE,
            ) as host:
                try:
                    address = json.loads(host.stdout.readline())["endpoint"]
                    ip, port = address.split(":")
                    store = root / "local"
                    store.mkdir(mode=0o700)
                    path = store / result.name
                    receipt = {
                        "version": 1,
                        "task_id": uid,
                        "instance_id": previous,
                        "endpoint": [ip, int(port)],
                        "state": "accepted",
                        "interface": board,
                        "files": files,
                        "options": options,
                        "fixture_only": False,
                        "fingerprint": fp,
                        "managed_esp": True,
                    }
                    path.write_text(json.dumps(receipt))
                    path.chmod(0o600)
                    cmd = [BIN, "--endpoint", address, "--json"]
                    job = [*cmd, "job", uid, "--receipts", store, "--wait"]
                    saved = path.read_bytes()

                    def refused():
                        p = subprocess.run(
                            job, check=False, capture_output=True, timeout=4
                        )
                        self.assertNotEqual(p.returncode, 0)
                        self.assertFalse(p.stdout)
                        self.assertEqual(path.read_bytes(), saved)

                    marker = root / ("c6-" + "b" * 64 + ".pending")
                    marker.write_text(json.dumps(request))
                    refused()
                    marker.unlink()
                    doc = result.read_bytes()
                    result.write_text("{}")
                    refused()
                    result.write_bytes(doc)
                    req = root / f"{uid}.request"
                    for bad in [
                        {"instance_id": str(uuid.uuid4())},
                        {"fingerprint": "0" * 64},
                    ]:
                        req.write_text(json.dumps(request | bad))
                        refused()
                    req.write_text(json.dumps(request))
                    p = subprocess.run(job, check=False, capture_output=True, timeout=4)
                    self.assertEqual(p.returncode, 0, p.stderr)
                    self.assertEqual(json.loads(p.stdout), task)
                    updated = json.loads(path.read_bytes())
                    self.assertEqual(updated["state"], "succeeded")
                    self.assertEqual(updated["instance_id"], previous)
                    dashboard = json.loads(
                        subprocess.check_output(
                            [*cmd, "dashboard", "--once"], timeout=4
                        )
                    )
                    self.assertEqual(dashboard["tasks"], [])
                    self.assertEqual(dashboard["history"][0]["id"], uid)
                    self.assertNotIn("controller", dashboard["history"][0])
                    self.assertEqual(result.read_bytes(), doc)
                finally:
                    host.terminate()
                    host.wait(timeout=5)
