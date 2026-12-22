#!/usr/bin/env python3
"""The trace inventory of an image: every trace the plan implies, and nothing else.

Usage: python3 trace_inventory.py --mode native|reconstructed --expected expected_traces.json
           --image IMAGE_DIR --runs RUNS_DIR --tables DIR [--generated LIB_RS]
           [--markdown FILE] [--excluded-out FILE] [--layer-blocks BIN]

`expected_traces.json` lists, per mode, each trace of an image that the plan's traced reads imply
(`CIRCUIT.md`, `docs/design/merged-index/pipeline-boundary.md`). This script reads one image of
`measure.py --build-images` with `image_space.py`'s machinery and fails on:

- an expected trace that the image lacks;
- a trace that the file does not list (the widened `Orders` trace of version 29 would have been
  one if the plan had not named it), or a run file that no trace's list names;
- a row count that differs from SQLite's, evaluated over the base `.tbl` files the image was
  loaded from (`--tables`): counts only, no view rows are computed by hand;
- in reconstructed mode, any trace cluster inside the `trie_pipeline` region of the pilot's
  graph, or state outside it that the file does not list (Nation's and Region's integrals,
  Supplier's and Part's traces, and the stored `W`s, the class `stored_w`: `W_s`, shared by `V5`,
  `V7` and `V8`, and `V8`'s `W_p`). A circuit built before its experiment had a region (MI_P's,
  until Q16's view) says so with `"trie_pipeline_region": false` in its mode's section; the graph
  must then have no such region, and every trace of the image is still matched to the file.

How an entry finds its trace in the pilot's graph (`--runs`, the `runs/` directory of
`measure.py --images`): by what writes it, never by its size. When two traces of the graph are
described alike (or two delays), their entries add `"occurrence": 1` and `2`, in node order. A
trace is a node of the profile graph; its writers are the operators that feed it through the plumbing. The writer of an operator
trace is a generated stream, whose line in the generated `lib.rs` (the label's `@ lib.rs:LINE`)
gives its statement; the statement is rendered as

- `customer` for an input table;
- `customer[key=c_nationkey; value=c_custkey,c_name]` for a `map_index` (`where` before `key`
  for a `flat_map_index`, whose predicate is not rendered);
- `join(left, right)` for a join of two rendered streams;
- `map_index(source)` for a re-index of a stream that is neither a table nor a projection of one;
- `name(arguments)` for an operator of the library, with the rendering of what feeds it;
- `view v3` or `table customer` for the integral of a materialized view or a base table, found
  from the catalog's cluster around the trace.

An entry's `count` queries are SQLite statements over lower-case tables named as in
`expected_traces.json`'s `tables`, which count distinct keys and distinct (key, value) pairs.
A level's rows are the sum over the trace's run files. One run is consolidated, so it holds each
key, and each (key, value) pair, once: the count of a one-file trace is exact. Across runs a key or
a (key, value) pair may lie in several files until compaction meets them (values may repeat, as in
any Z-set in an LSM tree), so the count of a trace of several files is a lower bound. The check
counts rows, never weights.
"""

from __future__ import annotations

import argparse
import json
from dataclasses import dataclass, field
from pathlib import Path
import re
import sqlite3
import sys
from typing import Any

import image_space

TRACE_CLUSTERS = {"accumulate_trace", "shard_accumulate_trace", "integrate"}
INTEGRAL_CLUSTERS = {"accumulate_integrate_trace", "shard_accumulate_integrate_trace"}
REGION = "trie_pipeline"
# The region that names a stored `W` (`V5`'s, `V7`'s and `V8`'s `W_s`, and `V8`'s `W_p`); its
# integral is state above the pipeline, listed as its own class (the driver's `traces_by_region`).
STORED_W = "stored_w"
# The label of the node that holds a trace's spine in a profile graph.
TRACE_NODE = "Z1 (trace)"
INPUT_MAP_CLUSTERS = {"input_map", "input_upsert"}
LOCATION = re.compile(r" @ (\S*lib\.rs):(\d+):\d+")
MAX_DEPTH = 6


def cluster_name(label: str) -> str:
    return label.split(" @ ")[0]


