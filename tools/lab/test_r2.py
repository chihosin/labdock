import unittest

from r2_report import analyze
from service_serial import check_reply


class Target(unittest.TestCase):
    def test_missing_smp_reply(self):
        for data in (b"", b"boot log", b"\x06\t"):
            with self.assertRaisesRegex(ValueError, "missing SMP reply"):
                check_reply(data, 1, b"0123456789abcdef")

    def setUp(self):
        echo = dict(
            operation="r2-echo",
            baud=115200,
            termios_restored=True,
            initial_baud_code=13,
            dtr_rts_during_open=6,
            ns=[9000000] * 20,
        )
        self.obs = dict(
            operation="r2-ficr",
            part=0x54B15,
            variant=0x41414330,
            ram_kib=256,
            rram_kib=1524,
            cpuid=0x411FD210,
            ap_idr=0x84770001,
            dpidr=0x6BA02477,
            targetid=0x289,
            watch_before=[0, 1, 0, 1],
            watch_after=[0, 1, 0, 1],
            entry=0,
            exit=0,
            running=True,
            reset_seen=False,
            system_reset=False,
            cause_before=0,
            cause_after=0,
            before=echo,
            after=echo,
            disconnected=True,
            power_released=True,
        )

    def test_verify_exit_and_identity(self):
        self.assertFalse(analyze(self.obs)["hardware_qualified"])
        self.assertFalse(analyze(dict(self.obs, targetid=0x001C0289))["hardware_qualified"])
        for change in [
            dict(targetid=0x101C0289),
            dict(part=0),
            dict(variant=0x41414142),
            dict(ram_kib=128),
            dict(ap_idr=0x14770005),
            dict(exit=1 << 17),
            dict(watch_before=[0] * 4),
            dict(cause_after=64),
            dict(disconnected=False),
            dict(power_released=False),
            dict(reset_seen=True),
        ]:
            with self.assertRaises(ValueError):
                analyze(self.obs | change)

    def test_reset_needs_independent_status(self):
        obs = self.obs | dict(
            operation="r2-system-reset",
            system_reset=True,
            reset_seen=True,
            cause_after=64,
            termios_restored=True,
            dtr_rts_during_open=6,
            initial_baud_code=13,
            bytes_observed=0,
            startup_marker=False,
        )
        self.assertFalse(analyze(obs)["uart_boot_banner"])
        for change in [
            dict(targetid=0x001C0289),
            dict(reset_seen=False),
            dict(exit=1 << 25),
            dict(termios_restored=False),
            dict(startup_marker=True),
        ]:
            with self.assertRaises(ValueError):
                analyze(obs | change)

    def test_post_observation_requires_same_device_and_released_power(self):
        from r2_report import compare_exit

        case = dict(run="first", selection={"serial_sha256": "a" * 64})
        post = dict(case, run="second")
        reset = dict(
            self.obs,
            operation="r2-system-reset",
            system_reset=True,
            reset_seen=True,
            cause_after=64,
            termios_restored=True,
            dtr_rts_during_open=6,
            initial_baud_code=13,
            bytes_observed=500,
            startup_marker=True,
        )
        follow = dict(
            self.obs,
            cause_before=64,
            cause_after=64,
            initial_ctrl=64,
            final_ctrl=64,
            targetid=0x201C0289,
        )
        self.assertTrue(compare_exit(case, reset, post, follow)["matching_exit"])
        for original, current, change in [
            (case, case, {}),
            (case, dict(post, selection={}), {}),
            (case, post, dict(initial_ctrl=0xF0000040)),
            (case, post, dict(final_ctrl=0x10000040)),
            (case, post, dict(watch_before=[0] * 4, watch_after=[0] * 4)),
            (case, post, dict(cpuid=0x410FD214)),
        ]:
            with self.assertRaises(ValueError):
                compare_exit(original, reset, current, follow | change)
