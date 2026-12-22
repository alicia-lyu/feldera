#!/usr/bin/env python3
"""Disk space of an image, per trace: the rows and bytes of each level.

Usage: python3 image_space.py [--layer-blocks BIN] [--runs RUNS_DIR] [--excluded ID,ID ...]
       IMAGE_DIR [IMAGE_DIR ...]

Each IMAGE_DIR is one image of `measure.py --build-images` (`native-A` or `merged-index-A`):
`image.json` names its checkpoint and mode, and `storage/` holds its run files. For each image:

1. `layer_blocks` (`src/bin/layer_blocks.rs`; build it with
   `cargo +1.96.1 build --release --offline --locked --bin layer_blocks`) reports every run
   file's bytes by block type and level, with the rows of each level.
2. Each run file is attributed to the trace whose checkpoint list names it:
   `pspine-batches-<id>.dat` in the checkpoint directory, a JSON object `{"files": [...]}`.
   `<id>` is the trace's persistent id, `<worker>-c<circuit>-<node>` for an operator's trace
   (circuit 0 is the base circuit, circuit 1 the view circuit) or a name the driver gives, such
   as `q3_manual_merged_index`. A run file no list names is reported as `(unattributed)`. A
   file that the checkpoint's `dependencies.json` lists but storage lacks is an error.
3. With `--runs`, a pilot's `runs/` directory, each operator trace is labelled from the profile
   graph of the first run of the image's mode (`run-1-<mode>/driver.base.graph.json` for
   circuit 0, `driver.q3.graph.json` for circuit 1; MI_P's pilot, `q14-ivm-baseline/measure.py
   run`, writes `run-1-native` and `run-1-reconstructed` with `report.base.graph.json` and
   `report.view.graph.json`, `LAYOUTS`): graph node `nn<node>` is the trace, and the
   label names the operators that write it and those that read it, through the accumulate,
   delay and recorder operators between them. An operator's label keeps its source location,
   so `Map @ q/s/lib.rs:512:94` points at the line of the generated `lib.rs` that defines the
   stream.

4. With `--excluded`, the traces that size comparisons leave out (user decision of 2026-12-14,
   `docs/design/merged-index/pipeline-boundary.md`): the native traces that only the delta term of
   an unchanging table reads, which the reconstructed mode does not need because Nation never
   changes (for `V10`, `Customer` by `c_nationkey`, which only `C⁺ ← ΔN` reads, since `NC = N ⋈ C`
   becomes `ΔC ⋈ N⁺`). Name them by persistent id. Each is marked in the table, and a second
   total leaves them out. The ids come from the plan: the trace is the join `NC`'s input on
   `c_nationkey` (MEASUREMENT.md, "The size comparison's exclusion").

It prints one Markdown table per image, largest trace first: the files, GB, then for the key
level (level 0) and the value level (level 1) the rows, the bytes of data blocks per row, and
the MB of index blocks; then the filter and the other bytes (trailer and unreferenced), in MB.
Bytes per row are data blocks over rows, so they include block padding and item offsets. The
sizes are of the files as written; nothing is inferred.
"""

from __future__ import annotations

import argparse
from collections import defaultdict
from dataclasses import dataclass, field
import json
from pathlib import Path
import subprocess
import sys
from typing import Any, Iterable

UNATTRIBUTED = "(unattributed)"
BATCH_LIST_PREFIX = "pspine-batches-"
DEFAULT_LAYER_BLOCKS = (Path(__file__).resolve().parent / "target" / "release" / "layer_blocks")
# Operators between a trace and the operators that write or read it.
# Matched on the operator's name, the label's text before ` @ <location>`.
PLUMBING = {"Z1 (trace)", "AccumulateTraceAppend", "AccumulateDelayTrace",
            "AccumulateUntimedTraceAppend", "AccumulateZ1Trace", "UntimedTraceAppend",
            "Accumulator", "Recorder"}