# ---- the expected file ----------------------------------------------------------------------


def load_expected(path: Path) -> dict[str, Any]:
    expected = json.loads(path.read_text())
    for mode, section in expected["modes"].items():
        names = [entry["name"] for entry in section["traces"]]
        if len(names) != len(set(names)):
            raise ValueError(f"{path}: {mode} lists a trace name twice")
        for kind in ("traces", "state_files"):
            found = [json.dumps(entry["found_by"], sort_keys=True)
                     for entry in section.get(kind, [])]
            if len(found) != len(set(found)):
                raise ValueError(f"{path}: {mode} gives two of its {kind} the same `found_by`")
    return expected


def load_tables(directory: Path, tables: dict[str, list[str]]) -> sqlite3.Connection:
    """The base `.tbl` files of `tables` ({name: columns}) as in-memory SQLite tables. A column
    has no type, so it holds the file's text: the keys compare and join as text, which is exact
    for integers, and dates compare as ISO text. Some dbgen builds end each line with `|` and
    some do not; an empty last field is dropped."""
    connection = sqlite3.connect(":memory:")
    for name, columns in tables.items():
        connection.execute(f"CREATE TABLE {name} ({', '.join(columns)})")
        rows = []
        with open(directory / f"{name}.tbl", encoding="utf-8") as lines:
            for line in lines:
                fields = line.rstrip("\n").split("|")
                if fields[-1] == "":
                    fields.pop()
                if len(fields) != len(columns):
                    raise ValueError(f"{name}.tbl: a line has {len(fields)} fields, "
                                     f"expected {len(columns)}")
                rows.append(fields)
        marks = ", ".join("?" * len(columns))
        connection.executemany(f"INSERT INTO {name} VALUES ({marks})", rows)
    return connection


def count(connection: sqlite3.Connection, statement: str | None) -> int | None:
    if statement is None:
        return None
    (value,) = connection.execute(statement).fetchone()
    return int(value)


# ---- the generated circuit ------------------------------------------------------------------


