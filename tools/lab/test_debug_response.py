import unittest

from debug_response import summarize


class DebugResponse(unittest.TestCase):
    def test_excludes_execution_wait_and_stall_notices(self):
        rows = [
            {
                "event": "running",
                "elapsed_us": 100,
                "driver_us": 10,
                "running_ms": 1500,
            },
            {"event": "waiting_for_reply", "elapsed_ms": 1000},
            {
                "event": "stopped",
                "reason": "step",
                "elapsed_us": 36000,
                "driver_us": 20000,
            },
            {
                "event": "stopped",
                "reason": "breakpoint",
                "elapsed_us": 34000,
                "driver_us": 18000,
                "wait_ms": 7000,
            },
        ]
        report = summarize(rows)
        self.assertEqual(report["step"]["median_us"], 36000)
        self.assertEqual(report["step"]["median_driver_us"], 20000)
        self.assertEqual(report["breakpoint_hit"]["max_us"], 34000)
        self.assertEqual(report["breakpoint_hit"]["wait_ms"], [7000])
        with self.assertRaises(ValueError):
            summarize([rows[2] | {"driver_us": 36001}])

    def test_slowest_reply_keeps_its_own_driver_time_without_payload(self):
        rows = [
            {"event": "memory", "elapsed_us": 18000, "driver_us": 10000, "seq": 1},
            {
                "event": "memory",
                "elapsed_us": 164000,
                "driver_us": 18000,
                "seq": 2,
                "bytes": [7],
            },
            {"event": "memory", "elapsed_us": 47000, "driver_us": 32000, "seq": 3},
        ]
        self.assertEqual(
            summarize(rows)["memory"]["slowest"],
            {
                "seq": 2,
                "elapsed_us": 164000,
                "driver_us": 18000,
                "outside_driver_us": 146000,
            },
        )

    def test_arm_reads_keep_stop_reason_separate_from_command(self):
        row = {
            "event": "stopped",
            "reason": "step",
            "op": "read",
            "driver_us": 5,
            "elapsed_us": 20,
        }
        self.assertEqual(list(summarize([row])), ["read"])
