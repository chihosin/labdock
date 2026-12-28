import hashlib
import json
import subprocess
import tempfile
import unittest
import uuid
from pathlib import Path

from test_service import BIN


class R2(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.receipts = self.root / "receipts"
        self.receipts.mkdir(mode=0o700)
        self.trace = self.root / "trace"
        self.case = dict(
            case="B01A",
            profile="L",
            run=str(uuid.uuid4()),
            fixture="r2-system-reset",
            digest="b" * 64,
            selection=dict(tty=1, bus=1, address=4, port="1-2", serial_sha256="d" * 64),
        )
        self.obs = dict(
            operation="r2-system-reset",
            dpidr=0x6BA02477,
            targetid=0x289,
            initial_ctrl=64,
            final_ctrl=64,
            termios_restored=True,
            dtr_rts_during_open=6,
            variant=0x41414330,
            cpuid=0x411FD210,
            ap_idr=0x84770001,
            entry=0,
            exit=0,
            cause_before=0,
            cause_after=0,
            part=0x54B15,
            ram_kib=256,
            rram_kib=1524,
            system_reset=True,
            power_released=True,
            watch_before=[0, 0, 0, 0],
            watch_after=[0, 0, 0, 0],
            running=True,
            reset_seen=True,
            startup_marker=True,
            bytes_observed=130,
            initial_baud_code=13,
            disconnected=True,
        )
        for name in ("before", "after"):
            self.obs[name] = dict(
                operation="r2-echo",
                initial_baud_code=13,
                baud=115200,
                ns=[100] * 20,
                termios_restored=True,
                dtr_rts_during_open=6,
            )
        stub = self.root / "ssh"
        stub.write_text("""#!/bin/sh
echo "$@" >>args
read -r run seq op || exit 2
echo "$run $seq $op" >>trace
if [ "$FAIL" = crash ]; then kill -9 "$PPID"; exit 1; fi
if [ "$FAIL" = lost ]; then exit 1; fi
echo "$REPLY"
if [ "$FAIL" = close ]; then exit 1; fi
exit 0
""")
        stub.chmod(0o700)

    def execute(self, *, flag=True, host="lab.example", fail=""):
        case = self.root / "case.json"
        case.write_text(json.dumps(self.case))
        report = {k: self.case[k] for k in ("case", "profile", "run", "digest")}
        report.update(observation=self.obs, hardware_qualified=False)
        return subprocess.run(
            [
                BIN,
                "--json",
                "lab",
                "r2",
                "--ssh",
                host,
                "--case-file",
                case,
                "--receipts",
                self.receipts,
                *(["--system-reset"] if flag else []),
            ],
            cwd=self.root,
            env={"PATH": str(self.root), "REPLY": json.dumps(report), "FAIL": fail},
            capture_output=True,
            text=True,
            timeout=5,
        )

    def test_exact_case_and_one_instruction(self):
        p = self.execute()
        self.assertEqual(p.returncode, 0, p.stderr)
        run = self.case["run"]
        self.assertEqual(self.trace.read_text(), f"{run} 0 r2-system-reset\n")
        args = (self.root / "args").read_text()
        self.assertIn(
            "--case-sha256 "
            + hashlib.sha256((self.root / "case.json").read_bytes()).hexdigest(),
            args,
        )
        self.assertIn("StrictHostKeyChecking=yes", args)
        self.assertEqual(
            json.loads((self.receipts / f"{run}.json").read_text()),
            json.loads(p.stdout),
        )
        self.assertNotEqual(self.execute().returncode, 0)
        self.assertFalse(list(self.receipts.glob("*.pending")))
        self.assertEqual(len(self.trace.read_text().splitlines()), 1)

    def test_case_alone_cannot_reset(self):
        self.assertNotEqual(self.execute(flag=False).returncode, 0)
        self.assertNotEqual(self.execute(host="-oProxyCommand=false").returncode, 0)
        self.case["fixture"] = "r2-pins"
        self.assertNotEqual(self.execute().returncode, 0)
        self.assertFalse((self.root / "args").exists())

    def assert_fenced(self, fail=""):
        self.assertNotEqual(self.execute(fail=fail).returncode, 0)
        self.assertEqual(
            list(self.receipts.glob("*.pending")),
            [self.receipts / ("r2-" + "d" * 64 + ".pending")],
        )
        self.case["run"] = str(uuid.uuid4())
        self.assertNotEqual(self.execute(host="alias").returncode, 0)
        self.assertEqual(len(self.trace.read_text().splitlines()), 1)
        self.assertFalse(list(self.receipts.glob("*.json")))

    def test_no_reset_evidence_is_uncertain(self):
        self.obs["reset_seen"] = False
        self.assert_fenced()

    def test_failed_disconnect_is_uncertain(self):
        self.obs["disconnected"] = False
        self.assert_fenced()

    def test_crash_is_uncertain(self):
        self.assert_fenced("crash")

    def test_lost_reply_is_uncertain(self):
        self.assert_fenced("lost")

    def test_failed_ssh_close_is_uncertain(self):
        self.assert_fenced("close")

    def test_ficr_only_never_requests_a_reset(self):
        self.case["fixture"] = "r2-ficr"
        self.obs.update(operation="r2-ficr", system_reset=False, reset_seen=False)
        p = self.execute(flag=False)
        self.assertEqual(p.returncode, 0, p.stderr)
        self.assertTrue(self.trace.read_text().endswith(" 0 r2-ficr\n"))

    def test_unconfirmed_power_is_uncertain(self):
        self.obs["power_released"] = False
        self.assert_fenced()

    def test_changed_watchdog_is_uncertain(self):
        self.obs["watch_after"][0] = 1
        self.assert_fenced()

    def test_missing_echo_cannot_clear_the_reservation(self):
        self.obs["after"]["ns"].pop()
        self.assert_fenced()

    def test_retired_pin_path_is_rejected(self):
        self.case["fixture"] = "r2-pin-reset"
        self.assertNotEqual(self.execute().returncode, 0)
        self.assertFalse(self.trace.exists())

    def test_different_cpu_cannot_be_acknowledged(self):
        self.obs["cpuid"] = 0x410FD214
        self.assert_fenced()

    def test_active_power_readback_overrides_success_flag(self):
        self.obs["final_ctrl"] = 0xF0000040
        self.assert_fenced()

    def test_banner_without_uart_bytes_cannot_confirm_reset(self):
        self.obs["bytes_observed"] = 0
        self.assert_fenced()

    def test_changed_initial_baud_cannot_confirm_release(self):
        self.obs["after"]["initial_baud_code"] = 4098
        self.assert_fenced()

    def test_observation_must_not_change_reset_cause(self):
        self.case["fixture"] = "r2-ficr"
        self.obs.update(
            operation="r2-ficr", system_reset=False, reset_seen=False, cause_after=64
        )
        self.assertNotEqual(self.execute(flag=False).returncode, 0)
        self.assertEqual(len(list(self.receipts.glob("*.pending"))), 1)
        self.assertFalse(list(self.receipts.glob("*.json")))
