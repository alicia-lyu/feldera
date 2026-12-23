from __future__ import annotations

from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_manifest  # noqa: E402


def row(reader: str, consumers: str, requests: int, sources: dict) -> dict:
    """A reader's row; `sources` maps a label to `(requests, entries_filtered)`."""
    return {"reader": reader, "consumers": consumers, "requests": requests,
            "keys_kept": 1, "values_taken": 1,
            "sources": {label: {"requests": asked, "entries_filtered": filtered}
                        for label, (asked, filtered) in sources.items()}}


def reconstructed_report() -> dict:
    """Every view built: `O+` is shared by V12 and V4, the chain `V3+V10+V5+V18+V7+V8` is one
    consumer, `J+`'s every-line source is shared by V3, V5, V18 and V8, `C+` also has V22's and
    V13's sources, `O-` V13's (its two, counted as one), and V22's `N+` and `D-` have the names of
    V4's."""
    return {"mode": "reconstructed",
            "configuration": {"views": ["V3", "V12", "V4", "V10", "V5", "V18", "V7", "V8", "V22", "V13", "V21"],
                              "verification": False},
            "sequence": {"reader_counts": [
                row("C+", "V3+V10+V5+V18+V7+V8+V22+V13", 6,
                    {"V3+V10+V5+V18+V7+V8": (3, 0), "V22": (4, 0), "V13": (4, 0)}),
                row("O-", "V3+V10+V5+V18+V7+V8+V13", 7,
                    {"V3+V10+V5+V18+V7+V8": (3, 0), "V13": (7, 0)}),
                row("J+", "V3+V10+V5+V18+V7+V8", 9, {"V3+V5+V18+V8": (9, 0), "V10": (4, 6), "V7": (5, 3)}),
                row("L-", "V3+V12+V10+V5+V18+V7+V8+V21", 12,
                    {"V3+V10+V5+V18+V7+V8": (9, 0), "V12": (5, 0), "V21": (6, 2)}),
                row("O+", "V12+V4+V21", 7, {"V12": (5, 2), "V4": (3, 3), "V21": (3, 3)}),
                row("N+", "V4", 3, {"V4": (3, 3)}),
                row("D-", "V4", 8, {"V4": (8, 0)}),
                row("S+", "V18", 6, {"V18": (6, 0)}),
                row("Q-", "V18", 8, {"V18": (8, 0)}),
                row("N+", "V22", 4, {"V22": (4, 0)}),
                row("D-", "V22", 7, {"V22": (7, 0)}),
                row("LO-", "V21", 6, {"V21": (6, 0)}),
                row("P+", "V21", 3, {"V21": (3, 0)}),
                row("N+", "V21", 6, {"V21": (6, 0)}),
                row("D-", "V21", 6, {"V21": (6, 0)}),
                row("LO+", "V21", 6, {"V21": (6, 0)})]}}


def set_source(report: dict, reader: str, label: str, **fields: object) -> None:
    """Changes fields of one source of one reader; the source's label tells readers of one name
    apart (`N+` of V4 and of V22)."""
    next(r for r in report["sequence"]["reader_counts"]
         if r["reader"] == reader and label in r["sources"])["sources"][label].update(fields)


