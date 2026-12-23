from __future__ import annotations

import json
from pathlib import Path
import tempfile
import unittest

import compare_arms


def refresh(number: int, phase: str, ivm: list[float], *, pressure: str = "critical",
            memtable: dict | None = None, merges: int = 3,
            reader_counts: list | None = None, base: list[float] | None = None) -> dict:
    spine = {"owner": "query", "runs_at_end": 4, "completed_merges": merges,
             "merge_real_ms": 1000.0}
    if memtable is not None:
        spine.update(memtable)
    return {
        "refresh": number, "phase": phase, "transactions": len(ivm),
        "reader_counts": reader_counts,
        "transaction_latency": {"ivm_ms": {"values": ivm},
                                "base_ms": {"values": [10.0] * len(ivm) if base is None else base}},
        "memory_pressure": {"before": {"runtime": "low"}, "after": {"runtime": pressure}},
        "index_run_reads": {"session": {"seeks": 4 * len(ivm),
                                        "filtered_prefix_probes": 2 * len(ivm)}},
        "run_counts": {
            "device_reads": {"by_read_owner": {
                "foreground": {"query": {"operations": 3 * len(ivm), "bytes": 0}},
                "other": {"merged_index": {"operations": len(ivm), "bytes": 0}}}},
            "spines": [spine, {"owner": "query", "runs_at_start": 1}],   # one transient
        },
    }


def run(mode: str, refreshes: list[dict], status: str = "complete") -> dict:
    return {"mode": mode, "status": status,
            "driver": {"refreshes": refreshes,
                       "sequence": {"window_peak_rss_bytes": 700 << 20,
                                    "window_end_rss_bytes": 650 << 20}}}


class CompareArmsTest(unittest.TestCase):
    def write(self, runs: list[dict]) -> Path:
        directory = Path(self.enterContext(tempfile.TemporaryDirectory())) / "pilot-arm-x"
        directory.mkdir()
        path = directory / "manifest.json"
        path.write_text(json.dumps({"runs": runs}))
        return path

    def test_refresh_one_is_left_out_and_percentiles_are_nearest_rank(self) -> None:
        values = [float(v) for v in range(1, 101)]
        path = self.write([run("merged-index", [refresh(1, "rf1", [999.0] * 100),
                                                refresh(2, "rf1", values)])])
        text = compare_arms.render([path], first_refresh=2)
        self.assertIn("| arm-x | merged-index | RF1 | 60.00 / 105.00 / 109.00 | 50.00 | 10.00 "
                      "| 3.0 | 4.0 | 2.0 | 1.00 |", text)
        self.assertNotIn("999", text)

    def test_a_single_transaction_gives_every_percentile(self) -> None:
        path = self.write([run("native", [refresh(2, "rf2", [7.0])])])
        text = compare_arms.render([path], first_refresh=2)
        self.assertIn("| arm-x | native | RF2 | 17.00 / 17.00 / 17.00 | 7.00 | 10.00 "
                      "| 3.0 | — | — | — |", text)

    def test_the_total_is_added_per_transaction_not_from_the_medians(self) -> None:
        # The medians are 2 and 2; the per-transaction sums are 101, 4 and 101.
        path = self.write([run("native", [refresh(2, "rf1", [1.0, 2.0, 100.0],
                                                  base=[100.0, 2.0, 1.0])])])
        text = compare_arms.render([path], first_refresh=2)
        self.assertIn("| RF1 | 101.00 / 101.00 / 101.00 | 2.00 | 2.00 |", text)

    def test_unequal_latency_lists_are_refused(self) -> None:
        path = self.write([run("native", [refresh(2, "rf1", [1.0, 2.0], base=[1.0])])])
        with self.assertRaises(ValueError):
            compare_arms.render([path], first_refresh=2)

    def test_reports_before_version_18_show_no_memtable(self) -> None:
        path = self.write([run("native", [refresh(2, "rf1", [1.0])])])
        self.assertIn("| 3 (1 s) | query 4 | — | 700 / 650 |",
                      compare_arms.render([path], first_refresh=2))

    def test_memtable_fields_are_summarized(self) -> None:
        fields = {"memtable_flushes": 2, "memtable_bytes_at_end": 8 << 20,
                  "memtable_entries_at_end": 10, "memtable_node_copies": 1500,
                  "memtable_copy_ms": 2500.0}
        path = self.write([run("native", [refresh(2, "rf1", [1.0], memtable=fields),
                                          refresh(3, "rf2", [1.0], memtable=fields)])])
        self.assertIn("4 flushes; 8–8 MiB held at refresh ends; 1,500–1,500 node copies, "
                      "2.5–2.5 s per refresh", compare_arms.render([path], first_refresh=2))

    def test_an_idle_memtable_reads_off(self) -> None:
        fields = {"memtable_flushes": 0, "memtable_bytes_at_end": 0,
                  "memtable_entries_at_end": 0, "memtable_node_copies": 0,
                  "memtable_copy_ms": 0.0}
        path = self.write([run("native", [refresh(2, "rf1", [1.0], memtable=fields)])])
        self.assertIn("| off |", compare_arms.render([path], first_refresh=2))

    def test_an_incomplete_run_is_listed_not_measured(self) -> None:
        path = self.write([run("native", [], status="failed"),
                           run("merged-index", [refresh(2, "rf1", [2.0])])])
        text = compare_arms.render([path], first_refresh=2)
        self.assertIn("| arm-x | native | status `failed`, not measured |", text)
        self.assertNotIn("| arm-x | native | RF1", text)
        self.assertIn("| arm-x | merged-index | RF1 |", text)

    def test_a_reader_is_one_row_labeled_with_its_views_and_per_transaction(self) -> None:
        def row(reader: str, consumers: str, requests: int, sources: dict) -> dict:
            return {"reader": reader, "consumers": consumers, "requests": requests,
                    "keys_kept": 2 * requests, "values_taken": 3 * requests,
                    "sources": {label: {"requests": asked, "entries_filtered": filtered}
                                for label, (asked, filtered) in sources.items()}}
        rows = [row("L-", "V3+V10", 4, {"V3+V10": (4, 0)}),
                row("O+", "V12+V4", 2, {"V12": (2, 4), "V4": (1, 2)}),
                row("D-", "V4", 1, {"V4": (1, 0)})]
        path = self.write([run("merged-index", [
            refresh(2, "rf1", [1.0, 1.0], reader_counts=rows),
            refresh(3, "rf1", [1.0, 1.0], reader_counts=rows)])])
        text = compare_arms.render([path], first_refresh=2)
        self.assertIn("| arm-x | RF1 | V12+V4 | O+ | 1.0 | 2.0 | 3.0 | V12 1.0 / 2.0, V4 0.5 / 1.0 |",
                      text)
        self.assertIn("| arm-x | RF1 | V3+V10 | L- | 2.0 | 4.0 | 6.0 | V3+V10 2.0 / 0.0 |", text)
        self.assertLess(text.index("| V12+V4 | O+"), text.index("| V3+V10 | L-"))
        self.assertIn("| arm-x | RF1 | V4 | D- | 0.5 | 1.0 | 1.5 | V4 0.5 / 0.0 |", text)
        self.assertIn("not divided among the views", text)

    def test_runs_without_reader_counts_leave_the_table_out(self) -> None:
        path = self.write([run("native", [refresh(2, "rf1", [1.0])])])
        self.assertNotIn("Merged-index readers, per transaction",
                         compare_arms.render([path], first_refresh=2))


if __name__ == "__main__":
    unittest.main()