class GeneratedCircuit:
    """The streams of a generated view circuit's `lib.rs`: which table an input stream is, and
    the statement that defines each other stream."""

    STATEMENT = re.compile(r"^\s*let (s\d+)\b", re.MULTILINE)
    # rustfmt may break the line before `.add_input_zset` when the row type is long (Orders, once it
    # carries `o_totalprice`), so the call may start on the next line.
    INPUT = re.compile(r"let \((s\d+), handle_s\d+\)\s*=\s*\S*\s*\.?add_input_\w+")
    TABLE = re.compile(r'deserialize_table_record!\(\s*\w+\["(\w+)"')
    FIELD = re.compile(r'\(\s*field(\d+),\s*"(\w+)"')

    def __init__(self, source: str) -> None:
        self.source = source
        self.table_of: dict[str, str] = {}
        self.columns: dict[str, dict[int, str]] = {}
        starts = [(match.start(), match.group(1)) for match in self.STATEMENT.finditer(source)]
        inputs = [(match.start(), match.group(1)) for match in self.INPUT.finditer(source)]
        marks = sorted(starts + inputs)
        self.statements: dict[str, tuple[int, int]] = {}
        for index, (start, name) in enumerate(marks):
            end = marks[index + 1][0] if index + 1 < len(marks) else len(source)
            self.statements[name] = (start, end)
        for start, name in inputs:
            text = source[start:self.statements[name][1]]
            table = self.TABLE.search(text)
            if table is None:
                raise ValueError(f"input stream {name} has no table record")
            self.table_of[name] = table.group(1).lower()
            self.columns[table.group(1).lower()] = {
                int(number): column.lower() for number, column in self.FIELD.findall(text)}
        self.line_starts = [(source.count("\n", 0, start) + 1, name)
                            for start, name in sorted(marks)]

    def stream_at(self, line: int) -> str:
        """The stream whose statement holds source line `line`."""
        found = None
        for first, name in self.line_starts:
            if first <= line:
                found = name
        if found is None:
            raise ValueError(f"no stream at line {line}")
        return found

    def _text(self, stream: str) -> str:
        start, end = self.statements[stream]
        return self.source[start:end]

    @staticmethod
    def _arguments(text: str, opening: int) -> list[str]:
        """The top-level comma-separated arguments of the call whose `(` is at `opening`."""
        depth, current, arguments = 0, "", []
        for character in text[opening:]:
            if character == "(":
                depth += 1
                if depth == 1:
                    continue
            elif character == ")":
                depth -= 1
                if depth == 0:
                    break
            if character == "," and depth == 1:
                arguments.append(current.strip())
                current = ""
            else:
                current += character
        if current.strip():
            arguments.append(current.strip())
        return arguments

    @staticmethod
    def _field(argument: str) -> int | None:
        """The index of a closure argument that is a bare field of its row, `(*p0).3`."""
        match = re.fullmatch(r"\(\*p0\)\.(\d+)(?:\.clone\(\))?", argument)
        return int(match.group(1)) if match else None

    def stream_columns(self, stream: str) -> dict[int, str] | None:
        """The column of each field of `stream`'s rows: an input's table columns, or, through a
        `map` that only picks fields (MI_P's native circuit projects Lineitem to the columns of
        the views that read it before indexing it), the picked columns. None for anything else."""
        if stream in self.table_of:
            return self.columns[self.table_of[stream]]
        text = self._text(stream)
        mapped = re.search(r"=\s*(s\d+)\s*\.\s*map\s*\(", text)
        if mapped is None:
            return None
        source = self.stream_columns(mapped.group(1))
        body = text[mapped.end():]
        row = re.search(r"Tup\d+::new\(", body)
        if source is None or row is None:
            return None
        fields = [self._field(argument) for argument in self._arguments(body, row.end() - 1)]
        if any(field is None for field in fields):
            return None
        return {number: source.get(field, "?") for number, field in enumerate(fields)}

    def _columns_of(self, columns: dict[int, str], arguments: list[str]) -> str:
        names = []
        for argument in arguments:
            field = self._field(argument)
            names.append(columns.get(field, "?") if field is not None else "?")
        return ",".join(names)

    def describe(self, stream: str) -> str:
        if stream in self.table_of:
            return self.table_of[stream]
        text = self._text(stream)
        index = re.search(r"=\s*(s\d+)\s*\.\s*(map_index|flat_map_index)\s*\(", text)
        if index:
            source = self.describe(index.group(1))
            columns = self.stream_columns(index.group(1))
            if columns is None:
                # Re-keying an operator's output (V22's aggregate, V16's distinct or join), not a
                # table or a map that only picks a table's fields: its columns are the operator's,
                # so the description names the operator and stops.
                return f"{index.group(2)}({source})"
            body = text[index.end():]
            key = re.search(r"Tup\d+::new\(", body)
            value = re.search(r"Tup\d+::new\(", body[key.end():]) if key else None
            if key is None:
                raise ValueError(f"cannot read the closure of {stream}: {text[:200]}")
            key_arguments = self._arguments(body, key.end() - 1)
            if value is not None:
                value_arguments = self._arguments(body, key.end() + value.end() - 1)
            elif re.search(r"->\s*(Option<\()?\(?Tup1<\w+>,\s*Tup0\b", body):
                value_arguments = []  # the unit value, built from a static
            elif re.search(r"\bSTATIC_\w+\.clone\(\)", body):
                value_arguments = []  # a constant value (V22's `true`), built from a static
            else:
                raise ValueError(f"cannot read the value of {stream}: {text[:200]}")
            where = "where; " if index.group(2) == "flat_map_index" else ""
            return (f"{source}[{where}key={self._columns_of(columns, key_arguments)}; "
                    f"value={self._columns_of(columns, value_arguments)}]")
        joined = re.search(r"=\s*(s\d+)\s*\.\s*(join_index_balanced|join_balanced)\s*\(\s*&(s\d+)",
                           text)
        if joined:
            return f"join({self.describe(joined.group(1))}, {self.describe(joined.group(3))})"
        other = re.search(r"=\s*(s\d+)\s*\.\s*(\w+)\s*\(", text)
        if other:
            return f"{other.group(2)}({self.describe(other.group(1))})"
        raise ValueError(f"cannot describe stream {stream}: {text[:200]}")


# ---- the graph ------------------------------------------------------------------------------


