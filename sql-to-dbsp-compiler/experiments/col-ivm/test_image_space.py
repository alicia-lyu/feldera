from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location("image_space",
                                              Path(__file__).with_name("image_space.py"))
image_space = importlib.util.module_from_spec(SPEC)
# Dataclasses look their module up in sys.modules.
sys.modules["image_space"] = image_space
SPEC.loader.exec_module(image_space)

UUID = "01a25c6f-dbd8-7483-8fb5-a19b1b8e403a"


def blocks_line(file: str, levels: list[tuple[int, int, int]], filter_bytes: int = 512,
                unreferenced: int = 0) -> dict:
    """A `layer_blocks` line: levels are (rows, data, index)."""
    level_bytes = sum(data + index for _, data, index in levels)
    return {"file": file, "size": level_bytes + filter_bytes + 512 + unreferenced,
            "blocks": {"filter": filter_bytes, "trailer": 512, "unreferenced": unreferenced,
                       "levels": [{"rows": rows, "data": data, "index": index,
                                   "data_blocks": 1} for rows, data, index in levels]}}


def node(identifier: str, label: str) -> dict:
    """A simple node, wrapped in its kind as `Graph::to_json` writes it."""
    return {"Simple": {"id": identifier, "label": label + "\\lruntime_percent: 1%"}}


def edge(source: str, target: str) -> dict:
    return {"from_node": source, "from_cluster": False, "to_node": target, "to_cluster": False}


# An aggregate's input integral (nn75) and an upsert's output integral (nn80) that a join also
# reads, shaped like the version 28 view circuit's graph.
GRAPH = {
    "nodes": {"id": "n", "label": "root", "nodes": [{"Cluster": {"id": "n_r11", "label": "r11", "nodes": [
        node("nn73", "Weigh @ s/o/d/aggregate.rs:592:14"), node("nn74", "Accumulator @ s/o/d/accumulator.rs:150:68"),
        node("nn75", "Z1 (trace)"), node("nn76", "AccumulateTraceAppend"),
        node("nn79", "AggregateIncremental"), node("nn80", "Z1 (trace)"),
        node("nn81", "Upsert"), node("nn82", "Accumulator @ s/o/d/accumulator.rs:150:68"),
        node("nn83", "AccumulateTraceAppend"), node("nn85", "Recorder @ s/o/d/upsert.rs:160:13"),
        node("nn86", "JoinTrace @ s/o/d/join.rs:724:21")]}}]},
    "edges": [edge("nn73", "nn74"), edge("nn74", "nn76"), edge("nn74", "nn79"),
              edge("nn76", "nn75"), edge("nn75", "nn76"), edge("nn76", "nn79"),
              edge("nn79", "nn81"), edge("nn81", "nn82"), edge("nn81", "nn85"),
              edge("nn82", "nn83"), edge("nn83", "nn80"), edge("nn80", "nn81"),
              edge("nn80", "nn83"), edge("nn83", "nn86")],
}


