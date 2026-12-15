#!/usr/bin/env python3
"""Checks a `measure.py` manifest for `view_check.sh`: the run finished, was verified or not as
asked, and, in a reconstructed run, each view's readers look healthy.

Usage: python3 check_manifest.py MANIFEST [--verified]

`measure.py` has already refused any run whose report fails `report_problems`, so a complete
manifest passed those checks. This adds what `LINUX-HANDOFF.md` ("Pilot command", "Every view")
asks a person to read, per view and reader of the sequence's `reader_counts`:

- `V12.O+`, `V10.J+` and `V4.N+` filter lines that failed their predicate, so `entries_filtered`
  is above 0 (a 0 means the predicate never reached the gate, or the data held no such line);
- `V4.N+` and `V4.O+` share their driving delta and filter, so their `requests` and
  `entries_filtered` are equal, and `V4.D-` filters nothing and requests at least as many.

It prints one line per run (mode, qualification status, views, state above the trie pipeline) and
exits 1 on any problem.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
from typing import Any

FILTERING_READERS = (("V12", "O+"), ("V10", "J+"), ("V4", "N+"))


def reader_problems(report: dict[str, Any]) -> list[str]:
    """Why a reconstructed run's readers do not look healthy; `[]` for a native run."""
    if report.get("mode") != "reconstructed":
        return []
    views = set(report.get("configuration", {}).get("views", []))
    counts = (report.get("sequence") or {}).get("reader_counts")
    if not isinstance(counts, dict):
        return ["the sequence has no reader_counts"]
    problems = []

    def get(view: str, reader: str, field: str) -> int | None:
        value = counts.get(view, {}).get(reader, {}).get(field)
        if not isinstance(value, int):
            problems.append(f"{view}.{reader}.{field} is {value!r}")
            return None
        return value

    for view, reader in FILTERING_READERS:
        if view in views and (get(view, reader, "entries_filtered") or 0) == 0:
            problems.append(f"{view}.{reader} has entries_filtered 0")
    if "V4" in views:
        n_requests, o_requests = get("V4", "N+", "requests"), get("V4", "O+", "requests")
        n_filtered, o_filtered = (get("V4", "N+", "entries_filtered"),
                                  get("V4", "O+", "entries_filtered"))
        d_requests, d_filtered = get("V4", "D-", "requests"), get("V4", "D-", "entries_filtered")
        if n_requests != o_requests or n_filtered != o_filtered:
            problems.append(f"V4.N+ and V4.O+ differ: requests {n_requests} and {o_requests}, "
                            f"entries_filtered {n_filtered} and {o_filtered}")
        if d_filtered:
            problems.append(f"V4.D- has entries_filtered {d_filtered}, expected 0")
        if None not in (d_requests, n_requests) and d_requests < n_requests:
            problems.append(f"V4.D- has {d_requests} requests, fewer than N+'s {n_requests}")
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