def generated_site(graph: image_space.Graph, node: str) -> tuple[int, bool] | None:
    """The line of the generated `lib.rs` that made `node`: its own label's location, else the
    nearest enclosing cluster's. The flag says whether the node's own label gave it."""
    match = LOCATION.search(graph.labels.get(node, ""))
    if match:
        return int(match.group(2)), True
    for label in reversed(graph.enclosing.get(node, ())):
        match = LOCATION.search(label)
        if match:
            return int(match.group(2)), False
    return None


def catalog_context(graph: image_space.Graph, node: str) -> str | None:
    """`view v3` or `table customer` when the catalog's cluster around `node` names one."""
    for label in reversed(graph.enclosing.get(node, ())):
        name = cluster_name(label)
        for prefix, kind in (("create materialized view ", "view"), ("create table ", "table"),
                             ("create materialized table ", "table")):
            if name.startswith(prefix):
                return f"{kind} {name.removeprefix(prefix).lower()}"
    return None


def input_table(graph: image_space.Graph, node: str) -> str | None:
    """The table an `Input` node feeds: the catalog table cluster that its stream reaches."""
    seen, frontier = {node}, list(graph.successors.get(node, []))
    while frontier:
        current = frontier.pop(0)
        if current in seen:
            continue
        seen.add(current)
        context = catalog_context(graph, current)
        if context and context.startswith("table "):
            return context.removeprefix("table ")
        frontier += graph.successors.get(current, [])
    return None


def describe_operator(graph: image_space.Graph, node: str, generated: GeneratedCircuit | None,
                      depth: int = 0) -> str:
    label = graph.labels[node]
    name = cluster_name(label)
    if name == "Input":
        table = input_table(graph, node)
        return table or "input"
    site = generated_site(graph, node) if generated else None
    if site is not None:
        text = generated.describe(generated.stream_at(site[0]))
        return text if site[1] else f"{name}@{text}"
    if depth >= MAX_DEPTH:
        return name
    writers = graph.nearest_nodes(node, graph.predecessors)
    arguments = sorted(describe_operator(graph, writer, generated, depth + 1)
                       for writer in writers)
    return f"{name}({', '.join(arguments)})"


def describe_trace(graph: image_space.Graph, node: int,
                   generated: GeneratedCircuit | None) -> str | None:
    """How the inventory names the trace at graph node `nn<node>`; None if the graph has none."""
    name = f"nn{node}"
    if name not in graph.labels:
        return None
    context = catalog_context(graph, name)
    if context:
        return context
    if any(cluster_name(label) == STORED_W for label in graph.enclosing.get(name, ())):
        return STORED_W
    if any(cluster_name(label) in INPUT_MAP_CLUSTERS for label in graph.enclosing.get(name, ())):
        # A base table's primary-key input map: its table is the catalog cluster it feeds.
        table = input_table(graph, name)
        return f"table {table}" if table else None
    writers = graph.nearest_nodes(name, graph.predecessors)
    return " + ".join(sorted(describe_operator(graph, writer, generated) for writer in writers))


def trace_occurrence(graph: image_space.Graph, node: int, descriptor: str,
                     generated: GeneratedCircuit | None) -> int | None:
    """Which of several traces that the graph describes alike this one is, counted from 1 in node
    order; None if it is the only one. Two operators over the same inputs write the same
    statement (native `V3` and `V5` each join `O ⋈ C`, and each integrates the result), so the
    descriptor alone cannot tell their traces apart."""
    alike = []
    for name, label in graph.labels.items():
        if not label.startswith(TRACE_NODE) or not name.startswith("nn"):
            continue
        try:
            found = describe_trace(graph, int(name.removeprefix("nn")), generated)
        except ValueError:
            continue  # a trace of a statement the generated circuit does not render
        if found == descriptor:
            alike.append(int(name.removeprefix("nn")))
    alike.sort()
    return alike.index(node) + 1 if len(alike) > 1 and node in alike else None


