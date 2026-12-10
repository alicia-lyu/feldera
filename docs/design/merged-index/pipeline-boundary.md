# Views beyond the trie: the pipeline and the boundary

This page defines how a reconstructed view reads tables outside its merged index, and where the merged-index technique stops. It is the framework's one home (user decisions of 2026-12-09, [decisions.md](decisions.md#2026-12-09-views-beyond-the-trie-split-at-a-sort-boundary)). The worked example is TPC-H Q10 on COL.

## The problem

COL's trie holds Customer, Orders, and Lineitem. Five of the eleven queries COL serves also join tables outside it: Q5 (Supplier, Nation, Region), Q7 (Supplier, two Nations), Q8 (Part, Supplier, two Nations, Region), Q10 (Nation), and Q21 (Supplier, Nation). The TPC-H workbook (`merged_index_vldb2026_slides/docs/key-trie-tpch-entries.tex`) marks their partner reads on those joins "separate index": rows kept outside the merged index, which in DBSP are ordinary traces. V3, V12, and V4 read only the trie, so until now the reconstructed circuit held no traces at all.

## Each mode's plan

- **Native** runs the plan that Feldera's optimizer judges best: the SQL compiler's output at `generate.sh`'s optimization level, unchanged.
- **Reconstructed** chooses its own plan, provided the paper can say how an optimizer reaches it. A full algorithm is not needed; hints suffice. The two hints used so far are the trie's shape (joins on trie keys are local to a group) and the merged-index advisory plan's 100:1 join-input size ratio, below which a join input is too small to interleave (the paper's Section 4.1).

The modes already diverged before this page: native V3 joins Lineitem on `orderkey`, reconstructed on `(custkey, orderkey)`. The decision of 2026-12-08 that [the native structure stays](decisions.md#2026-12-08-the-native-structure-stays) concerns reconstructing an operator, such as Q4's `EXISTS` aggregate, and not the join order.

## The pipeline view `W`

A reconstructed view's plan has, at its leaves, one order-preserving pipeline over the trie's tables. The scan session maintains it, and it emits `ΔW`, the change of the pipeline's output, in trie order. The pipeline may contain:

- joins on trie keys, whose partner reads are parent records and sub-object instances;
- predicates with no substitution parameter, applied as Q12 applies σ;
- operators keyed by the trie whose state the index supplies, such as V4's `EXISTS` aggregate.

Nothing off the trie enters the pipeline. An off-trie join is not interleaved with trie joins, and a query's hook never looks rows up in a separate index. Such a lookup would cost a probe per touched record, at whatever size and placement the separate index has, which no cost model can estimate in advance.

V3, V12, and V4 are pipelines with nothing above them.

## The boundary is a sort

`ΔW` leaves the scan in trie order. An off-trie join needs it keyed by the off-trie column, so `ΔW` is re-indexed on that column (DBSP's `map_index` and consolidation) and integrated into `W`, an indexed view keyed off the trie. That re-indexing is a sort boundary.

In the paper's terms (Section 3.2) this is Case 2: `View(P)` re-indexed for the next operator, as Q9's `View(P_A)` is re-indexed on `(partkey, suppkey)`. A disproportionately small table is never interleaved with `W`, per the 100:1 rule: Nation has 25 rows, against one row of `W` per qualifying line item. It stays a separate trace.

A trie-keyed copy of `W` would duplicate the index, which already holds the pipeline partly computed. The only stored copy of `W` is keyed off the trie.

## Above the boundary: stock DBSP

Everything between the boundary and the view is DBSP's own operators with their own traces: the off-trie joins, `W`'s trace, each separate index's trace, and any operator above them. The technique invents nothing there.

- **Accounting.** `W`'s trace and the separate indexes are view state above the boundary, reported beside native's traces.
- **One copy of `W`.** `W` is stored once, as the off-trie join's trace. It is not also declared a materialized output, which would make DBSP keep a second integral.
- **The guard.** The reconstructed circuit builds its pipeline inside one DBSP region, `trie_pipeline`. The driver refuses any trace or integral inside that region and lists the operator traces outside it (`traces_by_region`, [col-ivm/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md)). The integrals of the materialized output views lie outside the region in both modes and are not listed.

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

The SQL compiler at optimization level 2 (compiled 2026-12-09, alone and beside V3, V12, and V4) applies Calcite's bushy join rule, so native's plan is not the workbook's left-deep one. The reconstructed plan follows the trie: the pipeline `W = σ(L) ⋈ (O ⋈ C)`, then Nation above the boundary.

In DBSP's join, the left delta reads the right side after the step, and the right delta reads the left side before it.

| | Reconstructed | Native |
| --- | --- | --- |
| Join 1 | `J1 = O ⋈ C` on custkey: `C⁺ ← ΔO`, `O⁻ ← ΔC` | `LO = σ(L) ⋈ O` on orderkey: `O⁺ ← σ(ΔL)`, `σ(L)⁻ ← ΔO` |
| Join 2 | `W = σ(L) ⋈ J1` on `(custkey, orderkey)`: `J1⁺ ← σ(ΔL)`, `σ(L)⁻ ← ΔJ1` | `NC = N ⋈ C` on nationkey: `C⁺ ← ΔN`, `N⁻ ← ΔC` |
| Join 3 | `V10 = N ⋈ W` on nationkey, stock DBSP: `W⁺ ← ΔN`, `N⁻ ← ΔW` | `V10 = LO ⋈ NC` on custkey: `NC⁺ ← ΔLO`, `LO⁻ ← ΔNC` |
| View state | the index's reads for joins 1 and 2; traces of `N` and of `W` by nationkey | traces of `σ(L)` and `O` by orderkey (`O` shared with V12 and V4), `N`, `C` by nationkey, and `LO` and `NC` by custkey |

### Index reads hardly depend on the join order

For an RF1 or RF2 order, both plans read the order's customer, the order, and the order's lines before the transaction. Those are the same records, and in reconstructed mode they lie in one touched group. A customer update reads the subtree of the customer's orders and lines in both plans: through two readers (`O⁻`, then `σ(L)⁻`) in the left-deep plan, through one (`LO⁻`) in the bushy plan. A Nation change reads the subtrees of that nation's customers in both. The order decides which intermediate traces exist, not which records of the index are read. (Analysis, not measured.)

### Rejected designs

- **A narrowed key trace.** Keeping `W`'s trace as only `(nationkey, custkey)`, and reading the rows from the index by group, would shrink it to one entry per customer. It is not DBSP's rule: DBSP's join keeps each operand's whole integral. It would put a trie technique above the boundary. Rejected.
- **Customer and Nation first** (`C ⋈ N`, then Orders, then Lineitem). Its off-trie trace, Customer by nationkey, never changes under RF1 and RF2, whereas `W`'s trace changes with every R-line. But it interleaves an off-trie join inside the pipeline, so the hook would carry `n_name` into `J1⁺` through a lookup in Nation, with the cost problem above. It also does not generalize: Supplier and Part join on line columns and cannot move above Lineitem. Rejected; the update-rate observation is recorded as a caveat.

### The recorded cost

A stock trace of `W` keyed by nationkey repeats the pipeline's columns on every R-line: each carries its order's and its customer's columns. Native's bushy plan keeps `LO` and `NC` instead, which hold the same facts without repeating a customer's columns on each of its lines. So for Q10 the reconstructed mode may hold more view state above the boundary than native holds in total. That is to be measured, not assumed. `W`'s trace exists only to answer `ΔN`; at query time, Nation is a hash join's build side and `W` streams through without being stored.

## What Q5, Q7, Q8, and Q21 inherit

Each is a COL pipeline view `W_q` plus stock DBSP above a sort boundary:

- **Q5:** `W = C ⋈ O ⋈ L`; above it, Supplier on `(l_suppkey, c_nationkey)`, then Nation and Region.
- **Q7:** `W = C ⋈ O ⋈ L` (customer's nation key, `l_suppkey`, `l_shipdate`); above it, Supplier and both Nations.
- **Q8:** `W = C ⋈ O ⋈ L`; above it, Part, Supplier, both Nations, and Region.
- **Q21:** `W = σ(L₁) ⋈ O` with its semijoin and antijoin on Lineitem inside the pipeline (all on `(custkey, orderkey)`); above it, Supplier and Nation.

Q5, Q7, Q8, and Q10 share the pipeline's shape `C ⋈ O ⋈ σ(L)` with V3, each with its own projected columns and predicate. The COL library holds that chain as one reusable component of the hook, `ColumnChain` over a `ChainColumns` projection with an optional line predicate ([merged-index-col/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md)).

## Open questions

- **One wide pipeline view.** V3 is `C ⋈ O ⋈ L` with every line, and Q10's `W` is a filtered projection of it. One pipeline view with the union of their columns could feed both, and Q5, Q7, and Q8 too. It would change V3. Not decided.
- **The workbook's terms.** The workbook calls the off-trie reads "separate index"; under this page, the trace of `W` is a view above the boundary, and only the dimension tables are separate indexes. Whether the workbook adopts that split is not decided.
