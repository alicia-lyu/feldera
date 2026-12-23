#!/usr/bin/env python3
"""Adds updates of Partsupp, Part and Supplier to a refresh list, for views on MI_P.

TPC-H's refreshes change only Orders and Lineitem. This script takes a workload that
``col-ivm/prepare_inputs.py`` wrote and gives each of its refreshes, RF1 and RF2 alike, updates of
existing rows of the three other tables, for the driver to run in the refresh's own transaction.
The refresh's own files are copied unchanged, and the base tables are too, so existing images fit.

Each refresh updates a sample of each table's rows, uniform and without repeats. The sizes are
``--partsupp-rows``, ``--part-rows`` and ``--supplier-rows``. TPC-H defines no refresh of these
tables, so the defaults mirror RF1's share of Orders (1,500 of 1,500,000 at scale factor 1): 0.1%
of each table at that scale. No key changes, and no row is inserted or deleted.

- Partsupp: ``ps_availqty`` and ``ps_supplycost``, drawn from dbgen's ranges.
- Part: ``p_name``, ``p_mfgr`` with ``p_brand`` (dbgen derives one from the other), ``p_type``,
  ``p_size`` and ``p_container``, each taken from a random base part of its own.
- Supplier: ``s_nationkey`` with ``s_phone``'s country code, and ``s_comment``, each taken from a
  random base supplier of its own. So a comment that Q16 looks for stays as rare as dbgen makes it.

A row updated twice keeps its first update's values until the second. Files have dbgen's formats,
one a table and refresh. ``<out>/update-manifest.json`` records the seed, the sizes, the number of
suppliers whose complaint (Q16's test) comes or goes, and the checksums. Equal seeds and inputs
give equal outputs on one Python version.

    update_tables.py --refresh-list WORKLOAD/refreshes.json --base DBGEN_DIR --out NEW_DIR [--seed 1]
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import random
import re
import shutil
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "col-ivm"))
from prepare_inputs import file_record  # noqa: E402

# The columns' positions in dbgen's files.
PS_AVAILQTY, PS_SUPPLYCOST = 2, 3
P_NAME, P_MFGR, P_BRAND, P_TYPE, P_SIZE, P_CONTAINER = 1, 2, 3, 4, 5, 6
S_NATIONKEY, S_PHONE, S_COMMENT = 3, 4, 6
# Columns that change together, so that a row stays one that dbgen could write.
PART_GROUPS = [(P_NAME,), (P_MFGR, P_BRAND), (P_TYPE,), (P_SIZE,), (P_CONTAINER,)]
# dbgen's ranges (TPC-H clause 4.2.3), the cost in cents.
AVAILQTY_RANGE = (1, 9_999)
SUPPLYCOST_RANGE = (100, 100_000)
COMPLAINT = re.compile("Customer.*Complaints")
# The refresh list's name of each table, and dbgen's.
TABLES = {"suppliers": "supplier.tbl", "parts": "part.tbl", "partsupps": "partsupp.tbl"}


class InputError(ValueError):
    """The refresh list or a sample size does not fit the base tables."""


def update_partsupp(row: list[str], generator: random.Random, _base: list[list[str]]) -> None:
    cost = generator.randint(*SUPPLYCOST_RANGE)
    row[PS_AVAILQTY] = str(generator.randint(*AVAILQTY_RANGE))
    row[PS_SUPPLYCOST] = f"{cost // 100}.{cost % 100:02}"


def update_part(row: list[str], generator: random.Random, base: list[list[str]]) -> None:
    for group in PART_GROUPS:
        donor = generator.choice(base)
        for column in group:
            row[column] = donor[column]


def update_supplier(row: list[str], generator: random.Random, base: list[list[str]]) -> None:
    donor = generator.choice(base)
    row[S_NATIONKEY] = donor[S_NATIONKEY]
    # dbgen's country code is the nation's key plus ten.
    row[S_PHONE] = donor[S_PHONE].split("-", 1)[0] + "-" + row[S_PHONE].split("-", 1)[1]
    row[S_COMMENT] = generator.choice(base)[S_COMMENT]


UPDATES = {"suppliers": update_supplier, "parts": update_part, "partsupps": update_partsupp}


class Table:
    """A table's rows as the updates so far leave them, beside the base rows."""

    def __init__(self, name: str, path: Path, sample: int) -> None:
        self.name = name
        self.sample = sample
        self.base = [row.split("|") for row in path.read_text().splitlines()]
        self.rows = list(self.base)
        if not 0 <= sample <= len(self.rows):
            raise InputError(f"{path} has {len(self.rows)} rows; cannot update {sample}")

    def update(self, generator: random.Random) -> list[tuple[list[str], list[str]]]:
        """Updates a new sample of the rows; each row before and after, in table order."""
        changes = []
        for index in sorted(generator.sample(range(len(self.rows)), self.sample)):
            before = self.rows[index]
            after = list(before)
            UPDATES[self.name](after, generator, self.base)
            self.rows[index] = after
            changes.append((before, after))
        return changes


