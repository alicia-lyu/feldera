from __future__ import annotations

import copy
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import image_space  # noqa: E402

SPEC = importlib.util.spec_from_file_location("trace_inventory", HERE / "trace_inventory.py")
trace_inventory = importlib.util.module_from_spec(SPEC)
sys.modules["trace_inventory"] = trace_inventory
SPEC.loader.exec_module(trace_inventory)

UUID = "01a25c6f-dbd8-7483-8fb5-a19b1b8e403a"

# A generated view circuit with one input (customer), an index of it on its second column, and a
# filtered index of it with no value, on lines 9 to 13 and 14 to 20.
LIB_RS = """\
fn circuit() {
let (s0, handle_s0) = __circuit.add_input_zset::<Tup2<i64, i64>>();
s0.set_persistent_id(hash);
deserialize_table_record!(struct_a["customer", Variant, 2] {
    (field0, "c_custkey", false, i64, |_| None),
    (field1, "c_nationkey", false, i64, |_| None),
});
let hash = Some("a");
let s1: Stream<RootCircuit, IndexedWSet<Tup1<i64>, Tup1<i64>>> = s0.map_index(
    move |p0: &Tup2<i64, i64>| -> (Tup1<i64>, Tup1<i64>) {
        (Tup1::new((*p0).1), Tup1::new((*p0).0))
    },
);
s1.set_persistent_id(hash);
let hash = Some("b");
let s2: Stream<RootCircuit, IndexedWSet<Tup1<i64>, Tup0>> = s0.flat_map_index(
    move |p0: &Tup2<i64, i64>| -> Option<(Tup1<i64>, Tup0)> {
        (if (!lt__((*p0).0, (*p0).1)) {
            return None::<(Tup1<i64>, Tup0)>;
        });
        let p1: (Tup1<i64>, Tup0) = (Tup1::new((*p0).0), STATIC_x.clone());
        Some(p1)
    },
);
s2.set_persistent_id(hash);
let s3: Stream<RootCircuit, IndexedWSet<Tup1<i64>, Tup0>> = s1.join_index_balanced(
    &s2,
    move |p0: &Tup1<i64>, p1: &Tup1<i64>, p2: &Tup0| -> Option<(Tup1<i64>, Tup0)> { None },
);
let s4: Stream<RootCircuit, IndexedWSet<Tup1<i64>, Tup1<bool>>> = s0.map_index(
    move |p0: &Tup2<i64, i64>| -> (Tup1<i64>, Tup1<bool>) {
        (Tup1::new((*p0).1), STATIC_flag.clone())
    },
);
let s5: Stream<RootCircuit, IndexedWSet<Tup1<i64>, Option<Tup1<bool>>>> = s4.map_index(
    move |p0: (&Tup1<i64>, &Tup1<bool>, )| -> (Tup1<i64>, Option<Tup1<bool>>) {
        (Tup1::new((*p0.0).0), Some(Tup1::new((*p0.1).0)))
    },
);
}
"""

TABLES = {"customer": ["c_custkey", "c_nationkey"]}
CUSTOMERS = ["1|7|", "2|7|", "3|8|"]


def node(identifier: str, label: str) -> dict:
    return {"Simple": {"id": identifier, "label": label + "\\lruntime_percent: 1%"}}


def cluster(identifier: str, label: str, nodes: list[dict]) -> dict:
    return {"Cluster": {"id": identifier, "label": label, "nodes": nodes}}


def edge(source: str, target: str) -> dict:
    return {"from_node": source, "from_cluster": False, "to_node": target, "to_cluster": False}