def state_by_region(graph: image_space.Graph) -> tuple[list[str], list[str]]:
    """The trace clusters inside the `trie_pipeline` region (any kind, integrals included) and
    those outside it that are operators' state (not the catalog's integrals of views), as
    `id name`, like the driver's `traces_by_region`; the integral inside the `stored_w` region is
    listed outside, as `id stored_w`. Errors if the graph has no region."""
    inside, outside, found = [], [], False
    for node, label in graph.labels.items():
        name = cluster_name(label)
        around = [cluster_name(item) for item in graph.enclosing.get(node, ())]
        if name == REGION:
            found = True
        in_region = REGION in around or name == REGION
        if name in TRACE_CLUSTERS or (in_region and name in INTEGRAL_CLUSTERS):
            (inside if in_region else outside).append(f"{node} {name}")
        elif name in INTEGRAL_CLUSTERS and STORED_W in around:
            outside.append(f"{node} {STORED_W}")
    if not found:
        raise ValueError(f"the graph has no region named {REGION}")
    return sorted(inside), sorted(outside)


# ---- the check ------------------------------------------------------------------------------


@dataclass
class Result:
    problems: list[str] = field(default_factory=list)
    rows: list[list[str]] = field(default_factory=list)
    excluded: list[str] = field(default_factory=list)
    state_above_region: list[str] = field(default_factory=list)


def expected_counts(connection: sqlite3.Connection, entry: dict[str, Any]) -> tuple[int, int | None]:
    keys = count(connection, entry["count"]["keys"])
    if keys is None:
        raise ValueError(f"{entry['name']}: no key count")
    return keys, count(connection, entry["count"].get("values"))


def check_counts(entry: dict[str, Any], trace: image_space.Trace,
                 connection: sqlite3.Connection) -> list[str]:
    keys, values = expected_counts(connection, entry)
    name = entry["name"]
    problems = []
    key_rows = trace.levels[0].rows if trace.levels else 0
    value_rows = trace.levels[1].rows if len(trace.levels) > 1 else 0
    if trace.files == 1 and key_rows != keys:
        problems.append(f"{name}: {key_rows} key rows, SQLite says {keys}")
    elif trace.files > 1 and key_rows < keys:
        problems.append(f"{name}: {key_rows} key rows in {trace.files} files, "
                        f"fewer than SQLite's {keys} distinct keys")
    if trace.files == 1 and value_rows != (values or 0):
        problems.append(f"{name}: {value_rows} value rows, SQLite says {values or 0}")
    elif trace.files > 1 and value_rows < (values or 0):
        problems.append(f"{name}: {value_rows} value rows in {trace.files} files, "
                        f"fewer than SQLite's {values or 0} distinct values")
    return problems


def check_image(mode: str, expected: dict[str, Any], image: image_space.Image,
                lines: list[dict[str, Any]], graphs: dict[int, image_space.Graph],
                generated: GeneratedCircuit | None,
                connection: sqlite3.Connection) -> Result:
    result = Result()
    section = expected["modes"][mode]
    owners = image_space.file_owners(image.checkpoint)
    totals = image_space.traces(lines, owners)
    if image_space.UNATTRIBUTED in totals:
        result.problems.append(f"{totals[image_space.UNATTRIBUTED].files} run files belong to "
                               "no trace's list")
    by_found: dict[str, dict[str, Any]] = {json.dumps(entry["found_by"], sort_keys=True): entry
                                           for entry in section["traces"]}
    matched: dict[str, str] = {}
    for trace_id, trace in sorted(totals.items()):
        if trace_id == image_space.UNATTRIBUTED:
            continue
        key = describe_found_by(trace_id, graphs, generated)
        entry = by_found.get(json.dumps(key, sort_keys=True))
        if entry is None:
            result.problems.append(f"unlisted trace {trace_id}: {key}")
            result.rows.append([f"`{trace_id}`", "(unlisted)", f"`{json.dumps(key)}`", "", ""])
            continue
        if entry["name"] in matched:
            result.problems.append(f"{entry['name']} matches both {matched[entry['name']]} "
                                   f"and {trace_id}")
            continue
        matched[entry["name"]] = trace_id
        result.problems.extend(check_counts(entry, trace, connection))
        keys, values = expected_counts(connection, entry)
        marks = "excluded, " if entry.get("excluded") else ""
        shared = f"shared by {', '.join(entry['views'])}" if len(entry["views"]) > 1 \
            else f"{entry['views'][0]}" if entry["views"] else "base"
        if entry.get("excluded"):
            result.excluded.append(trace_id)
        key_rows = trace.levels[0].rows if trace.levels else 0
        value_rows = trace.levels[1].rows if len(trace.levels) > 1 else 0
        result.rows.append([f"`{trace_id}`", entry["name"], f"{marks}{shared}: {entry['role']}",
                            f"{key_rows} / {keys}", f"{value_rows} / {values or 0}"])
    for entry in section["traces"]:
        if entry["name"] not in matched:
            result.problems.append(f"missing trace {entry['name']}: {entry['role']}")
            result.rows.append(["(missing)", entry["name"], entry["role"], "", ""])
    check_state_files(section.get("state_files", []), image, graphs, result)
    return result


