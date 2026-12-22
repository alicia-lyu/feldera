"""Tests of update_tables.py: python3 -m unittest test_update_tables."""

import json
from pathlib import Path
import tempfile
import unittest

from update_tables import InputError, add_updates

SIZES = {"suppliers": 3, "parts": 5, "partsupps": 7}
FILES = {"suppliers": ("supplier.tbl", 1), "parts": ("part.tbl", 1), "partsupps": ("partsupp.tbl", 2)}
# The columns that an update may change.
CHANGING = {"suppliers": {3, 4, 6}, "parts": {1, 2, 3, 4, 5, 6}, "partsupps": {2, 3}}


def fields(path):
    return [row.split("|") for row in path.read_text().splitlines()]


class UpdateTables(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        (self.root / "supplier.tbl").write_text("".join(
            f"{key}|name{key}|address|{key % 25}|{key % 25 + 10}-{key}|1.00|"
            f"{'Customer x Complaints' if key % 2 else 'quiet'}{key}|\n" for key in range(1, 21)))
        (self.root / "part.tbl").write_text("".join(
            f"{key}|name{key}|Manufacturer#{key % 5}|Brand#{key % 5}{key % 3}|type{key}|{key}|"
            f"box{key}|9.00|comment{key}|\n" for key in range(1, 31)))
        (self.root / "partsupp.tbl").write_text("".join(
            f"{part}|{supplier}|1|0.01|comment|\n" for part in range(1, 31) for supplier in (1, 2)))
        for name in ("o", "l", "d"):
            (self.root / name).write_text(f"{name}\n")
        self.list = self.root / "refreshes.json"
        self.items = [{"rf1_orders": "o", "rf1_lines": "l"}, {"rf2": "d"}] * 4
        self.list.write_text(json.dumps(self.items))

    def add(self, name, seed=1, **sizes):
        out = self.root / name
        return out, add_updates(self.list, self.root, out, {**SIZES, **sizes}, seed)

    def test_every_refresh_updates_existing_rows_in_the_named_columns_only(self):
        out, manifest = self.add("out")
        items = json.loads((out / "refreshes.json").read_text())
        self.assertEqual(len(items), len(self.items))
        complaint_changes = 0
        for table, (file, key_length) in FILES.items():
            current = {tuple(row[:key_length]): row for row in fields(self.root / file)}
            for item in items:
                rows = fields(out / item[table])
                keys = {tuple(row[:key_length]) for row in rows}
                self.assertEqual(len(keys), SIZES[table])
                self.assertEqual(len(rows), SIZES[table])
                for row in rows:
                    old = current[tuple(row[:key_length])]
                    changed = {i for i, pair in enumerate(zip(old, row, strict=True))
                               if pair[0] != pair[1]}
                    self.assertLessEqual(changed, CHANGING[table])
                    if table == "suppliers":
                        self.assertEqual(int(row[4].split("-")[0]), int(row[3]) + 10)
                        complaint_changes += ("Complaints" in old[6]) != ("Complaints" in row[6])
                    if table == "parts":
                        self.assertEqual(row[2][-1], row[3][-2])
                    if table == "partsupps":
                        self.assertTrue(1 <= int(row[2]) <= 9999)
                        self.assertTrue(1 <= float(row[3]) <= 1000)
                    current[tuple(row[:key_length])] = row
        self.assertGreater(complaint_changes, 0)
        self.assertEqual(manifest["supplier_complaint_changes"], complaint_changes)

    def test_the_orders_files_are_copied(self):
        out, _ = self.add("out")
        for item, old in zip(json.loads((out / "refreshes.json").read_text()), self.items):
            self.assertEqual({key: item[key] for key in old}, old)
        for name in ("o", "l", "d"):
            self.assertEqual((out / name).read_bytes(), (self.root / name).read_bytes())

    def test_a_table_of_size_zero_is_left_alone_and_changes_no_other(self):
        full, _ = self.add("full")
        out, _ = self.add("out", parts=0)
        for item in json.loads((out / "refreshes.json").read_text()):
            self.assertNotIn("parts", item)
            for table in ("suppliers", "partsupps"):
                self.assertEqual((out / item[table]).read_bytes(), (full / item[table]).read_bytes())

    def test_the_seed_decides_the_output(self):
        first, again, other = (self.add(name, seed)[0] for name, seed in (("a", 1), ("b", 1), ("c", 2)))
        name = "update-partsupps-1.tbl"
        self.assertEqual((first / name).read_bytes(), (again / name).read_bytes())
        self.assertNotEqual((first / name).read_bytes(), (other / name).read_bytes())

    def test_a_bad_size_and_a_list_with_updates_are_refused(self):
        for size in (-1, 21):
            with self.assertRaises(InputError):
                self.add(f"bad{size}", suppliers=size)
        self.list.write_text(json.dumps([{"rf2": "d", "parts": "p"}]))
        with self.assertRaises(InputError):
            self.add("twice")


if __name__ == "__main__":
    unittest.main()
