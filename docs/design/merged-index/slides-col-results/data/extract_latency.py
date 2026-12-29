#!/usr/bin/env python3
"""Cut the COL pilots' raw manifests into the small CSVs the deck plots.

Usage: python3 extract_latency.py RAW_DIR [--out DIR]

RAW_DIR holds `pilot-*/manifest.json` (from `r5-raw-2026-12-26.tar.gz`'s `r5-out/`; extract it
outside the repository). Each manifest is one cell: a key kind, K, a memory arm and a
measurement version, with one run per mode. Refreshes 2 and later count, as in
`compare_arms.py`, whose nearest-rank percentile this reuses. A transaction's total is
`base_ms + ivm_ms`, added per transaction before any percentile is taken; percentiles are never
added.

Written to --out (default: this file's directory):

- `latency.csv`: one row per cell, mode, scope (`rf1`, `rf2`, `pooled` = RF1 and RF2 together)
  and part (`total`, `ivm`, `base`), with n, p50, p90, p95, p99 and max.
- `headline.csv`: version 38, `budgets`, pooled total p50, p90 and p99; one row per K.
- `stock_cdf.csv`, `budgets_cdf.csv`: the distribution of each CDF_CELLS cell's pooled totals,
  one row per permille (0.001 to 1.000, the last being the max), one column per mode.
- `heatmap.csv`: version 38, the merged index's reduction of the pooled total p50 and p99, all
  twelve cells.
- `reads.csv`: version 38, device read operations per transaction by thread and read owner,
  pooled, for every cell.
- `mechanism.csv`: the same reads for MECHANISM_CELL, one row per mode, one column per bar
  segment; the reads TXN latency does not time (EXCLUDED_SEGMENTS) are left out.
- `views_10_11.csv`: `budgets`, pooled total p50, p90 and p99 at ten views (version 36) and eleven
  (version 38).
- `prefetch.csv`: per-RF total p50, p95 and p99 at prefetch windows 0 and 4, uuid keys, from
  MEASUREMENT.md's tables (the window 4 runs are not in the tarball).
"""

from __future__ import annotations

import argparse
import csv
from dataclasses import dataclass
import json
from pathlib import Path
import re
import sys
from typing import Any, Iterable

COL_IVM = Path(__file__).resolve().parents[5] / "sql-to-dbsp-compiler/experiments/col-ivm"
sys.path.insert(0, str(COL_IVM))
from summarize import nearest_rank  # noqa: E402  (col-ivm's rule, shared with compare_arms.py)

FIRST_REFRESH = 2
PERCENTS = (50, 90, 95, 99)
MODES = ("native", "merged-index")
TAG = re.compile(r"pilot-A-seek-clustered-k(?P<k>\d+)-v(?P<version>\d+)(?:-pw\d+)?"
                 r"(?P<uuid>-uuid)?-t512-(?P<arm>c512|c448-m64-budgets)$")


@dataclass(frozen=True)
class Cell:
    """One pilot: a measurement version, key kind, transaction size K and memory arm."""
    version: int
    keys: str
    k: int
    arm: str

    @staticmethod
    def from_directory(name: str) -> "Cell | None":
        match = TAG.match(name)
        if match is None:
            return None
        return Cell(version=int(match["version"]),
                    keys="uuid" if match["uuid"] else "dbgen",
                    k=int(match["k"]),
                    arm="budgets" if match["arm"].endswith("budgets") else "stock")


def counted_refreshes(driver: dict[str, Any]) -> list[dict[str, Any]]:
    return [r for r in driver["refreshes"] if r["refresh"] >= FIRST_REFRESH]


def transaction_values(refreshes: Iterable[dict[str, Any]]) -> dict[str, list[float]]:
    """Per-transaction latencies, in order: base, ivm and their per-transaction sum."""
    values: dict[str, list[float]] = {"total": [], "ivm": [], "base": []}
    for refresh in refreshes:
        latency = refresh["transaction_latency"]
        base, ivm = latency["base_ms"]["values"], latency["ivm_ms"]["values"]
        values["base"] += base
        values["ivm"] += ivm
        values["total"] += [b + i for b, i in zip(base, ivm, strict=True)]
    return values


