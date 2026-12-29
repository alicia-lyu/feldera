# Views beyond the trie: the pipeline and the boundary

This page defines how a reconstructed view reads tables outside its merged index, and where the merged-index technique stops. It is the framework's home for reads outside the index; what views share is in [view-sharing.md](view-sharing.md) (user decisions of 2026-12-09 and 2026-12-14, [decisions.md](decisions.md#2026-12-09-views-beyond-the-trie-split-at-a-sort-boundary)). The worked example is TPC-H Q10 on COL. Changes to the framework go here; `decisions.md` gets a short dated entry that links the section.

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

`W`'s state needs no copy in trie order: the index holds it, and the scan session derives `ΔW` from the index each transaction. V3, V12, and V4 are pipelines with nothing above them; V10 has Nation's join above its boundary, and V5 has Supplier, Nation and Region above it.

### Views share a pipeline

V3 and V10 share one pipeline, `C ⋈ O ⋈ L`, with the union of their columns; V10 applies `l_returnflag = 'R'` above the shared `ΔW`. Decided 2026-12-15, replacing the 2026-12-14 rule that each view runs its own pipeline; the rule is in [view-sharing.md](view-sharing.md#what-is-shared).

## The boundary is a sort

`ΔW` leaves the scan in trie order. An off-trie join needs it keyed by the off-trie column, so `ΔW` is re-indexed on that column (DBSP's `map_index`). That re-indexing is a sort boundary. In the paper's terms (Section 3.2) this is Case 2: `View(P)` re-indexed for the next operator, as Q9's `View(P_A)` is re-indexed on `(partkey, suppkey)`.

A disproportionately small table is never interleaved with `W`, per the 100:1 rule. Nation has 25 rows, against one row of `W` per qualifying line item, so it stays outside the pipeline.

The boundary itself stores nothing. Whether `W` is stored off the trie depends on the operator above it.

## Above the boundary: stock DBSP

Everything between the boundary and the view is DBSP's own operators with their own state: the off-trie joins, each separate index's trace, and any operator above them. The technique invents nothing there, except the join that reads a stored `W`, which several views share ([the boundary join](#the-boundary-join); decided 2026-12-21).

### A partner that can change: the stored `W`

DBSP's join keeps the integral of each input, keyed on the join key. Its delta is `ΔW ⋈ T⁺ + W⁻ ⋈ ΔT` for a partner table `T`:

- `ΔW ⋈ T⁺` reads the partner's trace.
- `W⁻ ⋈ ΔT` finds every row of `W` with the changed key. The index cannot answer it cheaply, because the key is not on the trie: it would mean scanning every group.

So the join's integral of the re-indexed `ΔW` is the stored `W`, keyed off the trie. It is the only stored copy: a trie-keyed copy would duplicate the index, and `W` is not also declared a materialized output, which would make DBSP keep a second integral. Supplier and Part may change, so Q5, Q7, Q8, and Q21 keep such an integral.

**The stored `W` is a trace in its own right** (decided 2026-12-15, [decisions.md](decisions.md#2026-12-15-the-stored-w-is-an-explicit-named-trace)). The circuit builds it explicitly, in the named DBSP region `stored_w` (a graph cluster like `trie_pipeline`; not the TPC-H Region table), so the driver's accounting lists it as a class of its own. The join with Supplier integrates the same stream, and DBSP's trace cache hands it that trace instead of building a second one; a test of `q3-trie-view-circuit` (`the_graph_holds_one_trace_of_w_s`) asserts that the graph holds exactly one.

**V5 is the example** (Q5's view, the chain's third consumer):

- **The stored `W`** is the integral of `w_s`: `ΔW` re-indexed by `l_suppkey`, holding V5's columns only.
- **The join with Supplier** has delta `ΔW ⋈ S⁺ + W⁻ ⋈ ΔS`. `S⁺` is Supplier's own trace; `W⁻` is the stored `W` before the transaction. Supplier is not guarded: it loads in its own batches after the customers and before any order.
- **The nation equality** `s_nationkey = c_nationkey` is not a join key. The join's output function applies it as a filter, so the stored `W` stays keyed by suppkey alone.
- **Nation and Region** never change, so each is an index nested-loop `stream_join` with its integral. V10 and V5 share Nation's input and integral, whose value is widened to `(n_name, n_regionkey)`.
- **Workload caveat.** RF1 and RF2 never change Supplier, so `W⁻ ⋈ ΔS` never fires in measurement. Only `general_fixtures` and `random_change` exercise it, so the stored `W` costs load time and state size, not refresh time.

### V16: an antijoin above the boundary

Q16's view on MI_P ([decisions.md](decisions.md#2026-12-20-q16-is-the-fifth-view-over-mi_p)) excludes the suppliers with a complaint (`ps_suppkey NOT IN (SELECT s_suppkey ...)`). Supplier is outside the index, so the antijoin needs no read of it.

- **The pipeline** is `W = PS ⋈ P` on `partkey`, which V16 shares with V20.
- **The boundary** re-indexes `ΔW` by `ps_suppkey`. V16 reads the brand, the type, and the size.
- **The antijoin** is DBSP's identity, `W − W ⋈ distinct(keys of σ(S))`, with its join built by [`shared_pipeline_output`](#the-boundary-join) (decided 2026-12-22, [decisions.md](decisions.md#2026-12-22-mi_ps-boundary-joins-use-shared_pipeline_output-too)). The join's term for a change of the complaining suppliers reads the stored `W`, in `stored_w`. A test asserts that the graph holds no other integral of `ΔW` (`the_graph_holds_one_trace_of_each_w_and_none_in_the_trie_pipeline`).
- **The count** is a stock `distinct` over the pairs of group and supplier, since a supplier counts once however many parts of the group it supplies, and a stock count of each group's pairs. Both keep their own state. The group `(p_brand, p_type, p_size)` is not a node of the trie, so the index cannot supply it.

Native plans the antijoin as a left join that keeps the unmatched rows, and computes the same `distinct` and count.

### V2: the same stored `W`, joined

Q2's view on MI_P ([decisions.md](decisions.md#2026-12-20-q2-is-the-sixth-view-over-mi_p)) joins each supply to its supplier, and that to its nation and region.

- **The pipeline and the boundary are V16's.** V2 reads the same `W` by `ps_suppkey`, so the circuit re-indexes and stores it once, with both views' columns ([view-sharing.md](view-sharing.md#mi_ps-shared-readers)).
- **The join with Supplier** is V5's: `ΔW ⋈ S⁺ + W⁻ ⋈ ΔS`, through the handle of [`shared_pipeline_output`](#the-boundary-join) that V16 uses (decided 2026-12-22). V16's partner is another stream, the complaining suppliers, so the two views share the stored `W` but not the second term.
- **Nation and Region** are index nested loops, as in V5, with the guard below.

Native joins Supplier with Partsupp first, then the nations with their regions, then Part, and keeps both inputs of each join. As for V5, three of its traces answer only a change of Nation or Region, so size comparisons leave them out: Region by `r_regionkey`, Nation by `n_regionkey`, and `S ⋈ PS` by `s_nationkey`.

### V9: two partners that can change

Q9's view on MI_P ([decisions.md](decisions.md#2026-12-20-q9-is-the-seventh-view-over-mi_p)) joins each line item to its order and its supplier, which can both change, and the supplier to its nation.

- **The pipeline** is `W = (L ⋈ PS) ⋈ P`, two joins on the trie, in the workbook's order (its Table 4.13). It shares `P⁺` with the other views, but no join.
- **The boundary** re-indexes `ΔW` by `l_orderkey`, and its integral is the stored `W`, `W_o`, in `stored_w`.
- **Two joins follow,** each built by [`shared_pipeline_output`](#the-boundary-join), as V8's are (decided 2026-12-22). The join with Orders reads `W_o` and Orders' trace. Its output is re-indexed by `l_suppkey` and stored too, as `W_s`, for the join with Supplier. So the state above the boundary holds two copies of `W`'s rows, in two orders. One copy per partner that can change is what DBSP's join rule costs; a stock join would keep the second copy as its own input.
- **The order of the two** follows the appendix's table (O, S, N). The refreshes change Orders and never Supplier.
- **Nation** is an index nested loop, as in V2.

Native joins Orders with Lineitem, and Nation with Supplier, then those two on `suppkey`, and last `PS ⋈ P` on `(partkey, suppkey)`. It keeps both inputs of each join. Supplier by `s_nationkey` answers only a change of Nation, so size comparisons leave it out.

### An unchanging partner needs no stored `W`

Decided 2026-12-14 ([decisions.md](decisions.md#2026-12-14-an-unchanging-off-trie-table-is-joined-by-index-nested-loop)). Nation and Region are assumed unchanging, since TPC-H fixes them at 25 and 5 rows.

- **The join.** `W⁻ ⋈ ΔN` is zero, so the join is `ΔW ⋈ N⁺`: an index nested-loop join driven by `ΔW`, as in a query plan. Stock DBSP builds it from `stream_join` of the re-indexed `ΔW` with `N.integrate()`. These keep no integral of the pipeline side; the only state above the boundary is Nation's rows.
- **The guard.** Each such table loads in the first load transaction, before any order or line (on MI_P, any order, supply or line), and both modes refuse a change to it in any later transaction. Without the guard, a Nation change would leave the view silently wrong.
- **Native under the same assumption.** Feldera cannot declare a table unchanging, so native's plan keeps state for a Nation change that never comes. Size comparisons exclude exactly the native traces that only the zeroed terms read. Then native is compared as if Feldera had the declaration, and both modes run under the same assumption. Decided 2026-12-14; no extra run is needed. In V10's bushy plan that is one trace, Customer by nationkey (read only by `C⁺ ← ΔN`), since `NC = N ⋈ C` becomes `ΔC ⋈ N⁺`. `N`, `NC`, and `LO` stay, because customer changes are not assumed away. RF1 and RF2 never change customers, so the excluded trace costs no refresh time, only load time and image size.

### Accounting and the guard

- **Accounting.** The state above the boundary (a stored `W`, the separate indexes' traces, an unchanging table's integral) is view state, reported beside native's traces.
- **The guard.** The reconstructed circuit builds its pipeline inside one DBSP region, `trie_pipeline`. The driver refuses any trace or integral inside that region and lists the state outside it (`traces_by_region`, [col-ivm/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md)). The integrals of the materialized output views lie outside the region in both modes and are not listed.

## The boundary join

Stock DBSP's rule above the boundary (decided 2026-12-09) covers the operators that sit above it: the re-indexings, the joins with Nation and Region, and anything that follows. The join that reads the stored `W` is ours, built by `Stream::shared_pipeline_output` (decided 2026-12-21, user; the name is the user's, [decisions.md](decisions.md#2026-12-21-the-boundary-join-is-shared_pipeline_output)). It exists because several views join the same stored `W`.

`shared_pipeline_output` serves several views from one stored `W`, with:

- **One stored `W`.** The caller re-indexes `ΔW` once and the call integrates it in the region `stored_w`. V5, V7, and V8 share `W_s`, `ΔW` keyed by `l_suppkey` with the union of their columns.
- **A driving term for each view.** `σ_v(ΔW) ⋈ S⁺` is one operator for each view, since σ is the view's own: V7's `l_shipdate` range, V8's `o_orderdate` range, and V5's nation equality in the output function.
- **One partner term for each partner stream.** `W⁻ ⋈ ΔS` is a single join of the stored `W` before the transaction with the partner's delta, shared by the views that join that partner and filtered for each view.

Both terms are the `JoinTrace` that `dyn_join_generic` uses, over the same traces through the circuit's trace cache, so the join computes what one `join_generic` for each view would. The tests of `shared_pipeline_output.rs` and `mono.rs` check it against exactly that.

**Why not `join_generic_with_snapshot_readers`.** Its readers supply out-of-circuit index state. A closure that read the stored `W` would hide `W`'s dependency from the scheduler, so the circuit could not order the read after `W`'s update, and it would need a per-step memo to avoid recomputing the read. The stored `W` is circuit state, so its join is an ordinary pair of trace joins.

**`W_s` and `W_p`.** V8 joins Supplier first, so that it shares `W_s` with V5 and V7, and applies its σ in that join's filter. It then re-indexes the join's output by `l_partkey` and builds a second stored `W`, `W_p`, which only Part joins. V8 is the one view with two; the guard lists two `stored_w` regions for the full set. **Pending** ([decided 2026-12-28](decisions.md#2026-12-28-v8s-w_p-moves-to-a-stock-join-at-the-next-image-rebuild)): `W_p` holds a join's output, not the pipeline's, and moves to a stock join with Part at the next image rebuild.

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

- **The pipeline:** the chain shared with V3 (`ColumnChain<ChainColumnsCol>`, `q3::join_orders_customers`, `q3::join_lineitems_orders`), with V10's request source `q10::ReturnedLines` on `J⁺` ([its CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md#q10-readers-srcq10rs-srcq10)).
- **The boundary and everything above it:** `q3_trie_view_circuit::view`, where the two joins sit inside `TRIE_PIPELINE_REGION` and `map_index` on `c_nationkey`, `stream_join` and `Nation.integrate()` sit outside it.
- **The guard:** `Pipeline::nation_open` and its check in `transact_inner`; `BaseState::validate` for the refreshes; `traces_by_region` and `rf1_rf2_match_full_join` for the state above the region.
- **Native:** `q3.sql` (`V10`, `Nation`), `CIRCUIT.md`'s [V10 section](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md#v10-native).

## What Q5, Q7, Q8, and Q21 inherit

Each is a COL pipeline view `W_q` plus stock DBSP above a sort boundary:

- **Q5 (built as V5):** `W = C ⋈ O ⋈ L`; above it, Supplier on `l_suppkey` with a stored `W` and the nation equality as a filter, then Nation and Region by index nested loop ([above](#a-partner-that-can-change-the-stored-w)).
- **Q7 (built as V7):** `W = σ_shipdate(L) ⋈ (O ⋈ C)`; above it, Supplier joins the shared `W_s`, then both Nations by index nested loop (the customer's by `c_nationkey`, the supplier's by `s_nationkey`).
- **Q8 (built as V8):** `W = C ⋈ O ⋈ L` with σ on `o_orderdate` applied to `ΔW` above the chain; above it, Supplier joins the shared `W_s`, Part joins V8's own `W_p` keyed by `l_partkey`, then both Nations and Region by index nested loop.
- **Q21 (built as V21):** `W = σ(L₁) ⋈ O` with its semijoin and antijoin on Lineitem inside the pipeline (the pairs `(order, supplier)` sort under the order's prefix, so the readers stay on the trie); above it, Supplier with V21's own stored `W` (the third `stored_w` region, joined with the one Supplier trace), then Nation by index nested loop. The subqueries run below Supplier and Nation, where native runs them above (decided 2026-12-22).

Q5, Q7, Q8, and Q10 (not Q21) share V3's pipeline `C ⋈ O ⋈ L`: they join the one chain, which carries the union of their columns, and each keeps its own predicate above it ([view-sharing.md](view-sharing.md)). V5, V7, V8, V10, and V21 are built. The COL library holds the chain as one component of the hook, `ColumnChain`.

The stored `W` is shared as the sharing rule requires: `W_s` carries the union of V5's, V7's, and V8's columns, and each view applies its predicate above it ([the boundary join](#the-boundary-join)). Each query's own join keys still decide whether a stored `W` can be keyed alike; Q21's `W` differs, so V21 keeps its own, keyed by `l_suppkey` like `W_s` but holding the rows of its pair pipeline rather than the chain's.

## Open questions

- **The workbook's terms.** The workbook calls the off-trie reads "separate index". Under this page, a stored `W` is a view above the boundary, and only the dimension tables are separate indexes. Whether the workbook adopts that split is not decided.
