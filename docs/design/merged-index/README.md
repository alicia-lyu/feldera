# Range-aligned incremental view maintenance

This directory documents a prototype that maintains TPC-H joins incrementally in Feldera. Eight views
are maintained together, in one circuit and from one scan of the index (measurement version 34):

- `V3 = Customer ⋈ Orders ⋈ Lineitem`, Q3 without predicates. The consuming query applies Q3's
  filters, revenue aggregation, ordering, and limit to `V3` (residual execution).
- `V12`, Q12's Orders–Lineitem join, which keeps Q12's predicate on lineitem
  ([decision](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-04-q12-is-a-second-view-in-q3s-program-structure-fixed-2026-12-07)).
- `V4`, Q4's orders that have a late line (an `EXISTS`, planned as an aggregate over the late lines
  joined to `Orders`; the index supplies the aggregate's state
  ([decision](decisions.md#2026-12-08-the-index-supplies-the-state-of-the-exists-operator))).
- `V10`, Q10's returned lines with their order, customer and nation: the first view with a table
  outside the index. The trie pipeline `σ(L) ⋈ (O ⋈ C)` reads the index, and stock DBSP joins its
  output to Nation above a sort boundary ([pipeline-boundary.md](pipeline-boundary.md)).
- `V5`, Q5's view: the chain `C ⋈ O ⋈ L` joined to Supplier, Nation and Region. It is the chain's
  third consumer and the first view whose off-trie partner (Supplier) can change, so it has a
  stored `W` ([pipeline-boundary.md](pipeline-boundary.md#a-partner-that-can-change-the-stored-w)).
- `V18`, Q18's view: one row for each order, with the customer's and the order's columns and the sum
  of its lines' quantities. It is the second view over an aggregate, sharing Q4's per-order aggregate,
  and the first to read the aggregate's input through a reader class that is native's own batch
  ([reader-classes.md](reader-classes.md)).
- `V7` and `V8`, Q7's and Q8's views: chain consumers with Supplier above the boundary, and for V8
  also Part. V5, V7, and V8 share one stored `W` through the boundary join
  `shared_pipeline_output` ([pipeline-boundary.md](pipeline-boundary.md#the-boundary-join)).
- `V22`, Q22's customers with no order: the first `NOT EXISTS`, an aggregate over a customer's
  orders and a left join from Customer, the first view that reads no Lineitem. The per-node aggregate
  runs at customer depth, and the left join reads its partners from the index
  ([CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md#v22-native-and-reconstructed)).
- `V21`, Q21's late lines of fulfilled orders whose supplier is the only late one: the first view
  with an `EXISTS` and a `NOT EXISTS` together, and the first with readers keyed by a pair
  `(custkey, orderkey, suppkey)` that is not a trie node (it sorts under its order's prefix). It
  has five readers of its own, a `distinct` that reads its input integral from a reader, and its
  own stored `W` above the boundary
  ([CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md#v21-native-and-reconstructed)).
- `V13`, Q13's customers with their orders: a left join with no aggregate. It builds no reader of
  its own: it adds sources to the chain's `O⁻` (now a shared reader) and `C⁺`, and reads the join's
  other expansion `ΔC ⋈ O⁻ + C⁺ ⋈ ΔO`
  ([CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md#v13-native-and-reconstructed)).

**Building a second merged index?** Start with [new-merged-index.md](new-merged-index.md),
"Building a second merged index": what exists generically, what is Q3- or COL-only and must be
redone, and a step checklist.

The prototype compares two modes:

- **Native.** The SQL compiler's ordinary incremental circuit. The two joins keep four
  integrator traces.
- **Reconstructed.** Those four traces are not built. Each join instead reads the key ranges it
  needs from a secondary Customer–Orders–Lineitem (COL) merged index, whose keys fold the
  customer, order, and line identifiers (11, 20, and 25 bytes). A driver-side owner,
  `ManualIndex`, appends to the index outside the circuit on an auxiliary thread of the runtime that
  hosts both circuits (measurement version 4 books this upkeep as base maintenance). Before each
  transaction it publishes the index's snapshot before the transaction (`Old`) and the transaction's run (`Dlt`). A reader declares only its `STATE`: `Before` reads `Old`, `After` reads `Old ⊎ Dlt`. The join that consumes them is
  the supplied-snapshot join, `dyn_join_generic_with_snapshot_readers` in
  `crates/dbsp/src/operator/dynamic/join.rs`; it builds no integrate or delay traces.
  The view circuit of this mode is hand-written (`q3-trie-view-circuit`, since 2026-11-10); the `merged-index` Cargo feature selects it.
  A view that also reads tables outside the index keeps stock DBSP above a sort boundary
  ([pipeline-boundary.md](pipeline-boundary.md)).

The workload is one DBSP worker, with initial loading followed by RF1 (insert complete
order and line groups) and RF2 (delete them). Reconstructed mode supports any delta of the base
tables since 2026-11-10 (line items with no order wait in a side store); the CLI drivers still
produce RF1 files and RF2 keys only.

Decisions are split by owner. Generic and process decisions, including the single-worker policy,
secondary-storage scope, and why folded keys need no uniqueness validator, are in
[decisions.md](decisions.md). Q3 driver and measurement decisions are in
[col-ivm/DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md).

## Status of R1–R5

Statuses were checked against the code and tests at the commit that introduced this table.
The table makes no performance claim. Raw measurement artifacts, where they exist, live in
git-ignored `target/` directories and are local only.

| Stage | Meaning | Status | Evidence |
| --- | --- | --- | --- |
| R1 | Native baseline | Implemented. Correctness is checked against a full join; no measured result is recorded. | `col-ivm` tests; [CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md) |
| R2 | COL library and state-read bindings | Implemented. The library and the native state-read contracts are documented. | `merged-index-col` tests; [merged_index/CLAUDE.md](../../../crates/dbsp/src/trace/merged_index/CLAUDE.md); [CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md); [dbsp-background.md](dbsp-background.md) |
| R3 | Reconstruction | Implemented behind the `merged-index` Cargo feature, with a hand-written view circuit, for general deltas. | [reconstruction.md](reconstruction.md); `q3-trie-view-circuit`; `col-ivm/src/reconstruction.rs` |
| R4 | Verification | Complete. `verify.sh` compares native and reconstructed transcripts byte for byte, for RF1/RF2 and for general deltas. | [col-ivm/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md); [reconstruction.md](reconstruction.md) |
| R5 | Maintenance measurement | `measure.py` implemented through version 37 (eleven views; no measurement of version 29 or later yet). One-repetition pilots at versions 14 to 18 were measured on a Linux host that expired on 2026-11-21; only the tables in MEASUREMENT.md remain. Version 23's K = 10 cross (`V3` alone) and version 27's (`V3` and `V12`, wide payloads; 8 of 8 timed pilots, 2026-12-08) are measured as one-repetition pilots, with [the comparison between them](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md#against-the-version-23-cross). Version 28 (`V3`, `V12` and `V4`) is measured for clustered customers, 4 timed pilots (2026-12-10), with [disk space by trace](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md#disk-space-at-version-28); no `--diagnostics` reruns of version 27's uuid combinations or of version 28 have run. Versions 20 to 22 (the `budgets` memory model) were never measured on their own. | [MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md); [LINUX-HANDOFF.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/LINUX-HANDOFF.md) |

### Acceptance criteria

R3 and R4 implement a single-worker prototype for loading, RF1/RF2, and general deltas of the
base tables. The criteria below say what would establish the design more broadly. The status
column covers only what the repository shows.

| Acceptance question | Required evidence | Status |
| --- | --- | --- |
| Are operator inputs and results identical? | Run the same join with retained and reconstructed state; compare requested tuples, weights, ordering, absence, and before/after reads; check retractions and insertions against an independent evaluation. | `verify.sh` in `col-ivm` runs both modes over the same RF1/RF2 and general-delta transactions and compares emitted rows and the materialized `V3` and `V12` with a full recomputed join. It covers one worker and the two COL views. |
| Does the adapter preserve encoding and weighted updates? | Cross-type byte ordering, exact range bounds, type decoding, replacements at unchanged keys, signed multiplicities, before/after reads. | Covered by the tests listed in [storage-layout.md](storage-layout.md#tests). |
| Does reading preserve lifecycle and memory bounds? | Overlapping request lifetimes, ranges larger than memory, abort and restart; borrowed-value validity; reference-only snapshots; each batch advanced exactly once. | Not shown. No hard memory bound is claimed, and abort and restart are not tested. |
| Does storage replacement actually occur? | Inventory retained state, including aggregate output and delays; confirm intermediate snapshots are not accumulated again. | In reconstructed mode `dyn_join_generic_with_snapshot_readers` builds no integrate or delay traces for the two joins (confirmed by code review of `join.rs`). Remaining state is not inventoried here. |
| Is total maintenance cheaper? | Datasets larger than memory, equal total memory, comparable durability, matched predicates and results. | Unmeasured. See [MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md). Raw measurement artifacts are local-only, in git-ignored `target/` directories. |

When measuring, count every read and write: RF1/RF2, workload-side discovery, operator access, staging, merging, checkpointing, and spills. Report persistent and peak storage, CPU and decoding, memory high-water, and complete-transaction latency for clustered and scattered updates. Fewer unique blocks or a resident scan speedup does not by itself show lower total I/O.

## Open code follow-ups

These were found by the 2026-10-12 review and are tracked here, not yet scheduled:

- Turn the reader `expect` calls in `merged-index-col/src/q3.rs` into errors.
- Add a property test that compares the reconstructed join with the native join.
- Remove the dead `ordersCustomers` branch in `ToRustVisitor.processJoinBase`.
- Decide whether native runs should also reject `--workers` values other than 1.
- Review the changes visible upstream: the single-batch spill in `spine_async`, the default `is_background_merge_idle() = true`, and `SerBatch::location`.

## Code map

Each code directory has a `CLAUDE.md`, which Claude Code loads when it works there. Rules that
hold for any merged index or experiment sit one level up; each tier links the tier above it.

| Directory | Holds |
| --- | --- |
| [`CLAUDE.md`](../../../CLAUDE.md) (root) | Fork rules, architecture, toolchain, research-wide rules, and how to trust the docs |
| [`crates/dbsp/`](../../../crates/dbsp/CLAUDE.md) | The fork's DBSP changes outside `merged_index/`: several circuits in one runtime, the supplied-snapshot join, `RunReads`, `BlockExpansions` |
| [`crates/dbsp/src/trace/merged_index/`](../../../crates/dbsp/src/trace/merged_index/CLAUDE.md) | The reusable machinery: key trie, encoders, folded keys, batches, `RunMerge`, `ScanSession`, generic readers |
| [`sql-to-dbsp-compiler/SQL-compiler/`](../../../sql-to-dbsp-compiler/SQL-compiler/CLAUDE.md) | The `.mi` parser and validator, the Rust emitter and its flags, `SqlCircuit::build`, `GeneratedRustNames` |
| [`sql-to-dbsp-compiler/experiments/`](../../../sql-to-dbsp-compiler/experiments/CLAUDE.md) | Rules for any index and experiment: accounting, transaction order, general deltas, run placement |
| [`.../experiments/merged-index-col/`](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md) | COL's key and payload table, `schema.sql` (the union of eleven queries' columns, [col-columns.md](col-columns.md)), the shared owner derivation (`owners`), the one COL scan (`col_transaction`), the Q3 readers and routing hook, the Q12 readers (a second view of the same scan, no hook), the Q4 readers and closing hook (a third view, whose plan has an aggregate), the Q10 readers (a fourth view: the trie pipeline of the first view with a table outside the index; Q5's view is a fifth, a consumer of the shared chain with no readers of its own), the Q18 readers (a sixth view: `S⁺` and `Q⁻` over the per-order aggregate that Q4 shares), the Q22 readers (the ninth view: `N⁺` and `D⁻` over the per-node aggregate at customer depth, and a source on the shared `C⁺`), the Q13 sources (the tenth view: a left join with no reader of its own, three sources on the shared `O⁻` and `C⁺`), the state of every COL view (`col_views`), regeneration of `generated.rs` |
| [`.../experiments/col-ivm/`](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md) | The Q3 driver, which maintains `V3`, `V12`, `V4`, `V10`, `V5`, `V18`, `V7`, `V8`, `V22`, `V13` and `V21`: `reconstruction::prepare` (converts Q3's rows to COL's), `Pipeline`, `ManualIndex`, images, commands |

The Q3 driver's directory has siblings: [MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md) (R5 definitions and
the pending campaign), [NARROW-PAYLOAD-RESULTS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/NARROW-PAYLOAD-RESULTS.md) (the pilots of versions 14 to 23), [LINUX-HANDOFF.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/LINUX-HANDOFF.md), [DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md)
(driver and measurement decisions), and [CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md) (the generated native
circuit and its state reads). Human landing pages:
[col-ivm/README.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/README.md) and
[merged-index-col/README.md](../../../sql-to-dbsp-compiler/experiments/merged-index-col/README.md).

## Reading guide

- [new-merged-index.md](new-merged-index.md): building a second merged index.
- [decisions.md](decisions.md): generic and process decisions, withdrawn ideas, open questions.
  Q3 driver and measurement decisions are in [DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md).
- [WORKFLOW.md](WORKFLOW.md): cross-directory commands (prerequisites, DBSP and Java test filters,
  regenerating an index module, inspecting the compiler). Other commands live with their directory.
- [storage-layout.md](storage-layout.md): folded-key rules, batch and layer-file layout, prefix
  truncation, and why folded keys are unique.
- [general-definition.md](general-definition.md): the key-trie spec for declaring a merged index
  and the code the compiler generates from it.
- [shared-traversal.md](shared-traversal.md): the meta plan for shared partner reads (thesis
  Chapters 2 and 3): the algorithm, selective routing, the concepts in Feldera code, and the
  no-extra-decoding rules.
- [reconstruction.md](reconstruction.md): the generic access path, trace omission, and
  transaction contract, with Q3 as the example.
- [pipeline-boundary.md](pipeline-boundary.md): views that read tables outside the merged index:
  the trie pipeline, the sort boundary, and stock DBSP above it, with Q10 as the example.
- [view-sharing.md](view-sharing.md): what the views of one index share, whatever their columns.
- [reader-classes.md](reader-classes.md): a reader's class: the batch and weight it builds, native's `OrdWSet` for
  an aggregate's input and an indexed Z-set for a join's partner.
- [dbsp-background.md](dbsp-background.md): the trace and cursor interface, how native runs are
  built, leveled, and placed, memory pressure, and snapshot, fetch, and join-wait behavior.
- [deferred.md](deferred.md): designs not implemented, such as shared scan sessions and generic readers.
- [compaction.md](compaction.md): compaction options for small transactions, against the K = 10 measurements (documentation only; deferred on 2026-11-18).
- [memtable.md](memtable.md): a B+-tree memtable on integral spines under one soft budget, copied into the file builder at seal (phase 1 built 2026-11-20; phase 2, the measurement, logged).
- [memory-model.md](memory-model.md): `rss` (pressure on RSS places every run) against `budgets` (cache and memtable budgets, fixed rules for every other run), with compaction memory as a job-limited pool or charged as a sub-arm (built 2026-11-23, measurement versions 20 to 22; not yet measured; the runner offers the pool only since 2026-12-03).
- [references.md](references.md): sibling-repository sources and their roles.
- [history.md](history.md): dated, non-authoritative records of superseded measurements, gaps, and plans.
- [slides-oct-8/](slides-oct-8/README.md): the 2026-10-08 advisor deck.
- [slides-scan-session/](slides-scan-session/README.md): the 2026-12-10 advisor deck on the scan session.

## Terms

- **Transaction delta.** The logical change set of one DBSP transaction (the signed change set of
  one transaction). Not a "batch".
- **Trace.** Feldera's name for an indexed collection of accumulated weighted updates. It implies
  no transaction log and no stored timepoints.
- **Run.** An immutable sorted collection of weighted records, in memory or in a layer file.
  Feldera's code calls it a batch.
- **Layer file.** Feldera's immutable file format for nested sorted groups. An indexed run has two
  levels: the *key level* holds each distinct key once, and the *value level* holds the values
  grouped under their key.
- **Spine.** The collection of runs that compacts them in the background.
- **`X⁻`, `X⁺`.** Accumulated state of `X` immediately before and after a transaction; `ΔX = X⁺ − X⁻`.
- **Retained state.** An integrator's maintained output. **Reconstructed state** is the same
  output computed from the merged index for the requested keys.