# Where a pilot keeps the first run of each mode and the graphs of circuits 0 and 1: Q3's
# `measure.py --images`, then MI_P's `q14-ivm-baseline/measure.py run`. Both name the native run
# alike, so a layout is told apart by its graph files.
LAYOUTS = (
    {"runs": {"native": "run-1-native", "reconstructed": "run-1-merged-index"},
     "graphs": {0: "driver.base.graph.json", 1: "driver.q3.graph.json"}},
    {"runs": {"native": "run-1-native", "reconstructed": "run-1-reconstructed"},
     "graphs": {0: "report.base.graph.json", 1: "report.view.graph.json"}},
)


@dataclass
class Level:
    rows: int = 0
    data: int = 0
    index: int = 0


@dataclass
class Trace:
    files: int = 0
    size: int = 0
    filter: int = 0
    other: int = 0
    levels: list[Level] = field(default_factory=list)

    def add(self, line: dict[str, Any]) -> None:
        blocks = line["blocks"]
        self.files += 1
        self.size += line["size"]
        self.filter += blocks["filter"]
        self.other += blocks["trailer"] + blocks["unreferenced"]
        for number, level in enumerate(blocks["levels"]):
            while len(self.levels) <= number:
                self.levels.append(Level())
            self.levels[number].rows += level["rows"]
            self.levels[number].data += level["data"]
            self.levels[number].index += level["index"]


@dataclass
class Image:
    path: Path
    mode: str
    storage: Path
    checkpoint: Path


def open_image(path: Path) -> Image:
    """The image's mode, storage directory and checkpoint directory, from its `image.json`."""
    manifest_path = path / "image.json"
    if not manifest_path.is_file():
        raise ValueError(f"{path}: no image.json; is this one image of --build-images?")
    manifest = json.loads(manifest_path.read_text())
    storage = path / "storage"
    checkpoint = storage / manifest["checkpoint"]["uuid"]
    if not checkpoint.is_dir():
        raise ValueError(f"{path}: the checkpoint directory {checkpoint} is missing")
    return Image(path, manifest["settings"]["mode"], storage, checkpoint)


def file_owners(checkpoint: Path) -> dict[str, str]:
    """Run file name → the persistent id of the trace whose checkpoint list names it."""
    owners: dict[str, str] = {}
    for batch_list in sorted(checkpoint.glob(f"{BATCH_LIST_PREFIX}*.dat")):
        trace = batch_list.name.removeprefix(BATCH_LIST_PREFIX).removesuffix(".dat")
        for name in json.loads(batch_list.read_text())["files"]:
            if name in owners:
                raise ValueError(f"{name} is listed by both {owners[name]} and {trace}")
            owners[name] = trace
    return owners


def check_dependencies(checkpoint: Path, files: Iterable[str]) -> None:
    """Every run file the checkpoint depends on is present."""
    dependencies = checkpoint / "dependencies.json"
    if not dependencies.is_file():
        return
    missing = set(json.loads(dependencies.read_text())["batches"]) - set(files)
    if missing:
        raise ValueError(f"{checkpoint}: storage lacks {len(missing)} run files of the "
                         f"checkpoint, for example {sorted(missing)[0]}")


def run_layer_blocks(binary: Path, storage: Path) -> list[dict[str, Any]]:
    if not binary.is_file():
        raise ValueError(f"{binary} is missing: build it with "
                         "`cargo +1.96.1 build --release --offline --locked --bin layer_blocks`")
    output = subprocess.run([str(binary), str(storage)], check=True, capture_output=True,
                            text=True).stdout
    return [json.loads(line) for line in output.splitlines() if line.strip()]


def traces(lines: Iterable[dict[str, Any]], owners: dict[str, str]) -> dict[str, Trace]:
    totals: dict[str, Trace] = defaultdict(Trace)
    for line in lines:
        totals[owners.get(line["file"], UNATTRIBUTED)].add(line)
    return dict(totals)


