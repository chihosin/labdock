import hashlib
import unittest

from esp_recovery import check_observer, classify
from gates import digest


class Recovery(unittest.TestCase):
    def test_observer_grant_is_bound_to_the_original_chip_and_range(self):
        action = {"target": "esp32c3", "size": 262144, "address": 0}
        legacy = {"type": "esp_rom_reset", "size": 262144}
        bound = legacy | {"wake_target": "esp32c3", "address": 0}
        for grant in [
            legacy,
            bound,
            legacy | {"address": 0},
            legacy | {"wake_target": "esp32c3"},
        ]:
            check_observer(action, grant)
        for change in [
            {"type": "esp_program"},
            {"wake_target": "esp32c6"},
            {"address": 4096},
            {"size": 4096},
            {"extra": True},
        ]:
            with self.assertRaises(ValueError):
                check_observer(action, bound | change)
        for target in ("esp32s3", "esp32c6"):
            check_observer(action | {"target": target}, bound | {"wake_target": target})
        with self.assertRaises(ValueError):
            check_observer(action | {"target": "esp32s3"}, bound)

    def test_compare_whole_range_without_authorizing_replay(self):
        image = b"b" * 4096
        old = hashlib.md5(b"a" * 4096).hexdigest()
        new = hashlib.md5(image).hexdigest()
        action = {
            "type": "esp_program",
            "target": "esp32c3",
            "address": 0,
            "size": 4096,
            "previous_md5": old,
            "sha256": digest(image),
        }
        observed = {
            "chip": "esp32c3",
            "address": 0,
            "size": 4096,
            "md5": old,
            "reset": True,
        }
        self.assertEqual(classify(action, observed, image), "original")
        self.assertEqual(classify(action, observed | {"md5": new}, image), "requested")
        for change in [
            {"chip": "esp32s3"},
            {"address": 4096},
            {"size": 8192},
            {"md5": "f" * 32},
            {"reset": False},
        ]:
            with self.assertRaises(ValueError):
                classify(action, observed | change, image)
        with self.assertRaises(ValueError):
            classify(action, observed, image[:-1])
        with self.assertRaises(ValueError):
            classify(action | {"previous_md5": new}, observed | {"md5": new}, image)


class InterruptedTail(unittest.TestCase):
    def test_only_exact_partial_block_sequence_with_intact_application(self):
        from esp_recovery import interrupted_tail

        original = b"z" * 4096 + b"\xff" * 12288
        low, high = b"x" * 8192, b"y" * 4096

        def sample(count):
            image = (
                original[:4096] + low[:count] + original[4096 + count : -4096] + high
            )
            return [
                hashlib.md5(part).hexdigest()
                for part in (image, image[:4096], image[4096:-4096], image[-4096:])
            ]

        def check(observed):
            return interrupted_tail(original, low, high, observed)

        self.assertEqual(check(sample(3072)), 3072)
        for count in (0, 500, len(low)):
            with self.assertRaises(ValueError):
                check(sample(count))
        for i in range(4):
            data = sample(3072)
            data[i] = "0" * 32
            with self.assertRaises(ValueError):
                check(data)
        with self.assertRaises(ValueError):
            interrupted_tail(original.replace(b"\xff", b"q"), low, high, sample(3072))