def percentiles(values: list[float]) -> dict[str, float]:
    ordered = sorted(values)
    row = {f"p{p}": nearest_rank(ordered, p) for p in PERCENTS}
    row["max"] = ordered[-1]
    return row


def scopes(refreshes: list[dict[str, Any]]) -> dict[str, list[dict[str, Any]]]:
    return {"rf1": [r for r in refreshes if r["phase"] == "rf1"],
            "rf2": [r for r in refreshes if r["phase"] == "rf2"],
            "pooled": refreshes}


def load_runs(raw_dir: Path) -> dict[tuple[Cell, str], dict[str, Any]]:
    """Each complete run's driver report, keyed by cell and mode."""
    runs: dict[tuple[Cell, str], dict[str, Any]] = {}
    for manifest_path in sorted(raw_dir.glob("pilot-*/manifest.json")):
        cell = Cell.from_directory(manifest_path.parent.name)
        if cell is None:
            continue
        for run in json.loads(manifest_path.read_text())["runs"]:
            if run.get("status") != "complete":
                raise SystemExit(f"{manifest_path}: run {run['mode']} is {run.get('status')}")
            key = (cell, run["mode"])
            if key in runs:
                raise SystemExit(f"{manifest_path}: a second {run['mode']} run for {cell}")
            runs[key] = run["driver"]
    return runs


def latency_rows(runs: dict[tuple[Cell, str], dict[str, Any]]) -> list[dict[str, Any]]:
    rows = []
    for (cell, mode), driver in sorted(runs.items(), key=lambda item: (
            item[0][0].version, item[0][0].keys, item[0][0].k, item[0][0].arm, item[0][1])):
        for scope, refreshes in scopes(counted_refreshes(driver)).items():
            for part, values in transaction_values(refreshes).items():
                rows.append({"version": cell.version, "keys": cell.keys, "k": cell.k,
                             "arm": cell.arm, "mode": mode, "scope": scope, "part": part,
                             "n": len(values), **percentiles(values)})
    return rows


def lookup(rows: list[dict[str, Any]], **want: Any) -> dict[str, Any]:
    found = [r for r in rows if all(r[key] == value for key, value in want.items())]
    if len(found) != 1:
        raise SystemExit(f"expected one latency row for {want}, found {len(found)}")
    return found[0]


def reduction(native: float, merged: float) -> float:
    """The merged index's reduction, in percent of native's figure."""
    return 100.0 * (native - merged) / native


