# Q3 and Q12 decisions (`col-ivm`, formerly `q3-ivm-baseline`)

This file records the user's confirmed decisions for the Q3 harness (`col-ivm/`) and its measurement: the Linux arms, the SSD and hard disk, images, inputs, the counters as measured, the smoke defaults, the `measure.py` gates, the hand-written Q3 view circuit, `delta_ms`, and the COL crate. Each entry is dated and sorted ascending.

Split rule (user decision of 2026-11-17): decisions are split by owner. Rules that apply to any merged index or IVM harness (the trie and spec syntax, encodings, the session, the readers, the one runtime, placement, and the process and terminology) are in the generic log, [decisions.md](../../../docs/design/merged-index/decisions.md). When in doubt, an entry stays there. A decision elsewhere without an entry in either file is unconfirmed.

Terminology: entries before 2026-11-11 say "front coding" for the key encoding of `--front-code-byte-keys`; the user renamed it "prefix truncation" on 2026-11-11. The code's identifiers keep the old name.

## Current decisions

### 2026-10-12: The compiler hook is the current approach

The `--q3-merged-index` compiler option is endorsed for now. It pattern-matches the exact Q3 circuit and emits the reconstructed joins. This supersedes the 2026-09-28 preference for hand-composed circuits (see [Superseded](#superseded-and-withdrawn)). *The hand-written circuit replaced the hook on 2026-11-10, and the hook was removed on 2026-11-13.*

An open question remains; see [Open questions](#open-questions).

### 2026-10-12: Drop the R1 measurement table

The R1 table in `col-ivm/RESULTS.md` has no raw artifact behind it, and its results are not actionable. It is removed.

### 2026-10-21: Pin and retire the typed and rkyv value measurements

At roadmap Step 5, record the final typed (`SourcePayload`) and rkyv value-level bytes in [storage-layout.md](../../../docs/design/merged-index/storage-layout.md), then retire those parts of `layout_tests.rs`. Only the packed measurement remains. Generated types keep plain derives. This replaces the last sentence of the 2026-10-20 plain-derives entry.

Summing spine run bytes instead (`layer_file_block_bytes` per spine file, as `col-ivm/src/diagnostics.rs` does) was considered and does not help. It changes how bytes are counted, not what is stored, so the typed and rkyv encodings would still need their rkyv and DBData derives.

### 2026-10-21: COL re-exports its generated module and keeps only `build_batch`

At roadmap Step 5, `merged-index-col/src/lib.rs` re-exports the generated module at the crate root, so callers write `merged_index_col::Key`. The stateless wrapper `CustomerOrdersLineitemIndex` is dropped, because its methods only delegated. `build_batch` is a free function and the only hand-written storage code.

### 2026-10-21: Retire the generated-versus-hand-written tests

`generated_tests.rs` is retired with the hand-written definition it compared against. The golden-byte tests in `tests.rs`, whose expected bytes the switch left unchanged, are the regression guard for the byte format.

### 2026-10-22: The Linux measurement A/B tests key front coding

The Linux R5 measurement includes an A/B test of `--front-code-byte-keys`: runs with key front coding and runs without it, all else equal. Both the pilot and the campaign run both arms. The arms alternate per workload (clustered A, clustered B, scattered A, scattered B). Arm B keeps `--elide-value-headers`, so the arms differ in the key encoding alone. (Setup compaction was also kept in both arms until 2026-11-09; see [The Linux campaign runs without setup compaction](#2026-11-09-the-linux-campaign-runs-without-setup-compaction).) The arms and their cost are in [MEASUREMENT.md](MEASUREMENT.md#pending-linux-campaign).

### 2026-10-23: Linux campaign refresh selection

The user decided how `prepare_inputs.py` chooses refreshes:

- RF1 inserts and RF2 deletes are chosen independently and never deliberately correlated.
- Clustered RF1 draws each new Order's Customer from a Zipf distribution over a seeded random permutation of the Customer keys. The skew is in popularity, with no custkey locality. The exponent is `--zipf-exponent`, default 1.0, which the user confirmed on 2026-10-26. *Superseded on 2026-11-17: clustered draws TPC-C's NURand in sessions ([the entry](#2026-11-17-clustered-rf1-draws-tpc-cs-nurand-in-sessions-only-eligible-customers-order)).*
- Clustered RF2 takes the Orders of the lowest-keyed Customers, as many as needed, with each pair taking the next block. *Superseded on 2026-11-04: both workloads delete the lowest Order keys.*
- Scattered RF1 is uniform over all Customer keys, including keys with no Orders. Scattered RF2 is a seeded uniform sample of existing Orders. *Superseded on 2026-11-04, as above. Superseded on 2026-11-17 for RF1: only Customers whose key is not a multiple of 3, as TPC-H specifies.*

`prepare_inputs.py` implements this.

### 2026-10-26: Feldera's buffer cache stays warm at window start

*Superseded on 2026-11-17 for runs started from an image: their window starts with the cache empty, or warmed by `--warm-up` ([the entry](#2026-11-17-load-once-into-an-image-each-refresh-run-is-a-new-process-from-a-copy-of-it)). It still holds for the single-process driver.*

The harness does not clear Feldera's buffer cache after loading and setup compaction. The occupancy at window start is recorded (`cache_occupancy_at_window_start_bytes` in the `main.rs` report). Before 2026-11-05 it was recorded per runtime, under both the base and the view runtime; there is now one runtime and one cache. Clearing the cache would need a new DBSP API: `BufferCache` in `crates/dbsp/src/storage/buffer_cache` offers only a per-file `evict`, and that acts only under the `eager_evict` developer tweak.

### 2026-11-04: RF2 deletes the oldest Orders

In both workloads, RF2 deletes the lowest base Order keys, as an analytical database ages out its oldest history. Pair K takes the next block, as large as its RF1. The two workloads then share their RF2 sets and differ only in RF1 (Zipf against uniform Customers). This replaces the RF2 rules of 2026-10-23; the RF1 rules stand.

### 2026-11-09: No setup compaction is the default workload

No compaction before the refreshes is the more realistic workload, so it is the default. `--setup-full-compaction` stays as a flag, to isolate the fragmentation effect: it starts both modes from one run per Spine, which removes where each Spine stands against the compaction threshold from the comparison. The flag was added by an agent on 2026-10-14 without a decision entry; this entry confirms its role.

Results so far (versions 4 to 6) ran with the flag, and each recorded result keeps its settings as run. `main.rs` and `measure.py` already take the flag as opt-in. The standard R5 commands in [CLAUDE.md](CLAUDE.md) drop it.

### 2026-11-09: The Linux campaign runs without setup compaction

The Linux pilot and campaign drop `--setup-full-compaction` in both front-coding arms, as the default workload of 2026-11-09 does. The arms still differ in the key encoding alone: both keep `--elide-value-headers`, and arm B drops only `--front-code-byte-keys`. This amends 2026-10-22, which kept the flag in both arms.

### 2026-11-10: The step-3 publication of `(Old, Dlt)`

The user confirmed on 2026-11-10:

- The publication change shares measurement version 7 with the default run placement, since no run at version 7 had been measured.
- `index_layout` keeps its `before` and `after` keys; `after` is the layout of `Old`'s runs plus `Dlt`, the view that the after reads take.
- An empty `Dlt` adds no run to the after view.
- The after reads take `Dlt` from memory, never from a file the spine spilled, so their counts can move from file decodes to `memory_*` reads. *Amended on 2026-11-10 (see the next entry):* `Dlt` follows step placement, so at Critical memory pressure it is a file.

### 2026-11-10: The hand-written view circuit replaces the generated one

The user decided on 2026-11-10 (roadmap step 4). The hook that this entry keeps was removed on 2026-11-13 (user decision; see that day's entry):

- The hand-written circuit (`col-ivm/q3-trie-view-circuit`) replaces the generated reconstructed circuit in the `merged-index` build. This amends 2026-10-29's "the compiler hook stays": the hook (`--q3-merged-index`, `Q3MergedIndexBinding.java`) stayed in Java, unused, until its removal on 2026-11-13.
- Both modes now build the view circuit from different sources: native from `q3.sql`, reconstructed from the committed crate. `generate.sh` takes no option, and `verify.sh` no longer regenerates for the reconstructed run.
- The circuit meets (A1) and (A2): `J` joins on `(custkey)` and keeps `(custkey, orderkey)`, `V` joins on `(custkey, orderkey)`, and the inputs are keyed by their full trie paths.

### 2026-11-10: Inputs through typed handles fed from `Dlt`

The hand-written circuit's inputs arrive through typed input handles (`ZSetHandle`). The harness collects the touched groups with `Q3State::collect`, then pushes the driving deltas (the buffers' `Dlt` halves) with `Q3State::push_driving_deltas`. The view side no longer reads the SQL net delta.

### 2026-11-10: Pipelining types take the suffix `Vector`

The reader's type aliases are renamed `*Batch` to `*Vector` (`CustomerByCustkeyVector`, `OrdersByCustkeyVector`, `JoinedByCustkeyOrderkeyVector`, `LineitemByCustkeyOrderkeyVector`). Rationale: "batch" suggests a run of an LSM spine, which stores records, but these types hold no index state. They are the unit DBSP hands from one operator to the next: a weighted, key-sorted set of rows per step, or per output chunk at the flush. A Volcano iterator hands over one row; DBSP hands over a set of rows, as MonetDB/X100 hands over a vector. The same types also carry a reader's partner rows into the snapshot-reader join; the records themselves live in the scan session's buffers. (Since 2026-11-12 there are no buffers: the records live in the readers' requested slices.)

### 2026-11-11: The session-pass knob shares measurement version 10

The driver's `--session-pass seek|step` (default `seek`) selects the scan session's `Pass` in reconstructed mode, and the report records it as `configuration.session_pass` (`null` in native mode). It shares measurement version 10, since no version 10 run had been recorded, as the publication change shared version 7 on 2026-11-10. Removed on [2026-12-03](#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open).

### 2026-11-11: The Linux campaign crosses prefix truncation with the session pass

The Linux pilot and campaign run four arms, a full 2×2: prefix truncation on (A) or off (B), crossed with the scan session's pass, `seek` or `step`. The arms are `A-seek`, `A-step`, `B-seek`, and `B-step`. All keep `--elide-value-headers` and drop `--setup-full-compaction`. Native runs in every arm, though neither factor changes it, and must match across the four. This amends the two-arm design of 2026-10-22 and 2026-11-09. The user calls the key encoding of `--front-code-byte-keys` prefix truncation from 2026-11-11. *Amended on 2026-11-16: the full campaign runs on the SSD, and the hard disk gets only the eight pilots as a probe (see [the entry](#2026-11-16-the-ssd-runs-the-campaign-the-hard-disk-only-a-pilot-probe)). The four arms stand.* *Amended on 2026-11-18: the step arms are dropped, leaving `A-seek` and `B-seek` (see [the entry](#2026-11-18-the-step-arms-are-dropped)).*

### 2026-11-11: One set of inputs, read in place; every run starts cold

Every run of every campaign reads one set of TPC-H input files in place; no run copies them. Each run starts in a new process, with the inputs evicted from the page cache, or after a fixed warm-up routine; it never starts warm from an earlier run. `measure.py` checks each input's size and modification time against the campaign's hash record and evicts the inputs inside the run's cgroup before the driver starts. A run whose inputs were not evicted does not qualify. The runner has no warm-up routine; none is used.

### 2026-11-11: The macOS smoke runs at the current defaults

The version 10 macOS smoke run uses the current default workload, with no setup compaction, and otherwise the settings of the version 6 smoke run.

### 2026-11-12: Preparing the view's transaction delta is view work, in `delta_ms`

The user decided on 2026-11-12 that preparing the view circuit's transaction delta is view maintenance in both modes, timed inside the IVM window as a new sub-phase, `delta_ms` (measurement version 11, shared with the reader redesign).

- **Native:** the conversion of the net delta into the view circuit's input rows (`net_delta.apply_optional` into the input handles).
- **Reconstructed:** building the driving deltas from `Dlt` and handing them to the input handles (phase A, timed inside `Q3State::collect`, which returns it, then `Pipeline::build_view_delta`). The scan of `Old` (phase B) stays in `q3_ms`.
- **`forward_ms`** keeps only the net-delta read (`workload::net_delta`), the same operation in both modes.
- **`ivm_ms = delta_ms + q3_ms`.** `q3_ms` stays the view circuit's transaction, plus the scan session's collection in reconstructed mode. The report shows `delta_ms` beside `ivm_ms`, so a reader can compare the modes with and without it: the two operations are not identical.

This revises the 2026-11-11 rule that the boundary copy lies outside the IVM window (measurement version 9).

### 2026-11-16: The SSD runs the campaign; the hard disk only a pilot probe

The user decided on 2026-11-16:

- **The full four-arm campaign runs on the SSD.** The eight pilots run there first (16 runs), then the campaign (48 runs).
- **The hard disk gets only the eight pilots, as a probe (16 runs),** with `--storage-path` on it. An HDD campaign is decided after the probe, so the probe is evidence only. The TPC-H inputs and the build stay on the SSD in both cases.
- **`measure.py` stores the storage device in the manifest** (`storage_device`) and takes an optional `--device-label ssd|hdd`, which must not contradict the device's `rotational` flag.

The probe comes first so that an HDD campaign is decided on evidence. This adds a device to the pilot and campaign of the 2026-11-11 four-arm entry and leaves its arms unchanged.

### 2026-11-16: `measure.py` gates on layout fallbacks

A run is rejected when `front_coding.layout_fallbacks` is not 0 with prefix truncation on, or `value_header_elision.layout_fallbacks` is not 0 with elision on. A layout fallback is an eligible block that the encoder did not understand, so it was written unencoded and the arm would not measure the encoding it names. `size_fallbacks` (blocks that the encoding would not have shrunk by a sector) stay unchecked, since they are legitimate.

### 2026-11-17: Load once into an image; each refresh run is a new process from a copy of it

Loading is not measured, so it runs once, with no cgroup limit and no DBSP memory target, and writes a reusable image: one DBSP checkpoint of the base and the view circuit (and, in reconstructed mode, the merged index and its orphan lines), with `image.json` beside it (`measure.py --build-images`, the driver's `--write-image`). Every measured run starts a new process from its own full copy of the matching image (`measure.py --images`, the driver's `--from-image`), under the cgroup limit from the start and with the DBSP memory target, and runs only the refreshes. Whatever the refreshes need besides the loaded state is the refresh program's own work (the republish transaction, the catalogs, `Q3State`). The image is per mode and per prefix-truncation arm (`native-A`, `native-B`, `merged-index-A`, `merged-index-B`), because the refresh program reopens only an image written with its own storage settings. The first Linux pilot prompted this: it loaded SF 10 under the 1 GiB limit for 96 minutes and timed out in the background merges before any refresh ran. Measurement version 13.

- **Cache at the window's start:** cold by default, since every run starts from the same image in a new process. Optionally (`--warm-up`, user answer "both"), one RF1/RF2 pair from an extra dbgen update set, untimed and unreported, runs before the window in both modes. This supersedes the 2026-10-26 rule that the window starts with the cache warm from loading.
- **Every restored run is a file:** the restore reopens each batch from its file, so the window starts with no in-memory run.
- **One runtime still hosts both circuits** (2026-10-23, 2026-11-05). DBSP now checkpoints a runtime with several circuits as one checkpoint: each circuit's persistent ids carry its index (`-c0-`, `-c1-`), the handles share one checkpointer, and the checkpoint's fingerprint combines the circuits' in order (`DBSPHandle::checkpoint_circuits`).

### 2026-11-17: The load program uses its own cache and 1,000,000-row load transactions

Loading is unmeasured, so its settings serve speed, not the campaign. `measure.py --build-images` defaulted to a 16 GiB buffer cache per load (four loads at once; amended below), 1,000,000-row load transactions, and a 3600 s merge wait (`LOAD_CACHE_BYTES`, `LOAD_BATCH`, `LOAD_COMPACTION_TIMEOUT_SECS`). None reaches a refresh run, which takes the campaign's `--cache-bytes`; `ImageSettings` holds only the mode, the workers, and the two storage encodings. No full compaction runs after loading (user answer of 2026-11-17, keeping 2026-11-09), so the batch size shapes each image's runs, and all four images are loaded with the same settings.

The first SF 10 build, with the campaign's 128 MiB cache and 10,000-row transactions, loaded native in 84 to 95 minutes and reconstructed at 0.35% of `lineitem.tbl` per minute (about 5 hours). A profile put about 68% of the reconstructed load's main thread in the view phase's scan session (`Q3State::collect`): the loader reads orders in `orderkey` order, the index clusters by customer, and storage files bypass the page cache (`O_DIRECT`), so the scattered group reads missed a small buffer cache and read the SSD. With the new settings, both modes read about 2% per minute and nothing from the device in the first 15 minutes. *Amended on 2026-11-17 (user direction): the fixed 16 GiB was too small once the caches filled at about 30% of `lineitem.tbl`, when the reconstructed loads read 17 to 29 GB back from the SSD and slowed from about 2% to 0.9% per minute. Each load's cache is now 75% of `MemAvailable` split among the loads that run at once (`LOAD_MEMORY_SHARE`), and `--sequential-loads` runs them one at a time with the whole budget.* Rejected for now: sorting the load input by customer, which needs a loader change and costs native's `orderkey`-keyed join its locality.

### 2026-11-17: Transaction size is a dimension, small transactions first

The TPC-H refresh functions are batch loads: at SF 10 one RF1 is a single transaction of 15,000 Orders and about 60,000 Lineitems, the ETL pattern that incremental view maintenance exists to avoid. The campaign measures small transactions first, closer to a hybrid transactional and analytical database: about 10, 100, and 1,000 rows per transaction (`prepare_inputs.py --transaction-rows`), with the TPC-H batch kept as a later ETL reference point. A transaction holds whole Orders, an Order counting 1 + its Lineitems. Inserts and deletes stay in groups: pair by pair, all of RF1 K as consecutive small transactions, then all of RF2 K, since interleaving them would mix the two operations within the size being measured. Each transaction is timed on its own (`transaction_latency`, measurement version 14), and percentiles, not only sums, are reported per phase.

### 2026-11-17: Clustered RF1 draws TPC-C's NURand in sessions; only eligible Customers order

- **Eligible Customers.** As TPC-H specifies, RF1 Orders go only to Customers whose key is not a multiple of 3, in both workloads (1,000,000 of 1,500,000 at SF 10). Scattered draws them uniformly.
- **Popularity.** Clustered replaces the Zipf draw of 2026-10-23 with TPC-C's customer NURand(1023, 1, 3000) (clause 2.1.6), with one seeded constant C. TPC-H has no districts, so consecutive blocks of 3,000 eligible Customers stand in for them (user choice among three synthetic scalings: these blocks, one NURand over all eligible Customers, or nations); a block is chosen in proportion to its size. Real districts arrive with CH-benCHmark.
- **Locality within a transaction.** Independent draws make the Customers a transaction spans a function of popularity and size, and a Zipf steep enough to put 10 Orders on 2 or 3 Customers would hand most Orders to one Customer. So locality is its own parameter: each transaction of n Orders draws ceil(n / m) Customers and gives them its Orders m at a time (`--orders-per-session`, m = 4), which keeps each Customer's expected Order count while bunching it. At about 10 rows a transaction is one Customer's session, as a TPC-C New-Order is.
- **Unchanged.** Deletes stay oldest-first in both workloads; dbgen's Order keys stay (the order-key dimension was deferred, [deferred.md](../../../docs/design/merged-index/deferred.md#order-key-assignment-as-a-dimension); it is an arm since 2026-11-19).

### 2026-11-18: The step arms are dropped

The pilot and the campaign run two arms, `A-seek` and `B-seek`: prefix truncation on or off, with the scan session's `seek` pass. Under the `step` pass a small transaction walks the index from the session's start to its touched groups, about half the index per transaction ([LINUX-HANDOFF.md](LINUX-HANDOFF.md#known-limits)); the reconstructed run of `A-step` clustered at K = 10 was stopped after 49 minutes. `Pass::Step` and `--session-pass` stay in the code. This amends the four arms of 2026-11-11.

### 2026-11-18: Bloom filters are storage-resident, read through the buffer cache

The K = 10 pilots showed every file run's filter held in memory for the run's life: 305 MiB native and 461 MiB reconstructed after restore. Two of them, the merged index's (175 MiB) and `V`'s materialized trace's (137.5 MiB), were never probed. The user chose a generic budget over a per-spine opt-out, after RocksDB's filter blocks in the block cache with partitioned filters. DBSP now writes each new run's Bloom filter as partitions that stay on storage, and a probe reads one partition through the buffer cache, where it is evicted like a data block (`StorageOptions::filter_residency`, default `storage`, in DBSP and in the experiment). An unprobed filter costs no memory. A filter small enough for one partition stays in memory, because the per-transaction runs of small transactions would otherwise each write a 4 KiB partition to save a few dozen bytes. Measurement version 15.

### 2026-11-18: The refresh runs' buffer cache is 256 MiB

Filter partitions now share the buffer cache with data blocks, so the cache grows from 128 MiB to 256 MiB in both modes (user answer). The 512 MiB memory target and the 1 GiB cgroup limit are unchanged.

### 2026-11-18: Compaction is deferred; its options are documented with measurements

Small transactions leave many small runs (14 to 75 in the merged index at the ends of the K = 10 refreshes), and each group read seeks every run. The user deferred any compaction change and asked for a document that sets the options against measurements, respecting the current spine design and aiming at a good layout for every spine, not only the merged index: [compaction.md](../../../docs/design/merged-index/compaction.md). Measurement version 15 adds the counters it needs (`run_counts`).

### 2026-11-18: The version 15 images load native-A alone, then the other three at once

The rebuild started sequentially (user direction: as much memory as possible). During native-A the user judged parallel loads with a larger budget for merged-index better, at least for the remaining three. Native-A finished alone with the whole budget; native-B, merged-index-A, and merged-index-B load at once with `measure.py --complete-images`, which splits 75% of `MemAvailable` by mode weight, merged-index twice native (`LOAD_MODE_WEIGHTS`). `images.json` records each image's `cache_bytes`.

### 2026-11-18: Arm B and the step pass are retired

Only arm `A-seek` runs: prefix truncation and value-header elision on, with the `seek` pass. Arm B (no prefix truncation) and every step setting are retired (user decisions). `measure.py` builds only the A images (`IMAGE_ARMS`) and offers only `--session-pass seek` (`SESSION_PASSES`). The driver keeps `--session-pass step` and DBSP keeps `Pass::Step`, so that the version 15 executables, and with them the images, stay valid; nothing in the campaign selects them (the driver option was removed on [2026-12-03](#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open)). This amends the two arms of the morning's entry and the arms of 2026-11-11.

### 2026-11-18: Images are reused while their sources are unchanged

A campaign used to reopen an image only with the byte-identical executable that wrote it (2026-11-17), so any driver change, even a measurement timer, cost a rebuild of 1.5 to 2.5 hours. Now `images.json` records `image_sources_sha256`, a digest of the files that define an image's content (`IMAGE_SOURCE_PATHS` in `measure.py`), and a campaign refuses an image only if the checkout's digest differs. The driver's own load and save path is versioned by hand (`ImageManifest::FORMAT`), and DBSP's circuit fingerprint and `ImageSettings` checks stay. The executables' SHA-256 is still recorded, for provenance. `--adopt-image-sources` gives the digest to images built before it, after `git diff` shows that no image source or circuit generator changed since their revision. This supersedes the executable rule of 2026-11-17.

### 2026-11-18: Base-table blocks leave the cache after each base transaction

*The report order of this entry (view first, base amortized) is superseded for `col-ivm` by [2026-12-23](#2026-12-23-the-total-latency-leads-the-breakdown-is-secondary); the eviction stays.*

Report the view circuit (user direction): the base circuit's cost, merged-index upkeep included, is assumed amortized over the views an index serves (two indexes cover 18 of the 22 TPC-H queries), and its side effects on the view are mitigated ad hoc in both modes. Neither view reads the base tables, but in the version 15 pilot the base tables and the merged index evicted each other's blocks from the one cache. Keeping base blocks out of the cache altogether was rejected, since it would also starve their compaction. So the base circuit uses the cache normally, and when its transaction commits the driver evicts its tables' blocks before the view phase (measurement version 16). Later, one base circuit will feed several chained view circuits on the same index.

### 2026-11-18: One memory budget: the cache about equals the memory target

With Bloom filters storage-resident there is no point in two layers of memory management (user direction). The buffer cache is set equal to the memory target, or nearly, in both modes: the merged index never calls `seek_key_exact`, so its share of memory can all go to cache. First run: target 512 MiB, cache 512 MiB. If that leaves pressure low in both modes, both are halved, and halved again, to gauge performance under memory pressure, the target workload of this work.

### 2026-11-19: The sequence arm is stopped; cancelled rows are a watch item

- **Stopped.** The `sequence` order-key arm's 512/512 pilot was stopped during its native run, after 3 h 37 min (the dbgen pilot ran in 23 min), and the arm is not measured further. Its key space is close enough to dbgen's for this work (user, 2026-11-19).
- **Why it was slow.** RF2 deletes the lowest keys, and with sequence keys no RF1 Order lands among them, so the cancelled rows form one stretch at the front of base Orders' and Lineitem's key range. They wait for a merge into each spine's largest run, and every new cursor walks them (`CursorList::new`). The driver's per-lookup cursors in `BaseState` read that stretch again in every transaction: 85 of the run's 86 GB of device reads. Evidence and the existing solutions: [compaction.md](../../../docs/design/merged-index/compaction.md#watch-for-cancelled-rows-at-the-front-of-the-key-range).
- **No fix yet.** A driver-side change to `BaseState` would hide the effect rather than remove it; the root cause is that size-tiered merging keeps a deletion apart from the row it cancels. The choice among deletion-triggered compaction, key-partitioned levels, and read-side bounds waits until the `uuid` arm shows whether it meets the same growth (user, 2026-11-19).
- **Order of runs.** The prefix-filter A/B (dbgen keys, version 17) runs first, then the `uuid` pilot at version 17 with the filter off, from new `images-v17-uuid`; the version 16 `uuid` images no longer match the image sources.

### 2026-11-19: Order keys are a dimension: dbgen, sequence, uuid

- **Arms** (`prepare_inputs.py --order-keys`). The selection is the same in every arm: RF2 deletes the oldest Orders and RF1 Orders arrive in dbgen's file order; only the keys the files carry differ.
  - `dbgen` (the default, as before): RF1 keys fill the gaps of the low range RF2 deletes from.
  - `sequence`: a database sequence, so dense keys. Base Orders get 1..N, which keeps their order, and RF1 Orders get N+1, N+2, … in arrival order. The base keys are dense too (user, 2026-11-19), not dbgen's sparse ones: roaring filters are on by default and `FilterPlan::decide_filter` chooses them by key density, so sparse base keys would get another filter than a real sequence.
  - `uuid`: random keys, as with UUIDv4 primary keys (CockroachDB and Spanner recommend them to spread inserts; PostgreSQL's `gen_random_uuid()`). Every key, base and RF alike, is a random positive BIGINT, so both modes keep 8-byte keys; a 16-byte key is a separate dimension. A key drawn twice is redrawn, as a unique index rejects a clash and the client retries; the manifest counts redraws. RF2 still deletes the oldest Orders, now scattered over the key space, and the RF2 files list them oldest first.
- **Dropped:** timestamp IDs (Snowflake-style: time, node, counter; MySQL's `UUID()`, MongoDB's ObjectId). With one writer they order keys as a sequence does, with gaps that DBSP does not see (user, 2026-11-19).
- **Base tables and images.** `sequence` and `uuid` re-key the base tables into `<out>/base/`, so each needs its own images. `measure.py --images` refuses refreshes prepared for other base files (`refresh_base_problems`, against `refresh_base` in `prepare-manifest.json`).

### 2026-11-20: The memtable arm splits one 512 MiB budget: 448 MiB cache, 64 MiB memtable

- **Arms.** All three run at measurement version 18 from `images-v18-pf`: A-seek clustered, K = 10, dbgen keys, prefix filters on (`--index-prefix-filter`), base eviction on, memory target 512 MiB, cgroup 1 GiB. The split is the one [memtable.md](../../../docs/design/merged-index/memtable.md#the-arm-and-its-limits) specifies.
  - **512/512, memtable off:** the baseline, as in the prefix-filter A/B.
  - **448 cache, memtable off:** the control, which separates the smaller cache's effect from the memtable's.
  - **448 cache + `--memtable-mib 64`:** the arm.
- **Why the cache gives way.** The memtable counts in RSS. A cache equal to the target keeps the run at critical pressure by construction: RSS was about 720 MiB in the 512/512 pilot. So the memtable's 64 MiB comes out of the cache, and the target is unchanged.
- **Writes by kind.** These come from separate `--diagnostics` reruns in a 2 GiB cgroup, since the diagnostics logs are held in memory. Their latencies are not reported.

### 2026-12-03: The settled arms leave the runner; rss against budgets stays open

The user settled the Q3 arms that earlier pilots had measured, so that the campaign shrinks to one open A/B. The code change is measurement version 23; the plan is `2026-12-03-status-after-q3-arm-trimming-and-the-next-col-query.md`.

- **Prefix truncation and value-header elision: always on.** `measure.py` passes `--front-code-byte-keys` and `--elide-value-headers` to every load and refresh (`FIXED_DRIVER_FLAGS`) and has no switch for either; `IMAGE_ARMS` is gone, and the image names keep their suffix `A`. Arm B was retired on 2026-11-18. DBSP's and `feldera-types`' defaults stay as they are, because native rows never qualify for either encoding; the driver keeps both flags, since its tests build files with one encoding at a time.
- **The index prefix filter: on.** It is a measured pure win (v17: merged-index p50 down 10 to 13% and index seeks about 4 times fewer, mostly CPU; native unchanged). `measure.py` passes `--index-prefix-filter` always and offers no off switch, as it did for the retired session-pass arm. This settles "the user sets the default" of 2026-11-19.
- **Memory model: the one open A/B.** `--memory-model rss|budgets` stays, and the memtable is part of that comparison (`budgets` needs it). The campaign is that A/B across the order keys and workloads the user selects, at K = 10, and K = 1,000 on the winner.
- **Compaction memory under `budgets`: the pool only.** `measure.py` offers `--compaction-jobs` and no `--compaction-memory`; the driver's default under `budgets` is the pool. The charge stays in the driver and DBSP, deferred until `budgets` has been measured; it is not deleted.
- **The driver always seeks.** `--session-pass` and `configuration.session_pass` are removed. The only reason the option stayed on 2026-11-18, keeping the version 15 executables and so the images valid, is gone, because widening COL (decided today) rebuilds every image. DBSP keeps `Pass::Step` as a test oracle (`transcripts_do_not_depend_on_the_session_pass`, the DBSP session and reader tests, the COL tests, and MI_P's Q14 tests), and `Pipeline::session_pass` stays for that test. The driver test that compared the two passes' session counts through the CLI is dropped with the option.
- **Kept: `--warm-up` and `--setup-full-compaction`.** The user answered "both" (cold and warm) on 2026-11-17, so `--warm-up` stays although no run uses it; `--setup-full-compaction` stays off by default and isolates fragmentation (2026-11-09).
- **Images.** No image source changed, so version 22 images stay valid; the widened COL will need new ones anyway.

### 2026-12-03: The memory arms are stock and budgets; the memtable's steady state is measured first

The user decided on 2026-12-03, planning the runs on the second Linux host:

- **Two memory arms, both kept for later benchmarks and the paper.** Neither is trimmed once the A/B is read.
  - **`stock`:** `--memory-model rss`, cache 512 MiB, memtable off. This is unmodified Feldera's memory behaviour, the reference for any comparison.
  - **`budgets`:** `--memory-model budgets`, cache and memtable summing to the 512 MiB target, compaction memory the pool (`--compaction-jobs 2`).
- **Dropped: `rss` with the memtable.** The v18 arm (448 + 64 MiB under `rss`) stays as a recorded result and is not run again. This amends the 2026-12-03 entry above, which kept the memtable in the `rss` arm of the A/B.
- **Dropped: the 448 MiB cache control.** It is an `rss` arm, so it controls nothing in `budgets`, and `budgets` cannot run without the memtable.
- **The memtable's steady state comes first.** In v18 the budget filled once (refresh 4), so one round of seals was measured and compaction had not resumed. Two tweaks, no code change:
  - **A budget sweep under `budgets`**, at one budget of 512 MiB: cache 496 + memtable 16, 480 + 32, and 448 + 64;
  - **A longer window:** six RF1/RF2 pairs instead of three (`prepare_inputs.py --pairs 6`), in both arms.

  The user picks the memtable budget for the matrix from these runs.
- **The matrix,** after that choice: both arms × {clustered dbgen, scattered dbgen, clustered uuid} at K = 10, then K = 100 and 1,000, then `--runs 3`, then the hard-disk probe.
- **Measured on today's COL** (version 23 images), without waiting for the widened COL.

### 2026-12-03: Q3's base tables carry COL's full columns

The user decided on 2026-12-03 that Q3's base tables carry every column of COL's `schema.sql` (the union of the eleven COL queries' columns), with real values from the TPC-H inputs, in both modes. This supersedes the placeholder fill of the same day's [COL schema decision](../../../docs/design/merged-index/decisions.md#2026-12-03-col-owns-its-schema-the-union-of-its-eleven-queries-columns).

- **Why.** With placeholders the merged index held wide rows of zeros and empty strings, while native's base tables held only Q3's columns. The two modes stored different data, so their sizes and device bytes were not a fair comparison. Now each mode stores the same columns with the same values: native in its base tables, reconstructed in the index.
- **What changed.** `base.sql` lists COL's columns; `data::Customer`, `Order` and `Line` hold them, parsed from the dbgen files (`prepare_inputs.py` copies whole rows and needed no change); and `reconstruction::col_delta` builds COL's rows from real values. The view circuit (`q3.sql`), `query.sql`, the native transcript, and the view-side operations are unchanged: the driver cuts each net-delta row to Q3's columns (`view_json`) before the view circuit sees it.
- **One source of truth.** `merged-index-col/schema.sql` is the source; `base.sql` copies its tables, and the test `data::tests::base_tables_are_cols_schema` fails when they differ (the user did not choose between a test and generating `base.sql`; a test keeps `base.sql` a plain tracked file that the docs cite).
- **Placeholders** are no longer stored by any experiment. `merged_index_col::placeholder` stays as a fixture for tests that set only some columns.
- **Version 25 and images.** Measurement version 25 widens both modes' stored bytes, so version 24 images are invalid and the change is not orthogonal to size or device-byte measurements. The running K = 10 cross stays on version 23 images (decided 2026-12-04); a version 25 campaign needs new images. `src/data.rs` joins `IMAGE_SOURCE_PATHS`, since the load parses its columns.

### 2026-12-04: The memtable is 64 MiB; the matrix runs the full K = 10 cross first

The user decided on 2026-12-04, after the [steady-state runs](NARROW-PAYLOAD-RESULTS.md#memory-model-stock-against-budgets-and-the-memtables-steady-state-2026-12-04):

- **`budgets` runs with cache 448 + memtable 64 MiB** in the matrix. It was the only size measured steady over six pairs. The 16 and 32 MiB results stay as recorded results.
- **The matrix is the full cross at K = 10 first:** both arms × {dbgen, uuid} × {clustered, scattered}, 8 combinations, on version 23 images (the narrow COL), so the cross is comparable with the clustered dbgen runs of 2026-12-04, which count as its first cell. The user chose version 23 over reloading for version 24, which a version 24 campaign will still need. This amends the entry above, whose matrix left out scattered uuid without the user deciding so.
- **K = 100 and 1,000 are decided after the K = 10 cross.** So are `--runs 3` and the hard-disk probe.
- **Every combination is the user's to drop.** A plan or report states the full cross and how many of its combinations ran.

### 2026-12-04: Q12 is a second view in Q3's program (structure fixed 2026-12-07)

The user decided on 2026-12-04 that Q12 is a second view in Q3's program, maintained from the same COL index in one runtime, one scan, and one view transaction. There is no switch (always on), and each view keeps its own tests, oracle, and transcript field. The predicate rule (a predicate without a substitution parameter stays in the view) is in the [generic log](../../../docs/design/merged-index/decisions.md#2026-12-04-a-predicate-without-a-substitution-parameter-stays-in-the-maintained-view). At the approval of the plan on 2026-12-07 the user fixed the structure below; the transcript layout was confirmed later the same day.

- **Names.** Q3's view is `V3` (it was `V`), and the driver's row types are `Q3Row` (read from `V3`, formerly `Joined`) and `Q12Row` (read from `V12`). Prose that means "a view in general" keeps `V`.
- **V12's columns** are `o_orderkey`, `l_linenumber`, `o_orderpriority`, `l_shipmode`, and `l_receiptdate`: the residual query's columns and the row's identity. It has no customer column, so an order that only changes customer nets to zero in both modes. Reconstructed's `ΔL` carries the relocated lines (the deletion under the old customer and the insertion under the new one) that native's lacks; the join's consolidation cancels them.
- **Native** is one more `CREATE MATERIALIZED VIEW` in `q3.sql`. The view circuit's tables widen to the union of Q3's and Q12's columns (`o_orderpriority`, `l_commitdate`, `l_receiptdate`, `l_shipmode`; `l_shipdate` was there), not to all of COL's. The compiler places σ below the join (a `flat_map_index` over `Lineitem`) and builds `V12`'s two indexes apart from `V3`'s: the generated circuit has no index that `ShareIndexes` could merge between the two views ([MEASUREMENT.md](MEASUREMENT.md#the-view-circuit-holds-ten-views)).
- **Reconstructed** adds two readers at depth 2 and no hook: `O⁺` (`OrdersAfter`, `STATE = After`, driven by `ΔL`) and `L⁻` (`LineitemsBefore`, `STATE = Before`, driven by `ΔO`, its value starting with `l_linenumber`), in `merged-index-col/src/q12.rs`, contributed to the one COL scan beside Q3's four. `ΔV12 = ΔO ⋈ σ(L⁻) + O⁺ ⋈ σ(ΔL)`. The hand-written circuit joins `ΔL` and `ΔO` on `(custkey, orderkey)`, applies σ to `ΔL` before the join and to each partner line inside it, and registers `V12` beside `V3`. `TrieInputs` gains the two input handles.
- **The σ request filter.** `ReaderDefinition::requests_row` (default: every row) lets `O⁺` request only the `ΔL` lines that pass σ, as native filters `ΔL` before it probes. The `L⁻` side cannot be gated, because σ tests columns of the partner line that sit undecoded in `Old` ([shared-traversal.md](../../../docs/design/merged-index/shared-traversal.md#the-request-filter)).
- **Decoding.** Decided 2026-12-07: a position's payloads of `Old` are decoded once for every keeper (`Position::decoded`), into the whole payload. Decoding only the union of the columns the keepers request is deferred ([deferred.md](../../../docs/design/merged-index/deferred.md#decode-only-the-requested-columns); design note in [shared-traversal.md](../../../docs/design/merged-index/shared-traversal.md#decoding-once-for-several-readers)).
- **Per-reader counters.** Every reader reports the requests it ended with, the driving entries its filter dropped, the entries it kept, and the values it took; the driver reports them per view and per reader (`reader_counts`, measurement version 27). Superseded 2026-12-15: a shared reader is one row under the views it serves, with only `requests_by_view` split ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md#counters), measurement version 30); since 2026-12-19 it is `sources`, with each source's `entries_filtered` too (measurement version 33). The scan's positions, seeks, and run reads are shared by the views and cannot be split.
- **Transcripts.** Decided 2026-12-07 (confirmed by the user): each entry is `{"transaction", "V3": {"delta", "view"}, "V12": {"delta", "view"}}`, one object per view. A `V3` object holds exactly what a one-view entry held, so Plan A's transcripts and these agree on `V3` (checked on the first 13 entries of the RF1/RF2 and the general transcript: byte-identical once re-wrapped).
- **The view phase is one number.** `q3_ms` is renamed `views_ms` (and the profiler's `q3` is `views`), because the two views run in one transaction, and `ivm_ms = delta_ms + views_ms`. The per-view figures a report can give are the readers' counters and the rows of each view.

### 2026-12-07: The directory is `col-ivm`, and the K = 10 cross reruns at version 27

- **The name.** The user renamed `q3-ivm-baseline/` to `col-ivm/`. The program maintains the COL views (`V3` and `V12`, and later the other COL queries) in both modes, so "q3" was too narrow and "-baseline" described neither mode. The Cargo package and its binary are `col-ivm`. The crates `q3-base-circuit`, `q3-view-circuit` and `q3-trie-view-circuit`, and Q3-named symbols such as `Q3State`, keep their names. *`Q3State` became `ColViews` on 2026-12-08, when Q4 joined (it holds every COL view's state); the crate and program names stay.* `history.md` and the trash logs keep the old path, as do permalinks to old commits. `q14-ivm-baseline/` belongs to the MI_P contributor and keeps its name.
- **Images.** `image_sources_sha256` hashes relative paths, so the rename invalidates every earlier image set. That changes nothing here, because version 26 images were already invalid at version 27. The measurement version stays 27.
- **The cross.** The user asked for the K = 10 cross of [2026-12-04](#2026-12-04-the-memtable-is-64-mib-the-matrix-runs-the-full-k--10-cross-first) to be rerun at version 27, with both views. That is the same 8 combinations (stock and budgets-m64 × {dbgen, uuid} × {clustered, scattered}), 3 pairs, one timed pilot and one `--diagnostics` rerun each, on new images `images-v27` and `images-v27-uuid`.

### 2026-12-07: Q4 is the third view in the program

The user chose Q4 on 2026-12-07 as the third view in Q3's program, maintained from the COL index in the same runtime, scan, and view transaction as `V3` and `V12`. It is always on, and each view keeps its own oracle and transcript field. The plan was approved on 2026-12-08; the three decisions it turned on are in the [generic log](../../../docs/design/merged-index/decisions.md#2026-12-08-the-index-supplies-the-state-of-the-exists-operator).

- **The view.** By the predicate rule of 2026-12-04, the late-line test (`l_commitdate < l_receiptdate`) has no parameter and stays in the view. The date window and the count per priority go to the residual query. `V4` selects `o_orderkey`, `o_orderdate` and `o_orderpriority` of the orders that have a late line (`EXISTS`), so a customer change nets to zero as in `V12`. The view circuit's tables already hold these columns.
- **Native** is one more `CREATE MATERIALIZED VIEW` in `q3.sql`. Calcite plans the `EXISTS` as a `flat_map_index` over the late lines, an incremental aggregate (`aggregate_linear_postprocess_persistent`, the late-line count per order, marked distinct) and a join with `Orders` ([CIRCUIT.md](CIRCUIT.md#v4-native)).
- **Reconstructed** adds three readers and a hook (`merged_index_col::q4`): `N⁺`, `D⁻`, `O⁺`. `ΔV4 = ΔD ⋈ O⁺ + D⁻ ⋈ ΔO`, where `ΔD` is DBSP's aggregate over `ΔW`, the change of each order's late-line count, with its input and output integrals read from the index. The hand-written circuit registers `V4` beside `V3` and `V12`, and `TrieInputs` gains `ΔO` and `ΔL` for Q4.
- **The driver** gains `Q4Row`, `Reference::evaluate_q4` (tested in `src/q4_reference.rs`), a `V4` entry in `VIEWS` and in every transcript entry, the readers' check (`check_q4_readers`), and fixtures for the first late line, a second one, a change to a line that is not late, the loss of one of two late lines, the last late line, a flip, and an order deleted with a late line.
- **Measurement version 28.** `views_ms` covers three views, and `reader_counts` gains `V4`'s three readers. The native view circuit gains the aggregate's two traces, and COL gains Q4's readers, so the image digest changes and the Linux host rebuilds its images ([LINUX-HANDOFF.md](LINUX-HANDOFF.md#version-28-rebuild-the-images-history)). No measurement of version 28 has been made.
- **Open: `V4` against the workbook.** The TPC-H workbook (`merged_index_vldb2026_slides/docs/key-trie-tpch-entries.tex`, section Q4) defines Q4's view as `O ⋉ L` with two partner reads, `L⁺` (sub-object instances) and `O⁻` (parent records). `V4` follows the native plan instead, an aggregate and a join with three readers (`N⁺`, `D⁻`, `O⁺`). The user has not decided whether to reconcile them (noted 2026-12-09).

### 2026-12-09: The version 28 cross runs clustered customers only

- **The cross.** The user dropped the scattered customer assignment from the version 28 rerun of the K = 10 cross. It is stock and budgets-m64 × {dbgen, uuid} × clustered: 4 combinations, 3 pairs, one timed pilot each, on new images `images-v28` and `images-v28-uuid`. Version 27's scattered results stay the record for that layout.
- **The `--diagnostics` reruns.** Their cgroup limit is the user's to confirm. The proposal is 8 GiB, with the memory target and cache unchanged: DBSP reads neither `memory.max` nor any cgroup file, so the limit decides only when the kernel kills the run, not what is flushed or compacted (version 27's uuid stock rerun was OOM-killed at 2 GiB).

### 2026-12-14: Q10 is the fourth view, the first above a sort boundary

The user chose Q10 as COL's fourth view on 2026-12-14, maintained in the same runtime, scan and view transaction as `V3`, `V12` and `V4`, and the first view with a table outside the merged index (Nation). The framework is [pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md); the decisions it turned on are in the [generic log](../../../docs/design/merged-index/decisions.md) (each view runs its own pipeline, [superseded 2026-12-15](../../../docs/design/merged-index/decisions.md#superseded-and-withdrawn); the build-time view set; an unchanging off-trie table is joined by index nested loop). The plan was approved on 2026-12-14, with decisions 3 and 4 approved in it: `W` is stored only when an off-trie partner can change, and only Nation and Region are assumed unchanging.

- **The view.** The workbook's `q10_view.sql`: the returned lines (`l_returnflag = 'R'`, the predicate with no substitution parameter) joined with their order, the order's customer and the customer's nation, twelve columns. The date window and the revenue aggregate go to the residual query.
- **Native** is one more `CREATE MATERIALIZED VIEW` and a `Nation` table in `q3.sql`, and the tables widen by Q10's columns. The compiler's plan is bushy, `(σ(L) ⋈ O) ⋈ (N ⋈ C)`, and native keeps it ([CIRCUIT.md](CIRCUIT.md#v10-native)). Nation's key is `BIGINT`, matching COL's `c_nationkey` (the workbook's DDL has `INTEGER`).
- **Reconstructed** is the pipeline `W = σ(L) ⋈ (O ⋈ C)` in its own `ColumnChain<Q10Columns>` (`merged_index_col::q10`; superseded 2026-12-15: V10 is σ over the chain it shares with V3, [view-sharing.md](../../../docs/design/merged-index/view-sharing.md)), emitting `ΔW` in trie order, then, outside the `trie_pipeline` region, `ΔW` re-indexed on `c_nationkey` and `stream_join`ed with `Nation.integrate()`. There is no stored `W`, and Nation's integral (25 rows) is the only state above the boundary; the join is stock DBSP's `stream_join` against the integral, which rebuilds it every step (fine for 25 rows; Region, at 5, is the same case).
- **The guard.** Nation loads in the first load transaction, before any order or line, and both modes refuse a Nation change in any later transaction (`Pipeline::nation_open`, `a_nation_change_after_a_load_is_refused_in_both_modes`). The rule as built: Nation may change only while no Nation row, order or line has been loaded, so it may arrive with the first orders in one transaction; a reopened image is closed. `BaseState::validate` refuses a Nation insert once an order or line exists.
- **Size comparisons** leave out the native traces read only by a `ΔN` term, for `V10` `Customer` by `c_nationkey`; `image_space.py --excluded` marks it ([MEASUREMENT.md](MEASUREMENT.md#the-size-comparisons-exclusion)).
- **The driver** gains `Q10Row`, `Reference::evaluate_q10` (tested in `src/q10_reference.rs`), a `V10` entry in `VIEWS`, `check_q10_readers`, a `V10` object in every transcript entry, `data::Nation`, a `Nation` table in `base.sql` (all four dbgen columns; not in COL's `schema.sql`), `--nation` in the driver and `measure.py`, and Nation in `Change`, `net_delta`, `load_batches` and `Reference`. The RF1/RF2 and general fixtures give a line the return flag `R` when its number is divisible by 3, and put customer `k` in nation `k + 13` (15, 16, 17, loaded first). With that rule the RF1/RF2 transcript's `V10` delta is empty only in the customers' load (no line yet), the empty transactions, and RF1 `rf1-c`, whose lines are numbered 1, 2 and 1 and none returned; every other load, RF1 and RF2 transaction adds or removes rows. The rule leaves `V10` empty in `rf1-c` and that is accepted: a transaction with no returned line is as real as any. Ten new fixtures of the general set cover each case of the delta rule (the general transcript has 34 entries).
- **Measurement version 29.** `views_ms` covers four views, and `reader_counts` gains `V10`'s four readers. Both view sets (with and without `V10`) need new images, since `ImageManifest::FORMAT` is 3 and the base circuit has a Nation table; none has been built (the Linux host builds them, [LINUX-HANDOFF.md](LINUX-HANDOFF.md#version-31-rebuild-the-images)). No measurement of version 29 has been made.
- **Images (decided 2026-12-15):** only the four-view set gets version 29 images now. The set without `V10` is built when the cost campaign starts. The campaign's matrix (view sets × modes × arms) is the user's to choose from.

### 2026-12-15: Q5 is the fifth view

The user chose Q5 as COL's fifth view on 2026-12-15, the chain's third consumer and the first view whose off-trie partner can change (Supplier). The framework is [pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md); the stored `W` is [decided in the generic log](../../../docs/design/merged-index/decisions.md#2026-12-15-the-stored-w-is-an-explicit-named-trace). The plan was approved on 2026-12-16.

- **The view.** The workbook's `q05_view.sql`: the chain `C ⋈ O ⋈ L` joined to Supplier on `l_suppkey = s_suppkey AND c_nationkey = s_nationkey`, then Nation and Region, eight columns. The region predicate and the aggregate go to the residual query.
- **Native** is one more view in `q3.sql`, with `Supplier` and `Region` tables, `l_suppkey` on Lineitem and `n_regionkey` on Nation. Its plan is `SL = S ⋈ L`, `RN = R ⋈ N`, `SLRN = SL ⋈ RN`, then `V5 = J ⋈ SLRN`.
- **Reconstructed** adds `ColView::V5` and a row in `q3::LINE_CONSUMERS`. Above the sort boundary, `ΔW` is re-indexed by `l_suppkey` (`w_s`, V5's columns only), its integral is the stored `W` in the region `stored_w`, and Supplier joins it with the nation equality in the output function. Nation and Region are index nested-loop `stream_join`s; V10 and V5 share Nation's input and integral, widened to `(n_name, n_regionkey)`.
- **The guard** covers Nation and Region (`Pipeline::unchanging_tables_open`, formerly `nation_open`). Region loads in the first batch with Nation. Supplier is not guarded: it loads in its own batches after the customers and before any order.
- **Size comparisons** leave out three native traces that only a Nation or Region delta reads: Region by `r_regionkey`, Nation by `n_regionkey`, and `SL = Supplier ⋈ Lineitem` by `s_nationkey` (`expected_traces.json`'s `excluded`). The native plan keeps V5's own `J` trace, keyed by `(c_nationkey, o_orderkey)` because Q5's join includes the nation equality; it is counted. The input traces of `O` and `C` by custkey are shared with V3.
- **Workload caveat.** RF1 and RF2 never change Supplier, so `W⁻ ⋈ ΔS` never fires in measurement; `general_fixtures` and `random_change` exercise it.
- **Measurement version 31.** Both modes' images are invalid: the base circuit gained Supplier and Region, the native view circuit gained V5's plan, and the reconstructed layout changed. No measurement of version 31 has been made.

### 2026-12-16: V3 and V5 share the chain's every-line source

The user decided on 2026-12-16 that V5 joins V3's every-line source on `J⁺` instead of adding a source of its own, so per-view request counts for it are given up: the sources on `J⁺` are `V3+V5` and `V10`. The rule is in [view-sharing.md](../../../docs/design/merged-index/view-sharing.md#v5-shares-v3s-every-line-source).

### 2026-12-18: Q18 is the sixth view

The user chose Q18 as COL's sixth view on 2026-12-18, the second view over an aggregate and the first whose aggregate sums a value (`SUM(l_quantity)`), maintained in the same runtime, scan and view transaction as the other five. The plan was approved on 2026-12-18. The reader classes it needed are [decided in the generic log](../../../docs/design/merged-index/decisions.md#2026-12-18-readers-come-in-classes).

- **The view.** The workbook's `q18_view.sql`, one row for each order: `(c_custkey, c_name, o_orderkey, o_orderdate, o_totalprice, sum_quantity, order_quantity)`. The residual query keeps the orders whose sum exceeds 300 (a substitution parameter) and takes the top 100.
- **Native** is one more view in `q3.sql`; Orders gains `o_totalprice` and Lineitem `l_quantity`. Calcite plans two aggregates over Lineitem, `Q = SUM(l_quantity)` by order and the view's own `GROUP BY`, and joins `Q` with `L ⋈ (O ⋈ C)`; the two sums are equal and both are columns of the view ([CIRCUIT.md](CIRCUIT.md#v18-native-and-reconstructed)).
- **Reconstructed** computes one sum for each order and projects it into both columns: `V18 = J ⋈ Q`, with `ΔV18 = ΔQ ⋈ J⁺ + Q⁻ ⋈ ΔJ`. `Q` is DBSP's own aggregate over `ΔL` with its two integrals read from the index (`S⁺`, the input integral, and `Q⁻`, the output integral before the transaction), and `ΔJ` is the chain's, shared with V3, V10 and V5, so V18 is a consumer of the chain's `J = O ⋈ C` and reads no `W`. Its source on `L⁻` is the chain's `ChainJoin`; no source of its own is registered on `J⁺`. A plan with one aggregate instead of two is one an optimizer could reach (the two aggregates are the same function of the same input).
- **The per-order aggregate is shared with Q4.** `merged_index_col::per_node` holds what Q4's aggregate and Q18's `SUM` have in common (the readers, the hook that totals an order's lines, the circuit `aggregate_then_join`); `q4` and `q18` instantiate it with a filter, a contribution, a total and an output. Q4's tests pass unchanged. It was the first commit of the work after `test_support`, which collected the per-view test helpers that every `q*/tests.rs` had copied.
- **The weight is part of the record, and readers reuse DBSP's batch and builder.** An aggregate's input integral is native's key-only `OrdWSet<K, A, DynWeight>` weighed by the accumulator `A`, so a reader class (`JoinPartner`, `AggregateInput<A>`) names the batch type and builder a reader fills. The aggregate swap takes native's own batch for V4 too: `AggregateInput<ZWeight>` replaces the indexed batch with a unit value that V4 used.
- **Names.** `S⁺` is the sums after the transaction (the aggregate's input integral) and `Q⁻` the sums before (its output integral and the join's trace, one reader for both reads).
- **Size comparisons.** The native traces of V18 are counted in full; none is read only by a term that Feldera could declare unchanging ([MEASUREMENT.md](MEASUREMENT.md#the-sixth-view-v18-version-32)).
- **The driver** gains `Q18Row`, `Reference::evaluate_q18` (tested in `src/q18_reference.rs`), `View::V18`, `check_q18_readers`, a `V18` object in every transcript entry, and thirteen `q18-*` general fixtures (an order's first line, a line that arrives, goes or changes quantity, a sum-preserving change, a changed total price, name and owner, the last line, an order deleted with its lines, and a mixed transaction of several steps).
- **Measurement version 32.** Both modes' images are invalid: the view circuits' Orders and Lineitem tables widened, the native view circuit gained V18's plan, and the index crate's sources changed. `views_ms` covers six views and `reader_counts` gains `S+` and `Q-`. No measurement of version 32 has been made; the Mac view check passed on 2026-12-18 ([results](MEASUREMENT.md#the-mac-view-check)).

### 2026-12-19: Trace counts assume values may repeat

The trace inventory (`trace_inventory.py`) assumes nothing about uniqueness: any key, and any (key, value) pair, may lie in several runs until compaction meets them, as in any Z-set in an LSM tree. The value level's count of a trace of several files is therefore a lower bound on SQLite's distinct count, as the key level's already was; a one-file trace is consolidated, so its counts stay exact. Before, the value count was exact across files, which held only because images are built by loads alone and every earlier trace's value identified its base row; V18's `LO` and `LOC` broke the second fact (their values drop `l_linenumber`), and the per-trace flag `values_repeat` added on 2026-12-18 is withdrawn. The inventory counts rows, not weights, and stays a measurement tool. An exact check of a trace's weights against SQLite is preferred for tests and needs a plan of its own first.

### 2026-12-19: The report gives each source's counts; the manifest checks coverage

Decided 2026-12-19, after the user asked how views that share a reader behave when their filters differ. A shared reader holds one partner batch, and each view's source over it has its own request list, its own filter and its own counts; no row is duplicated, and one source's filter drops only its own view's requests. That non-interference is structural and is tested where it lives (the `reader::tests` of DBSP). The report did not follow the split: `reader_counts` gave each source's `requests` but only the sum of the sources' `entries_filtered`, so `check_manifest.py` could not tell which view's filter fired, and four of its rules asserted what the code fixes.

- **The report.** A row's `requests_by_view` becomes `sources`: `{consumer: {"requests", "entries_filtered"}}`, each consumer's own counts before the union. The row keeps the shared work (`requests` of the union, `keys_kept`, `values_taken`) and drops its own `entries_filtered`, which is the sum of its sources' and so derivable. DBSP's `ReaderCounts` is unchanged. The user approved a new measurement version for the new shape, 33, rather than folding it into 32, whose images were never built on Linux.
- **The manifest check.** It checks what real data can show: each reader took requests, and each filtering source's own filter fired (`O+`'s `V12` and `V4` sources, `J+`'s `V10` source, `N+`'s `V4` source). `N+` and `O+`'s `V4` source share their driving delta and filter, so their requests and filtered entries are equal whichever views feed `O+`, one unconditional rule in place of V4's special case. It drops the rules that follow from the code: that `D-`, `Q-` and `S+` have `entries_filtered` 0 (they have no filter), and that `D-` requests at least as many as `N+` and `Q-` as many as `S+` (the hook's behavior, tested by the `q4` and `q18` fixtures).
- **One definition of the aggregate.** `PerNodeAggregate` is the one statement of a per-order aggregate's σ and weight (`FILTERS_CHILDREN`, `takes_part`, `contribution`, over the circuit's `LineRow`). The circuit (`aggregate_then_join`), the readers (`NodeChildren`, `NodeTotalAfter`) and the hook (`NodeAccumulator::child_position`) all use it, where Q4's lateness and Q18's quantity had each been written twice. It is a definition only, implemented by field-less types that are never instantiated. Q18 has no filter, so its `S+` runs none (it ran an always-true one at version 32).
- **Measurement version 33.** `reader_counts` has the new shape; no view's output changes (the transcripts equal version 32's). The index crate's sources changed, so the reconstructed images are invalid; version 32's were never built. See [MEASUREMENT.md](MEASUREMENT.md#the-view-circuit-holds-ten-views) and [LINUX-HANDOFF.md](LINUX-HANDOFF.md#version-33-rebuild-the-images).

### 2026-12-21: Q7 and Q8 are the seventh and eighth views

The user chose Q7 and Q8 on 2026-12-21 and approved the plan the same day. Both are maintained in the same runtime, scan and view transaction as the other six; the workbook's `q7_view.sql` and `q8_view.sql` are adopted, with the parameter filters moved to the residual query.

- **The views.** `V7`: the lines shipped in 1995 and 1996 (`l_shipdate BETWEEN`, no substitution parameter, so it stays) with the customer's and the supplier's nations; the nation-pair test and the grouping on the year of `l_shipdate` are the residual query's. `V8`: the lines of orders placed in 1995 and 1996 (`o_orderdate BETWEEN`, kept) with the part's type, the customer's region and the supplier's nation; the tests on `r_name`, `p_type` and the supplier's nation, and the grouping on the year of `o_orderdate`, are the residual query's.
- **Native** is two more views in `q3.sql`, with `Part` as a new table and `l_partkey` on Lineitem. Calcite plans `V7 = (N ⋈ S) ⋈ ((σ_shipdate(L) ⋈ O) ⋈ (N ⋈ C))` and `V8 = ((σ_orderdate(O) ⋈ C) ⋈ (R ⋈ N)) ⋈ ((L ⋈ P) ⋈ (N ⋈ S))` ([CIRCUIT.md](CIRCUIT.md#v7-and-v8-native-and-reconstructed)).
- **Reconstructed** makes both consumers of the chain with Supplier above the boundary, through one stored `W`, `W_s` keyed by `l_suppkey` and shared with V5, and a boundary join that the user named `shared_pipeline_output` ([decided in the generic log](../../../docs/design/merged-index/decisions.md#2026-12-21-the-boundary-join-is-shared_pipeline_output)). V8 joins Supplier first, so that it shares `W_s`, then re-indexes by `l_partkey` into its own `W_p`, which Part joins.
- **The line gate is the OR** of the consumers' predicates ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md#the-line-gate-is-the-or-of-the-predicates)): V7 has a source with σ on `l_shipdate`, and V8 asks for every line, since σ on the order's date is applied to `ΔW`.
- **Part may change.** Like Supplier it loads in its own batches after the customers and is not guarded; RF1 and RF2 never change it.
- **The driver** gains `Q7Row`, `Q8Row`, `Reference::evaluate_q7` and `evaluate_q8` (`src/q7_reference.rs`, `src/q8_reference.rs`), `View::V7` and `View::V8`, `--part`, a `V7` and a `V8` object in every transcript entry, and fourteen general fixtures (`q7-*`, `q8-*`).
- **Measurement version 34.** Both modes' images are invalid: the native tables changed (Part, `l_partkey`), and the index crate's sources changed. `DROPPED_VIEW` is `V8`. See [MEASUREMENT.md](MEASUREMENT.md#the-seventh-and-eighth-views-v7-and-v8-version-34).

### 2026-12-21: Q22 is the ninth view

The user chose Q22 on 2026-12-21 and approved the plan the same day. It is the first `NOT EXISTS`, the first aggregate at customer depth and the first view that reads no Lineitem; Q13 (an outer join's padded half) and Q21 (`NOT EXISTS` over an order's lines) will reuse its parts. The workbook's `q22_view.sql` is adopted: `V22 = SELECT c_custkey, c_phone, c_acctbal FROM Customer WHERE NOT EXISTS (SELECT * FROM Orders WHERE o_custkey = c_custkey)`; the country-code filter and the average balance have substitution parameters and are the residual query's.

- **Native** is one more view in `q3.sql`, with no table change. Calcite plans a `MIN` aggregate over Orders by `o_custkey` (`D`: custkey to `Some(true)`), then `left_join_flatmap_balanced(C, D)`, whose row function keeps the padded rows ([CIRCUIT.md](CIRCUIT.md#v22-native-and-reconstructed)).
- **Reconstructed follows native's structure**, an aggregate then a left join, not the workbook's `C ▷ O` (decided 2026-12-21).
- **A linear `COUNT` replaces `MIN`** (decided and reconfirmed 2026-12-21), with `D = count > 0`. Every value of native's input is the constant `true`, so `MIN` reads one consolidated row per customer, as the count does; the reason is reuse of the linear aggregate swap and the per-node aggregate, not cost. Native keeps `MIN`; moving native to the count would be an explicit helping hand. This is the first view whose two modes' aggregates differ; the driver's reference evaluates the SQL, so it checks that they agree.
- **The aggregate is V4's and V18's operator, `Upsert` included** (decided 2026-12-21): `aggregate_linear_postprocess_with_snapshot_readers` through the per-node aggregate, generalized from `per_order` to a level (`per_node.rs`, `CustomerLevel`). A counting alternative without `Upsert` would need two new readers too and departs from swapping only the readers.
- **The left join reads the other expansion** (proposed 2026-12-21, for the user to confirm): `ΔC ⋈ D⁻ + C⁺ ⋈ ΔD` against native's `ΔC ⋈ D⁺ + C⁻ ⋈ ΔD`, through the new `left_join_flatmap_with_snapshot_readers` ([crates/dbsp/CLAUDE.md](../../../crates/dbsp/CLAUDE.md)). `D` is read only before and `C` only after, so there are three readers: `N⁺` (`OrderCountsAfter`) and `D⁻` (`OrderingCustomersBefore`), new, and `C⁺`, which becomes a shared reader of the chain and V22. Native's saturation reads count as partner reads ([generic log](../../../docs/design/merged-index/decisions.md#2026-12-21-a-left-joins-saturation-reads-count-as-partner-reads)).
- **Open:** the reader names `OrderCountsAfter` and `OrderingCustomersBefore`.
- **Measurement version 35.** See [MEASUREMENT.md](MEASUREMENT.md).

### 2026-12-22: Q13 is the tenth view

The user chose Q13 as the tenth view on 2026-12-22 (nine of COL's eleven queries were built; Q21 remains). The workbook's `q13_view.sql` is adopted: `V13 = SELECT c_custkey, o_orderkey, o_comment FROM Customer LEFT JOIN Orders ON c_custkey = o_custkey`. Q13's `o_comment NOT LIKE '%special%requests%'` has substitution parameters and sits on the outer join's nullable side, so as a filter above the join it would drop the customers that the join pads with NULL; it moves into the residual count (the workbook's reason).

- **Native** is one more view in `q3.sql` and one more column, `o_comment`, in the view circuit's `Orders` table. Calcite plans a single `left_join_balanced(Customer by c_custkey, Orders by o_custkey)` with no aggregate; its output is `(c_custkey, Option<o_orderkey>, Option<o_comment>)`. Native reads `ΔC ⋈ O⁺ + C⁻ ⋈ ΔO`, with the saturation of `ΔO` against the orders before ([CIRCUIT.md](CIRCUIT.md#v13-native-and-reconstructed)).
- **Reconstructed reads the other expansion** (decided 2026-12-22, against the workbook's `ΔC ⋈ O⁺ + C⁻ ⋈ ΔO`): `ΔC ⋈ O⁻ + C⁺ ⋈ ΔO`, with `ΔO` saturated against `O⁻`, through `left_join_flatmap_with_snapshot_readers` (V22's operator). `O⁻` and `C⁺` are the chain's two readers for `J = O ⋈ C`, so V13 adds sources to them and builds **no reader of its own**.
- **`O⁻` becomes a shared reader** of the chain and V13 (`SharedReaders`, `col_scan.rs`; it was the chain's own). V13 reads it at the customers of `ΔC` and at those of `ΔO`, and the chain's `ΔC`-driven source stays. The chain's order columns gain `o_comment` as their last column (the union rule: the shared `O⁻` carries every column a source reads). `C⁺` gains V13's source beside the chain's and V22's.
- **The sources are `q13::CustomerDriving` (on `O⁻`, driven by `ΔC`) and `q13::OrderDriving` (on `O⁻` and on `C⁺`, driven by `ΔO`)**, confirmed by the user on 2026-12-22.
- **The left join needs `O⁻`'s rows in `Some`.** The operator's right side is an indexed Z-set of `Option<V>`; the chain's join reads the same rows without it. V13 wraps the shared reader's partner batch once per transaction (`q13::OrdersPresent`), not per read.
- **Measurement version 36.** The view circuit's `Orders` gained `o_comment` and the shared readers changed, so both modes' images are invalid ([MEASUREMENT.md](MEASUREMENT.md)).

### 2026-12-22: Q21 is the eleventh view

The user chose Q21, the last of COL's eleven queries, on 2026-12-22 and approved the plan the same day. It is the first view with an `EXISTS` and a `NOT EXISTS` together, and the first to read the same order's lines through a key that is not a trie node (the pair `(custkey, orderkey, suppkey)`).

- **The workbook's view is adopted unchanged**: `V21 = SELECT o_custkey, o_orderkey, l1.l_linenumber, s_name, n_name FROM Supplier JOIN Lineitem l1 ... JOIN Orders ... JOIN Nation ... WHERE o_orderstatus = 'F' AND l1 is late AND EXISTS (l2 of the same order, another supplier) AND NOT EXISTS (l3 of the same order, another supplier, late)`. Q21's `n_name = 'SAUDI ARABIA'` has a substitution parameter, and the grouping on `s_name` and the top 100 are the residual query's. `o_orderstatus = 'F'` and the late test have none and stay in the view.
- **MIN becomes a linear count** (as V22, decided 2026-12-21). Calcite decorrelates the `NOT EXISTS` into a `MIN` of the constant `true` and a left join that keeps the NULL-padded rows. The reconstructed circuit counts instead, so the aggregate is linear and the per-node machinery applies; the reads are the same.
- **Each operator runs once, with a tuple total.** Calcite plans two aggregates over the same pairs, one for each subquery. The reconstructed circuit has one `aggregate_linear` whose total is the pair `(n_other, late_other)`, the number of the order's lines from other suppliers and how many of them are late. `EXISTS` is `n_other > 0` and `NOT EXISTS` is `late_other = 0`. The left join becomes an inner join with a filter on the total. The rows are the same as native's; the operator count is smaller.
- **The subqueries move below Supplier and Nation.** They correlate only on `l1`'s order and supplier, so they commute with the joins to Supplier and Nation (native joins those first). The trie pipeline holds `LO = σ_late(L) ⋈ σ_F(O)`, `P = distinct(π(order, supplier)(LO))`, `PL = P ⋈ L` on the order with the supplier different, the aggregate, and the final join with `LO`; above the sort boundary (stock DBSP, as V5) the rows are re-indexed by `l_suppkey` into V21's own stored `W` and join Supplier (widened with `s_name`; one trace shared with V5, V7 and V8) and Nation's integral. V21 keeps its own `W` since it joins nothing the chain stores.
- **The pair-keyed readers stay on the trie.** A pair is not a trie node, but it sorts under its order's prefix, so every request is an order and every read stays inside that order's lines. The hook (`Q21Query`, which shares the per-node hook's skeleton, `NodeWalker`, with a `NodeHook` of its own; refactored 2026-12-23, it had an accumulator of its own as a deviation from generalizing `NodeAccumulator`) builds five readers of its own: `LO⁻`, `P⁺`, `N⁺`, `D⁻` and `LO⁺` ([merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q21s-view-srcq21rs-srcq21)). `distinct` gets a supplied snapshot reader in DBSP ([crates/dbsp/CLAUDE.md](../../../crates/dbsp/CLAUDE.md)) and a reader class, `ZSetInput`, for its input integral.
- **Columns.** `Orders` gains `o_orderstatus` and Supplier `s_name` in the view circuit's tables, `O⁺` (the shared reader) gains `o_orderstatus` (`OrderAfter`, a third column that V12 and V4 ignore), and `ΔO`'s columns (`OrderColumns`) gain it as their last. The index payload already had it.
- **Measurement version 37.** Both modes' images are invalid ([MEASUREMENT.md](MEASUREMENT.md)).
- **The build's other departures are confirmed** (the user, 2026-12-22):
  - `O⁺` carries `o_orderstatus`, which touched Q4's and Q12's code without changing their outputs;
  - the reader class `ZSetInput` exists because `distinct` needs an old-weights batch of its input's type;
  - `check_manifest.py` drops the summed `L⁻` sources of V13 and V21 from the lower bound on a reader's union requests;
  - there are 22 `q21-*` fixtures, and `q21-order-moves` moves only the order;
  - a test-only registry lock in the driver fixes the flaky storage-backed diagnostics test.

### 2026-12-22: The version 36 pilots: clustered customers, K = 10, 100 and 1,000

The user chose on 2026-12-22 the runs of a new Linux host (available until 2026-12-26), with every implemented COL view: at version 36, all ten (the plan was approved at version 35; `V13` landed the same day, before any image was built):

- **The matrix.** stock and budgets-m64 × {dbgen, uuid} × K = {10, 100, 1,000}, clustered customers only: 12 of the 24 combinations of the full cross, one timed pilot each, 3 pairs, on new images `images-v36` and `images-v36-uuid`. The user trimmed the scattered arm. K = 100 and 1,000, left open on [2026-12-04](#2026-12-04-the-memtable-is-64-mib-the-matrix-runs-the-full-k--10-cross-first), run for the first time.
- **The `--diagnostics` reruns** of the four K = 10 pilots follow, in an 8 GiB cgroup with the memory target and cache unchanged. This settles the limit proposed on [2026-12-09](#2026-12-09-the-version-28-cross-runs-clustered-customers-only).
- **Not run:** `--runs 3`, the hard-disk probe, and the image sets that isolate one view's cost. They stay open.

### 2026-12-23: The total latency leads, the breakdown is secondary

- **The figure.** `col-ivm` reports the total latency of a transaction first: `base_ms + ivm_ms`, added per transaction before the percentiles are taken. The view (`ivm_ms`) and the base (`base_ms`) follow as its breakdown. The sum of two published p50s is not the p50 of the total, so none is quoted.
- **Why.** The two phases were reported apart only to simulate the merged index's upkeep being amortized over many views. Most of COL's views are now implemented and maintained together, so the upkeep is shared in the measurement itself.
- **What the total holds.** The merged index's upkeep is in it (`index_ms`, a part of `base_ms`). The driver's own work is not: `checks_input_preparation_ms`, `discovery_ms`, `forward_ms`, `base_eviction_ms`, `publication_cleanup_ms` and `run_counts_sampling_ms`. The foreground wall time, `total_ms`, holds these too and is not the reported figure.
- **Scope.** `col-ivm` only. Other experiments still lead with the view circuit (root [CLAUDE.md](../../../CLAUDE.md)). This supersedes the report order of [2026-11-18](#2026-11-18-base-table-blocks-leave-the-cache-after-each-base-transaction).
- **No new measurement version.** Each report already holds both values of every transaction; `compare_arms.py` adds them.
- **The archive.** Superseded results and version history move from `MEASUREMENT.md` to [MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md). The main file keeps older data only where no newer run gives the same information.

## Superseded and withdrawn

Rows that apply to any index or harness are in the [generic log](../../../docs/design/merged-index/decisions.md#superseded-and-withdrawn).

| Date | Earlier position | Replaced by |
| --- | --- | --- |
| 2026-12-03 | The matrix is both arms × {clustered dbgen, scattered dbgen, clustered uuid} at K = 10, then K = 100 and 1,000 (an agent's plan; scattered uuid was left out without a decision). | 2026-12-04: the full K = 10 cross (both arms × {dbgen, uuid} × {clustered, scattered}) on version 23, budgets with a 64 MiB memtable; K = 100 and 1,000 after it. |
| 2026-11-11 | The boundary copy of the driving deltas into the view circuit's input handles is outside the IVM window in both modes, in `forward_ms` (measurement version 9, kept in version 10). | 2026-11-12: preparing the view's transaction delta is view work, timed in `delta_ms` inside `ivm_ms` (measurement version 11). `forward_ms` keeps only the net-delta read. |
| 2026-11-11 | The driving deltas are pushed row by row into the view circuit's `ZSetHandle`s (measurement version 9). | 2026-11-11: the readers' `Dlt` batches are handed whole to `add_input_stream` handles (measurement version 10). |
| 2026-11-11 | Three `TransactionGenerator` sources emit the readers' `Dlt` batches at the commit flush, cloning all three. | 2026-11-11: DBSP's `Input` operator, as native mode uses; `ΔO` and `ΔL` moved, `ΔC` cloned. |
| 2026-10-29 | The compiler hook generates the reconstructed circuit. | 2026-11-10: the hand-written `q3-trie-view-circuit` replaces it. |
| 2026-10-01 | `min_storage_bytes: Some(0)` in the harness's `runtime_config` (never recorded as a decision). | 2026-11-09: DBSP's default placement in both modes. |
| 2026-10-22 and 2026-11-09 | The Linux campaign has two arms, with and without prefix truncation (then called front coding). | 2026-11-11: four arms, prefix truncation crossed with the session pass. |
| 2026-11-11 | The pilot (16 runs) and the campaign (48 runs) of the four arms run on one machine's storage with no device choice. | 2026-11-16: the campaign runs on the SSD; the hard disk gets the eight pilots (16 runs) as a probe. |
| Before 2026-11-11 | Each run copies every input into its own directory inside its cgroup (`private_inputs`). | 2026-11-11: one set of inputs, read in place; each run evicts it from the page cache and starts cold. |
| 2026-10-22 | Keep `--setup-full-compaction` in both arms of the Linux front-coding A/B. | 2026-11-09: the campaign runs without setup compaction. |
| 2026-11-18 | The driver keeps `--session-pass step`, so that the version 15 executables and images stay valid. | 2026-12-03: the driver has no session-pass option and always seeks; `Pass::Step` stays in DBSP as a test oracle. |
| 2026-11-19 | The prefix filter is an A/B arm, off by default (generic log). | 2026-12-03: on, always passed by the runner. |
| 2026-12-03 | The memory-model A/B pilots `budgets` against `rss` with the memtable on. | 2026-12-03 (later entry): the arms are `stock` (`rss`, no memtable) and `budgets`; `rss` with the memtable and the 448 MiB control are dropped. |

## Open questions

None specific to the Q3 harness. The open questions of the design are in the [generic log](../../../docs/design/merged-index/decisions.md#open-questions).