def describe_state_file(graph: image_space.Graph, node: int) -> str | None:
    """How the inventory names the delay (`Z^-1`) whose state a `z1-*.dat` file holds: its
    operator and the innermost cluster around it, `root` if none."""
    name = f"nn{node}"
    if name not in graph.labels:
        return None
    around = [cluster_name(label) for label in graph.enclosing.get(name, ()) if label != "root"]
    return f"{cluster_name(graph.labels[name])} in {around[-1] if around else 'root'}"


def state_occurrence(graph: image_space.Graph, node: int, descriptor: str | None) -> int | None:
    """Which of several delays that the graph describes alike this one is, counted from 1 in node
    order (Nation's and Region's integrals are both `Z^-1 in integrate`); None if it is alone."""
    alike = sorted(int(name.removeprefix("nn")) for name, label in graph.labels.items()
                   if name.startswith("nn") and label.startswith("Z^-1")
                   and describe_state_file(graph, int(name.removeprefix("nn"))) == descriptor)
    return alike.index(node) + 1 if len(alike) > 1 and node in alike else None


def check_state_files(entries: list[dict[str, Any]], image: image_space.Image,
                      graphs: dict[int, image_space.Graph], result: Result) -> None:
    """A delay operator's state is saved as one `z1-<worker>-c<circuit>-<node>.dat` file in the
    checkpoint, not as a run file, so no trace lists it: `V10`'s integral of Nation is one. The
    file's bytes are as written; a file's rows are not counted."""
    by_found = {json.dumps(entry["found_by"], sort_keys=True): entry for entry in entries}
    matched: set[str] = set()
    for path in sorted(image.checkpoint.glob("z1-*.dat")):
        state_id = path.name.removeprefix("z1-").removesuffix(".dat")
        node = image_space.operator_node(state_id)
        if node is None or node[0] not in graphs:
            found = {"state_file": state_id}
        else:
            descriptor = describe_state_file(graphs[node[0]], node[1])
            found = {"circuit": node[0], "descriptor": descriptor}
            occurrence = state_occurrence(graphs[node[0]], node[1], descriptor)
            if occurrence:
                found["occurrence"] = occurrence
        entry = by_found.get(json.dumps(found, sort_keys=True))
        size = path.stat().st_size
        if entry is None:
            result.problems.append(f"unlisted state file {path.name}: {found}")
            result.rows.append([f"`{path.name}`", "(unlisted)", f"`{json.dumps(found)}`", "",
                                f"{size} bytes"])
            continue
        matched.add(entry["name"])
        views = ", ".join(entry["views"]) or "base"
        result.rows.append([f"`{path.name}`", entry["name"], f"{views}: {entry['role']}", "—",
                            f"{size} bytes, not a run file"])
    for entry in entries:
        if entry["name"] not in matched:
            result.problems.append(f"missing state file {entry['name']}: {entry['role']}")
            result.rows.append(["(missing)", entry["name"], entry["role"], "", ""])


