# Reader classes

This page defines what a reader's class is, why there are two, and how a new reader picks one. It is the framework's one home for the reader's output types, decided on 2026-12-18 while V18 (TPC-H Q18) was being planned ([decisions.md](decisions.md#2026-12-18-readers-come-in-classes)). Changes to the rule go here; `decisions.md` has a short dated entry that links this page.

## Why a reader has a class

A reader fills a batch that a DBSP operator reads in place of the operator's own trace. Until V18, every reader's batch was an `OrdIndexedZSet<K, V>` with `ZWeight` weights, because the readers were built for join partners, and DBSP's joins read indexed Z-sets. V4's aggregate bent to that shape: the fork's typed swap fixed the aggregate's input integral to an `OrdIndexedZSet<K, ()>` and relaxed `dyn_weigh_generic` to allow it.

V18's aggregate sums decimals. Native's `aggregate_linear` weighs each line into an `OrdWSet<K, A, DynWeight>`, where the accumulator `A` is a `Tup3` (the sum, and two counts), so the input integral is key-only records whose weight is `A`. A reader of `ZWeight` records cannot hold it. The fix is to take native's own batch type for such a reader, and not to invent weight machinery of our own.

## The class

A **class** supplies the types that are specific to a kind of reader (`ReaderClass<K, V>` in `crates/dbsp/src/trace/merged_index/reader.rs`):

- `Weight`: the weight that a row carries, and that the reader's `push_row` takes.
- `Batch`: a DBSP typed batch of rows `(K, V)` with that weight, which the operator reads as it is.
- `Builder`: DBSP's own builder of that batch, with the calls that push a value, close a key, and finish. Only a class knows how its rows erase into the batch's dynamic types.
- `weight_of_index_entry` and `sum`: what an index entry's `ZWeight` becomes (a class whose rows only a hook builds refuses it), and how the builder adds two weights of one row within an entry.

A `ReaderDefinition` names its class (`type Class: ReaderClass<Self::Key, Self::Val>`), and `PartnerDefinition` of the shared readers does too. The index's own records are unchanged: `(key, payload, ZWeight)`, merged by the LSM tree as before. A class only decides the type of the *partner batch* that a reader builds from them, or that its hook builds.

| Class | `Batch<K, V>` | `Weight` | Readers |
| --- | --- | --- | --- |
| `JoinPartner` | `OrdIndexedZSet<K, V>` | `ZWeight` | `C⁺`, `O⁻`, `J⁺`, `O⁺`, `L⁻`, `D⁻` and `Q⁻` (the output integral of an aggregate's upsert, which a join also reads), MI_P's `P⁺`, `L⁻` and `PS⁻`, V17's `A⁻` and `J⁺`, and the readers of the tests |
| `AggregateInput<W>` | `OrdWSet<K, W, DynWeight>` (`V = ()`) | `W` | `N⁺` (`W = ZWeight`) and `S⁺` (`W = Tup3<SqlDecimal<38, 2>, i64, i64>`); Q21's `N⁺` (`W = Tup2<i64, i64>`, the total `(n_other, late_other)`) |
| `ZSetInput` | `OrdZSet<K>` (`V = ()`) | `ZWeight` | Q21's `LO⁻`, `distinct`'s input integral (`distinct` needs a batch type that matches its input, an `OrdZSet`; since 2026-12-22) |

`AggregateInput<W>` is native's own type for an aggregate's input integral (`IncAggregateLinearFactories::aggregate_factories` is an `IncAggregateFactories<OrdWSet<I::Key, R>, …>`, and the typed `weigh` returns an `OrdWSet<Z::Key, T, DynWeight>`). It holds no value, so the class accepts only a unit `V`: Rust's trait system refuses a definition that pairs `AggregateInput` with another value type.

## What stays outside the class

Constants stay on the definitions: `STATE`, `PARTNER_STREAM`, `REQUEST_DEPTH`, `DRIVING_DELTA`. The per-order aggregate's generic definitions ([CIRCUIT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CIRCUIT.md)) already fix them for `N⁺`/`S⁺` and `D⁻`/`Q⁻`. The driving deltas are not classed: a driving delta is always a join's input indexed Z-set.

Each existing definition adds one line, `type Class = JoinPartner;`. Stable Rust has no associated-type defaults, and two blanket implementations of `ReaderDefinition` (one per class) would overlap, so a default cannot save the line.

## One code path with native

The reconstructed aggregate is DBSP's own: `dyn_aggregate_linear_with_snapshot_readers` builds `weigh`, `AggregateIncremental` and `Upsert`, as `aggregate_linear` does, and the typed swap `aggregate_linear_postprocess_with_snapshot_readers` is generic over the accumulator (`A: DBWeight + MulByRef<ZWeight>`, as native's `aggregate_linear_postprocess_persistent` is). Its input integral is `OrdWSet<K, A, DynWeight>`, native's exact type, for V4 (`A = ZWeight`) as well as V18. The fork's relaxation of `dyn_weigh_generic` and of `WeightedCount` (values of any type) is reverted, since nothing else uses it.

One consequence: an in-memory key-only batch counts no run reads, whereas an indexed Z-set does (`crates/dbsp/CLAUDE.md`, "Run counters"). The aggregate's input integral therefore adds no `requested_slice` reads in memory, as native's own input trace adds none; the output integral and every join partner count as before.

## Adding a class

A new class is a type that implements `ReaderClass<K, V>` for the rows it takes: its batch, its builder calls, and the two weight functions. Add its row to the table above. A class is warranted only when an operator reads a batch type that `JoinPartner` cannot be (a different weight, or no value). A reader of another operator's state (a window, a `MAX`) will say which.

Tests: `reader::tests` (`an_aggregate_input_reader_builds_native_key_only_records_with_a_tuple_weight`, `an_aggregate_input_reader_refuses_rows_out_of_order_and_stored_entries`) and the generic swap against native's `aggregate_linear` with a `ZWeight` and a `Tup3` accumulator (filter `supplied_snapshot_aggregate`).
