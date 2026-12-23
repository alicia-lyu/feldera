#!/usr/bin/env python3
"""The view set of the Q3 program: which views of `q3.sql` a build maintains.

The program is built with a chosen subset of `q3.sql`'s `CREATE MATERIALIZED VIEW` statements, in
both modes (user decision of 2026-12-14, `docs/design/merged-index/decisions.md`). `q3.sql` is the
one list: its view names, in file order, are the canonical set and its order. `generate.sh --views`
writes a copy of `q3.sql` that keeps its tables and only the chosen views, and the Cargo features
`view-v3`, `view-v12`, `view-v4`, `view-v10`, `view-v5`, `view-v18`, `view-v7`, `view-v8`, `view-v22`, `view-v13`, `view-v21` of the driver select the same set in the
hand-written circuit. The views are read from `q3.sql`, so a further view is known here once it is
defined there.

Command line (every command takes `--sql PATH`, default `q3.sql` beside this file):

    views.py list [--without VIEW]    the canonical set, comma-separated, minus one view
    views.py filter [--views LIST] --output OUT
                                      write q3.sql without the views outside LIST (default: all),
                                      and print the canonical form of LIST
    views.py features [LIST]          the Cargo features that select LIST (default: all)
    views.py transcripts FULL SUBSET --dropped VIEW
                                      check that the transcript of a build without VIEW is the
                                      full set's transcript with VIEW's objects removed
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import re
import sys

Q3_SQL = Path(__file__).with_name("q3.sql")
_VIEW_STATEMENT = re.compile(r"^\s*CREATE\s+MATERIALIZED\s+VIEW\s+(\w+)\b", re.IGNORECASE)


def _code(line: str) -> str:
    """`line` without its `--` comment."""
    return line.split("--", 1)[0]


def split_statements(sql: str) -> list[tuple[str | None, str]]:
    """The SQL text as chunks, each a statement with the comments and blank lines before it, in
    order. A chunk's first element is its view's name if the statement is a `CREATE MATERIALIZED
    VIEW`, else `None`. Text after the last statement is a chunk of its own."""
    chunks: list[tuple[str | None, str]] = []
    pending: list[str] = []
    name: str | None = None
    for line in sql.splitlines(keepends=True):
        pending.append(line)
        code = _code(line)
        if name is None:
            found = _VIEW_STATEMENT.match(code)
            name = found.group(1) if found else None
        if code.rstrip().endswith(";"):
            chunks.append((name, "".join(pending)))
            pending, name = [], None
    if pending:
        chunks.append((None, "".join(pending)))
    return chunks


def view_names(sql: str) -> list[str]:
    """The names of the materialized views `sql` defines, in file order."""
    return [name for name, _ in split_statements(sql) if name is not None]


def parse_view_list(text: str, available: list[str]) -> list[str]:
    """The set that the comma-separated `text` names, in the canonical order of `available`.
    Rejects an empty set, an unknown name, and a repeated one: a typo must not build a different
    set than the one asked for."""
    names = [name.strip() for name in text.split(",")]
    if not text.strip() or "" in names:
        raise ValueError(f"empty view in the list {text!r}")
    unknown = [name for name in names if name not in available]
    if unknown:
        raise ValueError(f"unknown view {unknown[0]!r}: the views are {', '.join(available)}")
    repeated = sorted({name for name in names if names.count(name) > 1})
    if repeated:
        raise ValueError(f"view {repeated[0]!r} is listed twice")
    return [name for name in available if name in names]


def filter_views(sql: str, keep: list[str]) -> str:
    """`sql` with every `CREATE MATERIALIZED VIEW` outside `keep` removed, together with the
    comments directly before it. Tables and every other statement stay."""
    return "".join(text for name, text in split_statements(sql) if name is None or name in keep)


def feature_names(views: list[str]) -> list[str]:
    """The driver's Cargo features that select `views`: `V12` is `view-v12`."""
    return [f"view-{name.lower()}" for name in views]


def transcript_problems(full: list, subset: list, dropped: str) -> list[str]:
    """Why `subset`, the transcript of a build without `dropped`, is not `full`, the full set's
    transcript, with that view's object removed from every entry. Empty when they agree."""
    if len(full) != len(subset):
        return [f"the full transcript has {len(full)} entries, the subset's {len(subset)}"]
    problems = []
    for position, (whole, part) in enumerate(zip(full, subset)):
        if dropped not in whole:
            problems.append(f"entry {position} of the full transcript has no {dropped} object")
        if dropped in part:
            problems.append(f"entry {position} of the subset's transcript has a {dropped} object")
        expected = {name: value for name, value in whole.items() if name != dropped}
        if expected != part:
            name = whole.get("transaction", position)
            problems.append(f"entry {position} ({name}) differs outside {dropped}")
    return problems


def _read_views(sql_path: Path) -> tuple[str, list[str]]:
    sql = sql_path.read_text()
    return sql, view_names(sql)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--sql", type=Path, default=Q3_SQL)
    commands = parser.add_subparsers(dest="command", required=True)
    listing = commands.add_parser("list")
    listing.add_argument("--without", metavar="VIEW")
    filtering = commands.add_parser("filter")
    filtering.add_argument("--views", metavar="LIST")
    filtering.add_argument("--output", type=Path, required=True)
    features = commands.add_parser("features")
    features.add_argument("views", nargs="?", metavar="LIST")
    transcripts = commands.add_parser("transcripts")
    transcripts.add_argument("full", type=Path)
    transcripts.add_argument("subset", type=Path)
    transcripts.add_argument("--dropped", required=True, metavar="VIEW")
    args = parser.parse_args(argv)
    try:
        sql, available = _read_views(args.sql)
        if not available:
            raise ValueError(f"{args.sql} defines no materialized view")
        if args.command == "list":
            if args.without is not None and args.without not in available:
                raise ValueError(f"unknown view {args.without!r}")
            kept = [name for name in available if name != args.without]
            if not kept:
                raise ValueError(f"nothing is left without {args.without}")
            print(",".join(kept))
        elif args.command == "filter":
            kept = (available if args.views is None
                    else parse_view_list(args.views, available))
            args.output.write_text(filter_views(sql, kept))
            print(",".join(kept))
        elif args.command == "features":
            kept = (available if args.views is None
                    else parse_view_list(args.views, available))
            print(",".join(feature_names(kept)))
        else:
            if args.dropped not in available:
                raise ValueError(f"unknown view {args.dropped!r}")
            problems = transcript_problems(json.loads(args.full.read_text()),
                                           json.loads(args.subset.read_text()), args.dropped)
            if problems:
                raise ValueError("; ".join(problems))
            print(f"{args.subset.name} is {args.full.name} without {args.dropped}")
    except ValueError as error:
        print(f"views.py: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
