from __future__ import annotations

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_manifest  # noqa: E402


def row(reader: str, consumers: str, requests: int, filtered: int, by_view: dict) -> dict:
    return {"reader": reader, "consumers": consumers, "requests": requests,
            "entries_filtered": filtered, "keys_kept": 1, "values_taken": 1,
            "requests_by_view": by_view}


def reconstructed_report() -> dict:
    """Every view built: `O+` is shared by V12 and V4, the chain `V3+V10+V5+V18` is one consumer,
    and `J+`'s every-line source is shared by V3 and V5."""
    return {"mode": "reconstructed",
            "configuration": {"views": ["V3", "V12", "V4", "V10", "V5", "V18"],
                              "verification": False},
            "sequence": {"reader_counts": [
                row("C+", "V3+V10+V5+V18", 3, 0, {"V3+V10+V5+V18": 3}),
                row("O-", "V3+V10+V5+V18", 3, 0, {"V3+V10+V5+V18": 3}),
                row("J+", "V3+V10+V5+V18", 9, 6, {"V3+V5+V18": 9, "V10": 4}),
                row("L-", "V3+V12+V10+V5+V18", 9, 0, {"V3+V10+V5+V18": 9, "V12": 5}),
                row("O+", "V12+V4", 6, 5, {"V12": 5, "V4": 3}),
                row("N+", "V4", 3, 3, {"V4": 3}),
                row("D-", "V4", 8, 0, {"V4": 8}),
                row("S+", "V18", 6, 0, {"V18": 6}),
                row("Q-", "V18", 8, 0, {"V18": 8})]}}


def set_row(report: dict, reader: str, **fields: object) -> None:
    """Changes fields of one reader's row."""
    next(r for r in report["sequence"]["reader_counts"] if r["reader"] == reader).update(fields)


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
        set_row(report, "J+", entries_filtered=0)
        self.assertEqual(check_manifest.reader_problems(report), ["J+ has entries_filtered 0"])

    def test_the_orders_reader_must_filter_when_v12_or_v4_is_built(self) -> None:
        report = reconstructed_report()
        set_row(report, "O+", entries_filtered=0)
        self.assertEqual(check_manifest.reader_problems(report), ["O+ has entries_filtered 0"])

    def test_v4s_source_of_the_orders_reader_matches_n_plus(self) -> None:
        report = reconstructed_report()
        set_row(report, "O+", requests_by_view={"V12": 5, "V4": 2})
        self.assertEqual(check_manifest.reader_problems(report),
                         ["N+ and O+'s V4 source differ: requests 3 and 2"])

    def test_with_v4_alone_on_the_orders_reader_the_filtered_entries_match_too(self) -> None:
        report = reconstructed_report()
        report["configuration"]["views"] = ["V4"]
        report["sequence"]["reader_counts"] = [
            row("O+", "V4", 3, 3, {"V4": 3}), row("L-", "V4", 0, 0, {"V4": 0}),
            row("N+", "V4", 3, 3, {"V4": 3}), row("D-", "V4", 8, 0, {"V4": 8})]
        report["sequence"]["reader_counts"].pop(1)   # `L-` is not V4's reader
        self.assertEqual(check_manifest.reader_problems(report), [])
        set_row(report, "O+", entries_filtered=2)
        self.assertIn("N+ and O+ differ", check_manifest.reader_problems(report)[0])

    def test_d_minus_filters_nothing_and_requests_at_least_n_plus(self) -> None:
        report = reconstructed_report()
        set_row(report, "D-", entries_filtered=1, requests=2, requests_by_view={"V4": 2})
        self.assertEqual(check_manifest.reader_problems(report),
                         ["D- has entries_filtered 1, expected 0",
                          "D- has 2 requests, fewer than N+'s 3"])

    def test_the_union_lies_between_the_largest_source_and_their_sum(self) -> None:
        report = reconstructed_report()
        set_row(report, "L-", requests=3)
        self.assertEqual(check_manifest.reader_problems(report),
                         ["L- has 3 requests, outside its sources {'V3+V10+V5+V18': 9, 'V12': 5}"])
        set_row(report, "L-", requests=15)
        self.assertIn("outside its sources", check_manifest.reader_problems(report)[0])

    def test_a_source_of_a_view_that_is_not_built_is_reported(self) -> None:
        report = reconstructed_report()
        report["configuration"]["views"] = ["V3", "V12", "V4"]
        self.assertIn("J+.requests_by_view names V10, which is not built",
                      check_manifest.reader_problems(report))

    def test_a_reader_reported_twice_or_without_sources_is_reported(self) -> None:
        report = reconstructed_report()
        report["sequence"]["reader_counts"].append(row("D-", "V4", 8, 0, {"V4": 8}))
        self.assertIn("reader D- is reported twice", check_manifest.reader_problems(report))
        set_row(report, "C+", requests_by_view={})
        self.assertIn("C+.requests_by_view is {}", check_manifest.reader_problems(report))

    def test_v18s_readers_filter_nothing_and_q_minus_requests_at_least_s_plus(self) -> None:
        report = reconstructed_report()
        self.assertEqual(check_manifest.reader_problems(report), [])
        set_row(report, "S+", entries_filtered=2, requests=9, requests_by_view={"V18": 9})
        set_row(report, "Q-", entries_filtered=1)
        self.assertEqual(check_manifest.reader_problems(report),
                         ["S+ has entries_filtered 2, expected 0",
                          "Q- has entries_filtered 1, expected 0",
                          "Q- has 8 requests, fewer than S+'s 9"])
        set_row(report, "S+", entries_filtered=0, requests=0, requests_by_view={"V18": 0})
        self.assertIn("S+ has no requests", check_manifest.reader_problems(report))

    def test_a_view_outside_the_set_is_not_checked_and_native_has_no_readers(self) -> None:
        report = reconstructed_report()
        report["configuration"]["views"] = ["V12"]
        report["sequence"]["reader_counts"] = [
            row("O+", "V12", 5, 2, {"V12": 5}), row("L-", "V12", 5, 0, {"V12": 5})]
        self.assertEqual(check_manifest.reader_problems(report), [])
        self.assertEqual(check_manifest.reader_problems({"mode": "native"}), [])


if __name__ == "__main__":
    unittest.main()
