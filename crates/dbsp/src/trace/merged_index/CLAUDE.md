# Merged-index library (`crates/dbsp/src/trace/merged_index/`)

The schema-independent part of the merged index: everything a second index (MI_P) reuses unchanged.
A merged index stores several relations in one sorted run, under folded keys; an index-specific
crate (Q3's is `sql-to-dbsp-compiler/experiments/merged-index-col/`) supplies the trie, the payload
types, and any join hook. Design: [general-definition.md](../../../../../docs/design/merged-index/general-definition.md).
Batch layout and reads: [storage-layout.md](../../../../../docs/design/merged-index/storage-layout.md).
Algorithm of the scan and the readers: [shared-traversal.md](../../../../../docs/design/merged-index/shared-traversal.md).
Rules for any index and experiment: the root `CLAUDE.md` and `sql-to-dbsp-compiler/experiments/CLAUDE.md`.

## Map

| Piece | File and symbols |
| --- | --- |
| Key trie | `trie.rs`: `KeyTrie`, `Node`, `Placement`, `Domain`, `PlacedIndex` |
| Order-preserving key encoders | `ordered.rs` (`OrderedKey`), `mod.rs` (`KeyEncoder`, `KeyDecoder`) |
| Packed payload encoders | `packed.rs`: `PackedField`, `PayloadEncoder`, `PayloadDecoder` |
| Folded keys, definition trait | `mod.rs`: `FoldedKey`, `MergedIndexDefinition`, `prefix_successor` |
| Merged-index batches | `batch.rs` (schema-independent; layout in storage-layout.md) |
| Merging cursor | `run_merge.rs`: `RunMerge` |
| Scan session | `session.rs` (tests in `session/`): `ScanSession`, `Pass`, `SessionCounts` |
| Generic readers | `reader.rs` (tests in `reader/`) |
| Shared readers (several views, one reader) | `reader/shared.rs`: `PartnerDefinition`, `RequestSource`, `SharedReader`, `SourceRequests`, `SealedSharedReader`, `SealedPartner` |
| A query's transaction state | `transaction.rs`: `TransactionViews` (`partner` and, for keys that are not a delta snapshot, `partner_for_keys`), `Published`, `SessionReads`, `measure_collection`, `consolidate`, `multiply_weights` |
| Test helpers | `testing.rs` (`check_against_trie` ties the generated fold constants to the trie) |

## The key trie

`KeyTrie` is a static Rust value that mirrors the spec and stores nothing derivable: no indices,
parent links, tags, ids, or paths. Each query walks it in pre-order.

```rust
pub struct KeyTrie {
    pub name: &'static str,
    pub domains: &'static [Domain],   // column membership and the encoded byte width
    pub children: &'static [Node],    // the root's children; the root is implicit
}

pub struct Domain {
    pub name: &'static str,
    pub members: &'static [ColumnRef], // the (relation, column) members
    pub width: usize,                  // byte width of the encoded value (OrderedKey::WIDTH)
}

pub struct Node {
    pub domain: &'static str,         // the edge into this node, by domain name
    pub placements: &'static [Placement],
    pub children: &'static [Node],
}

pub struct Placement {
    pub relation: &'static str,
    pub via: &'static [Via],          // Via { domain, relation }
    pub payload: Payload,             // All, or Columns(names); metadata only
}
```

- `placements()` returns each placement with its id (visit position + 1) and path of domain names;
  `domain_tag(name)` is the position of the domain's first appearance, + 1.
- `root_width()` is the byte width of the one root domain. A key's group is its first
  `1 + root_width()` bytes (tag and value). `prefix_width(stream_id, depth)` gives a request
  prefix width: depth 1 is the group.
- A trie has exactly one root domain. Two root domains mean two key tries, each stored as its own
  merged index. Several streams may reside at the root node.
- The Java `MergedIndexValidator` enforces this and is the only trie check (decision of 2026-11-10).
  `root_width`, `placements`, `key_columns`, and `capture` panic on a hand-built trie that breaks it.

## Keys, payloads, folding

- A folded key is `[tag value]* 0 id` in one `Vec<u8>` (`FoldedKey`); its byte order is the query
  order. Each domain's value is encoded by an order-preserving `OrderedKey` encoder of fixed width.
- A payload is packed bytes (`PackedField`, `PayloadEncoder`, `PayloadDecoder`); the bytes do not
  order like the typed values (little-endian integers, length-prefixed strings). The stored value is
  opaque and readable only with its key: the id (last key byte) selects the payload type.
- `MergedIndexDefinition` (implemented by the generated module) supplies `TRIE`, `fold`, `unfold`,
  and `decode_payload(stream_id, bytes)`. Folded keys are unique because of the base tables'
  primary keys.
- `prefix_successor(prefix)` is the smallest byte string above every key with that prefix (none for
  an all-`0xff` prefix); a group read seeks to it.

## `RunMerge`

A merging cursor over the runs of one index snapshot and, optionally, the decoded entries of `Dlt`
(`RunMerge::with_delta`; `RunMerge<'a, P>` is generic over the decoded payload type, `()` with no
delta). `step` and `seek` read no value or weight; `key` is the smallest key of both sources,
already read. A key that only `Dlt` holds is a position like any other (`holds_old`, `holds_delta`,
`delta_values` say which source holds it and read nothing). `take` is tagged (`Taken::Old`,
`Taken::Dlt`): it sums the runs' weights per value, counts the values that cancelled, and hands
over `Dlt`'s decoded values apart and unsummed with `Old`'s, since the after state is the
unconsolidated sum (`prop:overlay`). Untouched positions therefore cost a key decode and nothing
else, and a position that only `Dlt` holds costs no run read.

`seek_group(prefix)` (with `RunMerge::with_group_prefix`) asks each run behind the group whether it
can hold it (`Batch::maybe_contains_prefix`) and parks those that cannot; `key` then ends at the
group's end. An index's runs get the prefix filter through `batch::index_factories(&TRIE)`, whose
spec is `KeyTrie::root_prefix_spec()`; use the same factories for the spine and for
`batch::build_batch_in`. `ScanSession` seeks every group with `seek_group`, probing the prefix of
the snapshot's `filter_spec`; a spine without one is sought run by run, as before.

`RunMerge::with_readahead(snapshot, group_prefix, delta, Option<GroupReadahead>)` opens each run's
cursor with the touched groups as intervals `[g, prefix_successor(g))`, so a run's file cursor asks the
device for the blocks of those groups ahead of itself, into the buffer cache (window per run and per
column; [batched-partner-reads.md](../../../../docs/design/merged-index/batched-partner-reads.md)).
`GroupReadahead::for_groups(groups, window)` builds it; a window of 0 is none, and `with_delta` is
`with_readahead` with none. The cursors still do every counted read.

## `ScanSession<D: MergedIndexDefinition>`

One session per transaction: a cursor over the touched groups of `Old` and of `Dlt`'s decoded
entries, schema-independent and bound to its definition (`D::TRIE`, `D::decode_payload`). It
buffers nothing and calls nothing back. It decodes nothing of `Dlt`:
`ScanSession::new(old, dlt_decoded, touched, pass)` takes the decoded entries and the sorted
touched group prefixes that `reader::capture` built.

| Operation | Effect |
| --- | --- |
| `next_group` | Positions at the next touched group, once per group |
| `key` | The merged key if it starts with the group, else nothing; no value or weight read |
| `in_old`, `in_dlt`, `dlt_values` | Which sources hold the key, and `Dlt`'s decoded values there; no read |
| `take_and_decode` | Sums `Old`'s weights and decodes its payloads (`Decoded.old`); hands over `Dlt`'s decoded values apart (`Decoded.dlt`). The caller calls it only for a kept entry |
| `take_undecoded`, `decode` | The same in two halves: read `Old`'s payloads as bytes with their summed weights (`Undecoded`, no decode), then decode them if a party asks. `Position::old_weight` uses the first to count entries (Q22's orders) without a payload decode, and a later `Position::decoded` the second |
| `step` | Next entry; the range is scanned contiguously, with no skips |

