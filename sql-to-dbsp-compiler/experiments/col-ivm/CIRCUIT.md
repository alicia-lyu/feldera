# Generated native circuit for `V3`

`q3.sql` also defines `V12`, Q12's view over Orders and Lineitem, `V4`, Q4's view (the orders
with a late line), `V10`, Q10's view (returned lines with their order, customer and nation), and
`V5`, Q5's view (the six-table join with Supplier, Nation and Region), and `V18`, Q18's view (one row for each order with the sum of its quantities). Its tables carry the columns of the six views. This note analyzes the
circuit generated for `V3` alone (before 2026-12-07); the circuit is not re-analyzed, except for
`V4`'s, `V10`'s, `V5`'s and `V18`'s operators, which the last sections ([`V4`](#v4-native), [`V10`](#v10-native), [`V5`](#v5-native-and-reconstructed), [`V18`](#v18-native-and-reconstructed))
read from the generated code. In the
formulas, `V` stands for `V3`.

## Two chained circuits

The experiment runs two generated circuits in one DBSP runtime (`Runtime::init_circuits`, one worker, one storage directory, one buffer cache; since 2026-11-05, measurement version 6):

- **Base circuit** (`q3-base-circuit/`, from [base.sql](base.sql)). It has the three
  tables with their primary keys and no view. Each table is an input map
  (`add_input_map_persistent`) that retains the base relation. The driver applies every
  transaction here first. Because the catalog registers inputs as outputs, each
  relation's delta stream is the net change of that transaction: an upsert that
  replaces a row is a `-1` of the old row and a `+1` of the new one, and a deletion
  carries the complete old row.
- **View circuit** (`q3-view-circuit/`, from [q3.sql](q3.sql)). It has the same tables
  without keys, so they are Z-set inputs (`add_input_zset`), and it has `V3`, `V12` (Q12's view; measurement version 27), and `V4` (Q4's view; version 28). The rest of this note describes `V3`'s joins; its captures and tally were made before `V12` joined the circuit. The
  driver feeds it the base circuit's net delta, with complete rows for deletions.
  This forwarding is driver overhead: a single DBSP circuit passes deltas between
  views as in-memory streams, so the JSON hop has no counterpart in a deployed
  pipeline. It is excluded from the base and IVM figures but inside the sequence totals.
  The reconstructed view circuit is hand-written (`q3-trie-view-circuit`). Everything below, from the
  compiler-expanded graph to the generated joins, describes the generated (native) view circuit.

The driver times the two circuits separately, so `views_ms` is the view circuit's transaction, for the four views
(`ivm_ms` adds `delta_ms`, the preparation of its input delta) and `base_ms` is the base circuit plus, in reconstructed mode, the merged index's upkeep;
[MEASUREMENT.md](MEASUREMENT.md) defines the phases.
The runtime graphs captured before the split (under `target/q3-circuit-exports/`) show
the earlier single-circuit program, which also held the primary-key input maps. They
remain valid for the join regions and `V3`'s integral, and not for the base maps.

This note describes the compiler-expanded logical graph and the actual runtime
graphs captured for the native Q3 baseline. Artifacts and capture logs are stored under the repository’s
`target/q3-circuit-exports/` directory. They are local-only: `target/` is git-ignored, so the paths below name files of a local capture, not links. The graph files preserve the node
IDs, edges, ports, and clusters emitted by their source graph. The source code
and runtime operator behavior referenced below explain how to read those
graphs; they do not reconstruct the topology.

Run [generate.sh](generate.sh) to create the local `q3-view-circuit/src/lib.rs` and
`plan.json` named below. Those compiler outputs, `q3-base-circuit/src/lib.rs`, and both
`src/stubs.rs` files are Git-ignored; the [driver CLAUDE.md](CLAUDE.md)
describes their regeneration.

## Compiler-expanded logical graph

The compiler graph is the existing `DBSPCircuit` after
`DeltaExpandOperators` and monotonicity analysis, before `InsertLimiters`.
`MonotoneAnalyzer` exports it when the compiler receives
`--dump-expanded-circuit DIR`. The local capture is
`target/q3-circuit-exports/compiler/expanded.svg`; its raw source is
`target/q3-circuit-exports/compiler/expanded.dot`, with revision, command,
configuration, and capture stage in
`target/q3-circuit-exports/compiler/expanded.metadata.txt`. This is the
incremental logical graph produced by the compiler; it excludes runtime
operator internals. In particular, compiler analysis omits Catalog's
materialization of `V3`, which appears in the runtime graph.

The compiler graph visitor uses blue `[I]` for integrator state:
`DBSPIntegrateOperator` and `DBSPDelayedIntegralOperator`
(`accumulate_delay_trace`). Other compiler-declared `IStateful` operators
receive purple `[S]`. Tooltips and this
legend explain the categories:

| Marker | Meaning |
| --- | --- |
| `[I]` | Historical collection or its delayed prior-state representation. |
| `[S]` | Other compiler-declared state. |

This Q3 analysis graph has no explicit `integrate` node. Its
`DBSPDelayedIntegralOperator` nodes stand for prior accumulated collections
in the analysis, despite their `accumulate_delay_trace` operation name. They
are not a decomposition of the runtime integrator. In this capture, node 105
sums the Orders–Customer delta branches and feeds node 108, the second join's
prior-state placeholder for that intermediate result. `map_index` nodes only
rekey/project the incoming delta batches; they do not integrate history.
The expansion comes directly from
[`DeltaExpandOperators`](../../SQL-compiler/src/main/java/org/dbsp/sqlCompiler/compiler/visitors/outer/expansion/DeltaExpandOperators.java).

The expanded `stream_join` and `stream_join_index` products are neutral.
Their compiler classes inherit `IStateful` through `IJoin`, but here they
multiply the supplied operands rather than introduce another retained
historical relation. In this generated root circuit, runtime `JoinTrace`
keeps a delta snapshot and bookkeeping while reading an input trace. Records
have no per-record logical timestamps; old/new snapshots own references to
immutable batches that supply the before/after relation state. This join work
is separate from historical integration.

Node IDs and original operator names remain intact.

The figure is `target/q3-circuit-exports/compiler/expanded.svg` (local only).

## Worker policy

Maintenance and initial loading both use one worker (see
[decisions.md](../../../docs/design/merged-index/decisions.md)). Reconstructed
mode rejects any other count. The two-worker captures below are prior runtime
inspection artifacts of the native circuit. `CircuitConfig::with_workers(N)` creates local worker threads with
replicas of the circuit; input maps and join traces are partitioned by key.
The generated `join_*_balanced` wrappers select adaptive balancing only when
`adaptive_joins` is enabled, which is off in the default configuration used
for these captures. See the
wrappers in `crates/dbsp/src/mono.rs` and the default settings in
`crates/feldera-types/src/config/dev_tweaks.rs`.

## Per-worker runtime graphs

The runtime SVGs come from DBSP's `graph_profile()` after the final refresh
report, outside phase timers. Each run directory contains each worker's raw
profile DOT and JSON, unstyled SVG, styled DOT, and styled SVG. The styled
graph keeps the same topology and adds `[I]` in blue, `[S]` in purple, or
`[U]` in gray. Runtime names are classified by the explicit, source-referenced table in
[`src/main.rs`](src/main.rs); unknown names remain unclassified. The style is
presentation only.

| Marker | Meaning |
| --- | --- |
| `[I]` | Existing `accumulate_integrate_trace` or `shard_accumulate_integrate_trace` region, or `AccumulateDelayTrace`: historical integrator state. |
| `[S]` | Other state, including transaction delta collectors, trace append components, and other stateful components. |
| `[U]` | Runtime operator name is not classified by the table. |

Runtime `Accumulator` is a **transaction delta collector**: it collects the
current transaction's changes in a Spine. Historical trace accumulation retains
relation state across transactions. The
[naming distinction](../../../docs/design/merged-index/dbsp-background.md#weird-feldera-naming-accumulation)
records these separate roles.
`Operator::flush` (`crates/dbsp/src/circuit/operator_traits.rs`)
asks an operator to finish processing that transaction and emit its remaining
outputs. The collector's next evaluation returns its transaction Spine and
replaces it with an empty one. The returned Spine can still contain multiple
memory batches or files; `flush` does not consolidate it into a single batch
or request a storage write. Snapshots can retain memory-backed and file-backed
batches without requiring a spill; see the
[R2 snapshot contract](../../../docs/design/merged-index/dbsp-background.md#existing-snapshot-fetch-and-cursor-behavior).
The [naming note and join example](../../../docs/design/merged-index/dbsp-background.md#weird-feldera-naming-flush)
explain why `JoinTrace` couples this notification with its accumulated-state
snapshot reads: the current trace must include the transaction's complete
updates, while the other branch receives the delayed prior trace.
`AccumulateDelayTrace` snapshots an already-maintained trace; it does
not create or update the historical integral. The join's historical keyed
traces are built in `shard_accumulate_trace` regions, while Catalog's retained
`V3` uses `shard_accumulate_integrate_trace`. The blue integrator highlight
applies to the named integration regions and `AccumulateDelayTrace`
snapshots. The snapshot represents historical integrator state, although it
does not itself append new deltas to that state. See the
[trace builders](../../../crates/dbsp/src/operator/dynamic/accumulate_trace.rs)
and the transaction delta collector `Accumulator` in
`crates/dbsp/src/operator/dynamic/accumulator.rs`.

The local one-worker capture is
`target/q3-circuit-exports/runtime-1/run-1/worker-0-styled.svg`. The
two-worker capture is
`target/q3-circuit-exports/runtime-2/run-1/worker-0-styled.svg` and
`target/q3-circuit-exports/runtime-2/run-1/worker-1-styled.svg`. Raw
graphs and the capture manifest are alongside each SVG. The manifest records
the source revision, command, configuration, run, and capture stage.

`JoinTrace` is a runtime join operator that consumes a supplied retained trace.
It performs keyed cursor and range access inside the operator; the graph does
not contain separate index-access nodes. The other-state category can include
buffered join work and does not mean the operator accumulates a trace. Read the
`JoinTrace` and `JointKeyCursor` in `crates/dbsp/src/operator/dynamic/join.rs`.
The generated `q3-view-circuit/src/lib.rs` instantiates the joins; it is git-ignored, so read the
generator (`ToRustVisitor.java`) or run [generate.sh](generate.sh).

## Reading the generated program

The optimized relational plan scans Orders and Customer, joins them on
customer key, projects their needed fields, and joins the result with Lineitem
on order key. The logical Lineitem input has `(l_orderkey, l_linenumber)`
identity (a primary key in the base circuit; the view circuit has no keys) and no
customer key. It then projects the nine fields of `V3`. These
are plan nodes 2, 3, 4, 5, 1, 6, 7, and 8 in `plan.json`. The SQL
starts with `Customer JOIN Orders`; in the plan generated locally, the first
join has Orders on the left. Unverified in git: `plan.json` is git-ignored, so
rerun [generate.sh](generate.sh) and read the plan to confirm the orientation.

`B = Orders ⋈ Customer` names the first generated join's output for
discussion; it is not a SQL view. In the generated `q3-view-circuit/src/lib.rs`
(git-ignored; the generator is `ToRustVisitor.java`), the compiler rekeys Orders by
customer key (`s3`), Customer by customer key (`s4`), and Lineitem by order key (`s5`),
each straight from its Z-set input (`s1`, `s0`, `s2`).
It computes `s6` (`B`) with `s3.join_index_balanced(&s4)` and `s7` with
`s5.join_balanced(&s6)`. The latter produces the nine-column delta of `V3`. The
materialized output registration exposes both a signed delta handle and an
integrated snapshot. Stream names such as `s6` may change between compiler
versions.

With `O₀`, `C₀`, `L₀`, and `B₀` denoting state before the transaction, the
generated branch orientation is:

```text
ΔB = ΔO ⋈ (C₀ + ΔC) + O₀ ⋈ ΔC
ΔV = ΔL ⋈ (B₀ + ΔB) + L₀ ⋈ ΔB
V_after = V_before + ΔV
```

In `dyn_join_generic` (`crates/dbsp/src/operator/dynamic/join.rs`),
each input's retained trace supplies the opposite branch. The left delta joins
the right trace after its current change; the right delta joins a delayed left
trace, giving the before state. Signed weights multiply in the joins and add
at the branch unions, so inserts, deletes, replacements, and concurrent
changes use the same circuit. In the default solo layout, Catalog's
integration path (`crates/adapters/src/static_compile/catalog.rs`) uses
`shard_accumulate_integrate_trace_legacy`, and the snapshot handle reads
that integral through `ro_snapshot()`. The primary-key input maps that retain the base
relations are in the base circuit. Native
trace sharing and extra indexes mean there is no universal one-index-per-
integrator allocation count.

The native source program does not route trace reads through a merged index;
the reconstructed program does, through the supplied-snapshot join (see
[reconstruction.md](../../../docs/design/merged-index/reconstruction.md)). The
initial load bootstraps the incremental circuit from empty before state; RF1
and RF2 use that same circuit and materialized output. The independent full
join in [main.rs](src/main.rs) is a checker outside the measured transaction
call.

## Generated native state-read contracts (R2)

Inspected on 2026-10-06 at Feldera revision `308950de73a28bb014c8ad002365d2aa64f1f152`; symbol names were rechecked on 2026-10-12. Code is cited by symbol and file path, not by line, because line anchors drift. Stream names such as `s3` to `s7` come from the generated `q3-view-circuit/src/lib.rs`, which is git-ignored and may change between compiler versions; run [generate.sh](generate.sh) and read the generator (`ToRustVisitor.java`) to confirm them. "Reading the generated program" above records the generated topology; this part binds its accumulated-state reads. The native behavior inspected here remains the comparison contract for reconstruction (see [reconstruction.md](../../../docs/design/merged-index/reconstruction.md)). The snapshot, fetch, and cursor behavior of the native joins, with the naming notes on "flush" and "accumulation", is in [dbsp-background.md](../../../docs/design/merged-index/dbsp-background.md).

### Relations and state notation

`O`, `C`, and `L` denote logical Orders, Customer, and Lineitem. Following the
[storage design notation](../../../docs/design/merged-index/storage-layout.md),
for any relation `X`:

- `X⁻` is accumulated state immediately before the current update set.
- `X⁺` is accumulated state after applying that update set.
- `ΔX = X⁺ − X⁻`, so `X⁺ = X⁻ + ΔX`.

The superscripts identify states, **not negative and positive tuple weights**.
Unchanged tuples belong to both states. Insertions, deletions, and replacements
contribute through the signed relation `ΔX`; addition consolidates weights of
identical complete tuples.

`B` names the actual generated Orders–Customer intermediate, stream
s6.
It is an order-keyed projection of `O ⋈ C`, retaining customer ID, segment,
order date, and ship priority. It is not a named SQL view. `V3` is the
materialized nine-field Customer–Orders–Lineitem join generated as
s7.
Neither join applies Q3's residual filters or aggregation.

### Generated bindings and equations

The first generated call is `s3.join_index_balanced(&s4)`; the second is
`s5.join_balanced(&s6)`. Thus Orders is the first join's left input, and
Lineitem is the second join's left input. Each row below identifies the
accumulated operand read by a delta branch, rather than a separate input delta.

| Delta input | Accumulated state read | Lookup key | Generated stream and runtime wiring |
| --- | --- | --- | --- |
| `ΔO` (`s3`) | `C⁺` (`s4` integral) | Customer ID | s3/s4 join; left delta with current right trace (`dyn_join_generic`, `crates/dbsp/src/operator/dynamic/join.rs`). |
| `ΔC` (`s4`) | `O⁻` (`s3` integral) | Customer ID | s3/s4 join; right delta with delayed left trace (`dyn_join_generic`, `crates/dbsp/src/operator/dynamic/join.rs`). |
| `ΔL` (`s5`) | `B⁺` (`s6` integral) | Order ID | s5/s6 join; left delta with current right trace (`dyn_join_generic`, `crates/dbsp/src/operator/dynamic/join.rs`). |
| `ΔB` (`s6`) | `L⁻` (`s5` integral) | Order ID | s5/s6 join; right delta with delayed left trace (`dyn_join_generic`, `crates/dbsp/src/operator/dynamic/join.rs`). |

These bindings give the generated equations:

```text
ΔB = ΔO ⋈ C⁺ + O⁻ ⋈ ΔC
ΔV = ΔL ⋈ B⁺ + L⁻ ⋈ ΔB
V⁺ = V⁻ + ΔV
```

The first equality expands to
`ΔO ⋈ C⁻ + ΔO ⋈ ΔC + O⁻ ⋈ ΔC`; the simultaneous-change term occurs once.
The same reasoning applies to the second join. `dyn_join_generic` (`crates/dbsp/src/operator/dynamic/join.rs`)
creates each input trace, wires the two branches as cited above, and adds their outputs.
The delayed-trace accessor (`accumulate_delay_trace` in `crates/dbsp/src/operator/dynamic/accumulate_trace.rs`)
uses the cached prior-cycle trace; its
snapshot operator (`AccumulateDelayTrace`, same file)
captures that trace on initialization or on evaluation after the runtime's
notification that transaction inputs are complete (`Operator::flush`). A delayed snapshot is a
read of existing accumulation, not a second accumulation of the input.

The generated `*_balanced` wrappers use ordinary joins when adaptive joins are
disabled, as in the native baseline: see
join_balanced (`crates/dbsp/src/mono.rs`),
join_index_balanced (`crates/dbsp/src/mono.rs`), and the
default setting (`crates/feldera-types/src/config/dev_tweaks.rs`).
This contract describes that configuration, without extending it to adaptive
or multiworker maintenance.

### Concrete keyed values

The generated stream declarations and projection closures establish these
types and field orders. Each indexed collection associates a signed
i64 weight (`crates/dbsp/src/algebra/zset.rs`) with a complete
`(key, value)` pair; the superscript selects visibility, not the weight's sign.

| Read | Concrete key type | Concrete value type | Value fields in order | Generated source |
| --- | --- | --- | --- | --- |
| `C⁺` | `Tup1<i64>` | `Tup1<SqlString>` | Market segment | s4 |
| `O⁻` | `Tup1<i64>` | `Tup3<i64, Date, i32>` | Order ID, order date, ship priority | s3 |
| `B⁺` | `Tup1<i64>` | `Tup4<i64, SqlString, Date, i32>` | Customer ID, market segment, order date, ship priority | s6 |
| `L⁻` | `Tup1<i64>` | `Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>` | Line number, extended price, discount, ship date | s5 |

The keys are customer ID for `C⁺` and `O⁻`, and order ID for `B⁺` and `L⁻`.
The logical Lineitem identity is `(order ID, line number)`; its generated
indexed value retains the line number. Its schema has no customer ID.

The output `s7` declaration and closure
use `WSet<Tup9<i64, SqlString, i64, Date, i32, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>>`.
The fields are customer ID, segment, order ID, order date, ship priority,
line number, extended price, discount, and ship date, in that order. The
materialized output registration
exposes `V3` through Catalog. Base input maps and materialized `V3` are outside
the four accumulated join-read bindings above.


### Worked signed examples

**Validation status:** These are agent-authored algebraic illustrations, not
executable test cases. They have not been executed as written or reviewed or
validated by a human expert. R2 added no runtime code or executable tests.
The native baseline has tests for related scenarios (`native_deltas_match_full_join_across_updates` and `simultaneous_three_source_changes_match_reference` in `sql-to-dbsp-compiler/experiments/col-ivm/src/main.rs`),
but those do not establish validation of these exact examples. The examples
illustrate the equations above; they are not correctness evidence for R3.

All examples use unit source weights and matching identities: customer 7,
order 10 owned by customer 7, and line 1 of order 10. Unmentioned payload
fields are fixed. `{+x}` means tuple `x` with weight `+1`; `{-x}` means weight
`−1`. Braces denote weighted relations, not before/after states. Each example
is a separate update set.

#### Empty bootstrap

Start with `O⁻ = C⁻ = L⁻ = B⁻ = V⁻ = ∅` and supply
`ΔO = {+o}`, `ΔC = {+c}`, and `ΔL = {+l}` together.
The resulting states have `C⁺ = {+c}` and `B⁺ = {+b}`, where `b` is the
generated order-keyed projection of the matching order/customer pair.

```text
ΔB = {+o} ⋈ {+c} + ∅ ⋈ {+c} = {+b}
ΔV = {+l} ⋈ {+b} + ∅ ⋈ {+b} = {+v}
V⁺ = ∅ + {+v} = {+v}
```

Every row enters through the native delta ports; no accumulated bootstrap
relation is supplied as a second delta.

#### Simultaneous customer and order deletion

Start with `O⁻ = {+o}`, `C⁻ = {+c}`, `L⁻ = {+l}`, `B⁻ = {+b}`,
and `V⁻ = {+v}`. Supply `ΔO = {-o}`, `ΔC = {-c}`, and `ΔL = ∅`.
Now `C⁺ = B⁺ = ∅` while the unchanged line belongs to both `L⁻` and `L⁺`.

```text
ΔB = {-o} ⋈ ∅ + {+o} ⋈ {-c} = {-b}
ΔV = ∅ ⋈ ∅ + {+l} ⋈ {-b} = {-v}
V⁺ = {+v} + {-v} = ∅
```

Reading `C⁻` on the first branch would instead count the deletion twice.
The correct expanded first join has weights `−1 − 1 + 1 = −1`.

#### Simultaneous payload replacement at unchanged keys

Start with customer `c_old` in BUILDING and line `l_old` priced at 100.00,
with the unchanged order `o`. Replace the customer segment with AUTOMOBILE
and the line price with 120.00 in the same update set:
`ΔC = {-c_old, +c_new}`, `ΔL = {-l_old, +l_new}`, and `ΔO = ∅`.
Thus `ΔB = {-b_old, +b_new}` and `B⁺ = {+b_new}`. Let `v(l,b)` denote
the generated nine-field output for a matching line/intermediate pair.

```text
ΔL ⋈ B⁺ = {-v(l_old,b_new), +v(l_new,b_new)}
L⁻ ⋈ ΔB = {-v(l_old,b_old), +v(l_old,b_new)}
ΔV       = {-v(l_old,b_old), +v(l_new,b_new)}
```

The mixed old-line/new-segment tuple cancels. `V3⁺` contains the new segment
and price; no BUILDING filter runs in this circuit. The unchanged order
belongs to both `O⁻` and `O⁺`. Projecting either replacement delta to its
unchanged identity and summing would yield zero, although its payload changes.

## V4, native

The operators of `V4` in the generated view circuit (`q3-view-circuit/src/lib.rs`, from `q3.sql`, measurement version 28). `V4` selects the orders that have a line committed before it was received (`EXISTS`). Calcite plans the `EXISTS` as an aggregate over the late lines, not as a `distinct`; the generated program is:

```text
s13 = Lineitem.flat_map_index(late → (l_orderkey, ()))                       -- stateless
s14 = s13.aggregate_linear_postprocess_persistent(|_| 1, |_| ()).mark_distinct()
s15 = s10.join_balanced(s14)   with s10 = Orders.map_index(o_orderkey → (o_orderpriority, o_orderdate))
```

`aggregate_linear` is `weigh` (stateless: one weight per key, the change of the late-line count) followed by `aggregate`, so the plan makes four traced reads from three traces:

| Operator | Its trace | Read for | State read |
| --- | --- | --- | --- |
| `AggregateIncremental` | input integral (`shard_accumulate_trace`): late lines per order | each key of the weighed delta | after (includes this step's delta) |
| `Upsert` | output integral (`AccumulateZ1Trace`): `D`, the orders with a late line | the same keys, to take back the old value | before |
| `join_balanced` | `O`, the integral of `s10` | each key of `ΔD` | after |
| `join_balanced` | `D`, the upsert's output integral above (one `AccumulateTraceAppend` feeds both) | each key of `ΔO` | before |

The generated code uses one stream, `s10`, for the `Orders` index of both `V4`'s join and `V12`'s join (`s11`): the compiler's index sharing merged them, so `s10`'s value is `(o_orderpriority, o_orderdate)` and `V12`'s join reads the date too. `V3`'s joins and the `Lineitem` indexes of `V3` and `V12` are separate. The two joins read one integral of `s10`: in the version 28 profile graph one `AccumulateDelayTrace` of it feeds both `JoinTrace` operators, and the image holds one `s10` trace of 15 M rows. So `V4` owns two traces, the aggregate's input integral and `D` (13.75 M rows each at SF 10; sizes in [MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md#disk-space-at-version-28)).

The reconstructed circuit replaces the aggregate's input trace and the upsert's output trace by readers `N⁺` and `D⁻`, and the join's two traces by `O⁺` and `D⁻` (one reader, `D⁻`, serves the upsert's and the join's reads of `D` before the transaction; [the aggregate's input](#the-per-order-aggregate-reconstructed-v4-and-v18) is a stream of `ΔL`, not stored): [merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q4-readers-srcq4rs-srcq4).

### The per-order aggregate, reconstructed (V4 and V18)

`V4` and `V18` run one generic circuit, `per_node::aggregate_then_join` (`merged-index-col/src/per_node.rs`), instantiated by a `PerNodeAggregate`: `Q4Aggregate` or `Q18Aggregate`. The definition is the one statement of the aggregate's σ (`FILTERS_CHILDREN`, `takes_part`) and weight (`contribution`) ([merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q4-readers-srcq4rs-srcq4)). What the aggregate reads:

- **Its input is a per-transaction stream, and nothing of it is stored.** `lines_by_node` (`ΔL` keyed by order, the one stream that `V12`, `V4` and `V18` all read) goes through `flat_map_index`, which emits `(order, A::contribution(line))` for each line that takes part (`!A::FILTERS_CHILDREN || A::takes_part(child)`). That stream enters `aggregate_linear_postprocess_with_snapshot_readers` with the weigh `|c| c.clone()`. Q4 emits `(order, 1)` for each late line; Q18 emits `(order, (quantity, 1, 1))` for every line. No record is duplicated: the lines are `ΔL` itself, re-keyed.
- **The aggregate's state is the readers.** The input integral, after the step, is `N⁺` (Q4) or `S⁺` (Q18); the output integral, before it, is `D⁻` or `Q⁻`. The accumulated total is the weight of the input integral's key-only rows.
- **`S⁺` has no request filter.** `V18` is `SUM(l_quantity)` per order over every line, so `Q18Aggregate::FILTERS_CHILDREN` is false and `S⁺`'s source runs no filter, by definition and not by a manifest rule. Q18's `> 300` is a `HAVING` on the sum with a substitution parameter, so it belongs to the residual query, with the top 100 ([decision of 2026-12-04](../../../docs/design/merged-index/decisions.md#2026-12-04-a-predicate-without-a-substitution-parameter-stays-in-the-maintained-view)). Q4's late test is a predicate with no parameter, so `N⁺`'s source filters and counts.

Where changes go: a new per-node aggregate (Q21) adds a `PerNodeAggregate` and its view's circuit row function, and this subsection gains a bullet only if its input differs. V22's aggregate is the same machinery at customer depth over `ΔO` ([V22, reconstructed](#v22-reconstructed)).

The TPC-H workbook writes Q4's view as `O ⋉ L`, with two partner reads (`L⁺`, `O⁻`); `V4` follows the native plan above instead. Whether to reconcile them is open ([DECISIONS.md](DECISIONS.md#2026-12-07-q4-is-the-third-view-in-the-program)).

## V10, native

The operators of `V10` in the generated view circuit (`q3-view-circuit/src/lib.rs`, from `q3.sql`, measurement version 29; the plan is `plan.json`). `V10` joins four tables and keeps the lines with `l_returnflag = 'R'`. The SQL compiler at optimization level 2 applies Calcite's bushy join rule, so the plan is `(σ(L) ⋈ O) ⋈ (N ⋈ C)`, not the workbook's left-deep one (`join_balanced` and `join_index_balanced`, plain joins while adaptive joins are off):

```text
s19 = Lineitem.flat_map_index(returnflag = 'R' → (l_orderkey, (l_linenumber, l_extendedprice, l_discount)))   -- σ(L), by orderkey
s11 = Orders.map_index(o_orderkey → (o_orderpriority, o_orderdate, o_custkey))                               -- shared with V12 and V4
s20 = s19.join_index_balanced(s11)   -- LO, by o_custkey: (l_linenumber, price, discount, o_orderkey, o_orderdate)
s18 = Nation.map_index(n_nationkey → (n_name))
s21 = Customer.map_index(c_nationkey → (c_custkey, c_name, c_address, c_phone, c_acctbal, c_comment))
s22 = s18.join_index_balanced(s21)   -- NC, by c_custkey: (c_name, c_address, c_phone, c_acctbal, c_comment, n_name)
V10 = s20.join_balanced(s22)         -- on custkey, twelve columns
```

Each join is `Δa ⋈ b⁺ + a⁻ ⋈ Δb`, which traces six reads from the traces below:

| Join | Key | Traced reads |
| --- | --- | --- |
| `LO = σ(L) ⋈ O` | `o_orderkey` | `O⁺ ← σ(ΔL)`, `σ(L)⁻ ← ΔO` |
| `NC = N ⋈ C` | `n_nationkey` | `C⁺ ← ΔN`, `N⁻ ← ΔC` |
| `V10 = LO ⋈ NC` | `custkey` | `NC⁺ ← ΔLO`, `LO⁻ ← ΔNC` |

- **New traces (five):** `σ(L)` by `l_orderkey`, `N`, `C` by `c_nationkey`, `LO` and `NC` by `custkey`. Their items are pinned by `layer_blocks`' size test (64, 24, 240, 64 and 240 B per row of the value level, with the dbgen average string lengths).
- **A shared trace changes shape.** `Orders` by `o_orderkey` (`s11`, shared with `V12` and `V4`) now also carries `o_custkey`, because `LO` is joined to `NC` on it. The compiler's index sharing widened the value of a trace that two other views read.
- **Which trace answers only a Nation change.** `C` by `c_nationkey` is read only by `C⁺ ← ΔN`, the join's term for a change to Nation, which the driver refuses once an order or line exists (`Pipeline::unchanging_tables_open`). Size comparisons leave it out ([MEASUREMENT.md](MEASUREMENT.md#the-size-comparisons-exclusion)): native is compared as if Feldera could declare Nation unchanging. `N`, `NC` and `LO` stay, since a customer change reads them.
- **The reconstructed circuit** is left-deep over the index and has no such state: `J = O ⋈ C` and `W = σ(L) ⋈ J` read the merged index, then `ΔW` is re-indexed on `c_nationkey` and joined to Nation's integral by `stream_join` ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#worked-example-q10)).
- **The worked-transaction tally** gains a row for `V10`'s joins: 0 probes, 4 key, 3 value, and 3 weight reads (`OPERATOR_TALLY`); the transaction's lines are not returned, so no join of `V10` probes a trace for them.

## V5, native and reconstructed

`V5` is Q5's view, the six-table join `Customer ⋈ Orders ⋈ Lineitem ⋈ Supplier ⋈ Nation ⋈ Region` with `l_suppkey = s_suppkey AND c_nationkey = s_nationkey` (measurement version 31, `q3.sql`). It is the chain's third consumer and the first view whose off-trie partner, Supplier, can change.

### V5, native

Calcite plans a bushy tree, `J ⋈ ((S ⋈ L) ⋈ (R ⋈ N))`, with `J = O ⋈ C`. Each join is `Δa ⋈ b⁺ + a⁻ ⋈ Δb`:

| Join | Key | Traced reads |
| --- | --- | --- |
| `SL = S ⋈ L` | `s_suppkey` | `S⁺ ← ΔL`, `L⁻ ← ΔS` (Lineitem by `l_suppkey`) |
| `RN = R ⋈ N` | `r_regionkey` | `N⁺ ← ΔR`, `R⁻ ← ΔN` (Nation by `n_regionkey`) |
| `SLRN = SL ⋈ RN` | `s_nationkey` | `RN⁺ ← ΔSL`, `SL⁻ ← ΔRN` |
| `V5 = J ⋈ SLRN` | `(c_nationkey, o_orderkey)` | `SLRN⁺ ← ΔJ`, `J⁻ ← ΔSLRN` |

- **V5 keeps its own `J` trace.** V5's join with `SLRN` includes the nation equality, so its `J` is keyed by `(c_nationkey, o_orderkey)` and holds V5's columns, while V3's `J` is keyed by `o_orderkey` and holds V3's. They are two traces, not one stored twice, and no index sharing could merge them under this plan. The join operator that computes `O ⋈ C` is emitted twice, but it has no state of its own: its input traces, `O` and `C` by custkey, are shared with V3. The two traces are described alike in `found_by` (the descriptor names the join's inputs, not its key), so `trace_inventory.py` tells them apart by `occurrence`.
- **Three traces answer only a Nation or Region change** and are left out of size comparisons ([MEASUREMENT.md](MEASUREMENT.md#the-size-comparisons-exclusion)): `R` by `r_regionkey`, `N` by `n_regionkey`, and `SL` by `s_nationkey`; `expected_traces.json` names the term that reads each. Native is compared as if Feldera could declare Nation and Region unchanging.
- **Shared with V3:** Customer by `c_custkey` (V3's and V5's columns) and Orders by `o_custkey`, the inputs of both `O ⋈ C` joins.

### V5, reconstructed

The pipeline is the chain V3 and V10 share. V5's request source on `J⁺` is V3's every-line source ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md#v5-shares-v3s-every-line-source)). Above the sort boundary ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#a-partner-that-can-change-the-stored-w)), in stock DBSP:

| Step | Operator | Traced reads |
| --- | --- | --- |
| `w_s` | `ΔW` re-indexed by `l_suppkey`, V5's columns only | none; its integral is the stored `W` (region `stored_w`) |
| `ΔWS` | join with Supplier on `s_suppkey`, output function keeps `s_nationkey = c_nationkey` | `S⁺ ← ΔW` (Supplier's trace), `W⁻ ← ΔS` (the stored `W`) |
| Nation | `stream_join` with Nation's integral on `s_nationkey` | `N⁺ ← Δ·`; Nation's integral is shared with V10 |
| Region | `stream_join` with Region's integral on `n_regionkey` | `R⁺ ← Δ·` |

- **State above the boundary** is Supplier's trace, the stored `W`, and the integrals of Nation (shared with V10) and Region. In the driver's class names: `integrate` ×2 (Nation, Region), `shard_accumulate_trace` ×1 (Supplier), and `stored_w` ×1.
- **One trace of `w_s`.** The join with Supplier integrates the same stream, and DBSP's trace cache reuses the stored `W`; `the_graph_holds_one_trace_of_w_s` asserts it.
- **The guard** covers Nation and Region, not Supplier ([col-ivm/CLAUDE.md](CLAUDE.md#the-view-set)). `W⁻ ⋈ ΔS` never fires under RF1 and RF2.

## V18, native and reconstructed

`V18` is Q18's view, one row for each order: `(c_custkey, c_name, o_orderkey, o_orderdate, o_totalprice, sum_quantity, order_quantity)` (measurement version 32, `q3.sql`; the residual query's `> 300` and top 100 are not in the view). It is a consumer of the chain and the second view over the per-order aggregate.

### V18, native

Calcite plans two aggregates over Lineitem, one for the `IN` subquery's group (`Q = Σ l_quantity` by `l_orderkey`) and one for the view's `GROUP BY` (the sum is equal to `Q`'s, so each is a copy of the other), and joins them with `L ⋈ (O ⋈ C)`. Each join is `Δa ⋈ b⁺ + a⁻ ⋈ Δb`:

| Operator | Key | Traced reads |
| --- | --- | --- |
| `Q = aggregate_linear(L)` | `l_orderkey` | its input integral, and its output integral before the step |
| `LO = L ⋈ O` | `o_orderkey` | `O⁺ ← ΔL` (Orders by `o_orderkey`, shared with V12, V4 and V10), `L⁻ ← ΔO` (Lineitem by `l_orderkey`, shared with V3) |
| `LOC = C ⋈ LO` | `c_custkey` | `C⁺ ← ΔLO` (Customer by `c_custkey`, shared with V3 and V5), `LO⁻ ← ΔC` |
| `V18 = Q ⋈ LOC` | `o_orderkey` | `LOC⁺ ← ΔQ`, `Q⁻ ← ΔLOC` |
| `Σ` over `V18`'s join output | the view's six columns | its input integral, and its output integral before the step |

- **Seven new traces** (`expected_traces.json`): `Q`'s input integral (`v18_aggregate_input`, key-only rows) and output (`v18_q`), `LO` (`v18_lo`, keyed by `o_custkey`) and `LOC` (`v18_loc`, keyed by `o_orderkey`), the outer aggregate's input (`v18_sum_input`) and output (`v18_sum_output`), and the view's integral. The aggregates' input integrals are key-only (value level 0), as `V4`'s is.
- **Six traces widen.** Customer by `c_custkey` gains `c_name` (so do `V3`'s and `V5`'s `J`, which carry it), Lineitem by `l_orderkey` gains `l_quantity`, and Orders by `o_orderkey` gains `o_totalprice` (so does `V10`'s `LO`). Widening changes their size, not their row counts.
- **Nothing is excluded from size comparisons:** every V18 trace is read by a term of a table that can change.

### V18, reconstructed

The pipeline is the chain `J = O ⋈ C` that V3, V10 and V5 share, with `J⁺` asked for the order of every line of `ΔL` (V18's row in `q3::LINE_CONSUMERS` names the every-line source; [view-sharing.md](../../../docs/design/merged-index/view-sharing.md#v18-shares-the-every-line-source)). Above it, in the same trie pipeline region:

| Step | Operator | Reads from the index |
| --- | --- | --- |
| `ΔQ` | `aggregate_linear` over `ΔL` re-keyed by order, with every line's `(quantity, 1, 1)` ([the aggregate's input](#the-per-order-aggregate-reconstructed-v4-and-v18)), one sum projected into both columns | `S⁺` (the input integral, after) and `Q⁻` (the output integral, before) |
| `V18 = J ⋈ Q` | `ΔQ ⋈ J⁺ + Q⁻ ⋈ ΔJ` | `J⁺` (the chain's), `Q⁻` |

- **No stored state of its own.** `Q` has no trace: its two integrals are the readers `S⁺` and `Q⁻`, and `J` is the chain's. The view's own integral is the materialized output, as in every view.
- **One sum, not two.** The reconstructed circuit computes one sum per order and the row function writes it into both `sum_quantity` and `order_quantity`; native computes the two. Each mode runs its own plan ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md)).
- **Readers** ([merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q18-readers-srcq18rs-srcq18)): `S⁺` (`After`, an `AggregateInput` over key-only rows weighed `(sum, count, count)`) and `Q⁻` (`Before`, a `JoinPartner`; also requested at the orders of `ΔJ`, since `J`'s change moves rows of the view), both at depth 2, built by the hook. `S⁺` has no request filter ([why](#the-per-order-aggregate-reconstructed-v4-and-v18)).

## V7 and V8, native and reconstructed

`V7` is Q7's view, the lines shipped in 1995 and 1996 with their supplier's and customer's nations, and `V8` is Q8's view, the lines of orders placed in 1995 and 1996 with their part's type, the customer's region and the supplier's nation (measurement version 34, `q3.sql`). Q7's nation pair and Q8's region, part type and supplier nation use substitution parameters, so they move to the residual query with the grouping; each view keeps only the date range (decided 2026-12-21, [DECISIONS.md](DECISIONS.md#2026-12-21-q7-and-q8-are-the-seventh-and-eighth-views)). Both are chain consumers with Supplier above the boundary; V8 also has Part.

### V7 and V8, native

Calcite plans bushy trees. `V7 = (N ⋈ S) ⋈ ((σ_shipdate(L) ⋈ O) ⋈ (N ⋈ C))` and `V8 = ((σ_orderdate(O) ⋈ C) ⋈ (R ⋈ N)) ⋈ ((L ⋈ P) ⋈ (N ⋈ S))`. Each join is `Δa ⋈ b⁺ + a⁻ ⋈ Δb`, so each side of every join keeps a trace of its input:

| View | Joins, innermost first | Traces the view adds |
| --- | --- | --- |
| `V7` | `LO = σ_shipdate(L) ⋈ O`, `NC = N ⋈ C`, `LONC = LO ⋈ NC`, `NS = N ⋈ S`, `V7 = NS ⋈ LONC` | `σ(L)` by `l_orderkey`, `LO` by `o_custkey`, `NC` by `c_custkey`, `LONC` by `l_suppkey`, `NS` by `s_suppkey`; Supplier by `s_nationkey` and Customer by `c_nationkey` for a Nation change |
| `V8` | `OC = σ_orderdate(O) ⋈ C`, `RN = R ⋈ N`, `OCRN = OC ⋈ RN`, `LP = L ⋈ P`, `NS = N ⋈ S`, `LPNS = LP ⋈ NS`, `V8 = OCRN ⋈ LPNS` | `σ(O)` by `o_custkey`, `OC` by `c_nationkey`, `LP` by `l_suppkey`, `OCRN`, `LPNS`, Lineitem by `l_partkey`, Part by `p_partkey` |

- **V7 and V8 share two traces:** `NS = N ⋈ S` and Supplier by `s_nationkey`; V8 also shares `R`, `N` by `n_regionkey` and `RN` with V5. The names, keys and reading terms of every trace are in `expected_traces.json`.
- **Measured sizes** (SF 0.01, Mac, [the fifth run](MEASUREMENT_ARCHIVE.md#the-mac-view-check)): V7 adds seven traces, about 0.007 GB, and V8 eight, about 0.024 GB (largest: `LP ⋈ NS` 0.009 GB, `LP` 0.007 GB, Lineitem by `l_partkey` 0.005 GB).

### V7 and V8, reconstructed

The pipeline is the chain. V7's request source on `J⁺` is its own, with σ on `l_shipdate` (`q7::ShippedLines`); V8 names the every-line source, because its σ tests the order's date, which no line source sees, so the circuit applies it to `ΔW` above the chain ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md#the-line-gate-is-the-or-of-the-predicates)). Above the sort boundary ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#the-boundary-join)), in stock DBSP except for the boundary join:

| Step | Operator | Traced reads |
| --- | --- | --- |
| `W_s` | `ΔW` re-indexed by `l_suppkey`, the union of V5's, V7's and V8's columns | none; its integral is the one stored `W` (region `stored_w`), shared by the three views |
| V7: Supplier | `σ_shipdate(ΔW) ⋈ S⁺` and the shared `W_s⁻ ⋈ ΔS`, filtered for V7 | `S⁺`, `W_s⁻` |
| V7: Nations | `stream_join` with Nation's integral on the customer's nation, then the supplier's | `N⁺` |
| V8: Supplier | the same join with σ on `o_orderdate`, output re-indexed by `l_partkey` (`W_p`) | `S⁺`, `W_s⁻` |
| V8: Part | `W_p ⋈ P⁺ + W_p⁻ ⋈ ΔP`, with Part's own trace | `P⁺`, `W_p⁻` (V8's second `stored_w` region) |
| V8: Nations, Region | `stream_join` with the integrals of Nation (twice) and Region | `N⁺`, `R⁺` |

- **Supplier first.** V8 joins Supplier before Part so that it shares `W_s` with V5 and V7; Part's join then filters nothing more.
- **State above the boundary** is Supplier's and Part's traces, `W_s` and `W_p` (two `stored_w` regions), and the integrals of Nation and Region. At SF 0.01 the reconstructed run has `W_s` in 5 files (0.007 GB, 60,175 value rows), `W_p` in 2 files (0.002 GB, 18,043 value rows) and Part's trace of 2,000 rows (under 0.001 GB). The row counts of a trace of several files are lower bounds ([DECISIONS.md](DECISIONS.md#2026-12-19-trace-counts-assume-values-may-repeat)).
- **The guard** covers Nation and Region only. Supplier and Part load in their own batches after the customers and may change at any time; RF1 and RF2 change neither, so `W⁻ ⋈ ΔS` and `W_p⁻ ⋈ ΔP` never fire in measurement, and `general_fixtures` and `random_change` exercise them.

## V22, native and reconstructed

`V22` is Q22's view, the customers with no order: `(c_custkey, c_phone, c_acctbal)` (measurement version 35, `q3.sql`; the country-code filter and the average balance have substitution parameters and are the residual query's, [DECISIONS.md](DECISIONS.md#2026-12-21-q22-is-the-ninth-view)). It is the first `NOT EXISTS`, the first aggregate at customer depth, and the first view that reads no Lineitem.

### V22, native

Calcite plans the `NOT EXISTS` as an aggregate over Orders, then a left join from Customer:

```text
D   = Orders.map_index(o_custkey → true).aggregate(MIN)        -- custkey → Some(true), one row per customer with an order
V22 = left_join_flatmap_balanced(Customer.map_index(c_custkey → (c_phone, c_acctbal)), D)
                                                               -- the row function keeps the rows padded with NULL
```

The aggregate is DBSP's general `aggregate` (`AggregateIncremental`, then `Upsert`), not `aggregate_linear`, and the join is a left join (`dyn_left_join_balanced`: the two `JoinTrace` operators of an inner join, the first saturated over `D`'s trace, and `D`'s delta saturated by `dyn_saturate`). Each operator's reads:

| Operator | Input (delta) | Trace read: relation, state, read at |
| --- | --- | --- |
| `AggregateIncremental` | `ΔO` keyed `custkey → true` | input integral of `O` by custkey (weight = order count), after, at the customers of `ΔO` |
| `Upsert` | the upserts | output integral `D`, before, at the upserted keys |
| left join, term 1 (saturated) | `ΔC` | `D`, after (a missing key reads as `None`), at the customers of `ΔC` |
| left join, term 2 | `ΔD`, saturated | `C`, before, at the customers of `ΔD` |

`map_index` drops `o_orderkey`, so every order of a customer is the same row `(custkey, true)` and the input integral holds one row per customer, weighed by its order count; `MIN` over that constant reads one row per customer, as a count would. The saturation's reads of `D` count as partner reads ([decided 2026-12-21](../../../docs/design/merged-index/decisions.md#2026-12-21-a-left-joins-saturation-reads-count-as-partner-reads)).

### V22, reconstructed

The swap keeps both operators and replaces each trace with a reader. Two choices depart from native's plan (decided 2026-12-21, [DECISIONS.md](DECISIONS.md#2026-12-21-q22-is-the-ninth-view)):

- **A linear `COUNT` instead of `MIN`**, with `D = count > 0`, for reuse of the linear aggregate swap: `per_node::aggregate` at `CustomerLevel` over `ΔO` keyed by customer, each order contributing 1, into `aggregate_linear_postprocess_with_snapshot_readers`. Nothing of the input is stored.
- **The join's other expansion.** `left_join_flatmap_with_snapshot_readers` (`crates/dbsp`) builds native's two `JoinTrace` operators and native's saturation, but reads `ΔC ⋈ D⁻ + C⁺ ⋈ ΔD`, which equals native's `ΔC ⋈ D⁺ + C⁻ ⋈ ΔD` because `C⁺ = C⁻ + ΔC`. So `D` is read only before and `C` only after.

| Step | Operator | Reads from the index |
| --- | --- | --- |
| `ΔD` | `aggregate_linear` over `ΔO` keyed by customer, weight 1 per order | `N⁺` (the input integral, after) and `D⁻` (the output integral, before) |
| `V22 = C ⟕ D`, padded rows | `ΔC ⋈ D⁻ + C⁺ ⋈ ΔD`, with `D⁻` also saturating `ΔD` | `D⁻`, and `C⁺` (shared with the chain) |

- **Three readers, two new** ([merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q22-readers-srcq22rs-srcq22)): `N⁺` (`OrderCountsAfter`, an `AggregateInput` of key-only rows weighed by the order count), `D⁻` (`OrderingCustomersBefore`, a `JoinPartner`; requested at the customers of `ΔO` and of `ΔC`, one reader for `Upsert`, the join and the saturation), both at depth 1 and built by the hook, and `C⁺`, which becomes a shared reader with a source for the chain and one for V22, both driven by `ΔO`.
- **No stored state of its own**, and nothing above the trie pipeline. In RF1 and RF2 `ΔC` is empty, so only the term `C⁺ ⋈ ΔD` fires.

## V13, native and reconstructed

`V13` is Q13's view, every customer with each of its orders, NULL-padded: `(c_custkey, o_orderkey, o_comment)` (measurement version 36, `q3.sql`; Q13's `o_comment NOT LIKE` has substitution parameters and sits on the nullable side, so it moves into the residual count, [DECISIONS.md](DECISIONS.md#2026-12-22-q13-is-the-tenth-view)). It is a left join and nothing else: no aggregate, no `Lineitem`, and no table outside COL.

### V13, native

Calcite plans one left join, from Customer by customer to Orders by customer, with the order's key and comment wrapped in an option:

```text
V13 = left_join_balanced(Customer.map_index(c_custkey → ()),
                         Orders.map_index(o_custkey → Some((o_orderkey, o_comment))))
                                       -- output (c_custkey, Option<o_orderkey>, Option<o_comment>)
```

The join is `dyn_left_join_balanced`: the two `JoinTrace` operators of an inner join, the first saturated over Orders' trace, and `ΔO` saturated by `dyn_saturate`. Each operator's reads:

| Operator | Input (delta) | Trace read: relation, state, read at |
| --- | --- | --- |
| left join, term 1 (saturated) | `ΔC` | `O`, after (a customer with no order reads as `None`), at the customers of `ΔC` |
| left join, term 2 | `ΔO`, saturated | `C`, before, at the customers of `ΔO` |
| the saturation | `ΔO` | `O`, before, at the customers of `ΔO` |

The saturation's reads count as partner reads ([decided 2026-12-21](../../../docs/design/merged-index/decisions.md#2026-12-21-a-left-joins-saturation-reads-count-as-partner-reads)).

### V13, reconstructed

The swap keeps the operator and replaces its traces with readers. Its one departure from native's plan is the join's other expansion (decided 2026-12-22, [DECISIONS.md](DECISIONS.md#2026-12-22-q13-is-the-tenth-view)), V22's choice as well: `left_join_flatmap_with_snapshot_readers` reads `ΔC ⋈ O⁻ + C⁺ ⋈ ΔO`, with `ΔO` saturated against `O⁻`, which equals native's `ΔC ⋈ O⁺ + C⁻ ⋈ ΔO` because `C⁺ = C⁻ + ΔC` and `O⁺ = O⁻ + ΔO`. So `O` is read only before and `C` only after, and they are the two readers that the chain's `J = O ⋈ C` already builds.

| Step | Operator | Reads from the index |
| --- | --- | --- |
| `V13 = C ⟕ O`, term 1 | `ΔC ⋈ O⁻` | `O⁻` at the customers of `ΔC` (source `q13::CustomerDriving`) |
| term 2 | `C⁺ ⋈ ΔO` | `C⁺` at the customers of `ΔO` (source `q13::OrderDriving`) |
| the saturation of `ΔO` | `ΔO` against `O⁻` | `O⁻` at the customers of `ΔO` (source `q13::OrderDriving`) |

- **No reader of its own**: three sources on the two shared readers, `O⁻` (the chain's own until V13 shared it) and `C⁺`, with the `Some` wrap that the left join needs ([merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q13s-view-srcq13rs-srcq13)).
- **No stored state of its own**, and nothing above the trie pipeline. In RF1 and RF2 `ΔC` is empty, so only the saturation and term 2 fire.

## V21, native and reconstructed

`V21` is Q21's view: the late lines of fulfilled orders whose supplier is the only late one of an order that has another supplier, `(o_custkey, o_orderkey, l_linenumber, s_name, n_name)` (measurement version 37, `q3.sql`; [DECISIONS.md](DECISIONS.md#2026-12-22-q21-is-the-eleventh-view)). It is the first view with an `EXISTS` and a `NOT EXISTS` together.

### V21, native

Calcite decorrelates both subqueries by the pairs `(order, supplier)` of the main join and plans, with `NS = Nation ⋈ Supplier`, `LO = σ_late(L) ⋈ σ_F(O)`, and `W = NS ⋈ LO`:

```text
P   = distinct(π_(order, supplier)(W))
E   = aggregate_linear(P ⋈_order L, supplier ≠)          -- the EXISTS: lines of other suppliers
WE  = E ⋈ W
P'  = distinct(π_(order, supplier)(WE))
A   = aggregate(MIN true)(P' ⋈_order σ_late(L), supplier ≠)   -- the NOT EXISTS: late lines of others
V21 = WE ⟕ A, keeping the rows that the join pads with NULL
```

The totals of the traces that this adds to native's worked transaction are the last row of `OPERATOR_TALLY` (observed, not itemized by operator).

### V21, reconstructed

The swap keeps every operator and replaces each trace with a reader, with three departures from native's plan, each decided on 2026-12-22 ([DECISIONS.md](DECISIONS.md#2026-12-22-q21-is-the-eleventh-view)): the subqueries run below Supplier and Nation, `MIN` becomes a linear count, and one aggregate has the tuple total `(n_other, late_other)`, so the second aggregate and the left join disappear (an inner join and a filter on the total).

```text
LO   = σ_late(L) ⋈ σ_F(O)                           -- ΔLO = ΔL_late ⋈ O_F⁺ + L_late⁻ ⋈ ΔO_F
P    = distinct(π_pair(LO))                         -- reads LO⁻ at the pairs of ΔLO
PL   = P ⋈_order L  (supplier ≠)                    -- ΔPL = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP
EA   = aggregate_linear(PL), total (n_other, late_other)   -- reads N⁺ and D⁻
V21ₚ = σ_(n_other > 0 ∧ late_other = 0)(EA ⋈ LO)    -- ΔV21ₚ = ΔEA ⋈ LO⁺ + EA⁻ ⋈ ΔLO; reads D⁻ and LO⁺
```

| Step | Operator | Reads from the index |
| --- | --- | --- |
| `LO` | `join_index_with_snapshot_readers` | `O⁺` (shared, source `LateLines`) and `L⁻` (shared, sources `LateLines` and `OrdersDriving`) |
| `P` | `distinct_with_snapshot_reader` | `LO⁻` at the pairs of `ΔLO` |
| `PL` | `join_index_with_snapshot_readers` | `P⁺` at the orders of `ΔL`, and `L⁻` at those of `ΔP` |
| `EA` | `aggregate_linear_postprocess_with_snapshot_readers` | `N⁺` at the pairs of `ΔPL` and `D⁻` at its groups |
| `V21ₚ` | `join_index_with_snapshot_readers` | `LO⁺` and `D⁻` at the pairs of `ΔEA` and of `ΔLO` |

Above the sort boundary the rows `(l_suppkey; custkey, orderkey, linenumber)` have their own stored `W` (a third `stored_w` region, [pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md)), joined with Supplier (`ΔW ⋈ S⁺ + W⁻ ⋈ ΔS`; the trace of Supplier is the one V5, V7 and V8 use) and then with Nation's integral by index nested loop.

- **Five readers of its own**, all built by the hook and at depth 2: `LO⁻` (`ZSetInput`), `P⁺` (`JoinPartner`, requested from `ΔL`), `N⁺` (`AggregateInput`), `D⁻` and `LO⁺` (`JoinPartner`s). A pair is not a trie node, but every request is an order and every row sorts under its order's prefix ([merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q21s-view-srcq21rs-srcq21)).
- **Stored state of its own**: its `W`, above the pipeline; nothing inside it.
