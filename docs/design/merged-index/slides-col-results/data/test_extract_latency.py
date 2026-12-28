#!/usr/bin/env python3
"""The committed latency.csv agrees with MEASUREMENT.md's eleven-view tables.

MEASUREMENT.md's "Total latency with eleven views" gives each version 38 cell's per-RF total
p50 / p95 / p99, from compare_arms.py over the same manifests. Run from anywhere:
`python3 -m unittest test_extract_latency` in this directory.
"""

from __future__ import annotations

import csv
from pathlib import Path
import re
import unittest

import extract_latency

HERE = Path(__file__).resolve().parent
MEASUREMENT = extract_latency.COL_IVM / "MEASUREMENT.md"
TOTAL_HEADING = "**The total (`base_ms + ivm_ms`, added per transaction; ms, p50 / p95 / p99), refreshes 2 and later:**"


def measurement_totals() -> dict[tuple[str, int, str, str, str], tuple[float, float, float]]:
    """The first total table after the eleven-view heading, keyed by cell, mode and RF."""
    text = MEASUREMENT.read_text()
    section = text[text.index("### Total latency with eleven views"):]
    table = section[section.index(TOTAL_HEADING):].split("\n\n")[1]
    totals = {}
    for line in table.splitlines()[2:]:
        cells = [cell.strip() for cell in line.strip("|").split("|")]
        keys, k, arm = cells[0], int(cells[1].replace(",", "")), cells[2]
        arm = "budgets" if arm.startswith("budgets") else "stock"
        for column, (scope, mode) in enumerate(
                [("rf1", "native"), ("rf1", "merged-index"),
                 ("rf2", "native"), ("rf2", "merged-index")], start=3):
            p50, p95, p99 = (float(x) for x in re.split(r"\s*/\s*", cells[column]))
            totals[keys, k, arm, mode, scope] = (p50, p95, p99)
    return totals


class LatencyMatchesMeasurement(unittest.TestCase):
    def test_every_eleven_view_cell_matches_the_measurement_tables(self) -> None:
        expected = measurement_totals()
        self.assertEqual(len(expected), 48)  # 12 cells x 2 modes x 2 RFs
        with (HERE / "latency.csv").open() as handle:
            rows = {(r["keys"], int(r["k"]), r["arm"], r["mode"], r["scope"]): r
                    for r in csv.DictReader(handle)
                    if r["version"] == "38" and r["part"] == "total" and r["scope"] != "pooled"}
        for key, (p50, p95, p99) in expected.items():
            row = rows[key]
            for name, value in (("p50", p50), ("p95", p95), ("p99", p99)):
                self.assertAlmostEqual(float(row[name]), value, delta=0.006, msg=f"{key} {name}")

    def test_the_pooled_scope_holds_both_refreshes_transactions(self) -> None:
        with (HERE / "latency.csv").open() as handle:
            rows = list(csv.DictReader(handle))
        index = {(r["version"], r["keys"], r["k"], r["arm"], r["mode"], r["scope"], r["part"]):
                 int(r["n"]) for r in rows}
        for (version, keys, k, arm, mode, scope, part), n in index.items():
            if scope == "pooled":
                rf1 = index[version, keys, k, arm, mode, "rf1", part]
                rf2 = index[version, keys, k, arm, mode, "rf2", part]
                self.assertEqual(n, rf1 + rf2)

    def test_a_reduction_is_a_percentage_of_native(self) -> None:
        self.assertEqual(extract_latency.reduction(200.0, 50.0), 75.0)
        self.assertEqual(extract_latency.reduction(100.0, 120.0), -20.0)

    def test_pilot_directories_name_their_cell(self) -> None:
        cell = extract_latency.Cell.from_directory(
            "pilot-A-seek-clustered-k1000-v38-pw0-uuid-t512-c448-m64-budgets")
        self.assertEqual(cell, extract_latency.Cell(38, "uuid", 1000, "budgets"))
        cell = extract_latency.Cell.from_directory("pilot-A-seek-clustered-k10-v36-t512-c512")
        self.assertEqual(cell, extract_latency.Cell(36, "dbgen", 10, "stock"))
        self.assertIsNone(extract_latency.Cell.from_directory(
            "pilot-A-seek-clustered-k10-v36-t512-c512-diag"))


if __name__ == "__main__":
    unittest.main()
