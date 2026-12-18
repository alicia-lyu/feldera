#!/usr/bin/env python3
"""Checks a `measure.py` manifest for `view_check.sh`: the run finished, was verified or not as
asked, and, in a reconstructed run, each reader looks healthy.

Usage: python3 check_manifest.py MANIFEST [--verified]

`measure.py` has already refused any run whose report fails `report_problems`, so a complete
manifest passed those checks. This adds what `LINUX-HANDOFF.md` ("Pilot command", "Every view")
asks a person to read in the sequence's `reader_counts`, which has one row per reader, labeled
with the built views it serves (`consumers`; `V3+V10+V5+V18` for the chain they share), with the
reader's shared counters and `requests_by_view`, each consumer's own requests before the union:

- the readers that filter lines that failed a predicate have `entries_filtered` above 0 (a 0 means
  the predicate never reached the gate, or the data held no such line): `O+` when `V12` or `V4` is
  built (the filtered entries are summed over its sources, so one view's filter can hide the
  other's, and `N+` checks `V4`'s alone), `J+` when `V10` is built (the every-line source of `V3`,
  `V5` and `V18`, labeled `V3+V5+V18`, filters nothing), and `N+` when `V4` is built;
- every row's `requests` lies between its largest source and the sum of its sources, and each
  source is a built view (or the chain);
- `V18`'s `S+` and `Q-` filter nothing and take requests, and `Q-` requests at least as many as
  `S+` (it serves the orders of `ΔJ` too);
- `V4`'s `N+` and its source of `O+` share their driving delta and filter, so their requests are
  equal (and when `V4` alone feeds `O+`, so are their `entries_filtered`); `D-` filters nothing
  and requests at least as many.

It prints one line per run (mode, qualification status, views, state above the trie pipeline) and
exits 1 on any problem.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
from typing import Any

# The readers that filter, with the views whose filters feed them.
FILTERING_READERS = (("O+", ("V12", "V4")), ("J+", ("V10",)), ("N+", ("V4",)))


def reader_problems(report: dict[str, Any]) -> list[str]:
    """Why a reconstructed run's readers do not look healthy; `[]` for a native run."""
    if report.get("mode") != "reconstructed":
        return []
    views = set(report.get("configuration", {}).get("views", []))
    rows = (report.get("sequence") or {}).get("reader_counts")
    if not isinstance(rows, list):
        return ["the sequence has no reader_counts"]
    problems = []
    by_reader: dict[str, dict[str, Any]] = {}
    for row in rows:
        if row.get("reader") in by_reader:
            problems.append(f"reader {row.get('reader')} is reported twice")
        by_reader[row.get("reader")] = row

    def get(reader: str, field: str) -> int | None:
        value = by_reader.get(reader, {}).get(field)
        if not isinstance(value, int):
            problems.append(f"{reader}.{field} is {value!r}")
            return None
        return value

    for reader, feeders in FILTERING_READERS:
        if views.intersection(feeders) and (get(reader, "entries_filtered") or 0) == 0:
            problems.append(f"{reader} has entries_filtered 0")
    for row in by_reader.values():
        problems += source_problems(row, views)
    if "V4" in views:
        n_requests, n_filtered = get("N+", "requests"), get("N+", "entries_filtered")
        d_requests, d_filtered = get("D-", "requests"), get("D-", "entries_filtered")
        orders = by_reader.get("O+", {})
        o_requests = (orders.get("requests_by_view") or {}).get("V4")
        if o_requests != n_requests:
            problems.append(f"N+ and O+'s V4 source differ: requests {n_requests} and "
                            f"{o_requests}")
        if orders.get("consumers") == "V4" and orders.get("entries_filtered") != n_filtered:
            problems.append(f"N+ and O+ differ: entries_filtered {n_filtered} and "
                            f"{orders.get('entries_filtered')}")
        if d_filtered:
            problems.append(f"D- has entries_filtered {d_filtered}, expected 0")
        if None not in (d_requests, n_requests) and d_requests < n_requests:
            problems.append(f"D- has {d_requests} requests, fewer than N+'s {n_requests}")
    if "V18" in views:
        problems += v18_problems(get)
    return problems


def v18_problems(get: Any) -> list[str]:
    """`V18`'s two readers (`S+`, `Q-`) are asked by every line of `ΔL`, so they take requests and
    filter nothing, and `Q-` also serves the orders of `ΔJ`, so it requests at least as many."""
    s_requests, s_filtered = get("S+", "requests"), get("S+", "entries_filtered")
    q_requests, q_filtered = get("Q-", "requests"), get("Q-", "entries_filtered")
    problems = []
    if s_requests == 0:
        problems.append("S+ has no requests")
    if s_filtered:
        problems.append(f"S+ has entries_filtered {s_filtered}, expected 0")
    if q_filtered:
        problems.append(f"Q- has entries_filtered {q_filtered}, expected 0")
    if None not in (s_requests, q_requests) and q_requests < s_requests:
        problems.append(f"Q- has {q_requests} requests, fewer than S+'s {s_requests}")
    return problems


def source_problems(row: dict[str, Any], views: set[str]) -> list[str]:
    """Why a row's `requests_by_view` does not fit its `requests` and the built views."""
    reader = row.get("reader")
    by_view = row.get("requests_by_view")
    if not isinstance(by_view, dict) or not by_view:
        return [f"{reader}.requests_by_view is {by_view!r}"]
    problems = [f"{reader}.requests_by_view names {label}, which is not built"
                for label in by_view if not set(label.split("+")) <= views]
    sources = list(by_view.values())
    requests = row.get("requests")
    if all(isinstance(value, int) for value in [requests, *sources]) and not (
            max(sources) <= requests <= sum(sources)):
        problems.append(f"{reader} has {requests} requests, outside its sources {by_view}")
    return problems


def manifest_problems(manifest: dict[str, Any], verified: bool) -> list[str]:
    problems = []
    if manifest.get("status") != "complete":
        problems.append(f"the manifest's status is {manifest.get('status')!r}")
    problems += [f"manifest error: {error}" for error in manifest.get("errors", [])]
    runs = manifest.get("runs", [])
    if not runs:
        problems.append("the manifest has no runs")
    for run in runs:
        name = f"{run.get('mode')} run {run.get('repetition')}"
        if run.get("status") != "complete":
            problems.append(f"{name} is {run.get('status')!r}")
        report = run.get("driver") or {}
        if report.get("configuration", {}).get("verification") is not verified:
            problems.append(f"{name}: configuration.verification is "
                            f"{report.get('configuration', {}).get('verification')!r}, "
                            f"expected {verified}")
        problems += [f"{name}: {problem}" for problem in reader_problems(report)]
    return problems


def summary_lines(manifest: dict[str, Any]) -> list[str]:
    lines = []
    for run in manifest.get("runs", []):
        report = run.get("driver") or {}
        above = (report.get("sequence") or {}).get("state_above_the_trie_pipeline")
        lines.append(f"{run.get('mode')}: status {run.get('status')}, qualification "
                     f"{(run.get('qualification') or {}).get('status')}, views "
                     f"{report.get('configuration', {}).get('views')}, state above the trie "
                     f"pipeline {json.dumps(above)}")
    return lines


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--verified", action="store_true",
                        help="the run must have verified every transaction against the reference")
    args = parser.parse_args(argv)
    manifest = json.loads(args.manifest.read_text())
    print("\n".join(summary_lines(manifest)))
    problems = manifest_problems(manifest, args.verified)
    for problem in problems:
        print(f"check_manifest: {problem}", file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
