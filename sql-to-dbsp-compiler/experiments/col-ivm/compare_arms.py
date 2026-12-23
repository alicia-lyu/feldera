#!/usr/bin/env python3
"""Compare pilot arms, total latency first, as Markdown ready for MEASUREMENT.md.

Usage: python3 compare_arms.py [--first-refresh N] MANIFEST [MANIFEST ...]

Each MANIFEST is a `measure.py` manifest.json (one arm). Every run of every manifest
becomes one row per phase, over refreshes N and later (default 2: refresh 1 starts from a
cold cache and is left out, as in MEASUREMENT.md). For each row it prints:

1. the total: `base_ms + ivm_ms`, added per transaction before the nearest-rank p50 / p95 / p99
   are taken (as `summarize.py`), so it is not the sum of the two medians beside it. It holds the
   merged index's upkeep, and leaves out the driver's own work (decided 2026-12-23,
   DECISIONS.md);
2. its breakdown: the view circuit's `ivm_ms` p50 and the base's `base_ms` p50;
3. the worker thread's device reads per transaction, and for merged-index runs, the index's per-run seeks, the runs the prefix filter skipped
   (`filtered_prefix_probes`), and the index's device reads (`other/merged_index`), per
   transaction;

then, per run: pressure per refresh, completed merges and the mergers' real time, runs at
the end per spine, the memtable fields (measurement version 18; "—" before), and the
window peak and end RSS. A run whose status is not `complete` is listed, not measured.

Last, for merged-index runs from measurement version 30, one row per phase and reader
(`reader_counts`), labeled with the built views it serves (`O+` of `V12+V4`; the chain, which
`V3`, `V10` and `V5` share, is `V3+V10+V5`), per transaction: the requests of the union of the
sources, the keys kept, and the values taken. These three are the reader's shared work and are
never divided among its views. The last column, `sources` (measurement version 33), gives each
consumer's own source: its requests before the union and the driving-delta entries its request
filter dropped, the figures that split by view. A row has no filtered count of its own, since it
is the sum of its sources'. The scan's reads are shared by the views. The table is left out when
no run has them. One view's cost is the full view set against the set without it.

Writes by kind come from `spill_kinds.py MANIFEST` on a `--diagnostics` rerun.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
from typing import Any

from summarize import nearest_rank

MIB = 1 << 20
DASH = "—"


def arm_label(manifest_path: Path) -> str:
    """The arm's name: its directory, without the shared `pilot-` prefix."""
    return manifest_path.parent.name.removeprefix("pilot-")


def per_transaction(total: float, transactions: int) -> float:
    return total / transactions if transactions else 0.0


def read_operations(refresh: dict[str, Any], thread: str, owner: str | None = None) -> int:
    """Device read operations of one thread group, for one read owner or all of them."""
    owners = refresh["run_counts"]["device_reads"]["by_read_owner"].get(thread, {})
    return sum(value["operations"] for name, value in owners.items()
               if owner is None or name == owner)


def phase_row(refreshes: list[dict[str, Any]], merged_index: bool) -> dict[str, Any]:
    """The per-transaction figures of one phase's refreshes."""
    transactions = sum(refresh["transactions"] for refresh in refreshes)
    latency: dict[str, list[float]] = {"total": [], "ivm_ms": [], "base_ms": []}
    for refresh in refreshes:
        base, ivm = (refresh["transaction_latency"][part]["values"]
                     for part in ("base_ms", "ivm_ms"))
        latency["base_ms"] += base
        latency["ivm_ms"] += ivm
        # One entry per transaction, in order, in both lists.
        latency["total"] += [sum(pair) for pair in zip(base, ivm, strict=True)]
    for values in latency.values():
        values.sort()
    row: dict[str, Any] = {
        "transactions": transactions,
        "total": tuple(nearest_rank(latency["total"], p) for p in (50, 95, 99)),
        "ivm_p50": nearest_rank(latency["ivm_ms"], 50),
        "base_p50": nearest_rank(latency["base_ms"], 50),
        "worker_reads": per_transaction(
            sum(read_operations(refresh, "foreground") for refresh in refreshes), transactions),
    }
    if merged_index:
        session = [refresh["index_run_reads"]["session"] for refresh in refreshes]
        row["index_seeks"] = per_transaction(sum(s["seeks"] for s in session), transactions)
        row["skipped_runs"] = per_transaction(
            sum(s.get("filtered_prefix_probes", 0) for s in session), transactions)
        row["index_reads"] = per_transaction(
            sum(read_operations(refresh, "other", "merged_index") for refresh in refreshes),
            transactions)
    return row


