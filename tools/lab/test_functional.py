import unittest

from functional import release_inputs, validate_tests


class Functional(unittest.TestCase):
    def test_incomplete_suite_does_not_pass(self):
        validate_tests("Ran 75 tests in 1s\n\nOK\n", 75)
        for log in (
            "",
            "Ran 74 tests in 1s\nOK",
            "Ran 75 tests in 1s\nOK (skipped=1)",
            "Ran 75 tests in 1s\nFAILED",
        ):
            with self.assertRaises(ValueError):
                validate_tests(log, 75)

    def test_provenance(self):
        data = {"source_sha256": "src", "lock_sha256": "lock"}
        release_inputs(data, "src", "lock")
        for source, lock in [("other", "lock"), ("src", "other")]:
            with self.assertRaises(ValueError):
                release_inputs(data, source, lock)

    def test_inherited_cases_are_counted_for_each_target(self):
        import tempfile
        from pathlib import Path

        from functional import discovery_count

        with tempfile.TemporaryDirectory() as path:
            case = Path(path) / "test_pair.py"
            case.write_text(
                "import unittest\nclass C6(unittest.TestCase):\n    def test_step(self): pass\nclass C3(C6): pass\n"
            )
            old = Path(path) / "reference_old.py"
            old.write_text("import missing_optional_sdk_for_test\n")
            self.assertEqual(discovery_count(path), 2)
            with self.assertRaises(ValueError):
                discovery_count(path, pattern="reference_*.py")
            old.write_text(case.read_text())
            self.assertEqual(discovery_count(path, pattern="reference_*.py"), 2)
            case.write_text("import module_that_does_not_exist\n")
            with self.assertRaises(ValueError):
                discovery_count(path)

    def test_rust_replay_rejects_ignored_and_empty_suites(self):
        from functional import validate_rust

        result = (
            "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out"
        )
        validate_rust(result)
        for log in [
            "",
            result.replace("3 passed", "0 passed"),
            result.replace("0 ignored", "1 ignored"),
            result.replace("0 filtered", "3 filtered"),
        ]:
            with self.assertRaises(ValueError):
                validate_rust(log)
