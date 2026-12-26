import unittest

from router import cold, local


class Router(unittest.TestCase):
    def test_cold_recomputes_ratios(self):
        data = dict(elapsed_s=1, verified_bytes=1 << 20, wire_bytes=1 << 20)
        pair = dict(
            raw=data,
            v2=dict(data, elapsed_s=2, wire_bytes=(1 << 20) + 16 * 22),
            ratio=1,
        )
        self.assertEqual(cold([pair] * 5)["ratio"]["p50"], 0.5)
        data["verified_bytes"] -= 1
        with self.assertRaises(ValueError):
            cold([pair] * 5)

    def test_stops_on_restoration_failure_or_incomplete_sampling(self):
        echo = dict(
            operation="r2-echo",
            baud=115200,
            termios_restored=True,
            dtr_rts_during_open=6,
            ns=[1000] * 20,
        )
        self.assertEqual(local(echo)["ms"]["p95"], 0.001)
        for bad in (
            dict(ns=[1000] * 19),
            dict(termios_restored=False),
            dict(dtr_rts_during_open=4),
        ):
            with self.assertRaises(ValueError):
                local(echo | bad)
