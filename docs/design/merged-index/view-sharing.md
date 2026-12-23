# Sharing across the views of one index

This page defines what the reconstructed views of one merged index share: their driving deltas, their trie pipelines (the joins along the index's key trie, `W`), their readers, and the tables outside the index that they join above their sort boundaries. COL (Customer > Orders > Lineitem) is the example; its views are named after their TPC-H queries (V3 is Q3's view). It is the framework's one home for sharing, decided on 2026-12-15 while V5 was being planned ([decisions.md](decisions.md#2026-12-15-views-share-whatever-computes-the-same-thing-whatever-their-columns)). Changes to the rule go here; `decisions.md` gets a short dated entry that links the section.

## The rule

Views that compute the same thing share it, carrying the union of the columns they need. A difference in needed columns never blocks sharing.

Native mode already works this way. The SQL compiler's index sharing keeps one `Orders`-by-orderkey trace for V12, V4, and V10 and widens its value to the union of their columns ([CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md#v10-native)). Reconstructed mode does the same, and may share more: sharing a join between two views is a common-subexpression rewrite, which an optimizer can reach, so it stays within the rule that reconstructed mode chooses its own plan ([pipeline-boundary.md](pipeline-boundary.md#each-modes-plan)). Native's V10 plan is bushy and has no `O ⋈ C` join to share with V3; reconstructed V10 shares V3's chain.