`ScanSession::with_readahead(old, dlt, touched, pass, window)` is `new` with a read-ahead window (`new` is
window 0). The window of a COL transaction is `TransactionViews::readahead_window`, set by the driver
(`ColViews::set_readahead_window`), because the scan runs on the driver's thread, where dev tweaks are not
readable. Tests: `a_session_with_read_ahead_reads_what_one_without_reads`,
`a_run_that_holds_none_of_the_touched_groups_requests_no_blocks`.

- `Pass::{Seek, Step}` is the one knob: pass the untouched groups between two touched ones by one
  logical seek, or by stepping through their entries. A group read has no exact-key probe.
- `SessionCounts`: `groups`, `cursor_opens` (two: `Old`'s runs and `Dlt`'s decoded entries),
  `logical_seeks`, `logical_steps`, `positions` (keys of either source; one that only `Dlt` holds is a
  memory read, no key decode), `payload_decodes_old` (kept entries of `Old`), `payload_decodes_dlt`
  (filled in by `capture`), `cancelled`.

## Generic readers (`reader.rs`)

A reader is one partner read of one join: its `Requests` (sorted folded-key prefixes of its driving
delta's keys, with a forward pointer) and a partner batch holding the requested slice of the index.

| Symbol | Role |
| --- | --- |
| `ReaderClass`, `JoinPartner`, `AggregateInput<W>`, `ZSetInput` | The types of a kind of reader: the partner batch (`OrdIndexedZSet`, or native's key-only `OrdWSet` for an aggregate's input, and `OrdZSet` for `distinct`'s), its builder, and its weight; each definition names one with `type Class` ([reader-classes.md](../../../../../docs/design/merged-index/reader-classes.md)) |
| `ReaderDefinition` | Static plan: `Class`, `PARTNER_STREAM` (or none), `STATE` (`PartnerState::Before`: `Old`'s values; `After`: `Old`'s and `Dlt`'s), `REQUEST_DEPTH`, `DRIVING_DELTA`, `unfold`, `unfold_delta`; optionally `FILTERS_REQUESTS` with `requests_row`, a filter over the decoded driving row (default: every row; decision of 2026-12-07); `REQUEST_PATH_STREAM`, for a reader with neither a partner nor a driving stream, to give its request width (Q4's `D⁻`, decision of 2026-12-08) |
| `DrivingDelta::{Stream(id), Join}` | `Dlt` rows of one stream, or requests that the index-specific hook computes during the scan (`Reader::request`): the output of a join (Q3's `L⁻`) or the orders that two sources mention (Q4's `D⁻`) |
| `Delta<R>` | The driving delta; owned by the caller of `build_deltas`; `into_batch` moves it out |
| `capture` | Reads `Dlt` once: touched groups, requests (through `DeltaReader`, implemented by `Reader`), and one decode per payload of each stream that some reader drives or reads in the after state; returns the decoded entries in `Captured` |
| `build_deltas` | After the scan: consumes the decoded entries one at a time into the driving deltas (`DeltaSink`, implemented by `Delta`) |
| `route` / `Position` | Offers each position (a key of `Old`, of `Dlt`, or both) to the stored readers by folded key alone; reads and decodes `Old`'s payloads once, unfolds the key once, and gives each keeper its state's values (a before reader never keeps a key `Old` lacks). `Position::dlt` shows `Dlt`'s values without reading `Old`; `Position::old_weight` gives `Old`'s net weight at the key without a payload decode |
| `RowBuilder<C, K, V>` | Pushes rows straight into the class's DBSP builder an entry at a time (at most three rows of one folded key; reorders and consolidates within an entry, errors on entries out of order; no general sort; user decision of 2026-11-12) |
| `Reader::into_sealed`, `SealedReader` | The finished requests and partner batch, `Sync`, so joins read with no lock |
| `ReaderCounts` | Per reader and transaction: requests, driving entries the request filter dropped, entries kept, values taken (a decode shared by several readers counts for each that took it). `Reader::counts`, `SealedReader::counts` |

A partner read errors on a delta key outside its reader's requests.

### Shared readers (`reader/shared.rs`)

A `ReaderDefinition` has two sides, and views that agree on the partner side can share one reader
([view-sharing.md](../../../../../docs/design/merged-index/view-sharing.md#which-reads-share-a-reader)).
`PartnerDefinition` holds the partner side (`Index`, `Key`, `Val`, `PARTNER_STREAM`, `STATE`,
`REQUEST_DEPTH`, `REQUEST_PATH_STREAM`, and `unfold_partner`). `RequestSource` holds the request side
(`DeltaKey`, `DeltaVal`, `DRIVING_DELTA`, `FILTERS_REQUESTS`, `requests_row`, `unfold_delta`). Both
have a blanket impl for every `ReaderDefinition`, so `Reader`, `SealedReader`, and every existing
definition are unchanged. A new definition implements only the side it describes. The partner side's
`unfold` is named `unfold_partner` so that a concrete call `Type::unfold(..)` on a `ReaderDefinition`
stays unambiguous when `PartnerDefinition` is in scope; `Type::unfold_delta` and the constants are
not renamed, so qualify them (`<Type as ReaderDefinition>::unfold_delta`) when both traits are in
scope.

- `SharedReader<P: PartnerDefinition>` keeps one partner batch and a list of sources. `add_source::<S>()`
  checks the source as `Reader::new` checks a definition (a stream source's path equals the partner's
  down to the request node) and returns a `SourceId`. A view outside the build's view set adds no
  source, and the generic layer never sees the view set. The caller passes `sources_mut()` to
  `capture` (each `SourceRequests` is a `DeltaReader`) and the reader itself to `route` (it is a
  `StoredReader`).
- Each source keeps its own `Requests` list, since `Requests::push` needs ascending order and a stream
  source fills at capture while a join source (`SourceRequests::request`, which checks the prefix has
  the node's width) fills during the scan. `has`, `has_below`, and `contains` answer with the union.
- The row types of a source are erased where the generic layer meets them: only its request filter is
  needed, and it is a function pointer built at `add_source`. The typed driving delta stays a `Delta<S>`
  that the caller owns, one for each stream source (`Delta` accepts any `RequestSource`).
- Counters: `SharedReader::counts` is a `ReaderCounts` for the shared work (`keys_kept`,
  `values_taken`, the distinct requests of the union, `entries_filtered` summed), and `source_counts`
  is a `SourceCounts` (`requests`, `entries_filtered`) for one source's own requests and filter.
  The partner batch is one `Arc`, shared by every source; a source is a thin layer (request list,
  filter, counts), so one source's filter cannot hide another's. The driver's report gives
  `sources` and drops the summed `entries_filtered` (fields: [MEASUREMENT.md](../../../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md#report-fields)).
- `SealedSharedReader` is the sealed form. `SealedPartner` (implemented for `SealedReader` and
  `SealedSharedReader`) is what `TransactionViews::partner` and `require_requested` take, so the contract
  check accepts a key requested by any source and rejects the rest.

Tests: `reader::tests::shared_readers` (union equals two separate readers, also as a proptest; a
stream and a join source; the checks at `add_source` and `request`; the contract
check).

The request filter (`requests_row`) runs in `capture`, which unfolds the entry's key and calls `unfold_delta` on each decoded value only for a reader that sets `FILTERS_REQUESTS`; an entry makes a request if any value passes. It drops requests, not driving-delta rows ([shared-traversal.md](../../../../../docs/design/merged-index/shared-traversal.md#the-request-filter)). A position's payloads are decoded once whole, whatever the number of keepers, not as the union of their requested columns ([decoding once](../../../../../docs/design/merged-index/shared-traversal.md#decoding-once-for-several-readers)). Tests: `reader::tests::a_request_filter_drops_the_entries_whose_rows_all_fail_it` and `a_reader_counts_the_keys_it_kept_and_the_values_it_took`.

A reader's value must start with the trie's path fields below its request node, in trie order: its builder requires rows in ascending value order within a key, and the index delivers them in path order. MI_P's Lineitem value under `partkey` therefore starts with `l_suppkey` (the proptest of `merged-index-p/src/q14/tests.rs` found the bug without it).

Reused as is: `ReaderDefinition`, `Requests`, `capture`, `route`, `RowBuilder`, sealing. The
before and after state is generic since measurement version 26 (decision of 2026-12-04): an after
reader needs no hook, since `route` gives it `Old`'s values and `Dlt`'s. An index-specific hook is
needed only where rows are combined by a join rather than copied. Q3's hook (`Q3Query::visit` in
`merged-index-col/src/q3.rs`) computes `J` (the customer after times the order after, and `ΔJ`);
MI_P's Q14 and COL's Q12 need none. COL's Q4 has a hook that closes its parent after the last child (`merged-index-col/src/q4.rs`, with `ColQuery::finish`). Decided 2026-12-07: such terms over intermediate results stay
hand-written in the query's hook ([decisions.md](../../../../../docs/design/merged-index/decisions.md#2026-12-07-terms-over-intermediate-results-stay-hand-written-in-the-querys-hook)).

## Test filters

From the repository root, with `cargo +1.96.1 test --offline -p dbsp --lib <filter>`:

- `merged_index` (everything here), `merged_index::run_merge`, `merged_index::session`,
  `merged_index::reader`.
- Index-specific tests (readers on the worked transaction, A/B of the passes) live in
  `merged-index-col/src/q3/tests.rs`.
