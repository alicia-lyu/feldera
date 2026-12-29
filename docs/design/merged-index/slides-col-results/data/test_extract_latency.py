#!/usr/bin/env python3
"""The committed latency.csv agrees with MEASUREMENT.md's eleven-view tables.

MEASUREMENT.md's "Total latency with eleven views" gives each version 38 cell's per-RF total
p50 / p95 / p99, from compare_arms.py over the same manifests. Run from anywhere:
`python3 -m unittest test_extract_latency` in this directory.
"""

from __future__ import annotations

import csv
from pathlib import Path
import unittest

import extract_latency

HERE = Path(__file__).resolve().parent


def measurement_totals() -> dict[tuple[str, int, str, str, str], tuple[float, ...]]:
    """MEASUREMENT.md's eleven-view total table, keyed by cell, mode and RF."""
    return extract_latency.total_table(extract_latency.measurement_table(
        extract_latency.TOTAL_HEADING, after=extract_latency.ELEVEN_VIEWS))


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

    def test_each_cdf_passes_through_its_cells_percentiles(self) -> None:
        """Each CDF file at 0.50, 0.90 and 0.99 is latency.csv's pooled row for its cell, its last
        row is the max, and each mode's curve never falls."""
        for name, cell in extract_latency.CDF_CELLS.items():
            with self.subTest(name):
                self.check_cdf(name, cell)

    def check_cdf(self, name: str, cell: extract_latency.Cell) -> None:
        with (HERE / "latency.csv").open() as handle:
            pooled = {r["mode"]: r for r in csv.DictReader(handle)
                      if (int(r["version"]), r["keys"], int(r["k"]), r["arm"]) ==
                      (cell.version, cell.keys, cell.k, cell.arm)
                      and r["scope"] == "pooled" and r["part"] == "total"}
        with (HERE / name).open() as handle:
            curve = list(csv.DictReader(handle))
        self.assertEqual(len(curve), extract_latency.PERMILLE)
        by_fraction = {r["fraction"]: r for r in curve}
        for mode in extract_latency.MODES:
            for fraction, name in (("0.5000", "p50"), ("0.9000", "p90"), ("0.9900", "p99"),
                                   ("1.0000", "max")):
                self.assertEqual(by_fraction[fraction][mode], pooled[mode][name],
                                 msg=f"{mode} {name}")
            values = [float(r[mode]) for r in curve]
            self.assertEqual(values, sorted(values), msg=mode)

    def test_the_permille_rank_agrees_with_the_percent_rank(self) -> None:
        values = sorted([5.0, 1.0, 9.0, 3.0, 7.0, 2.0, 8.0])
        for percent in (1, 50, 90, 99, 100):
            self.assertEqual(extract_latency.nearest_rank_permille(values, percent * 10),
                             extract_latency.nearest_rank(values, percent))

    def test_space_csv_agrees_with_the_disk_table(self) -> None:
        """space.csv's merged-index traces above the pipeline sum to MEASUREMENT.md's 9.09 GB
        (version 37, dbgen keys); the other parts are that table's own figures."""
        table = {cells[0]: cells[1:] for cells in extract_latency.measurement_table(
            "Measured on `images-v37` and `images-v37-uuid`", after="### Disk space with eleven views")}
        def gb(part: str, column: int) -> float:
            row = next(v for k, v in table.items() if k.startswith(part))
            return float(row[column].strip("*"))
        with (HERE / "space.csv").open() as handle:
            space = {r["mode"]: {k: float(v) for k, v in r.items() if k != "mode"}
                     for r in csv.DictReader(handle)}
        native, merged = space["native"], space["merged-index"]
        above = sum(merged[part] for part in ("w_s", "w_p", "w_21", "part_trace",
                                              "supplier_trace"))
        self.assertAlmostEqual(above, gb("View operators' state", 1), delta=0.01)
        self.assertEqual(native["operator_traces"], gb("View operators' state", 0))
        self.assertEqual(merged["merged_index"], gb("Merged index", 1))
        self.assertEqual(native["views"], gb("Materialized views", 0))
        self.assertEqual(merged["views"], gb("Materialized views", 1))
        self.assertEqual(native["base"], gb("Base tables", 0))
        self.assertEqual(merged["base"], gb("Base tables", 1))

    def test_a_reduction_is_a_percentage_of_native(self) -> None:
        self.assertEqual(extract_latency.reduction(200.0, 50.0), 75.0)
        self.assertEqual(extract_latency.reduction(100.0, 120.0), -20.0)

    def test_the_mechanism_leaves_out_reads_outside_txn_latency(self) -> None:
        """The driver thread's discovery and validation reads are no bar segment; any other
        unknown pair still stops the script."""
        cell = extract_latency.MECHANISM_CELL

        def read(mode: str, thread: str, owner: str, n: float) -> dict[str, object]:
            return {"mode": mode, **cell, "thread": thread, "owner": owner, "per_transaction": n}

        reads = [read(mode, *pair, n) for mode in extract_latency.MODES
                 for pair, n in ((("foreground", "partner_trace"), 10.0),
                                 (("other", "query"), 87.0))]
        for row in extract_latency.mechanism_rows(reads):
            self.assertNotIn("other_state", row)
            self.assertEqual(row["worker_partner"], 10.0)
            self.assertEqual(sum(v for k, v in row.items() if k != "mode"), 10.0)
        with self.assertRaises(SystemExit):
            extract_latency.mechanism_rows(reads + [read("native", "other", "mystery", 1.0)])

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
