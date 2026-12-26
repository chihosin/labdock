import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from test_service import BIN


class West(unittest.TestCase):
    def test_isolated_workspace(self):
        source = Path(__file__).resolve().parents[2] / "west"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / ".west").mkdir()
            (root / ".west/config").write_text("[manifest]\npath = project\n")
            shutil.copytree(source, root / "project/west")
            (root / "project/west.yml").write_text(
                "manifest:\n  projects: []\n  self:\n    path: project\n    west-commands: west/commands.yml\n"
            )

            def invoke(binary, *args):
                return subprocess.run(
                    ["west", "labdock", *args],
                    cwd=root,
                    timeout=8,
                    env=os.environ
                    | {
                        "LABDOCK_BINARY": str(binary),
                        "WEST_CONFIG_SYSTEM": os.devnull,
                        "WEST_CONFIG_GLOBAL": os.devnull,
                    },
                    capture_output=True,
                    text=True,
                )

            unrelated = root / "labdock"
            unrelated.write_text("#!/bin/sh\necho labdock 1.2.3\n")
            unrelated.chmod(0o700)
            for wrong in ("labdock", "/usr/bin/true", unrelated):
                self.assertNotEqual(invoke(wrong, "--version").returncode, 0)
            result = invoke(BIN, "--version")
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(
                result.stdout, subprocess.check_output([BIN, "--version"], text=True)
            )
            with subprocess.Popen(
                [BIN, "serve", "--fixture-only", "--no-tui", "--bind", "127.0.0.1:0"],
                cwd=root,
                stdout=subprocess.PIPE,
                text=True,
            ) as fixture:
                try:
                    import json

                    ready = json.loads(fixture.stdout.readline())
                    endpoint = ready["endpoint"]
                    for args in (
                        ["--endpoint", endpoint, "--json", "list"],
                        [
                            "--endpoint",
                            endpoint,
                            "--json",
                            "serial",
                            "serial-02",
                            "--command",
                            "test",
                            "--duration",
                            "0.1",
                        ],
                        [
                            "--endpoint",
                            endpoint,
                            "--json",
                            "serial",
                            "absent",
                            "--duration",
                            "0.1",
                        ],
                    ):
                        wrapped = invoke(BIN, *args)
                        direct = subprocess.run(
                            [BIN, *args],
                            cwd=root,
                            text=True,
                            capture_output=True,
                            timeout=5,
                        )
                        self.assertEqual(
                            wrapped.returncode, direct.returncode, wrapped.stderr
                        )
                        self.assertEqual(wrapped.stderr, direct.stderr)

                        def rows(stdout):
                            rows = [json.loads(line) for line in stdout.splitlines()]
                            for row in rows:
                                row.pop("inventory_us", None)
                            return rows

                        self.assertEqual(rows(wrapped.stdout), rows(direct.stdout))
                        if args[-1] == "list":
                            self.assertEqual(
                                rows(wrapped.stdout)[0]["instance_id"],
                                ready["instance_id"],
                            )
                finally:
                    fixture.terminate()
                    self.assertEqual(fixture.wait(timeout=4), 0)