class ImageSpaceTest(unittest.TestCase):
    def setUp(self) -> None:
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)

    def image(self, lists: dict[str, list[str]], mode: str = "native",
              dependencies: list[str] | None = None) -> Path:
        image = self.root / f"{mode}-A"
        checkpoint = image / "storage" / UUID
        checkpoint.mkdir(parents=True)
        (image / "image.json").write_text(json.dumps(
            {"settings": {"mode": mode}, "checkpoint": {"uuid": UUID}}))
        for trace, files in lists.items():
            (checkpoint / f"pspine-batches-{trace}.dat").write_text(json.dumps({"files": files}))
        if dependencies is not None:
            (checkpoint / "dependencies.json").write_text(json.dumps({"batches": dependencies}))
        return image

    def test_files_are_summed_per_trace_and_unlisted_files_are_unattributed(self) -> None:
        image = image_space.open_image(self.image({"0-c1-75": ["w0-a.feldera", "w0-b.feldera"],
                                                   "q3_manual_merged_index": ["w0-c.feldera"]}))
        owners = image_space.file_owners(image.checkpoint)
        lines = [blocks_line("w0-a.feldera", [(10, 160, 512)]),
                 blocks_line("w0-b.feldera", [(30, 480, 512)], unreferenced=1024),
                 blocks_line("w0-c.feldera", [(4, 52, 0), (4, 292, 512)]),
                 blocks_line("w0-d.feldera", [(1, 8, 0)])]
        totals = image_space.traces(lines, owners)
        aggregate = totals["0-c1-75"]
        self.assertEqual((aggregate.files, aggregate.levels[0].rows, aggregate.levels[0].data),
                         (2, 40, 640))
        self.assertEqual((aggregate.filter, aggregate.other), (1024, 2048))
        self.assertEqual(totals["q3_manual_merged_index"].levels[1].rows, 4)
        self.assertEqual(totals[image_space.UNATTRIBUTED].files, 1)
        self.assertEqual(sum(t.size for t in totals.values()), sum(l["size"] for l in lines))

    def test_a_file_listed_by_two_traces_is_an_error(self) -> None:
        image = image_space.open_image(self.image({"0-c1-2": ["w0-a.feldera"],
                                                   "0-c1-3": ["w0-a.feldera"]}))
        with self.assertRaisesRegex(ValueError, "listed by both"):
            image_space.file_owners(image.checkpoint)

    def test_a_missing_dependency_is_an_error(self) -> None:
        image = image_space.open_image(self.image({}, dependencies=["w0-a.feldera",
                                                                    "w0-gone.feldera"]))
        image_space.check_dependencies(image.checkpoint, ["w0-a.feldera", "w0-gone.feldera"])
        with self.assertRaisesRegex(ValueError, "w0-gone.feldera"):
            image_space.check_dependencies(image.checkpoint, ["w0-a.feldera"])

    def test_a_directory_without_image_json_is_refused(self) -> None:
        with self.assertRaisesRegex(ValueError, "no image.json"):
            image_space.open_image(self.root)

    def test_operator_ids_name_a_circuit_and_a_node(self) -> None:
        self.assertEqual(image_space.operator_node("0-c1-75"), (1, 75))
        self.assertEqual(image_space.operator_node("0-c0-2"), (0, 2))
        self.assertIsNone(image_space.operator_node("q3_manual_merged_index"))
        self.assertIsNone(image_space.operator_node("0-cx-2"))

    def test_traces_are_labelled_by_the_operators_past_the_plumbing(self) -> None:
        graph = image_space.Graph(GRAPH)
        self.assertEqual(graph.describe(75),
                         "Weigh @ s/o/d/aggregate.rs:592:14 → AggregateIncremental")
        self.assertEqual(graph.describe(80), "Upsert → Upsert, JoinTrace @ s/o/d/join.rs:724:21")
        self.assertIsNone(graph.describe(99))

    def test_two_readers_with_one_label_are_counted(self) -> None:
        graph = image_space.Graph({
            "nodes": {"id": "n", "label": "root", "nodes": [
                node("nn49", "Map @ q/s/lib.rs:512:94"), node("nn51", "Z1 (trace)"),
                node("nn61", "AccumulateDelayTrace"), node("nn62", "JoinTrace @ j.rs:741:21"),
                node("nn87", "JoinTrace @ j.rs:741:21")]},
            "edges": [edge("nn49", "nn51"), edge("nn51", "nn61"), edge("nn61", "nn62"),
                      edge("nn61", "nn87")]})
        self.assertEqual(graph.describe(51), "Map @ q/s/lib.rs:512:94 → JoinTrace @ j.rs:741:21 ×2")

    def test_graphs_come_from_the_first_run_of_the_images_mode(self) -> None:
        run = self.root / "runs" / "run-1-merged-index"
        run.mkdir(parents=True)
        (run / "driver.q3.graph.json").write_text(json.dumps(GRAPH))
        graphs = image_space.load_graphs(self.root / "runs", "reconstructed")
        self.assertEqual(sorted(graphs), [1])
        self.assertEqual(image_space.label("0-c1-75", graphs),
                         "Weigh @ s/o/d/aggregate.rs:592:14 → AggregateIncremental")
        self.assertEqual(image_space.label("0-c0-2", graphs), "")
        with self.assertRaisesRegex(ValueError, "no profile graph"):
            image_space.load_graphs(self.root / "runs", "native")

    def test_graphs_come_from_mi_ps_pilot_too(self) -> None:
        run = self.root / "runs" / "run-1-reconstructed"
        run.mkdir(parents=True)
        (run / "report.view.graph.json").write_text(json.dumps(GRAPH))
        graphs = image_space.load_graphs(self.root / "runs", "reconstructed")
        self.assertEqual(sorted(graphs), [1])
        native = self.root / "runs" / "run-1-native"
        native.mkdir()
        (native / "report.base.graph.json").write_text(json.dumps(GRAPH))
        self.assertEqual(sorted(image_space.load_graphs(self.root / "runs", "native")), [0])

    def test_render_puts_the_largest_trace_first_and_sums_the_files(self) -> None:
        totals = image_space.traces(
            [blocks_line("w0-a.feldera", [(10, 160, 0)]),
             blocks_line("w0-b.feldera", [(15, 165, 512), (60, 3840, 512)])],
            {"w0-a.feldera": "0-c1-75", "w0-b.feldera": "0-c1-27"})
        text = image_space.render("native-A", totals, {})
        self.assertLess(text.index("`0-c1-27`"), text.index("`0-c1-75`"))
        self.assertIn("| 15 | 11.0 | 0.0 | 60 | 64.0 | 0.0 |", text)
        self.assertIn("| 10 | 16.0 | 0.0 | — | — | — |", text)
        self.assertIn("| **Total** | | 2 |", text)

    def test_an_excluded_trace_is_marked_and_left_out_of_the_second_total(self) -> None:
        totals = image_space.traces(
            [blocks_line("w0-a.feldera", [(10, 160, 0)]),
             blocks_line("w0-b.feldera", [(15, 165, 512)])],
            {"w0-a.feldera": "0-c1-75", "w0-b.feldera": "0-c1-27"})
        text = image_space.render("native-A", totals, {}, frozenset({"0-c1-27"}))
        self.assertIn("`0-c1-27` | **excluded: read only by an unchanging table's delta term** |",
                      text)
        self.assertNotIn("`0-c1-75` | **excluded", text)
        total = [line for line in text.splitlines() if line.startswith("| **Total** |")][0]
        without = [line for line in text.splitlines() if "without the excluded" in line][0]
        self.assertIn("| 2 |", total)
        self.assertIn("| 1 |", without)
        # The bytes of each total, with no rounding to GB.
        self.assertIn("Run files: 2,885 bytes; without the excluded traces: 1,184 bytes", text)
        # Without exclusions there is one total only.
        self.assertNotIn("without the excluded", image_space.render("native-A", totals, {}))
        # An id that no trace has is an error, not a silent no-op.
        with self.assertRaisesRegex(ValueError, "names no trace"):
            image_space.render("native-A", totals, {}, frozenset({"0-c1-99"}))

    def test_a_missing_binary_names_the_build_command(self) -> None:
        with self.assertRaisesRegex(ValueError, "--bin layer_blocks"):
            image_space.run_layer_blocks(self.root / "layer_blocks", self.root)


if __name__ == "__main__":
    unittest.main()
