# Views beyond the trie: the pipeline and the boundary

This page defines how a reconstructed view reads tables outside its merged index, and where the merged-index technique stops. It is the framework's one home (user decisions of 2026-12-09 and 2026-12-14, [decisions.md](decisions.md#2026-12-09-views-beyond-the-trie-split-at-a-sort-boundary)). The worked example is TPC-H Q10 on COL. Changes to the framework go here; `decisions.md` gets a short dated entry that links the section.

## The problem

COL's trie holds Customer, Orders, and Lineitem. Five of the eleven queries COL serves also join tables outside it:

- Q5: Supplier, Nation, Region
- Q7: Supplier, two Nations
- Q8: Part, Supplier, two Nations, Region
- Q10: Nation
- Q21: Supplier, Nation

The TPC-H workbook (`merged_index_vldb2026_slides/docs/key-trie-tpch-entries.tex`) marks their partner reads on those joins "separate index": rows kept outside the merged index, which in DBSP are ordinary traces. V3, V12, and V4 read only the trie, so until V10 the reconstructed circuit held no state of its own.

## Each mode's plan

- **Native** runs the plan that Feldera's optimizer judges best: the SQL compiler's output at `generate.sh`'s optimization level, unchanged.
- **Reconstructed** chooses its own plan, provided the paper can say how an optimizer reaches it. A full algorithm is not needed; hints suffice. The two hints used so far are:
  - the trie's shape: joins on trie keys are local to a group;
  - the merged-index advisory plan's 100:1 join-input size ratio, below which a join input is too small to interleave (the paper's Section 4.1).

