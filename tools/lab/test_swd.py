import unittest

from swd_report import compare


class SWD(unittest.TestCase):
    def test_same_number_of_verified_words(self):
        trials = [dict(packets=n, ns=n * 123) for n in [8, 1, 1, 8] * 8]
        obs = dict(
            operation="r2-swd-id",
            dpidr=0x6BA02477,
            requested_hz=4000000,
            reads_per_trial=8,
            disconnected=True,
            trials=trials,
        )
        self.assertEqual(compare(obs)["faster_pairs"], 16)
        for change in [
            dict(disconnected=False),
            dict(dpidr=0),
            dict(trials=trials[:-1]),
            dict(trials=trials[1:] + trials[:1]),
            dict(reads_per_trial=1),
        ]:
            with self.assertRaises(ValueError):
                compare(obs | change)

    def test_grouped_screen_requires_both_margin_and_pair_wins(self):
        for grouped, wins, expected in [
            (90, 16, False),
            (89, 11, False),
            (89, 12, True),
        ]:
            with self.subTest(grouped=grouped, wins=wins):
                rows = []
                for pair in range(16):
                    group = dict(packets=1, ns=grouped if pair < wins else 101)
                    single = dict(packets=8, ns=100)
                    rows.extend([group, single] if pair % 2 else [single, group])
                obs = dict(
                    operation="r2-swd-id",
                    dpidr=0x6BA02477,
                    requested_hz=4000000,
                    reads_per_trial=8,
                    disconnected=True,
                    trials=rows,
                )
                result = compare(obs)
                self.assertEqual(result["faster_pairs"], wins)
                self.assertEqual(result["retain_for_study"], expected)

    def test_echo_and_debug_must_belong_to_one_board(self):
        import json
        import tempfile
        from pathlib import Path

        from gates import digest
        from swd_report import report

        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            manifest = {"remote": "e" * 64}
            for name in ["before", "swd", "after"]:
                base = dict(
                    case="B01A", run=name, profile="L", digest=manifest["remote"]
                )
                if name == "swd":
                    operation = dict(
                        operation="r2-swd-id",
                        requested_hz=4000000,
                        dpidr=0x6BA02477,
                        disconnected=True,
                        reads_per_trial=8,
                        trials=[dict(packets=n, ns=n * 10) for n in [8, 1, 1, 8] * 8],
                    )
                else:
                    operation = dict(
                        operation="r2-echo",
                        baud=115200,
                        ns=[5000000] * 20,
                        termios_restored=True,
                        dtr_rts_during_open=6,
                        initial_baud_code=13,
                    )
                case = base | dict(
                    selection=dict(
                        serial_sha256="a" * 64, bus=1, address=4, tty=0, port="1-2"
                    ),
                    fixture=operation["operation"],
                )
                if name != "swd":
                    case["baud"] = 115200
                raw = json.dumps(case).encode()
                manifest[name + ".json"] = digest(raw)
                (root / f"{name}.json").write_bytes(raw)
                (root / f"run-{name}.json").write_text(
                    json.dumps(
                        base | dict(hardware_qualified=False, observation=operation)
                    )
                )
            (root / "manifest.json").write_text(json.dumps(manifest))
            self.assertFalse(report(root)["hardware_qualified"])
            c6 = dict(serial_sha256="b" * 64, bus=1, address=3, tty=1, port="1-3")
            tdobase = base | dict(run="c6")
            tdo = json.dumps(tdobase | dict(fixture="esp-tdo", selection=c6)).encode()
            manifest["tdo.json"] = digest(tdo)
            (root / "manifest.json").write_text(json.dumps(manifest))
            (root / "tdo.json").write_bytes(tdo)
            obs = dict(
                operation="esp-tdo",
                base_khz=24000,
                div_min=1,
                div_max=255,
                tdo_high=0,
                ns=[90000] * 100,
            )
            (root / "run-tdo.json").write_text(
                json.dumps(tdobase | dict(hardware_qualified=False, observation=obs))
            )
            with self.assertRaises(ValueError):
                report(root)
            with self.assertRaises(ValueError):
                report(root, c6 | dict(tty=3))
            self.assertEqual(report(root, c6)["tdo"]["ms"]["count"], 100)
            case["selection"]["address"] = 5
            raw = json.dumps(case).encode()
            manifest["after.json"] = digest(raw)
            (root / "after.json").write_bytes(raw)
            (root / "manifest.json").write_text(json.dumps(manifest))
            with self.assertRaises(ValueError):
                report(root, c6)

    def test_probe_readback_alone_cannot_prove_reset(self):
        from swd_report import pin_evidence

        state = dict(
            operation="r2-pin-reset",
            dpidr=0x6BA02477,
            targetid=0x00000289,
            termios_restored=True,
            dtr_rts_during_open=6,
            pin_levels=[1, 0, 1],
            disconnected=True,
            bytes_observed=200,
            startup_marker=True,
        )
        self.assertTrue(pin_evidence(state)["boot_observed"])
        self.assertFalse(
            pin_evidence(state | dict(startup_marker=False))["boot_observed"]
        )
        for changes in [
            dict(targetid=0x001C0289),
            dict(targetid=0x10000289),
            dict(disconnected=False),
            dict(termios_restored=False),
            dict(pin_levels=[1, 1, 1]),
            dict(bytes_observed=0),
        ]:
            with self.assertRaises(ValueError):
                pin_evidence(state | changes)

    def test_pin_samples_describe_the_probe_only(self):
        from swd_report import pin_samples

        obs = dict(
            operation="r2-pins",
            dpidr=0x6BA02477,
            targetid=0x289,
            disconnected=True,
            samples=[3] * 8,
        )
        self.assertEqual(pin_samples(obs)["high_count"], 0)
        self.assertEqual(pin_samples(obs | dict(samples=[128] * 8))["high_count"], 8)
        for change in [
            dict(samples=[255] * 7),
            dict(samples=[256] * 8),
            dict(targetid=0),
            dict(disconnected=False),
        ]:
            with self.assertRaises(ValueError):
                pin_samples(obs | change)
