"""Tests of measure.py's checks and defaults; none starts a driver."""
import copy
import hashlib
import tempfile
import unittest
from argparse import Namespace
from pathlib import Path

import measure


def arguments(**changed) -> Namespace:
    values = {"memory_model": "budgets", "memtable_mib": None, "compaction_jobs": None,
              "prefetch_window": 1, "cache_bytes": None, "memory_target_bytes": 512 * measure.MIB}
    return Namespace(**{**values, **changed})


class MemoryTest(unittest.TestCase):
    def test_budgets_takes_the_memtable_out_of_the_cache(self) -> None:
        args = arguments()
        measure.resolve_memory(args)
        self.assertEqual((args.memtable_mib, args.compaction_jobs, args.cache_bytes),
                         (64, 2, 448 * measure.MIB))
        self.assertEqual(measure.memory_flags(args), ["--memory-model", "budgets", "--memtable-mib",
                                                      "64", "--compaction-jobs", "2"])

    def test_stock_passes_no_memory_flag(self) -> None:
        args = arguments(memory_model="rss")
        measure.resolve_memory(args)
        self.assertEqual(args.cache_bytes, args.memory_target_bytes)
        self.assertEqual(measure.memory_flags(args), [])

    def test_impossible_memory_options_are_refused(self) -> None:
        for changed in [{"memory_model": "rss", "memtable_mib": 64},
                        {"memory_model": "rss", "compaction_jobs": 2},
                        {"prefetch_window": -1}, {"compaction_jobs": 0}, {"memtable_mib": 0},
                        {"memtable_mib": 256}]:
            with self.subTest(changed), self.assertRaises(SystemExit):
                measure.resolve_memory(arguments(**changed))

    def test_the_load_cache_is_a_share_of_the_available_memory(self) -> None:
        gib = measure.GIB
        self.assertEqual(measure.load_cache_bytes(16 * gib, 2), 6 * gib)
        self.assertEqual(measure.load_cache_bytes(1, 2), 2 * measure.MIB)
        self.assertEqual(measure.load_cache_bytes(None, 2), measure.LOAD_CACHE_FALLBACK_BYTES)

    def test_available_memory_reads_meminfo(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "meminfo"
            self.assertIsNone(measure.available_memory(path))
            path.write_text("MemTotal:  9 kB\nMemAvailable:   4 kB\n")
            self.assertEqual(measure.available_memory(path), 4096)


class ReportTest(unittest.TestCase):
    def setUp(self) -> None:
        self.args = arguments()
        measure.resolve_memory(self.args)
        self.report = {"mode": "native", "configuration": {
            "views": ["V2"], "cache_bytes": 448 * measure.MIB,
            "memory_target_bytes": 512 * measure.MIB, "memory_model": "budgets",
            "memtable_mib": 64, "compaction_jobs": 2, "prefetch_window": 1,
            "front_code_byte_keys": True, "elide_value_headers": True, "index_prefix_filter": None, "verified": False}}

    def problems(self, report: dict) -> list:
        return measure.report_problems(report, self.args, "native", ["V2"])

    def test_a_report_of_the_asked_settings_has_no_problem(self) -> None:
        self.assertEqual(self.problems(self.report), [])

    def test_each_setting_that_differs_or_is_missing_is_a_problem(self) -> None:
        for key in self.report["configuration"]:
            changed, missing = copy.deepcopy(self.report), copy.deepcopy(self.report)
            changed["configuration"][key] = "other"
            del missing["configuration"][key]
            for report in (changed, missing):
                with self.subTest(key):
                    self.assertEqual(len(self.problems(report)), 1)

    def test_another_mode_is_a_problem(self) -> None:
        self.assertEqual(len(self.problems({**self.report, "mode": "reconstructed"})), 1)

    def test_a_driver_is_named_by_its_digest(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "driver"
            path.write_bytes(b"x" * (measure.MIB + 1))
            self.assertEqual(measure.sha256(path), hashlib.sha256(path.read_bytes()).hexdigest())


if __name__ == "__main__":
    unittest.main()