def headline_rows(rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Version 38, budgets, pooled total: p50, p90 and p99 per key kind and mode, by K."""
    headline = []
    for k in sorted({r["k"] for r in rows}):
        point: dict[str, Any] = {"k": k}
        for keys in ("dbgen", "uuid"):
            for mode in MODES:
                row = lookup(rows, version=38, keys=keys, k=k, arm="budgets", mode=mode,
                             scope="pooled", part="total")
                name = f"{keys}_{'mi' if mode == 'merged-index' else 'native'}"
                point.update({f"{name}_p50": row["p50"], f"{name}_p90": row["p90"],
                              f"{name}_p99": row["p99"]})
        headline.append(point)
    return headline


# The CDF slides' cells, by output file: dbgen keys at K = 10 under each memory arm. Under stock
# native runs short of memory and its tail is long; under budgets neither mode's is.
CDF_CELLS = {"stock_cdf.csv": Cell(version=38, keys="dbgen", k=10, arm="stock"),
             "budgets_cdf.csv": Cell(version=38, keys="dbgen", k=10, arm="budgets")}
PERMILLE = 1000


def nearest_rank_permille(sorted_values: list[float], permille: int) -> float:
    """`nearest_rank` at a permille instead of a percent: the same rule, finer steps."""
    return sorted_values[max(-(-len(sorted_values) * permille // PERMILLE) - 1, 0)]


def cdf_rows(runs: dict[tuple[Cell, str], dict[str, Any]], cell: Cell) -> list[dict[str, Any]]:
    """A cell's pooled totals as a CDF: each mode's value at every permille."""
    ordered = {mode: sorted(transaction_values(counted_refreshes(runs[cell, mode]))["total"])
               for mode in MODES}
    return [{"fraction": permille / PERMILLE,
             **{mode: nearest_rank_permille(values, permille) for mode, values in ordered.items()}}
            for permille in range(1, PERMILLE + 1)]


def heatmap_rows(rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """The merged index's reduction of the pooled total, every version 38 cell."""
    out = []
    # `row` counts from the bottom of the grid (pgfplots' y), so dbgen under stock is on top;
    # `column` is K's position. The rows are in mesh order: column fastest.
    grid_rows = [("uuid", "budgets"), ("uuid", "stock"), ("dbgen", "budgets"), ("dbgen", "stock")]
    for row_index, (keys, arm) in enumerate(grid_rows):
        for column, k in enumerate((10, 100, 1000)):
            cell = dict(version=38, keys=keys, k=k, arm=arm, scope="pooled", part="total")
            native = lookup(rows, mode="native", **cell)
            merged = lookup(rows, mode="merged-index", **cell)
            out.append({"keys": keys, "arm": arm, "k": k, "column": column, "row": row_index,
                        "p50": reduction(native["p50"], merged["p50"]),
                        "p99": reduction(native["p99"], merged["p99"])})
    return out


# The mechanism slide's cell, and its bar segments: (thread, read owner, label). Threads are
# DBSP's `foreground` (the worker), `background` (the merger) and `other` (the driver thread,
# which runs the scan session, and the index's upkeep thread).
MECHANISM_CELL = dict(keys="dbgen", k=100, arm="budgets")
READ_SEGMENTS = (
    ("foreground", "partner_trace", "worker_partner"),
    ("foreground", "query", "worker_state"),
    ("foreground", "requested_slice", "worker_slice"),
    ("background", "query", "merger"),
    ("other", "merged_index", "index"),
)
# Reads left out of the bars, in both modes. The driver thread's `query` reads are the RF2
# discovery lookup and the change's validation; TXN latency (base_ms + ivm_ms) times neither
# (discovery_ms, checks_input_preparation_ms), and the run counters do not split the two.
EXCLUDED_SEGMENTS = frozenset({("other", "query")})


def mechanism_rows(reads: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """One row per mode: reads per transaction of each segment, for MECHANISM_CELL."""
    out = []
    for mode in MODES:
        chosen = [r for r in reads if r["mode"] == mode
                  and all(r[key] == value for key, value in MECHANISM_CELL.items())]
        known = {(thread, owner) for thread, owner, _ in READ_SEGMENTS} | EXCLUDED_SEGMENTS
        unknown = {(r["thread"], r["owner"]) for r in chosen} - known
        if unknown:
            raise SystemExit(f"reads with no bar segment: {sorted(unknown)}")
        row: dict[str, Any] = {"mode": mode}
        for thread, owner, label in READ_SEGMENTS:
            row[label] = sum(r["per_transaction"] for r in chosen
                             if r["thread"] == thread and r["owner"] == owner)
        out.append(row)
    return out


def measurement_table(heading: str, after: str | None = None) -> list[list[str]]:
    """The body rows of the first Markdown table under `heading` in MEASUREMENT.md, searched
    from the section `after` when given; each row a list of stripped cells."""
    text = (COL_IVM / "MEASUREMENT.md").read_text()
    if after is not None:
        text = text[text.index(after):]
    table = text[text.index(heading):].split("\n\n")[1]
    return [[cell.strip() for cell in line.strip("|").split("|")]
            for line in table.splitlines()[2:]]


def total_table(rows: list[list[str]]) -> dict[tuple[str, int, str, str, str], tuple[float, ...]]:
    """A MEASUREMENT.md total table: (keys, K, arm, mode, rf) -> (p50, p95, p99)."""
    totals = {}
    for cells in rows:
        keys, k = cells[0], int(cells[1].replace(",", ""))
        arm = "budgets" if cells[2].startswith("budgets") else "stock"
        for column, (scope, mode) in enumerate(
                [("rf1", "native"), ("rf1", "merged-index"),
                 ("rf2", "native"), ("rf2", "merged-index")], start=3):
            totals[keys, k, arm, mode, scope] = tuple(
                float(x) for x in re.split(r"\s*/\s*", cells[column]))
    return totals


TOTAL_HEADING = ("**The total (`base_ms + ivm_ms`, added per transaction; ms, p50 / p95 / p99), "
                 "refreshes 2 and later:**")
ELEVEN_VIEWS = "### Total latency with eleven views"
WINDOW_4 = "**Total latency at window 4** (ms, p50 / p95 / p99, refreshes 2 and later):"


def prefetch_rows() -> list[dict[str, Any]]:
    """Per-RF total p50, p95 and p99 at windows 0 and 4, uuid keys: MEASUREMENT.md's tables (the
    window 4 runs are not in the raw tarball, so the slide is per RF, not pooled)."""
    window0 = total_table(measurement_table(TOTAL_HEADING, after=ELEVEN_VIEWS))
    window4 = total_table(measurement_table(WINDOW_4))
    out = []
    for (keys, k, arm, mode, scope), after in sorted(window4.items()):
        before = window0[keys, k, arm, mode, scope]
        entry: dict[str, Any] = {"keys": keys, "k": k, "arm": arm, "mode": mode, "rf": scope}
        for window, values in (("w0", before), ("w4", after)):
            entry.update({f"{window}_p50": values[0], f"{window}_p95": values[1],
                          f"{window}_p99": values[2]})
        out.append(entry)
    return out


def read_rows(runs: dict[tuple[Cell, str], dict[str, Any]]) -> list[dict[str, Any]]:
    """Device read operations per transaction, pooled over the counted refreshes."""
    out = []
    for (cell, mode), driver in sorted(runs.items(), key=lambda item: (
            item[0][0].keys, item[0][0].k, item[0][0].arm, item[0][1])):
        if cell.version != 38:
            continue
        refreshes = counted_refreshes(driver)
        transactions = sum(r["transactions"] for r in refreshes)
        totals: dict[tuple[str, str], int] = {}
        for refresh in refreshes:
            by_thread = refresh["run_counts"]["device_reads"]["by_read_owner"]
            for thread, owners in by_thread.items():
                for owner, counts in owners.items():
                    totals[thread, owner] = totals.get((thread, owner), 0) + counts["operations"]
        for (thread, owner), operations in sorted(totals.items()):
            out.append({"keys": cell.keys, "k": cell.k, "arm": cell.arm, "mode": mode,
                        "thread": thread, "owner": owner,
                        "per_transaction": operations / transactions})
    return out


def views_rows(rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Budgets, pooled total at ten views (version 36) and eleven (version 38)."""
    out = []
    for keys in ("dbgen", "uuid"):
        for k in (10, 100, 1000):
            for mode in MODES:
                entry: dict[str, Any] = {"keys": keys, "k": k, "mode": mode}
                for version, label in ((36, "ten"), (38, "eleven")):
                    row = lookup(rows, version=version, keys=keys, k=k, arm="budgets",
                                 mode=mode, scope="pooled", part="total")
                    for percent in ("p50", "p90", "p99"):
                        entry[f"{label}_{percent}"] = row[percent]
                out.append(entry)
    return out


def write_csv(path: Path, rows: list[dict[str, Any]]) -> None:
    with path.open("w", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=list(rows[0]))
        writer.writeheader()
        for row in rows:
            writer.writerow({key: (f"{value:.4f}" if isinstance(value, float) else value)
                             for key, value in row.items()})


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("raw_dir", type=Path)
    parser.add_argument("--out", type=Path, default=Path(__file__).resolve().parent)
    args = parser.parse_args(argv)

    runs = load_runs(args.raw_dir)
    rows = latency_rows(runs)
    write_csv(args.out / "latency.csv", rows)
    write_csv(args.out / "headline.csv", headline_rows(rows))
    for name, cell in CDF_CELLS.items():
        write_csv(args.out / name, cdf_rows(runs, cell))
    write_csv(args.out / "heatmap.csv", heatmap_rows(rows))
    reads = read_rows(runs)
    write_csv(args.out / "reads.csv", reads)
    write_csv(args.out / "mechanism.csv", mechanism_rows(reads))
    write_csv(args.out / "prefetch.csv", prefetch_rows())
    write_csv(args.out / "views_10_11.csv", views_rows(rows))
    print(f"{len(runs)} runs, {len(rows)} latency rows -> {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
