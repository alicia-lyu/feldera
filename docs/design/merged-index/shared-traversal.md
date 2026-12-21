# Shared partner reads: one scan session per transaction, selective routing

> [!NOTE]
> **Source:** Chapters 2 and 3 of `docs/key-trie-merged-index-order.tex` in the thesis repository (renamed on 2026-11-09 from `key-trie-laminar-ranges.tex`). Chapter 2, "Interesting orderings for queries: one group at a time", gives the scan session (`sec:session`, `alg:session`, `thm:session`), the plan run over one buffered group (`sec:demand`, `alg:buffered-pipeline`), and skip scans (`sec:skip`, `alg:skip`, `lem:skip`). Chapter 3, "Interesting orderings for view maintenance: driving deltas", gives `sec:ivm`, `sec:ivm-assume`, `sec:ivm-reads` (`lem:partner`, `lem:locality`), `sec:ivm-buffered` (`alg:ivm-buffered`, `prop:group-delta`), `sec:ivm-relax`, and the appendices `sec:overlay` (`prop:overlay`) and `sec:prototype` (`tab:prototype`). This doc cites them by label, since numbers drift.
>
> **Scope:** the write-up now has buffered execution only. Selective execution (requests, `Visit`, assumption (A3)) moved to the companion note `key-trie-execution-refinements` (a PDF linked from the `.tex`). This doc follows the write-up for the algorithm. The implementation adds selective execution's requests at routing, inside each touched group, but not its skipping (see [The implementation: selective routing](#the-implementation-selective-routing) and the status in [deferred.md](deferred.md#selective-execution)). The removed material is summarized there.
>
> **Notation:** `X⁻` and `X⁺` are the states before and after the transaction. `Δ` is a transaction delta, and a "run" is an immutable sorted collection. A derived row is named by its instance node, such as `((custkey, orderkey) = (c5, o5))`.
>
> **Status:** the algorithm is settled in the write-up and implemented. Choices marked *unconfirmed* await the user; the confirmed ones are in [decisions.md](decisions.md). The step-by-step status log is in [history.md](history.md#2026-11-17-shared-traversal-status-log-audit-and-coding-roadmap).

This doc covers:

- the algorithm as Chapters 2 and 3 state it;
- how the write-up's concepts map onto Feldera code;
- why Feldera's storage needs two changes before the write-up's decode claims hold;
- the scan session and the readers that execute the algorithm, in summary, and one transaction end to end (Q3, Q12 and Q4);
- how today's prototype differs from the write-up;
- design work the write-up leaves to the implementation.

The reconstructed view circuit follows both of the write-up's assumptions, (A1) and (A2) (step 4).

## The algorithm

### Inputs and the running example

The view `V = C ⋈ O ⋈ L` is maintained as two joins:

- `J = O ⋈ C` on `(custkey)`;
- `V = L ⋈ J` on `(custkey, orderkey)`.

Each join applies DBSP's bilinear rule, `Δ(R ⋈ S) = ΔR ⋈ S⁺ + R⁻ ⋈ ΔS`. In each term, the delta factor is the *driving delta*: its rows select which partner rows to read. The two joins need four partner reads.

| Read | Version | Driving delta | Kind | Entries taken | Today's reader |
| --- | --- | --- | --- | --- | --- |
| `C⁺` | after | `ΔO` | path | Customer at `(custkey = a)` | `customers_after` |
| `O⁻` | before | `ΔC` | range | Orders below `(custkey = a)` | `orders_before` |
| `J⁺` | after | `ΔL` | path | Customer and Orders on the path to `(a, b)` | `joined_orders_after` |
| `L⁻` | before | `ΔJ` | range | Lineitem below `((custkey, orderkey) = (a, b))` | `lineitems_before` |

A *path read* takes the entries on the root-to-node path of the instance tree. A *range read* takes the node's subtree, restricted to the read's own streams (Lemma `lem:partner`). `J⁺` is an intermediate join result, but it is a path read of stored entries, so `J` is never stored. The table is Q3's. Q12's view `V12 = Orders ⋈ σ(Lineitem)` needs two more reads, `O⁺` (after, driven by `ΔL`, a path read of the order) and `L⁻` (before, driven by `ΔO`, a range read of the order's lines) ([Readers](#readers-step-5)).

Index maintenance runs before view maintenance and supplies two inputs:

- `Old`, a snapshot of the index before the transaction;
- `Dlt`, the transaction's signed changes to the index entries, sorted by folded key, so that the index after the transaction is `Old + Dlt`.

`Dlt` holds every changed entry at its full folded key. A replaced payload appears as its old entry with weight −1 and its new one with weight +1. When an order changes customer, every entry in its subtree gets a new folded key, because those keys begin with `custkey`. `Dlt` then deletes each line item under the old customer and inserts it under the new one, although SQL's Lineitem rows did not change (`ex:move-delta`). The base deltas `ΔC`, `ΔO`, and `ΔL` are the parts of `Dlt` for each stream. Derived deltas, such as `ΔJ`, are computed by the view's joins.

### Assumptions

- **(A1) Join keys on the trie.** Every join's key is a key of the trie and a prefix of the keys its inputs are sorted on. A join column outside this key is a *residual join column*, which only filters within the key's group. Q3 meets (A1) by extending `V`'s key from `orderkey` to `(custkey, orderkey)` through the functional dependency. The circuit must also keep, in every derived row, the key values at which its consumers read it: `J` joins on `(custkey)`, but `J⁺` is read as a path of a customer and an order.
- **(A2) Complete deltas.** The inputs are `Old` and `Dlt`, so every base delta row has its full folded key, moved entries included, and all base deltas are known before the scan.

### Locality

The *root domain* is the domain of the trie's top node, `custkey` in COL. Call a root-domain value `a` *touched* if some delta row has it, even when the row weights cancel (`−c5`, `+c5'` touches `c5`'s range). All work of a transaction lies inside `Range(custkey = a)` for the touched `a`, and each touched customer's work is independent (Lemma `lem:locality`).

One snapshot serves both versions (Proposition `prop:overlay`):

- a before read takes `Old`;
- an after read takes `Old ⊎ Dlt`, unconsolidated, because a join is bilinear;
- a path read over two nodes, such as `J⁺`, multiplies the weights of its two entries, giving four terms that are equal as a Z-set.

Only `Old` is read from storage, so it must be one pinned logical snapshot. The price of not consolidating is one pair of output rows of opposite weights per cancelled entry, which DBSP's consolidation of the output batch removes.

### Scanning and buffering one group

A *processing group* is one instance node of the pipeline's coarsest requirement, with the pipeline's participating entries in its range (`def:group`). For Q3 it is one customer: the customer, its orders, and their line items. Each participating stream has a buffer of its entries in record order. The scan session (`alg:session`) holds one cursor over the index, moving forward, and decodes each position once:

- `Peek` decodes the next position once and keeps it;
- `Step` takes it and advances;
- `Collect(group, inputs)` steps through the group's range and appends each entry of a stream in `inputs` to that stream's buffer.

`Skip(rejected)` (`alg:skip`) passes a rejected subtree by one forward `SkipPrefix` seek, when no remaining consumer needs the subtree (`lem:skip`). The rejected entry itself stays buffered until its consumers finish.

Theorem `thm:session`: the cursor only moves forward, each position it reaches is decoded once, each participating entry is read once, and every reader of a group is supplied without a backward seek. The session keeps the buffers until the plan's output for the group ends, then releases them.

### Buffered execution

For each touched customer, buffered execution:

1. collects the old participating entries of the customer's range once, one buffer per stream;
2. adds that customer's base deltas;
3. evaluates the delta rules over the buffers, in the circuit's order;
4. releases the buffers when every consumer has finished.

The pseudocode is `alg:ivm-buffered`:

```text
MaintainGroup(a):
  collect C⁻, O⁻, L⁻ of customer a, with the rows of ΔC, ΔO, ΔL for a
  C⁺, O⁺, L⁺ ← the buffers plus their deltas
  ΔJ ← ΔO ⋈ C⁺ + O⁻ ⋈ ΔC
  read the needed rows of J⁺ = O⁺ ⋈ C⁺ as paths in the buffers
  emit ΔL ⋈ J⁺ + L⁻ ⋈ ΔJ, with signed weights
  release the group's buffers
```

Under (A1) and (A2), this computes the view change exactly, and it reads each collected old entry once (Proposition `prop:group-delta`). The same holds for any circuit of joins whose partner reads are path or range reads. Buffered execution needs no order of requests: it needs the delta grouped by touched customer, and within a group the buffers serve reads in any order. Groups that no delta row touches are passed, not read.

#### Partner reads shared across operators

`J` and `V` stay separate DBSP operators (decision of 2026-11-11), and each old entry is still read from the index once. The implementation keeps no group buffers (decision of 2026-11-12). Each reader keeps its requested slice, the rows that its driving delta requests, from collection until `finish`. DBSP flushes an operator only after its predecessors have flushed, so `V` starts only after `J` has passed every touched customer, and what a transaction collected stays until `V` finishes. The slices are small, because only requested entries are kept. Releasing each group before the next is collected would need the two joins to take turns per group, which DBSP's scheduler does not do.

### The implementation: selective routing

The implementation follows buffered execution's guarantees (each kept old entry is read once, groups no delta touches are passed) but replaces its buffers with requests (decisions of 2026-11-12). It restores selective execution's requests, kept path, and ready pairs inside one touched group, and not its `Visit` ([deferred.md](deferred.md#status-on-2026-11-12-requests-apply-at-routing-skipping-stays-deferred)). One scan serves every query of the COL index. A query (`ColQuery`) contributes its readers, its driving deltas, and its steps at a position (`enter_group`, `visit`), and `ColTransaction::scan` runs the three phases once for all of them. Today the queries are the chain (`ChainQuery`, for `V3`, `V10`, `V5` and `V18`), `Q12Query`, `Q4Query` and `Q18Query`; the walk-through below keeps the first three views, whose figures are the simplest. Q3's customer and order steps are the reusable `ColumnChain`, and the reconstructed circuit builds the pipeline inside the `trie_pipeline` region, which must hold no trace ([pipeline-boundary.md](pipeline-boundary.md)).

```text
Phase A  capture(Dlt, readers of all queries)       one pass over Dlt, in folded-key order
  for each entry d of Dlt:
    touched += group(d.key)
    if some reader drives d.stream, or reads it in the After state:
      decode d's payloads once                       → dlt_decoded
      for each source S of a reader R, with S.DRIVING_DELTA = Stream(d.stream):
        if S keeps every row, or some row of d passes S.requests_row:
          S.requests += prefix(d.key, R.REQUEST_DEPTH)       sorted, since Dlt is sorted
        else: S.entries_filtered += 1                         S's own count

Phase B  scan: one RunMerge over Old's runs and dlt_decoded      a key that only Dlt holds is a position
  for g in touched:                                  untouched groups are passed, not read
    each query Q: Q.enter_group(g)
    for each position k of g, in key order (k in Old, in Dlt, or in both):
      each query Q: Q.visit(k)
        Q3Query:   hook, then route(k, [C⁺, O⁻, L⁻])
                     k a customer: form the customer after (Old's rows + Dlt's) if ΔO or ΔL is in g
                     k an order:   only if J⁺ requests k, or Dlt holds k, or ΔC is in g:
                                     J⁺'s rows where ΔL is, pushed straight into J⁺'s builder;
                                     ΔJ = ΔO ⋈ C⁺ + O⁻ ⋈ ΔC; L⁻.request(k) if ΔJ has a row at k
                     k a line:     nothing
        Q12Query:  route(k, [O⁺, L⁻])                no hook
      route(k, readers): from the folded key alone, no payload read
        keepers = { R : R.keeps(k) and (R.STATE = After or Old holds k) }
        none: a key read and a step, nothing more
        some: read, weight-sum, and decode Old's payloads once (Position::decoded caches the
              decode, so a second query's route reuses it); the whole payload, whatever
              columns the keepers read
              each keeper unfolds into its partner builder: Before, Old's rows; After, Old's, then Dlt's

Phase C  build_deltas(dlt_decoded)                  after the scan
  for each entry, consumed in order: for each driving delta of its stream: push the unfolded rows
  seal every driving delta
```

What the pseudocode adds to the write-up's buffered execution:

- **`Dlt` is a source of the scan.** `RunMerge` merges `Old`'s runs with the decoded entries of `Dlt`, and reports each value tagged by source (`RunMerge::take`), never adding a `Dlt` weight to an `Old` weight. `Position::in_old`, `in_dlt`, and `dlt` show which sources hold the key and `Dlt`'s decoded values, without reading `Old`.
- **`STATE` replaces the hook's delta loading.** A reader declares `Before` (`Old`'s values) or `After` (`Old`'s and `Dlt`'s, unconsolidated), and `route` gives each keeper its state's values. A query writes no merge of `Old` with a delta (decision of 2026-12-04).
- **One reader for each read, a source for each consumer.** The walk-through below follows `V3` (`C⁺`, `O⁻`, `J⁺`, `L⁻`), `V12` (`O⁺`, `L⁻`) and `V4` (`N⁺`, `D⁻`, `O⁺`). The scan also serves `V10`, `V5` and `V18`: V10 and V5 are consumers of V3's chain, and V18 is a consumer of the chain and of Q4's per-order aggregate, adding `S⁺` and `Q⁻` ([merged-index-col/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md) is the code map). Reads of one relation in one state at one request depth are one reader, whatever the view: `O⁺` serves `V12` and `V4`, and `L⁻` serves the chain and `V12`, each consumer with its own request list, filter and counts ([view-sharing.md](view-sharing.md#which-reads-share-a-reader)). A line that several consumers keep is decoded once.
- **The request filter.** A source may refuse a driving row in phase A, by its `requests_row` ([the request filter](#the-request-filter)). Four sources do: `V12`'s and `V4`'s on `O⁺`, `V10`'s on `J⁺`, and `V4`'s on `N⁺`.
- **One decode per position, whole payload.** See [Decoding once for several readers](#decoding-once-for-several-readers).

Costs:

- Phase A decodes each `Dlt` entry once (`payload_decodes_dlt`). Phase C builds each driving delta once, from the decoded entries, which it consumes entry by entry: one decoded form is alive at a time, and nothing is cloned (decisions of 2026-11-12, kept). The deltas move into the circuit's input handles, with no clone.
- Phase B reads a key at every position of a touched group (the over-read of [deferred.md](deferred.md#whole-group-over-read-for-narrow-requests)) and decodes only kept entries of `Old` (`payload_decodes_old`). A position that only `Dlt` holds is a read of a decoded entry in memory, not a key decode. A second query adds keepers at positions the scan visits anyway, and no seek.
- The joins read only the requested slices, under the `requested_slice` read owner. The routing itself reads no driving delta.
- `ΔJ` is computed exactly, as a request set, and is never handed to the circuit.

**The hook is the design for terms over intermediate results.** `route` knows partner reads of stored streams. A term over an intermediate result of a join stays in the query's hook (`ColQuery::visit`, before `route`): Q3's `J⁺` (the customer after times the order after) and `ΔJ`, from which `L⁻` takes its requests (decided 2026-12-07, [decisions.md](decisions.md#2026-12-07-terms-over-intermediate-results-stay-hand-written-in-the-querys-hook)). `ReaderDefinition` states only that such a reader is join-shaped: `PARTNER_STREAM = None` (the hook builds its rows) and `DrivingDelta::Join` (its requests come from a join). Folded keys put a customer before its orders and each order before its lines, so `ΔJ` at `(c, o)` needs only `ΔO(c, o)` and `ΔC(c)`, both `Dlt`'s values at keys the scan has passed before `(c, o)`'s lines. This is assumption (A3) for Q3 by trie order, not shown in general. A query with no such term, such as Q12, has no hook. The [Readers](#readers-step-5) section specifies the pieces.

### One transaction, end to end (Q3, Q12 and Q4)

The figure follows one transaction through both modes of the Q3 experiment, drawn for three of its six views, `V3`, `V12` and `V4` (`V10`, `V5` and `V18` add consumers to the same scan, readers and driving deltas: [view-sharing.md](view-sharing.md)). Native and reconstructed share the base circuit and the net delta; they differ only in where the views' joins read their partners. In reconstructed mode a COL transaction (`ColTransaction`, `merged-index-col/src/col_transaction.rs`) owns the publication and runs one scan for both queries. Each query (`Q3Query` in `q3.rs`, `Q12Query` in `q12.rs`) contributes its readers, its driving deltas, and its hook, if it has one.

```text
            driver change (RF1/RF2 or a general delta)
                              │
                     ┌────────▼────────┐
                     │  base circuit   │  base.sql: C, O, L with primary keys
                     └────────┬────────┘
                              │ net delta (upserts become −old/+new)
            ┌─────────────────┴──────────────────┐
     NATIVE │                                    │ RECONSTRUCTED
            ▼                                    ▼
  ┌──────────────────┐            owners::prepare: each line item gets its
  │ q3-view-circuit  │              order's customer before/after; orphans
  │ generated from   │              wait in OrphanLines
  │ q3.sql (V3, V12, │                           │
  │ V4);             │                           │
  │ joins keep their │                           ▼
  │ own integral     │            ManualIndex.append → COL runs
  │ traces           │              Old = snapshot before, Dlt = this delta
  └────────┬─────────┘                           │ ColViews.publish(Old, Dlt)
           │                                     │ to the COL transaction
           │                                     ▼
           │                      ColViews.collect(pass)  (merged-index reads):
           │                      ColTransaction::scan for Q3Query, Q12Query, Q4Query
           │                       1. capture(Dlt): the touched groups, each reader's
           │                          requests (delta keys cut to its REQUEST_DEPTH, and
           │                          for Q12's O⁺ and Q4's N⁺, O⁺ only the lines that
           │                          pass σ or are late), and each
           │                          payload of Dlt decoded once → dlt_decoded
           │                       2. ScanSession: one RunMerge over Old's runs and
           │                          dlt_decoded, touched customer groups (Seek past
           │                          the rest)
           │                       3. per touched group, every key k in key order, from
           │                          Old, Dlt, or both (close-up below), each query's visit:
           │                          a. Q3's hook only at the customer and at the orders
           │                             its steps need (customer after, J⁺, ΔJ); Q12 has none;
           │                             Q4's hook opens an order, counts its late lines at
           │                             each line, and closes it (N⁺, D⁻ rows)
           │                          b. generic route: each reader that requests k takes
           │                             its state's values: before ← Old's,
           │                             after ← Old's and Dlt's; Old's payload decoded once
           │                       4. driving deltas ΔC, ΔO, ΔL (V3), ΔO, ΔL (V12) and
           │                          ΔO, ΔL (V4) built by consuming dlt_decoded
           │                       5. ColQuery::finish: Q4 closes its last order
           │                       6. seal readers: V3: C⁺, O⁻, J⁺, L⁻; V12: O⁺, L⁻;
           │                          V4: N⁺, D⁻, O⁺
           │                                     │ DrivingDeltas (one ΔC, ΔO, ΔL for every view)
           │                                     │ → TrieInputs.set
           │                                     ▼
           │                      ┌─────────────────────────────────────┐
           │                      │ q3-trie-view-circuit (hand-written) │
           │                      │  V3: J = join_orders_customers      │
           │                      │      ΔO⋈C⁺ + O⁻⋈ΔC   (depth 1)      │
           │                      │      V = join_lineitems_orders      │
           │                      │      ΔL⋈J⁺ + L⁻⋈ΔJ   (depth 2)      │
           │                      │  V12: join_lineitems_orders (q12)   │
           │                      │      ΔO⋈σ(L⁻) + O⁺⋈σ(ΔL) (depth 2) │
           │                      │  V4: aggregate(σ_late(ΔL)) over N⁺, │
           │                      │      D⁻ = ΔD; ΔD⋈O⁺ + D⁻⋈ΔO         │
           │                      └──────────────────┬──────────────────┘
           ▼                                         ▼
  ΔV3, V3, ΔV12, V12, ΔV4, V4 ── transcripts compared byte for byte ── (same)
                                                     │
                                          ColViews.finish → SessionReads
```

`REQUEST_DEPTH` is the number of leading key fields that name the trie node where a join matches: depth 1 is the customer, `(custkey)`, and depth 2 is the order, `(custkey, orderkey)`. A reader's requests are its driving delta's keys cut to that depth. Each reader also declares its `STATE` (`PartnerState`): `Before` is `Old`'s values, `After` is `Old`'s and `Dlt`'s, unconsolidated (`prop:overlay`). `C⁺` and `O⁺` are the after readers; `O⁻` and both `L⁻` read the before state. `J⁺` is built by Q3's hook from the customer and the order after the transaction, so `route` does not serve it, and its declared `STATE` is not read.

Step 3, close up for Q3 (`Q3Query::visit` in `merged-index-col/src/q3.rs`), has no two-pointer merge: a key that only `Dlt` holds is an ordinary position of the merged cursor, and the cursor knows which sources hold each key.

```text
for each key k of the group, in key order (Old ⊎ Dlt; the cursor knows which sources hold k):
  hook, gated by stream and by request lookups (no payload decode of its own for the test):
    C(c)      → customer step, once: customer after = Old's + Dlt's values at k,
                                     only if C⁺ requests c (ΔO) or J⁺ requests below c (ΔL)
    O(c,o)    → order step only if  J⁺ requests (c,o)     (ΔL at the order)
                                 or Dlt holds k           (ΔO at the order)
                                 or ΔC is in the group    (O⁻⋈ΔC reaches every order)
                order step: J⁺ rows if requested; ΔJ = ΔO⋈C⁺ + O⁻⋈ΔC ≠ 0 → L⁻ requests (c,o)
    L(c,o,l)  → no hook
  route(k): keepers = readers with stream(k), requests.has(k[..depth]), and, for a before
            reader, Old holding k
    none → step: the key is read, nothing decoded
    else: Old's payloads decoded now (once, shared with Q12's route), Dlt's already decoded;
          before-reader ← Old's; after-reader ← Old's + Dlt's (≤ 3 rows per entry); end_entry
```

Q12's visit is `route(k, [O⁺, L⁻])` alone. At the position of an order of `ΔO`, `L⁻` keeps the order's lines; at a line of `ΔL` that passes σ, `O⁺` keeps its order (`Old`'s row and `Dlt`'s).

Every key of a touched group is still read: the scan steps through the group (seeking to the requested nodes inside a group is [deferred](deferred.md#whole-group-over-read-for-narrow-requests)). What the overlay removed is Q3's work at the positions where its steps have nothing to do. For a customer `c` with 50 orders of 4 lines each (251 keys in `Old`), the hook fires:

| Transaction | Hook calls before (every `Old` entry, plus the group's end) | Hook firings now |
| --- | ---: | ---: |
| One new line on existing order `o₁` | 252 | 2 (customer, `o₁`) |
| A new order `o₅₁` with 3 lines (`ΔO` and `ΔL`) | 252 | 2 (customer, `o₅₁`) |
| The customer's segment changes (`ΔC`) | 252 | 51 (customer, every order) |

Before, the hook ran at every customer, order, and line entry of `Old` and once more at the end of the group; in the second row, `o₅₁` was an order step that the walk of `ΔO` ran inside one of those calls. Now it is at most one plus the number of orders where `ΔL`, `ΔO`, or `ΔC` applies (the customer once). The decisions of 2026-11-12 are kept: `Dlt` is decoded once (in `capture`, whose output is now a source of the scan as well as the input of the driving deltas), and no delta is cloned (the deltas are built by consuming the decoded entries). The decision is the 2026-12-04 entry of [decisions.md](decisions.md).

### Worked transaction

The transaction replaces `c5` by `c5'` and inserts order `o5` with line items `l10` and `l11`. The group of `c5` holds the old entries `c5`, `o3`, `o4`, `l7`, `l8`, `l9`, and the `Dlt` entries `−c5`, `+c5'`, `+o5`, `+l10`, `+l11`. The next group, `c6`, ends the range.

| Step | Session | Routing | Evaluation |
| --- | --- | --- | --- |
| 1 | Pass to `(custkey = c5)`: one logical seek, landing on `c5` | — | — |
| 2 | Scan `c5`, `o3`, `l7`, `l8`, `o4`, `l9` of `Old` and the keys that only `Dlt` holds (`o5`, `l10`, `l11`) in one merged key order; read `c6`'s key, which ends the group | `c5`: kept by `C⁺` (requested by `ΔO`); `o3`, `o4`: kept by `O⁻` (requested by `ΔC`); `l7`, `l8`, `l9`: kept by `L⁻` (`ΔJ` has a row at `o3`, `o4`) | `ΔJ` = 5 rows, computed at the orders; `J⁺` at `(c5, o5)` for `l10`, `l11` |
| 3 | Next touched group, if any | — | The joins, at the flush: `ΔV` = 8 rows (6 from `L⁻ ⋈ ΔJ`, 2 from `ΔL ⋈ J⁺`) |

Because `c5` changes, `O⁻` and `L⁻` request the whole group, so every entry is still decoded: each of `c5`, `o3`, `l7`, `l8`, `o4`, and `l9` is read from `Old` once and decoded once, and `c6` only has its key read. For an RF1-like insert, an order `o5` with line items under an unchanged `c5`, only the customer is decoded: `C⁺` requests `c5`, `ΔC` is empty so `O⁻` requests nothing, `L⁻` requests `(c5, o5)`, which has no old lines, and `o3`, `l7`, `l8`, `o4`, and `l9` cost a key read each. `ΔV` is unconsolidated, and DBSP's consolidation of the output batch removes the pairs of opposite weight. The write-up's Q3 also has invoices `v2` and `v8` under `c5`; they are positions the scan reaches and keeps nowhere. COL's tests have no invoices.

### The boundary with DBSP

In DBSP, each join is an operator of its own, scheduled separately. Each receives its whole driving delta at the commit flush. The circuit keeps them (decision of 2026-11-11): the circuit is the plan, and only each join's partner read is taken from the session, as the batches of a typed reader. Selections, groupings, and every other operator stay DBSP's. DBSP's scheduler is unchanged.

## The write-up's concepts in Feldera code

The facts were checked against the code on 2026-11-09.

| Concept | Feldera today | Gap |
| --- | --- | --- |
| `Old` | `ManualIndex::append` takes `before` from `trace.ro_snapshot()`. A `SpineSnapshot` holds shared references to its runs, so a later compaction does not change it (`prop:overlay`(iii)). | None. |
| `Dlt` | `ManualIndex`'s `Request::Append` handler builds the run with `build_batch`, inserts a shared reference into the spine, and returns the run; `Q3State::publish(old, dlt)` takes it beside `Old`. `reconstruction::prepare` completes it for every change (see the `Dlt` row below). | None. |
| a node's prefix; a child domain's prefix | `KeyEncoder::prefix` and `then_tag` in `crates/dbsp/src/trace/merged_index/mod.rs`. The folded key is `[tag enc(value)]* 0 id`. | None. |
| `SkipPrefix`: seek past a prefix | `prefix_successor` in `crates/dbsp/src/trace/merged_index/mod.rs` returns the least byte string above every string with a prefix (`None` for an all-`0xFF` prefix). `Cursor::seek_key` is forward-only. | None for the successor; the session does not skip subtrees inside a touched group ([deferred.md](deferred.md#whole-group-over-read-for-narrow-requests)). |
| the root prefix of a `Dlt` key | `Domain` carries a byte `width`, and `KeyTrie::root_width` gives the root domain's. A group is the first `1 + root_width` bytes of a key. | None. |
| `Peek` and `Step` | `CursorList` merges the runs and reads every run's weight at each landing (`is_zero_weight`, `skip_zero_weight_keys_forward`). `FileIndexedWSetCursor::move_key` also positions the value cursor, which deserializes the first value. | `RunMerge`, and lazy value positioning ([No extra decoding](#no-extra-decoding)). |
| seek to a group | `CursorList::seek_key` seeks every run, then re-merges. | The session's `PassTo`, which counts logical seeks; the run cursors count per-run seeks. |
| `Collect`'s range test | `key().starts_with(prefix)` after a step, as in `scan` and the merged-index tests. | None. |
| decode | `unfold` and `decode_payload` in the client crate. | Decode only kept entries, from key bytes ([No extra decoding](#no-extra-decoding)). |
| the six readers | `customers_after`, `orders_before`, `joined_orders_after`, and `lineitems_before` in `merged-index-col/src/q3.rs`. Since step 5 the first, second, and fourth return a typed reader's batches (`Old`'s for a before read, `Old`'s and `Dlt`'s unconsolidated for an after read, `prop:overlay`), and `J⁺` is `J`'s join on each requested path over two readers ([Readers](#readers-step-5)). They open no cursor on the index. A request outside the touched groups returns an error, which the joins' `expect` turns into a panic of the worker. Q12's two partner reads are `Q3State::q12_orders_after` and `q12_lineitems_before` (`merged-index-col/src/q12.rs`). | None (step 5). |
| session operator | Not built. DBSP's joins stay, and the session runs in `ColViews::collect` (decision of 2026-11-11). | None. |
| snapshot input | Before each transaction the driver puts `(Old, Dlt)` in a shared slot (`ColViews::publish`) and runs `ColViews::collect` once, which fills the readers. The driver then hands the readers' `Dlt` batches, the driving deltas, to the view circuit's `add_input_stream` handles, and at the commit the joins read the readers' batches. `ColViews::finish` releases the readers and returns the `SessionReads`. | None (step 5). One copy remains: `J⁺`'s partner rows. |
| joins taking turns | A DBSP operator flushes only after all its predecessors have finished flushing (`FlushState::UnflushedDependencies` in `dynamic_scheduler.rs`). `V`'s join therefore starts only after `J`'s has passed every touched customer, so `ColViews` holds the readers from `collect` until `finish`. | Kept (decision of 2026-11-11). |
| `Dlt` complete under (A2) | The base transaction runs first. `reconstruction::prepare` folds its net delta into index rows, and `ManualIndex::append` builds the run before the view transaction starts. Each changed order gets a before owner and an after owner; a moved order takes its line items with it, read from `Old`; line items with no owner wait in `OrphanLines`. The owner of an order that is not in the delta comes from the base `Orders` state: the pre-transaction `BaseState` (driver) or `Reference` (tests), counted under `BaseRelation`. | None (step 4). The view circuit's inputs come from `Dlt`. |
| counters | Buffer-cache hits and misses, and Bloom and range filter statistics. `RunReads` (`trace/cursor/run_reads.rs`) counts per-run seeks in both run cursors, and filtered probes and key, value, and weight decodes in the file cursor, as per-thread running totals split by read owner (`with_read_owner`). `DBSPHandle::run_reads` reports the workers' totals. `SessionCounts` (`merged_index/session.rs`) counts the session's logical moves and payload decodes. | None. |

## No extra decoding

`thm:session` promises that the cursor decodes each position it reaches once. The write-up decodes a whole record per position, of any stream, because naming a position's stream and key takes its decode. Feldera differs in three ways, and each decides what a position costs.

1. **Key and value are separate columns.** A file run stores them apart, and the cursor deserializes each on demand. Until 2026-11-09 it deserialized the first value on every landing (`FileIndexedWSetCursor::move_key`); now a landing reads the key only.
2. **The key names the entry.** The folded key `[tag value]* 0 id` gives an entry's node and stream from its bytes alone. A position that no reader keeps needs a key decode and nothing else.
3. **A snapshot is several runs.** One logical cursor is `k` run cursors, and entries may cancel across runs, such as a deletion not yet compacted. `CursorList` reads every run's weight at each landing in order to skip zero-weight keys.

### What counts as a decode

| Level | Where | Allowed for |
| --- | --- | --- |
| Key decode | Storage deserializes a key when a run cursor lands on it. | Every position the session reaches, plus the first key at or past each seek target in each run. |
| Value decode | Storage deserializes a value. | Kept old entries only, once each, plus the counted cancelled entries. |
| Weight decode | Storage deserializes a weight. | Kept old entries only, once each, plus the counted cancelled entries. |
| Payload decode | The client's `decode_payload`, plus `unfold` if the full key is parsed. | Kept old entries only, once each. |

An entry is *kept* when some reader requests it, which routing decides from its folded key alone. In the worked transaction the kept old entries are `c5`, `o3`, `l7`, `l8`, `o4`, and `l9`. `c6` costs a key decode, to end `c5`'s range, and nothing else.

### Remedies

Both belong to step 2 of the coding roadmap (now in [history.md](history.md#2026-11-17-shared-traversal-status-log-audit-and-coding-roadmap)).

1. **Lazy value positioning in DBSP's file cursor.** `move_key` positions only the key cursor. The value cursor is filled the first time `val`, `weight`, or `map_times` asks. Laziness lives in DBSP's own cursor, not in a cursor only the session uses, so native joins get the same saving and the comparison stays fair.
2. **A merging cursor of the session's own, `RunMerge`.** It holds one cursor per run of `Old`, finds the minimum key by linear scan, and steps and seeks reading no value or weight. It sums weights only when the session takes an entry. An entry whose weights cancel across runs is read once and dropped. This is an inherent cost of reading an uncompacted run set, and it is counted, not hidden.

The session also routes an entry from its key bytes (the stream id, the last byte) and decodes `Old`'s payload once if the stream is in `inputs`. `Dlt` is read once, by `capture`, which decodes its payloads once (decision of 2026-12-04); the session walks those decoded entries as a second source beside `Old`'s runs, so `Dlt`'s values are already deserialized and cost the scan no read of any run.

### How the counters check the rules

The counters count each level separately, together with logical seeks and per-run seeks. DBSP's run cursors count per-run seeks, key decodes, value decodes, and weight decodes of file runs, and the key, value, and weight reads of in-memory runs apart (step 1 of the coding roadmap in history.md). The scan session counts groups, cursor opens, logical seeks and steps, positions reached, payload decodes, and cancelled entries (`SessionCounts`, step 2). The exit checks of steps 2 and 5 assert two things:

- value, weight, and payload decodes from `Old` equal the number of kept old entries, plus the counted cancelled entries;
- key decodes are at most the positions reached, plus one per run per seek.

On the worked transaction, with one group under `Seek` (the session's knob, below), this means seven key decodes (`c5` at open, then `o3`, `l7`, `l8`, `o4`, `l9`, and `c6`), and six value, six weight, and six payload decodes from `Old`. It means no seek: `Old` opens on `c5`, so the pass to `c5`'s prefix finds every run at or past it and moves nothing. The plan expected one logical seek and two per-run seeks, but a seek that moves no run costs nothing and counts nothing. The A/B below pins seeks that do move runs.

## The scan session

One scan session per transaction reads the touched groups for selective routing. It is schema-independent, and it is a cursor over the touched groups of `Old`: it passes the untouched groups, positions once at each touched group, and lets the caller scan the group's range entry by entry, deciding from the folded key alone whether to read an entry's payload. It buffers nothing and calls nothing back: the `on_group` callback of 2026-11-09 and the group buffers are gone (decision of 2026-11-12). Since step 5 the caller is each query's `visit` (Q3's hook, then `reader::route`), which puts each kept entry into the typed readers ([Readers](#readers-step-5)); DBSP's joins evaluate `ΔJ` and `ΔV` (decision of 2026-11-11).

### Inputs

- `Old`, one pinned snapshot, read through `RunMerge`.
- `Dlt`'s decoded entries, ascending by folded key (`DecodedEntry`: the key and its decoded payloads with their weights), the second source of the same `RunMerge`. `reader::capture` builds them from `Dlt` in one pass before the session, only for the streams that some reader drives or reads in the after state.
- The touched groups: a sorted list of group prefixes, the first `1 + root_width` bytes of a key (the tag and value of the root domain). `reader::capture` builds it from `Dlt` in the same pass.
- The index definition `D` (`MergedIndexDefinition`), which supplies the payload decoder (`D::decode_payload(stream_id, bytes)`). The stream id selects the payload type, so decoding needs no `unfold`. The session is bound to `D`: `ScanSession<D>`.
- One knob, below.

A trie has exactly one root domain (decision of 2026-11-09). Two root domains mean two key tries, each stored as its own merged index, and several streams may still reside at the root domain's node. The Java `MergedIndexValidator` rejects any other trie, so `root_width()` is a plain `usize`; it panics on a hand-built trie with no single root, and so does `capture` (decision of 2026-11-10: the compiler's validator is the only trie check).

The groups are inferred from `Dlt`: the group of a `Dlt` key is its first `1 + root_width` bytes. The session needs no list of requests, since a touched customer is exactly a customer with a `Dlt` entry.

### Operations

```text
ScanSession<D>(Old: snapshot, Dlt: [decoded entry] → one RunMerge, touched: [group prefix], pass: Seek|Step)

  NextGroup():                             enters the next touched group g
    Seek: Old.seek(g)                      one logical seek if any source moves
    Step: Old.step() while Old.key() < g   the untouched groups in between are never read

  Key():            the smallest key of Old and Dlt if it starts with g, else nothing     already read; no value or weight
  InOld(), InDlt(): which sources hold the key; DltValues(): Dlt's decoded values there     read nothing
  TakeAndDecode():  Old.take, D::decode_payload(id, bytes) for each of Old's values       id is the last byte of the key
                    (counted); Dlt's values come apart, already decoded
  Step():           Old.step(), and Dlt's cursor if it is at the key
```

The caller's loop is alg:session's, without buffers (each query's `visit` is the body: its hook, if it has one, then `reader::route`):

```text
capture(Dlt)                               touched groups, requests, Dlt's decoded entries
for g in touched:  session.NextGroup()
  while session.Key():                     one contiguous scan of g's range, no skips
    hook(position)                         the query's steps, if any
    route(position)                        keep or not, from the key alone; TakeAndDecode once if kept
    session.Step()
build_deltas(decoded entries)              the driving deltas, consuming the entries
```

The `reject` and `Skip` of the write-up's `alg:skip` are gone with the buffers. Skipping the subtrees that no reader requests inside a touched group is the deferred refinement ([deferred.md](deferred.md#whole-group-over-read-for-narrow-requests)); the cursor's seek makes it a local change.

### Rules the session follows

- A payload is read, weight-summed (`RunMerge::take`), and decoded only when the caller takes the position. A position nobody keeps costs a key decode and a step, nothing more.
- The session decodes no payload of `Dlt`: the capture did, once. `Old`'s values and `Dlt`'s stay apart and unconsolidated, since a join is bilinear (`prop:overlay`): `RunMerge::take` reports them tagged, and `route` gives a before reader `Old`'s and an after reader both (`C⁺`).
- The session does not seek past domains whose streams nobody keeps, such as Q3's invoices. Each such position costs a key decode and nothing else (decision of 2026-11-09).
- A delta-only node, such as `(c5, o5)`, has no entry in `Old`: it is a position of the merged cursor, between the entries of `Old` in key order, and counts in `positions`.

### Knob

`Pass` is the one knob. It is an A/B test with equal outputs.

| Knob | Values | Compares |
| --- | --- | --- |
| `Pass` | `Seek`, `Step` | Passing the untouched groups between two touched ones by one logical seek against stepping through their entries. |

A group read has no exact-key probe (decision of 2026-11-09). A probe of the group's root entry with `seek_key_exact` moves a run whose filter admits the key onto it, but a run whose filter rejects the key stays behind and must be sought anyway, since it can still hold entries below the root. The per-run seeks are then those of a prefix seek, plus the filter checks. The saving of 2026-11-04 holds for path reads only, which take a single record.

### Counters

`SessionCounts` holds:

- `groups`;
- `cursor_opens` (two since measurement version 26: the logical cursor over `Old`'s runs and the one over `Dlt`'s decoded entries, which are in memory; before, the session opened none over `Dlt`);
- `logical_seeks`: seeks that moved some source. A seek that finds `Old` and `Dlt` already at or past its target costs nothing and counts nothing, so a first group that `Old` starts on counts no seek;
- `logical_steps`;
- `positions`: the first key, and each key that a step or seek landed on. A key that some run holds costs one key decode in a file run; a key that only `Dlt` holds is a read of a decoded entry in memory and costs no decode;
- `payload_decodes_old`: one per payload of `Old` at a position that a reader kept; `payload_decodes_dlt`: one per `Dlt` payload decoded for a driving delta or an after reader, filled in by `capture`, which reads `Dlt`;
- `cancelled`: values whose weights cancelled across runs.

DBSP's run cursors count the storage costs: per-run seeks, filtered probes (`filtered_probes`: exact probes that a file run's filters answered with no seek; the filters are the run's key range, checked first, then one membership filter: a Roaring bitmap, which is exact, for integer keys whose span in the run fits in 32 bits, else a Bloom filter, which may answer "maybe" for an absent key; a folded key is a byte string, so the merged index's runs use the Bloom filter; memory runs have no filters), and key, value, and weight decodes. In-memory runs count their key, value, and weight accesses in separate fields, `memory_key_reads`, `memory_value_reads`, and `memory_weight_reads` (see [decisions.md](decisions.md)), by the same rules as the file decodes: a landing reads a key, a value counts once per position, and each weight returned reads a weight. A memory access deserializes nothing, so the two kinds are never added.

Seeks count what the file reader does:

- **Forward.** A `seek_key` that moves counts one seek and one key decode, for the row it lands on. The reader's search (`advance_to_value_or_larger`) compares the target with each probed key where it lies in the block, without deserializing it. A seek whose target is at or below the current key does not move and counts nothing. A predicate seek deserializes each probed key for its predicate, and counts each.
- **Reverse.** On a file run, a reverse seek that lands on a row counts two decodes of its key, or of its value for a value seek. `rewind_to_last_le` deserializes what it finds (`best_match`), and the cursor then deserializes it again (decision of 2026-11-16). A memory run counts one. One real decode goes uncounted: a cursor before its first row stays there after a reverse seek, even when `best_match` found and deserialized a key, and the cursor cannot tell that from a seek that found nothing (pinned by `a_reverse_key_seek_from_before_the_first_row_counts_no_key`). Counting it would need the file reader to report whether `best_match` found a row; no merged-index or Q3 path seeks backward, so the miss reaches no report.
- **What a probe compares.** A probe and a decode see the same bytes. A merged-index key is a `FoldedKey`, the tagged bytes `[tag value]* 0 id` in one `Vec<u8>`. A file run stores every key serialized by rkyv, and rkyv's serialized ("archived") form of a `FoldedKey` is a length followed by those bytes. A probe compares them in place; a decode copies them into an owned `Vec`, which is what `key_decodes` counts. A native run's typed tuple keys are compared field by field in their archived form, in the same way.

### Ownership

| Owner | Holds |
| --- | --- |
| The session | `RunMerge` over `Old` and `Dlt`'s decoded entries, the touched-group list, the knob, and `SessionCounts` |
| The capture, the routing, and the build (`reader::capture`, `reader::route`, Q3's hook, `reader::build_deltas`) | `Dlt`'s decoded entries and the requests; the kept entries as typed rows in the readers, which hold them until `finish`; then the driving deltas, built from the decoded entries |
| DBSP's joins | The evaluation of the delta rules, and derived deltas such as `ΔJ` |
| DBSP's run cursors | The run counters: per-run seeks, key decodes, value decodes, and weight decodes |

## Readers (step 5)

A *reader* is one partner read of one join (decisions of 2026-11-11 and 2026-11-12). It holds the requests of its driving delta, the delta input of the join it serves, and a partner batch holding only the rows that the driving delta requests: the requested slice of the index. The deltas are not the readers': `build_deltas` builds `ΔC`, `ΔO`, and `ΔL` once each, after the scan, from the decoded entries that `capture` made, into the structure that the driver moves to the circuit (a `Delta<R>` per stream-driven reader); the routing does not read them. A reader also declares the state of its partner (`STATE`: `Before` or `After`). Its static plan is a `ReaderDefinition`, in the reader's type:

| Constant or function | Meaning |
| --- | --- |
| `PARTNER_STREAM` | The index stream whose entries the partner batch keeps, or none, when the query's hook builds the rows (`J⁺`) |
| `STATE` | `Before`: `Old`'s values. `After`: `Old`'s and `Dlt`'s, unconsolidated. Read by `route`, so a reader with no stored partner (`J⁺`) declares `Before` and ignores it. |
| `REQUEST_DEPTH` | The number of leading key fields that name the request node: 1 is the group, 2 is `(custkey, orderkey)`. The prefix width follows from the trie (`KeyTrie::prefix_width`). |
| `DRIVING_DELTA` | `Stream(id)`: the `Dlt` rows of one stream, unfolded into a batch the reader owns. `Join`: requests that the query's hook computes, such as the output of a join of other readers' rows (Q3's `L⁻`) or the orders that `ΔO` and the aggregate's groups mention (Q4's `D⁻`); the reader keeps its requests only. A reader with neither a partner stream nor a driving stream names `REQUEST_PATH_STREAM`, a stream on the path to the request node, for its request width. |
| `FILTERS_REQUESTS`, `requests_row` | Optional: whether a row of the driving delta makes a request. The default keeps every row. See [the request filter](#the-request-filter). |
| `unfold`, `unfold_delta` | The functions from an index entry, its unfolded key and decoded payload, to a row of the partner batch and of the driving delta |

Only the requests come from the data. The four Q3 readers:

| Reader | Requests of | Keeps (partner rows) |
| --- | --- | --- |
| `C⁺` (after) | `ΔO` | the customer of each order in `ΔO`, after: `Old`'s row and `ΔC`'s rows, consolidated |
| `O⁻` | `ΔC` | all orders of each customer in `ΔC`, before |
| `J⁺` | `ΔL` | `J` at each `(custkey, orderkey)` of `ΔL`, after, built by the hook |
| `L⁻` | `ΔJ`, requests only | the lines of each order where `ΔJ` has a row, before |

Q12's view `V12 = Orders ⋈ σ(Lineitem)` adds two readers to the same scan, both at depth 2 (`(custkey, orderkey)`) and neither with a hook, since Q12 joins no customer and `ΔV12 = ΔO ⋈ σ(L⁻) + O⁺ ⋈ σ(ΔL)` needs only one partner read per term (`merged-index-col/src/q12.rs`; σ is Q12's predicate with no substitution parameter, [decisions.md](decisions.md#2026-12-04-a-predicate-without-a-substitution-parameter-stays-in-the-maintained-view)):

| Reader | Requests of | Keeps (partner rows) |
| --- | --- | --- |
| `O⁺` (`OrdersAfter`, after) | `ΔL`, the lines that pass σ | the order of each such line, after: `Old`'s row and `Dlt`'s |
| `L⁻` (`LineitemsBefore`, before) | `ΔO` | the lines of each order in `ΔO`, before, each value starting with `l_linenumber`; every line, whether it passes σ or not |

Q4's view `V4`, the orders that have a late line, has a non-join operator in its plan: an `EXISTS`, which Calcite plans as an aggregate over the late lines (`weigh`, DBSP's incremental `aggregate`, and its output `upsert`) joined to `Orders`. The reconstructed circuit keeps those operators and replaces the traces they read, the aggregate's input integral and the upsert's output integral, by readers ([decisions.md](decisions.md#2026-12-08-the-index-supplies-the-state-of-the-exists-operator); `merged-index-col/src/q4.rs`). `ΔW` is the change of each order's late-line count, `ΔD = aggregate(ΔW)`, and `ΔV4 = ΔD ⋈ O⁺ + D⁻ ⋈ ΔO`. Its σ (the late test) and its weight are `Q4Aggregate`'s, an instance of `PerOrderAggregate`, which Q18's `SUM` instantiates too ([merged-index-col/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md#q4-readers-srcq4rs-srcq4)). All three readers are at depth 2:

| Reader | Requests of | Keeps (partner rows) |
| --- | --- | --- |
| `N⁺` (`LateLineCountsAfter`, hook-built, after) | `ΔL`, the late lines | one row `((c,o), ())` per requested order, weighted by its late lines after the transaction: the aggregate's input integral |
| `D⁻` (`LateOrdersBefore`, hook-built, before; `DrivingDelta::Join`) | the orders of `σ_late(ΔL)` and of `ΔO`, which the hook finds in key order | one row `((c,o), ())` of weight 1 per order that had a late line before: the upsert's output integral and the join's trace of `D` (one reader serves both reads of `D` before the transaction, [decisions.md](decisions.md#2026-12-08-the-native-structure-stays)) |
| `O⁺` (`OrdersAfter`, after) | `ΔL`, the late lines | the order of each such line, after: `Old`'s row and `Dlt`'s. `ΔD` exists only in the circuit and the scan meets an order before its lines, so `O⁺` requests every order of `σ_late(ΔL)`, a superset of `ΔD`'s keys, as Q12's `O⁺` does |

*The closing hook.* Q3's hook acts at a parent, before its children. A late-line count is known only after an order's last line, so Q4's hook ([decisions.md](decisions.md#2026-12-08-q4s-hook-computes-the-late-line-counts)) opens an order at its position if `N⁺` requests it or `Dlt` has an order row there (`ΔO`), counts the late lines of `Old` (before) and of `Old` plus `Dlt` (after) at each of its lines, and closes it at the next order, at the next group, or in `ColQuery::finish` after the last group, where it pushes `N⁺`'s row and `D⁻`'s. *The aggregate's reads.* The aggregate reads `N⁺` at each key of `ΔW` and `D⁻` at the same keys (the upsert takes back the old value), both under the `requested_slice` read owner; the join then reads `O⁺` at `ΔD`'s keys and `D⁻` at `ΔO`'s. A late-line count that crosses zero is the only change of `V4` that a line makes: the first late line adds the order, and the last one removes it. The cases are fixtures of `q4/tests.rs`: an order that is deleted with late lines (`D⁻ ⋈ ΔO` removes it, since `O⁺` is empty there), moved to another customer (`V4` has no customer, so the change cancels), or that arrives for orphan lines.

Q12 adds no seeks: every group it touches is a group `Dlt` touches. It adds keepers at positions the scan already visits, so where Q3's `L⁻` and Q12's `L⁻` request the same order, its lines are read and decoded once. Every reader reports the same counters (requests, entries kept, values taken), and each source its requests and the entries its filter dropped ([MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md#report-fields)).

The three phases are the pseudocode of [the implementation](#the-implementation-selective-routing).

Q3's hook computes `J⁺` and `ΔJ` because the generic machinery has no notion of a join (the hook is the design for such terms, [decided 2026-12-07](decisions.md#2026-12-07-terms-over-intermediate-results-stay-hand-written-in-the-querys-hook)). At a customer it forms the customer after (`Old`'s rows plus `ΔC`'s, which are `Dlt`'s values at the customer's entry); at an order it forms `J⁺`'s rows (customer after times order after) where `ΔL` is, and `ΔJ = ΔO ⋈ C⁺ + O⁻ ⋈ ΔC` where `ΔO` or `ΔC` is (`ΔO` is `Dlt`'s values at the order's entry). The hook runs only where one of those applies. A node where the two terms cancel has no row in `ΔJ` and is not requested by `L⁻`, so the requests equal the nodes of the circuit's own `ΔJ`, which is never handed over. Folded keys put a customer before its orders and each order before its lines, so one forward pass knows both terms before an order's lines arrive.

A `RowBuilder` pushes each row straight into DBSP's builder, one batch per slice and one copy per kept row. It takes rows an *entry* at a time: the rows that one folded key yields, which are at most three (an `Old` row, and `Dlt`'s `-old` and `+new`). Within an entry the rows may be reordered and consolidated among themselves (a cancelling pair is dropped, and `Old` plus `-old` plus `+new` is `+new`), because the packed payload bytes do not order like the typed values (little-endian integers, length-prefixed strings). Across entries `(K, V)` must already arrive strictly ascending, which the folded keys' order gives, and the builder errors otherwise: there is no general sort. An entry of more than three rows is an error. This is the user's decision of 2026-11-12 (option 1).

The circuit's input handles take the driving deltas by move (`Delta::into_batch`); no after read shares them, so nothing is cloned. A partner read, called by the join, errors on a delta key outside its reader's requests.

A join with a snapshot reader lets its delta drive and does not sample the partner. Its calls on the partner batch, and its reader callback, are counted under the `requested_slice` read owner, apart from the DBSP operators' own reads of state and deltas.

### The request filter

A view whose query has a predicate with no substitution parameter keeps it ([decisions.md](decisions.md#2026-12-04-a-predicate-without-a-substitution-parameter-stays-in-the-maintained-view)), and the native circuit applies it below the join: Q12's σ filters `ΔL` before the join probes the order. A reader that mirrors that mechanism must not request a partner for a driving row that σ drops. So a reader may filter its requests by the decoded driving row (`ReaderDefinition::requests_row`, with `FILTERS_REQUESTS` set, default: every row passes):

- **Where it runs.** In the capture, which decodes each payload of `Dlt` once. For a reader that filters, the capture unfolds the entry's key and calls the reader's `unfold_delta` on each of the entry's decoded values (the `-old` and `+new` of one folded key); the entry makes a request if any value passes. A reader that keeps every row costs nothing extra.
- **What it drops.** Only requests. The driving delta still holds every row, since it is the circuit's input and the circuit applies σ to it (`q12::join_lineitems_orders` filters `ΔL` before the join). The contract check therefore sees the filtered `ΔL`, whose every key was requested.
- **What it does not gate.** The partner side. σ tests the partner line's own columns, which sit undecoded in `Old`, so `L⁻` keeps every line of a changed order and the circuit's join row function drops the lines that fail σ. The index serves eleven queries with different predicates, so it stores every line; reconstructed decodes all of a changed order's lines to test σ, where native's join trace holds only the lines that passed when they arrived. This is a caveat of a shared index, stated and not worked around.
- **Counters.** Each source counts its own refusals (`SourceCounts::entries_filtered`: the driving entries whose rows all failed), so a report shows how many requests each view's predicate saved. The fields of a row and of `sources` are defined in [MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md#report-fields); sources and their independence are in [view-sharing.md](view-sharing.md#which-reads-share-a-reader).
- **Where changes go.** A predicate with no substitution parameter adds a filtering source to its view's reader and its name to `FILTERING_SOURCES` in `check_manifest.py`; this section keeps the rule only.
- **Tests.** `reader::tests::a_request_filter_drops_the_entries_whose_rows_all_fail_it` (a failing entry makes no request, a mixed pair makes one), `q12::tests::a_line_that_fails_the_predicate_makes_no_request_and_a_mixed_order_requests_once`, and `a_node_that_nothing_requested_is_a_broken_contract`.

### Decoding once for several readers

Several readers can keep the same entry of `Old`: the chain's `O⁻` (requested by `ΔC`) and `O⁺` (requested by `ΔL`) both keep an order that both deltas reach. What the code does today (read on 2026-12-07):

- **Once per position, whole.** `route` asks every reader whether it keeps the entry, from the folded key alone. If some do, it reads and decodes `Old`'s payloads once (`Position::decoded`, which caches), and each keeper unfolds the same decoded payloads into its partner batch. The decode produces the whole payload of the placement (all ten columns of a line item), because `decode_payload` has no column set: a line's long strings (`l_shipmode`) are built even for a reader that reads none of them.
- **Decided 2026-12-07: keep decoding whole payloads.** Decoding only the union of the columns the keepers request is deferred ([deferred.md](deferred.md#decode-only-the-requested-columns)).
- **What building it would take.** The payload codec is generated (`col.mi` through the compiler's emitter), so a column set is a change to the emitter and to every generated module (MI_P's too): a decode that takes a set of columns and a partial payload type that holds only them, each reader declaring the columns its `unfold` reads, and the scan taking the union over the readers whose requests are not empty. A packed field must still be skipped by its width or length, so the saving is the construction and allocation of the unrequested columns, not byte reads. That saving is not measured, and is not claimed.

The library side of both sections is mapped in [merged_index/CLAUDE.md](../../../crates/dbsp/src/trace/merged_index/CLAUDE.md), and the Q3, Q12 and Q4 readers and hooks in [merged-index-col/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md).

## Current implementation against the write-up

This table refreshes `tab:prototype`.

| Aspect | Prototype today | Write-up |
| --- | --- | --- |
| Reads | The readers of every built view, as listed in [merged-index-col/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/merged-index-col/CLAUDE.md); one scan serves all of them, and a read shared by two views is one reader with a source each | Same, for one query |
| `V`'s key | `(custkey, orderkey)`; `J` joins on `(custkey)` and keeps `(custkey, orderkey)` (step 4) | `(custkey, orderkey)` |
| Delta delivery | Each join receives its whole driving delta once, at the transaction's flush; its partner reads are the requested slices (the readers' batches) that one scan filled | Per touched group, from its buffers |
| Base deltas | `build_deltas` builds `ΔC`, `ΔO`, and `ΔL` once from `Dlt`'s decoded entries (phase C, after the scan) into `DrivingDeltas`, which the driver moves to DBSP's `Input` operator handles; `prepare` completes `Dlt` for general changes | The complete changes of the stored entries, `Dlt`, from index maintenance (A2) |
| Versions | `Old` for before reads; `Old` then `Dlt`, unconsolidated, for after reads | Same |
| Owner-key change | `prepare` emits both folded keys of each moved line item, reading its lines from `Old` | Same |
| Cursors and seeks | One session per transaction: one forward cursor over `Old`, a key read at every position of a touched group, each kept entry decoded once, untouched groups passed. The partner reads are the requested slices and open no cursor on the index | Same |
| Key order | Folded byte keys compared as bytes; signed integers in value order, tested | Folded order |
| Counters | `SessionCounts` and the run counters (`index_session_counts`, `index_run_reads.session`). Version 11: the read owner `requested_slice` counts the reconstructed joins' reads of the slices (and, until measurement version 26, the routing's reads of `ΔC` and `ΔO` rows by a forward merge; the routing reads no delta now); `partner_trace` counts native's trace reads, partner sampling included; delta-side reads stay under `query`, labeled "DBSP operator reads"; `delta_ms` books the preparation of the view's transaction delta in the IVM window in both modes, and `forward_ms` keeps only the net-delta read; phase A's `Dlt` reads count under `merged_index`; `collect` captures every owner on the driver's thread (`driver_run_reads`) | Same |

## Design work the write-up leaves to the implementation

These are implementation questions, not algorithm questions:

- **Feeding the view side from `Dlt`.** Done in step 4, and without a row-by-row push since step 5: phase C builds the driving deltas once, from the entries that phase A decoded, and they move whole to the input handles. No driving delta is copied.
- **Terms over intermediate results.** Decided 2026-12-07: they stay hand-written in the query's hook ([decisions.md](decisions.md#2026-12-07-terms-over-intermediate-results-stay-hand-written-in-the-querys-hook)).
- **The cost model.** A logical seek costs one seek per run of the snapshot. Decoding has four levels: key, value, weight, and payload. [No extra decoding](#no-extra-decoding) sets the rules and the counters that check them.
- **The join plan.** The DBSP circuit itself (decision of 2026-11-11); each join's partner read is a typed reader.
- **Workers.** One worker, as decided on 2026-10-12. Sharding by `custkey` is deferred.

## Unconfirmed choices

None open. Each choice says what it is, why, and the alternative it rejects. The user's confirmations are in [decisions.md](decisions.md) (2026-11-13 and 2026-11-16). Not listed: choices that ordinary engineering practice settles, counting rules that only count work done, and the details of applying a minor adjustment the user asked for. `ERROR_VIEW` and the other deferred work are in [deferred.md](deferred.md). Q3's hook is settled: [decisions.md](decisions.md#2026-12-07-terms-over-intermediate-results-stay-hand-written-in-the-querys-hook).