def describe_found_by(trace_id: str, graphs: dict[int, image_space.Graph],
                      generated: GeneratedCircuit | None) -> dict[str, Any]:
    """The `found_by` object of a trace of the image: a named trace, or its circuit and how the
    graph describes it."""
    node = image_space.operator_node(trace_id)
    if node is None:
        return {"named": trace_id}
    circuit, number = node
    if circuit not in graphs:
        return {"circuit": circuit, "descriptor": f"(no graph for circuit {circuit})"}
    circuit_generated = generated if circuit == 1 else None
    descriptor = describe_trace(graphs[circuit], number, circuit_generated)
    found = {"circuit": circuit, "descriptor": descriptor or f"(no node nn{number})"}
    if descriptor:
        occurrence = trace_occurrence(graphs[circuit], number, descriptor, circuit_generated)
        if occurrence:
            found["occurrence"] = occurrence
    return found


def check_region(mode: str, expected: dict[str, Any], graph: image_space.Graph,
                 result: Result) -> None:
    """Reconstructed mode: nothing inside the region, and outside it only the state the file
    lists, by cluster name and count; or, where the file says the circuit has no region, no
    region at all."""
    if not expected["modes"][mode].get("trie_pipeline_region", True):
        if any(cluster_name(label) == REGION for label in graph.labels.values()):
            result.problems.append(f"the graph has a {REGION} region, but the file says it has none")
        return
    inside, outside = state_by_region(graph)
    if inside:
        result.problems.append(f"state inside {REGION}: {inside}")
    listed = expected["modes"][mode].get("state_above_region", {})
    names: dict[str, int] = {}
    for item in outside:
        name = item.split(" ", 1)[1]
        names[name] = names.get(name, 0) + 1
    if names != listed:
        result.problems.append(f"state outside {REGION} is {names}, the file lists {listed}")
    result.state_above_region = outside


def render(mode: str, image: Path, result: Result) -> str:
    lines = [f"**Trace inventory, {mode} ({image})**", "",
             "| Trace | Entry | Role | Key rows (image / SQLite) | Value rows (image / SQLite) |",
             "| --- | --- | --- | --- | --- |"]
    lines += ["| " + " | ".join(row) + " |" for row in result.rows]
    if result.state_above_region:
        lines += ["", "State outside `trie_pipeline`: " + ", ".join(
            f"`{item}`" for item in result.state_above_region)]
    lines += ["", "Inventory: " + ("**pass**" if not result.problems else "**FAIL**")]
    lines += [f"- {problem}" for problem in result.problems]
    return "\n".join(lines)


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--mode", choices=("native", "reconstructed"), required=True)
    parser.add_argument("--expected", type=Path, required=True)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--runs", type=Path, required=True)
    parser.add_argument("--tables", type=Path, required=True,
                        help="the directory of the base .tbl files the image was loaded from")
    parser.add_argument("--generated", type=Path,
                        help="the native view circuit's generated lib.rs (native mode)")
    parser.add_argument("--layer-blocks", type=Path, default=image_space.DEFAULT_LAYER_BLOCKS)
    parser.add_argument("--markdown", type=Path, help="write the table here")
    parser.add_argument("--excluded-out", type=Path,
                        help="write the persistent ids of the excluded traces here, one a line")
    args = parser.parse_args(argv)
    try:
        expected = load_expected(args.expected)
        image = image_space.open_image(args.image)
        if image.mode != args.mode:
            raise ValueError(f"{args.image} is a {image.mode} image, not {args.mode}")
        lines = image_space.run_layer_blocks(args.layer_blocks, image.storage)
        image_space.check_dependencies(image.checkpoint, (line["file"] for line in lines))
        graphs = image_space.load_graphs(args.runs, args.mode)
        generated = None
        if args.mode == "native":
            if args.generated is None:
                raise ValueError("native mode needs --generated")
            generated = GeneratedCircuit(args.generated.read_text())
        connection = load_tables(args.tables, expected["tables"])
        result = check_image(args.mode, expected, image, lines, graphs, generated, connection)
        if args.mode == "reconstructed":
            check_region(args.mode, expected, graphs[1], result)
    except (ValueError, KeyError, OSError) as error:
        print(f"trace_inventory: {error}", file=sys.stderr)
        return 2
    text = render(args.mode, args.image, result)
    print(text)
    if args.markdown:
        args.markdown.write_text(text + "\n")
    if args.excluded_out:
        args.excluded_out.write_text("".join(f"{item}\n" for item in result.excluded))
    return 1 if result.problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