def set_row(report: dict, reader: str, consumers: str | None = None, **fields: object) -> None:
    """Changes fields of one reader's row, the first of that name (or of those consumers)."""
    next(r for r in report["sequence"]["reader_counts"]
         if r["reader"] == reader and consumers in (None, r["consumers"])).update(fields)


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

    def test_each_filtering_source_must_filter_whatever_the_other_sources_of_its_reader_do(
            self) -> None:
        for reader, label, _view in check_manifest.FILTERING_SOURCES:
            report = reconstructed_report()
            set_source(report, reader, label, entries_filtered=0)
            problems = [problem for problem in check_manifest.reader_problems(report)
                        if problem.endswith("has entries_filtered 0")]
            # Only this source is named: the other filters of its reader are not hidden by it.
            self.assertEqual(problems, [f"{reader}'s source {label} has entries_filtered 0"])

    def test_the_every_line_source_of_the_chain_is_not_required_to_filter(self) -> None:
        report = reconstructed_report()
        set_source(report, "J+", "V3+V5+V18+V8", entries_filtered=0)
        set_source(report, "L-", "V12", entries_filtered=0)
        self.assertEqual(check_manifest.reader_problems(report), [])

    def test_v4s_source_of_the_orders_reader_matches_n_plus(self) -> None:
        report = reconstructed_report()
        set_source(report, "O+", "V4", requests=2, entries_filtered=1)
        set_row(report, "O+", requests=5)
        self.assertEqual(check_manifest.reader_problems(report),
                         ["N+ and O+'s V4 source differ: requests 3 and 2",
                          "N+ and O+'s V4 source differ: entries_filtered 3 and 1"])

    def test_n_plus_and_the_v4_source_match_beside_v12_on_the_orders_reader(self) -> None:
        # Before 2026-12-19 the filtered half held only if V4 alone fed `O+`.
        report = reconstructed_report()
        self.assertEqual(report["sequence"]["reader_counts"][4]["consumers"], "V12+V4+V21")
        self.assertEqual(check_manifest.reader_problems(report), [])

    def test_v4_alone_passes(self) -> None:
        report = reconstructed_report()
        report["configuration"]["views"] = ["V4"]
        report["sequence"]["reader_counts"] = [
            row("O+", "V4", 3, {"V4": (3, 3)}), row("N+", "V4", 3, {"V4": (3, 3)}),
            row("D-", "V4", 8, {"V4": (8, 0)})]
        self.assertEqual(check_manifest.reader_problems(report), [])

    def test_the_readers_that_take_requests_must_have_some(self) -> None:
        report = reconstructed_report()
        for reader, view in check_manifest.REQUESTING_READERS:
            set_source(report, reader, view, requests=0)
        set_row(report, "N+", "V4", requests=0)
        problems = check_manifest.reader_problems(report)
        for reader in ("N+", "D-", "S+", "Q-", "C+"):
            self.assertIn(f"{reader} has no requests", problems)
        # Each of V22's three sources is checked on its own: V4's `N+` and `D-` are not V22's.
        report = reconstructed_report()
        set_source(report, "N+", "V22", requests=0)
        set_row(report, "N+", "V22", requests=0)
        self.assertEqual(check_manifest.reader_problems(report), ["N+ has no requests"])

    def test_the_union_lies_between_the_largest_source_and_their_sum(self) -> None:
        report = reconstructed_report()
        set_row(report, "L-", requests=3)
        self.assertEqual(check_manifest.reader_problems(report),
                         ["L- has 3 requests, outside its sources' [9, 5, 6]"])
        # V22's and V13's sources of `C+` count in the union too: 4 requests, above the chain's 3.
        report = reconstructed_report()
        set_row(report, "C+", requests=3)
        self.assertEqual(check_manifest.reader_problems(report),
                         ["C+ has 3 requests, outside its sources' [3, 4, 4]"])
        set_row(report, "L-", requests=15)
        self.assertIn("outside its sources", check_manifest.reader_problems(report)[0])

    def test_a_source_that_sums_two_does_not_bound_the_union_from_below(self) -> None:
        # V21's two sources on `L-` (late lines of `dL`, and `dO`) are one label with the sum of
        # their requests, which can exceed the union when both ask for the same order.
        report = reconstructed_report()
        set_source(report, "L-", "V21", requests=100)
        set_row(report, "L-", requests=15)
        self.assertEqual(check_manifest.reader_problems(report), [])
        # Other sources still bound it.
        set_row(report, "L-", requests=3)
        self.assertEqual(len(check_manifest.reader_problems(report)), 1)

    def test_a_source_of_a_view_that_is_not_built_is_reported(self) -> None:
        report = reconstructed_report()
        report["configuration"]["views"] = ["V3", "V12", "V4"]
        self.assertIn("J+.sources names V10, which is not built",
                      check_manifest.reader_problems(report))

    def test_a_missing_source_is_reported_once(self) -> None:
        report = reconstructed_report()
        del next(r for r in report["sequence"]["reader_counts"]
                 if r["reader"] == "O+")["sources"]["V4"]
        set_row(report, "O+", requests=5)
        self.assertEqual(check_manifest.reader_problems(report), ["O+ has no source V4"])

    def test_a_reader_reported_twice_or_without_sources_is_reported(self) -> None:
        report = reconstructed_report()
        report["sequence"]["reader_counts"].append(row("D-", "V4", 8, {"V4": (8, 0)}))
        self.assertIn("reader D- is reported twice", check_manifest.reader_problems(report))
        # `V4` and `V22` each have a `D-`: two rows of one name are not a repeat.
        self.assertEqual(
            sum("reader D- is reported twice" == p
                for p in check_manifest.reader_problems(reconstructed_report())), 0)
        set_row(report, "C+", sources={})
        self.assertIn("C+.sources is {}", check_manifest.reader_problems(report))

    def test_a_row_in_the_version_32_shape_is_reported(self) -> None:
        report = reconstructed_report()
        set_row(report, "C+", sources=None)
        self.assertIn("C+.sources is None", check_manifest.reader_problems(report))

    def test_v18s_readers_filter_nothing_and_that_is_not_a_rule(self) -> None:
        # Their filters are absent, so a count of 0 follows from the code, not from the data.
        report = reconstructed_report()
        set_source(report, "Q-", "V18", requests=3)
        set_row(report, "Q-", requests=3)
        self.assertEqual(check_manifest.reader_problems(report), [])

    def test_v22_alone_passes_and_its_chainless_c_plus_needs_requests(self) -> None:
        report = reconstructed_report()
        report["configuration"]["views"] = ["V22"]
        report["sequence"]["reader_counts"] = [
            row("C+", "V22", 4, {"V22": (4, 0)}), row("N+", "V22", 4, {"V22": (4, 0)}),
            row("D-", "V22", 7, {"V22": (7, 0)})]
        self.assertEqual(check_manifest.reader_problems(report), [])
        set_source(report, "C+", "V22", requests=0)
        set_row(report, "C+", requests=0)
        self.assertEqual(check_manifest.reader_problems(report), ["C+ has no requests"])

    def test_v13s_sources_of_c_plus_and_o_minus_need_requests(self) -> None:
        report = reconstructed_report()
        set_source(report, "C+", "V13", requests=0)
        set_source(report, "O-", "V13", requests=0)
        problems = check_manifest.reader_problems(report)
        self.assertIn("C+ has no requests", problems)
        self.assertIn("O- has no requests", problems)
        # V13 beside nothing of the chain: its two readers alone pass.
        report = reconstructed_report()
        report["configuration"]["views"] = ["V13"]
        report["sequence"]["reader_counts"] = [
            row("C+", "V13", 4, {"V13": (4, 0)}), row("O-", "V13", 7, {"V13": (7, 0)})]
        self.assertEqual(check_manifest.reader_problems(report), [])

    def test_v21s_five_readers_and_its_sources_of_the_shared_readers_need_requests(self) -> None:
        report = reconstructed_report()
        for reader in ("LO-", "P+", "N+", "D-", "LO+"):
            set_source(report, reader, "V21", requests=0)
        set_source(report, "O+", "V21", requests=0)
        set_source(report, "L-", "V21", requests=0)
        problems = check_manifest.reader_problems(report)
        for reader in ("LO-", "P+", "O+", "L-"):
            self.assertIn(f"{reader} has no requests", problems)
        # V21 beside nothing else: its readers and its sources of the shared ones alone pass.
        report = reconstructed_report()
        report["configuration"]["views"] = ["V21"]
        report["sequence"]["reader_counts"] = [
            row("L-", "V21", 6, {"V21": (6, 2)}), row("O+", "V21", 3, {"V21": (3, 3)}),
            row("LO-", "V21", 6, {"V21": (6, 0)}), row("P+", "V21", 3, {"V21": (3, 0)}),
            row("N+", "V21", 6, {"V21": (6, 0)}), row("D-", "V21", 6, {"V21": (6, 0)}),
            row("LO+", "V21", 6, {"V21": (6, 0)})]
        self.assertEqual(check_manifest.reader_problems(report), [])

    def test_a_view_outside_the_set_is_not_checked_and_native_has_no_readers(self) -> None:
        report = reconstructed_report()
        report["configuration"]["views"] = ["V12"]
        report["sequence"]["reader_counts"] = [
            row("O+", "V12", 5, {"V12": (5, 2)}), row("L-", "V12", 5, {"V12": (5, 0)})]
        self.assertEqual(check_manifest.reader_problems(report), [])
        self.assertEqual(check_manifest.reader_problems({"mode": "native"}), [])


if __name__ == "__main__":
    unittest.main()
