# Decisions

This file records the user's confirmed decisions for the merged-index prototype that apply to any merged index or IVM harness: the key trie and spec syntax, the emitter, encodings and storage, the scan session and readers, the one runtime, the accounting rules, and the process and terminology. Each entry is dated. A "decision" that appears elsewhere in these docs without an entry in this file or in [DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md) is unconfirmed.

Split rule (user decision of 2026-11-17): decisions are split by owner. Generic design and process decisions stay here. Decisions specific to the Q3 harness and its measurement (the Linux arms, the SSD and hard disk, images, inputs, counters as measured, the smoke defaults, the `measure.py` gates, the hand-written Q3 view circuit, `delta_ms`, and so on) are in [DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md). When in doubt, an entry stays here, so that a rule that will bind a new index (MI_P) stays findable from the design directory.

Entries come from two sources:

- the user's answers during the documentation review of 2026-10-12;
- dated user directives in the former `history/architectural-note-rewrite.md` and `slides-oct-8/advisor-working-style-2026-10-08.md`, both now archived under `TRASH/`.

Terminology: entries before 2026-11-11 say "front coding" for the key encoding of `--front-code-byte-keys`; the user renamed it "prefix truncation" on 2026-11-11. The code's identifiers keep the old name.

Entries are sorted by date, ascending.

## Topic index