def operator_node(trace: str) -> tuple[int, int] | None:
    """(circuit, node) of an operator's persistent id `<worker>-c<circuit>-<node>`, else None."""
    parts = trace.split("-")
    if (len(parts) == 3 and parts[1].startswith("c") and parts[1][1:].isdigit()
            and parts[2].isdigit()):
        return int(parts[1][1:]), int(parts[2])
    return None


class Graph:
    """A profile graph (`driver.*.graph.json`): node labels and edges between nodes."""

    def __init__(self, graph: dict[str, Any]) -> None:
        self.labels: dict[str, str] = {}
        # Node (or cluster) id → the labels of the clusters around it, outermost first.
        self.enclosing: dict[str, tuple[str, ...]] = {}
        self._collect(graph.get("nodes", []), ())
        self.successors: dict[str, list[str]] = defaultdict(list)
        self.predecessors: dict[str, list[str]] = defaultdict(list)
        for edge in graph.get("edges", []):
            if edge.get("from_cluster") or edge.get("to_cluster"):
                continue
            self.successors[edge["from_node"]].append(edge["to_node"])
            self.predecessors[edge["to_node"]].append(edge["from_node"])

    def _collect(self, nodes: Any, around: tuple[str, ...]) -> None:
        """Gathers labels and enclosing clusters from a node tree. `Graph::to_json` wraps each
        node in its kind, `{"Simple": {...}}` or `{"Cluster": {...}}`; the root is a bare
        cluster."""
        for node in nodes if isinstance(nodes, list) else [nodes]:
            if not isinstance(node, dict):
                continue
            if len(node) == 1 and isinstance(next(iter(node.values())), dict):
                node = next(iter(node.values()))
            label = ""
            if "id" in node:
                self.enclosing[node["id"]] = around
                if node.get("label"):
                    label = node["label"].split("\\l")[0].strip()
                    self.labels[node["id"]] = label
            self._collect(node.get("nodes", []), around + (label,) if label else around)

    def nearest_nodes(self, start: str, edges: dict[str, list[str]]) -> list[str]:
        """The first operators past the plumbing from `start`, in the direction of `edges`, as
        node ids in discovery order."""
        found: list[str] = []
        seen, frontier = {start}, list(edges.get(start, []))
        while frontier:
            node = frontier.pop(0)
            if node in seen:
                continue
            seen.add(node)
            label = self.labels.get(node)
            if label is None or label.split(" @ ")[0] in PLUMBING:
                frontier += edges.get(node, [])
            else:
                found.append(node)
        return found

    def _nearest_operators(self, start: str, edges: dict[str, list[str]]) -> list[str]:
        """The labels of `nearest_nodes`; an operator label that occurs more than once (two
        joins at the same source line) is given with its count, as `JoinTrace @ … ×2`."""
        found = [self.labels[node] for node in self.nearest_nodes(start, edges)]
        counts = {label: found.count(label) for label in found}
        return [label if count == 1 else f"{label} ×{count}" for label, count in counts.items()]

    def describe(self, node: int) -> str | None:
        name = f"nn{node}"
        if name not in self.labels:
            return None
        writers = self._nearest_operators(name, self.predecessors)
        readers = self._nearest_operators(name, self.successors)
        return f"{', '.join(writers) or '—'} → {', '.join(readers) or '—'}"


def load_graphs(runs: Path, mode: str) -> dict[int, Graph]:
    """The graphs of the first run of `mode`, from the first layout that has any of them."""
    for layout in LAYOUTS:
        run = runs / layout["runs"][mode]
        graphs = {circuit: Graph(json.loads((run / name).read_text()))
                  for circuit, name in layout["graphs"].items() if (run / name).is_file()}
        if graphs:
            return graphs
    looked = ", ".join(f"{layout['runs'][mode]}/{name}" for layout in LAYOUTS
                       for name in layout["graphs"].values())
    raise ValueError(f"{runs}: no profile graph ({looked})")


