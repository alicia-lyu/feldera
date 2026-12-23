# Building a second merged index

This guide is the starting point for a second merged index, MI_P (Part > Partsupp > Lineitem), and
the IVM programs it serves. It says what exists, what Q3 built by hand, and what is still open. It
decides nothing new; the open questions at the end belong to the user and the collaborator.

The served programs come from Chapter 4's appendix of the thesis
(`key-trie-merged-index-order.tex` in the sibling repository `merged_index_vldb2026_slides`, input
file `docs/key-trie-tpch-ivm.tex`, section "the served programs, one by one"). On MI_P they are Q2,
Q9, Q14, Q16, Q17, Q19, and Q20.

## Read first

| Tier | File | Why |
| --- | --- | --- |
| Research-wide | [root `CLAUDE.md`](../../../CLAUDE.md) | One worker, fair mechanism, report only what was measured, terms, the two decision logs |
| Any index and experiment | [`experiments/CLAUDE.md`](../../../sql-to-dbsp-compiler/experiments/CLAUDE.md) | One runtime, transaction order, net delta, general deltas, accounting, placement, images, regeneration |
| Design | [general-definition.md](general-definition.md), [shared-traversal.md](shared-traversal.md), [reconstruction.md](reconstruction.md) | The spec language, the scan and the readers, how partner reads replace traces |
| Decisions | [decisions.md](decisions.md) | Generic decisions that bind MI_P too |

The Q3 directories (`merged-index-col/`, `col-ivm/`) are worked examples, not rules.

## What exists and is generic

Reuse these unchanged.

