from __future__ import annotations

import copy
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_manifest  # noqa: E402


def counts(requests: int, filtered: int) -> dict:
    return {"requests": requests, "entries_filtered": filtered, "keys_kept": 1, "values_taken": 1}


def reconstructed_report() -> dict:
    return {"mode": "reconstructed",
            "configuration": {"views": ["V12", "V4", "V10"], "verification": False},
            "sequence": {"reader_counts": {
                "V12": {"O+": counts(5, 2)},
                "V4": {"N+": counts(5, 3), "O+": counts(5, 3), "D-": counts(8, 0)},
                "V10": {"J+": counts(4, 6)}}}}


def manifest(report: dict, status: str = "complete") -> dict:
    return {"status": status, "errors": [], "runs": [
        {"mode": report["mode"], "repetition": 1, "status": status, "driver": report}]}


class CheckManifestTest(unittest.TestCase):
    def test_a_healthy_unverified_run_passes(self) -> None:
        self.assertEqual(check_manifest.manifest_problems(manifest(reconstructed_report()), False),
                         [])

    def test_verification_must_match_the_request(self) -> None:
        problems = check_manifest.manifest_problems(manifest(reconstructed_report()), True)
        self.assertEqual(len(problems), 1)
        self.assertIn("configuration.verification is False, expected True", problems[0])

    def test_a_failed_run_and_manifest_errors_are_reported(self) -> None:
        broken = manifest(reconstructed_report(), status="failed")
        broken["errors"] = ["RuntimeError: boom"]
        problems = check_manifest.manifest_problems(broken, False)
        self.assertIn("manifest error: RuntimeError: boom", problems)
        self.assertIn("the manifest's status is 'failed'", problems)

    def test_a_filtering_reader_that_filters_nothing_fails(self) -> None:
        report = reconstructed_report()
        report["sequence"]["reader_counts"]["V10"]["J+"] = counts(4, 0)
        self.assertEqual(check_manifest.reader_problems(report), ["V10.J+ has entries_filtered 0"])

    def test_v4_readers_share_their_driving_delta(self) -> None:
        report = copy.deepcopy(reconstructed_report())
        report["sequence"]["reader_counts"]["V4"]["O+"] = counts(5, 2)
        self.assertIn("V4.N+ and V4.O+ differ", check_manifest.reader_problems(report)[0])

    def test_a_view_outside_the_set_is_not_checked_and_native_has_no_readers(self) -> None:
        report = reconstructed_report()
        report["configuration"]["views"] = ["V12"]
        del report["sequence"]["reader_counts"]["V10"]
        self.assertEqual(check_manifest.reader_problems(report), [])
        self.assertEqual(check_manifest.reader_problems({"mode": "native"}), [])


if __name__ == "__main__":
    unittest.main()