def label(trace: str, graphs: dict[int, Graph]) -> str:
    node = operator_node(trace)
    if node is None or node[0] not in graphs:
        return ""
    return graphs[node[0]].describe(node[1]) or ""


def level_cells(trace: Trace, number: int) -> list[str]:
    if number >= len(trace.levels) or trace.levels[number].rows == 0:
        return ["—", "—", "—"]
    level = trace.levels[number]
    return [f"{level.rows:,}", f"{level.data / level.rows:.1f}", f"{level.index / 1e6:.1f}"]


EXCLUDED_NOTE = "**excluded: read only by an unchanging table's delta term** "


def render(name: str, totals: dict[str, Trace], graphs: dict[int, Graph],
           excluded: frozenset[str] = frozenset()) -> str:
    """The Markdown table of an image. A trace named in `excluded` is marked, and a second total
    leaves the excluded traces out."""
    unknown = excluded - set(totals)
    if unknown:
        raise ValueError(f"{name}: --excluded names no trace of this image: {sorted(unknown)}")
    rows = [f"**{name}**", "",
            "| Trace | Written by → read by | Files | GB | Key rows | B/row | Index MB "
            "| Value rows | B/row | Index MB | Filter MB | Other MB |",
            "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
    for trace, total in sorted(totals.items(), key=lambda item: (-item[1].size, item[0])):
        described = ((EXCLUDED_NOTE if trace in excluded else "") + label(trace, graphs)).strip()
        rows.append("| " + " | ".join([
            f"`{trace}`", described, str(total.files), f"{total.size / 1e9:.3f}",
            *level_cells(total, 0), *level_cells(total, 1),
            f"{total.filter / 1e6:.1f}", f"{total.other / 1e6:.1f}"]) + " |")
    size = sum(total.size for total in totals.values())
    files = sum(total.files for total in totals.values())
    rows.append(f"| **Total** | | {files} | {size / 1e9:.3f} | | | | | | | | |")
    if excluded:
        kept = [total for trace, total in totals.items() if trace not in excluded]
        rows.append(f"| **Total without the excluded traces** | | "
                    f"{sum(total.files for total in kept)} | "
                    f"{sum(total.size for total in kept) / 1e9:.3f} | | | | | | | | |")
    # The GB column has three decimals, too coarse for a small image: give the bytes as well.
    bytes_line = f"Run files: {size:,} bytes"
    if excluded:
        bytes_line += (f"; without the excluded traces: "
                       f"{sum(total.size for trace, total in totals.items() if trace not in excluded):,} bytes")
    rows += ["", bytes_line]
    return "\n".join(rows)


def report(image_path: Path, binary: Path, runs: Path | None,
           excluded: frozenset[str] = frozenset()) -> str:
    image = open_image(image_path)
    lines = run_layer_blocks(binary, image.storage)
    check_dependencies(image.checkpoint, (line["file"] for line in lines))
    graphs = load_graphs(runs, image.mode) if runs else {}
    return render(f"{image_path} ({image.mode})",
                  traces(lines, file_owners(image.checkpoint)), graphs, excluded)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("images", nargs="+", type=Path, metavar="IMAGE_DIR")
    parser.add_argument("--layer-blocks", type=Path, default=DEFAULT_LAYER_BLOCKS,
                        help="the layer_blocks binary (default: this directory's release build)")
    parser.add_argument("--runs", type=Path,
                        help="a pilot's runs/ directory, to label traces from its graphs")
    parser.add_argument("--excluded", metavar="ID,ID", default="",
                        help="persistent ids of the native traces that size comparisons leave "
                             "out: read only by an unchanging table's delta term (decision of "
                             "2026-12-14); named in an image of native mode only")
    args = parser.parse_args(argv)
    excluded = frozenset(name for name in args.excluded.split(",") if name)
    try:
        print("\n\n".join(report(image, args.layer_blocks, args.runs, excluded)
                          for image in args.images))
    except (ValueError, subprocess.CalledProcessError) as error:
        print(f"image_space: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
