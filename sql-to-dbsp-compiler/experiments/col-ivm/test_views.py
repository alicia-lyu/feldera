"""Tests for the view set's SQL filter (`views.py`, used by `generate.sh --views`)."""

from __future__ import annotations

import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest


SPEC = importlib.util.spec_from_file_location("views", Path(__file__).with_name("views.py"))
assert SPEC and SPEC.loader
views = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(views)

SQL = """-- Header comment.
CREATE TABLE T (a BIGINT NOT NULL);

-- First view; the semicolon inside this comment does not end a statement;
CREATE MATERIALIZED VIEW Va AS
SELECT a FROM T;

-- Second view.
create materialized view Vb as
SELECT a, a AS b
FROM T
WHERE a > 1;  -- trailing comment

CREATE MATERIALIZED VIEW Vc AS SELECT a FROM T;
"""


class FilterTest(unittest.TestCase):
    def test_view_names_follow_file_order_and_ignore_tables_and_comments(self) -> None:
        self.assertEqual(views.view_names(SQL), ["Va", "Vb", "Vc"])

    def test_the_full_set_leaves_the_text_unchanged(self) -> None:
        self.assertEqual(views.filter_views(SQL, ["Va", "Vb", "Vc"]), SQL)

    def test_a_dropped_view_takes_its_comments_and_keeps_the_rest(self) -> None:
        filtered = views.filter_views(SQL, ["Va", "Vc"])
        self.assertEqual(views.view_names(filtered), ["Va", "Vc"])
        self.assertIn("CREATE TABLE T", filtered)
        self.assertIn("-- Header comment.", filtered)
        self.assertIn("-- First view;", filtered)
        self.assertNotIn("Second view", filtered)
        self.assertNotIn("a > 1", filtered)

    def test_one_view_alone_keeps_every_table(self) -> None:
        filtered = views.filter_views(SQL, ["Vb"])
        self.assertEqual(views.view_names(filtered), ["Vb"])
        self.assertIn("CREATE TABLE T", filtered)
        self.assertIn("a > 1;  -- trailing comment", filtered)

    def test_text_after_the_last_statement_is_kept(self) -> None:
        self.assertTrue(views.filter_views(SQL + "-- the end\n", ["Va"]).endswith("-- the end\n"))

    def test_the_lists_name_the_canonical_order_and_reject_mistakes(self) -> None:
        available = ["Va", "Vb", "Vc"]
        self.assertEqual(views.parse_view_list("Vc, Va", available), ["Va", "Vc"])
        for bad, message in (("", "empty"), ("Va,,Vb", "empty"), ("Va,Vx", "unknown view 'Vx'"),
                             ("Va,Va", "listed twice"), ("va", "unknown view 'va'")):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, message):
                views.parse_view_list(bad, available)

    def test_features_name_each_view(self) -> None:
        self.assertEqual(views.feature_names(["V3", "V12", "V4", "V10", "V5", "V18", "V7", "V8", "V22", "V13", "V21"]),
                         ["view-v3", "view-v12", "view-v4", "view-v10", "view-v5", "view-v18", "view-v7", "view-v8", "view-v22", "view-v13", "view-v21"])

    def test_q3_sql_defines_the_views_the_driver_builds(self) -> None:
        # The driver's `views::ALL` (src/views.rs) and its Cargo features list the same names.
        self.assertEqual(views.view_names(views.Q3_SQL.read_text()),
                         ["V3", "V12", "V4", "V10", "V5", "V18", "V7", "V8", "V22", "V13", "V21"])
        cargo = Path(__file__).with_name("Cargo.toml").read_text()
        for feature in views.feature_names(["V3", "V12", "V4", "V10", "V5", "V18", "V7", "V8", "V22", "V13", "V21"]):
            self.assertIn(f"{feature} = ", cargo)

    def test_every_subset_of_q3_sql_filters_to_exactly_that_subset(self) -> None:
        sql = views.Q3_SQL.read_text()
        names = views.view_names(sql)
        for mask in range(1, 1 << len(names)):
            keep = [name for position, name in enumerate(names) if mask >> position & 1]
            with self.subTest(keep=keep):
                filtered = views.filter_views(sql, keep)
                self.assertEqual(views.view_names(filtered), keep)
                for table in ("Customer", "Orders", "Lineitem", "Nation", "Supplier", "Region"):
                    self.assertIn(f"CREATE TABLE {table} ", filtered)