This replaces the decision of 2026-12-14 that each view runs its own pipeline. It extends the decision of 2026-12-08 that a reader is shared only between reads of the same relation in the same state ([decisions.md](decisions.md#2026-12-08-the-native-structure-stays)); that rule now applies across views as well as within one view.

## What is shared

| State | Shared by | Columns | Requests or rows |
| --- | --- | --- | --- |
| Driving deltas | Every view: one `ΔC`, one `ΔO`, and one `ΔL`, keyed by full trie path | The union of the views' columns | All rows. A join on a key prefix re-keys with `map_index`, which is stateless and sized by the delta. |
| Trie pipeline | Views whose pipelines are the same join (V3, V10, V5 and V18 share `C ⋈ O ⋈ L`) | The union | A view's predicate sits above the shared `ΔW`. The pipeline's line gate is the OR of the built consumers' predicates. |
| Reader | Reads that match by request node and state ([below](#which-reads-share-a-reader)) | The union | The union of the consumers' requests |
| Off-trie input and its integral (its accumulated state) | Views that join the same off-trie table (Nation: V10 and V5, its value widened to `(n_name, n_regionkey)`) | The union | All rows |

## Which reads share a reader

A `ReaderDefinition` (`crates/dbsp/src/trace/merged_index/reader.rs`) has two sides:

- **The partner side** decides which index rows the reader keeps: `Index`, `PARTNER_STREAM`, `STATE` (`Before` or `After` the transaction), `REQUEST_DEPTH` (and so `Key`), `Val`, and `unfold`.
- **The request side** decides which request nodes it asks for: `DRIVING_DELTA`, `DeltaKey`, `DeltaVal`, `FILTERS_REQUESTS`, `requests_row`, and `unfold_delta`.

**Two reads share one reader if and only if they agree on `Index`, `PARTNER_STREAM` (which must be `Some`), `STATE`, and `REQUEST_DEPTH`.** The stream and the depth together fix the *request node*: the partner's path through its first `REQUEST_DEPTH` fields. On COL's single-path trie, the depth alone names the node. On a trie that branches, it does not.

The two reads may differ in everything else:

- **`Val` becomes the union** of the reads' columns, and each join reads only its own columns.
- **The request side becomes a list of sources**, one for each consumer. A request is a byte prefix of a folded key, cut at the request node, and it does not record which source made it. So any source whose requests are prefixes at the same node can feed the reader. A stream source's path must match the partner's down to the node, which is the check `Reader::new` already makes; it may continue deeper, and its rows are then cut at the node. A hook source (`DrivingDelta::Join`: its requests come from the query's hook during the scan, such as the chain's `ΔJ`) must push prefixes of the node's width; `SourceRequests::request` rejects any other width.
- **Each source keeps its own `Requests` list.** `Requests::push` needs ascending order, but a stream source fills its list at capture and a hook source fills during the scan. The routing asks each list and takes the union.
- **A source is a thin layer over one record set.** The reader holds one partner batch, built once and sealed into one `Arc`, and every view's join reads a snapshot of that same `Arc`, at its own delta's keys; no row is duplicated. A source adds only its request list, its filter (a function pointer to its view's `requests_row`, fixed when the source is added) and its counts (`SourceCounts`: `requests` and `entries_filtered`). A filter drops only its own view's requests, so one view's filter cannot hide another's, and routing keeps an entry if any source requests it. This is tested where it lives (`reader::tests` in DBSP: `a_shared_reader_with_two_stream_sources_keeps_the_union_of_two_readers` and its proptest, `a_stream_source_and_a_join_source_are_answered_as_a_union`, `the_contract_check_accepts_the_requests_of_every_source_and_no_others`), not read from a report.

Code: `PartnerDefinition`, `RequestSource`, and `SharedReader` in `crates/dbsp/src/trace/merged_index/reader/shared.rs` ([its CLAUDE.md](../../../crates/dbsp/src/trace/merged_index/CLAUDE.md#shared-readers-readersharedrs)). Every `ReaderDefinition` is both a partner side and one source by a blanket impl, so a reader with one source works unchanged.

A reader whose rows the hook builds (`PARTNER_STREAM = None`) never shares its partner side with another read, because its rows form a relation that only its hook defines. Its request side may still be a list of sources, one per consumer of that hook: the chain's `J⁺` has one source for V3 and V5 together (every line) and V10's (the returned lines).

### Example: Lineitem before the transaction

COL's shared `L⁻` reads Lineitem before the transaction, with a request depth of 2 (the order). `Old` holds customer 7's orders 70 (lines 1, 2) and 71 (line 1), and customer 9's order 90 (lines 1, 2, 3). One transaction changes customer 7's row and order 90's priority.

| Source | Driving delta | Requests |
| --- | --- | --- |
| The chain (V3, V10, V5, V18), a hook source | `ΔJ = ΔO ⋈ C⁺ + O⁻ ⋈ ΔC`, computed during the scan | `[7\|70] [7\|71] [9\|90]` |
| V12, a stream source | `ΔO`, each row cut at the order | `[9\|90]` |

The reader keeps the six lines under the union of the requests. The chain's join probes `(7,70) (7,71) (9,90)` and reads price and discount. V12's join probes only `(9,90)` and reads the date columns. Before sharing, two readers each copied order 90's three lines; now they are copied once.

The chain's `O⁻` (Orders before, depth 1) and the `O⁺` reader (Orders after, depth 2) cannot share, for two reasons. A request at depth 1, `[7]`, means every order of customer 7, while `[9|90]` means one order. And a run holds one state, so it cannot hold both the old and the new row of order 90.

### COL's shared readers

| Reader | Partner stream, state, depth | Consumers and their sources |
| --- | --- | --- |
| `C⁺` | Customer, `After`, 1 | The chain (V3, V10, V5, V18, V7, V8): a stream source on `ΔO`. V22: its own stream source on `ΔO`, with the same requests (since 2026-12-21). V13: `q13::OrderDriving`, a stream source on `ΔO` with the same requests (since 2026-12-22). |
| `O⁻` | Orders, `Before`, 1 | The chain (V3, V10, V5, V18, V7, V8): a stream source on `ΔC`. V13: `q13::CustomerDriving`, a stream source on `ΔC` with the same requests, and `q13::OrderDriving`, a stream source on `ΔO` (the saturation of its left join), since 2026-12-22. The value is the chain's order columns, with `o_comment` last. |
| `O⁺` | Orders, `After`, 2 | V12: a stream source on `ΔL` with Q12's σ. V4: a stream source on `ΔL` with the late-line predicate. V21: its own source of the same type as V4's (late lines of `ΔL`), since 2026-12-22. The value is `(o_orderdate, o_orderpriority, o_orderstatus)`, the status for V21. |
| `L⁻` | Lineitem, `Before`, 2 | The chain (V3, V10, V5, V18, V7, V8): a hook source (`ΔJ`). V12: a stream source on `ΔO`. V21: the late-line source (`ΔL`) and a stream source on `ΔO`, since 2026-12-22. |
| `J⁺` (request side only) | built by the chain's hook | V3, V5, V18 and V8: one stream source on `ΔL`, every line (V8's σ tests the order's date, which no line source sees, so it applies above `ΔW`). V10: a stream source on `ΔL` with V10's σ. V7: a stream source on `ΔL` with V7's σ on `l_shipdate`. |

V4's `N⁺` and `D⁻`, V18's `S⁺` and `Q⁻`, and V22's `N⁺` and `D⁻`, have no second consumer.

### MI_P's shared readers

V14 and V19 are the same join, `L ⋈ P` on `partkey`, so they share both of its readers. V17 starts with the same join, `J₁ = L ⋈ P`, and names V14's sources, as V5 names V3's on COL. V19's constant predicate, on Lineitem alone, is its `P⁺` source's filter and its join's residual test, as V12's is on COL. V20, V16 and V2 are `PS ⋈ P` on `partkey`, and V9 ends with `⋈ P`, so they share `P⁺` with the others: the reads agree on the stream, the state, and the depth, and differ only in what drives them. Code: `merged_index_p::mip_views`.

| Reader | Partner stream, state, depth | Consumers and their sources |
| --- | --- | --- |
| `P⁺` | Part, `After`, 1 | V9, V14 and V17: one stream source on `ΔL`, every line. V19: a stream source on `ΔL` with Q19's line predicate. V2, V9, V16 and V20: one stream source on `ΔPS`, every row. |
| `L⁻` | Lineitem, `Before`, 1 | V14, V17 and V19: one stream source on `ΔP`, every row. |
| `PS⁻` | Partsupp, `Before`, 1 | V2, V16 and V20: one stream source on `ΔP`, every row. |

V17's `S⁺`, `A⁻`, `A⁺` and `J₁⁻`, which its hook builds, have no second consumer. `A⁺` has two sources, `ΔL` and `ΔP`, since `ΔJ₁` has rows at the parts of both.

V9's `PS⁺` and `L⁻`, of depth 2, and `J₁⁻`, which its hook builds, have no second consumer either. Its `L⁻` agrees with the shared one on the stream and the state but not on the depth: it asks for the lines of single supplies, and a depth-1 reader would keep those of whole parts.

V2, V16 and V20 also share the join itself, `W = PS ⋈ P`: the circuit has one, whose row holds the three views' columns (`q20::SuppliedPart`). V20 projects `ΔW`. V9 joins in the workbook's order, `(L ⋈ PS) ⋈ P`, so it shares `P⁺` but no join (`q9::join_lines_supplies_parts`).

**V2 and V16 share the stored `W` too.** Both join Supplier on `ps_suppkey` above the boundary, so `ΔW` is re-indexed once, with the union of their columns, and its integral is stored once. V16's antijoin and V2's join both read it, through one `shared_pipeline_output` handle ([pipeline-boundary.md](pipeline-boundary.md#the-boundary-join)), and both read one Supplier input with the union of their columns. V16 reads the brand, the type and the size, and V2 also the part's key and manufacturer and the supply's cost; a build with either of them stores all six. V9's stored `W` is another: it has a row per line item, keyed by `l_orderkey`. V9 shares Supplier's input and trace with V2 and V16, and Nation's with V2.

Native shares indexes too, but not the join. V2, V9, V14, V16, V17, V19 and V20 read one Part index, V9, V16 and V20 one Partsupp index, and V14 and V17 one Lineitem index, each widened to the union of their columns. V9, V16 and V20 each have their own `PS ⋈ P`, and V2, which joins Supplier first, has none. The compiler pushes V19's line predicate below its join, so V19 has a filtered trace of Lineitem of its own.

### V5 shares V3's every-line source

Decided 2026-12-16: V3 and V5 name the same static source on `J⁺` (`q3::LINE_CONSUMERS`), because both ask for every line's order. A source makes requests at a node and does not record its consumer, so two identical sources would only repeat the same prefixes. The cost is that `sources` on `J⁺` has two keys, `V3+V5` and `V10`, and no per-view count for V3 and V5 apart. With V3 or V5 built the line gate is none; V10 alone still gets σ.

### V18 shares the every-line source

Decided 2026-12-18 (the V18 plan, [col-ivm/DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-18-q18-is-the-sixth-view)): V18's row in `q3::LINE_CONSUMERS` names the same `EVERY_LINE` as V3 and V5, because V18 asks for the order of every line of `ΔL` too. `sources` on `J⁺` then has the keys `V3+V5+V18` and `V10`; the Mac pilot of 2026-12-18 reported 10 requests for the first and 4 for `V10`'s. The line gate is none whenever V3, V5, V18 or V8 is built.

### The line gate is the OR of the predicates

Decided 2026-12-21 (adding V7 and V8): the chain's gate on `ΔL` is the OR of the built consumers' predicates (`q3::LineGate`, built by `q3::line_gate`), which is also the union of the requests of `J⁺`'s sources. Each source keeps its own predicate, since version 33 made the sources independent (each has its own request list and filter), so the gate adds nothing a source does not ask for. With V3, V5, V18 or V8 built the gate is none, because they ask for every line's order; V10 alone gets σ_returnflag, V7 alone σ_shipdate, and V10 with V7 either. `sources` on `J⁺` then has the keys `V3+V5+V18+V8`, `V10` and `V7`. `q3::or_of_predicates` no longer panics.

The stored `W_s`, which V5, V7, and V8 share, carries the chain's rows. When V7 is stored beside V10, whose returned lines the chain also emits, `q3::stored_w_gate` narrows what enters `W_s` to the OR of the stored views' predicates; otherwise it is none ([pipeline-boundary.md](pipeline-boundary.md#the-boundary-join)). V7 and V8 share V5's stored `W` as the sharing rule requires.

## The view set

A source, a predicate, or a pipeline consumer whose view is outside the build's view set ([decisions.md](decisions.md#2026-12-14-one-views-cost-comes-from-a-build-time-view-set)) contributes nothing. A source of a view outside the set is never registered: each view's query registers its sources when it is built, and a query of a view outside the set is not built, so a shared reader has exactly the sources of the built views (there are no disabled sources). The OR of the predicates and the union of the requests cover only the built views, and the circuit's gate and the chain's line sources come from one list of the built consumers.

The union of columns is static, so it does not narrow for a subset. Native's view tables in `q3.sql` do not narrow either, so both modes carry the same caveat. When a view's marginal cost comes from the full set against the set without it, the views that remain still carry the dropped view's columns.

## Counters

A shared reader's work is shared, so it is not split by view. `reader_counts` reports one row per reader, labeled with the views it serves, such as `O+` under `V12+V4`. Its `requests` (the union of the sources), `keys_kept`, and `values_taken` are never divided among the views. Only `sources` is split (measurement version 33; decided 2026-12-19): for each consumer's own source, the requests it makes before the union and the entries its own filter dropped, exact because each source keeps its own list and its own filter. A row has no `entries_filtered` of its own, since it is the sum of its sources'; the manifest check asks that each filtering source's filter fired, not that one view's filter did not hide another's, which the structure rules out. A consumer is a source, not a view, so the chain's source on `L⁻` is reported once as `V3+V10+V5+V18`. One view's cost still comes from the build-time view set. The report's field definitions are in [MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md#report-fields), and the manifest rules in `check_manifest.py`'s docstring.

Measurement version 30 brings this to the Q3 driver: the reconstructed image sources change, so its images are rebuilt; native is unchanged; reader counts and run counters do not compare with version 29's ([col-ivm/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md)).