def graph(extra_nodes: list[dict] | None = None, extra_edges: list[dict] | None = None) -> dict:
    """The view circuit's graph: the customer input, and the trace of `s1` (line 8 of LIB_RS)
    with its writer `Map`, the trace's own cluster, and the materialized view `v3`."""
    nodes = [
        cluster("c0", "input_zset @ s/o/d/input.rs:219:14", [node("nn0", "Input @ s/o/d/input.rs:1:1")]),
        cluster("c1", "create table customer @ catalog.rs:1:1",
                [node("nn1", "Accumulator @ a.rs:1:1"), node("nn2", "AccumulateOutput")]),
        node("nn3", "Map @ q/s/lib.rs:9:30"),
        node("nn4", "Accumulator @ a.rs:1:1"),
        cluster("c2", "shard_accumulate_trace @ s/o/d/accumulate_trace.rs:95:25",
                [node("nn6", "AccumulateTraceAppend"), node("nn5", "Z1 (trace)")]),
        cluster("c3", "create materialized view v3 @ catalog.rs:597:17", [
            node("nn7", "Accumulator @ a.rs:1:1"),
            cluster("c3_0", "shard_accumulate_integrate_trace @ s/o/d/accumulate_trace.rs:431:25",
                    [node("nn9", "AccumulateUntimedTraceAppend"), node("nn8", "Z1 (trace)")])]),
        *(extra_nodes or []),
    ]
    edges = [edge("nn0", "nn1"), edge("nn1", "nn2"), edge("nn0", "nn3"), edge("nn3", "nn4"),
             edge("nn4", "nn6"), edge("nn6", "nn5"), edge("nn5", "nn6"),
             edge("nn3", "nn7"), edge("nn7", "nn9"), edge("nn9", "nn8"), edge("nn8", "nn9"),
             *(extra_edges or [])]
    return {"nodes": {"id": "n", "label": "root", "nodes": nodes}, "edges": edges}


def blocks_line(file: str, key_rows: int, value_rows: int | None) -> dict:
    levels = [{"rows": key_rows, "data": 100, "index": 10, "data_blocks": 1}]
    if value_rows is not None:
        levels.append({"rows": value_rows, "data": 100, "index": 10, "data_blocks": 1})
    return {"file": file, "size": 1000, "blocks": {"filter": 0, "trailer": 8, "unreferenced": 0,
                                                    "levels": levels}}


ENTRIES = [
    {"name": "by_nation", "views": ["V10"], "role": "customer by nation", "excluded": True,
     "found_by": {"circuit": 1, "descriptor": "customer[key=c_nationkey; value=c_custkey]"},
     "count": {"keys": "SELECT COUNT(DISTINCT c_nationkey) FROM customer",
               "values": "SELECT COUNT(*) FROM customer"}},
    {"name": "view_v3", "views": ["V3"], "role": "V3's integral",
     "found_by": {"circuit": 1, "descriptor": "view v3"},
     "count": {"keys": "SELECT COUNT(*) FROM customer", "values": None}},
]


class TraceInventoryTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        (self.root / "customer.tbl").write_text("\n".join(CUSTOMERS) + "\n")
        self.connection = trace_inventory.load_tables(self.root, TABLES)
        self.generated = trace_inventory.GeneratedCircuit(LIB_RS)
        self.graphs = {1: image_space.Graph(graph())}

    def image(self, lists: dict[str, list[str]]) -> image_space.Image:
        image = self.root / "native-A"
        checkpoint = image / "storage" / UUID
        checkpoint.mkdir(parents=True, exist_ok=True)
        (image / "image.json").write_text(json.dumps(
            {"settings": {"mode": "native"}, "checkpoint": {"uuid": UUID}}))
        for trace, files in lists.items():
            (checkpoint / f"pspine-batches-{trace}.dat").write_text(json.dumps({"files": files}))
        return image_space.open_image(image)

    def expected(self, entries: list[dict] | None = None) -> dict:
        return {"tables": TABLES, "modes": {"native": {
            "traces": copy.deepcopy(ENTRIES if entries is None else entries)}}}

    def check(self, lines: list[dict], expected: dict | None = None,
              lists: dict[str, list[str]] | None = None) -> "trace_inventory.Result":
        image = self.image(lists or {"0-c1-5": ["a"], "0-c1-8": ["b"]})
        return trace_inventory.check_image("native", expected or self.expected(), image, lines,
                                           self.graphs, self.generated, self.connection)

    def good_lines(self) -> list[dict]:
        return [blocks_line("a", 2, 3), blocks_line("b", 3, None)]

    def test_a_tbl_line_may_or_may_not_end_with_a_pipe(self) -> None:
        (self.root / "customer.tbl").write_text("1|7\n2|7|\n")
        connection = trace_inventory.load_tables(self.root, TABLES)
        self.assertEqual(trace_inventory.count(connection, "SELECT COUNT(*) FROM customer"), 2)
        (self.root / "customer.tbl").write_text("1|7|8\n")
        with self.assertRaisesRegex(ValueError, "3 fields, expected 2"):
            trace_inventory.load_tables(self.root, TABLES)

    def test_the_generated_circuit_renders_its_streams(self) -> None:
        self.assertEqual(self.generated.describe("s1"),
                         "customer[key=c_nationkey; value=c_custkey]")
        self.assertEqual(self.generated.describe("s2"), "customer[where; key=c_custkey; value=]")
        self.assertEqual(self.generated.describe("s3"),
                         "join(customer[key=c_nationkey; value=c_custkey], "
                         "customer[where; key=c_custkey; value=])")
        self.assertEqual(self.generated.stream_at(9), "s1")

    def test_a_constant_value_built_from_a_static_has_no_columns(self) -> None:
        self.assertEqual(self.generated.describe("s4"), "customer[key=c_nationkey; value=]")

    def test_a_rekeyed_operator_output_is_named_by_its_operator(self) -> None:
        self.assertEqual(self.generated.describe("s5"),
                         "map_index(customer[key=c_nationkey; value=])")

    def test_an_input_whose_call_rustfmt_moved_to_the_next_line_is_still_an_input(self) -> None:
        wrapped = LIB_RS.replace(
            "let (s0, handle_s0) = __circuit.add_input_zset::<Tup2<i64, i64>>();",
            "let (s0, handle_s0) = __circuit\n    .add_input_zset::<Tup2<i64, i64>>();")
        self.assertNotEqual(wrapped, LIB_RS)
        generated = trace_inventory.GeneratedCircuit(wrapped)
        self.assertEqual(generated.table_of, {"s0": "customer"})
        self.assertEqual(generated.describe("s1"), "customer[key=c_nationkey; value=c_custkey]")

    def test_an_index_over_a_map_that_picks_fields_names_the_picked_columns(self) -> None:
        projected = LIB_RS.replace("""let s3: Stream""", """let s6: Stream<RootCircuit, WSet<Tup1<i64>>> = s0.map(
    move |p0: &Tup2<i64, i64>| -> Tup1<i64> { Tup1::new((*p0).1) },
);
let s7: Stream<RootCircuit, IndexedWSet<Tup1<i64>, Tup0>> = s6.map_index(
    move |p0: &Tup1<i64>| -> (Tup1<i64>, Tup0) { (Tup1::new((*p0).0), STATIC_x.clone()) },
);
let s8: Stream<RootCircuit, WSet<Tup1<i64>>> = s0.map(
    move |p0: &Tup2<i64, i64>| -> Tup1<i64> { Tup1::new(plus((*p0).0, (*p0).1)) },
);
let s3: Stream""")
        generated = trace_inventory.GeneratedCircuit(projected)
        self.assertEqual(generated.stream_columns("s6"), {0: "c_nationkey"})
        self.assertEqual(generated.describe("s7"), "map(customer)[key=c_nationkey; value=]")
        # A map that computes a value does not only pick fields.
        self.assertIsNone(generated.stream_columns("s8"))

    def test_a_re_index_of_a_computed_stream_renders_as_an_operator(self) -> None:
        computed = LIB_RS.replace("""let s3: Stream""", """let s9: Stream<RootCircuit, WSet<Tup2<i64, i64>>> = s0.distinct().mark_distinct();
let s10: Stream<RootCircuit, IndexedWSet<Tup1<i64>, Tup0>> = s9.map_index(
    move |p0: &Tup2<i64, i64>| -> (Tup1<i64>, Tup0) { (Tup1::new((*p0).1), STATIC_x.clone()) },
);
let s3: Stream""")
        generated = trace_inventory.GeneratedCircuit(computed)
        self.assertEqual(generated.describe("s10"), "map_index(distinct(customer))")

    def test_a_trace_is_found_by_its_writer_and_a_view_by_its_catalog_cluster(self) -> None:
        graph_ = self.graphs[1]
        self.assertEqual(trace_inventory.describe_trace(graph_, 5, self.generated),
                         "customer[key=c_nationkey; value=c_custkey]")
        self.assertEqual(trace_inventory.describe_trace(graph_, 8, self.generated), "view v3")
        self.assertIsNone(trace_inventory.describe_trace(graph_, 99, self.generated))

    def test_traces_described_alike_are_told_apart_by_their_order(self) -> None:
        # A second operator writes the same statement (line 9) into a trace of its own.
        twin = [node("nn20", "Map @ q/s/lib.rs:9:30"), node("nn21", "Accumulator @ a.rs:1:1"),
                cluster("c9", "shard_accumulate_trace @ s/o/d/accumulate_trace.rs:95:25",
                        [node("nn23", "AccumulateTraceAppend"), node("nn22", "Z1 (trace)")])]
        twin_edges = [edge("nn20", "nn21"), edge("nn21", "nn23"), edge("nn23", "nn22"),
                      edge("nn22", "nn23")]
        graphs = {1: image_space.Graph(graph(twin, twin_edges))}
        descriptor = "customer[key=c_nationkey; value=c_custkey]"
        found = [trace_inventory.describe_found_by(trace, graphs, self.generated)
                 for trace in ("0-c1-5", "0-c1-22", "0-c1-8")]
        self.assertEqual(found, [
            {"circuit": 1, "descriptor": descriptor, "occurrence": 1},
            {"circuit": 1, "descriptor": descriptor, "occurrence": 2},
            {"circuit": 1, "descriptor": "view v3"}])
        # A trace described by no other keeps the plain form.
        self.assertEqual(trace_inventory.describe_found_by("0-c1-8", self.graphs, self.generated),
                         {"circuit": 1, "descriptor": "view v3"})

    def test_a_matching_inventory_passes_and_names_the_excluded_trace(self) -> None:
        result = self.check(self.good_lines())
        self.assertEqual(result.problems, [])
        self.assertEqual(result.excluded, ["0-c1-5"])
        self.assertEqual(len(result.rows), 2)

    def test_a_missing_trace_fails(self) -> None:
        lines = [blocks_line("a", 2, 3)]
        result = self.check(lines, lists={"0-c1-5": ["a"]})
        self.assertEqual(result.problems, ["missing trace view_v3: V3's integral"])

    def test_a_trace_the_file_does_not_list_fails(self) -> None:
        result = self.check(self.good_lines(), self.expected(ENTRIES[:1]))
        self.assertEqual(len(result.problems), 1)
        self.assertIn("unlisted trace 0-c1-8", result.problems[0])

    def test_a_wrong_count_fails(self) -> None:
        lines = [blocks_line("a", 2, 4), blocks_line("b", 3, None)]
        result = self.check(lines)
        self.assertEqual(result.problems, ["by_nation: 4 value rows, SQLite says 3"])

    def test_keys_split_over_files_may_exceed_the_distinct_count_but_not_fall_below_it(self) -> None:
        lists = {"0-c1-5": ["a", "a2"], "0-c1-8": ["b"]}
        more = [blocks_line("a", 2, 2), blocks_line("a2", 1, 1), blocks_line("b", 3, None)]
        self.assertEqual(self.check(more, lists=lists).problems, [])
        fewer = [blocks_line("a", 1, 2), blocks_line("a2", 0, 1), blocks_line("b", 3, None)]
        self.assertIn("fewer than SQLite's 2 distinct keys", self.check(fewer, lists=lists).problems[0])

    def test_values_split_over_files_may_exceed_the_distinct_count_but_not_fall_below_it(self) -> None:
        lists = {"0-c1-5": ["a", "a2"], "0-c1-8": ["b"]}
        more = [blocks_line("a", 2, 2), blocks_line("a2", 1, 2), blocks_line("b", 3, None)]
        self.assertEqual(self.check(more, lists=lists).problems, [])
        fewer = [blocks_line("a", 2, 1), blocks_line("a2", 1, 1), blocks_line("b", 3, None)]
        self.assertIn("fewer than SQLite's 3 distinct values", self.check(fewer, lists=lists).problems[0])

    def test_a_run_file_that_no_trace_lists_fails(self) -> None:
        lines = self.good_lines() + [blocks_line("stray", 1, 1)]
        result = self.check(lines)
        self.assertEqual(result.problems, ["1 run files belong to no trace's list"])

    def test_a_named_trace_is_found_by_its_name(self) -> None:
        entries = [{"name": "index", "views": ["V3"], "role": "the index",
                    "found_by": {"named": "q3_manual_merged_index"},
                    "count": {"keys": "SELECT COUNT(*) FROM customer",
                              "values": "SELECT COUNT(*) FROM customer"}}]
        result = self.check([blocks_line("a", 3, 3)], self.expected(entries),
                            lists={"q3_manual_merged_index": ["a"]})
        self.assertEqual(result.problems, [])

    def test_two_entries_cannot_share_a_found_by(self) -> None:
        directory = self.root / "expected.json"
        entries = copy.deepcopy(ENTRIES)
        entries[1]["found_by"] = entries[0]["found_by"]
        directory.write_text(json.dumps(self.expected(entries)))
        with self.assertRaisesRegex(ValueError, "the same `found_by`"):
            trace_inventory.load_expected(directory)

    def state_file_result(self, listed: list[dict]) -> "trace_inventory.Result":
        """A checkpoint with one delay file, `z1-0-c1-12.dat`, of the graph's `Z^-1` inside an
        `integrate` cluster."""
        graphs = {1: image_space.Graph({"nodes": {"id": "n", "label": "root", "nodes": [
            cluster("i", "integrate @ x.rs:2:2", [node("nn12", "Z^-1")])]}, "edges": []})}
        image = self.image({})
        (image.checkpoint / "z1-0-c1-12.dat").write_bytes(b"x" * 40)
        result = trace_inventory.Result()
        trace_inventory.check_state_files(listed, image, graphs, result)
        return result

    def test_a_delays_state_file_is_found_by_its_operator_and_cluster(self) -> None:
        listed = [{"name": "nation_integral", "views": ["V10"], "role": "Nation's integral",
                   "found_by": {"circuit": 1, "descriptor": "Z^-1 in integrate"}}]
        result = self.state_file_result(listed)
        self.assertEqual(result.problems, [])
        self.assertEqual(result.rows[0][4], "40 bytes, not a run file")

    def test_an_unlisted_or_missing_state_file_fails(self) -> None:
        result = self.state_file_result([])
        self.assertEqual(len(result.problems), 1)
        self.assertIn("unlisted state file z1-0-c1-12.dat", result.problems[0])
        listed = [{"name": "other", "views": [], "role": "another delay",
                   "found_by": {"circuit": 0, "descriptor": "Z^-1 in root"}}]
        problems = self.state_file_result(listed).problems
        self.assertEqual(len(problems), 2)
        self.assertTrue(problems[1].startswith("missing state file other"))

    def region_graph(self, inside: bool) -> image_space.Graph:
        """A reconstructed graph: the region holds a trace cluster only if `inside`, and one
        `integrate` cluster lies outside it."""
        region = [cluster("r0", "shard_accumulate_trace @ x.rs:1:1", [node("nn20", "Z1 (trace)")])] \
            if inside else [node("nn21", "Map @ q/s/lib.rs:1:1")]
        return image_space.Graph({"nodes": {"id": "n", "label": "root", "nodes": [
            cluster("p", "trie_pipeline @ q/s/lib.rs:5:5", region),
            cluster("i", "integrate @ x.rs:2:2", [node("nn22", "Z1 (trace)")])]}, "edges": []})

    def test_the_region_holds_no_trace_and_only_listed_state_lies_outside(self) -> None:
        expected = {"modes": {"reconstructed": {"state_above_region": {"integrate": 1},
                                                "traces": []}}}
        result = trace_inventory.Result()
        trace_inventory.check_region("reconstructed", expected, self.region_graph(False), result)
        self.assertEqual(result.problems, [])
        self.assertEqual(result.state_above_region, ["i integrate"])

    def test_a_circuit_without_a_region_says_so_and_may_not_have_one(self) -> None:
        expected = {"modes": {"reconstructed": {"trie_pipeline_region": False, "traces": []}}}
        plain = image_space.Graph({"nodes": {"id": "n", "label": "root", "nodes": [
            node("nn21", "Map @ q/s/lib.rs:1:1")]}, "edges": []})
        result = trace_inventory.Result()
        trace_inventory.check_region("reconstructed", expected, plain, result)
        self.assertEqual(result.problems, [])
        result = trace_inventory.Result()
        trace_inventory.check_region("reconstructed", expected, self.region_graph(False), result)
        self.assertEqual(len(result.problems), 1)
        self.assertIn("says it has none", result.problems[0])
        # Without the flag a graph with no region fails, so a renamed region cannot pass.
        del expected["modes"]["reconstructed"]["trie_pipeline_region"]
        with self.assertRaisesRegex(ValueError, "no region named trie_pipeline"):
            trace_inventory.check_region("reconstructed", expected, plain, trace_inventory.Result())

    def test_the_integral_of_the_stored_w_region_is_its_own_class(self) -> None:
        graph_ = image_space.Graph({"nodes": {"id": "n", "label": "root", "nodes": [
            cluster("p", "trie_pipeline @ q/s/lib.rs:5:5", [node("nn21", "Map @ x.rs:1:1")]),
            cluster("w", "stored_w @ q/s/lib.rs:9:9", [
                cluster("wi", "shard_accumulate_integrate_trace @ x.rs:3:3",
                        [node("nn30", "Z1 (trace)")])]),
            cluster("o", "shard_accumulate_integrate_trace @ x.rs:3:3",
                    [node("nn31", "Z1 (trace)")])]}, "edges": []})
        # The catalog's own integral, outside the stored `W` region, is no operator's state.
        self.assertEqual(trace_inventory.state_by_region(graph_), ([], ["wi stored_w"]))
        self.assertEqual(trace_inventory.describe_trace(graph_, 30, None), "stored_w")

    def test_delays_described_alike_are_told_apart_by_their_order(self) -> None:
        graph_ = image_space.Graph({"nodes": {"id": "n", "label": "root", "nodes": [
            cluster("a", "integrate @ x.rs:1:1", [node("nn40", "Z^-1")]),
            cluster("b", "integrate @ x.rs:2:2", [node("nn41", "Z^-1")]),
            node("nn42", "Z^-1")]}, "edges": []})
        descriptor = "Z^-1 in integrate"
        self.assertEqual(trace_inventory.state_occurrence(graph_, 40, descriptor), 1)
        self.assertEqual(trace_inventory.state_occurrence(graph_, 41, descriptor), 2)
        self.assertIsNone(trace_inventory.state_occurrence(graph_, 42, "Z^-1 in root"))

    def test_a_trace_inside_the_region_fails(self) -> None:
        expected = {"modes": {"reconstructed": {"state_above_region": {"integrate": 1},
                                                "traces": []}}}
        result = trace_inventory.Result()
        trace_inventory.check_region("reconstructed", expected, self.region_graph(True), result)
        self.assertEqual(result.problems, ["state inside trie_pipeline: ['r0 shard_accumulate_trace']"])

    def test_unlisted_state_outside_the_region_fails(self) -> None:
        expected = {"modes": {"reconstructed": {"traces": []}}}
        result = trace_inventory.Result()
        trace_inventory.check_region("reconstructed", expected, self.region_graph(False), result)
        self.assertEqual(result.problems, ["state outside trie_pipeline is {'integrate': 1}, "
                                           "the file lists {}"])

    def test_a_graph_without_the_region_fails(self) -> None:
        with self.assertRaisesRegex(ValueError, "no region named trie_pipeline"):
            trace_inventory.state_by_region(self.graphs[1])

    def test_the_committed_file_loads_and_its_counts_run(self) -> None:
        expected = trace_inventory.load_expected(HERE / "expected_traces.json")
        self.assertEqual(set(expected["modes"]), {"native", "reconstructed"})
        connection = sqlite_with_empty_tables(expected["tables"])
        for mode, section in expected["modes"].items():
            for entry in section["traces"]:
                self.assertEqual(trace_inventory.count(connection, entry["count"]["keys"]), 0,
                                 f"{mode} {entry['name']}")


def sqlite_with_empty_tables(tables: dict[str, list[str]]):
    import sqlite3
    connection = sqlite3.connect(":memory:")
    for name, columns in tables.items():
        connection.execute(f"CREATE TABLE {name} ({', '.join(columns)})")
    return connection


if __name__ == "__main__":
    unittest.main()