class CommandTest(unittest.TestCase):
    def run_main(self, *argv: str) -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            code = views.main(list(argv))
        return code, out.getvalue().strip()

    def test_list_without_one_view(self) -> None:
        self.assertEqual(self.run_main("list"), (0, "V3,V12,V4,V10,V5,V18,V7,V8,V22,V13,V21"))
        self.assertEqual(self.run_main("list", "--without", "V18"), (0, "V3,V12,V4,V10,V5,V7,V8,V22,V13,V21"))
        self.assertEqual(self.run_main("list", "--without", "V3"), (0, "V12,V4,V10,V5,V18,V7,V8,V22,V13,V21"))
        self.assertEqual(self.run_main("list", "--without", "V9")[0], 2)

    def test_filter_writes_the_subset_and_prints_its_canonical_list(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "subset.sql"
            self.assertEqual(self.run_main("filter", "--views", "V4,V12", "--output", str(output)),
                             (0, "V12,V4"))
            self.assertEqual(views.view_names(output.read_text()), ["V12", "V4"])
            self.assertEqual(self.run_main("filter", "--output", str(output)),
                             (0, "V3,V12,V4,V10,V5,V18,V7,V8,V22,V13,V21"))
            self.assertEqual(output.read_text(), views.Q3_SQL.read_text())

    def test_filter_refuses_a_bad_list_and_writes_nothing(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "subset.sql"
            for bad in ("V3,V9", "", "V3,V3"):
                with self.subTest(bad=bad):
                    code, _ = self.run_main("filter", "--views", bad, "--output", str(output))
                    self.assertEqual(code, 2)
                    self.assertFalse(output.exists())

    def test_features(self) -> None:
        self.assertEqual(self.run_main("features"), (0, "view-v3,view-v12,view-v4,view-v10,view-v5,view-v18,view-v7,view-v8,view-v22,view-v13,view-v21"))
        self.assertEqual(self.run_main("features", "V4,V3"), (0, "view-v3,view-v4"))


class TranscriptTest(unittest.TestCase):
    FULL = [{"transaction": "load", "V3": {"delta": [1], "view": [1]}, "V4": {"delta": [2]}},
            {"transaction": "empty", "V3": {"delta": [], "view": [1]}, "V4": {"delta": []}}]

    def test_a_subset_transcript_is_the_full_one_without_the_dropped_view(self) -> None:
        subset = [{name: value for name, value in entry.items() if name != "V4"}
                  for entry in self.FULL]
        self.assertEqual(views.transcript_problems(self.FULL, subset, "V4"), [])

    def test_every_difference_is_named(self) -> None:
        subset = [{"transaction": "load", "V3": {"delta": [9], "view": [1]}}]
        self.assertIn("entries", views.transcript_problems(self.FULL, subset, "V4")[0])
        subset.append({"transaction": "empty", "V3": {"delta": [], "view": [1]}, "V4": {}})
        problems = views.transcript_problems(self.FULL, subset, "V4")
        self.assertTrue(any("entry 0 (load) differs outside V4" in p for p in problems))
        self.assertTrue(any("entry 1 of the subset's transcript has a V4 object" in p
                            for p in problems))
        self.assertIn("has no V4", views.transcript_problems(
            [{"transaction": "x", "V3": {}}], [{"transaction": "x", "V3": {}}], "V4")[0])

    def test_the_command_compares_two_files(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            full, subset = Path(directory) / "full.json", Path(directory) / "subset.json"
            full.write_text(json.dumps(self.FULL))
            subset.write_text(json.dumps(
                [{name: value for name, value in entry.items() if name != "V4"}
                 for entry in self.FULL]))
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(views.main(["transcripts", str(full), str(subset),
                                             "--dropped", "V4"]), 0)
            self.assertIn("without V4", out.getvalue())
            subset.write_text(json.dumps(self.FULL))
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(views.main(["transcripts", str(full), str(subset),
                                             "--dropped", "V4"]), 2)
                self.assertEqual(views.main(["transcripts", str(full), str(subset),
                                             "--dropped", "V9"]), 2)


if __name__ == "__main__":
    unittest.main()
