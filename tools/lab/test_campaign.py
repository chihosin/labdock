import unittest

from gates import campaign, paired_ms


class Evidence(unittest.TestCase):
    def test_scope(self):
        required = {("B08", f, "D") for f in ("C3", "C6", "S3-0", "S3-1")}
        entry = dict(
            digest="a" * 64,
            status="pass",
            process_count=2,
            sampled_count=2,
            unresolved_peaks=0,
            errors=0,
            profile="D",
            physical=True,
            duration_s=60,
            route=[dict(kind="direct", s=30 * i) for i in range(3)],
            case="B08",
            approved_limit="ref",
            reference_sha256="b" * 64,
        )
        rows = [entry | dict(fixture=f) for _, f, _ in sorted(required)]
        campaign(rows, entry["digest"], required)
        for change in [
            dict(digest="c" * 64),
            dict(status="blocked"),
            dict(sampled_count=1),
            dict(approved_limit=None),
            dict(reference_sha256=None),
            dict(reference_sha256="g" * 64),
            dict(reference_sha256="A" * 64),
            dict(errors=1),
            dict(physical=False),
            dict(route=[dict(kind="DERP", s=0), dict(kind="direct", s=60)]),
        ]:
            with self.assertRaises(ValueError):
                campaign([rows[0] | change, *rows[1:]], entry["digest"], required)
        with self.assertRaises(ValueError):
            campaign(rows[:-1], entry["digest"], required)

    def test_excess(self):
        row = dict(id=1, echo_id=1, errors=0, elapsed_ms=12, echo_ms=10, backend_ms=5)
        self.assertEqual(paired_ms([row])["p95"], -3)
        with self.assertRaises(ValueError):
            paired_ms([row, row])

    def test_serial_sequence(self):
        from workload import block, verify

        for rate in [115200, 460800, 921600]:
            data = block(2, 37, rate // 500)
            self.assertEqual(len(data), rate // 500)
            self.assertEqual(verify(2, 37, data), len(data))
            for channel, index, received in [
                (1, 37, data),
                (2, 38, data),
                (2, 37, data[:-1] + bytes([data[-1] ^ 1])),
            ]:
                with self.assertRaises(ValueError):
                    verify(channel, index, received)