- **Trie and spec syntax:** [2026-09-28: Maintained views exclude selection predicates](#2026-09-28-maintained-views-exclude-selection-predicates); [2026-09-28: Merged-index keys are folded byte strings in flat key-value storage](#2026-09-28-merged-index-keys-are-folded-byte-strings-in-flat-key-value-storage); [2026-10-12: No folded-key uniqueness validator](#2026-10-12-no-folded-key-uniqueness-validator); [2026-10-16: "Key level" and "value level", not "column 0"](#2026-10-16-key-level-and-value-level-not-column-0); [2026-10-16: Merged indexes are declared as key-trie specs](#2026-10-16-merged-indexes-are-declared-as-key-trie-specs); [2026-10-16: The static trie is a nested literal](#2026-10-16-the-static-trie-is-a-nested-literal); [2026-10-16: Key fields are fixed-width and NOT NULL](#2026-10-16-key-fields-are-fixed-width-and-not-null); [2026-10-16: The first scope is the definition](#2026-10-16-the-first-scope-is-the-definition); [2026-10-16: Hand-written prefix names match the emitter's](#2026-10-16-hand-written-prefix-names-match-the-emitters); [2026-10-20: Views cannot be placed, for now](#2026-10-20-views-cannot-be-placed-for-now); [2026-10-20: Placements come before child nodes in a spec](#2026-10-20-placements-come-before-child-nodes-in-a-spec); [2026-10-20: Spec names are unquoted SQL identifiers](#2026-10-20-spec-names-are-unquoted-sql-identifiers); [2026-10-20: The spec flags arrive with the emitter](#2026-10-20-the-spec-flags-arrive-with-the-emitter); [2026-10-20: Generated names come from the spec](#2026-10-20-generated-names-come-from-the-spec); [2026-10-20: Index-id constants are named `INDEX_ID_`](#2026-10-20-index-id-constants-are-named-index_id_); [2026-10-20: Generated structs get plain derives](#2026-10-20-generated-structs-get-plain-derives); [2026-10-20: Payloads must be packable, and a trie must place something](#2026-10-20-payloads-must-be-packable-and-a-trie-must-place-something); [2026-10-20: The emitter checks generated Rust names](#2026-10-20-the-emitter-checks-generated-rust-names); [2026-10-20: The generated `unfold` reports an "unknown index id"](#2026-10-20-the-generated-unfold-reports-an-unknown-index-id); [2026-11-09: Generated names fail fast](#2026-11-09-generated-names-fail-fast); [2026-11-09: Each generated circuit has its own module](#2026-11-09-each-generated-circuit-has-its-own-module); [2026-11-09: A key trie has exactly one root domain](#2026-11-09-a-key-trie-has-exactly-one-root-domain); [2026-11-10: The compiler's validator is the only trie check](#2026-11-10-the-compilers-validator-is-the-only-trie-check); [2026-11-10: `decode_payload` keys on the stream id](#2026-11-10-decode_payload-keys-on-the-stream-id); [2026-12-04: A predicate without a substitution parameter stays in the maintained view](#2026-12-04-a-predicate-without-a-substitution-parameter-stays-in-the-maintained-view)
- **Encodings and storage:** [2026-10-12: Secondary storage only](#2026-10-12-secondary-storage-only); [2026-10-12: Placement limitation accepted](#2026-10-12-placement-limitation-accepted); [2026-10-16: Typed merged-index values](#2026-10-16-typed-merged-index-values); [2026-10-16: Front-code byte-string keys, decoded on load](#2026-10-16-front-code-byte-string-keys-decoded-on-load); [2026-10-16: Measure without block compression](#2026-10-16-measure-without-block-compression); [2026-10-19: Drop the stored payload enum](#2026-10-19-drop-the-stored-payload-enum); [2026-10-19: Packed per-placement payload encoding](#2026-10-19-packed-per-placement-payload-encoding); [2026-10-19: Elide the byte-string header on disk, as a separate transform](#2026-10-19-elide-the-byte-string-header-on-disk-as-a-separate-transform); [2026-11-09: One buffer cache, enforced](#2026-11-09-one-buffer-cache-enforced); [2026-11-09: DBSP's default placement in both modes](#2026-11-09-dbsps-default-placement-in-both-modes); [2026-11-19: The memtable's seal copies its leaves](#2026-11-19-the-memtables-seal-copies-its-leaves); [2026-11-19: The memtable counts in RSS, soft-capped by its budget](#2026-11-19-the-memtable-counts-in-rss-soft-capped-by-its-budget); [2026-11-23: The memtable dimension becomes the memory model: RSS pressure against budgets](#2026-11-23-the-memtable-dimension-becomes-the-memory-model-rss-pressure-against-budgets); [2026-11-23: Compaction memory under budgets: a job-limited pool by default, the charge as the alternative](#2026-11-23-compaction-memory-under-budgets-a-job-limited-pool-by-default-the-charge-as-the-alternative)
- **Session and readers:** [2026-10-29: Derived deltas are computed inside one scan session](#2026-10-29-derived-deltas-are-computed-inside-one-scan-session); [2026-11-03: Buffered execution comes before selective execution](#2026-11-03-buffered-execution-comes-before-selective-execution); [2026-11-03: One scan session serves both executions](#2026-11-03-one-scan-session-serves-both-executions); [2026-11-04: Path reads and subtree roots probe exact keys](#2026-11-04-path-reads-and-subtree-roots-probe-exact-keys); [2026-11-09: The doc follows the buffered-only write-up](#2026-11-09-the-doc-follows-the-buffered-only-write-up); [2026-11-09: Step 2 includes lazy values and the session's own merging cursor](#2026-11-09-step-2-includes-lazy-values-and-the-sessions-own-merging-cursor); [2026-11-09: The session does not seek past unread domains](#2026-11-09-the-session-does-not-seek-past-unread-domains); [2026-11-09: Groups are inferred from `Dlt`, with a width per domain](#2026-11-09-groups-are-inferred-from-dlt-with-a-width-per-domain); [2026-11-09: `Skip` is kept, and `Pass` is an A/B knob](#2026-11-09-skip-is-kept-and-pass-is-an-ab-knob); [2026-11-09: `GroupStart` A/B-tests the root probe](#2026-11-09-groupstart-ab-tests-the-root-probe); [2026-11-09: Maintain takes an `on_group` callback](#2026-11-09-maintain-takes-an-on_group-callback); [2026-11-09: Group reads use no exact probe](#2026-11-09-group-reads-use-no-exact-probe); [2026-11-09: The session is bound to its index definition](#2026-11-09-the-session-is-bound-to-its-index-definition); [2026-11-09: The session's step-2 choices](#2026-11-09-the-sessions-step-2-choices); [2026-11-12: Each reader holds its driving delta's requests and keeps only the rows it drives](#2026-11-12-each-reader-holds-its-driving-deltas-requests-and-keeps-only-the-rows-it-drives); [2026-11-19: Group reads skip runs by a prefix filter](#2026-11-19-group-reads-skip-runs-by-a-prefix-filter); [2026-12-04: The R⁻ ⊕ ΔR merge leaves the per-query hook (tagged overlay)](#2026-12-04-the-r--δr-merge-leaves-the-per-query-hook-tagged-overlay); [2026-12-07: Terms over intermediate results stay hand-written in the query's hook](#2026-12-07-terms-over-intermediate-results-stay-hand-written-in-the-querys-hook); [2026-12-08: Q4's hook computes the late-line counts](#2026-12-08-q4s-hook-computes-the-late-line-counts); [2026-12-18: Readers come in classes](#2026-12-18-readers-come-in-classes)
- **Counters and block expansions:** [2026-11-03: Counters measure Feldera's costs as well as the write-up's](#2026-11-03-counters-measure-felderas-costs-as-well-as-the-write-ups); [2026-11-03: Counters live at two levels](#2026-11-03-counters-live-at-two-levels); [2026-11-04: Run reads are attributed by a read scope](#2026-11-04-run-reads-are-attributed-by-a-read-scope); [2026-12-21: A left join's saturation reads count as partner reads](#2026-12-21-a-left-joins-saturation-reads-count-as-partner-reads); [2026-11-04: Native joins read through run cursors](#2026-11-04-native-joins-read-through-run-cursors); [2026-11-04: Run counters count decodes](#2026-11-04-run-counters-count-decodes); [2026-11-09: In-memory runs count their accesses](#2026-11-09-in-memory-runs-count-their-accesses); [2026-11-10: Choices of the memory-run counters and the native comparison](#2026-11-10-choices-of-the-memory-run-counters-and-the-native-comparison); [2026-11-16: One full block expansion per cache miss is accepted for now](#2026-11-16-one-full-block-expansion-per-cache-miss-is-accepted-for-now); [2026-12-23: Partner reads are prefetched into the buffer cache in both modes](#2026-12-23-partner-reads-are-prefetched-into-the-buffer-cache-in-both-modes)
- **Runtime and circuits:** [2026-09-28: Before/after read handles, not stored status bits](#2026-09-28-beforeafter-read-handles-not-stored-status-bits); [2026-09-28: Reconstruction is interchangeable with retained state](#2026-09-28-reconstruction-is-interchangeable-with-retained-state); [2026-09-28: No multi-versioning or expiration policies](#2026-09-28-no-multi-versioning-or-expiration-policies); [2026-10-12: One DBSP worker](#2026-10-12-one-dbsp-worker); [2026-10-26: Logical views and physical merged indexes](#2026-10-26-logical-views-and-physical-merged-indexes); [2026-10-29: Shared-traversal IVM uses a hand-written view circuit](#2026-10-29-shared-traversal-ivm-uses-a-hand-written-view-circuit); [2026-10-29: Merged-index deltas come from the base transaction](#2026-10-29-merged-index-deltas-come-from-the-base-transaction); [2026-11-05: One runtime for the base and view circuits](#2026-11-05-one-runtime-for-the-base-and-view-circuits); [2026-11-10: General deltas with an orphan side store](#2026-11-10-general-deltas-with-an-orphan-side-store); [2026-11-11: Completing `Dlt` is base maintenance](#2026-11-11-completing-dlt-is-base-maintenance); [2026-11-11: DBSP's operators stay; the partner reads become typed readers](#2026-11-11-dbsps-operators-stay-the-partner-reads-become-typed-readers); [2026-12-08: The index supplies the state of the EXISTS operator](#2026-12-08-the-index-supplies-the-state-of-the-exists-operator); [2026-12-08: The native structure stays](#2026-12-08-the-native-structure-stays); [2026-12-09: Views beyond the trie split at a sort boundary](#2026-12-09-views-beyond-the-trie-split-at-a-sort-boundary); [2026-12-14: An unchanging off-trie table is joined by index nested loop](#2026-12-14-an-unchanging-off-trie-table-is-joined-by-index-nested-loop); [2026-12-15: Views share whatever computes the same thing, whatever their columns](#2026-12-15-views-share-whatever-computes-the-same-thing-whatever-their-columns); [2026-12-15: The stored W is an explicit, named trace](#2026-12-15-the-stored-w-is-an-explicit-named-trace); [2026-12-20: Q19 is the second view over MI_P](#2026-12-20-q19-is-the-second-view-over-mi_p); [2026-12-20: Q20 is the third view over MI_P](#2026-12-20-q20-is-the-third-view-over-mi_p); [2026-12-20: Q17 is the fourth view over MI_P](#2026-12-20-q17-is-the-fourth-view-over-mi_p); [2026-12-20: Q16 is the fifth view over MI_P](#2026-12-20-q16-is-the-fifth-view-over-mi_p); [2026-12-20: Q2 is the sixth view over MI_P](#2026-12-20-q2-is-the-sixth-view-over-mi_p); [2026-12-20: Q9 is the seventh view over MI_P](#2026-12-20-q9-is-the-seventh-view-over-mi_p); [2026-12-21: MI_P's views agree with SQLite on dbgen's data](#2026-12-21-mi_ps-views-agree-with-sqlite-on-dbgens-data)
- **Harness rules:** [2026-10-23: Separate base-table maintenance from IVM](#2026-10-23-separate-base-table-maintenance-from-ivm); [2026-10-26: Merged-index maintenance in the base phase](#2026-10-26-merged-index-maintenance-in-the-base-phase); [2026-11-10: One memory-pressure mechanism for both sides of the worked-transaction comparison](#2026-11-10-one-memory-pressure-mechanism-for-both-sides-of-the-worked-transaction-comparison); [2026-11-13: Minor implementation choices confirmed](#2026-11-13-minor-implementation-choices-confirmed); [2026-11-16: Third pass over the unconfirmed choices](#2026-11-16-third-pass-over-the-unconfirmed-choices)
- **Process and terms:** [2026-10-08: Slide-deck directions](#2026-10-08-slide-deck-directions); [2026-12-10: Scan-session deck directions](#2026-12-10-scan-session-deck-directions); [2026-10-12: "Residual execution" is an acceptable term](#2026-10-12-residual-execution-is-an-acceptable-term); [2026-10-12: Report only what was measured](#2026-10-12-report-only-what-was-measured); [2026-10-19: Report three attributions, and frame packing as neither unique nor orthogonal](#2026-10-19-report-three-attributions-and-frame-packing-as-neither-unique-nor-orthogonal); [2026-11-03: Write-up fixes go to the thesis BUFFER.md first](#2026-11-03-write-up-fixes-go-to-the-thesis-buffermd-first); [2026-11-17: Directory CLAUDE.md files are short; long reference goes to sibling files](#2026-11-17-directory-claudemd-files-are-short-long-reference-goes-to-sibling-files); [2026-11-17: An onboarding guide for a new merged index](#2026-11-17-an-onboarding-guide-for-a-new-merged-index); [2026-11-17: Superseded material is folded into history.md](#2026-11-17-superseded-material-is-folded-into-historymd); [2026-11-17: Decisions are split by owner, and rules for any index or harness sit one level up](#2026-11-17-decisions-are-split-by-owner-and-rules-for-any-index-or-harness-sit-one-level-up); [2026-11-17: The goal is CH-benCHmark](#2026-11-17-the-goal-is-ch-benchmark); [2026-12-03: Direct pushes for owned directories, pull requests for shared code](#2026-12-03-direct-pushes-for-owned-directories-pull-requests-for-shared-code); [2026-12-03: COL owns its schema, the union of its eleven queries' columns](#2026-12-03-col-owns-its-schema-the-union-of-its-eleven-queries-columns); [2026-12-04: Reuse images when a new version's change is orthogonal or adjacent to the test](#2026-12-04-reuse-images-when-a-new-versions-change-is-orthogonal-or-adjacent-to-the-test); [2026-12-14: One view's cost comes from a build-time view set](#2026-12-14-one-views-cost-comes-from-a-build-time-view-set); [2026-12-14: Every new view gets a small-scale image check](#2026-12-14-every-new-view-gets-a-small-scale-image-check)

## Current decisions

### 2026-09-28: Maintained views exclude selection predicates

The maintained view is the unfiltered, unaggregated join `V = Customer ⋈ Orders ⋈ Lineitem`, carrying the fields that the consuming query needs. That query applies the segment and date filters, the revenue aggregation, ordering, and limit. Source records are stored before Q3's predicates, because unchanged Orders and Lineitems are still needed when a customer changes segment.

### 2026-09-28: Merged-index keys are folded byte strings in flat key-value storage

Merged-index keys are opaque byte strings, folded differently for each record type. Each key ends in the record's own identifier. Each value holds one payload; a payload list is never packed into one value. Feldera's LSM machinery (spines of immutable sorted runs) remains the backend: the merged index changes representation and comparison rules, not run management.

### 2026-09-28: Before/after read handles, not stored status bits

The user chose Feldera's existing operator wiring and removed any old/new or base/pending bit from storage. The index appends the transaction delta before view maintenance. Operators hold separate handles to the delta and to the accumulated state before and after the append. Completion releases those handles and never appends the delta a second time. Storage adds no parent-lookup records, relational-consistency checks, or automatic child moves.

### 2026-09-28: Reconstruction is interchangeable with retained state

Reconstructed state must answer the same requested-key reads that an integrator's retained state answers. The IVM algorithm and output path stay shared. The only reconstruction target is an integrator's accumulated output state, never its input delta stream. No reconstructed relation is assumed to fit in memory.

### 2026-09-28: No multi-versioning or expiration policies

The prototype adds no multi-versioning and no record or file expiration policy. Snapshots are temporary read handles over existing immutable batches.

### 2026-10-08: Slide-deck directions

These directions apply to the 2026-10-08 advisor deck; they do not set research scope.

- Introduce DBSP briefly, then derive physical behavior from code.
- Explain an already-loaded primary-key table before IVM mechanics; call its spine an LSM-like trace.
- Use Orders–Lineitem first for the explanatory program, but describe the experiment's Orders–Customer-first circuit as it actually is.
- Make no measured-savings, update-cost, or comparative performance claims.

### 2026-10-12: One DBSP worker

Maintenance and initial loading both use one DBSP worker. No multiworker extension is planned. `main.rs` in `col-ivm` rejects any other worker count in reconstructed mode and in R5 runs.

### 2026-10-12: Secondary storage only

The merged index is secondary storage, maintained beside Feldera's own base-table state. Clustered primary storage, in which the merged index would replace the base tables, is deferred.

### 2026-10-12: No folded-key uniqueness validator

Folded keys are unique because the base tables have primary keys:

- **Keys.** `query.sql` declares the primary keys `c_custkey`, `o_orderkey`, and `(l_orderkey, l_linenumber)`. The folded keys are `C(c)`, `O(c, o)`, and `L(c, o, l)`. An order's customer never changes inside the workload.
- **Harness condition.** The merged index is fed the harness's own signed rows, not the base tables' net delta after upserts. Uniqueness therefore holds only because `BaseState::validate` in `col-ivm/src/workload.rs` admits just the changes that the base tables apply as given: no duplicate, replacement, or key-moving deltas. Superseded on 2026-10-23: the index is now fed the base circuit's net delta (see "Separate base-table maintenance from IVM"), so the condition no longer applies.
- **Future workloads.** A workload with upserts must derive the merged-index rows from the base tables' net delta.

This supersedes the 2026-09-28 requirement of a transaction-level uniqueness check (see [Superseded](#superseded-and-withdrawn)).

### 2026-10-12: "Residual execution" is an acceptable term

An earlier slide plan banned the phrase. The ban is withdrawn and is not carried forward.

### 2026-10-12: Placement limitation accepted

The placement map (order → customer) comes only from Orders rows in the same transaction. Changes outside RF1 and RF2, such as a Lineitem added to an existing order, are therefore unsupported by design. This is an accepted limitation, not a defect. The harness's `prepare` rejects such changes. *Amended on 2026-11-10: lifted (see [General deltas](#2026-11-10-general-deltas-with-an-orphan-side-store)).*

### 2026-10-12: Report only what was measured

Never infer an unmeasured quantity from leftover arithmetic, such as assigning residual storage to the index; the user rejected this as circular. Make no performance or savings claim without a raw artifact.

### 2026-10-16: Typed merged-index values

The merged index stores each value as the typed `SourcePayload`, not as `rkyv` bytes wrapped in a byte string. Only the folded key is a byte string, because its byte order is its query order.

### 2026-10-16: Front-code byte-string keys, decoded on load

Folded keys are unique, so the key level of the merged index deduplicates nothing, and DBSP's layer files store every key in full. The fix is prefix truncation in DBSP: on disk, each key in a data block is stored as the length of the prefix it shares with the previous key plus the remaining suffix. Reading expands each block to its ordinary form before any other code sees it, so cursors, seeks, and the buffer cache are unchanged; only disk bytes and I/O shrink. The user chose this over a per-block prefix read in place (LeanStore style) and over front coding kept in the cache.

### 2026-10-16: Measure without block compression

Storage compression stays off in the R5 runs, so front coding's effect is measured on its own.

### 2026-10-16: "Key level" and "value level", not "column 0"

The docs call the two nesting levels of a layer file the key level and the value level. They do not use DBSP's "column 0" and "column 1".

### 2026-10-16: Merged indexes are declared as key-trie specs

A merged index is declared as a key-trie spec file, which the SQL compiler checks against the schema. The spec carries no derivable data: tags, ids, index names, and key columns come from a fixed traversal. Every placement declares its payload, and `*` marks a primary index that carries all non-key columns. A key value from another table is written `[domain via Relation]`. The design is in [general-definition.md](general-definition.md).

### 2026-10-16: The static trie is a nested literal

The parsed trie is a nested tree literal that mirrors the spec. It stores no indices, parent links, tags, ids, or paths; a pre-order walk recomputes them on each request. A domain's tag is its first appearance in the walk + 1, and a placement's id is its visit position + 1. Tries are small, so clean code wins over speed.

### 2026-10-16: Key fields are fixed-width and NOT NULL

Key types are fixed-width only, and every key column is NOT NULL, so there is no NULL key encoding for now.

### 2026-10-16: The first scope is the definition

The first scope is the definition and typed fold, unfold, and prefixes. Readers and joins stay hand-written. Roadmap Step 2 covers keys only and does not depend on typed payloads.

### 2026-10-16: Hand-written prefix names match the emitter's

The hand-written COL prefix functions are named as the emitter will name them: `prefix_custkey`, `prefix_custkey_orderkey`, and `prefix_custkey_orderkey_then_linenumber`.

### 2026-10-19: Drop the stored payload enum

The merged index no longer stores `SourcePayload`. The key's placement id already names the source, so the tag is redundant. The stored value is opaque bytes (`Vec<u8>`), decoded together with the key. `SourcePayload` remains the in-memory input and output type. This supersedes the 2026-10-16 typed-values entry for the stored value.

### 2026-10-19: Packed per-placement payload encoding

Each placement packs its payload fields back to back, little-endian, with no alignment padding. A string is a LEB128 length plus UTF-8 bytes. A decimal is narrowed by its declared precision `P`: `i16` up to 4, `i32` up to 9, `i64` up to 18, else `i128`. Decoding accepts only canonical bytes, range-checks every narrowed value, and returns an error instead of panicking.

### 2026-10-19: Elide the byte-string header on disk, as a separate transform

Every `Vec<u8>` value pays a 16 B `ArchivedVec` root, although its relative pointer and length follow from the item's position and bounds. A disk-only transform in `front_code.rs` drops the root for value-level `(Vec<u8>, weight)` items and rebuilds it on load, whatever the bytes encode. It has its own block magic, incompatible-feature bit, writer option, and `measure.py` flag, so it is measured apart from key front coding.

### 2026-10-19: Report three attributions, and frame packing as neither unique nor orthogonal

Report the enum, the byte-string header, and packing as three separate changes. Packing is neither a unique advantage of the merged index nor orthogonal to it. The merged index makes it cheap (unique keys need only byte equality, the format is private, and one decode point reads every value), and native could reach a similar gain at higher engineering cost. Decoding is not a differentiator, and nothing here claims native packing's bytes or decoding CPU cost.

### 2026-10-20: Views cannot be placed, for now

A spec may name a view, but the validator rejects every placement on one. Key uniqueness requires a primary key, and the SQL compiler records none for views. This is acceptable for now. The design leaves room for a later way to declare a view's key; see [deferred.md](deferred.md#general-merged-index-definition-later-work).

### 2026-10-20: Placements come before child nodes in a spec

Inside a node, placements are written before child nodes. A node's placements get their ids before its children's, so this keeps ids in written order. The parser rejects a placement that follows a child.

### 2026-10-20: Spec names are unquoted SQL identifiers

Relation and column names in a spec are unquoted SQL identifiers, matched in the compiler's canonical casing. Derived names keep the spec's spelling, and domain names are case-sensitive. Quoted identifiers are deferred.

### 2026-10-20: The spec flags arrive with the emitter

Roadmap Step 3 adds no compiler flag. `--merged-index` and `--merged-index-output` arrive in Step 4, together with reporting spec errors as compiler errors.

### 2026-10-20: Generated names come from the spec

Each placement gets a key struct `<Placement>Key`, with fields named by domain, and a payload struct `<Placement>Payload`, with fields named by SQL column. The `Key` and `Payload` enums have one variant per placement, named by the placement. The names do not imitate the hand-written `SourceKey` and `CustomerPayload`, so Step 5 renames their uses in `q3.rs` and `reconstruction.rs`.

### 2026-10-20: Index-id constants are named `INDEX_ID_`

A placement's index id is the constant `INDEX_ID_<PLACEMENT>`, for example `INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY`, after the design's term "index id". `IDX_` was rejected because it reads as an array position.

### 2026-10-20: Generated structs get plain derives

Generated key and payload structs derive `Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd`, and nothing else: no rkyv, `SizeOf`, `IsNone`, or `OrdRepr`. The stored value is packed bytes, so the typed payload is never archived. The typed-value measurement in `layout_tests.rs` keeps using the hand-written structs.

### 2026-10-20: Payloads must be packable, and a trie must place something

Every payload column is NOT NULL and has a packed encoding: an integer, BOOLEAN, DATE, TIME, TIMESTAMP, DECIMAL, or VARCHAR. A trie has at least one placement. Without these, the generated module would not compile. Nullable and other payload types are deferred.

### 2026-10-20: The emitter checks generated Rust names

The emitter rejects a spec whose derived Rust names collide (for example, domains `ab` and `aB` both give `TAG_AB`) or whose column names are not Rust identifiers. A Rust keyword used as a name becomes a raw identifier, such as `r#type`.

### 2026-10-20: The generated `unfold` reports an "unknown index id"

The hand-written `unfold` says "unknown placement id"; the generated one says "unknown index id", following the `INDEX_ID_` naming.

### 2026-10-23: Separate base-table maintenance from IVM

Time base-table maintenance and view maintenance directly and apart, without subtracting one figure from another. The R5 driver runs two chained circuits in separate runtimes: a base circuit of the keyed tables, and a view circuit of keyless tables plus V that consumes the base circuit's net delta. The merged index is fed from the same net delta. This is measurement version 3.

The agent chose three settings, which are not yet confirmed: `--cache-bytes` is split evenly between the two runtimes (base takes the lower half when the MiB count is odd); both runtimes get the same `--memory-target-bytes`, because RSS is process-wide; and `ManualIndex` binds to the view runtime, since it replaces the view circuit's join traces.

Amended on 2026-10-26: the user confirmed the even cache split and the same memory target. The user rejected the `ManualIndex` binding; see "Merged-index maintenance in the base phase".

Amended on 2026-11-05: the two circuits no longer run in separate runtimes, and the even cache split and per-runtime memory target are retired; see "One runtime for the base and view circuits". The two circuits, the net-delta chaining, and the measurement of the phases stand.

### 2026-10-26: Logical views and physical merged indexes

The user stated the principle that separates what the system exposes from what it stores:

- Views, including intermediate views, are logical relations, visible across the whole system.
- Merged indexes and join traces are physical structures. A join trace is specific to one IVM program. A merged index is a middle ground between base tables and program-specific traces: it can serve many queries and IVM programs, and it could replace one table's primary storage (deferred; see "Secondary storage only").
- Merged indexes are created at intermediate-view boundaries, chosen by the order-preserving-pipeline rule. The advisor deck shows this in the frame "Query execution with merged index": the index replaces `V` for one compatible pipeline, and crossing an order-destroying boundary requires materializing `V` inside another merged index. The boundary figure itself is `figures/mi-boundary.tex` in the thesis repository (`query_execution_using_MI`), shown in the deck's frame "The research path". The deck is outside this repository, so it is cited by name.
- Merged-index maintenance belongs with the base relations it covers.

Reporting rule: results always report the base and IVM phases side by side. An IVM figure alone is never quoted as a saving, because the merged index's upkeep is booked in the base phase.

### 2026-10-26: Merged-index maintenance in the base phase

`ManualIndex` binds to the base runtime. (Amended on 2026-11-05: there is one runtime for both circuits, and `ManualIndex` binds to it; the booking below stands.) Its append and snapshot acquisition count in `base_ms`. `index_ms` is a sub-phase of `base_ms` and is never added to it again. `combined_maintenance_ms` is renamed `ivm_ms` and equals `q3_ms`. The change alters what the phase means, so it is measurement version 4.

This supersedes the choice in "Separate base-table maintenance from IVM" that `ManualIndex` binds to the view runtime.

### 2026-10-29: Shared-traversal IVM uses a hand-written view circuit

For the scan session of [shared-traversal.md](shared-traversal.md), the IVM circuit is written by hand so that it fits the key trie: every join is keyed by a trie key (`J` by `(custkey)`, `V` by `(custkey, orderkey)`), which gives (A1). The author must show (A3) for the circuit before selective execution runs it; otherwise buffered execution applies. (Amended on 2026-11-09: selective execution is deferred, so buffered execution applies.) The compiler hook stays for the existing reconstructed mode. *Amended on 2026-11-10: the hand-written circuit replaces the generated reconstructed circuit (see [the entry](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-11-10-the-hand-written-view-circuit-replaces-the-generated-one)); the hook stays in Java, unused.* (Reworded on 2026-11-03 to the assumption names of the write-up's Chapter 3.)

### 2026-10-29: Merged-index deltas come from the base transaction

The merged index is base structure, not a view. Its transaction delta `Dlt`, with every entry at its full folded key, is computed in the base phase before view maintenance, so view maintenance receives `Old` and `Dlt` and every view-side row carries its trie path (A2). When an order changes customer, `Dlt` deletes the entries of its subtree under the old customer and inserts them under the new one. (Reworded on 2026-11-03 to the assumption names of the write-up's Chapter 3.)

### 2026-10-29: Derived deltas are computed inside one scan session

The joins whose partner reads share one traversal run inside one scan session per transaction. The session receives every base delta up front, computes derived deltas such as `ΔJ` at the instance node where they arise, and adds the requests they make. Selective execution in the session also needs (A3), available requests. (Reworded on 2026-11-03 to the assumption names of the write-up's Chapter 3; the write-up's earlier A3 and A4 are gone. Amended on 2026-11-09: only buffered execution remains. The execution computes derived deltas in `Maintain`'s `on_group` callback, over a group's buffers; no requests exist, and (A3) is not used.) Rejected: a second traversal for downstream readers (too costly), a fused operator hard-coded to Q3 (not general), and DBSP scheduler changes that pipeline separate join operators (they deviate from the algorithm). The algorithm work in [shared-traversal.md](shared-traversal.md) precedes coding.

### 2026-11-03: Buffered execution comes before selective execution

The roadmap of [shared-traversal.md](shared-traversal.md) builds the buffered-execution session first: one collection per touched customer, with the delta rules evaluated over its buffers. It is exact under (A1) and (A2), gives the baseline that selective execution is checked against, and stays the fallback for circuits for which (A3) has not been shown. (Amended on 2026-11-09: the write-up now has buffered execution only, so there is no selective execution to build first; see "2026-11-09: The doc follows the buffered-only write-up".)

### 2026-11-03: Write-up fixes go to the thesis BUFFER.md first

Fixes found by auditing the write-up against the code are recorded as dated entries in the thesis repository's `BUFFER.md`, not edited into the `.tex`, until the user has audited the chapter.

### 2026-11-03: One scan session serves both executions

Buffered and selective execution share one scan session, which each execution uses or extends. The session owns the cursors over `Old` and `Dlt`, the request queue, the decoded entries of the current node, and the logical counters. Each execution supplies its static requests to the session in record order. The requests, which name their streams for range reads, tell the session what to read and what to pass, so no separate list of participating domains exists. `Old` and `Dlt` are merged only logically: the session compares forward cursors by key bytes and builds no merged run.

The execution passes its readers to the session. Each reader fixes its kind, version, and streams, and owns a queue of its requests in record order. A request is an instance node (its key prefix); it does not name its reader. A request carries no rows, since that would duplicate `Dlt`, which the session reads through its own cursor. Buffered execution's own readers do not matter to the session: it passes one group reader, whose queue holds the touched roots, which reads each whole group and passes only the domains the plan never reads. The run counters are always on, as per-thread running totals, with no build flag.

*Superseded in part on 2026-11-09.* The requests, readers with queues, the group reader, selective execution's use of the session, and the passing of unread domains are withdrawn; see "2026-11-09: Maintain takes an `on_group` callback" and "2026-11-09: The session does not seek past unread domains". What stands: one session owns the cursors over `Old` and `Dlt`, the logical overlay builds no merged run, and the run counters are always on.

### 2026-11-03: Counters measure Feldera's costs as well as the write-up's

The counters count per-run seeks, key reads, and value reads in storage, besides the write-up's logical seeks and payload decodes. In Feldera a logical seek costs one seek per run, and a key move on a file batch reads a value, so the write-up's units alone do not show the cost.

### 2026-11-03: Counters live at two levels

The scan session counts the write-up's units: cursor opens, logical seeks, and payload decodes. DBSP's run cursors count the storage costs. Both the in-memory cursor (`VecIndexedWSetCursor`) and the file cursor (`FileIndexedWSetCursor`) count per-run seeks. Only the file cursor counts key reads and value reads, since only file runs deserialize. The generic `Cursor` trait gains no counters. (Amended on 2026-11-03: per-run seeks were first counted in the file cursor only, and the logical counters were first placed in an instance-node cursor. Amended on 2026-11-09: in-memory runs also count key, value, and weight accesses, in fields apart from file decodes; see "2026-11-09: In-memory runs count their accesses".)

### 2026-11-04: Path reads and subtree roots probe exact keys

Reads that take one exact index entry probe it with `seek_key_exact`, so that each run's filters answer before any seek, as in a native join's probe. Today these are the path reads `C⁺` and `J⁺`. In the scan session, buffered execution seeks only the root of each touched customer's subtree: it probes the root's exact key, then reads the subtree by a range scan of every run, since a run that lacks the root can still hold entries below it. Range reads keep prefix seeks. A prefix filter is not worth building for this (superseded on 2026-11-19: group reads skip runs by a prefix filter). (Amended on 2026-11-09: the root probe is now the `ProbeThenRange` mode of the `GroupStart` knob, an A/B against `PrefixSeek`, not a fixed rule. Path reads keep their exact probes. Amended again on 2026-11-09: the group-read probe is dropped altogether; see "2026-11-09: Group reads use no exact probe".)

### 2026-11-04: Run reads are attributed by a read scope

Run reads are attributed to a component through a read scope, `with_read_owner`, the read-side mirror of `with_write_owner`, rather than through an owner stored on each batch. The merged index's readers set the scope around their index scans, so index reads are counted apart from every other run the thread reads.

### 2026-11-04: Native joins read through run cursors

R5 runs the native join with DBSP's default read path, `fetch_join` off. With it on, as R5 had it since the driver was written, the native join batch-fetched each delta's keys from every file run into in-memory copies: an access style unlike the reconstructed readers' per-key cursor seeks, and one that the run counters do not see. With it off, both modes read their partner state through the counted run cursors. The fetch path stays uncounted. Reconstructed mode's counts do not depend on the setting.

*Amended 2026-12-23: `fetch_join` stays off, and cursors still do every counted read. The batching that the fetch path offered comes instead from a prefetch into the shared buffer cache, in both modes ([2026-12-23](#2026-12-23-partner-reads-are-prefetched-into-the-buffer-cache-in-both-modes)).*

### 2026-11-04: Run counters count decodes

`RunReads`' `key_reads`, `value_reads`, and `weight_reads` are renamed `key_decodes`, `value_decodes`, and `weight_decodes`. They count entries deserialized from file runs, which usually come from the buffer cache, not disk reads. Storage traffic is reported by the backend read counters beside them.

### 2026-11-05: One runtime for the base and view circuits

The base circuit and the view circuit run in one DBSP runtime, with one storage directory and one buffer cache of `--cache-bytes`. `Runtime::init_circuits` builds both on the same worker and returns one `DBSPHandle` per circuit. The runtime keeps the one worker of 2026-10-12.

Why: DBSP builds one runtime per circuit, and the harness split Q3 into two circuits (2026-10-23) only to bound the measurement. That split also isolated the buffer caches. `ManualIndex` wrote the index into the base runtime's cache, while the index readers ran on the view worker and read through the view runtime's cache, because a file reader resolves the cache of the reading thread at read time. Reconstructed mode therefore missed on the first touch of every index block in every refresh. The diagnostic of 2026-11-05 warmed the view cache once, and backend reads fell to 0 with identical decode counts. Native's traces are written and read through one cache.

What stays: two generated circuits and two transactions per refresh. The base transaction commits first. The index append and the snapshot publication happen between the two transactions, since they need the base commit's net delta. Index upkeep stays in `base_ms`, and the read and write owners are unchanged. The base/view split is now only a measurement boundary: transaction boundaries tell the phases apart, and the CPU profiler's per-circuit step CPU time (`profiled_cpu_ms`) cross-checks the timers. This is measurement version 6.

This supersedes the separate runtimes of 2026-10-23, its even cache split and per-runtime memory target, the base-runtime cache binding of 2026-10-26 "Merged-index maintenance in the base phase" (the phase booking stands), and the per-runtime occupancy of 2026-10-26 "Feldera's buffer cache stays warm at window start".

### 2026-11-09: The doc follows the buffered-only write-up

The thesis write-up was renamed `key-trie-merged-index-order.tex`. Its Chapter 3 now has buffered execution only; selective execution moved to the companion note `key-trie-execution-refinements`. [shared-traversal.md](shared-traversal.md) follows the write-up first. Selective execution is deferred, and its removed material is summarized in [deferred.md](deferred.md#selective-execution). The roadmap is renumbered without it.

### 2026-11-09: Step 2 includes lazy values and the session's own merging cursor

Roadmap step 2 includes lazy value positioning in DBSP's file cursor (`FileIndexedWSetCursor` positions only the key on a landing) and a merging cursor of the session's own, `RunMerge`, that consolidates only buffered entries.

Why: laziness lives in DBSP's own cursor, not in a cursor only the session uses, so native mode gets the same saving and the comparison stays fair. `CursorList` reads every run's weight at each landing, which a position that nothing buffers must not pay.

### 2026-11-09: The session does not seek past unread domains

The session reaches every position of a touched group, including streams the plan never reads, such as Q3's invoices. With lazy values such a position costs a key decode and nothing else. This withdraws the passing of unread domains by seeking (the group reader of 2026-11-03).

### 2026-11-09: Groups are inferred from `Dlt`, with a width per domain

The session infers the touched customers from `Dlt`: a group is the first `1 + root_width` bytes of a `Dlt` key. It calls the execution back once per group, so groups arrive in order with no waiting on calls. `KeyTrie` gets a width per domain; only the root's is used. Java's `KeyTrie` stores none, and the Rust emitter derives it from the domain type.

### 2026-11-09: `Skip` is kept, and `Pass` is an A/B knob

`Skip` of a rejected subtree (`alg:skip`) is kept. It shares a `Pass::{Seek, Step}` knob with the passing of untouched groups, so one A/B tests seeking against stepping for both.

### 2026-11-09: `GroupStart` A/B-tests the root probe

`GroupStart::{PrefixSeek, ProbeThenRange}` tests probing the customer's exact key before the range read, the decision of 2026-11-04, against seeking to the group's prefix.

*Superseded on 2026-11-09 (later the same day).* See "2026-11-09: Group reads use no exact probe".

### 2026-11-09: Maintain takes an `on_group` callback

`Maintain` takes `on_group: (group, buffers) -> ()`, and this is the permanent interface, not a stopgap. The session drives the traversal and hands each group's buffers to the execution; it then releases them. In roadmap step 2 the callbacks are tests. In roadmap step 5 the buffered-execution operator supplies the callback that evaluates `ΔJ` and `ΔV` over the buffers and emits rows.

### 2026-11-09: One buffer cache, enforced

Everything in the harness uses the runtime's one buffer cache. `ManualIndex`'s thread checks at start that its cache is the runtime's foreground cache (`Arc::ptr_eq`), and `ManualIndex::new` returns an error if it is not, so no run can proceed with the index on another cache. The unbound thread exists only in tests, as the control that shows the check fires.

### 2026-11-09: Generated names fail fast

A user function whose name collides with a name that the generated Rust code uses is rejected by the compiler at `CREATE FUNCTION`, with an error that names the function, instead of a confusing rustc error later. The reserved names are in `GeneratedRustNames` (`SQL-compiler`, package `org.dbsp.sqlCompiler.compiler.backend.rust`); [using.md](../../../sql-to-dbsp-compiler/using.md) lists them.

### 2026-11-09: Each generated circuit has its own module

The user's decision: "give each circuit its own module". The generated crate holds `SqlCircuit` and its constructor `build` inside `pub mod <circuit name> { use super::*; ... }`, beside the entry-point function of the same name (a module and a function live in different Rust namespaces). A caller reaches the constructor as `<crate>::<circuit name>::SqlCircuit::build`, which is `q3_base_circuit::circuit::SqlCircuit::build` in the harness. Without the module, a crate that holds several circuits, as the compiler's `BaseSQLTests` runner builds, defined `SqlCircuit` more than once (error E0428). The check is `SqlCircuitConstructorTest`.

### 2026-11-09: DBSP's default placement in both modes

The harness's `runtime_config` (`col-ivm/src/main.rs`) has set `min_storage_bytes: Some(0)` since commit `5ac3a8769` (2026-10-01, "Add native Q3 incremental join baseline experiment"). No decision recorded it. The setting is the merge threshold (`Runtime::min_merge_storage_bytes`; default 10 MiB at low memory pressure, 0 at Moderate and above), so every merge output went to a file, however small. Inserted runs follow `min_insert_storage_bytes` (memory at low pressure; `min_storage_bytes.unwrap_or(10 MiB)` at Moderate; 0 at High), so they stayed in memory at low pressure. No deployment would choose this combination.

The user decided to use DBSP's default placement in both modes. Memory pressure, from the cgroup and RSS targets, decides what reaches disk. The harness drops the override and reports the resolved defaults; the measurement version is bumped when the code changes. [col-ivm/CLAUDE.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md#q3-instances-of-the-shared-rules) records the override and its planned removal.

### 2026-11-09: Group reads use no exact probe

A group read seeks to the group's prefix. It does not probe the root key with `seek_key_exact` first. This supersedes "2026-11-09: `GroupStart` A/B-tests the root probe" and amends the buffered part of "2026-11-04: Path reads and subtree roots probe exact keys".

Why: a run whose filter admits the root key is sought onto it. A run whose filter rejects it stays behind, and the range scan must seek it anyway. The per-run seeks are therefore those of a prefix seek, plus the filter checks. The saving of 2026-11-04 holds for path reads, which need one record; they keep `seek_key_exact`. `GroupStart`, the probe, and `RunMerge::seek_exact` are removed; `Pass::{Seek, Step}` stays.

### 2026-11-09: The session is bound to its index definition

`ScanSession<D: MergedIndexDefinition>` takes its trie from `D::TRIE` and decodes payloads through `D::decode_payload(stream_id, bytes)`. No trie or decode function is passed to it. The stream id selects the payload type, so decoding needs no `unfold`. This replaces the per-call `decode` argument; the `on_group` callback of 2026-11-09 stands.

### 2026-11-09: A key trie has exactly one root domain

Two root domains mean two key tries, each stored as its own merged index. Several streams may still reside at the root domain's node. The Java `MergedIndexValidator` rejects a trie with no top-level node or with more than one. (Amended on 2026-11-10: the Rust `KeyTrie::validate` that rejected the same is gone; see "2026-11-10: The compiler's validator is the only trie check".) The write-up fix is queued in the thesis `BUFFER.md` (entry of 2026-11-09, commit `720412c` in `merged_index_vldb2026_slides`), following the rule of 2026-11-03.

### 2026-11-09: The session's step-2 choices

The user confirmed these choices of the scan session:

- `reject` judges old entries only, and a key is rejected when any of its entries is. `Dlt` is read whole.
- `logical_seeks` counts only seeks that move some run.
- One session serves one transaction, and `Maintain` runs once per session, since it reads `Dlt` once.

### 2026-11-09: In-memory runs count their accesses

In-memory runs count key, value, and weight accesses in fields of their own, `memory_key_reads`, `memory_value_reads`, and `memory_weight_reads`, apart from the file decodes. A memory access is never counted as a deserialization. This amends "2026-11-03: Counters live at two levels", which let memory runs count only seeks because they deserialize nothing.

Why: seeks alone hide the key, value, and weight accesses of native traces, of the index's memory runs, and of `Dlt`, so a comparison across layouts would favor whichever mode keeps more state in memory.

### 2026-11-10: The compiler's validator is the only trie check

The Java `MergedIndexValidator` checks every rule of the key trie, and `MergedIndexValidatorTest` has a rejecting test for each. `KeyTrie::validate` in Rust predated it and checked the same rules for tries written by hand, which exist only as test fixtures. Two copies meant that every rule change was made twice. The Rust validator and its 17 rejection tests are removed (user decision of 2026-11-10). `KeyTrie::root_width`, `placements`, and `key_columns` panic on a hand-built trie that breaks a rule, and `ScanSession::new` panics through `root_width`; the user confirmed on 2026-11-10 that they panic rather than return an error. Every production trie is emitted by the compiler from a validated spec.

### 2026-11-10: `decode_payload` keys on the stream id

`MergedIndexDefinition::decode_payload(stream_id, bytes)` takes the stream id, which is the folded key's last byte (the placement id), not the unfolded key. The stream id selects the payload type, so decoding needs no `unfold` (user confirmation of 2026-11-10, of the choice in "2026-11-09: The session is bound to its index definition").

### 2026-11-10: One memory-pressure mechanism for both sides of the worked-transaction comparison

The user decided on 2026-11-10:

- The comparison is fair when both sides run under the same memory-pressure mechanism and configuration, wherever that mechanism puts their runs. Old state need not be in files, and deltas need not be in memory. The harness reports the layout each side got and does not assert one.
- Pressure is not relieved by hand before the transaction, since that is not a realistic workload.
- No further work imitates a typical placement (old state in files, delta in memory). The counters are read now, with their limits stated, until a full realistic workload runs.

The user also confirmed on 2026-11-10:

- `build_batch` (`crates/dbsp/src/trace/merged_index/batch.rs`) drops its fixed `BatchLocation::Memory`. A delta batch is placed as an operator's output is, by `BuildTo::for_capacity` (`min_step_storage_bytes`, zero at Critical memory pressure). This changes where today's reconstructed readers find `Dlt`, but only at Critical pressure. It amends "2026-11-10: The step-3 publication of `(Old, Dlt)`": the after reads take `Dlt` itself, which is in memory unless the runtime is at Critical pressure, where it is a file.
- The two COL tests that hand-placed `Old` as one run in memory or in a file (`session_run_reads_on_the_native_layout_in_memory` and `..._in_a_file`) are deleted. The harness's `session_worked_transaction_tests` replaces them. `session_run_reads_on_the_worked_transaction` and the COL counter tests of today's readers stay.

The user confirmed on 2026-11-10:

- The native layout is reported from the reads (memory reads or decodes) and the file counts, not from an inventory of the circuit's spines. The inventory (`spine_contents`) is process-wide, and the test runner runs the arms in parallel.
- The shared helper is named `run_load_and_transaction`.

The user called the RF1/RF2 limit self-imposed on 2026-11-10 and handed lifting it to roadmap step 4. Step 4 lifted it (see [General deltas](#2026-11-10-general-deltas-with-an-orphan-side-store)), and the session's worked transaction now also runs the view circuit.

### 2026-11-10: General deltas with an orphan side store

The user called the RF1/RF2 limit self-imposed and decided on 2026-11-10 that step 4 admits general deltas. This amends the placement contract of 2026-10-12.

- Every delta row the view gets carries its trie keys. That invariant, not the base phase's cost, is the point.
- `reconstruction::prepare` gives every changed order a before owner and an after owner (a `custkey` or none), taken from the net delta or else from the base `Orders` state. A moved order takes its line items with it. The placement map and both RF1/RF2 rejections are gone.
- Line items whose order has no owner (orphans, which native accepts and never joins) wait in a side store keyed by `orderkey` (`OrphanLines`, beside `ManualIndex`). It is part of base maintenance.
- `BaseState::validate` stays an RF1/RF2 check of the CLI drivers' inputs; `prepare` decides what reconstructed mode supports.
- The exit check adds a second transcript comparison (`general_transcript`) beside `rf1_rf2_transcript`.

### 2026-11-10: Choices of the memory-run counters and the native comparison

The user confirmed on 2026-11-10:

- The field names `memory_key_reads`, `memory_value_reads`, and `memory_weight_reads` (see "2026-11-09: In-memory runs count their accesses").
- A memory run's value counts once per position, mirroring the file cursor's laziness: a `Cell<bool>` that every key move clears and every value move sets.
- The native comparison's file arm forces high memory pressure through a tiny memory target, since placement follows memory pressure, not cache size. The test waits until the runtime reports high pressure before it loads. *Amended on 2026-11-10 (see the entry below):* the arm is now the pressured arm of both sides, and no test asserts that files exist or where a run is; each reports its layout.
- `Runtime::DEFAULT_MIN_STORAGE_BYTES` (10 MiB) is a public constant, so that the harness can report the resolved default (see "2026-11-09: DBSP's default placement in both modes").
- The driving deltas that the readers walk through `requested_keys` count their memory reads under the caller's owner, not the index's.
- The native worked-transaction test runs in the harness's native build, not under the `merged-index` feature, because the generated view circuit of the `merged-index` build reads the index. The session's side of the comparison is in COL.

### 2026-11-11: Completing `Dlt` is base maintenance

The user decided on 2026-11-11 that completing the base delta into trie-keyed `Dlt` rows (`reconstruction::prepare`, the orphan side store, and the reads of `Old` for a moved order's line items) stays outside the IVM window. It is booked in `index_ms`, a sub-phase of `base_ms`. Rationale: the merged index is closer to a base table than to this view's state. It can serve the maintenance of several views, and queries that store no intermediate or final results, so its upkeep is not work for this one view.

The user also decided that the boundary copy of the driving deltas into the view circuit's input handles is outside the IVM window in both modes. Native's feed of the net delta was already in `forward_ms`; reconstructed mode's `push_driving_deltas` moves there from `q3_ms`. The scan session's collection, which does the partner reads, stays in `q3_ms`. This is measurement version 9.

### 2026-11-11: DBSP's operators stay; the partner reads become typed readers

The user decided on 2026-11-11, for roadmap step 5:

- **The circuit is the plan.** The view circuit keeps DBSP's own operators, and only the joins' partner reads come from the scan session. *Amended 2026-12-08: the reads of a non-join operator's state, such as an aggregate's integrals, come from the index too ([the index supplies the state of the `EXISTS` operator](#2026-12-08-the-index-supplies-the-state-of-the-exists-operator)). *Amended 2026-12-09: this holds inside a view's trie pipeline; above its sort boundary the circuit is stock DBSP with its own traces ([views beyond the trie](#2026-12-09-views-beyond-the-trie-split-at-a-sort-boundary)).* A query is specified by its DBSP circuit, with trie-keyed joins (A1). This withdraws the step-5 design of one operator whose `on_group` callback evaluates `ΔJ` and `ΔV` per group, and with it the per-group release of the buffers: DBSP flushes `V` only after `J`, so the readers stay until `finish`.
- **One typed buffer per reader, filled at collection.** A reader declares one stream and a projection into its join's typed rows. When the session collects a group, each entry is routed to the readers of its stream and projected once (`merged_index::reader`). A reader's buffer is its records, two batches of the join's type (`Old`'s and `Dlt`'s), not references into a shared buffer. This departs from the write-up's buffer per stream (`def:session`): an entry that two readers take is stored twice. Index reads are unchanged.
- **`J⁺` from two one-stream readers, per request.** `J` is not stored, so `J⁺` is `J`'s join re-evaluated on each requested `(custkey, orderkey)` path, over the after reads of the customers reader and of an orders reader keyed by `(custkey, orderkey)`. Building it at collection would join every order of each touched customer.
- **The driving deltas come from the readers, through DBSP's `Input` operator.** The view circuit takes them as native mode does, through `Input`, in its value form (`add_input_stream`): before the transaction the driver hands each reader's `Dlt` batch to its handle, booked in `forward_ms` like native's feed. `ΔO` and `ΔL` are moved out of their readers; `ΔC` is cloned, since its batch is also half of `C⁺`. The `TransactionGenerator` sources that step 5 first used, which cloned all three inside the transaction, are withdrawn. This is measurement version 10.

### 2026-11-12: Each reader holds its driving delta's requests and keeps only the rows it drives

The user decided on 2026-11-12, after the version 10 smoke run showed the joins probing whole touched-group batches and those reads counted with the DBSP operators' own:

- **Each reader holds the requests of its driving delta, not the delta.** A reader's requests are the sorted folded-key prefixes, cut at its request node, of its driving delta's keys: `C⁺` of `ΔO`, `O⁻` of `ΔC`, `J⁺` of `ΔL`, and `L⁻` of `ΔJ` (prefixes only). One pass over `Dlt` before the scan builds `ΔC`, `ΔO`, and `ΔL` once each into the hand-off structure (`DrivingDeltas`), which the driver moves into the circuit's input handles. The routing borrows them by reference where an after slice or `J⁺` needs delta rows (for example, a requested customer's `ΔC` rows are copied into `C⁺`'s slice). Nothing is shared by `Arc` or cloned. The scan session needs `Dlt` only to learn the touched groups. (The user's first wording of this decision, that each reader owns its driving delta, was revised the same day.)
- **`ΔJ` and `J⁺` are computed at routing.** The folded keys put a customer before its orders and each order before its lines, so one forward pass knows both terms of `ΔJ` (`ΔO ⋈ C⁺` and `O⁻ ⋈ ΔC`) and `J⁺`'s two rows before an order's lines arrive. This revises the 2026-11-11 entry, which built `J⁺` per request after collection.
- **The session is a cursor over the touched groups.** For each touched group it positions once at the customer record and scans the group's range end to end, with no skips inside the group. Routing decides from the folded key alone whether some reader keeps an entry; only a kept entry's payload is read, weight-summed, and decoded, and it is converted once, straight into the reader's batch builder. The group buffers go.
- **The static part of the request rule lives in the reader's definition.** A reader's stream, request node, and driving delta are fixed by the circuit, as associated constants of its type; only the requests themselves come from the data. The definition stays generic over the index.
- **The joins' reads of the readers' batches are counted under their own owner**, apart from the DBSP operators' reads of their own state and deltas.
- **Terms.** Say "driving delta" throughout, never "driving stream". The function from an index entry to a join's typed row is not called a projection, which has a relational meaning; it is named `unfold` (`unfold_delta` for the driving delta's rows). The view worker's counters are "DBSP operator reads".

The user amended this on the same day:

- **The read owner is named `requested_slice`** (not `reader_batch`), and the summarizer's column group is "Requested slice seeks / reads" (`requested_slice_*`; the operators' counters are `dbsp_operator_*`). Measurement version 11.
- **No whole clone of `ΔC`.** A reader's after read is its requested slice, built at routing: `C⁺`'s batch holds, for each customer that `ΔO` requests, `Old`'s row and that customer's `ΔC` rows, copied into `C⁺`'s builder (one copy per kept row). No after read holds the whole `ΔC` or `ΔO`, so `take_driving_deltas` moves `ΔC`, `ΔO`, and `ΔL` out of their owners with no clone. *Since 2026-11-16 `collect` returns them.*
- **`partner_trace`.** Native mode's partner reads get the parallel read owner `partner_trace`. A `JoinTrace` without a snapshot reader charges its partner (trace) cursor, and the sampling of the partner (`sample_keys`), to it; with a snapshot reader it charges `requested_slice`. The delta cursor stays under the ambient owner (`query`). The adapter (`ReadOwnerCursor`) costs one thread-local swap per delegated call, restored by a drop guard so a panic cannot leave the owner set, and allocates nothing beyond one box per evaluation; it runs on every DBSP join. The summarizer shows a "Partner trace seeks / reads" column group (native) beside "Requested slice" (reconstructed); `measure.py` requires `partner_trace` to be zero in a reconstructed run's view and `requested_slice` zero in a native run's.
- **No uncounted reads.** The routing's reads of `ΔC` and `ΔO` go by a forward merge alongside the scan (no seek per key), under `requested_slice`; phase A's reads of `Dlt` are under `merged_index`. `collect` captures every owner on the driver's thread, and the driver thread's `requested_slice` reads are added into the report's requested-slice columns, with the split kept in the raw report (`driver_run_reads`). A regression test checks that `collect` leaves zero `query` reads on the driver's thread.
- **The contract check is test-only.** The partner-read check that each circuit delta key is one of its reader's requests runs only in tests, including `verify.sh`'s test runs, and in the harness's validation runs (`Q3State::enable_contract_check`), never in a measured run (R5, `measure.py`). It is a runtime setting, off by default, so tests reach it; no measured counter includes it. When on, its walk of the circuit's delta is under `query` on the view worker, like the join's own delta side, so `requested_slice` holds only slice reads and the routing's reads above.
- **`RowBuilder`: one batch per slice, with a bounded local reorder** (option 1). The rows of one folded key (at most three: an `Old` row, and `Dlt`'s `-old` and `+new`) may be reordered and consolidated among themselves, with cancelling pairs dropped, because the packed payload bytes do not order like the typed values. Across different folded keys `(K, V)` must already arrive strictly ascending, and the builder errors otherwise. There is no general sort. One folded key yielding more than three rows is an error. A test checks a `-old/+new` pair in byte-reversed typed order, `Old c5` plus `-c5` plus `+c5'` consolidating to `+c5'`, and rows of different folded keys out of order.

The user also decided the read owners and the IVM window on 2026-11-12:

- **Read owners.** `requested_slice` counts the reconstructed joins' partner reads of the readers' slices and routing's reads of `ΔC` and `ΔO` rows (read by a forward merge with the scan, since both are sorted, because they build the slices). `partner_trace` counts the native joins' trace reads, partner sampling included. Delta-side reads stay under `query`, labeled "DBSP operator reads". Phase A's `Dlt` reads count under `merged_index`, so both modes' partner-read rows cover the same kind of work (native's traces are integrated, so they include this transaction's delta rows).
- **`DrivingDelta`** (`Stream(id)` or `Join`) names how a reader's driving delta arises; the entry-to-row function is `unfold`.
- **`delta_ms`.** Preparing the view's transaction delta is in the IVM window in both modes (native's JSON conversion; reconstructed mode's phase A and hand-off), and `forward_ms` keeps only the net-delta read. Measurement version 11. Pending in code.
- **Relation to selective execution.** This design revives selective execution's requests, kept path, and ready pairs inside one touched group, but not `Visit` ([deferred.md](deferred.md#status-on-2026-11-12-requests-apply-at-routing-skipping-stays-deferred)).

The whole-group over-read that remains, a key read per position of a touched group, is deferred ([deferred.md](deferred.md#whole-group-over-read-for-narrow-requests)).

### 2026-11-13: Minor implementation choices confirmed

The user confirmed on 2026-11-13 these choices from the unconfirmed list of [shared-traversal.md](shared-traversal.md), and asked not to be asked again about choices that ordinary engineering practice settles.

- **`prefix_successor` returns `Option`.** `None` means the range runs to the end of the index; there is no sentinel key.
- **`RunMerge` finds the minimum key by linear scan** over its run cursors. A heap would keep the cursors ordered by their current key and cost O(log k) per step instead of O(k); a snapshot holds few runs, so the simpler scan was kept.
- **A separate `weight_decodes` counter.** A file run stores a value and its weight apart, and `CursorList`'s zero-weight skip reads weights that no reader takes; folding them into value decodes would hide that cost.
- **`cursor_opens` counts logical cursors**, not run cursors: one, over `Old`.
- **`ScanSession::new` takes `Old` as a snapshot and opens its `RunMerge` itself**, so the opening's key decode is inside the session's counted region.
- **`RunMerge::exhaust`** for a skipped prefix with no successor (unused by the session since 2026-11-12).
- **`take_driving_deltas` errors on a second call** in one transaction, rather than handing over empty deltas. *Superseded on 2026-11-16: `collect` returns the deltas by value, so a second take cannot be written, and a second `collect` errors.*

Confirmed in the second pass the same day:

- **Lazy values in the file cursor:** a landing reads the key only; a once-filled slot positions on the first value at the first read, with the previous value cursor as the hint for `first_with_hint`.
- **The counting rules of `RunReads`:** an opening counts the key it lands on; a landing counts the key, and the first value or weight read at that position counts the value; a value seek counts no seek; a predicate seek counts each probe; each returned weight counts one weight decode; in-memory runs count the same events in their own `memory_*` fields. The user asked not to be asked about rules that only count work actually done.
- **One enum names the components for reads and writes, with separate thread-locals for the current read and write owner.** The enum `WriteOwner` is renamed `Component`, in `storage/attribution.rs`; the functions keep "owner" for the role (`with_read_owner`, `with_write_owner`, `ReadOwnerCursor`).
- **`ΔJ` is computed exactly:** `L⁻` is requested only where `ΔO ⋈ C⁺ + O⁻ ⋈ ΔC` has a row after consolidation.
- **A join with a snapshot reader does not sample its partner:** the requested slice holds only requested rows, so the delta drives.
- **Owner lookups read the base tables** (`BaseState` in the driver, `Reference` in tests, under `BaseRelation`), as [reconstruction.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/CLAUDE.md#general-deltas-reconstructed-mode) states.
- **The compiler hook is removed.** `--q3-merged-index`, `Q3MergedIndexBinding.java`, and its test are deleted; the hand-written circuit replaced it on 2026-11-10.
- **The current hybrid is named "selective routing"** (the scan reads each touched group once and routes only requested entries to the readers). It replaces "selective decoding with whole-group positioning" and the working name "routing by requests".

### 2026-11-16: Third pass over the unconfirmed choices

- **A reverse seek on a file run counts two decodes** of the key or value it lands on, because the file reader deserializes it twice (`best_match`, then the cursor's settled row). A memory run counts one. No Q3 path seeks backward (the callers are `lag.rs`, as-of joins, rank, row number, and time series), so the version 11 counts are unchanged.
- **The counter `filter_rejections` is renamed** (to `filtered_probes`, the exact probes that a file run's filters answer with no seek: the key-range filter, then a Roaring bitmap for integer keys whose span fits in 32 bits or else a Bloom filter).
- **Q3's hook stays for the Linux campaign.** The generic before and after state and declared join readers are the next work, on Mac, in parallel ([deferred.md](deferred.md#generic-readers-before-and-after-state-and-declared-join-readers)). *Amended on 2026-12-07: the before and after state is done (2026-12-04); declared join readers are dropped (see "2026-12-07: Terms over intermediate results stay hand-written in the query's hook").*
- **The readers sit behind no lock.** `collect` seals each reader into a read-only `SealedReader` (its requests and its finished partner batch), which the joins read without a `Mutex`; the driver and the worker take turns and never share the readers at once. The driving deltas are not read but moved into the view circuit's input handles, so they leave by `collect`'s return value (`Collection`), not through the read-only struct; `take_driving_deltas` is gone.
- **An item the user comments on with a minor adjustment is confirmed** as a whole: the adjustment is applied, and how I apply it (here the name `filtered_probes` and the `Collection` hand-off) needs no further confirmation.
- **Circuits stay hand-written.** The generic reader work declares readers and joins by hand; neither the view circuit nor the reader definitions are generated by compiler passes.
- **`ERROR_VIEW` is deferred and left open** ([deferred.md](deferred.md#error_view-in-the-hand-written-circuit-open)).

### 2026-11-16: One full block expansion per cache miss is accepted for now

A block written with prefix truncation (or with elided value headers) is rebuilt in full when its read misses the buffer cache, and a seek expands at most one block per column ([storage-layout.md](storage-layout.md#prefix-truncation-on-the-read-path)). The user accepts this cost for now and requires it to be documented as suboptimal. Only reconstructed mode pays it: native runs with the same flags, but its typed rows never qualify for either encoding (`front_codable_key`, `elidable_value_headers` in the storage file writer), so it saves no disk and expands no block. The encodings are part of the merged index's design, since only its byte-string keys and values qualify (user decision of 2026-11-16). The session-pass arms pay it equally; arm A expands key and value blocks, arm B value blocks only. Alternatives that search the encoded block are deferred ([deferred.md](deferred.md#search-a-prefix-truncated-block-without-expanding-it)). The rebuild is called a block expansion and is counted apart from item decodes, from measurement version 12.

### 2026-11-17: Directory CLAUDE.md files are short; long reference goes to sibling files

The user decided on 2026-11-17 that each directory's `CLAUDE.md` stays short (about 50 to 150 lines): purpose, contracts, a map of files and symbols, commands, and test filters. Claude Code loads a directory's `CLAUDE.md` when it works there, so longer reference material goes into sibling `.md` files in the same directory, linked from the `CLAUDE.md`.

### 2026-11-17: An onboarding guide for a new merged index

The user decided on 2026-11-17 that [new-merged-index.md](new-merged-index.md) is the guide for building a new merged index and its IVM programs (the MI_P work). It links each step to the `CLAUDE.md` of the directory that owns it.

### 2026-11-17: Superseded material is folded into history.md

The user decided on 2026-11-17 that superseded and completed material (retired plans, roadmaps, dated smoke results, stale names) is folded into [history.md](history.md), not kept beside the current docs. This log keeps its own table of superseded decisions.

### 2026-11-17: Decisions are split by owner, and rules for any index or harness sit one level up

The user decided on 2026-11-17 to split this log by owner. Generic design and process decisions stay here. Q3-harness and measurement decisions moved, unchanged and dated, to [DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md) in `col-ivm/`. Rules that apply to any merged index or IVM harness sit one level up, in the root `CLAUDE.md` or `sql-to-dbsp-compiler/experiments/CLAUDE.md`, and are not restated in the Q3 directories, which hold only Q3-specific instances.

### 2026-11-19: Group reads skip runs by a prefix filter

User direction, after the 512/512 pilot (group reads seek 11 to 19 runs per group). It is an A/B arm first, off by default; the default is set after the A/B (user, 2026-11-19). In the Q3 harness the arm is `--index-prefix-filter`; off, the index keeps DBSP's whole-key filter and its group seeks seek every run, as before. A spine's batch factories carry a `FilterSpec`: the whole-key filter, a prefix filter, or both (the spec chooses; user answer). A merged index takes the spec from its own trie, a prefix filter over its group prefix (`KeyTrie::root_prefix_spec`, `batch::index_factories`), and no whole-key filter, since it makes no exact probe. `RunMerge::seek_group` probes each run behind the group (`Batch::maybe_contains_prefix`: key bounds, then the prefix filter) and parks the runs that cannot hold it; `ScanSession` seeks groups with it. Native spines use the same probe through `SpineSnapshot::retain_prefix`, which keeps only the runs that may hold a prefix; `CursorList` is unchanged. A file of at most 120 prefixes stores their hashes inline in the filter's header and keeps them in memory; a larger one stores a partitioned Bloom filter sized by the exact prefix count, read through the buffer cache. Supersedes "A prefix filter is not worth building for this" (2026-11-04). The compiler emitting specs for native primary keys of several columns is not done; Q3's native view makes only exact probes, which its whole-key filters answer. Decided 2026-12-03: on by default, always passed by the Q3 runner ([Q3 decisions](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open)).

### 2026-11-17: The goal is CH-benCHmark

The user's goal is to implement CH-benCHmark eventually (owner: a future harness beside `col-ivm`): TPC-C's transactions against a combined schema, with TPC-H's analytical queries adapted to it, including a Q3 analog over Customer, New-Order, Orders, and Order-Line. Its hierarchical keys (warehouse > district > customer > order > order line) suit a merged index, and its New-Order transaction is small by design. Until then, the TPC-H schema stays, and its workloads borrow TPC-C's shape: small transactions, NURand Customers, and sessions.

### 2026-11-19: The memtable's seal copies its leaves

The user decided on 2026-11-19 that the [memtable](memtable.md) keeps sorted-array leaves of deserialized items (not rkyv bytes) in a B+-tree and that its seal copies them, in key order, into the standard file writer, through `ListMerger` with one input. The same day's first design, slotted data blocks assembled into a file without a copy, is dropped: assembly works only per leaf, and an insert-efficient leaf is part empty, holds garbage, and cannot be prefix-truncated. The user corrected the reason the same day: leaf size is not the obstacle, since a file leaf is about 8 KiB. The copy is worth having for three things: packing half-full leaves into full ones, the writer's encodings, and clearing garbage and cancellations. With the copy, the memory layout is free of the file format; the choice of structure and whether the copy belongs at seal or at the first compaction are in [memtable.md](memtable.md), the latter as an open question.

### 2026-11-19: The memtable counts in RSS, soft-capped by its budget

The user decided on 2026-11-19 four things about the [memtable](memtable.md)'s first phase:

- It counts in RSS like any other memory, soft-capped by its budget, and Feldera's memory-pressure rule is unchanged. The harness lowers the RSS target if the memtable needs room. An exemption from pressure was rejected.
- It uses plain copy-on-write, accepted as the cost copy-on-write B-trees pay, and measured by counters. Keeping inserts pending while a snapshot holds the tree is only a note.
- It goes on integral spines only. The per-transaction accumulator gets none.
- The build has three phases: the memtable; cheaper inserts (`insert_tuples`, a per-leaf merge, the byte leaf); and measurement on Linux.

On 2026-11-20 the user dropped the phase of cheaper inserts entirely; the measurement on Linux is now phase 2. The dropped items are recorded in [history.md](history.md#2026-11-20-the-memtables-dropped-phase-of-cheaper-inserts).

On 2026-11-20 the user confirmed that inserts never stall for a seal: while a memtable is sealing, inserts fill a new one, and the total may overshoot the soft cap until the seal ends.

### 2026-11-23: The memtable dimension becomes the memory model: RSS pressure against budgets

The user decided on 2026-11-23, after reading the v18 memtable arms, that the memtable dimension is now a comparison of two memory models. Neither is a default yet.

- **`rss`**, the model of the 2026-11-19 entry above. Feldera's four pressure levels, computed on RSS with the cache and the memtable in it, place every run. The v18 arms (memtable off and on) belong to this model.
- **`budgets`**, the new one. Two budgets, the buffer cache for reads and the memtable for writes, and fixed rules for every other run:
  - seals and compaction outputs always become files;
  - compaction neither reads blocks into the cache nor caches its outputs;
  - step runs and accumulator inserts stay in memory, since the transaction bounds them;
  - pressure places no run, and the cgroup limit is the backstop.
- **A sub-arm of `budgets`: compaction memory charged or not.** Uncharged is RocksDB's default: a compaction's read and build buffers are a small constant per job and could run on another machine. Charged reserves those buffers in the buffer cache's budget, as RocksDB can for some cache entry roles (`cache_usage_options`). Compaction's CPU and device time are reported on their own axis either way. The uncharged arm was replaced the same day by a job-limited pool: see the next entry.

The reason: with the memtable on, an integral insert never reaches pressure, but the memtable's bytes still raise RSS, and `critical` then writes step and accumulator runs as 2 KiB files. Two controls relieve the same memory, and a cache sized near the target reaches `critical` by construction. The reading behind it is in [MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/NARROW-PAYLOAD-RESULTS.md#memtable-at-512-mib-2026-11-20).

The design is in [memory-model.md](memory-model.md). Unconfirmed choices of the design: the names `rss` and `budgets`; whether a seal's output stays cached (RocksDB's `prepopulate_block_cache = kFlushOnly`); how a charge is held in DBSP's buffer cache (proposed 2026-11-23: a pinned dummy entry, as RocksDB's `CacheReservationManager` holds its handles; on 2026-11-23 the user decided that a reservation that does not fit waits; built the same day; the user then decided, as good enough for now, a cap of a quarter of the cache's capacity and a fixed estimate reserved once before each merge or seal and never resized; and a wait that is not first-come, first-served, accepting possible starvation rather than building a scheduler); no cap on step memory until a large-transaction run shows a need.

### 2026-11-23: Compaction memory under budgets: a job-limited pool by default, the charge as the alternative

The user pointed out that a simpler pool makes the charge's subtleties moot: let compaction use its own pool, with a primitive limit such as two jobs at a time, as RocksDB's `max_background_jobs` (default 2) does. Decided 2026-11-23:

- **Replace the uncharged arm.** Under `budgets`, compaction memory is either `pool` (a job limit, the default) or `charge` (the cache reservation of the entry above, as built). The unbounded case is dropped. Under `rss` neither applies.
- **Seals are outside the limit,** as RocksDB's flushes have their own high-priority pool. A spine seals at most one memtable at a time.
- **The shard design stays:** reservation pieces of at most a sixteenth of a cache shard.
- **The limit** is `StorageOptions::compaction_jobs`, default 2. It limits the merges open at once, from the moment a merge opens its cursors and builder until its output closes.

The pool is first-come, first-served, so it cannot starve a merge. The runs report `peak_open_merges` under every model, so the concurrency of a run without the pool is measured. The design is in [memory-model.md](memory-model.md#what-is-genuinely-new); the Q3 flags are `--compaction-memory pool|charge` and `--compaction-jobs`, measurement version 22.

### 2026-11-19: MI_P starts with Q14, in its own index crate

The user decided on 2026-11-19 that MI_P's first served query is Q14 (`L ⋈ P` on `partkey`: one join, no trace reads), and that MI_P's index library is a new sibling crate, `sql-to-dbsp-compiler/experiments/merged-index-p/`, modeled on `merged-index-col/`. Its payloads carry Q14's columns only; each later query adds its columns and regenerates. Where MI_P's readers, view circuits, and harness live stays open.

### 2026-11-20: MI_P's readers live in its index crate; transaction state is generic

The user decided on 2026-11-20 that MI_P's Q14 readers live in `merged-index-p/`, as Q3's live in `merged-index-col/`, and that the query-independent part of a query's reader state moves to DBSP's generic layer before MI_P uses it: `dbsp::trace::merged_index::transaction` holds `TransactionViews` (publish, collect once, sealed readers, partner reads with the contract check, finish), `SessionReads` with `measure_collection`, and the hook's weight arithmetic (`Weighted`, `consolidate`, `multiply_weights`). Each query keeps its readers, its routing hook, and its joins. Where MI_P's view circuits and harness live stays open.

### 2026-11-20: Q14's view circuit lives in `q14-ivm-baseline/`

The user decided on 2026-11-20 that MI_P's Q14 view circuit is a crate of its own, `sql-to-dbsp-compiler/experiments/q14-ivm-baseline/q14-trie-view-circuit/`, written by hand like `q3-trie-view-circuit`, and that the Q14 harness of step 5 will live in `q14-ivm-baseline/` too. Whether that harness shares code with the Q3 harness (for example through a shared crate) is decided with step 5.

### 2026-11-20: Q14's step 5 is a correctness harness with a driver of its own

The user decided on 2026-11-20 that MI_P's step 5 builds only the correctness harness: the base circuit and the native view circuit generated from SQL, the index upkeep, both modes in one runtime, and the byte-for-byte transcript comparison (`q14-ivm-baseline/verify.sh`). Measurement (timing, images, `measure.py`, TPC-H data) is a later step. The harness is a small driver of its own that follows the Q3 harness's structure and shares no code with it; whether the measurement shares the Q3 harness's code, for example through a shared crate, is decided when measurement starts.

### 2026-12-03: Direct pushes for owned directories, pull requests for shared code

The user decided on 2026-12-03 how the two contributors share `main`. The MI_P contributor pushes directly to `main` for work inside the directories he owns: `sql-to-dbsp-compiler/experiments/merged-index-p/` and `sql-to-dbsp-compiler/experiments/q14-ivm-baseline/`. A change outside them, such as to `crates/dbsp/`, `merged-index-col/`, the SQL compiler, this file, or a `CLAUDE.md` outside his directories, goes through a pull request, as does any change that turns on a user decision (a default setting, a measurement claim). The pull request exists so that the user can make a pending decision: work that carries out a decision the user already gave, in planning or in chat, needs none and goes straight to `main` once its checks pass (clarified by the user on 2026-12-03, after the arm trim went through pull request #9 needlessly). An approved pull request is merged at once by whoever approved it or its author, and pull requests are stacked at most two deep. Other commits are reviewed after they land, by comments on the commit. The seven stacked MI_P pull requests that preceded this rule went stale for want of a merge; steps 1 to 5 were merged into `main` on 2026-12-03.

### 2026-12-03: COL owns its schema, the union of its eleven queries' columns

The user decided on 2026-12-03 that COL has a `schema.sql` of its own (as MI_P has), instead of reading Q3's `query.sql`, and that its payloads carry the union of the columns that the views of all eleven TPC-H queries COL serves read from Customer, Orders, and Lineitem: Q3, Q4, Q5, Q7, Q8, Q10, Q12, Q13, Q18, Q21, and Q22. The columns that join to an index outside COL (`c_nationkey`, `l_suppkey`, `l_partkey`) are included. Placeholder values were first accepted, as for MI_P; the same day the user decided that Q3's base tables carry the full columns too, so the index stores real values in both modes (below). [col-columns.md](col-columns.md) derives each query's columns.

Consequences:

- **Q3's stored bytes change.** The payloads widen from 1, 2, and 3 columns to 7, 6, and 10, so the golden bytes and the layout pins are re-pinned, and the reader rows Q3 decodes are wider. Q3 stays correct (`verify.sh` compares both modes byte for byte); only the sizes change.
- **Q3 stores real values.** Decided 2026-12-03: Q3's base tables carry COL's full columns, so native's base tables and the index store the same columns with real values, a fair comparison (Q3 measurement version 25, [Q3 decision](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-03-q3s-base-tables-carry-cols-full-columns)).
- **Images are rebuilt.** The image digest covers `col.mi`, `schema.sql`, and `merged-index-col/src`, so every earlier image is invalid (Q3 measurement version 24). The version 18 numbers stay historical pilots on the narrow payload.
- **The owner derivation is shared.** `prepare`, `OrphanLines`, and `lines_below` move from the Q3 harness into `merged-index-col` (`owners`), typed on COL's rows, so any COL query's experiment reuses them.
- **Adding a query** adds its columns to `schema.sql` and `col.mi`, regenerates, and re-pins ([new-merged-index.md](new-merged-index.md#adding-a-query-to-an-existing-index)).

### 2026-12-04: Reuse images when a new version's change is orthogonal or adjacent to the test

The user decided on 2026-12-04, after stopping a reload of the Q3 images for measurement version 24 ("loading takes forever"): when a new version changes the image sources, keep measuring on the existing images if that change is orthogonal or adjacent to what the runs test. Rebuild only when the change is what the runs measure, or the user asks. The runner refuses images whose `image_sources_sha256` differs from the checkout's, so reuse means measuring from a checkout at the images' version and recording that version with the results. Before an image build, a plan or report says what changed in the image sources and whether it touches the tested dimension; when that is unclear, the user decides. Example: the K = 10 memory-model cross runs on version 23 images, since version 24's wider COL payloads are adjacent to the memory model.

### 2026-12-04: The R⁻ ⊕ ΔR merge leaves the per-query hook (tagged overlay)

The user decided on 2026-12-04 that the merge of `Old` with `Dlt` for an after-state read belongs in the scan, not in each query's hook. The 2026-11-12 entry above stands for everything but how the routing gets `Dlt`'s rows; its two reasons are kept.

- **`Dlt` is a source of the scan's `RunMerge`.** `capture` decodes each payload of `Dlt` once (for the streams that some reader drives or reads in the after state) and hands the decoded entries on. The scan then merges `Old`'s runs and those entries in key order, so a key that only `Dlt` holds is an ordinary position. `RunMerge::take` is tagged: it reports `Old`'s values (still encoded, decoded only if some reader keeps the entry) and `Dlt`'s values (already decoded) apart, and never adds a `Dlt` weight to an `Old` weight (`prop:overlay`: the after state is the unconsolidated sum).
- **A reader declares its state.** `ReaderDefinition::STATE` is `Before` (`Old`'s values) or `After` (`Old`'s and `Dlt`'s). The generic `route` gives each keeper its state's values, so a query writes no merge. A before reader never keeps a key that only `Dlt` holds.
- **The driving deltas are built after the scan.** `build_deltas` consumes the decoded entries one at a time into the typed deltas `ΔC`, `ΔO`, `ΔL`. The routing no longer borrows a delta (`DeltaCursor` is gone), so the `requested_slice` owner no longer sees a forward merge of `ΔC` and `ΔO` on the collecting thread. `delta_ms` is the capture plus this build (measurement version 26).
- **Q3's hook shrinks.** It fires at the customer, once, and at an order only if `J⁺` requests it, `Dlt` holds it, or `ΔC` makes `O⁻` request its customer; never at a line item. `begin`'s delta loading, `orders_before`, `take_delta_orders`, `customer_if_absent`, `end`, the `ΔC` pushes into `C⁺`, and the hand-closed `C⁺` entry are removed. MI_P's Q14 `part()` step goes the same way (`P⁺` is an after reader).
- **The 2026-11-12 reasons are kept.** `Dlt` is decoded once: in `capture`, not again in the scan. No delta is cloned: the typed deltas are built by consuming the decoded entries, so one decoded form is alive at a time. What the user rejected on 2026-11-12 was the per-group buffers and the clone of `ΔC`, neither of which returns. The memory held between `capture` and the end of the scan is `Dlt`'s decoded payloads, not narrow typed rows: a measured cost to watch in a large transaction.
- **One scan serves several queries.** COL's transaction (`ColTransaction`) owns the publication and the one scan; a query contributes its readers, its driving deltas, and its steps (`ColQuery`). Q3 and Q12 are the queries so far; a further COL query adds its readers and its hook steps, if it has any, to the same scan.

Q3's transcripts are byte-identical to those before the change; the counters change as the tests explain (`cursor_opens` counts the decoded source, `positions` counts the keys that only `Dlt` holds).

### 2026-12-04: A predicate without a substitution parameter stays in the maintained view

The user decided on 2026-12-04, for Q12, which of a query's predicates a maintained view keeps. A predicate that uses no TPC-H substitution parameter, a constant filter included, stays in the view. A predicate that uses a parameter goes to the residual query, which runs over the view. Q12's view keeps `l_commitdate < l_receiptdate AND l_shipdate < l_commitdate`; `l_shipmode IN (…)` and the `l_receiptdate` range use parameters and go to the residual, so their columns are selected by the view. This sharpens the 2026-09-28 entry above, whose reason holds: unchanged rows are still needed when a parameter changes, so a parameterized filter cannot be applied while the view is maintained. Q3's predicates all use parameters, so its view `V3` keeps none.

Consequences, which the Q3 harness's [2026-12-07 entry](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-04-q12-is-a-second-view-in-q3s-program-structure-fixed-2026-12-07) states for the harness:

- **A reconstructed view applies the predicate in its circuit.** The index serves eleven queries with different predicates, so it keeps every line item, and a reader cannot drop rows: the hand-written circuit applies σ to `ΔL` and to the partner lines below its join, where the SQL compiler places the native filter.
- **A reader may filter its requests by the driving row** (`ReaderDefinition::requests_row`, default: every row; [shared-traversal.md](shared-traversal.md#the-request-filter)). Native filters `ΔL` before probing, so a line that fails σ costs it no partner read; Q12's `O⁺` requests only the lines that pass.
- **The `L⁻` side cannot be gated.** σ tests the partner line's own columns, which sit undecoded in `Old`, so reconstructed decodes every line of a changed order to test σ. This is a caveat of a shared index, stated and not worked around.

### 2026-12-07: Terms over intermediate results stay hand-written in the query's hook

The user decided on 2026-12-07 that a term over an intermediate result of a join stays hand-written in the query's hook (`ColQuery::visit`, before `route`): Q3's `J⁺` rows and the `ΔJ` that gives `L⁻` its requests (`Q3Query`). The hook is the design for such terms, not a step awaiting generalization. Q12 needs none.

- **What a declaration already says.** `ReaderDefinition` states that a reader is join-shaped: `PARTNER_STREAM = None` (the hook builds its rows) and `DrivingDelta::Join` (its requests come from a join). The trie implies the join key.
- **What a declaration would add is small.** `J⁺`'s partner is two (stream, state) pairs, `[(C, After), (O, After)]`, with a two-payload unfold. `L⁻`'s join operands are the sides of the delta rule, `ΔO ⋈ C[After] + O[Before] ⋈ ΔC`.
- **Evaluating it generically is `Q3Query`'s code made generic.** `route` would have to carry an ancestor's values (the customer after, `ΔC`) down to its orders, and consolidate `ΔJ`. The user chose to keep that code in the query.

This supersedes the deferred idea of declared join readers ([deferred.md](deferred.md#generic-readers-before-and-after-state-and-declared-join-readers)).

### 2026-12-08: The index supplies the state of the EXISTS operator

The user decided on 2026-12-08, for Q4, that the index supplies the state of an `EXISTS` operator as it supplies a join's partner. This extends [2026-11-11](#2026-11-11-dbsps-operators-stay-the-partner-reads-become-typed-readers), which covered only joins' partner reads.

- **The operators stay.** Calcite plans Q4's `EXISTS` as an aggregate over the late lines (`weigh`, then DBSP's incremental `aggregate`, whose output upsert takes back each key's old value), joined to `Orders`. The reconstructed circuit builds DBSP's own `weigh`, `AggregateIncremental` and `Upsert`, and replaces only the two traces they read, as the supplied-snapshot join replaces the join's two (`dyn_aggregate_linear_with_snapshot_readers`, [crates/dbsp/CLAUDE.md](../../../crates/dbsp/CLAUDE.md#aggregate-with-supplied-snapshot-readers)). The aggregate's algorithm and output are DBSP's.
- **What the readers are.** The aggregate's input integral is `N⁺`, the late-line counts of the requested orders after the transaction. The output integral before the transaction is `D⁻`, the orders that had a late line. The aggregate is not a join, so its reads come from its own groups, the orders whose late-line count changes.
- **Later queries.** Q21 and Q22 (`EXISTS`, `NOT EXISTS`) are COL queries that reuse the operator.

### 2026-12-08: Q4's hook computes the late-line counts

The user decided on 2026-12-08 that Q4's late-line counts are computed in the query's hook, per [2026-12-07](#2026-12-07-terms-over-intermediate-results-stay-hand-written-in-the-querys-hook): terms over intermediate results stay hand-written there.

- **Why Q4's hook closes an order.** Q3's hook acts at a parent, before its children. A late-line count is known only after an order's last line, so Q4's hook counts the late lines at each line of an open order, and when the order ends (at the next order, at the next group, or in the new `ColQuery::finish`, which the scan calls after the last group) pushes `N⁺`'s row with the after count and `D⁻`'s row if the before count is positive.
- **Hook-built readers.** `N⁺` and `D⁻` store no partner stream (`PARTNER_STREAM = None`), like Q3's `J⁺`. `DrivingDelta::Join` now means "requests the hook computes" and no longer only "the output of a join": `D⁻`'s requests are the orders of `σ_late(ΔL)` and of `ΔO`, which the hook finds in key order during the scan.

### 2026-12-08: The native structure stays

The user decided on 2026-12-08 that the reconstructed circuit keeps the native plan's structure: each traced read keeps its own meaning, and a reader is shared only between two reads of the same relation in the same state. Q4's native plan holds four traces: the aggregate's input trace, the upsert's output trace (`D`), and the join's traces of `O` and of `D`. The reconstructed circuit has three readers, because the upsert's output trace and the join's trace of `D` are two copies of one relation, `D` before the transaction; they differ only in the keys they are read at, so one reader, `D⁻`, serves both. No operator is merged, and no read of a different state shares a reader. Extended on 2026-12-15 across views ([view-sharing.md](view-sharing.md#which-reads-share-a-reader)).

### 2026-12-09: Views beyond the trie split at a sort boundary

The user decided on 2026-12-09, working through Q10, how a reconstructed view reads tables outside its merged index. The design, its Q10 example, and the rejected alternatives are in [pipeline-boundary.md](pipeline-boundary.md).

- **Each mode's plan.** Native runs the plan Feldera's optimizer judges best. Reconstructed chooses its own, provided the paper can say how an optimizer reaches it; the trie's shape and the advisory plan's 100:1 size ratio are such hints.
- **The pipeline.** The scan session maintains one order-preserving pipeline over the trie's tables, at the leaves of the plan, and emits its change `ΔW` in trie order. No off-trie join and no lookup in a separate index enters it.
- **The boundary.** `ΔW` is re-indexed on the off-trie key into `W`, an indexed view (the paper's Case 2, a sort boundary). Above it, every operator and trace is stock DBSP; the technique stops at the trie.
- **Accounting.** `W`'s trace and the separate indexes are view state above the boundary, reported beside native's traces; `W` is stored once. Decided 2026-12-14: `W` is stored only when an off-trie partner can change ([below](#2026-12-14-an-unchanging-off-trie-table-is-joined-by-index-nested-loop)).

This amends [the circuit is the plan](#2026-11-11-dbsps-operators-stay-the-partner-reads-become-typed-readers) (2026-11-11) and clarifies [the native structure stays](#2026-12-08-the-native-structure-stays) (2026-12-08), which concerns reconstructing an operator, not the join order.

### 2026-12-10: Scan-session deck directions

These directions apply to the scan-session advisor deck ([slides-scan-session/](slides-scan-session/README.md)); they do not set research scope.

- **Main talk.** Locality and passing untouched groups (with the whole-group over-read on the same slide), the scan's merge of `Old` and `Dlt` framed as compaction-like work, `RunMerge`, group reads without an exact probe (the prefix filter), the decode-once rules, the hook for terms over intermediate results, one scan for several views, DBSP's operators staying, and the sort boundary of views beyond the trie.
- **Appendix or notes.** The path and range read taxonomy, the request filter's shared-index caveat, the counters, owner derivation, and engineering details: byte layout, the payload codec, `RowBuilder`'s entries, lifetimes, and read owners.
- **Format.** An informal talk: minimal text, no overlays or transitions, sources and qualifications in the notes only. The user's own implementation milestones carry a "built" tag.
- **Running example (revised the same day).** The three-table join `V = C ⋈ O ⋈ L` on the write-up's instance tree, without invoices; the views `V3`, `V12` and `V4` are named only where one scan serves several views. `RunMerge` moves to the appendix as an engineering detail.

### 2026-12-14: An unchanging off-trie table is joined by index nested loop

The user decided on 2026-12-14 that the stored `W` of the [2026-12-09 decision](#2026-12-09-views-beyond-the-trie-split-at-a-sort-boundary) exists only when an off-trie partner can change ([pipeline-boundary.md](pipeline-boundary.md#an-unchanging-partner-needs-no-stored-w)).

- **What the stored `W` is.** It is the stock join's integral of its pipeline input, keyed on the join key, and it serves only the term `W⁻ ⋈ Δ(partner)`. The term `ΔW ⋈ partner⁺` needs no stored `W`: the scan session derives `ΔW` each transaction from the index, which holds `W`'s state in trie order.
- **Which tables are unchanging.** Only Nation and Region, whose sizes TPC-H fixes at 25 and 5 rows. Each loads in the first load transaction, and both modes refuse a change to it in any later transaction. The join is `ΔW ⋈ N⁺`, from stock operators that keep no integral of the pipeline side.
- **Which are not.** Supplier and Part may change, so their joins (Q5, Q7, Q8, Q21) are full stock joins that keep the integral of the re-indexed `ΔW`.
- **Native under the same assumption.** Feldera cannot declare a table unchanging, so size comparisons exclude the native traces read only by the zeroed terms (for V10, Customer by nationkey). Native is thus compared as if Feldera had the declaration, so no extra run is needed ([pipeline-boundary.md](pipeline-boundary.md#an-unchanging-partner-needs-no-stored-w)).

### 2026-12-14: One view's cost comes from a build-time view set

The user decided on 2026-12-14, before COL's fourth view, that one view's cost is measured with a view set fixed at build time in both modes. A view's marginal cost is the full set against the set without it, each on its own images. A runtime switch was rejected: native's view circuit is generated as one unit, with traces shared across views, and a checkpoint restores only into the same circuit; reconstructed mode also keeps stock state of its own, which a runtime switch cannot remove. The mechanics are in [new-merged-index.md](new-merged-index.md) and [col-ivm/MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md).

### 2026-12-14: Every new view gets a small-scale image check

The user decided on 2026-12-14, after Q10's view landed with fixtures as its only data, that every new view gets a small-scale run on the Mac before it lands. The run uses dbgen at scale factor 0.01 and `prepare_inputs.py --pairs 2` (clustered workload only), and has five parts: a verified run in the single-process mode (each load, RF1 and RF2 transaction against the Rust reference join), a build of the images, a 1-run pilot from them, per-trace sizes from `image_space.py`, and a trace inventory (`trace_inventory.py` against `expected_traces.json`, with row counts from SQLite over the base `.tbl` files) that also names the native trace that size comparisons exclude. `col-ivm/view_check.sh` runs all of it. Its timings mean nothing. Its sizes at SF 0.01 reflect the size difference between the modes ([2026-12-18](#2026-12-18-the-view-checks-sizes-at-sf-001-reflect-the-size-difference)). An SQL oracle for the view's final state was considered and dropped: the per-transaction Rust reference of the verified run covers it, and an oracle would check only the final state. A new view adds its entries to `expected_traces.json` ([new-merged-index.md](new-merged-index.md#workflow)). Q14's experiment (MI_P) is under the same rule, but its script is the MI_P contributor's to write. It is `q14-ivm-baseline/view_check.sh` (2026-12-21), with its own `expected_traces.json` and Q3's inventory and size tools.

### 2026-12-18: The view check's sizes at SF 0.01 reflect the size difference

The user decided on 2026-12-18 that size checks stay at SF 0.01 and that their sizes reflect the size difference between native and reconstructed mode. The evidence is a run of the full view set at SF 0.1 (`view_check.sh --scale 0.1`, revision `5333e32bf`): every part grew about tenfold from SF 0.01, base, output views, operator state and index alike, so the ratio of the modes' operator state was the same, 4.3, at both scales ([col-ivm/MEASUREMENT.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/MEASUREMENT.md)). `--scale` stays for a later check of the same kind. Timings on the Mac still mean nothing.

### 2026-12-15: Views share whatever computes the same thing, whatever their columns

The user decided on 2026-12-15, planning V5 (TPC-H Q5), that sharing across a merged index's views must not be blocked by a difference in needed columns. Views that compute the same thing share it, carrying the union of their columns, as native's index sharing already does. The rule, the reader match, an example, and the counters are in [view-sharing.md](view-sharing.md).

It replaces the 2026-12-14 decision that each view runs its own pipeline (V10 now shares V3's chain) and extends [the native structure stays](#2026-12-08-the-native-structure-stays) (2026-12-08) across views. Also decided: a shared reader's counters are reported once under its views, and only `requests_by_view` is split, by consumer source (the chain's is `V3+V10`, later `V3+V10+V5`). Since 2026-12-19 the split is `sources`, which also gives each source's own `entries_filtered` ([col-ivm/DECISIONS.md](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#2026-12-19-the-report-gives-each-sources-counts-the-manifest-checks-coverage)).

### 2026-12-18: Readers come in classes

The user decided on 2026-12-18, planning V18 (TPC-H Q18), that a reader's output types come from its class, and that an aggregate's reader holds native's own batch. The design is in [reader-classes.md](reader-classes.md).

- **A weight is part of a record from the start**, and the LSM tree merges weights. The index's records stay `(key, payload, ZWeight)`. Readers reuse DBSP's `Batch` and `Builder` for their output type.
- **Two classes for now:** `JoinPartner` (an `OrdIndexedZSet` with `ZWeight`, for every join partner) and `AggregateInput<W>` (native's `OrdWSet<K, W, DynWeight>`, for an aggregate's input integral). Each definition names its class (`type Class = JoinPartner;`).
- **The aggregate swap uses native's `OrdWSet<K, A, DynWeight>`**, for V4 as well, and is generic over the accumulator `A`. The fork's relaxation of `dyn_weigh_generic` is reverted.

### 2026-12-20: Q19 is the second view over MI_P

The MI_P contributor asked on 2026-12-20 for the next query on MI_P, built as the existing queries and COL's are. It is Q19, which is Q14's join under constant predicates. The two views share one program, one scan, both readers, and both driving deltas ([view-sharing.md](view-sharing.md#mi_ps-shared-readers)), and a build chooses its views (the rule of 2026-12-14).

- **Columns added.** Part gains `p_brand`, `p_size`, and `p_container`; Lineitem gains `l_quantity`, `l_shipinstruct`, and `l_shipmode`. Every Part and Lineitem payload of MI_P changes, and so do both modes' base tables. Q14's earlier images are invalid, and its earlier sizes and timings are pilots on the narrow payload.
- **The view.** `V19 = σ(Lineitem) ⋈ Part`. Each arm of Q19's `OR` names a brand and a range of `l_quantity`, which are substitution parameters, so the whole `OR` goes to the residual query (the rule of 2026-12-04), each arm's containers and range of `p_size` with it: the `OR` is one predicate, and no constant is split off a disjunct. The tests that all arms share use constants and stay: `l_shipmode IN ('AIR', 'AIR REG')` and `l_shipinstruct = 'DELIVER IN PERSON'`. The view keeps the columns that the residual query tests: `p_brand`, `p_container`, `p_size`, and `l_quantity`. The ship mode `'AIR REG'` is the specification's text; dbgen writes `REG AIR`, so only `AIR` matches its data.
- **Compared with the workbook on 2026-12-21.** The definition was first derived from the specification, and it kept on Part the union of the arms' containers and sizes. At the user's pointer it was compared with the workbook, `key_trie_merged_index_order` (Section 4.E.15, Figure 4.18), which moves the whole `OR` up, and was changed to match it. Part is no longer filtered, so V19's `L⁻` source is every row of `ΔP`, as V14's is.
- **The small-scale check.** At first dbgen was not on the author's machine, and synthetic files of the same format (2,000 parts, about 60,000 line items, two refresh pairs) passed a verified run and a run from an image in both modes, with each view's row counts equal to SQLite's. On 2026-12-21 the check ran on dbgen's files at scale factor 0.01 (`q14-ivm-baseline/view_check.sh`, the rule of 2026-12-14): a verified run, both images, a pilot, and the trace inventory. Every trace of each image is listed, and each count equals SQLite's. With the definition first derived from the specification, V19 natively added σ(Part) by `p_partkey` (118 parts), σ(Lineitem) by `l_partkey` (2,033 lines) and its view (129 rows). The check ran again with the workbook's definition: natively, V19 shares V14's trace of Part, which the compiler widens to both views' columns (2,000 parts), and adds σ(Lineitem) by `l_partkey` (2,033 lines over 1,278 parts) and its view (2,033 rows); in reconstructed mode it adds only its view. Nothing is measured yet.

### 2026-12-20: Q20 is the third view over MI_P

The MI_P contributor asked on 2026-12-20 for features before performance, with each query as a change of its own. Q20 follows Q19 as the last query on MI_P with one join. It is the first view that reads Partsupp, so it adds a driving delta, `ΔPS`, and a shared reader, `PS⁻`; it shares `P⁺` ([view-sharing.md](view-sharing.md#mi_ps-shared-readers)).

- **Column added.** Part gains `p_name`. Every Part payload of MI_P changes, and so do both modes' base tables, so images are written anew.
- **The view.** `V20 = Part ⋈ Partsupp` on `partkey`, with `p_name`, `ps_suppkey`, and `ps_availqty`. Three of Q20's predicates use substitution parameters: the prefix of `p_name`, the year of the shipped quantities, and the nation. The correlated `ps_availqty > 0.5 * SUM(...)` uses none, but it is a term over an intermediate result, the sum of that year's lines. All go to the residual query (for the first three, the rule of 2026-12-04), which also reads Lineitem, Supplier, and Nation.
- **The refreshes do not reach it.** TPC-H's refreshes change only Orders and Lineitem, so `V20`'s upkeep is tested by the general transcript and the proptests. Reconstructed mode keeps no partner trace for it, only the view's own; native keeps a Partsupp trace and widens the Part trace that `V14` and `V19` read.
- **Compared with the workbook on 2026-12-21.** `V20` is the workbook's (`key_trie_merged_index_order`, Section 4.E.16). Its table of the views (Table 4.7) lists only the colour as moved up, but its own text moves the filter on `l_shipdate` up too, and the nation's filter sits in the residual query; the table's entry should read "color, date, nation".
- **The small-scale check.** The synthetic files of Q19's entry, with Partsupp's 8,000 rows, passed a verified run and a run from an image in both modes, with every view's row counts equal to SQLite's. On 2026-12-21 the check ran on dbgen's files at scale factor 0.01, as Q19's did, and every count of the trace inventory equals SQLite's: natively, V20 adds Partsupp by `ps_partkey` (8,000 supplies of 2,000 parts) and its view (8,000 rows), and the Part trace that it shares with V14 carries `(p_type, p_name)`; in reconstructed mode it adds only its view. Nothing is measured yet.

### 2026-12-20: Q17 is the fourth view over MI_P

Asked for with Q20, as a change of its own, and modelled on COL's Q18: DBSP's aggregate, with its two integrals read from the index through hook-built readers. It is MI_P's first view with an aggregate and its first with a hook.

- **The view.** `V17` holds the line items whose `l_quantity` is below `0.2 * AVG(l_quantity)` over their part. The comparison uses no substitution parameter, so it stays in the view (the rule of 2026-12-04). `p_brand` and `p_container` go to the residual query with the final sum.
- **No column added.** The index already carries what it reads, so MI_P's payloads keep their bytes.
- **The plan is the workbook's, and native's.** Decided 2026-12-21: `J₁ = L ⋈ P` first, then `J₁ ⋈ A`, as the workbook's served program joins (`key_trie_merged_index_order`, Section 4.E.13, Table 4.19). The first version joined the part with its average first, `J = P ⋈ A`, then `L ⋈ J`, as COL's chain joins `C ⋈ O` first, so that the hook built one row per part; the user chose the workbook's order once the two were compared. Now `J₁` is V14's join, with the same shared readers, and the hook builds `J₁⁻`, one row per line before the transaction.
- **It reads whole parts.** A changed line can move its part's average past the part's other lines, and a changed part joins every line, so the scan takes every entry of each part with a changed line or row. The other views leave such a part after its first entry. Its cost is not measured.
- **Compared with the workbook on 2026-12-21.** The definition was first inferred, since the workbook was not available to its author (2026-12-20), and it matches the workbook's (`key_trie_merged_index_order`, Section 4.E.13): brand and container move up, and the comparison with a fifth of the average stays as a residual join condition. The join order did not, and was changed (above).
- **The small-scale check.** The synthetic files of Q19's entry passed a verified run and a run from an image in both modes, with every view's row counts equal to SQLite's. On 2026-12-21 the check ran on dbgen's files at scale factor 0.01, as Q19's did, and every count of the trace inventory equals SQLite's: natively, V17 adds its aggregate's input and output (2,000 parts each), the join `L ⋈ P` by partkey (60,175 rows), and its view (5,352 rows), and widens the Part and Lineitem indexes it shares; in reconstructed mode it adds only its view.

### 2026-12-20: Q16 is the fifth view over MI_P

The MI_P contributor asked on 2026-12-20 for the remaining queries on MI_P (Q16, Q2, Q9), each as a change of its own. Q16 is the first MI_P view that reads a table outside the index, and it follows COL's V5: a trie pipeline, a sort boundary, and stock DBSP above it ([pipeline-boundary.md](pipeline-boundary.md#v16-an-antijoin-above-the-boundary)).

- **The view.** `V16` gives, for each `p_brand`, `p_type`, and `p_size`, the number of distinct suppliers without a complaint. The test of `s_comment` uses no substitution parameter, so it stays in the view (the rule of 2026-12-04). The brand, the type's prefix, and the sizes use parameters, but each tests a grouping column, so the residual query applies them to the groups.
- **No column added** to the index. Both modes' base circuits gain Supplier with every dbgen column, as COL's base circuit has the tables outside COL, so images are written anew (format 5).
- **The antijoin reads no index.** Supplier is outside MI_P, and the grouping is not on the trie. The appendix lists both as traces.
- **The pipeline is V20's.** `W = PS ⋈ P` is one join in the circuit, with the union of the two views' columns ([view-sharing.md](view-sharing.md#mi_ps-shared-readers)). Supplier may change, so V16 stores `W` by `ps_suppkey`.
- **The refreshes do not reach it**, as for Q20. The general transcript, the proptests, and the hand-written circuit's tests change Supplier, alone and with the other tables.
- **Compared with the workbook on 2026-12-21.** `V16` is the workbook's (`key_trie_merged_index_order`, Section 4.E.12, Table 4.18): the filters on brand, type and size test only the grouping's keys, so they pass it and move up; the antijoin with the suppliers that have complaints stays; and the view is the grouping itself. So is the order: `J₁ = PS ⋈ P` at partkey, then the antijoin with Supplier, a trace.
- **The small-scale check.** Synthetic files with 100 suppliers passed a verified run and a run from an image in both modes, with every view's row counts equal to SQLite's. On 2026-12-21 the check ran on dbgen's files at scale factor 0.01, as Q19's did, and every count of the trace inventory equals SQLite's (1,987 groups; 7,997 pairs of group and supplier). Natively, V16 adds `PS ⋈ P` by supplier, the distinct's input, and the count's input and output, and widens the Part and Partsupp indexes it shares. In reconstructed mode no trace lies in the region `trie_pipeline`; above it are the stored `W` (100 suppliers, 7,997 values), the distinct's input, the count's input and output, and the view. No supplier at that scale has a complaint, so the traces of the complaining suppliers are empty in both modes, hold no file, and are beyond the check. Nothing is measured.

### 2026-12-20: Q2 is the sixth view over MI_P

Asked for with Q16, as a change of its own. Q2 reads the most tables outside the index: Supplier, Nation, and Region. It takes nothing new from the index, since `PS ⋈ P` is V20's and V16's pipeline, and it follows COL's V5 above the boundary ([pipeline-boundary.md](pipeline-boundary.md#v2-the-same-stored-w-joined)).

- **The view.** `V2` joins every supply with its part, its supplier, and the supplier's nation and region. Each of Q2's predicates uses a substitution parameter (the size, the type's suffix, the region), so the view has none (the rule of 2026-12-04).
- **The minimum stays in the residual query.** Q2 keeps a part's cheapest supply within the chosen region. The region is a parameter, and the appendix lists three later joins and no aggregate for Q2, so the view has no minimum. A minimum for each part and region would use no parameter. Whether `V2` should keep one is still to be confirmed.
- **Columns added.** Part gains `p_mfgr` and Partsupp `ps_supplycost`. Every Part and Partsupp payload of MI_P changes, and so do both modes' base tables, which also gain Nation and Region with every dbgen column. Images are written anew (format 6).
- **One stored `W` for two views.** V2 and V16 both join Supplier on `ps_suppkey`, so they share the re-indexed `ΔW` and its integral, with the union of their columns (the rule of 2026-12-15, [view-sharing.md](view-sharing.md#mi_ps-shared-readers)). A build with V16 alone therefore stores columns that only V2 reads, as a shared reader does. This is a choice still to be confirmed.
- **Nation and Region are unchanging**, as on COL (2026-12-14): both modes refuse a change to either after the load, and loading puts both into its first transaction, whatever the batch size.
- **The refreshes do not reach it**, as for Q16 and Q20. The general transcript, the proptests, and the hand-written circuit's tests change Supplier, Partsupp, and Part, alone and together.
- **Compared with the workbook on 2026-12-21.** `V2` is the workbook's (`key_trie_merged_index_order`, Section 4.E.1, Table 4.8): the filters on size, type and region move up; the region's stops at the minimum per part, since partkey does not determine the region, so the minimum and its join back leave the view; and the view joins each supply with its part, supplier, nation and region. So is the order: `J₁ = PS ⋈ P` at partkey, then Supplier, Nation and Region, each a trace.
- **The small-scale check.** Synthetic files, with five nations whose region does not exist, passed a verified run and a run from an image in both modes, with every view's row counts equal to SQLite's. On 2026-12-21 the check ran on dbgen's files at scale factor 0.01, as Q19's did, and every count of the trace inventory equals SQLite's (V2: 8,000 rows). Natively, V2 adds Supplier by `s_suppkey`, Partsupp by `ps_suppkey`, `RN` by `n_nationkey` and `SPSRN` by `ps_partkey`, and widens the Part index it shares; Region by `r_regionkey`, Nation by `n_regionkey` and `SPS` by `s_nationkey` are read only by a term for a Nation or Region change, so they are marked `excluded`. In reconstructed mode no trace lies in the region `trie_pipeline`; above it, V2 adds Supplier's trace and the integrals of Nation and Region, and its columns widen the one stored `W` that it shares with V16 (100 suppliers, 8,000 values). Nothing is measured.

### 2026-12-20: Q9 is the seventh view over MI_P

Asked for with Q16 and Q2, as a change of its own. Q9 is the last of the queries that MI_P serves, and the first that joins below the trie's root. On the trie it follows the workbook's order; above the boundary it follows COL's V5.

- **The view.** `V9` joins every line item with its part, the supply it was sold from, its order, its supplier, and the supplier's nation. Q9's one predicate, the colour in `p_name`, is a substitution parameter, so the view has none (the rule of 2026-12-04). The residual query computes the profit and sums it by nation and year.
- **No column added** to the index. Both modes' base circuits gain Orders with every dbgen column, so images are written anew (format 7).
- **The join order is the workbook's.** Decided 2026-12-21: `(L ⋈ PS) ⋈ P`, the order of the workbook's served program (`key_trie_merged_index_order`, Section 4.E.7, Table 4.13), which follows its served pipeline (Figure 3.18). The first version joined the part first, `L ⋈ (PS ⋈ P)`, to share that join with V2, V16, and V20; the user chose the workbook's order once the two were compared. V9 now shares `P⁺` with the other views, but no join. Native joins `PS ⋈ P` by itself.
- **Three readers of its own**: `PS⁺` and `L⁻` at `(partkey, suppkey)`, and `J₁⁻`, the lines with their supplies' costs, at `partkey`, which a hook builds (`merged_index_p::q9`). Its `L⁻` differs from the shared one in depth, so it is not shared ([view-sharing.md](view-sharing.md#mi_ps-shared-readers)).
- **It reads whole parts**, as Q17's view does: the scan takes every entry of each touched part. Passing from a part's row to the wanted supplies by seeking is a later matter of performance. Its cost is not measured.
- **Orders and Supplier may both change**, so the state above the boundary holds `W`'s rows twice, by order and by supplier ([pipeline-boundary.md](pipeline-boundary.md#v9-two-partners-that-can-change)).
- **The refreshes reach it**, unlike Q2's, Q16's, and Q20's views. The driver now loads Orders, inserts RF1's orders, and deletes RF2's orders with their line items. A refresh list must name `rf1_orders` beside `rf1_lines`, as `prepare_inputs.py` writes it.
- **Compared with the workbook on 2026-12-21.** `V9` is the workbook's (Section 4.E.7): the filter on the part's name moves up and stops at the grouping on nation and year, and the view keeps every sold line with its part, supply, order, supplier and nation. Its join order was not, and was changed (above).
- **The small-scale check.** Synthetic files, with one order in fifty missing, passed a verified run and a run from an image in both modes, with every view's row counts equal to SQLite's, as dbgen's files did later ([2026-12-21](#2026-12-21-mi_ps-views-agree-with-sqlite-on-dbgens-data)). On 2026-12-21 the rest of the check ran on dbgen's files at scale factor 0.01, as Q19's did, and ran again once V9 and V17 took the workbook's join orders: every count of the trace inventory equals SQLite's (V9: 60,175 rows). Natively, V9 adds Orders by `o_orderkey`, Lineitem by `l_orderkey`, Nation by `n_nationkey`, `OL` by `l_suppkey`, `NS` by `s_suppkey`, `OLNS` by `(l_partkey, l_suppkey)` and its own `PS ⋈ P` by `(ps_partkey, ps_suppkey)`, and widens the Part and Partsupp indexes it shares; Supplier by `s_nationkey` is read only by the term for a Nation change and is marked `excluded`. Lineitem's columns for V14, V17 and V19 are no longer a projection of their own, since V9 reads the row's other columns. In reconstructed mode no trace lies in the region `trie_pipeline`; above it, V9 adds its stored `W` by `l_orderkey`, Orders' trace, and its second join's own input `W ⋈ O` by `l_suppkey`, and shares Supplier's trace and Nation's integral with V2. Nothing is measured.

### 2026-12-21: MI_P's views agree with SQLite on dbgen's data

dbgen was installed on the author's machine on 2026-12-21, so the correctness part of the small-scale check (the rule of 2026-12-14) ran on dbgen's files for all seven views, at commit `ec546874b`. It ran again the same day at `9d602e5d1`, once V19, V9 and V17 followed the workbook, with the same result. It is tpch-kit's dbgen, built at `~/Local/tpch-kit/dbgen`, the default `DBGEN_DIR` of `col-ivm/view_check.sh`.

- **The data.** Scale factor 0.01: 2,000 parts, 8,000 supplies, 100 suppliers, 15,000 orders, and 60,175 line items. Two refresh lists, each with two pairs of RF1 and RF2. One is the clustered list of `prepare_inputs.py --pairs 2`, with 10 orders in each refresh. The other is heavier, made from dbgen's update sets 2 to 41: each RF1 inserts 200 orders with about 800 line items, and each RF2 deletes 200 base orders spread over the key range.
- **The runs.** In each mode and with each list: a verified run, which checks the load and every refresh transaction against the Rust reference, and a refresh run from an image. Every view's row count after the load and after each refresh equals SQLite's over the same files.
- **What it leaves untested.** The refreshes change only Orders and Lineitem, so `V2`, `V16`, and `V20` change only at the load; `verify.sh` tests their upkeep. SQLite's results are compared by row count only.
- **The rest of the check.** Later the same day the check gained a script and an inventory file of MI_P's own, `q14-ivm-baseline/view_check.sh` and `expected_traces.json`, with Q3's inventory and size tools; Q14's pull request brought them, and each later view's pull request added its traces and ran the check on its own commit: both images, a pilot from them, per-trace sizes, and the trace inventory. Every trace of each image is listed, and every count equals SQLite's; each view's entry above gives its traces. Nothing is measured.

## Superseded and withdrawn

Rows that concern the Q3 harness are in the [owner log](../../../sql-to-dbsp-compiler/experiments/col-ivm/DECISIONS.md#superseded-and-withdrawn).

| Date | Earlier position | Replaced by |
| --- | --- | --- |
| 2026-12-14 | Each view runs its own pipeline (`ColumnChain` instance); sharing between views is only the scan session's shared work. | 2026-12-15: views share whatever computes the same thing, whatever their columns ([view-sharing.md](view-sharing.md)). |
| 2026-11-12 | The routing borrows `ΔC` and `ΔO` from the hand-off structure and merges their rows into the after slices by hand, in the query's hook; `capture` builds the typed deltas. | 2026-12-04: `Dlt` is a source of the scan; readers declare `Before` or `After`; the typed deltas are built after the scan from the decoded entries. |
| 2026-11-23 | Under `budgets`, compaction memory is charged to the cache or left unbounded (`--charge-compaction-memory`, measurement version 21). | 2026-11-23: `pool` (default) or `charge`; the unbounded case is dropped (`--compaction-memory`, `--compaction-jobs`, version 22). |
| 2026-11-04 | A prefix filter is not worth building for group reads. | 2026-11-19: group reads skip runs by a prefix filter over the index's group prefix. |
| 2026-11-09 | Roadmap step 5: one operator drives the scan session, and its `on_group` callback evaluates `ΔJ` and `ΔV` per group and releases each group on return, in place of DBSP's two joins. | 2026-11-11: DBSP's operators stay; the partner reads become typed readers filled at collection. |
| 2026-11-09 | Selective execution's requests are withdrawn (deferred with `Visit`). | 2026-11-12, in part: requests, the kept path, and ready pairs apply at routing inside a touched group; `Visit` stays deferred. |
| 2026-11-11 | `J⁺` is `J`'s join re-evaluated per requested path over the after reads of two whole-group readers; the joins probe whole touched-group batches. | 2026-11-12: each reader holds its driving delta's requests and keeps only the rows it drives; `ΔJ` and `J⁺` are computed at routing. |
| 2026-10-12 | Placement map from the same transaction's Orders rows; changes outside RF1/RF2 are unsupported by design. | 2026-11-10: general deltas; `prepare` gives each order owners and orphan lines wait in a side store. |
| 2026-11-09 | `GroupStart::{PrefixSeek, ProbeThenRange}` A/B-tests the root probe; the 2026-11-04 root probe applies to buffered group reads. | 2026-11-09: group reads use no exact probe; path reads keep `seek_key_exact`. |
| 2026-11-03 | One scan session serves both executions, through readers with request queues, a group reader for buffered execution, and passing of unread domains by seeking. | 2026-11-09: buffered execution only; groups inferred from `Dlt`; `on_group` callback; no seeking past unread domains. |
| 2026-10-23 | Run the base and view circuits in separate runtimes, splitting the cache evenly. | 2026-11-05: one runtime and one cache for both circuits. |
| 2026-10-14 | Leave the record-size gap open; schedule no encoding work. | 2026-10-16: typed values and front-coded byte-string keys. |
| 2026-10-16 | Store the typed `SourcePayload` enum as the value. | 2026-10-19: packed, untagged bytes per placement. |
| 2026-09-28 | Compose the Q3 circuit by hand; compiler shape control is an optional later route. | 2026-10-12: the compiler hook is the current approach. 2026-10-29: hand-written again, for the shared-traversal mode only. |
| 2026-09-28 | Require a transaction-level folded-key uniqueness check before a delta is incorporated. | 2026-10-12: no validator; uniqueness follows from the base tables' primary keys. |
| 2026-09-28 | A physical old/new bit, or base/pending bit, in each stored record. | 2026-09-28: before/after read handles. |
| 2026-09-28 | Reuse Feldera's grouped key/value batches unchanged for the merged index. | 2026-09-28: flat folded keys with an adapter over the same LSM machinery. |
| 2026-09-28 | A filtered, aggregate-first, five-state Q3 example. | 2026-09-28: the predicate-free join `V`. |
| 2026-09-28 | Q3 and operator semantic checkers as evidence. | Excluded by the user as unvalidated agent byproducts. |
| 2026-10-08 | A ban on the phrase "residual execution". | Withdrawn on 2026-10-12. |
| 2026-10-08 | "Five advances per join" in the slide walkthrough. | Not carried forward. |
| 2026-11-16 | Declared join readers (`J⁺`, `ΔJ`) replace what remains of Q3's hook, so that `q3.rs` holds only definitions. | 2026-12-07: terms over intermediate results stay hand-written in the query's hook. |

## Open questions

- **Is the interesting-ordering shape required?** Reconstructing state from a merged index may require the circuit to read state in the merged index's order (customer > order > line). If so, the compiler cannot always produce that shape, and some queries will need hand-written circuits. *Answered in part 2026-12-09: the reconstructed mode chooses its own plan and its circuit is hand-written ([views beyond the trie](#2026-12-09-views-beyond-the-trie-split-at-a-sort-boundary)).*
- **Clustered primary storage.** Deferred; see the secondary-storage decision.

### 2026-11-20: Q14's measurement leaves the Q3 harness unchanged

The user decided on 2026-11-20 that Q14's measurement shares no code with the Q3 harness and does not change it: `q14-ivm-baseline/` gets its own driver, which takes from Q3 only what it needs. The first version runs TPC-H's refreshes, which reach Q14 only through Lineitem (RF1 inserts line items; RF2 deletes the line items of the named orders, found in the base circuit's Lineitem in both modes, since MI_P is keyed by part), as a smoke run at a small scale factor. Its timing follows Q3's accounting (`base_ms` with `index_ms`, `forward_ms`, `delta_ms`, `q14_ms`, `ivm_ms = delta_ms + q14_ms`), with base and IVM side by side. Images, cgroups, base-block eviction, run counts, diagnostics, and Q3's other workloads are left out until they are needed.

*Amended 2026-12-22: the driver is still its own, and Q3's driver is unchanged, but the measurement now reuses three of `col-ivm/`'s tools: `image_space.py`, `trace_inventory.py` and `layer_blocks`. MI_P's changes to them keep COL's results.*

### 2026-11-22: Q14 is measured with Q3's image and cgroup method

The user decided on 2026-11-22 that Q14 is measured with nearly the same method as Q3, after being told that the merged index is designed for storage-resident state. The SF 1 runs without a memory limit kept native's Part trace in memory, which favored native. The Q14 driver gained a load program and a refresh program that meet at an image (`--write-image`, `--from-image`), base-block eviction after each base transaction, and Q3's arm A storage format. Its own runner, `q14-ivm-baseline/measure.py`, runs each refresh program in a cgroup with a 1 GiB `memory.max` and no swap, a 256 MiB cache, and a 512 MiB memory target, from a fresh copy of its image with the inputs dropped from the page cache. The Q3 harness stays unchanged. SF 1 goes first; SF 10 waits for its results.

### 2026-12-15: The stored W is an explicit, named trace

The user decided on 2026-12-15, planning V5 (TPC-H Q5), that the stored `W` ([pipeline-boundary.md](pipeline-boundary.md#a-partner-that-can-change-the-stored-w)) is a trace in its own right: stored once, built explicitly in the named DBSP region `stored_w`, and keyed by `l_suppkey`, with the nation equality `s_nationkey = c_nationkey` applied as a filter in the join's output function. DBSP's trace cache lets the join with Supplier reuse that one trace. (Since 2026-12-21, `shared_pipeline_output` builds the trace and the joins that read it, [below](#2026-12-21-the-boundary-join-is-shared_pipeline_output).) V5's stored `W` holds V5's columns only; whether Q7, Q8 or Q21 share it is a question for their plans.

### 2026-12-21: The boundary join is `shared_pipeline_output`

The user decided on 2026-12-21, adding V7 and V8 (TPC-H Q7 and Q8), and chose the name, that the join of a stored `W` with a partner table is built by `Stream::shared_pipeline_output`, not by stock `join_generic` or `join_generic_with_snapshot_readers`: one stored `W` (`W_s`, shared by V5, V7, and V8, plus V8's `W_p`), a driving term `σ_v(ΔW) ⋈ S⁺` for each view, and one shared `W⁻ ⋈ ΔS` for each partner stream, filtered for each view. The 2026-12-09 rule that operators above the boundary are stock DBSP stands; this join is the one thing above the boundary that is ours. The reasons are in [pipeline-boundary.md](pipeline-boundary.md#the-boundary-join).

### 2026-12-22: MI_P's boundary joins use `shared_pipeline_output` too

The user decided on 2026-12-22, reviewing V2, that the rule of [2026-12-21](#2026-12-21-the-boundary-join-is-shared_pipeline_output) holds for MI_P. V2's join with Supplier and V16's antijoin read the one stored `W` by `ps_suppkey` through one handle ([pipeline-boundary.md](pipeline-boundary.md#v2-the-same-stored-w-joined)). The handle has no antijoin, so V16 computes DBSP's own identity, `W − W ⋈ distinct(keys)`, with the handle's join. Supplier and the complaining suppliers are two partner streams, so each has a join `W⁻ ⋈ Δ(partner)` of its own. V9 has two handles, as COL's V8 has: `W_o`, the pipeline's output by `l_orderkey`, joined with Orders, and `W_s`, that join's output by `l_suppkey`, joined with Supplier ([pipeline-boundary.md](pipeline-boundary.md#v9-two-partners-that-can-change)). `W_s` holds what the stock join kept as its own input, now under its name. The hand-written circuit is one of an image's sources, so images are written anew (format 8, and 9 with V9).

### 2026-12-21: A left join's saturation reads count as partner reads

The user confirmed on 2026-12-21, adding V22 (TPC-H Q22, the first left join), that the reads of DBSP's saturation step count under the same owner as a join's partner reads. `Saturate` (`dyn_saturate`), which tells which keys of a left join's right side are new or gone, reads the right side's state before the step. In native mode those reads count under `partner_trace`, as a native join's reads of its trace do; stock DBSP left them with `query`. In reconstructed mode the state comes from a supplied reader (`dyn_left_join_with_snapshot_readers`, [crates/dbsp/CLAUDE.md](../../../crates/dbsp/CLAUDE.md#left-join-with-supplied-snapshot-readers)), and its reads count under `requested_slice`. No view before V22 has a left join, so no earlier figure changes. V13 (Q13, added 2026-12-22), the second left join, saturates `ΔO` against `O⁻` under the same rule.

### 2026-12-23: Partner reads are prefetched into the buffer cache in both modes

The user decided on 2026-12-23, answering the findings of pull request #17 (Linux, SF 1: reconstructed mode waited on the device for about 30 s of 65 s over about 250,000 single-block reads, while native's IVM time fell by about 30% with `fetch_join` on), that partner reads are batched in both modes by a prefetch into the shared buffer cache, not by fetching into memory. A file cursor that knows the keys it will visit asks the device for the blocks ahead of itself, at most a window of blocks outstanding per run and per column, and inserts them into the cache. The joins and the index scan then run their ordinary counted cursors, which hit the cache. Native's targets are the delta's keys; the index scan's are the touched groups. `fetch_join` stays off, for four reasons: it makes a second decoded copy outside both budgets, its reads are invisible to the counters, it reads the whole delta at once, and it takes exact keys for native only. The window defaults to one block (`--prefetch-window`, 0 is off), as the user proposed. Storage, not the scan, makes the two read paths meet: a pending slot per requested block, so that a cursor miss claims a queued block, waits on a block being read, and never reads one twice. Measurement version 38 adds the window and the counters `prefetch_blocks`, `prefetch_waits` and `prefetch_wait_ns`. See [batched-partner-reads.md](batched-partner-reads.md).

### 2026-12-28: V8's `W_p` moves to a stock join at the next image rebuild

The user decided on 2026-12-28, preparing the COL results deck, that V8's `W_p` is not a pipeline output: it holds the output of V8's join with Supplier, re-indexed by `l_partkey`, which is the trace a stock join keeps of its left input. Only Part reads it, so `shared_pipeline_output` shares nothing there. It is to be built by a stock join with Part (`join_generic`, the integral of its input through the trace cache), which narrows the [2026-12-21 rule](#2026-12-21-the-boundary-join-is-shared_pipeline_output) to stored outputs at the boundary: `W_s`, shared by V5, V7 and V8, and V21's own. The change is deferred to the next change that needs new images anyway (such as the one-view cost campaign), because `q3-trie-view-circuit` is an image source and a checkpoint restores only into the same circuit; the state and its reads are expected to be the same. With it go the graph tests' counts (`assert_stored_w_traces`, `AccumulateDelayTrace`), `expected_traces.json` and the guard's listing (one `stored_w` region fewer), and [pipeline-boundary.md](pipeline-boundary.md#the-boundary-join). The deck already calls it the Part join's input index, above the boundary. MI_P's V9 `W_s` (that join's output by `l_suppkey`, read only by Supplier) is the analogous case and is the MI_P contributor's to decide.