def counted_spines(refresh: dict[str, Any]) -> list[dict[str, Any]]:
    """Spines with full counts; transient spines report only their runs."""
    return [spine for spine in refresh["run_counts"]["spines"] if "runs_at_end" in spine]


def memtable_summary(refreshes: list[dict[str, Any]]) -> str:
    spines = [counted_spines(refresh) for refresh in refreshes]
    if not any("memtable_flushes" in spine for group in spines for spine in group):
        return DASH
    flushes = sum(spine.get("memtable_flushes", 0) for group in spines for spine in group)
    if flushes == 0 and not any(spine.get("memtable_entries_at_end") for group in spines
                                for spine in group):
        return "off"
    held = [sum(spine.get("memtable_bytes_at_end", 0) for spine in group) / MIB
            for group in spines]
    copies = [sum(spine.get("memtable_node_copies", 0) for spine in group) for group in spines]
    copy_ms = [sum(spine.get("memtable_copy_ms", 0.0) for spine in group) for group in spines]
    return (f"{flushes} flushes; {min(held):.0f}–{max(held):.0f} MiB held at refresh ends; "
            f"{min(copies):,}–{max(copies):,} node copies, "
            f"{min(copy_ms) / 1e3:.1f}–{max(copy_ms) / 1e3:.1f} s per refresh")


READER_COUNTS = ("requests", "keys_kept", "values_taken")
SOURCE_COUNTS = ("requests", "entries_filtered")


def reader_rows(
    refreshes: list[dict[str, Any]]
) -> list[tuple[str, str, list[float], dict[str, list[float]]]]:
    """Per reader, each counter summed over the refreshes, per transaction.

    A row of `reader_counts` is `{"reader", "consumers", <READER_COUNTS>, "sources": {consumer:
    {<SOURCE_COUNTS>}}}`. Returns `(consumers, reader, counters, sources)`, each per transaction:
    `counters` in `READER_COUNTS` order, and each source's counts in `SOURCE_COUNTS` order.
    Refreshes without `reader_counts` (native runs, and reports before version 30) add nothing,
    so an empty list means the run has no reader counters.
    """
    sums: dict[tuple[str, str], list[int]] = {}
    by_source: dict[tuple[str, str], dict[str, list[int]]] = {}
    transactions = 0
    for refresh in refreshes:
        rows = refresh.get("reader_counts")
        if not rows:
            continue
        transactions += refresh["transactions"]
        for row in rows:
            key = (row["consumers"], row["reader"])
            total = sums.setdefault(key, [0] * len(READER_COUNTS))
            for index, name in enumerate(READER_COUNTS):
                total[index] += row[name]
            consumer_totals = by_source.setdefault(key, {})
            for consumer, source in row["sources"].items():
                source_total = consumer_totals.setdefault(consumer, [0] * len(SOURCE_COUNTS))
                for index, name in enumerate(SOURCE_COUNTS):
                    source_total[index] += source[name]
    return [(consumers, reader, [per_transaction(value, transactions) for value in total],
             {consumer: [per_transaction(value, transactions) for value in source]
              for consumer, source in sorted(by_source[(consumers, reader)].items())})
            for (consumers, reader), total in sorted(sums.items())]


def run_summary(driver: dict[str, Any], refreshes: list[dict[str, Any]]) -> dict[str, str]:
    pressure = " ".join(refresh["memory_pressure"]["after"]["runtime"] for refresh in refreshes)
    merges = sum(spine["completed_merges"] for refresh in refreshes
                 for spine in counted_spines(refresh))
    merge_seconds = sum(spine["merge_real_ms"] for refresh in refreshes
                        for spine in counted_spines(refresh)) / 1e3
    runs = ", ".join(f"{spine['owner']} {spine['runs_at_end']}"
                     for spine in counted_spines(refreshes[-1]))
    sequence = driver.get("sequence", {})
    peak, end = sequence.get("window_peak_rss_bytes"), sequence.get("window_end_rss_bytes")
    rss = f"{peak / MIB:.0f} / {end / MIB:.0f}" if peak and end else DASH
    return {"pressure": pressure, "merges": f"{merges:,} ({merge_seconds:.0f} s)",
            "runs": runs, "memtable": memtable_summary(refreshes), "rss": rss}