def complains(supplier: list[str]) -> bool:
    return COMPLAINT.search(supplier[S_COMMENT]) is not None


def add_updates(refresh_list: Path, base: Path, out: Path, sizes: dict[str, int], seed: int) -> dict:
    """Writes the workload with updates to the new directory ``out``; returns its manifest."""
    refreshes = json.loads(refresh_list.read_text())
    for number, refresh in enumerate(refreshes, 1):
        if TABLES.keys() & refresh.keys():
            raise InputError(f"refresh {number} already has updates")
    tables = [Table(name, base / file, sizes[name]) for name, file in TABLES.items()]
    out.mkdir(parents=True)
    complaint_changes = 0
    for number, refresh in enumerate(refreshes, 1):
        for name in refresh.values():
            shutil.copyfile(refresh_list.parent / name, out / name)
        for table in tables:
            if table.sample == 0:
                continue
            changes = table.update(random.Random(f"{seed}:update-{table.name}:{number}"))
            file = f"update-{table.name}-{number}.tbl"
            (out / file).write_text("".join("|".join(after) + "\n" for _, after in changes))
            refresh[table.name] = file
            if table.name == "suppliers":
                complaint_changes += sum(complains(before) != complains(after)
                                         for before, after in changes)
    (out / "refreshes.json").write_text(json.dumps(refreshes, indent=2) + "\n")
    manifest = {
        "seed": seed, "rows_per_refresh": sizes, "refreshes": len(refreshes),
        "supplier_complaint_changes": complaint_changes,
        "source": {"refresh_list": str(refresh_list.resolve()), "base": str(base.resolve())},
        "outputs": {path.name: file_record(path) for path in sorted(out.iterdir())},
    }
    (out / "update-manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return manifest


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--refresh-list", type=Path, required=True)
    parser.add_argument("--base", type=Path, required=True,
                        help=f"dbgen's {', '.join(TABLES.values())}")
    parser.add_argument("--out", type=Path, required=True, help="a new directory")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--partsupp-rows", type=int, default=800, help="per refresh; 0 for none")
    parser.add_argument("--part-rows", type=int, default=200, help="per refresh; 0 for none")
    parser.add_argument("--supplier-rows", type=int, default=10, help="per refresh; 0 for none")
    args = parser.parse_args()
    if args.out.exists():
        sys.exit(f"{args.out} already exists")
    sizes = {"suppliers": args.supplier_rows, "parts": args.part_rows,
             "partsupps": args.partsupp_rows}
    manifest = add_updates(args.refresh_list, args.base, args.out, sizes, args.seed)
    print(json.dumps({key: manifest[key] for key in
                      ("rows_per_refresh", "refreshes", "supplier_complaint_changes")}, indent=2))


if __name__ == "__main__":
    main()