| Piece | Where | Notes |
| --- | --- | --- |
| `.mi` spec parser, `MergedIndexValidator`, Rust emitter | [`SQL-compiler/CLAUDE.md`](../../../sql-to-dbsp-compiler/SQL-compiler/CLAUDE.md) | A trie has exactly one root domain; MI_P's is `partkey` |
| Key trie, encoders, folded keys, `prefix_successor`, batches | [`merged_index/CLAUDE.md`](../../../crates/dbsp/src/trace/merged_index/CLAUDE.md) | Schema-independent; layout in [storage-layout.md](storage-layout.md) |
| `RunMerge`, `ScanSession`, `Pass` | same | One scan of the touched groups of `Old` per transaction |
| Generic readers: `ReaderDefinition`, `SharedReader`, `capture`, `route`, `RowBuilder`, sealing | same | One reader per partner read, shared across views by [view-sharing.md](view-sharing.md#which-reads-share-a-reader) |
| Supplied-snapshot join, several circuits in one runtime, `RunReads`, read owners, `BlockExpansions` | [`crates/dbsp/CLAUDE.md`](../../../crates/dbsp/CLAUDE.md) | The join reads a reader's batch instead of its own trace |

## What Q3 built by hand

MI_P needs its own versions of these. Use Q3's as models.

| Q3 piece | Where | What it does |
| --- | --- | --- |
| `col.mi`, `generate.sh`, `src/generated.rs` | [`merged-index-col/CLAUDE.md`](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md) | The index definition, generated and committed |
| `ColTransaction`, `ColQuery`, `ColViews`; the Q3, Q12, Q4, Q10 and Q18 readers | same | COL's one scan, to which each query contributes its readers. Q3's four partner reads are `C⁺`, `O⁻`, `J⁺`, `L⁻`; Q12's two have no hook; Q4's three (`N⁺`, `D⁻`, `O⁺`) serve an aggregate and a join, with a hook that closes each order; Q10's four are Q3's chain with Q10's columns and a line predicate, and its output goes above a sort boundary to Nation; Q18's two (`S⁺`, `Q⁻`) serve the per-order aggregate that Q4 shares (`per_node`), with the sum as the aggregate's total, and read the chain's `J⁺`; Q5's view has no readers of its own, since it is the chain's third consumer (`q3::LINE_CONSUMERS`: V3 and V5 share the every-line source on `J⁺`), and above the boundary it has a stored `W`, Supplier, Nation and Region. Q3's routing hook computes `J` and `ΔJ`, since generic `route` has no notion of a join; the before and after state of a reader is generic since 2026-12-04 (`ReaderDefinition::STATE`), so an after reader needs no hook. [deferred.md](deferred.md) ("Generic readers") plans to replace what remains of the hook with declared join readers |
| `q3-trie-view-circuit` | [`col-ivm/CLAUDE.md`](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md) | The hand-written view circuit, with `TrieInputs` input handles |
| `ManualIndex`, `reconstruction::prepare`, `OrphanLines` | same | Index upkeep on an auxiliary thread; completing `Dlt` with the before and after owners of each change; the side store for rows that have no owner |
| `base.sql`, `q3.sql`, `verify.sh`, `measure.py` | same | The base and native view circuits, the transcript comparison, and R5 measurement |

## Reading the appendix's reads

Each join of a served program has two delta terms, `ΔR ⋈ S⁺` and `R⁻ ⋈ ΔS`. The appendix gives
each partner read a kind:

- **Path:** a read at the entity's own node; one entry per requested key. Q3's `C⁺` and `J⁺` are
  path reads.
- **Range:** a read of every entry below a node of the trie. Q3's `O⁻` and `L⁻` are range reads.
- **Trace:** DBSP's own integrated copy of the rows. The rows are outside the index, or the
  operator's key is not a node of the trie.

Path and range reads are what the generic readers serve: a reader's requests are folded-key
prefixes of its driving delta at its request depth (`ReaderDefinition::REQUEST_DEPTH`). A trace
read is a native DBSP trace.

The MI_P rows of the appendix, transcribed with no new claims:

| Query | View's tables | Index reads (key, kind) | Traces |
| --- | --- | --- | --- |
| Q2 | P, PS, S, N, R | `PS ⋈ P` at `partkey`: `P⁺` path, `PS⁻` range | S, N, R (the three later joins) |
| Q9 | P, PS, L, O, S, N | `L ⋈ PS` at (`partkey`, `suppkey`): `PS⁺` path, `L⁻` range; `⋈ P` at `partkey`: `P⁺` path, `J₁⁻` range | O, S, N |
| Q14 | P, L | `L ⋈ P` at `partkey`: `P⁺` path, `L⁻` range | none |
| Q16 | P, PS, S | `PS ⋈ P` at `partkey`: `P⁺` path, `PS⁻` range | the antijoin with S; the grouping on `brand`, `type`, `size` |
| Q17 | P, L | `L ⋈ P` at `partkey`: `P⁺` path, `L⁻` range; the average `A = γ(L)` per `partkey` reads `L⁻` as a range, and so does the join with `A` | none |
| Q19 | P, L | `L ⋈ P` at `partkey`: `P⁺` path, `L⁻` range | none |
| Q20 | P, PS | `PS ⋈ P` at `partkey`: `P⁺` path, `PS⁻` range | none |

Q14, Q19, and Q20 have one join each, so they are the smallest. All seven are
built (`merged-index-p/`, `q14-ivm-baseline/`). TPC-H's refreshes change only Orders and Lineitem, so they
never change Q2's, Q16's, or Q20's view. Q9's view joins `PS ⋈ P` first, then `L`, where the table
lists `L ⋈ PS` first ([decisions.md](decisions.md#2026-12-20-q9-is-the-seventh-view-over-mi_p)). Q11 has no view; the appendix
serves it with a separate index on Partsupp.

## Steps, as COL was built

1. Write the spec (for example `mi_p.mi`). Validate it with the compiler, and generate and commit
   its module ("Regenerate an index module" in [`experiments/CLAUDE.md`](../../../sql-to-dbsp-compiler/experiments/CLAUDE.md)).
   `testing::check_against_trie` ties the generated fold constants to the trie.
2. Add storage tests like COL's, building file runs on purpose.
3. Define one `ReaderDefinition` per path or range read, plus a hook wherever rows are combined
   rather than copied (as Q3's `J`). Wrap them in a per-program state like `ColViews`
   (`collect`, `finish`).
4. Write the view circuit, keeping DBSP's operators. Only the partner reads come from the index
   (decision of 2026-11-11).
5. Write the driver: the base circuit, the native view circuit generated from SQL, the index
   upkeep, completing `Dlt` (owners and a side store), and the transcript comparison of the two
   modes. Then do measurement, under the rules of the experiments tier.

## Adding a query to an existing index

A second query on an index that already exists (Q12 on COL, Q19 on MI_P) changes shared code, so it goes in this order. COL did it on 2026-12-03, when it widened to eleven queries ([decisions.md](decisions.md#2026-12-03-col-owns-its-schema-the-union-of-its-eleven-queries-columns)).

1. **Derive the query's columns.** Read its view (`qNN_view.sql` in `merged_index_vldb2026_slides/figures/feldera/tpch-views/`): every column it selects, filters on, or joins on, including the join columns to an index outside this one. [col-columns.md](col-columns.md) shows the derivation for COL.
2. **Widen the schema and the spec.** Add the missing columns to the index's own `schema.sql` and to the placement's payload list in the `.mi` spec, in schema order. A column that is a trie key needs no payload entry.
3. **Regenerate.** Rebuild the compiler JAR if the emitter changed, run the index's `generate.sh`, and commit `src/generated.rs` ("Regenerate an index module" in [`experiments/CLAUDE.md`](../../../sql-to-dbsp-compiler/experiments/CLAUDE.md)).
4. **Re-pin the stored bytes.** Widening changes every payload's bytes. Fix the struct literals in the index crate's tests (a `placeholder::*()` helper with `..` fills the columns a test does not care about), rewrite the golden-bytes test with one recognizable value per field, and re-measure the layout pins. Say in the commit why the bytes changed.
5. **Widen the earlier queries' base circuits.** Every query on the index keeps its base tables equal to the index's `schema.sql`, with real values, so both modes store the same columns (Q3 enforces it with a test). Its `verify.sh` must still pass byte for byte. `placeholder` is for tests only.
6. **Reuse the shared pieces.** COL's owner derivation (`merged_index_col::owners::prepare`, `OrphanLines`, `lines_below`) is typed on COL's rows, so a new COL query converts its net delta into `NetDelta` and calls it; it does not copy it. An index whose paths are each row's own columns needs none (MI_P).
7. **Rebuild the images.** The image digest covers the spec, the schema, and the index crate, so every image of an earlier query on this index is invalid. Bump the affected driver's measurement version if its rules ask for one. Say what changed in the image sources and whether it changes stored bytes in both modes (then it is not orthogonal to size and I/O measurements), and that results from before the change are pilots on the narrow payload.
8. **Record the decision** in [decisions.md](decisions.md), with the columns added and which queries' bytes changed.

## Adding a view to an existing index

A further view over an index that already serves one (Q12 and Q4 beside Q3 on COL) shares the scan, the publication, and the view transaction, and adds only what is its own. It is a new query on the index, so first follow "Adding a query to an existing index" if the view needs columns the index lacks. Q12 is the worked example ([decision of 2026-12-04](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-04-q12-is-a-second-view-in-q3s-program-structure-fixed-2026-12-07); code in [`q12.rs`](../../../sql-to-dbsp-compiler/experiments/merged-index-col/src/q12.rs)).

### Workflow

How V12 and V4 were added, with the user's feedback from those sessions (2026-12-07 and 2026-12-08). The steps after this list are the mechanics.

1. **Start from the workbook's view, and review it with the user before adopting it.** Each served query's view and its partner reads are in the TPC-H workbook (`merged_index_vldb2026_slides/docs/key-trie-tpch-workbook.tex`; one section per query in `key-trie-tpch-entries.tex`, the SQL in `qNN_view.sql`). Read the section closely, compare its view, delta terms, and partner reads with the native plan (step 2), and bring the differences to the user. Q4 shows why: the workbook writes `O ⋉ L` with two partner reads, and `V4` was built from the native plan with three; that gap is still open ([DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-07-q4-is-the-third-view-in-the-program)).
2. **Check the facts while planning, not in a later step.** Compile the view's native plan (`generate.sh` into a scratch directory) and read it before writing the design. `V4`'s `EXISTS` compiled to an aggregate, not a `distinct`, which changed the design. List each DBSP operator's traced reads: the relation, the state (before or after), and what drives the read. Then derive the reconstructed plan, which need not be native's: the trie's joins form a pipeline at the leaves, and a view that reads tables outside the index splits there at a sort boundary, with stock DBSP above it ([pipeline-boundary.md](pipeline-boundary.md); `V10`'s native plan is bushy, its reconstructed plan left-deep).
3. **Reconstruct by component swap.** Keep DBSP's operator, and give each traced read a `with_snapshot_reader` with an empty placeholder trace, as the join does. Write no new algorithm.
4. **One reader per traced read, shared where reads match.** Two reads share a reader when they agree on the index, the partner stream, the state, and the request depth, within a view (`V4`'s `D⁻` serves the upsert and the join) or across views (V12's and V4's `O⁺`); each consumer adds a request source ([view-sharing.md](view-sharing.md#which-reads-share-a-reader)). Never fold two relations into one reader: the native structure stays ([decisions.md](decisions.md#2026-12-08-the-native-structure-stays)).
5. **Name each reader by relation and state** (`N⁺`, `D⁻`, `O⁺`), and say what drives its requests: a join partner, an aggregate's groups, or a superset that the scan can know (`V4`'s `O⁺` is requested by the orders of `σ(ΔL)`).
6. **Shape the plan in three parts after the algorithm.** The algorithm comes first: the native plan, its reconstruction, the readers, and the correctness cases. Then:

   - **What mirrors existing views**, touchpoint by touchpoint: the base path, readers, join, native SQL, and driver. Take each piece from whichever view already has it (V3, V12, V4, or MI_P's Q14). `V4` took its join and driver from V12, and its hook-built readers from V3's `J⁺`.
   - **What differs**, each difference generalized rather than special-cased: a DBSP component swap, a new hook shape, a rename.
   - **Supporting work:** tests, fixtures, the measurement version, docs.

   Then the order of work and the verification.
7. **Write the derivation with its correctness cases**, and make each case a fixture (for `V4`: first late line, last removed, a line that is not late, a flip, an order deleted, moved, or arriving for orphan lines).
8. **Rename what the new view outgrows.** `Q3State` became `ColViews` when it held every view. Names the plan keeps, such as `q3.sql` and the program names, stay.
9. **Land it as one change.** Work in the order DBSP operator, generalization, the query's readers and hook, then circuit, driver, and docs; in one worktree, one build at a time. Squash onto `main` once `verify.sh` passes and the earlier views' transcript fields are unchanged, and `view_check.sh` has passed on the Mac (decided 2026-12-14, [decisions.md](decisions.md#2026-12-14-every-new-view-gets-a-small-scale-image-check)): it runs dbgen at scale factor 0.01 through a verified run, the images, a pilot, per-trace sizes and the trace inventory, in about 30 s with warm builds and about 26 min with cold release builds (the first run of `V10`, [col-ivm/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md#the-mac-view-check)). Run it after `verify.sh`, before squashing. List the choices the plan did not settle for the user. Record the decisions (`col-ivm/DECISIONS.md` for the view, [decisions.md](decisions.md) for generic rules), bump the measurement version with the image rebuild in `LINUX-HANDOFF.md` (step 10), and clean the worktree's build output.
10. **Sweep the handoff for the new version.** The Linux agent runs from `LINUX-HANDOFF.md`, so a stale line there costs a host's time. V4 updated the top of the file and left the old view list and version further down (Linux agent's feedback of 2026-12-09).

    - **Grep, then fix every hit.** Search `LINUX-HANDOFF.md`, `MEASUREMENT.md` and `linux/` for the previous view and version (`grep -n 'V12\|27'` for V4). Fix the image set names in the commands, the version gate in the pass criterion, the view lists, and what "Report back" says `views_ms` covers.
    - **Name the new readers and filtering sources in `check_manifest.py`,** whose module docstring is the one home of the pass rules (`FILTERING_SOURCES`, `REQUESTING_READERS`): a filtering source must show `entries_filtered` above 0, and a reader that takes requests must have some. `LINUX-HANDOFF.md` cites the docstring and does not restate the rules.
    - **Say "unmeasured" for every estimate the change can move:** image time and size, input preparation, load time. The Linux agent records the measured number; a stale estimate misleads (the uuid input preparation took 15 min against a documented 100 s).
    - **Pin the transcript hashes.** Record the SHA-256 and entry count of the RF1/RF2 and general transcripts in the version's entry of `col-ivm/CLAUDE.md`, so the next host compares them in one line.
11. **Account for the view's state in both modes when reporting it.** Both points below were corrected in a report on 2026-12-10:

    - **Count every native trace the view adds,** aggregates' and intermediate results' traces included, not only its join indexes. `V4` shares `Orders`' index with `V12` but adds two traces of 13.75 M rows (0.5 GB). Read them from an image's checkpoint, not from the plan: `view_check.sh` does it at small scale, and its inventory (`expected_traces.json`) fails on a trace that the file does not list.
    - **A size comparison states what each side holds.** COL's payloads carry every served query's columns; native's view circuit holds only the measured views'. Say so beside any comparison of the two ([MEASUREMENT_ARCHIVE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT_ARCHIVE.md#disk-space-at-version-28)).

### Mechanics

1. **One read per delta term.** For `ΔV = ΔR ⋈ S⁺ + R⁻ ⋈ ΔS`, a reader of `S` after the transaction (`STATE = After`, driven by `ΔR`) and a reader of `R` before it (`STATE = Before`, driven by `ΔS`). `ΔR` and `ΔS` are `Dlt`'s rows of the two streams. A read that matches an existing reader is a new source on it, not a new reader. A view that joins no derived rows needs no hook: its `ColQuery::steps` takes no step, and the scan routes its readers.
2. **A `ColQuery` in the one scan.** A view adds its own `ColQuery`: it holds the readers that nobody else shares and the hook (`ColQuery::steps`), and it is built in `ColViews::collect` only if its view is in the set. A read that an existing shared reader serves is a source that the query registers on `SharedReaders` when it is built; a new shared read adds a field there. `ColViews::collect` scans every query together, so a position's payloads of `Old` are decoded once for all keepers (`Position::decoded`), and the sealed readers join the state's `CollectedReaders`.
3. **A predicate without a substitution parameter** ([decisions.md](decisions.md#2026-12-04-a-predicate-without-a-substitution-parameter-stays-in-the-maintained-view)) goes in the circuit, below the join, for both inputs. It also goes in the view's source on the driving-side reader, as its `requests_row` ([the request filter](shared-traversal.md#the-request-filter)), so the view requests no partner for a row the predicate drops, and the source counts what it dropped (`sources` in the report). A view whose aggregate takes every line has no such predicate (Q18's `S⁺`: `SUM` covers every line, and its `> 300` is a `HAVING` on the sum with a substitution parameter, so it is the residual query's). The partner side cannot be gated: the predicate tests columns that sit undecoded in `Old`.
4. **The circuit.** One more join on the view circuit's input handles (`TrieInputs` gains the view's driving deltas), registered in the catalog beside the other views.
5. **Native.** One more `CREATE MATERIALIZED VIEW` in the native view circuit's SQL. Its tables widen to the union of the views' columns, not to all of the index's. Regenerate with `generate.sh`.
6. **The driver.** A row type (`Q3Row`, `Q12Row`) and a reference evaluator per view. The checks, `republish`, and the transcripts name each view; a transcript entry is one object per view.
7. **A non-join operator reads the index too** (Q4 is the example, [decisions.md](decisions.md#2026-12-08-the-index-supplies-the-state-of-the-exists-operator)). A view whose plan has an aggregate or an `EXISTS` keeps DBSP's operators, and the readers supply their traces' state: for `aggregate_linear`, `dyn_aggregate_linear_with_snapshot_readers` takes a reader of the input integral after the step and one of the output integral before it ([crates/dbsp/CLAUDE.md](../../../crates/dbsp/CLAUDE.md#aggregate-with-supplied-snapshot-readers)). The readers are built by the hook (`PARTNER_STREAM = None`), because the state is a function of an entry's children, known only after its last child: the hook opens the parent at its position, counts at each child, and closes it at the next parent, the next group, or `ColQuery::finish`. The readers follow workflow steps 2 to 5; `V4`'s are in `CIRCUIT.md`'s [V4 section](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md#v4-native). A second aggregate over the same keys reuses the per-order aggregate (`merged_index_col::per_node`: Q18's `SUM` is the example, decided 2026-12-18): supply the line filter, the contribution, the total (the aggregate's input weight) and the output value, and name the reader class of each reader, `AggregateInput<A>` for the input integral ([reader-classes.md](reader-classes.md)). A reader whose batch is native's own is built through the class, not a bespoke batch. The aggregate's input is a per-transaction stream of `(order, contribution)` made from `ΔL` and never stored; the readers hold the aggregate's integrals ([CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md#v18-reconstructed)).
8. **Measurement.** The views run in one transaction, so the view phase is one figure (`views_ms`). The per-reader counters (DBSP's `ReaderCounts`; the report gives `requests`, `keys_kept` and `values_taken`) are reported once per reader under the views it serves; only `sources` splits, by consumer source, with each source's `requests` and `entries_filtered` ([view-sharing.md](view-sharing.md#counters)). Bump the measurement version, say what changed in the image sources, and note that results of earlier versions do not compare directly. Each view joins the one transaction, so `views_ms` grows with every query and no single view's cost can be read from it. One view's cost is the full set against the set without it, from a build-time view set (item 10, [decided 2026-12-14](decisions.md#2026-12-14-one-views-cost-comes-from-a-build-time-view-set)).
9. **Tables outside the index** (decided 2026-12-09 and 2026-12-14, [pipeline-boundary.md](pipeline-boundary.md); `V10` is the first, and `V5` the first with a stored `W`). The scan session maintains the view's trie pipeline `W` and emits `ΔW` in trie order; `ΔW` is re-indexed on the off-trie key, and every operator and trace above that boundary is DBSP's own. No off-trie join enters the pipeline, and no hook looks rows up in a separate index. `W` is stored only when an off-trie partner can change: the stored `W` is the stock join's integral of the re-indexed `ΔW`, and it answers only the term `W⁻ ⋈ Δ(partner)`. A partner assumed unchanging (Nation, Region) is joined by `ΔW ⋈ N⁺`, an index nested-loop join (`stream_join` against the partner's integral) that stores no `W`, and the driver refuses a later change to it in both modes (`Pipeline::unchanging_tables_open`, which covers Nation and Region). The state above the boundary (a stored `W`, the partners' integrals, the separate indexes' traces) is view state, listed by `traces_by_region` and reported as `sequence.state_above_the_trie_pipeline`. Size comparisons leave out the native traces that only an unchanging table's delta term reads ([MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md#the-size-comparisons-exclusion)).
10. **The view set** (decided 2026-12-14, [decisions.md](decisions.md#2026-12-14-one-views-cost-comes-from-a-build-time-view-set)). The program is built with a chosen subset of its views, the same in both modes, and a view's marginal cost is the full set against the set without it, each with its own images. A runtime switch was rejected: native's view circuit is generated from `q3.sql` as one unit, a checkpoint restores only into the same circuit, and a reconstructed mode may keep stock state of its own. A view is one more entry in the set:

    - `q3.sql` lists the views, and its order is the canonical one; `generate.sh --views LIST` generates the native circuit for a subset and records it as `VIEWS`.
    - The COL library gets a `ColView` variant and its query in `ColViews::collect`, which scans only the chosen queries (`ViewSet`); the hand-written circuit gets a feature `view-vN` and its branch of `view` (`V10` was the fourth and `V5` the fifth: `view-v10` and `view-v5`, each a consumer in `q3::LINE_CONSUMERS` of the chain it shares with `V3`, and a branch that adds the stock operators above the boundary, outside the `trie_pipeline` region).
    - The driver gets one `View` entry and one feature in `Cargo.toml`. Everything else (checks, transcripts, the report, `republish`) follows `views::built()`, and the generated circuit, the circuit's features and the driver's must agree or the build fails.
    - Images record their set (`ImageSettings.views`) and reports give `configuration.views`; `measure.py --views` builds and checks them.
    - `verify.sh` keeps every stage on the full set and adds one that builds the set without the last view (`DROPPED_VIEW`) and compares its transcripts with the full set's; the new view becomes `DROPPED_VIEW`.

    The Q3 program's instance is in [col-ivm/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md#the-view-set).

11. **The small-scale check and its inventory** (decided 2026-12-14, [decisions.md](decisions.md#2026-12-14-every-new-view-gets-a-small-scale-image-check)). `col-ivm/expected_traces.json` (MI_P's: `q14-ivm-baseline/expected_traces.json`) lists, per mode, each trace of an image that the plan's traced reads imply: its role, how to find it in a pilot's profile graph (what writes it, never its size), and SQLite counts of its key and value levels over the base `.tbl` files. A new view adds its entries in the same change, read from the plan of workflow step 2:

    - one entry per native trace the view adds, with the views that share it listed (a shared trace that the view widens changes its `found_by`, so update that entry too);
    - the native trace that only an unchanging table's delta term reads, marked `excluded`;
    - in reconstructed mode, the state above the trie pipeline (`state_above_region`) and the integral of the view's output, if the view adds any.

    `view_check.sh` then fails on a missing trace, a trace the file does not list, a miscounted trace, and any state inside the `trie_pipeline` region or outside it that the file does not list. `trace_inventory.py` has its own tests (`test_trace_inventory.py`), which `verify.sh` runs; the check itself needs dbgen and release builds, so `verify.sh` does not run it.

## Open questions

These are not decided. Record each answer in [decisions.md](decisions.md), or in the driver's
own decision log if it is driver-specific.

- Decided 2026-12-14: a build-time view set. How to measure one view's cost when every view
  runs in one transaction (`views_ms` covers `V3`, `V12`, `V4`, `V10`, `V5`, and `V18`): build the program with a chosen
  subset of the views in both modes, and take the full set against the set without the view
  ([decisions.md](decisions.md#2026-12-14-one-views-cost-comes-from-a-build-time-view-set), [mechanics](#mechanics) item 10,
  [MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md#measuring-one-views-cost)).
- How an antijoin on a key of the trie (Q21's) reads the index. An aggregation on such a key does
  so through hook-built readers: `V4`'s `EXISTS` (decision of 2026-12-08), `V18`'s sum, and `V17`'s
  average. Q16's antijoin does not raise the question: Supplier is outside the index, so it is stock
  DBSP above a sort boundary ([pipeline-boundary.md](pipeline-boundary.md#v16-an-antijoin-above-the-boundary)).
  The appendix's last section also proposes storing such aggregates in the index, which turns their
  range reads into path reads.
- Answered by Q14, Q19, and Q20: MI_P's one-join views use the generic readers and need no hook. Q17's
  average has one (`merged_index_p::q17`), and so does Q9's second join, after COL's chain
  (`merged_index_p::q9`). MI_P needs no side store, since each key is made of its own row's
  columns: a line item that arrives before its part folds under its partkey and joins nothing yet.