def manifest_rows(manifest_path: Path,
                  first_refresh: int) -> tuple[list[str], list[str], list[str]]:
    """Markdown rows of one manifest: (phase rows, run rows, reader rows)."""
    manifest = json.loads(manifest_path.read_text())
    arm = arm_label(manifest_path)
    phase_lines, run_lines, reader_lines = [], [], []
    for run in manifest["runs"]:
        mode = run["mode"]
        if run.get("status") != "complete":
            run_lines.append(f"| {arm} | {mode} | status `{run.get('status')}`, not measured "
                             f"| | | | |")
            continue
        driver = run["driver"]
        refreshes = [refresh for refresh in driver["refreshes"]
                     if refresh["refresh"] >= first_refresh]
        for phase in ("rf1", "rf2"):
            chosen = [refresh for refresh in refreshes if refresh["phase"] == phase]
            if not chosen:
                continue
            row = phase_row(chosen, mode == "merged-index")
            index = (f"{row['index_seeks']:.1f} | {row['skipped_runs']:.1f} | "
                     f"{row['index_reads']:.2f}" if "index_seeks" in row
                     else f"{DASH} | {DASH} | {DASH}")
            p50, p95, p99 = row["total"]
            phase_lines.append(
                f"| {arm} | {mode} | {phase.upper()} | {p50:.2f} / {p95:.2f} / {p99:.2f} "
                f"| {row['ivm_p50']:.2f} | {row['base_p50']:.2f} "
                f"| {row['worker_reads']:.1f} | {index} |")
            for consumers, reader, values, sources in reader_rows(chosen):
                counts = " | ".join(f"{value:.1f}" for value in values)
                by_source = ", ".join(f"{consumer} {requests:.1f} / {filtered:.1f}"
                                      for consumer, (requests, filtered) in sources.items())
                reader_lines.append(f"| {arm} | {phase.upper()} | {consumers} | {reader} "
                                    f"| {counts} | {by_source} |")
        summary = run_summary(driver, refreshes)
        run_lines.append(f"| {arm} | {mode} | {summary['pressure']} | {summary['merges']} "
                         f"| {summary['runs']} | {summary['memtable']} | {summary['rss']} |")
    return phase_lines, run_lines, reader_lines


def render(manifest_paths: list[Path], first_refresh: int) -> str:
    phase_lines, run_lines, reader_lines = [], [], []
    for path in manifest_paths:
        phases, runs, readers = manifest_rows(path, first_refresh)
        phase_lines += phases
        run_lines += runs
        reader_lines += readers
    reader_table = [
        "",
        "Merged-index readers, per transaction. A reader is one row, labeled with the views it "
        "serves; the first three counters are shared work and are not divided among the views, "
        "and only the sources split by view (requests before the union / entries filtered).",
        "",
        "| Arm | Phase | Views served | Reader | requests | keys kept | values taken "
        "| sources: requests / entries filtered |",
        "| --- | --- | --- | --- | ---: | ---: | ---: | --- |",
        *reader_lines,
    ] if reader_lines else []
    return "\n".join([
        f"Refreshes {first_refresh} and later, per transaction.",
        "",
        "| Arm | Mode | Phase | total (`base_ms + ivm_ms`) p50 / p95 / p99 | view `ivm_ms` p50 "
        "| base `base_ms` p50 | worker device reads "
        "| index per-run seeks | runs skipped by the filter | index device reads |",
        "| --- | --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |",
        *phase_lines,
        "",
        "| Arm | Mode | Pressure after each refresh | Completed merges (merger real time) "
        "| Runs at the end, per spine | Memtable | Window peak / end RSS (MiB) |",
        "| --- | --- | --- | --- | --- | --- | --- |",
        *run_lines,
        *reader_table,
    ])


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--first-refresh", type=int, default=2,
                        help="the first refresh counted (default 2)")
    parser.add_argument("manifests", nargs="+", type=Path)
    args = parser.parse_args(argv)
    print(render(args.manifests, args.first_refresh))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
