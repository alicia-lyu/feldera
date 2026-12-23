#!/usr/bin/env python3
"""Checks a `measure.py` manifest for `view_check.sh`: the run finished, was verified or not as
asked, and, in a reconstructed run, each reader looks healthy.

Usage: python3 check_manifest.py MANIFEST [--verified]

`measure.py` has already refused any run whose report fails `report_problems`, so a complete
manifest passed those checks. This adds what `LINUX-HANDOFF.md` ("Pilot command", "Every view")
asks a person to read in the sequence's `reader_counts`, which has one row per reader, labeled
with the built views it serves (`consumers`; `V3+V10+V5+V18+V7+V8` for the chain they share, and
`V3+V10+V5+V18+V7+V8+V22+V13` for `C+`, which `V22` and `V13` also read, and
`V3+V10+V5+V18+V7+V8+V13` for `O-`, which `V13` also reads, `V12+V4+V21` for `O+`, which
`V21` also reads, and `V3+V12+V10+V5+V18+V7+V8+V21` for `L-`), with the
reader's shared counters and `sources`, each consumer's own `requests` (before the union) and
`entries_filtered`. It checks only what real data can show; that a source's filter is its own and
cannot hide another's is fixed by the code and tested where it lives (`reader::tests` in dbsp):

- every row's `requests` lies between its largest source's and the sum of its sources', and each
  source is a built view (or the chain); a source that reports two (`V13`'s on `O-`, `V21`'s on
  `L-`, `SUMMED_SOURCES`) is a sum and does not count as a lower bound, since its two may ask for
  the same node;
- each filtering source of a built view has `entries_filtered` above 0 (a 0 means the predicate
  never reached the gate, or the data held no such line): `V12`'s and `V4`'s sources of `O+`,
  `V10`'s and `V7`'s sources of `J+`, `V4`'s `N+`, and `V21`'s sources of `O+` and `L-` (its late-line
  predicate);
- each reader that takes requests has some: `N+` and `D-` for `V4`, `S+` and `Q-` for `V18`,
  `N+` and `D-` for `V22` (the same names as `V4`'s, so a row is told apart by its consumers),
  and `V22`'s source of the shared `C+`, and `V13`'s sources of the shared `C+` and `O-` (`O-`
  reports `V13`'s two sources, on `ΔC` and on `ΔO`, as one), and `V21`'s five readers (`LO-`,
  `P+`, `N+`, `D-` and `LO+`; `N+` and `D-` again share their names with `V4`'s and `V22`'s) and its
  sources of the shared `O+` and `L-` (`L-` reports its two sources, on the late lines of `ΔL`
  and on `ΔO`, as one);
- `V4`'s `N+` and its source of `O+` share their driving delta and filter, so their requests and
  their filtered entries are equal.

It prints one line per run (mode, qualification status, views, state above the trie pipeline) and
exits 1 on any problem.

This docstring is the one home of the pass rules; `CLAUDE.md` ("The Mac view check") and
`LINUX-HANDOFF.md` ("Pilot command", "Every view") cite it and do not restate them. A view that adds
a filtering source adds it to `FILTERING_SOURCES`, and a reader that must take requests to
`REQUESTING_READERS`, and edits the list above in the same change.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
from typing import Any

# The sources whose filter must fire, each as (reader, source label, the view it belongs to).
FILTERING_SOURCES = (("O+", "V12", "V12"), ("O+", "V4", "V4"), ("J+", "V10", "V10"),
                     ("J+", "V7", "V7"), ("N+", "V4", "V4"), ("O+", "V21", "V21"),
                     ("L-", "V21", "V21"))
# The sources that a reader reports as one label although the view has two on it (each driven
# by a different delta), so the label's requests are their sum, and the two may ask for the same
# node: `V13`'s on `O-` and `V21`'s on `L-`. The sum can exceed the reader's union, so these labels
# do not bound it from below.
SUMMED_SOURCES = (("O-", "V13"), ("L-", "V21"))
# The readers that must take requests, with the view that builds them.
REQUESTING_READERS = (("N+", "V4"), ("D-", "V4"), ("S+", "V18"), ("Q-", "V18"), ("N+", "V22"),
                      ("D-", "V22"), ("C+", "V22"), ("C+", "V13"), ("O-", "V13"), ("LO-", "V21"),
                      ("P+", "V21"), ("N+", "V21"), ("D-", "V21"), ("LO+", "V21"), ("O+", "V21"),
                      ("L-", "V21"))


def reader_problems(report: dict[str, Any]) -> list[str]:
    """Why a reconstructed run's readers do not look healthy; `[]` for a native run."""
    if report.get("mode") != "reconstructed":
        return []
    views = set(report.get("configuration", {}).get("views", []))
    rows = (report.get("sequence") or {}).get("reader_counts")
    if not isinstance(rows, list):
        return ["the sequence has no reader_counts"]
    problems = []
    # A reader's name is not unique: `V4` and `V22` each have an `N+` and a `D-`, told apart by
    # their consumers.
    seen: set[tuple[Any, Any]] = set()
    for row in rows:
        identity = (row.get("reader"), row.get("consumers"))
        if identity in seen:
            problems.append(f"reader {row.get('reader')} is reported twice")
        seen.add(identity)
        problems += source_problems(row, views)

    def counts(reader: str, label: str) -> dict[str, int] | None:
        """The counts of one source of a reader, or `None` (reported) if it has none. The source
        is found by its label, which names its view or, for the chain, its views."""
        source = next((row["sources"][label] for row in rows
                       if row.get("reader") == reader
                       and isinstance(row.get("sources"), dict) and label in row["sources"]),
                      None)
        if not isinstance(source, dict):
            problem = f"{reader} has no source {label}"
            if problem not in problems:
                problems.append(problem)
            return None
        return source

    for reader, label, view in FILTERING_SOURCES:
        if view in views and (source := counts(reader, label)) is not None:
            if source.get("entries_filtered") == 0:
                problems.append(f"{reader}'s source {label} has entries_filtered 0")
    for reader, view in REQUESTING_READERS:
        if view in views and (source := counts(reader, view)) is not None:
            if source.get("requests") == 0:
                problems.append(f"{reader} has no requests")
    if "V4" in views:
        n_plus, o_plus = counts("N+", "V4"), counts("O+", "V4")
        if n_plus is not None and o_plus is not None:
            for field in ("requests", "entries_filtered"):
                if n_plus.get(field) != o_plus.get(field):
                    problems.append(f"N+ and O+'s V4 source differ: {field} "
                                    f"{n_plus.get(field)} and {o_plus.get(field)}")
    return problems


def source_problems(row: dict[str, Any], views: set[str]) -> list[str]:
    """Why a row's `sources` do not fit its `requests` and the built views."""
    reader = row.get("reader")
    sources = row.get("sources")
    if not isinstance(sources, dict) or not sources:
        return [f"{reader}.sources is {sources!r}"]
    problems = [f"{reader}.sources names {label}, which is not built"
                for label in sources if not set(label.split("+")) <= views]
    for label, source in sources.items():
        for field in ("requests", "entries_filtered"):
            if not isinstance(source, dict) or not isinstance(source.get(field), int):
                problems.append(f"{reader}.sources[{label}].{field} is "
                                f"{source.get(field) if isinstance(source, dict) else source!r}")
    if problems:
        return problems
    asked = [source["requests"] for source in sources.values()]
    single = [source["requests"] for label, source in sources.items()
              if (reader, label) not in SUMMED_SOURCES]
    requests = row.get("requests")
    if isinstance(requests, int) and not max(single, default=0) <= requests <= sum(asked):
        problems.append(f"{reader} has {requests} requests, outside its sources' {asked}")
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