The modes already diverged before this page: native V3 joins Lineitem on `orderkey`, reconstructed on `(custkey, orderkey)`. The decision of 2026-12-08 that [the native structure stays](decisions.md#2026-12-08-the-native-structure-stays) concerns reconstructing an operator, such as Q4's `EXISTS` aggregate, and not the join order.

## The pipeline view `W`

A reconstructed view's plan has, at its leaves, one order-preserving pipeline over the trie's tables. The scan session maintains it, and it emits `ΔW`, the change of the pipeline's output, in trie order. The pipeline may contain:

- joins on trie keys, whose partner reads are parent records and sub-object instances;
- predicates with no substitution parameter, applied as Q12 applies σ;
- operators keyed by the trie whose state the index supplies, such as V4's `EXISTS` aggregate.

Nothing off the trie enters the pipeline. An off-trie join is not interleaved with trie joins, and a query's hook never looks rows up in a separate index. Such a lookup would cost a probe per touched record, at whatever size and placement the separate index has, which no cost model can estimate in advance.

`W`'s state needs no copy in trie order: the index holds it, and the scan session derives `ΔW` from the index each transaction. V3, V12, and V4 are pipelines with nothing above them; V10 has Nation's join above its boundary.

### Views share a pipeline

Views whose pipelines are the same join share one pipeline, carrying the union of their columns. Each view's predicate sits above the shared `ΔW`, and the pipeline's line gate is the OR of the built views' predicates. V3 and V10 share `C ⋈ O ⋈ L`, and V10 applies `l_returnflag = 'R'` above it. Native's V10 plan has no such join to share; sharing it in reconstructed mode is a common-subexpression rewrite, which an optimizer can reach. Decided on 2026-12-15, replacing the 2026-12-14 rule that each view runs its own pipeline. The rule for every kind of shared state is in [view-sharing.md](view-sharing.md).

## The boundary is a sort

`ΔW` leaves the scan in trie order. An off-trie join needs it keyed by the off-trie column, so `ΔW` is re-indexed on that column (DBSP's `map_index`). That re-indexing is a sort boundary. In the paper's terms (Section 3.2) this is Case 2: `View(P)` re-indexed for the next operator, as Q9's `View(P_A)` is re-indexed on `(partkey, suppkey)`.

A disproportionately small table is never interleaved with `W`, per the 100:1 rule. Nation has 25 rows, against one row of `W` per qualifying line item, so it stays outside the pipeline.

The boundary itself stores nothing. Whether `W` is stored off the trie depends on the operator above it.

## Above the boundary: stock DBSP

Everything between the boundary and the view is DBSP's own operators with their own state: the off-trie joins, each separate index's trace, and any operator above them. The technique invents nothing there.

### A partner that can change: the stored `W`

DBSP's join keeps the integral of each input, keyed on the join key. Its delta is `ΔW ⋈ T⁺ + W⁻ ⋈ ΔT` for a partner table `T`:

- `ΔW ⋈ T⁺` reads the partner's trace.
- `W⁻ ⋈ ΔT` finds every row of `W` with the changed key. The index cannot answer it cheaply, because the key is not on the trie: it would mean scanning every group.

So the join's integral of the re-indexed `ΔW` is the stored `W`, keyed off the trie. It is the only stored copy: a trie-keyed copy would duplicate the index, and `W` is not also declared a materialized output, which would make DBSP keep a second integral. Supplier and Part may change, so Q5, Q7, Q8, and Q21 keep such an integral.

### An unchanging partner needs no stored `W`

Decided 2026-12-14 ([decisions.md](decisions.md#2026-12-14-an-unchanging-off-trie-table-is-joined-by-index-nested-loop)). Nation and Region are assumed unchanging, since TPC-H fixes them at 25 and 5 rows.

- **The join.** `W⁻ ⋈ ΔN` is zero, so the join is `ΔW ⋈ N⁺`: an index nested-loop join driven by `ΔW`, as in a query plan. Stock DBSP builds it from `stream_join` of the re-indexed `ΔW` with `N.integrate()`. These keep no integral of the pipeline side; the only state above the boundary is Nation's rows.
- **The guard.** Each such table loads in the first load transaction, before any order or line, and both modes refuse a change to it in any later transaction. Without the guard, a Nation change would leave the view silently wrong.
- **Native under the same assumption.** Feldera cannot declare a table unchanging, so native's plan keeps state for a Nation change that never comes. Size comparisons exclude exactly the native traces that only the zeroed terms read. Then native is compared as if Feldera had the declaration, and both modes run under the same assumption. Decided 2026-12-14; no extra run is needed. In V10's bushy plan that is one trace, Customer by nationkey (read only by `C⁺ ← ΔN`), since `NC = N ⋈ C` becomes `ΔC ⋈ N⁺`. `N`, `NC`, and `LO` stay, because customer changes are not assumed away. RF1 and RF2 never change customers, so the excluded trace costs no refresh time, only load time and image size.

### Accounting and the guard

- **Accounting.** The state above the boundary (a stored `W`, the separate indexes' traces, an unchanging table's integral) is view state, reported beside native's traces.
- **The guard.** The reconstructed circuit builds its pipeline inside one DBSP region, `trie_pipeline`. The driver refuses any trace or integral inside that region and lists the state outside it (`traces_by_region`, [col-ivm/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md)). The integrals of the materialized output views lie outside the region in both modes and are not listed.

## Worked example: Q10

The workbook's view (`q10_view.sql`):

```sql
select c_custkey, c_name, c_acctbal, c_address, c_phone, c_comment, n_name,
       o_orderkey, o_orderdate, l_linenumber, l_extendedprice, l_discount
from customer join orders on c_custkey = o_custkey
join lineitem on l_orderkey = o_orderkey
join nation on c_nationkey = n_nationkey
where l_returnflag = 'R';
```

### The two plans

The SQL compiler at optimization level 2 applies Calcite's bushy join rule, so native's plan is not the workbook's left-deep one. This was compiled on 2026-12-09 and again on 2026-12-14, alone and beside V3, V12 and V4. The reconstructed plan follows the trie, as the workbook's does: the pipeline `W = σ(L) ⋈ (O ⋈ C)`, then Nation above the boundary.

In DBSP's join, the left delta reads the right side after the step, and the right delta reads the left side before it.

| | Reconstructed | Native |
| --- | --- | --- |
| Join 1 | `J1 = O ⋈ C` on custkey: `C⁺ ← ΔO`, `O⁻ ← ΔC` | `LO = σ(L) ⋈ O` on orderkey: `O⁺ ← σ(ΔL)`, `σ(L)⁻ ← ΔO` |
| Join 2 | `W = σ(L) ⋈ J1` on `(custkey, orderkey)`: `J1⁺ ← σ(ΔL)`, `σ(L)⁻ ← ΔJ1` | `NC = N ⋈ C` on nationkey: `C⁺ ← ΔN`, `N⁻ ← ΔC` |
| Join 3 | `ΔV10 = ΔW ⋈ N⁺` on nationkey, index nested loop in stock DBSP | `V10 = LO ⋈ NC` on custkey: `NC⁺ ← ΔLO`, `LO⁻ ← ΔNC` |
| View state | the index's reads for joins 1 and 2; Nation's 25 rows | traces of `σ(L)` and `O` by orderkey (`O` shared with V12 and V4), `N`, `C` by nationkey, and `LO` and `NC` by custkey |

### Index reads hardly depend on the join order

For an RF1 or RF2 order, both plans read the order's customer, the order, and the order's lines before the transaction. Those are the same records, and in reconstructed mode they lie in one touched group. A customer update reads the subtree of the customer's orders and lines in both plans: through two readers (`O⁻`, then `σ(L)⁻`) in the left-deep plan, and through one (`LO⁻`) in the bushy plan. The order decides which intermediate traces exist, not which records of the index are read. (Analysis, not measured.)

### Rejected designs

- **A narrowed key trace.** Before Nation was assumed unchanging, a stored `W` was needed. Keeping it as only `(nationkey, custkey)`, and reading the rows from the index by group, would shrink it to one entry per customer. It is not DBSP's rule: DBSP's join keeps each operand's whole integral. It would put a trie technique above the boundary. Rejected.
- **Customer and Nation first** (`C ⋈ N`, then Orders, then Lineitem). It interleaves an off-trie join inside the pipeline, so the hook would carry `n_name` into `J1⁺` through a lookup in Nation, with the cost problem above. It also does not generalize: Supplier and Part join on line columns and cannot move above Lineitem. Rejected.

### What an unchanging Nation saves

A stored `W` keyed by nationkey would repeat the pipeline's columns on every R-line, each carrying its order's and its customer's columns: about a quarter of Lineitem, re-sorted under 25 keys. Native's bushy plan holds `LO` and `NC` instead, which do not repeat a customer's columns on each line. Since Nation is unchanging, reconstructed Q10 stores no `W`, and its only state above the boundary is Nation's rows. Supplier's and Part's joins still pay that cost, which is to be measured, not assumed.

### The code

V10 is built as this page says (version 29 of the Q3 program, [decisions](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-14-q10-is-the-fourth-view-the-first-above-a-sort-boundary)):

- **The pipeline:** `merged_index_col::q10` (`Q10Columns`, `Q10Query`, `join_orders_customers`, `join_lineitems_orders`, [its CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md#q10-readers-srcq10rs-srcq10)), built on `ColumnChain`.
- **The boundary and everything above it:** `q3_trie_view_circuit::view`, where the two joins sit inside `TRIE_PIPELINE_REGION` and `map_index` on `c_nationkey`, `stream_join` and `Nation.integrate()` sit outside it.
- **The guard:** `Pipeline::nation_open` and its check in `transact_inner`; `BaseState::validate` for the refreshes; `traces_by_region` and `rf1_rf2_match_full_join` for the state above the region.
- **Native:** `q3.sql` (`V10`, `Nation`), `CIRCUIT.md`'s [V10 section](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md#v10-native).

## What Q5, Q7, Q8, and Q21 inherit

Each is a COL pipeline view `W_q` plus stock DBSP above a sort boundary:

- **Q5:** `W = C ⋈ O ⋈ L`; above it, Supplier on `(l_suppkey, c_nationkey)` with a stored `W`, then Nation and Region by index nested loop.
- **Q7:** `W = C ⋈ O ⋈ L` (customer's nation key, `l_suppkey`, `l_shipdate`); above it, Supplier with a stored `W`, then both Nations by index nested loop.
- **Q8:** `W = C ⋈ O ⋈ L`; above it, Part and Supplier with stored inputs, then both Nations and Region by index nested loop.
- **Q21:** `W = σ(L₁) ⋈ O` with its semijoin and antijoin on Lineitem inside the pipeline (all on `(custkey, orderkey)`); above it, Supplier with a stored `W`, then Nation by index nested loop.

Q5, Q7, Q8, and Q10 share the pipeline's shape `C ⋈ O ⋈ σ(L)` with V3, each with its own projected columns and predicate. The COL library holds that chain as one reusable component of the hook, `ColumnChain` over a `ChainColumns` projection with an optional line predicate.

## Open questions

- **The workbook's terms.** The workbook calls the off-trie reads "separate index". Under this page, a stored `W` is a view above the boundary, and only the dimension tables are separate indexes. Whether the workbook adopts that split is not decided.
