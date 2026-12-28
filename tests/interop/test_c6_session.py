import hashlib
import json
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

from test_service import BIN


class Session(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.run_id = str(uuid.uuid4())
        self.receipts = self.root / "receipts"
        self.receipts.mkdir(mode=0o700)
        self.case = self.root / "case.json"
        self.trace = self.root / "trace"
        stub = self.root / "ssh"
        stub.write_text("""#!/bin/sh
echo "$@" >>args
while read -r run seq op; do
    echo "$run $seq $op" >>trace
    if [ "$FAIL" = loss ] && [ "$op" = step ]; then exit 1; fi
    if [ "$FAIL" = stale ]; then seq=42; fi
    if [ "$FAIL" = crash ] && [ "$op" = step ]; then kill -9 "$PPID"; exit 1; fi
    case "$op" in
        open|exit) data='{"count":8,"errors":0,"watch":[0,0,0,262144],"reset":0,"reset_status":0,"heartbeat":[10,11]}' ;;
        read|packed) data='{"count":8,"errors":0,"heartbeat":12}' ;;
        *) data='{}' ;;
    esac
    printf '{"run":"%s","seq":%s,"op":"%s","host_ns":10,"data":%s}\\n' "$run" "$seq" "$op" "$data"
    if [ "$op" = exit ]; then
        printf '{"case":"B01A","profile":"L","digest":"eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee","run":"%s","observation":{"released":true},"hardware_qualified":false}\\n' "$run"
        exit 0
    fi
done
""")
        stub.chmod(0o700)

    def execute(self, *args, host="lab.example", fail=""):
        self.case.write_text(
            json.dumps(
                dict(
                    case="B01A",
                    profile="L",
                    fixture="c6-session",
                    digest="e" * 64,
                    run=self.run_id,
                    selection=dict(
                        tty=0, bus=1, address=2, port="1-1", serial_sha256="a" * 64
                    ),
                    policy=dict(
                        step="--step" in args,
                        compare_reads="--compare-reads" in args,
                        samples=2,
                        count=8,
                        watch=[0, 0, 0, 1 << 18],
                    ),
                )
            )
        )
        return subprocess.run(
            [
                BIN,
                "--json",
                "lab",
                "c6",
                "--ssh",
                host,
                "--case-file",
                self.case,
                "--receipts",
                self.receipts,
                *args,
            ],
            env={"PATH": str(self.root), "FAIL": fail},
            cwd=self.root,
            capture_output=True,
            text=True,
            timeout=5,
        )

    def test_read_only_by_default(self):
        p = self.execute()
        self.assertEqual(p.returncode, 0, p.stderr)
        r = json.loads(p.stdout)
        self.assertEqual(
            [s["op"] for s in r["samples"]],
            ["open", "ping", "read", "ping", "read", "exit"],
        )
        self.assertTrue(all(s["elapsed_ns"] >= s["host_ns"] for s in r["samples"]))
        self.assertFalse(r["hardware_qualified"])
        args = (self.root / "args").read_text()
        self.assertIn("StrictHostKeyChecking=yes", args)
        self.assertIn("ForwardAgent=no", args)
        self.assertIn("/tmp/labdock-" + self.run_id, args)
        self.assertIn(
            "--case-sha256 " + hashlib.sha256(self.case.read_bytes()).hexdigest(), args
        )
        self.assertEqual(
            json.loads((self.receipts / (self.run_id + ".json")).read_text()), r
        )
        self.assertNotEqual(self.execute().returncode, 0)
        self.run_id = str(uuid.uuid4())
        self.assertEqual(self.execute().returncode, 0)
        self.assertEqual(len((self.root / "args").read_text().splitlines()), 2)

    def test_loss_never_replays_step(self):
        p = self.execute("--step", fail="loss")
        self.assertNotEqual(p.returncode, 0)
        self.assertIn("uncertain", json.loads(p.stderr)["message"])
        self.assertEqual(len((self.root / "args").read_text().splitlines()), 1)
        self.assertEqual(self.trace.read_text().count(" step\n"), 1)

    def test_stale_reply_cancels_step(self):
        self.assertNotEqual(self.execute("--step", fail="stale").returncode, 0)
        self.assertEqual(len(self.trace.read_text().splitlines()), 1)

    def test_no_shell_injection(self):
        for host in ["-oControlMaster=yes", "host;date", "bad alias"]:
            self.assertNotEqual(self.execute(host=host).returncode, 0)
        self.assertFalse((self.root / "args").exists())

    def test_paired_reads_keep_one_exchange_and_no_steps(self):
        p = self.execute("--compare-reads")
        self.assertEqual(p.returncode, 0, p.stderr)
        rows = json.loads(p.stdout)["samples"]
        self.assertEqual(
            [r["op"] for r in rows], ["open", "ping", "read", "ping", "packed", "exit"]
        )
        self.assertTrue(
            all(a["sent_ns"] < b["sent_ns"] for a, b in zip(rows, rows[1:]))
        )

    def test_persistent_unknown_across_alias_and_new_window(self):
        self.assertNotEqual(self.execute("--step", fail="crash").returncode, 0)
        pending = list(self.receipts.glob("*.pending"))
        self.assertEqual(pending, [self.receipts / ("c6-" + "a" * 64 + ".pending")])
        self.assertEqual(json.loads(pending[0].read_text())["run"], self.run_id)
        self.run_id = str(uuid.uuid4())
        self.assertNotEqual(self.execute("--step", host="other-alias").returncode, 0)
        self.assertEqual(len((self.root / "args").read_text().splitlines()), 1)
        self.assertEqual(self.trace.read_text().count(" step\n"), 1)

    def test_private_receipts_required(self):
        self.receipts.chmod(0o755)
        self.assertNotEqual(self.execute("--step").returncode, 0)
        self.assertFalse(self.trace.exists())

    def test_missing_instruction_record_is_uncertain(self):
        p = self.execute("--step")
        self.assertNotEqual(p.returncode, 0)
        self.assertIn("uncertain", json.loads(p.stderr)["message"])
        self.assertEqual(len(list(self.receipts.glob("*.pending"))), 1)
        self.assertFalse(list(self.receipts.glob("*.json")))
