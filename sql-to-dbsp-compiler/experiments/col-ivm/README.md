# Native Q3 join IVM baseline

This standalone experiment maintains `V3 = Customer ⋈ Orders ⋈ Lineitem` with the SQL compiler's
incremental circuit, and optionally with the reconstructed circuit that reads the
Customer–Orders–Lineitem (COL) merged index instead of four integrator traces. `V3` carries the
identities and payloads Q3 needs before its residual filters, revenue aggregation, ranking, limit,
and projection. [query.sql](query.sql) has one predicate-free materialized view and no intermediate
view or join hint. The view circuit also maintains `V12`, Q12's view (Orders ⋈ Lineitem with its
parameter-free predicate), `V4`, Q4's view (the orders with a late line), `V10`, Q10's view
(returned lines joined to their order, customer and nation; the first view with a table, Nation,
outside the merged index), `V5`, Q5's view (the chain joined to Supplier, Nation and Region;
the first view whose off-trie partner can change), and `V18`, Q18's view (one row for each order,
with the sum of its lines' quantities), from the same tables, which hold the union of the eleven views' columns. From version 34 it also maintains `V7` (Q7's view) and `V8` (Q8's view, joined to Part), from version 35 `V22` (Q22's view: the customers with no order), from version 36 `V13` (Q13's view: every customer with each of its orders, NULL-padded), and from version 37 `V21` (Q21's view: the late lines of fulfilled orders whose supplier is the only late one of an order with another supplier).
Both modes maintain the eleven views in one transaction from one scan, and a transcript entry has
one object per view. A build may maintain a subset of the eleven, the same in both modes, so that one view's cost is the full set against the set
without it ([the view set](CLAUDE.md#the-view-set)).

## Two chained circuits

Base-table maintenance and view maintenance are separate generated circuits (user decision of
2026-10-23), which run in one DBSP runtime with one worker, one storage directory, and one buffer
cache (`Runtime::init_circuits`, measurement version 6):

- **Base circuit** ([base.sql](base.sql), crate `q3-base-circuit`). The three COL tables,
  Nation, Supplier and Region, with primary keys and no view. The driver applies each transaction here first. Its net delta, read from the
  delta stream that the catalog registers for each input map, is exactly the change to the base
  relations, with complete rows for deletions.
- **View circuit** ([q3.sql](q3.sql), crate `q3-view-circuit`). The same tables without keys (Z-set
  inputs), `V3`, `V12`, `V4`, `V10`, `V5`, `V18`, `V7`, `V8`, `V22`, `V13`, and `V21`. The driver feeds it the net delta, so it maintains these eleven views and
  nothing else.
  This is the native view circuit. The reconstructed build replaces it with the hand-written
  `q3-trie-view-circuit`, whose inputs are keyed by their full trie paths and come from `Dlt`.

[query.sql](query.sql) remains the logical definition: keyed tables plus `V3` (`V12`'s, `V4`'s, `V10`'s and `V5`'s definitions are in [q3.sql](q3.sql)). The merged-index
module is generated from its schema.

In reconstructed mode the driver also maintains the merged index (`ManualIndex`) on an auxiliary
thread of the same runtime. Its upkeep is base maintenance, so base and IVM are always reported side
by side. The phase fields, the transaction order, and the contracts that the code enforces are in
[CLAUDE.md](CLAUDE.md). The prototype makes no performance-gain or hard-memory-cap claim.

## Where to read next

| Topic | File |
| --- | --- |
| Driver map, contracts, commands, verification | [CLAUDE.md](CLAUDE.md) |
| What R5 measures, report fields, the pending Linux campaign | [MEASUREMENT.md](MEASUREMENT.md) |
| Superseded results (versions 27 and 28), the version-by-version history of the views, and the measurement-version changelog | [MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md) |
| Dated results of the narrow-payload pilots (versions 14 to 23): the evidence behind the decided dimensions | [NARROW-PAYLOAD-RESULTS.md](NARROW-PAYLOAD-RESULTS.md) |
| Running the pilot and campaign on a fresh Linux machine | [LINUX-HANDOFF.md](LINUX-HANDOFF.md) |
| The generated native circuit and its state reads | [CIRCUIT.md](CIRCUIT.md) |
| Driver and measurement decisions, dated | [DECISIONS.md](DECISIONS.md) |
| Rules for any merged index and its driver | [../CLAUDE.md](../CLAUDE.md) |
| Design, R1–R5 status, dated smoke results | [design README](../../../docs/design/merged-index/README.md), [history.md](../../../docs/design/merged-index/history.md) |
| The COL library | [merged-index-col](../merged-index-col/README.md) |

The native path is the default: `./generate.sh` and Cargo without the `merged-index` feature. The
reconstructed path needs the `merged-index` Cargo feature.
