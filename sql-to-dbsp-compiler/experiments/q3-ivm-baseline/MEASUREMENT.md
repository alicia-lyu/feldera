# Maintenance measurement (R5)

R5 compares two ways of maintaining `V3 = Customer ⋈ Orders ⋈ Lineitem` (Q3's view) and, since version 27, `V12 = Orders ⋈ σ(Lineitem)` (Q12's view, [below](#the-view-circuit-holds-two-views)) under the same refreshes, with file-backed state:

- **Native:** Feldera's own traces.
- **Merged-index** (reconstructed mode): the joins read the Customer–Orders–Lineitem (COL) merged index instead of four traces ([reconstruction.md](../../../docs/design/merged-index/reconstruction.md)).

This file says what is measured, which dimensions are decided and which are still measured, and what the results are.

- **The commands** are in [LINUX-HANDOFF.md](LINUX-HANDOFF.md).
- **Driver details** are in [CLAUDE.md](CLAUDE.md).
- **Decisions** are in [DECISIONS.md](DECISIONS.md), with generic ones in [decisions.md](../../../docs/design/merged-index/decisions.md).
- **History.** macOS smoke results (versions 2 to 11) and the record-size investigation are in [history.md](../../../docs/design/merged-index/history.md).
- **Raw artifacts** stay on the machine that ran them.

Nothing here infers an unmeasured quantity.

**Contents:**
1. [Synopsis](#synopsis): every result in one table.
2. [Dimensions](#dimensions): active and decided.
3. The dated results.
4. [Pending: Linux campaign](#pending-linux-campaign).
5. Definitions and report fields.
6. [Appendix: measurement versions](#appendix-measurement-versions).

## Synopsis

**How to read the table:**
- Every figure is from one-repetition pilots: SF 10, A-seek, K = 10, clustered unless noted, on the SSD. Rows up to version 18 are from the first Linux host; version 23 rows from the second (2026-12-04).
- The view column is per-transaction `ivm_ms` p50 in ms, RF1 / RF2, over refreshes 2 to 6. The pilots of 2026-11-18 pool every refresh.
- Base is amortized over the views an index would serve, so it comes last ([decision](DECISIONS.md#2026-11-18-base-table-blocks-leave-the-cache-after-each-base-transaction)).
- Rows differ in measurement version and settings: compare within a row, not across rows.
- **Every figure here is a pilot on the narrow payload** (version 23 and earlier): native's base tables hold Q3's columns and the index's payloads hold Q3's columns only. From version 24 COL's payloads carry the union of the eleven COL queries' columns, and from version 25 Q3's base tables carry them too, with real values, so both modes store the same columns. The runs and reads are wider, and images must be rebuilt (the image digest enforces it); the next campaign's figures are not comparable with these.

| Dimension | Arms measured (version) | View: `ivm_ms` p50 | Base: `base_ms` p50 | Status |
| --- | --- | --- | --- | --- |
| Prefix truncation | A (on), B (off) (v14) | merged-index A 4.51 / 3.07, B 5.55 / 3.61; native the same in both (3.6–3.8 RF1) | merged-index A 1.44 / 1.94, B 1.62 / 2.26 | **Decided 2026-11-18:** on (A only); **2026-12-03:** the runner always passes it |
| Session pass | seek, step (v14) | step: the merged-index run was stopped after 49 min (seek: about 7 min) | — | **Decided 2026-11-18:** seek; **2026-12-03:** the driver always seeks |
| Setup compaction | on, off (v4–6, macOS) | — | — | **Decided 2026-11-09:** off; the flag stays to isolate fragmentation |
| Filter residency | memory, storage (v14–15) | — (the motive was memory: 305 MiB native and 461 MiB merged-index of resident filters after restore) | — | **Decided 2026-11-18:** storage-resident |
| Memory budget | cache 128 (v14), 256 (v15), 512 (v16); target 512 | 512/512: native 3.88 / 4.46, merged-index 4.31 / 3.38, both `critical` from refresh 3 | native 3.4 / 8.0, merged-index 3.8 / 15.5 | **Decided 2026-11-18:** one budget, the cache about equal to the target; 512/512 now |
| Base eviction | on (v16) | not measured in isolation (it came with the 512 MiB cache) | eviction 5.5–6 ms, in neither phase | **Decided 2026-11-18:** on, always |
| Prefix filter | off, on (v17) | merged-index off 4.56 / 3.36, on 3.98 / 3.06; index seeks 9.8 → 2.5 and 26.6 → 7.0 | off 3.77 / 15.57, on 3.56 / 14.68 | **Decided 2026-12-03:** on |
| Order keys | dbgen (v16–17), uuid (v17), sequence (stopped) | uuid: native 3.88 → 5.76 / 4.46 → 9.28; merged-index 4.56 → 4.15 / 3.36 → 3.49 | uuid: native 13.86 / 11.44, merged-index 11.92 / 20.20 | **Decided:** dbgen is the default, and `sequence` and timestamp IDs are out. **Active:** uuid |
| Memory model (was: memtable) | `rss`: 512/512; 448 cache; 448 + 64 MiB memtable (v18). `stock` against `budgets` with memtable 16, 32 and 64 MiB, and 6 pairs (v23) | v23 stock → budgets-m64: native 3.07 → 1.57 / 3.60 → 1.65, merged-index 3.73 → 2.18 / 2.99 → 1.83; p95 down 42 to 67% and p99 47 to 71%. m64 seals every 3 to 4 refreshes over 6 pairs with flat latency; m16 seals each refresh and its runs grow ([results](#memory-model-stock-against-budgets-and-the-memtables-steady-state-2026-12-04)). K = 10 cross, 8 of 8 combinations: budgets is faster in every cell; with uuid keys under budgets, merged-index RF2 1.68 against native 3.89 (clustered), native RF1 1.34 against 1.96 ([results](#memory-model-the-k--10-cross-2026-12-05)) | v23 stock → budgets-m64: native 3.06 → 2.92 / 6.16 → 5.43, merged-index 3.27 → 3.22 / 14.24 → 10.51 | **Active, the one open A/B:** `stock` (`rss`, 512, memtable off) against `budgets` (cache + memtable = 512, compaction pool), both kept for the paper ([decided 2026-12-03](DECISIONS.md#2026-12-03-the-memory-arms-are-stock-and-budgets-the-memtables-steady-state-is-measured-first)); the matrix uses a 64 MiB memtable (decided 2026-12-04). `rss` with the memtable is dropped, its v18 result [kept](#memtable-at-512-mib-2026-11-20) |
| Workload | clustered, scattered (v14) | clustered: native 3.77 / 4.63, merged-index 4.51 / 3.07; scattered: native 4.30 / 4.44, merged-index 8.06 / 3.14 | 1.0–1.4 / 1.1–1.9 | **Active:** scattered not run since v14 |
| Transaction size | K = 10 | as above | — | **Active:** K = 100 and 1,000 next |
| Device | SSD | as above | — | **Active:** the hard-disk probe has not run |

What the rows add up to, so far:
- **Where the merged index helps.** Its view is faster on deletes (RF2) in every measured setting, and it holds its latency when Order keys are random, while native's doubles.
- **Where it pays.** With dbgen keys its inserts (RF1) are slower, since each transaction lands on a new customer's group (first-touch reads), and most of all with scattered customers. With uuid keys its RF1 is the faster one.
- **The prefix filter** cut the index's seeks by three quarters and its RF1 median by 13%.
- **The memtable** under `rss` (v18) cut the merged index's p99 by 27 to 36% and its writes by 94%, since background compaction nearly stopped. Medians barely moved.
- **`budgets`** (v23) cut the view's median by 39 to 54% against `stock` in both modes, its p99 by 47 to 71%, and wrote 0.5 to 6% of stock's bytes (4% over 6 pairs), with almost no compaction.
- **Pressure.** Every run since the 512 MiB cache is at `critical` pressure, which is the target regime ([one budget](#one-budget-at-512-mib-base-tables-evicted-2026-11-19)). The exceptions are native with the memtable under `rss` (v18), which stayed `low`, and stock native (v23), `low` until refresh 4. Under `budgets` the level is reported but drives no placement or compaction.

## Dimensions

### Active

| Dimension | Arms | Selected by | Own images? | Now | Next | Decision |
| --- | --- | --- | --- | --- | --- | --- |
| Memory model | `rss` (memtable off, or `--memtable-mib N`); `budgets`, with compaction memory as a job-limited pool | `--memtable-mib`; `--memory-model rss\|budgets` (v20); `--compaction-jobs N` (v22) | no for `rss`; `budgets` changes image sources | `stock` (`rss`, memtable off); `rss` with the memtable dropped (its v18 result [kept](#memtable-at-512-mib-2026-11-20)) | [measured 2026-12-04](#memory-model-stock-against-budgets-and-the-memtables-steady-state-2026-12-04): the pilot, the sweep and six pairs; [the K = 10 cross measured 2026-12-05](#memory-model-the-k--10-cross-2026-12-05), 8 of 8 combinations on version 23 images; next, K = 100 and 1,000, `--runs 3` and the hard-disk probe, the user's to decide | [split](DECISIONS.md#2026-11-20-the-memtable-arm-splits-one-512-mib-budget-448-mib-cache-64-mib-memtable), [design](../../../docs/design/merged-index/decisions.md#2026-11-19-the-memtable-counts-in-rss-soft-capped-by-its-budget), [memory model](../../../docs/design/merged-index/decisions.md#2026-11-23-the-memtable-dimension-becomes-the-memory-model-rss-pressure-against-budgets) |
| Order keys | `dbgen` (default), `uuid` | `prepare_inputs.py --order-keys`; images from `<out>/base` | yes | dbgen | uuid as an arm of later runs | [decision](DECISIONS.md#2026-11-19-order-keys-are-a-dimension-dbgen-sequence-uuid) |
| Workload | clustered, scattered | the refresh list (`clustered/`, `scattered/`) | no | clustered | scattered at the current version | [decision](DECISIONS.md#2026-11-17-clustered-rf1-draws-tpc-cs-nurand-in-sessions-only-eligible-customers-order) |
| Transaction size | K = 10, 100, 1,000; the TPC-H batch later | `prepare_inputs.py --transaction-rows`, one `--out` per K | no | K = 10 | K = 100, then 1,000 | [decision](DECISIONS.md#2026-11-17-transaction-size-is-a-dimension-small-transactions-first) |
| Device | SSD; hard disk as a probe | `--storage-path`, `--device-label` | no | SSD | the hard-disk probe, pilots only | [decision](DECISIONS.md#2026-11-16-the-ssd-runs-the-campaign-the-hard-disk-only-a-pilot-probe) |
| Repetitions | 1 (pilot), 3 (campaign) | `--runs` | no | 1 | `--runs 3` once the arms are chosen | — |

### Decided

Each row is a fixed setting of every run. The reasoning is as the decision entry records it.

| Dimension | Decided setting | Dropped | Date | Reasoning | Last result |
| --- | --- | --- | --- | --- | --- |
| Prefix truncation | on (arm A), with value-header elision on; the runner always passes both encodings | arm B (prefix truncation off) and the runner's two switches | [2026-11-18](DECISIONS.md#2026-11-18-arm-b-and-the-step-pass-are-retired), [2026-12-03](DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open) | The 2026-11-18 entry records the user's decision and no further reason; native rows never qualify for either encoding. | v14: B was slower in merged-index mode (RF1 5.55 against 4.51 clustered, 8.82 against 8.06 scattered); native was the same |
| Session pass | `seek`, and the driver has no option | `step` (DBSP keeps `Pass::Step` as a test oracle) | [2026-11-18](DECISIONS.md#2026-11-18-the-step-arms-are-dropped), [2026-12-03](DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open) | Under `step` a small transaction walks about half the index from the session's start. | A-step's merged-index run read 15 GB in 49 min and was stopped |
| Setup compaction | off | on (kept as `--setup-full-compaction`) | [2026-11-09](DECISIONS.md#2026-11-09-no-setup-compaction-is-the-default-workload) | No compaction before the refreshes is the more realistic workload; the flag isolates fragmentation. | v4–6 macOS smoke ran with it on |
| Prefix filter | on; the runner always passes `--index-prefix-filter` | off | [2026-12-03](DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open) | A measured pure win: p50 down 10–13% and index seeks down about 4×, mostly CPU. | v17: merged-index off 4.56 / 3.36, on 3.98 / 3.06 |
| Compaction memory | the job-limited pool (`--compaction-jobs`, default 2) under `budgets` | the charge, deferred: it stays in the driver and DBSP as `--compaction-memory charge`, and the runner does not offer it | [2026-12-03](DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open) | `budgets` has not been measured, so a sub-arm waits for its parent. | not measured |
| Filter residency | storage-resident Bloom filters, read through the buffer cache | memory-resident | [2026-11-18](DECISIONS.md#2026-11-18-bloom-filters-are-storage-resident-read-through-the-buffer-cache) | Resident filters took 305 MiB native and 461 MiB merged-index; two were never probed. A budget beats a per-spine opt-out (RocksDB's partitioned filters). | v14 window start: 361–371 MiB native and 527–528 MiB merged-index anonymous memory |
| Memory budget | one budget: the cache about equals the target; 512/512 now, halved only if pressure stays low | cache 128 MiB, then 256 MiB, separate from the target | [2026-11-18](DECISIONS.md#2026-11-18-one-memory-budget-the-cache-about-equals-the-memory-target) | With filters on storage, two layers of memory management have no point. | 512/512 reached `critical`, so it is not halved |
| Base eviction | the base tables' blocks are evicted after each base transaction | — | [2026-11-18](DECISIONS.md#2026-11-18-base-table-blocks-leave-the-cache-after-each-base-transaction) | Report the view; the base cost is amortized, and its side effects on the view are mitigated in both modes. | v15: base and index blocks evicted each other from the one cache |
| Order keys | dbgen as the default | `sequence` (stopped); timestamp IDs | [2026-11-19](DECISIONS.md#2026-11-19-the-sequence-arm-is-stopped-cancelled-rows-are-a-watch-item) | `sequence`'s key space is close to dbgen's, and its run was slowed by cancelled rows at the key range's front ([watch item](../../../docs/design/merged-index/compaction.md#watch-for-cancelled-rows-at-the-front-of-the-key-range)). Timestamp IDs order like a sequence with one writer. | `sequence`: 3 h 37 min against 23 min, and 85 of 86 GB read by the driver's lookups |
| RF1 selection | clustered: TPC-C NURand in sessions of 4; scattered: uniform; only Customers whose key is not a multiple of 3 | Zipf over a permutation | [2026-11-17](DECISIONS.md#2026-11-17-clustered-rf1-draws-tpc-cs-nurand-in-sessions-only-eligible-customers-order) | Independent draws tie locality to popularity; sessions make locality its own parameter. | — |
| RF2 selection | the oldest Orders, the same in both workloads | per-workload rules | [2026-11-04](DECISIONS.md#2026-11-04-rf2-deletes-the-oldest-orders) | An analytical database ages out its oldest history. | — |
| Loading | once, into an image per mode; each run starts a new process from a copy | loading inside each run | [2026-11-17](DECISIONS.md#2026-11-17-load-once-into-an-image-each-refresh-run-is-a-new-process-from-a-copy-of-it) | Loading SF 10 under 1 GiB took 96 min and timed out before any refresh. | — |
| Cold start | inputs evicted; the cache starts empty (`--warm-up` optional, unused) | warm cache from loading | [2026-11-11](DECISIONS.md#2026-11-11-one-set-of-inputs-read-in-place-every-run-starts-cold) | Every run starts the same way from the same inputs. | — |
| Run placement | DBSP's default in both modes | `min_storage_bytes: Some(0)` | [2026-11-09](../../../docs/design/merged-index/decisions.md#2026-11-09-dbsps-default-placement-in-both-modes) | Let memory pressure decide what reaches disk. | — |
| Workers | one | — | root [CLAUDE.md](../../../CLAUDE.md) | Maintenance and loading both use one worker. | — |

### Adding a dimension, an arm, or a version

- **A decision comes first:** an entry in `DECISIONS.md` (Q3) or `decisions.md` (generic), then a row here.
- **A new arm:** a row in Active (or a new arm in a row), its flag in the [handoff's dimension table](LINUX-HANDOFF.md#measurement-dimensions), a dated results section below, and a Synopsis row once measured.
- **A dimension that becomes decided:** move its row to Decided, with the fixed setting stated explicitly, and update its Synopsis status.
- **A new measurement version:** a bullet in the [appendix](#appendix-measurement-versions), `MEASUREMENT_VERSION` in `measure.py` (the tests and `summarize.py` follow), and the version list in [CLAUDE.md](CLAUDE.md). New images are needed only if the image sources changed (`IMAGE_SOURCE_PATHS` in `measure.py`).

## Linux pilots at K = 10 (2026-11-18)

The first SSD pilots, one repetition each, from the SF 10 images of revision `da074ff7e` (measurement version 14).

**Settings:**
- **Host.** Xeon Silver 4114, kernel 6.8, turbo off.
- **Workloads.** `prepare_inputs.py --transaction-rows 10 --seed 1 --pairs 3`: about 12.5 rows per transaction, and 18,041 RF1 and 18,129 RF2 transactions per window. Clustered draws one Customer per transaction.
- **Memory.** cgroup 1 GiB, cache 128 MiB, memory target 512 MiB.
- **Start.** Cold, with no warm-up.

Per-transaction p50 in ms, over every transaction of each phase:

| Pilot | Mode | RF1 base | RF1 IVM | RF2 base | RF2 IVM |
| --- | --- | ---: | ---: | ---: | ---: |
| A-seek clustered | native | 1.11 | 3.77 | 1.20 | 4.63 |
| A-seek clustered | merged-index | 1.44 | 4.51 | 1.94 | 3.07 |
| B-seek clustered | native | 1.06 | 3.59 | 1.16 | 4.65 |
| B-seek clustered | merged-index | 1.62 | 5.55 | 2.26 | 3.61 |
| A-seek scattered | native | 1.03 | 4.30 | 1.13 | 4.44 |
| A-seek scattered | merged-index | 1.37 | 8.06 | 1.93 | 3.14 |
| B-seek scattered | native | 1.11 | 4.51 | 1.18 | 4.56 |
| B-seek scattered | merged-index | 1.33 | 8.82 | 1.96 | 3.27 |

- **Qualification.** Every completed run qualifies: the loaded state (17 to 20 GB) exceeds the limit, the copy was evicted, and the cgroup was verified.
- **Which limit binds: DBSP's, not the kernel's.**
  - **The kernel's limit never bound.** `memory.events` shows `max 0` and `oom 0` in every run. `memory.peak` was 605 to 652 MiB native and 777 to 784 MiB merged-index.
  - **DBSP's target did.** Its pressure was `critical` in every refresh, since the window's peak RSS (521 to 563 MiB native, 689 to 693 MiB merged-index) exceeds the 512 MiB target.
- **`total_ms` is not a latency figure at K = 10.** Besides `base_ms` and `ivm_ms`, it holds:
  - input checks and preparation: 0.9 to 2.4 ms in RF1, under 0.1 ms in RF2;
  - `forward_ms`: about 0.2 ms;
  - cleanup: about 0.1 ms;
  - an unmeasured residual: 3 to 5 ms native, 2 to 3 ms merged-index RF1, 6 to 9 ms merged-index RF2.

  Compare `base_ms` and `ivm_ms` instead. *Corrected on 2026-11-18; the first version called the residual about 4 ms of instrumentation.*
- **Memory at the window's start.** Before any refresh, anonymous memory was 361 to 371 MiB native and 527 to 528 MiB merged-index.
  - **The restored runs' filters.** Most of it is these filters, which stay resident: 305 MiB native and 461 MiB merged-index, from the file trailers.
  - **The merged index's own Bloom filter** is 175 MiB, for 76.5 million keys, and the index never probes it.
  - **Native's first refresh.** Merged-index mode starts at `critical`. Native starts at `low` and reaches `critical` during its first refresh, so in clustered its RF1 IVM there was 2.7 to 2.8 ms against 4.0 to 4.6 ms later. Its pooled RF1 percentiles include that refresh.

  This led to [storage-resident filters](DECISIONS.md#2026-11-18-bloom-filters-are-storage-resident-read-through-the-buffer-cache).
- **Spilling at `critical`.** Every refresh after the first writes 0.9 to 1.4 GB in both modes: at `critical`, DBSP writes every inserted run to a file.
- **No storage read reaches the page cache.** Files use `O_DIRECT`, so every buffer-cache miss reads the SSD. Accordingly:
  - file memory stays below 1 MiB;
  - `pgmajfault` is 0;
  - `/proc/self/io` read bytes equal the backend's.
- **Merged-index RF1's extra time is outside the view circuit's steps.** The profiler's view-circuit CPU is lower in merged-index mode (1.7 to 2.2 ms against 2.8 to 3.4 ms), so the extra `ivm_ms` is in the scan session's collection, which the profiler does not cover. Scattered merged-index RF1 read 42 to 49 storage operations per transaction, against 24 to 28 clustered.
- **The step arms did not finish.** A-step clustered's merged-index run was stopped after 49 minutes ([known limits](LINUX-HANDOFF.md#known-limits)).

Artifacts: `/mnt/ssd/r5-out/pilot-<arm>-<workload>-k10/manifest.json`.

## One budget at 512 MiB, base tables evicted (2026-11-19)

**Settings.** Pilot A-seek clustered, K = 10, version 16 images (revision `727c76c52`), one repetition:
- target 512 MiB, cache 512 MiB ([one budget](DECISIONS.md#2026-11-18-one-memory-budget-the-cache-about-equals-the-memory-target));
- cgroup 1 GiB;
- base-table blocks evicted after each base transaction.

Both runs qualify, and `memory.events max` is 0. Refreshes 2 to 6, per transaction:

| | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index |
| --- | ---: | ---: | ---: | ---: |
| `ivm_ms` p50 / p95 / p99 | 3.88 / 7.00 / 8.93 | 4.31 / 7.24 / 9.23 | 4.46 / 7.84 / 10.04 | 3.38 / 5.67 / 7.23 |
| view circuit CPU (profiler, ms) | 3.05 | 2.05 | 3.13 | 1.97 |
| partner reads | 3.5 seeks, plus 48.0 probes the filters answer | 9.8 index seeks | 11.1 seeks, plus 39.8 filter-answered | 26.7 index seeks |
| view-side device reads | 1.52 | 6.40 | 3.07 | 1.34 |
| view-state writes (`query`, `merged_index`) | 10.6 | 9.4 | 10.3 | 8.9 |

- **Pressure.** `critical` in both modes from refresh 3, once the cache filled. Peak RSS was about 720 MiB. The cache counts in RSS, and the program, the refresh inputs and the in-memory runs add about 200 MiB, so a cache as large as the target reaches `critical` once full.
- **RF2 (deletes).** Merged-index IVM is 24% lower at the median and 28% lower at p99. Its seeks are more numerous but stay in the cache: 1.34 device reads against 3.07.
- **RF1 (inserts).** Merged-index IVM is 11% higher at the median. Each transaction lands on a new customer's group, so its reads are first touches: 6.40 device reads against 1.52. Its view circuit takes less CPU.
- **Against version 15** (cache 256 MiB, pressure `low`): both modes are slower at `critical`, and both write about 10 spilled runs per transaction.
- **Base (amortized).** `base_ms` p50 was 3.4 (RF1) and 8.0 (RF2) native, and 3.8 and 15.5 merged-index. The eviction took 5.5 to 6 ms per transaction, which is in `total_ms` but in neither phase.

**What spills at `critical` pressure** (`circuit/runtime.rs`):
- **An inserted run.** From `high`, `min_insert_storage_bytes` is 0. This covers the base tables, native's traces and its views, and merged-index's `Dlt` run and its views (`V3`; `V12` too from version 27).
- **A merge output.** From `moderate`, `min_merge_storage_bytes` is 0.
- **A run passed between operators within a step.** At `critical`, `min_step_storage_bytes` is 0. The run is built straight into a file, and that file is dropped at the end of the step.

**Why they do not wait in the buffer cache:**
- **The cache holds only blocks of files that exist.** It has no dirty or write-back state, so a run must be written before any of its blocks can be cached. A run not yet written is a heap batch, in RSS, under neither the cache's budget nor its eviction.
- **Spilled runs are cached anyway.** The writer caches every block it writes (`from_raw_with_cache` in `storage/file/writer.rs`). The cost is therefore the write, mostly on the transaction's thread.
- **The alternative.** A write-back design would keep small runs unwritten under the cache's budget and write a run only on eviction, so short-lived runs never reach the disk. DBSP does not do this; the memtable arm tests a form of it ([memtable.md](../../../docs/design/merged-index/memtable.md)).

**Which writes they are** (a `--diagnostics` rerun of the same pilot):
- **Setup.** The cgroup was 2 GiB, because the diagnostics logs are held in memory and a 1 GiB run was OOM-killed. Pressure was `critical` from refresh 3 (native) and refresh 2 (merged-index). Its latencies are not reported.
- **Method.** `spill_kinds.py` classes every file flushed in the window by its `compaction-log.jsonl` record:
  - a merge output;
  - an insert spill;
  - otherwise, a file built during a step. The logs cannot tell an inserted run that was a file from the start from a temporary in-step run.

  The window is all six refreshes: 36,170 transactions.

Per transaction, view-state owners (`query`, `merged_index`):

| | native files | native KiB | merged-index files | merged-index KiB |
| --- | ---: | ---: | ---: | ---: |
| merge outputs | 0.47 | 287.4 | 0.24 | 165.2 |
| insert spills | 1.65 | 3.8 | 3.36 | 7.6 |
| built during a step | 6.59 | 14.0 | 4.20 | 9.3 |
| total | 8.71 | 305.2 | 7.80 | 182.1 |

- **Most writes are tiny files.** Insert spills and step-built files average 2.1 to 2.3 KiB. They are 95% of native's view files and 97% of merged-index's, but only 6% and 9% of the bytes.
- **What a lazy spill could save.** About 8 of native's 9 view writes per transaction, and 7.6 of merged-index's 7.8: 18 and 17 KiB. This counts files, not time.
- **Base (amortized).** 0.23 to 0.24 merge outputs per transaction (about 115 KiB), and almost no spills.
- `spill_kinds.py` counts every owner but the base tables as the view, which gives 165.3 KiB for merged-index merge outputs.

Artifacts: `/mnt/ssd/r5-out/pilot-A-seek-clustered-k10-v16-t512-c512{,-diag}/`.

## Prefix-filter A/B and the uuid order keys (2026-11-20)

**Settings.** Pilot A-seek clustered, K = 10, version 17 (revision `d4010417d`), one repetition per arm. The settings are those of the 512/512 pilot above. There are three image sets:
- `images-v17`: dbgen keys, filter off;
- `images-v17-pf`: dbgen keys, filter on;
- `images-v17-uuid`: uuid keys, filter off.

All six runs qualify. Every merged-index run was `low` in refresh 1 and `critical` from refresh 2, so the merged-index rows compare like with like. Refreshes 2 to 6, per transaction.

**The prefix filter (merged index, dbgen keys):**

| | RF1 off | RF1 on | RF2 off | RF2 on |
| --- | ---: | ---: | ---: | ---: |
| `ivm_ms` p50 / p95 / p99 | 4.56 / 7.42 / 9.14 | 3.98 / 6.61 / 8.36 | 3.36 / 5.76 / 7.20 | 3.06 / 4.82 / 6.11 |
| index per-run seeks | 9.8 | 2.5 | 26.6 | 7.0 |
| runs skipped by the filter (`filtered_prefix_probes`) | 0 | 7.3 | 0 | 21.6 |
| index device reads (`other/merged_index`, the driver's thread) | 6.41 | 5.59 | 1.34 | 1.50 |
| `base_ms` p50 (amortized) | 3.77 | 3.56 | 15.57 | 14.68 |

- **Seeks.** The filter skips three of every four runs a group read used to seek: about 2.4 seeks per touched group instead of 9.3 to 11.6.
- **Latency.** The median falls 13% (RF1) and 9% (RF2), and p99 falls 9% and 15%. Each of refreshes 2 to 6 is lower, by 5 to 15%.
- **Device reads.** Down 13% in RF1 (0.82 per transaction, for 7.3 skipped runs), and up 0.16 in RF2. So about nine in ten skipped seeks were cache hits, and the saving is mostly CPU.
  - **Inferred, not counted:** the skipped runs are mostly small recent ones, written through the cache, while the bottom runs that take the cold reads are rarely skipped.
  - **RF2's rise** may be cold loads of stored filter partitions, which the report does not count.
  - **The worker's reads** were unchanged.
- **Size.** The index's files were 3.05 GB at the end, against 3.23 GB: the dropped whole-key filter, less the prefix filters.
- **Noise.** Merged-index at versions 16 and 17, same code path, differs by at most 6% at the median. Native varied far more between identical configurations, so its rows are not reported:
  - its onset of `critical` moved between refresh 2 and refresh 5;
  - its median ranged from 1.7 to 4.5 ms.

**uuid order keys (filter off), against dbgen.** Native's dbgen run is from version 16, which went `critical` from refresh 2 as the uuid run did; merged-index's is from version 17 off.

| | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index |
| --- | ---: | ---: | ---: | ---: |
| `ivm_ms` p50 / p99, dbgen | 3.88 / 8.93 | 4.56 / 9.14 | 4.46 / 10.04 | 3.36 / 7.20 |
| `ivm_ms` p50 / p99, uuid | 5.76 / 14.10 | 4.15 / 8.10 | 9.28 / 19.86 | 3.49 / 6.53 |
| worker-thread device reads, dbgen | 11.5 | 10.0 | 33.5 | 58.9 |
| worker-thread device reads, uuid | 61.1 | 50.2 | 62.0 | 85.0 |
| `base_ms` p50, dbgen / uuid (amortized) | 3.39 / 13.86 | 3.77 / 11.92 | 7.96 / 11.44 | 15.57 / 20.20 |

- **Random keys slow native's view, whose traces are keyed by order.** Its median rises 48% (RF1) and 108% (RF2). The merged index, clustered by customer, keeps its view latency: with uuid keys its median is 28% and 62% below native's.
- **Base pays in both modes.** Each transaction's orders land in scattered base blocks, which are evicted after every base transaction, so the worker reads 50 to 85 blocks per transaction. The worker-thread reads cover both circuits; the index's own reads on the driver's thread are not in this table.
- **No cancelled-row stretch.** The driver's reads grow from refresh to refresh as with dbgen (RF1 64 to 126 per transaction, against 49 to 90), with no run-away like `sequence`'s, so uuid needs no compaction fix.

Artifacts: `/mnt/ssd/r5-out/pilot-A-seek-clustered-k10-v17-t512-c512{,-pf,-uuid}/manifest.json`.

## Memtable at 512 MiB (2026-11-20)

**Settings.** Measurement version 18, revision `2275c7446`, images `images-v18-pf`. The pilot is A-seek clustered, K = 10, dbgen keys, prefix filters on, target 512 MiB, cgroup 1 GiB, one repetition per arm. The arms, from the [decision](DECISIONS.md#2026-11-20-the-memtable-arm-splits-one-512-mib-budget-448-mib-cache-64-mib-memtable):
- **c512:** 512 MiB cache with the memtable off;
- **c448:** 448 MiB cache with the memtable off (the control for the smaller cache);
- **m64:** 448 MiB cache with `--memtable-mib 64`.

Each timed run was followed by a `--diagnostics` rerun in 2 GiB, used only for writes by kind. All twelve runs completed. Figures are over refreshes 2 to 6 (30,145 transactions), per transaction.

**Pressure differs by arm, so read the native rows with care.**
- **Merged index:** `low` in refresh 1 and `critical` from refresh 2 in all three arms, so its rows compare like with like.
- **Native, c512 and c448:** `critical` from refresh 4.
- **Native, m64:** `low` in every refresh, and its window peak RSS was 404 MiB, against 622 (c448) and 689 (c512).

**The view circuit (`ivm_ms`, ms):**

| | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index |
| --- | ---: | ---: | ---: | ---: |
| p50 / p95 / p99, c512 | 3.04 / 5.49 / 6.74 | 4.18 / 6.93 / 8.60 | 1.78 / 5.85 / 7.07 | 3.19 / 5.25 / 6.77 |
| p50 / p95 / p99, c448 | 3.00 / 6.34 / 8.10 | 3.91 / 6.57 / 8.19 | 1.60 / 6.58 / 8.31 | 3.16 / 5.17 / 6.58 |
| p50 / p95 / p99, m64 | 1.71 / 1.98 / 2.07 | 3.83 / 4.75 / 5.28 | 1.87 / 2.37 / 2.91 | 3.18 / 4.23 / 4.78 |
| worker-thread device reads, c448 → m64 | 10.7 → 10.0 | 10.0 → 10.0 | 24.8 → 19.7 | 58.6 → 36.7 |
| index per-run seeks, c448 → m64 | | 2.5 → 3.5 | | 7.0 → 8.4 |
| runs skipped by the prefix filter, c448 → m64 | | 7.4 → 1.1 | | 21.7 → 2.9 |
| index device reads (`other/merged_index`), c448 → m64 | | 5.86 → 4.58 | | 1.51 → 1.34 |
| `base_ms` p50, c448 → m64 (amortized) | 3.22 → 3.14 | 3.38 → 3.89 | 6.11 → 5.62 | 15.20 → 11.07 |

- **The smaller cache alone changes little.** From c512 to c448 the medians move by at most 10% and the p99s by at most 20%, both native's.
- **The memtable cuts the tail.**
  - Merged index: p95 falls 28% (RF1) and 18% (RF2), and p99 36% and 27%. The medians move by 2% or less.
  - Native: p95 falls 69% and 64%. Its RF1 median falls 43%, while its RF2 median rises 17%. Native also stayed at `low` pressure, so this row mixes the memtable's effect with a different pressure regime.
- **Total view time,** refreshes 2 to 6: native 83 s (c448) against 55 s (m64), merged-index 113 s against 104 s.
- **Fewer runs.**
  - The index spine ended with 4 runs, against 8 (c448) and 11 (c512).
  - Native's spines ended with 2 to 11 runs each, against 2 to 17.
  - So a group read probes fewer runs: seeks plus skipped runs fall from 9.9 to 4.6 (RF1) and from 28.7 to 11.3 (RF2). The filter has fewer runs to skip, so the seeks per transaction rise slightly.
- **Compaction nearly stops.** Completed merges in refreshes 2 to 6 fell from 25,501 to 1 (native) and from 17,076 to 0 (merged index). The merger threads' real time fell from 424 s to 3 s and from 582 s to 0.

**Writes by kind** (`spill_kinds.py`, diagnostics reruns, KiB per transaction over the window's 36,170 transactions):

| | native c448 | native m64 | merged-index c448 | merged-index m64 |
| --- | ---: | ---: | ---: | ---: |
| view background compaction | 266.7 | 1.0 | 176.9 | 0 |
| view step-built | 13.5 | 12.3 | 9.2 | 9.1 |
| view insert spill | 3.6 | 3.4 | 7.6 | 7.5 |
| view memtable flush | — | 1.4 | — | 1.0 |
| base background compaction | 110.3 | 0 | 114.3 | 0 |
| base memtable flush | — | 0.6 | — | 0.5 |
| **total** | **394.1** | **18.7** | **308.0** | **18.1** |

- Background compaction was 95 to 96% of c448's writes in both modes, and the memtable removes almost all of it.
- **Not removed:** step-built files and insert spills, about 4 to 7 files per transaction of about 2 KiB each, as [memtable.md](../../../docs/design/merged-index/memtable.md#the-arm-and-its-limits) expected.
  - These are the runs the memtable does not hold: runs passed between operators within a step, and deltas inserted into accumulator spines. An integral spine's insert goes into the memtable at any pressure (`Spine::insert`).
  - Only pressure writes them: step runs at `critical`, accumulator inserts from `high`.
- **Caveat on the native m64 column.** It shows 12.3 KiB of step-built files per transaction, and step runs become files only at `critical`. Its diagnostics rerun (2 GiB, logs held in memory) was therefore probably at `critical`, unlike the timed m64 run, which stayed `low`. The rerun's pressure is not in this table, and its manifest is gone.
- c512's diagnostics differ from c448's by under 1%.

**The memtable itself** (timed runs):
- **Flushes.** All of them came in refresh 4, when the budget was reached: 6 seals in native and 4 in the merged index. Each flushed file is 10 to 18 MiB. The diagnostics reruns give a mean seal time of 218 to 236 ms (native) and 207 to 640 ms (merged index, the 640 ms being the view side). The largest view transaction in refresh 4 was 10.4 ms (native) and 30.1 ms (merged index), so no seal shows up whole in a transaction's latency. The report does not say which thread sealed.
- **Bytes held** at refresh ends: 17 to 50 MiB (native) and 19 to 57 MiB (merged index), refilling after the flush.
  - Each figure is runtime-wide, summed over every integral spine of both circuits.
  - Native has eight such spines: three base tables, four join traces and `V`.
  - The merged index has five: three base tables, the index and `V`. `J` is a stream, not a trace.
  - The figures measure what was inserted since the last seal, not the size of any table. The per-spine split (`memtable_bytes_at_end` in `run_counts`) was not tabulated.
- **Copies while a snapshot was held:** 69,000 to 130,000 node copies per refresh, taking 1.0 to 2.2 s. That is 0.16 to 0.37 ms per transaction. The report does not split this time between the base and view phases.
- **RSS.** The window peak RSS, c448 → m64, went from 660 to 699 MiB in the merged index (+39 MiB, against a memtable of up to 57 MiB) and from 622 to 404 MiB in native. The native drop is measured, but its cause is not; native also never left `low` pressure.

**Reading the native m64 row (hypotheses, not results).**
- **A write effect.** Native m64's worker-thread device reads barely moved (10.7 → 10.0 RF1), so its gain is not from reading less. It is not an in-memory workload: the state is 17 to 20 GB of restored file runs.
- **A loop the memtable may break.**
  - In c448, compaction wrote about 377 KiB per transaction, and every written block enters the buffer cache (`from_raw_with_cache`).
  - A full cache pushes RSS past 95% of the target. `critical` then writes each transaction's step and accumulator runs as files on the worker, and those files feed more compaction.
  - With compaction gone, native's cache fills only from reads. If its read working set fits, RSS stays below `critical`.

  Untested: the report records cache occupancy only at the window's end.
- **Why the merged index stays `critical` (candidates).** Its first-touch group reads fill the cache faster, since index blocks are never evicted with the base tables'; or its heap outside the spines is larger.
- **Refresh order.** Refreshes alternate RF1 and RF2, starting with RF1. The merged index's one `low` refresh is refresh 1, which the tables leave out, so its published RF1 is all at `critical`.
- **Tests:**
  - per-refresh cache occupancy and memtable bytes;
  - native m64 with scattered RF1 or uuid keys, where a larger working set should bring `critical` back.

**Base (amortized).** The merged index's RF2 base median fell 27% (15.20 → 11.07 ms) and its total base time from 330 s to 254 s. Native's base changed by under 10%. Base eviction took 24 to 35 s per refresh in the merged index in both arms. In native it took 4 to 10 s with m64, against 7 to 31 s with c448.

**Limits.**
- This is one repetition at K = 10, clustered, dbgen keys.
- The budget was reached once, so only one round of seals was measured.
- Native's m64 run is at a different pressure level from its controls.

Artifacts: `/mnt/ssd/r5-out/pilot-A-seek-clustered-k10-v18-pf-t512-c{512,448,448-m64}{,-diag}/manifest.json`.

## Memory model: stock against budgets, and the memtable's steady state (2026-12-04)

**Settings.**
- **Host and code.** The second Linux host (Xeon Silver 4114, kernel 6.8, governor `performance`, turbo off; Intel SSDSC2BB48 SSD). Measurement version 23 on the narrow payload, revision `13b7efaf7` (images) and `03dc625f7` (runs); the two differ only in docs and arms files. Images `images-v23`.
- **Pilot.** A-seek clustered, K = 10, dbgen keys, prefix filter on, target 512 MiB, cgroup 1 GiB, one repetition per arm. Three refresh pairs (30,145 transactions in refreshes 2 to 6), and six pairs (66,269 in refreshes 2 to 12) for the longer window.
- **Arms** ([decision](DECISIONS.md#2026-12-03-the-memory-arms-are-stock-and-budgets-the-memtables-steady-state-is-measured-first)):
  - **stock:** `--memory-model rss`, cache 512 MiB, memtable off;
  - **budgets-mN:** `--memory-model budgets`, cache 512 − N MiB plus an N MiB memtable, compaction pool of 2 jobs; N = 16, 32 and 64.
- Each timed run was followed by a `--diagnostics` rerun, used only for writes by kind. The 3-pair reruns ran in 2 GiB. Both 6-pair reruns were killed by the cgroup's OOM killer in 2 GiB (native, at refresh 7 under stock and refresh 12 under budgets, the diagnostics logs being held in memory) and were rerun in 4 GiB, where they peaked at 2.4 to 3.6 GiB.
- Every timed and diagnostics run passed `report_problems` and qualified. No timed run was killed; stock's 6-pair timed runs reached `memory.max` 7 (merged index) and 8 (native) times, and stock's 3-pair diagnostics reruns 1,521 and 1,856 times.

**The view circuit (`ivm_ms` per transaction, ms, p50 / p95 / p99), refreshes 2 and later:**

| Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index |
| --- | --- | --- | --- | --- |
| stock | 3.07 / 5.73 / 7.21 | 3.73 / 6.23 / 7.77 | 3.60 / 6.26 / 7.86 | 2.99 / 4.68 / 5.81 |
| budgets-m16 | 1.72 / 1.99 / 2.07 | 1.78 / 2.51 / 2.76 | 1.85 / 2.26 / 2.66 | 1.44 / 2.32 / 2.72 |
| budgets-m32 | 1.62 / 1.94 / 2.08 | 2.19 / 2.91 / 3.20 | 1.69 / 2.25 / 2.76 | 1.83 / 2.70 / 3.06 |
| budgets-m64 | 1.57 / 1.90 / 2.06 | 2.18 / 2.89 / 3.30 | 1.65 / 2.22 / 2.72 | 1.83 / 2.72 / 3.08 |
| stock, 6 pairs | 3.62 / 6.02 / 7.81 | 3.77 / 6.24 / 7.90 | 3.97 / 6.60 / 8.33 | 3.06 / 4.69 / 5.75 |
| budgets-m64, 6 pairs | 1.60 / 1.95 / 2.09 | 1.91 / 2.57 / 3.06 | 1.73 / 2.22 / 2.65 | 1.44 / 2.37 / 2.86 |

| Arm | worker device reads, native RF1 / RF2 | worker device reads, merged-index RF1 / RF2 | index per-run seeks RF1 / RF2 | runs skipped by the filter RF1 / RF2 | index device reads RF1 / RF2 |
| --- | --- | --- | --- | --- | --- |
| stock | 10.7 / 25.8 | 10.0 / 58.6 | 2.5 / 7.0 | 7.4 / 21.7 | 5.60 / 1.50 |
| budgets-m16 | 10.0 / 27.0 | 10.0 / 52.4 | 3.5 / 8.4 | 4.5 / 11.0 | 3.52 / 1.28 |
| budgets-m32 | 10.0 / 20.9 | 10.0 / 42.8 | 3.5 / 8.4 | 2.0 / 4.0 | 3.54 / 1.28 |
| budgets-m64 | 10.0 / 19.7 | 10.0 / 36.7 | 3.5 / 8.4 | 1.1 / 2.9 | 3.58 / 1.28 |
| stock, 6 pairs | 11.2 / 28.9 | 10.0 / 61.0 | 2.6 / 6.4 | 8.2 / 22.3 | 5.68 / 1.52 |
| budgets-m64, 6 pairs | 10.0 / 20.2 | 10.0 / 39.8 | 3.5 / 8.5 | 1.6 / 4.2 | 3.66 / 1.30 |

- **Budgets cuts the view's median by 39 to 54%, its p95 by 42 to 67% and its p99 by 47 to 71%** in both modes and at every memtable size (3 pairs). Over refreshes 2 to 6 the view took 94 s (native) and 107 s (merged index) under stock, and 49 to 60 s under budgets.
- **Under stock, native's latency is a pressure step.** In refreshes 1 to 3 (`low` pressure) its p50 was 1.5 to 1.7 ms (3 pairs) and 1.1 to 1.2 ms (6 pairs); from refresh 4 (`critical`) it was 3.5 to 4.3 ms and stayed there to refresh 12. The merged index was `critical` from refresh 2 under stock.
- **Under budgets the merged index is slower than native in RF1** (p50 1.78 to 2.19 against 1.57 to 1.72 ms) and, except with m16, in RF2 as well, at 3 pairs. With 6 pairs its RF2 p50 is the lower (1.44 against 1.73).
- **The memtable's copies while a snapshot is held** cost 0.19 to 0.26 ms per transaction (summed `memtable_copy_ms` over the window's transactions); the report does not split them between base and view.
- **The largest single view transaction** was 15.2 / 19.6 ms (native / merged index) under stock and 4.5 to 11.7 ms under budgets (3 pairs); 26.9 / 30.3 ms and 18.9 / 16.5 ms with 6 pairs.

**Steady state (per refresh).** The 6-pair budgets-m64 run, and the sweep's 3-pair runs:

| Arm, mode | Memtable seals by refresh | Runs at refresh ends (all spines) | Completed merges in the window | `ivm_ms` p50 across refreshes 2 to last |
| --- | --- | --- | --- | --- |
| m16, native | 6, 1, 6, 7, 6, 5 | 38 → 49 | 2 | 1.70–1.89 |
| m16, merged-index | 4, 2, 4, 8, 4, 4 | 19 → 41 | 0 | 1.40–1.80 |
| m32, native | every RF2: 6 each | 32–38 | 5 | 1.41–1.83 |
| m32, merged-index | every RF2: 4 each | 15 → 21 | 3 | 1.80–2.43 |
| m64, native, 6 pairs | refresh 4: 6, 8: 2, 11: 6 | 32–38 | 4 | 1.38–1.87 |
| m64, merged-index, 6 pairs | refresh 4: 4, 7: 4, 11: 4 | 15 → 21 | 4 | 1.40–1.94 |
| stock, native, 6 pairs | — | 65–99 | 56,494 | 3.49–4.34 from refresh 4 |
| stock, merged-index, 6 pairs | — | 43–59 | 37,647 | 2.93–3.83 |

- **m64 reaches a steady cycle within 6 pairs.** It sealed three times (refreshes 4, 7 or 8, and 11), every 3 to 4 refreshes; the memtable held 3 to 61 MiB at refresh ends, and native's peak RSS settled at 328 to 339 MiB from refresh 4. Latency did not move across the seals, and runs stayed between 15 and 38 per arm.
- **m32 seals on every RF2** and keeps its runs flat over 3 pairs.
- **m16 seals in almost every refresh, and its runs grow:** the merged index's spines went from 19 to 41 runs in 6 refreshes with no completed merge, and its RF2 base p50 from 11.6 to 15.9 ms. Its merged-index RF2 view p50 (1.40 to 1.47 ms) was the lowest of the 3-pair sweep, and equal to m64's over 6 pairs. Whether compaction catches up later is not measured: m16 ran only 3 pairs.
- **Background compaction stays almost off under budgets** at every size: 0 to 5 completed merges, against 25,685 and 17,094 under stock in 3 pairs.
- **Pressure.** Under budgets, native was `low` in every refresh; the merged index was `critical` from refresh 2 with window peak RSS 674 to 733 MiB, against 224 to 339 MiB for native. At the window's end, the buffer cache held 446 to 494 MiB in the merged index and 69 to 83 MiB in native; under stock both held 509 to 510 MiB. Under budgets the level drives nothing: `effective_memory_pressure` reads `Low`, and the insert, step, merge and seal destinations follow the model, not pressure (`pick_insert_destination`, `min_step_storage_bytes`, `min_merge_storage_bytes`). The report gives the raw level, so the merged index's `critical` only says its RSS exceeds 95% of the target; it wrote no step-built or insert-spill files, as native at `low` did not.

**Writes by kind** (`spill_kinds.py`, diagnostics reruns, KiB per transaction over the window's 36,170 transactions, 3 pairs):

| | stock native | m16 native | m32 native | m64 native | stock merged-index | m16 merged-index | m32 merged-index | m64 merged-index |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| view background compaction | 267.2 | 2.7 | 20.9 | 0 | 177.5 | 0 | 4.1 | 0 |
| view step-built | 13.3 | 0 | 0 | 0 | 9.2 | 0 | 0 | 0 |
| view insert spill | 3.6 | 0 | 0 | 0 | 7.6 | 0 | 0 | 0 |
| view memtable flush | — | 2.0 | 2.1 | 1.4 | — | 1.8 | 1.5 | 1.0 |
| base background compaction | 109.6 | 0 | 0.8 | 0 | 114.7 | 0 | 0.7 | 0 |
| base insert spill | 0.0 | 0 | 0 | 0 | 0.0 | 0 | 0 | 0 |
| base memtable flush | — | 0.8 | 0.9 | 0.6 | — | 0.9 | 0.8 | 0.5 |
| **total** | **393.7** | **5.5** | **24.7** | **2.0** | **309.0** | **2.7** | **7.1** | **1.5** |
| files in the window | 308,750 | 32 | 23 | 6 | 289,481 | 28 | 15 | 4 |

- **Budgets writes 0.5 to 6% of stock's bytes and almost no files.** Unlike `rss` with the memtable in v18, no step-built or insert-spill files remain: those come only at `critical` under `rss`, and native under budgets stayed `low`. The merged index wrote none either, though its pressure level read `critical`.
- **Seals** took 48 to 260 ms (base) and 55 to 651 ms (view) on average, longer with a larger memtable (m64: 190 to 260 ms base, 206 to 651 ms view, the longest being the merged index's view). The largest view transaction (above) is well below a seal, so no seal appears whole in one transaction's latency; the report does not say which thread sealed.
- **6 pairs** (72,294 transactions; reruns in 4 GiB): stock wrote 434.3 KiB per transaction in native (701,610 files) and 333.4 in the merged index (639,696 files), much as with 3 pairs. budgets-m64 wrote 15.7 and 13.7 KiB (21 and 16 files): compaction resumed a little in the longer window (11.5 and 10.7 KiB of view compaction, in files of 200 to 260 MiB), and the memtable flushes stayed at 2.9 and 2.3 KiB. That is 3.6 to 4.1% of stock's bytes.

**Base (amortized),** `base_ms` p50, RF1 / RF2:

| Arm | native | merged-index |
| --- | --- | --- |
| stock | 3.06 / 6.16 | 3.27 / 14.24 |
| budgets-m16 | 3.06 / 7.45 | 3.10 / 13.26 |
| budgets-m32 | 2.98 / 5.58 | 3.23 / 12.44 |
| budgets-m64 | 2.92 / 5.43 | 3.22 / 10.51 |
| stock, 6 pairs | 2.84 / 6.22 | 3.25 / 14.37 |
| budgets-m64, 6 pairs | 3.01 / 5.61 | 3.21 / 11.36 |

Total base time over refreshes 2 to 6: native 159 s (stock) against 136 to 173 s (budgets); merged index 304 s against 233 to 283 s, the larger memtable the lower.

**Limits.**
- One repetition, K = 10, clustered, dbgen keys, on the narrow payload (version 23). Versions 24 and 25 widen COL and then Q3's base tables, so a later matrix needs new images.
- m16 and m32 ran 3 pairs only; only m64 and stock ran 6.
- The merged index's higher RSS and fuller cache under budgets are explained in [the K = 10 cross](#memory-model-the-k--10-cross-2026-12-05) (base eviction leaves the index cached). Its `critical` level is RSS only and changes no placement (above).

Artifacts: `/mnt/ssd/r5-out/pilot-A-seek-clustered-k10-v23-{t512-c512,t512-c496-m16-budgets,t512-c480-m32-budgets,t512-c448-m64-budgets,p6-t512-c512,p6-t512-c448-m64-budgets}{,-diag}/manifest.json`; the 6-pair diagnostics in `-diag4g` (the `-diag` ones are the OOM-killed attempts).

## Memory model: the K = 10 cross (2026-12-05)

**Settings.**
- **The cross** ([decided 2026-12-04](DECISIONS.md#2026-12-04-the-memtable-is-64-mib-the-matrix-runs-the-full-k--10-cross-first)): stock and budgets-m64 × {dbgen, uuid order keys} × {clustered, scattered}, 8 combinations, all run. Clustered dbgen is the pilot [above](#memory-model-stock-against-budgets-and-the-memtables-steady-state-2026-12-04); the other 6 ran on 2026-12-04 and 2026-12-05.
- **Host and code** as above: version 23, runs from `03dc625f7`, images `images-v23` (dbgen) and `images-v23-uuid`, reused under the [image-reuse rule](../../../docs/design/merged-index/decisions.md#2026-12-04-reuse-images-when-a-new-versions-change-is-orthogonal-or-adjacent-to-the-test). A-seek, K = 10, 3 refresh pairs, target 512 MiB, cgroup 1 GiB, one repetition. Arm files `linux/arms/memory-model-2026-12-03.txt` (dbgen) and `linux/arms/k10-cross-uuid-2026-12-04.txt` (uuid).
- **Checks.** All 24 runs (12 timed, 12 `--diagnostics` reruns in 2 GiB) completed, qualified and passed `report_problems` with no errors. No timed run reached `memory.max`; no run was OOM-killed. Stock's diagnostics reruns reached `memory.max` 1,056 to 1,758 times.

**Summary: which mode wins each combination.** A cell names the mode with the lower p50, then how far below the other mode's p50 it is. "Level" means within 5%. The view columns come from the `ivm_ms` table below, and the base column from the `base_ms` table at the end of this section.

| Keys, layout | Arm | View RF1 | View RF2 | View verdict | Base (amortized) RF1 / RF2 |
| --- | --- | --- | --- | --- | --- |
| dbgen, clustered | stock | native, 18% | merged-index, 17% | split | native 6% / native 57% |
| dbgen, clustered | budgets-m64 | native, 28% | native, 10% | **native** | native 9% / native 48% |
| dbgen, scattered | stock | native, 46% | level (p99: merged-index, 7%) | **native** | native 22% / native 64% |
| dbgen, scattered | budgets-m64 | native, 50% | level (p99: native, 25%) | **native** | native 16% / native 49% |
| uuid, clustered | stock | merged-index, 24% | merged-index, 60% | **merged-index** | level / native 51% |
| uuid, clustered | budgets-m64 | native, 32% | merged-index, 57% | split | native 7% / native 55% |
| uuid, scattered | stock | level (p99: merged-index, 7%) | merged-index, 57% | **merged-index** | merged-index 19% / native 58% |
| uuid, scattered | budgets-m64 | native, 52% | merged-index, 50% | split | level / native 54% |

- **With dbgen keys, native wins the view.** The merged index wins only stock clustered RF2, by 17%. Scattered layout costs it RF1 most, where it is about twice native's time.
- **With uuid keys, the merged index wins RF2 everywhere, by 50 to 60%.** RF1 depends on the memory model. Under stock the merged index wins or ties it. Under budgets native wins it by 32% (clustered) and 52% (scattered).
- **Under budgets, no combination is a clean merged-index win.** Budgets has the lower latency in all 16 cells. Under it, uuid keys split the two refreshes, and dbgen keys go to native.
- **Native wins the base in every combination but one cell.** The exception is stock uuid scattered RF1, where the merged index's base is 19% lower. The merged index's base RF2 is about twice native's throughout, since index upkeep is base work.
- These verdicts rest on one repetition at K = 10 on version 23 images (see **Limits** below).

**The view circuit (`ivm_ms` per transaction, ms, p50 / p95 / p99), refreshes 2 and later:**

| Keys, layout | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index |
| --- | --- | --- | --- | --- | --- |
| dbgen, clustered | stock | 3.07 / 5.73 / 7.21 | 3.73 / 6.23 / 7.77 | 3.60 / 6.26 / 7.86 | 2.99 / 4.68 / 5.81 |
| dbgen, clustered | budgets-m64 | 1.57 / 1.90 / 2.06 | 2.18 / 2.89 / 3.30 | 1.65 / 2.22 / 2.72 | 1.83 / 2.72 / 3.08 |
| dbgen, scattered | stock | 3.10 / 5.78 / 6.98 | 5.76 / 9.29 / 11.78 | 3.49 / 6.19 / 7.67 | 3.40 / 5.82 / 7.12 |
| dbgen, scattered | budgets-m64 | 1.81 / 2.12 / 2.22 | 3.62 / 5.46 / 6.41 | 1.85 / 2.23 / 2.48 | 1.86 / 2.69 / 3.29 |
| uuid, clustered | stock | 5.10 / 9.19 / 11.73 | 3.86 / 6.32 / 8.33 | 8.23 / 13.21 / 16.50 | 3.27 / 4.98 / 6.03 |
| uuid, clustered | budgets-m64 | 1.34 / 1.81 / 2.21 | 1.96 / 2.75 / 3.35 | 3.89 / 5.83 / 7.06 | 1.68 / 2.81 / 3.47 |
| uuid, scattered | stock | 5.43 / 9.40 / 12.16 | 5.40 / 8.72 / 11.33 | 7.83 / 12.50 / 15.49 | 3.36 / 5.30 / 6.52 |
| uuid, scattered | budgets-m64 | 1.82 / 2.22 / 2.69 | 3.76 / 5.67 / 6.75 | 4.10 / 5.99 / 7.44 | 2.03 / 3.13 / 3.81 |

| Keys, layout | Arm | worker device reads, native RF1 / RF2 | worker device reads, merged-index RF1 / RF2 | index per-run seeks RF1 / RF2 | runs skipped by the filter RF1 / RF2 | index device reads RF1 / RF2 |
| --- | --- | --- | --- | --- | --- | --- |
| dbgen, clustered | stock | 10.7 / 25.8 | 10.0 / 58.6 | 2.5 / 7.0 | 7.4 / 21.7 | 5.60 / 1.50 |
| dbgen, clustered | budgets-m64 | 10.0 / 19.7 | 10.0 / 36.7 | 3.5 / 8.4 | 1.1 / 2.9 | 3.58 / 1.28 |
| dbgen, scattered | stock | 11.2 / 25.5 | 10.0 / 64.7 | 5.9 / 6.0 | 21.8 / 21.8 | 12.19 / 1.51 |
| dbgen, scattered | budgets-m64 | 10.0 / 19.7 | 10.0 / 36.7 | 8.3 / 8.4 | 2.9 / 2.8 | 8.53 / 1.28 |
| uuid, clustered | stock | 61.2 / 61.8 | 50.2 / 84.6 | 2.9 / 7.7 | 7.3 / 22.7 | 6.06 / 2.32 |
| uuid, clustered | budgets-m64 | 15.0 / 31.6 | 14.8 / 49.0 | 3.8 / 9.4 | 1.7 / 4.3 | 3.93 / 2.01 |
| uuid, scattered | stock | 62.5 / 61.2 | 41.7 / 101.2 | 6.7 / 7.0 | 23.1 / 22.3 | 13.03 / 2.32 |
| uuid, scattered | budgets-m64 | 15.0 / 31.6 | 14.8 / 49.0 | 9.1 / 9.5 | 4.6 / 4.2 | 9.31 / 2.00 |

- **Budgets lowers the view's latency in all 16 cells (4 key and layout combinations × 2 modes × RF1 and RF2).** p50 falls 30 to 74%, p95 35 to 80% and p99 40 to 81%. The largest cut is uuid native RF1 (5.10 → 1.34 ms, clustered).
- **Uuid keys still hurt native in RF2 under budgets, but no longer in RF1.**
  - RF2 p50: 1.65 → 3.89 ms (clustered) and 1.85 → 4.10 (scattered). That is 2.1 to 2.4×, close to the 2.2 to 2.3× under stock (3.60 → 8.23, 3.49 → 7.83).
  - RF1 p50: 1.57 → 1.34 (clustered) and 1.81 → 1.82 (scattered). Under stock it rose 1.7× (3.07 → 5.10, 3.10 → 5.43).
  - Native's RF2 worker device reads rise from 19.7 to 31.6 per transaction.
  - The per-refresh p50 is steady: RF2 at 3.64 to 4.48 ms and RF1 at 1.30 to 1.87 ms after refresh 1.
- **The merged index barely notices uuid keys.** Under budgets its p50 is 1.96 / 1.68 ms (RF1 / RF2, clustered) against 2.18 / 1.83 with dbgen, and 3.76 / 2.03 against 3.62 / 1.86 scattered.
- **With uuid keys, the merged index wins RF2 in both arms; native wins RF1 under budgets only.**
  - RF2 under budgets: 1.68 against 3.89 ms clustered, 2.03 against 4.10 scattered.
  - RF1 under budgets: native 1.34 against 1.96 clustered, 1.82 against 3.76 scattered.
  - Under stock, uuid clustered: merged-index 3.86 / 3.27 against native 5.10 / 8.23. Uuid scattered: RF1 is level (5.40 against 5.43), and the merged index wins RF2 (3.36 against 7.83).
- **Scattered slows the merged index's RF1, in both arms and both key kinds.**
  - p50, clustered → scattered: 3.73 → 5.76 (stock dbgen), 2.18 → 3.62 (budgets dbgen), 3.86 → 5.40 (stock uuid), 1.96 → 3.76 (budgets uuid).
  - Its RF1 index device reads double: 5.60 → 12.19, 3.58 → 8.53, 6.06 → 13.03 and 3.93 → 9.31 per transaction. Its RF2 and native barely change.
  - Which index reads grow, and why, is not isolated.

**Memory, per refresh.** The buffer cache's occupancy and RSS after each refresh:

| Keys, layout | Arm, mode | Cache (MiB) by refresh | Window peak / end RSS (MiB) | Pressure |
| --- | --- | --- | --- | --- |
| dbgen, both | budgets, native | 53 → 69 | 300 / 258 | `low` throughout |
| dbgen, both | budgets, merged-index | full (444–446 of 448) from refresh 1 | 692–694 / 680–685 | `critical` |
| uuid, both | budgets, native | 99–111, then full from refresh 2 | 661–662 / 617–618 | `critical` |
| uuid, both | budgets, merged-index | 252–444, then full from refresh 2 | 677–684 / 663–683 | `critical` |
| dbgen, both | stock, native | 53 → 143 → 200, full from refresh 4 | 700 / 691–700 | `low` to refresh 3, then `critical` |
| uuid, both | stock, native | 99, full from refresh 2 | 688–691 / 672–680 | `critical` |
| all | stock, merged-index | full from refresh 1 or 2 | 718–736 / 704–729 | `critical` |

**Why the cache fills** (checked against the code and these manifests):
1. **Base eviction removes the base tables' blocks after every base transaction.** It removed 1.8 to 2.6 GB per refresh in both modes. Most of each refresh's device reads, about 2 GB in 300,000 to 490,000 reads, are the base circuit's, and they leave the cache again (`Pipeline::evict_base_blocks`, version 16).
2. **The merged index is not a base table, so it stays cached.** It holds all of COL. Q3 reads it at about 3.5 to 9 device reads per RF1 transaction, roughly 21,000 to 56,000 blocks per refresh, and so fills 448 MiB in refresh 1.
3. **Merged-index blocks are cached expanded.** A prefix-truncated or elided block enters the cache decoded, and the cache charges the decoded size (`DataBlock`'s `CacheEntry::cost`). Over the dbgen scattered window the driver expanded 500 MB of encoded blocks into 1.46 GB, about 2.9×.
4. **Native's view state fits in 69 MiB with dbgen keys.** With uuid keys, its RF2 reads scatter over the view's traces (worker device reads 19.7 → 31.6), and its cache fills at refresh 2.
5. **Under budgets nothing else fills the cache.** Merges and seals run with `CacheFill::NoFill`, and at most one merge ran. Under stock, merges fill it. That is how stock native's cache grew to full at refresh 4 with dbgen keys, exactly when its pressure stepped from `low` to `critical` and its p50 from about 1.5 to 4 ms.
6. **RSS outside the cache and memtable is about 140 to 190 MiB in every arm.** The 512 MiB target covers only the cache and the memtable, so any arm with a full cache reads `critical`; under budgets that level drives nothing.

**Eviction cost grows with occupancy.** `BufferCache::evict_files` scans the whole cache (`remove_if`) once per base transaction. Per refresh it took:
- budgets: 3.2 to 4.4 s for dbgen native, 13 to 22 s for the merged index and 20 to 26 s for uuid native;
- stock: up to 36 to 40 s.

This time is in neither `base_ms` nor `ivm_ms`; it only lengthens the window.

**Writes by kind** (`spill_kinds.py`, diagnostics reruns, KiB per transaction over the window's 36,170 transactions):

| Keys, layout | stock native | budgets native | stock merged-index | budgets merged-index |
| --- | ---: | ---: | ---: | ---: |
| dbgen, clustered (above) | 393.7 | 2.0 | 309.0 | 1.5 |
| dbgen, scattered | 396.6 | 2.0 | 338.1 | 1.5 |
| uuid, clustered | 410.8 | 1.9 | 317.1 | 4.0 |
| uuid, scattered | 413.6 | 2.0 | 344.2 | 4.0 |

- **Under stock,** view background compaction is 270 to 280 KiB per transaction (native) and 182 to 196 (merged index). Base background compaction is 110 to 130.
- **Budgets wrote 4 to 6 files per run,** memtable flushes only, plus in the uuid merged-index runs one view compaction of about 88 MiB (2.5 KiB per transaction). Mean seals took 188 to 373 ms (base) and 206 to 670 ms (view); the longest was the merged index's view.

**Base (amortized),** `base_ms` p50, RF1 / RF2:

| Keys, layout | Arm | native | merged-index |
| --- | --- | --- | --- |
| dbgen, clustered | stock | 3.06 / 6.16 | 3.27 / 14.24 |
| dbgen, clustered | budgets-m64 | 2.92 / 5.43 | 3.22 / 10.51 |
| dbgen, scattered | stock | 3.03 / 6.27 | 3.86 / 17.32 |
| dbgen, scattered | budgets-m64 | 2.93 / 5.49 | 3.49 / 10.78 |
| uuid, clustered | stock | 11.73 / 9.82 | 11.84 / 19.93 |
| uuid, clustered | budgets-m64 | 3.91 / 6.08 | 4.19 / 13.48 |
| uuid, scattered | stock | 11.83 / 9.69 | 9.64 / 23.18 |
| uuid, scattered | budgets-m64 | 4.20 / 6.32 | 4.39 / 13.70 |

- Uuid keys raise base RF1 2.5 to 3.9× under stock (3.06 → 11.73 native, clustered), and 1.3 to 1.4× under budgets (2.92 → 3.91).
- Under budgets the merged index's base RF2 is 1.9 to 2.2× native's (1.9× with dbgen keys, 2.2× with uuid).

**Limits.**
- One repetition, K = 10, version 23 (narrow payload). Versions 24 and 25 widen COL and Q3's base tables.
- The cause of uuid native's RF2 cost and of scattered's extra index reads is not isolated. The cache split between the index and the view's traces is not sampled; the explanation of the fuller cache rests on read counts, eviction volumes and the code.

Artifacts: `/mnt/ssd/r5-out/pilot-A-seek-{scattered-k10-v23,clustered-k10-v23-uuid,scattered-k10-v23-uuid}-{t512-c512,t512-c448-m64-budgets}{,-diag}/manifest.json`; tables in `~/r5-logs/k10-cross-compare.md` and `~/r5-logs/k10-cross-spill.md`.

## Pending: Linux campaign

**The first Linux host expired on 2026-11-21.** Every `/mnt/ssd/...` artifact path in this file is gone with it; the tables here are the record. A new host starts from [LINUX-HANDOFF.md](LINUX-HANDOFF.md#quick-start-for-an-agent), with new inputs and images.

**The Linux campaign runs version 27:** the K = 10 cross below on `images-v27` and `images-v27-uuid`, both views maintained, running since 2026-12-07 with no results recorded yet ([handoff](LINUX-HANDOFF.md#quick-start-for-an-agent)). Its arm files in `linux/arms/` keep their version 23 tags by the user's choice; the Linux agent retags them locally. Version 23 results on this page are the narrow-payload record and do not compare with it.

**Settings of every run.** These are the decided settings above, on the SSD:
- arm A-seek, with prefix truncation, value-header elision and the index prefix filter on, and the seek pass;
- cgroup `memory.max` 1 GiB with swap 0;
- memory target 512 MiB and cache 512 MiB (one budget);
- base eviction on;
- no setup compaction;
- one worker;
- each run a fresh process from a copy of its image, with the inputs evicted.

**Remaining, by active dimension:**
1. **The memory model, the one open A/B.** The `rss` arms are [measured](#memtable-at-512-mib-2026-11-20). `budgets` (decided 2026-11-23) is built (v20), with compaction memory as a pool of merge permits (v22, `--compaction-jobs`; the charge is deferred, decided 2026-12-03). The arms are `stock` (`rss`, memtable off) and `budgets`; `rss` with the memtable is dropped (decided 2026-12-03, [the entry](DECISIONS.md#2026-12-03-the-memory-arms-are-stock-and-budgets-the-memtables-steady-state-is-measured-first)). The pilot of the two and `budgets`' steady state (memtable 16, 32 and 64 MiB within the 512 MiB budget, and six refresh pairs in both arms) are [measured](#memory-model-stock-against-budgets-and-the-memtables-steady-state-2026-12-04) on version 23. Decided 2026-12-04 ([the entry](DECISIONS.md#2026-12-04-the-memtable-is-64-mib-the-matrix-runs-the-full-k--10-cross-first)): `budgets` uses a 64 MiB memtable, and the matrix is the full K = 10 cross, both arms × {dbgen, uuid} × {clustered, scattered}, 8 combinations on version 23 images, clustered dbgen being the runs above. All 8 are [measured](#memory-model-the-k--10-cross-2026-12-05) (2026-12-05); K = 100 and 1,000 are the user's to decide next.
2. **K = 100 and 1,000.** Scattered and uuid at K = 10 are measured in the cross (item 1). Each K needs its own inputs, and uuid its own images.
3. **The campaign.** `--runs 3` per chosen arm, after its pilot passes. `summarize.py` pools the manifests.
4. **The hard-disk probe.** The pilots, repeated with `--storage-path` on the hard disk. This is evidence only.

**Inputs** ([handoff](LINUX-HANDOFF.md#generate-tpc-h-inputs)):
- **Base tables.** SF 10 dbgen gives 1.5 M Customers, 15 M Orders and 60 M Lines.
- **Refreshes.** Three RF1/RF2 pairs of 15,000 Orders each, plus an optional warm-up pair.
- **Requirement.** Each image's loaded size must exceed `memory.max`: 17 to 20 GB against 1 GiB. That checks scale, not pressure.

**Storage files bypass the page cache, and inputs do not** (checked against the code):
- `StorageCacheConfig::to_custom_open_flags` (`crates/feldera-types/src/config.rs`) returns `O_DIRECT` for `FelderaCache` on Linux. `cache_flags` (`crates/dbsp/src/storage/backend.rs`) applies it when the POSIX backend opens a file. The driver selects `FelderaCache`.
- The `.tbl` inputs are read with `BufReader` over `File`, so they use the page cache. The runner evicts them inside the run's cgroup, so their reads are charged to it.
- `FBuf::ALIGNMENT` is 512 (`crates/storage/src/fbuf.rs`). A 4Kn disk, tmpfs or an overlay filesystem may fail. Use local ext4 or xfs.

## The view circuit holds two views

From version 27 the view circuit maintains Q3's `V3` and Q12's `V12` in one transaction (user decisions of 2026-12-04 and 2026-12-07, [DECISIONS.md](DECISIONS.md#2026-12-04-q12-is-a-second-view-in-q3s-program-structure-fixed-2026-12-07)). What that changes in what the report means:

- **The view phase is one number.** `views_ms` times both views, and `ivm_ms = delta_ms + views_ms`. Reads cannot be split per view either: the native operators' reads are under `query` and `partner_trace`, and the reconstructed session's under `merged_index`, whichever view's join made them. The scan's positions and seeks are shared by the two views. Per-reader counters can be split, and `reader_counts` reports them per view.
- **The `shard_accumulate_trace` check covers `V12`.** The reconstructed circuit has no historical join traces, and the driver refuses a run whose view circuit's graph holds `shard_accumulate_trace` (`q3_graph.contains(...)` in `run`); both views' joins are in that one graph, and the worked-transaction test asserts the graph holds three snapshot-reader joins (`J`, `V3`, `V12`) and no `shard_accumulate_trace`.
- **Which native indexes `ShareIndexes` merged.** None between the views. The generated native circuit (`q3-view-circuit/src/lib.rs`, from `q3.sql`, optimization level 2) holds five index operators: `Customer` by `c_custkey`; `Orders` by `o_custkey` (for `J`); `Lineitem` by `l_orderkey` with `V3`'s columns; `Orders` by `o_orderkey` with `o_orderpriority`; and `Lineitem` by `l_orderkey` with `V12`'s columns, below Q12's filter (`flat_map_index`). `V3`'s and `V12`'s indexes differ in key or in value columns, so no two were shared. `V12`'s join therefore has traces of its own, which the native checkpoint now saves.
- **σ is applied as the compiler places it.** Native filters `Lineitem` below the `V12` join, so its `Lineitem` index holds only the lines that pass. Reconstructed applies σ to `ΔL` before the join and to each line of the partner `L⁻` inside it; the index holds every line, and `L⁻` decodes every line of a changed order to test σ (a caveat of an index shared by eleven queries). `O⁺` requests only the `ΔL` lines that pass σ, as native probes only those.
- **New images.** The native checkpoint gains `V12`'s traces and the view circuit's tables widen to the union of Q3's and Q12's columns (`o_orderpriority`, `l_commitdate`, `l_receiptdate`, `l_shipmode`), and the reconstructed side changes `merged-index-col/src` and `q3-trie-view-circuit/src`: the image sources digest differs, so version 26 images are invalid. This change is under test (the views' costs are what the runs measure), so [the image-reuse rule](../../../docs/design/merged-index/decisions.md#2026-12-04-reuse-images-when-a-new-versions-change-is-orthogonal-or-adjacent-to-the-test) does not apply.
- **`V3`'s results are not comparable with version 26's.** Both modes now also maintain `V12`, so `views_ms`, the view reads and the sizes include it. Compare modes at version 27 only.

## Definitions

- **The window.** Loading is setup and is excluded (it is a separate program since version 13). The measured window is the refreshes, from the first to the last refresh's cleanup.
  - **No forced compaction.** There is no final compaction wait and no extra publication (`completion_boundary = last_refresh_complete`).
  - **Since version 13** a run starts from a restored image. Every run is then a file, and the cache starts empty unless `--warm-up` ran.
- **Two circuits, one runtime.** The base circuit (primary-key tables) and the view circuit are chained by the base circuit's net delta, in one runtime with one buffer cache. The merged index is secondary storage of the base tables: `ManualIndex` runs on an auxiliary thread of that runtime, and its upkeep is base maintenance.
- **Phases.** [Timing definitions](#timing-definitions) define them. Base and IVM are always reported side by side, and an IVM figure alone is never quoted as a saving.
- **Refreshes stay whole.** Each refresh is complete in RAM; an oversized refresh fails rather than being split to fit a budget. A refresh may be cut into small transactions by the input files (`transaction_orders`), and each transaction is timed.
- **Refresh files are pre-read** before the window: RF1 into the `Change` the loop applies, RF2 into its key set. The window times no file read. The pre-read rows are process memory and count toward DBSP's pressure. Their cost is `refresh_inputs`.
- **Inputs evicted.** On Linux the driver advises `DONTNEED` on every input it read, after the pre-read. `measure.py` does the same inside the run's cgroup before the driver starts. A run whose inputs were not evicted does not qualify.
- **Window versus lifetime.** `resources.peak_rss_bytes` is the process's lifetime peak; the window figures are in `sequence`.
- **Durability.** A refresh's completion implies none. Checkpoint costs are deferred.
- **Equal inputs.** Both modes get the same logical refreshes. The manifest records the SHA-256 of every input and executable.
- **Excluded.** Full-join validation runs only on request and outside the window (`--no-verify` omits it). Reconstruction decoding, copying, sorting, spills and cleanup stay inside their intervals.
- **Counters.** Backend read and write counters are storage-backend operations. OS I/O is `linux_physical_io` (`/proc/self/io`, the whole process), and the cgroup's `io.stat` is under `cgroup_evidence`.

## RF2 discovery

The driver keeps one `BaseState` of the base tables' snapshots, replaced after each transaction.

- **Order IDs.** RF2 Order IDs resolve against the current Orders snapshot.
- **Deletion rows.** The complete rows come from native Lineitem's primary-key range, or, in merged-index mode, from the index's `(custkey, orderkey)` line range.
- **Duplicates and absent Orders.** Requested IDs are deduplicated, and absent Orders are counted.
- **No rescans.** Discovery never rescans base files.

Each lookup opens a new cursor. That cost grew without bound under `sequence` keys ([watch item](../../../docs/design/merged-index/compaction.md#watch-for-cancelled-rows-at-the-front-of-the-key-range)).

## Buffer cache

There is one cache: the runtime's worker cache (`--cache-bytes`). The view worker, the merged index's thread, and the driver's snapshot reads (RF2 discovery, verification and the scan session) all run inside `Runtime::with_buffer_cache`. No other cache is created, so the reported capacity covers every reader.

- **Bloom filter partitions** are in it since version 15.
- **The base tables' blocks** are evicted from it after each base transaction, since version 16.

## Report fields

The driver's JSON report (`src/main.rs`). `measure.py` rejects a report that fails `report_problems`, listed under [The runner](#the-runner).

**Version and configuration:**
- `measurement_version` (23), `completion_boundary`, and `compaction_policy`.
- `configuration`:
  - `front_code_byte_keys` and `elide_value_headers`;
  - `min_storage_bytes`, with its source and `run_placement`;
  - `setup_full_compaction`;
  - `filter_residency`;
  - `evict_base_after_transaction`;
  - `index_prefix_filter`;
  - `memtable_mib` (`null` when off);
  - `diagnostics`;
  - `runtime` (the storage directory and the cache).
- `front_coding` and `value_header_elision`: blocks written encoded, `layout_fallbacks` (which must be 0) and `size_fallbacks` (legitimate).
- `os`, `storage_device` (from `measure.py`; device, filesystem, sector size, `rotational`, `label`), and `image` (the reopened image's settings, checkpoint, inputs and load record). `load` is `null` for a run from an image. `warm_up` is `null`, or the warm-up's list and time.

**Per refresh:**
- **Phases.** As defined in [Timing definitions](#timing-definitions). With `transactions` and `transaction_latency`: each transaction's `total_ms`, `base_ms` and `ivm_ms`, with nearest-rank p50, p95, p99, maximum and mean.
- `base_eviction_ms` and `base_evicted_bytes`.
- `memory_pressure.before` and `.after`: DBSP's level (`low`, `moderate`, `high`, `critical`), sampled at the refresh's boundaries. It is updated about once a second, so a sample can lag.
  - From version 19, each sample also holds `rss_bytes`, `cache_occupancy_bytes` (the buffer cache's current cost), and `memtable_bytes` (every memtable's live leaf bytes, old copies included; `null` with the memtable off). So the part of RSS outside the two budgets is measured at each boundary.
- **Run reads** (`RunReads`):
  - **Fields:** seeks, `filtered_probes` (exact probes a file run's filters answered), `filtered_prefix_probes` (runs a group seek skipped), key, value and weight decodes, and `memory_*_reads` for in-memory runs, which are never added to decodes.
  - **Decodes are not disk reads;** compare device reads for storage traffic.
  - **Where they are counted:**
    - `view_run_reads`: the view worker per read owner (`query`, `base_relation`, `merged_index`, `requested_slice`, `partner_trace`). The worker's `merged_index` part is always zero: the scan session runs on the driver's thread.
    - `index_run_reads`: the scan session, on the driver's thread.
    - `index_upkeep_run_reads`: base maintenance's reads of `Old`.
    - `driver_run_reads`: the driver thread's reads per owner, including the routing's reads of the driving deltas under `requested_slice`.
  - **In `summarize.py`:** `dbsp_operator_*` (every owner but the last two), `partner_trace_*` and `requested_slice_*`.
- `index_session_counts`: the scan session's groups, cursor opens, logical seeks and steps, positions, payload decodes from `Old` and `Dlt`, and cancelled values.
- `index_layout`: the runs and bytes, in file and memory, of the before view (`Old`) and the after view (`Old` + `Dlt`).
- `profiled_cpu_ms`: the CPU profiler's step time of the base and view circuits (`base` and `views`; `q3` until version 26). It cross-checks `base_ms` and `views_ms`, and is not a phase. It leaves out the index upkeep and the scan session.
- `reader_counts` (version 27; merged-index only, `null` in native): what each reader did, by view and reader (`V3`: `C+`, `O-`, `J+`, `L-`; `V12`: `O+`, `L-`): `requests` (distinct request prefixes at the end), `entries_filtered` (driving entries whose rows all failed the reader's request filter, so they made no request), `keys_kept` (entries kept), and `values_taken` (values taken from decoded payloads; a decode shared by several readers counts for each that took it, so the sum over readers can exceed the session's `payload_decodes_old`). It is also in `sequence`, summed. The scan's positions, seeks and run reads are shared by the views and cannot be split; these counters can.
- `block_expansions`: storage-level rebuilds of encoded data blocks on cache misses, per thread (`view_worker`, `driver`, `index_upkeep`) and owner. They are not item decodes ([storage-layout.md](../../../docs/design/merged-index/storage-layout.md#prefix-truncation-on-the-read-path)).
- `run_counts`, from `dbsp::storage::diagnostics::spine_run_counts`:
  - **Per spine:** runs after each transaction (minimum, median, maximum), runs at the start and the end, runs per level, and merges with their real and CPU time.
  - **Memtable fields, when on:** `memtable_entries_at_end`, `memtable_bytes_at_end`, `memtable_flushes`, `memtable_node_copies` and `memtable_copy_ms`.
  - **`device_reads`:** every storage read of the process, by thread (`foreground`, `background`, `other`), split once by read owner and once by write owner.
- `backend_write_by_owner` in every `resources` block: writes per owner (`query`, `base_relation`, `merged_index`; the read owners `requested_slice` and `partner_trace` write nothing). The owners sum to the totals, and a compaction runs under its spine's owner.

**Per window** (`sequence`):
- `window_peak_rss_bytes`, `window_end_rss_bytes`, `window_peak_rss_error`;
- `cgroup`: `memory.current`, `memory.events`, named `memory.stat` counters and `memory.pressure`, before, after and as a delta, with `peak`;
- `window_started_micros` and `window_finished_micros`, which place the diagnostics logs;
- the cache occupancy at the start and the end;
- `observed_storage_bytes`, taken with merges possibly still running;
- the sums of every per-refresh counter, which `measure.py` checks.

**Inputs:**
- `refresh_inputs`: row counts, and `VmRSS` before and after the pre-read.
- `inputs_evicted`: `evicted`, files, failures, and the cgroup's `memory.current` before and after.

## Workloads

**SF 10 Linux workloads.** These are prepared by `prepare_inputs.py`; see [the handoff](LINUX-HANDOFF.md#prepare-the-workloads) and the RF1 and RF2 rows under [Decided](#decided).

**macOS smoke workloads.** Each starts from 64 Customers, 512 Orders and 2,048 Lines, and runs RF1, RF2, a repeated RF2 (absent Orders), an RF1 reinsertion, RF2, and an empty RF2. They are smoke tests only. Their highest RSS (47 MiB) is far below the pressure thresholds, so they show no memory pressure.

| Workload | Orders per RF1 | Customers referenced | Lines per Order | Lines per RF1 |
| --- | ---: | ---: | ---: | ---: |
| clustered | 16 | 1 shared Customer | 4 | 64 |
| scattered | 16 | 16 distinct Customers | 4 | 64 |
| large-group | 1 | 1 Customer | 10,000 | 10,000 |

## Column definitions

### Timing definitions

These are current since version 11. The history of each phase is in the [appendix](#appendix-measurement-versions).

| Field | Definition |
| --- | --- |
| `discovery_ms` | RF2 lookups and the assembly of complete deletion rows, with their decoding. |
| `checks_input_preparation_ms` | Operational checks, workload statistics, logical-row conversion, and circuit input serialization. |
| `base_ms` | Base maintenance: the base circuit's transaction plus, in merged-index mode, `index_ms`. |
| `index_ms` | A part of `base_ms`, never added again: completing and appending `Dlt` to the merged index, and taking its snapshot, on the index's thread. Zero in native mode. |
| `forward_ms` | Reading the base circuit's net delta (`workload::net_delta`), the same in both modes. This is driver overhead, since one deployed circuit passes deltas as streams; it is in neither phase. |
| `delta_ms` | A part of `ivm_ms`: preparing the view circuit's transaction delta. Native converts the net delta into input rows; merged-index builds `ΔC`, `ΔO` and `ΔL` from `Dlt` and hands them over. The two operations are not identical, so compare with and without it. |
| `views_ms` | The view circuit's transaction, which maintains `V3` and `V12` together, plus the scan session's one collection in merged-index mode. The two views run in one transaction, so their time cannot be split (it was `q3_ms` until version 26, when the circuit held `V3` alone). |
| `ivm_ms` | `delta_ms + views_ms`. A transaction's latency figure. |
| `base_eviction_ms` | Evicting the base tables' blocks after the base transaction: in `total_ms`, in neither phase. |
| `publication_cleanup_ms` | Snapshot publication and release, and driver cleanup. |
| Foreground ms | Sum of the refreshes' wall times, every phase above included. |
| Sequence ms and CPU ms | Wall time and process CPU (every thread, background merges included) from the first refresh to the last's cleanup. |

### Resource definitions

| Column | Definition |
| --- | --- |
| Read and write ops and bytes | Storage-backend operations submitted during the window; not OS I/O. |
| Observed storage | File lengths in the storage directory after the last refresh, with merges possibly running. |
| Sampled peak storage | The largest directory size, sampled every 10 ms and at the end. Shorter peaks may be missed. |
| Peak RSS | The process's lifetime peak (`getrusage`), including restore and the pre-read. Not a window figure. |
| Window peak RSS | `VmHWM` at the window's end, after `clear_refs` reset it at the start (Linux). |
| Window end RSS | `VmRSS` at the window's end (Linux). |
| Cgroup window block | `sequence.cgroup`: evidence of memory use, not proof of pressure. `peak` falls back to the sampled maximum of `memory.current` where `memory.peak` cannot be reset. |
| Memory pressure | DBSP's level for the runtime, from process RSS against the target, not from cgroup memory. |
| Cache occupancy | The worker cache's occupancy at the window's start and end; the capacity is `--cache-bytes`. |
| Memory and storage batches | Nonempty in-memory and file runs in the retained snapshots; the index reports its own. |

## Pending: pressure evidence

What the instrumentation showed on the first Linux host (kernel 6.8; for example the version 17 reports):
- **The `clear_refs` reset works:** `window_peak_rss_error` is `null`.
- **`memory.peak` cannot be reset on 6.8.** It is read-only, so `window_peak_supported` is false, and `peak` falls back to `max_sampled_memory_current_bytes`.
- **Per-refresh pressure levels** show `critical` from refresh 2 or 3 at 512/512. The cgroup's `memory.events max` stays 0, so DBSP's target binds, not the kernel's limit.

Still pending:
- **A pressure probe.** A run at a lower target (for example 192 MiB) whose samples show the intended levels.
- **An optional stress case.** Eight complete RF1 sets in RAM; a refresh that exceeds its budget must fail whole.
- **Any claim of reclaim or beyond-memory behavior.** The fields are evidence, not proof.

### Two pressure signals

DBSP's pressure level and the cgroup limit measure different things:

- **DBSP's signal.** The `rss-monitor` thread (`crates/dbsp/src/circuit/runtime.rs`) reads process RSS once a second (`process_rss_bytes`).
  - **Levels.** Moderate, High and Critical are 0.85, 0.90 and 0.95 of `max_rss`, which is set from `--memory-target-bytes` (`crates/feldera-types/src/memory_pressure.rs`). With no target, the level stays Low.
  - **Hysteresis.** After High, the level falls back only at Low. After Critical, only at Moderate or Low.
- **The cgroup limit.** `memory.max` charges anonymous memory and page cache together. Page cache here is input reads only, since state files use `O_DIRECT`.
- **Consequence.** The cgroup can near its limit, and the kernel can reclaim, while DBSP reports Low. Equally, DBSP's level says nothing about cgroup headroom. Report the two apart.
- **Mitigations.** Evicting the inputs and pre-reading the refreshes narrow the gap but do not close it.

## Setup compaction and the compaction threshold

A spine starts a background compaction when a level reaches 8 runs (`MIN_LEVEL0_MERGE_BATCHES`), so the window's writes depend on where each spine stands against that threshold when the window opens.

- **What the flag does.** `--setup-full-compaction` removes that dependence. Both modes start from one run per spine, which isolates the effect of fragmentation.
- **Off by default.** The flag is off ([decided](#decided)); results of versions 4 to 6 ran with it on.
- **The merged index reaches the threshold first.** It takes a run from every transaction that touches any of its tables, so it reaches the threshold a refresh earlier than each native trace. The evidence is in [history.md](../../../docs/design/merged-index/history.md#2026-10-14-write-and-storage-investigation).

### Terms

- **Run:** an immutable sorted collection in a spine, in memory or in a file. Feldera's code calls it a batch, and fields like `memory_batch_count` count runs.
- **Compaction:** LSM compaction. A requested full compaction is `DBSPHandle::start_compaction`, or `initiate_compaction` on the index's spine.
- **Base-relation state:** the base tables stored by primary key (Feldera's input map).

## Driver and runner options

The command lines are in [CLAUDE.md](CLAUDE.md) and [LINUX-HANDOFF.md](LINUX-HANDOFF.md).

### The driver

The driver takes complete dbgen base files and the refresh list.

- **Running it.** Build the release binary (native, or with `--features merged-index`) and run it from a fresh run directory.
  - `--storage-path DIR` puts file-backed state in a new `run-N` directory.
  - `--dump-runtime-circuit DIR` writes the runtime graphs after the last refresh.
- `--write-image DIR` loads the base files, writes one DBSP checkpoint of both circuits (plus, in merged-index mode, the index and its orphan lines) to `DIR/storage`, with `DIR/image.json`, and stops.
- `--from-image DIR` reopens a copy of an image and runs only the refreshes. It refuses an image written with other storage settings (`ImageSettings`: mode, workers, the two encodings, the prefix filter).
- **Deltas.** The CLI applies RF1 inserts and RF2 deletes under referential integrity. Merged-index mode accepts any base-table delta, but only the tests exercise that.

### The runner

`measure.py` is the runner.

**Layout.** `--storage-path` is the campaign root; each run gets `run-<repetition>-<mode>` under it, with `storage/`, `driver.json` and the logs.

**`--r5`.** The runner always passes it, which selects the measured configuration:
- native joins probe their traces through run cursors (`native_join_fetch: false`);
- one worker and one run per process;
- `--storage-path`, `--cache-bytes` (a whole number of MiB), `--memory-target-bytes` and `--report` are required.

**Options** (`python3 measure.py --help` lists them all):
- `--images DIR`: start each run from a copy of its mode's image (`--build-images` and `--complete-images` make them).
- **Always passed to the driver, no switch** (version 23, decided 2026-12-03; `FIXED_DRIVER_FLAGS` in `measure.py`): `--front-code-byte-keys` and `--elide-value-headers` (prefix truncation for keys and header elision for values; native rows never qualify for either) and `--index-prefix-filter`. Images record them, so every load and every refresh agrees. The driver keeps them as opt-in flags for its tests.
- `--memtable-mib N`: the memtable arm. It must stay below half of the memory target, and is refused when building images.
- `--memory-model rss|budgets` (version 20, default `rss`): how DBSP places runs. `budgets` needs `--memtable-mib`, is refused when building images (they are built under `rss`), and is checked against `configuration.memory_model` of the driver's report.
- `--compaction-jobs N` (version 22; default 2, as RocksDB's `max_background_jobs`): the limit on the merges open at once. Under `--memory-model budgets`, compaction memory is this pool alone (version 23; the driver's `--compaction-memory charge` is deferred, and seals take no pool permit). It needs `budgets` and at least 1, is refused when building images, and is checked against `configuration.compaction_memory` and `configuration.compaction_jobs` (the effective settings, null under `rss`). Each refresh reports `compaction_jobs` (`waits`, `wait_ms`, and `peak_open_merges` since the refresh began, counted under every model) and `compaction_reservations` (`waits`, `wait_ms` and `peak_pinned_bytes`; all zero while the charge is off).
- **No session-pass option.** The driver always seeks (version 23); the report no longer names the pass.
- `--setup-full-compaction`: compact fully after loading.
- `--warm-up LIST`: run one pair before the window, untimed.
- `--diagnostics`: write `flush-log.jsonl`, `compaction-log.jsonl`, `run-contents.json` and `summary.json` per run. The logs are held in memory, so allow a 2 GiB cgroup. `spill_kinds.py` classes their files by write kind.
- `--cgroup-root`, `--total-memory-bytes`: the per-run cgroup.
- `--device-label`: names the device.
- `--keep-run-storage`: keep each run's image copy.

**The refresh list** is a JSON array in execution order, of `{"rf1_orders": ..., "rf1_lines": ...}` or `{"rf2": ...}` items. A cut refresh also carries `transaction_orders`. Relative paths resolve against the list file.

**`report_problems` rejects a report unless:**
- the per-owner writes sum to the totals, and read owners write nothing;
- `delta_ms` is finite and non-negative, and `ivm_ms >= delta_ms`;
- the run reads follow the mode: native has `partner_trace` reads and no `requested_slice` reads, merged-index the reverse, and the worker never reads `merged_index`;
- `driver_run_reads`, the session counts, `index_upkeep_run_reads`, `profiled_cpu_ms` and `block_expansions` are well formed and sum over the refreshes;
- the transaction latencies are well formed;
- `index_prefix_filter` is on, and `memtable_mib`, `memory_model`, `compaction_memory` and `compaction_jobs` are what the runner asked for;
- the layout fallbacks are 0 for each encoding that is on;
- `measurement_version` is `MEASUREMENT_VERSION` (23).

The runner builds and keeps separate native and merged-index executables. It starts a fresh process and storage directory per mode and repetition.

## Deferred

These are deferred:
- broader updates;
- residual Q3 ([deferred.md](../../../docs/design/merged-index/deferred.md));
- periodic checkpoint measurements;
- Q5 and Q10.

## Appendix: measurement versions

Each version changed what the report means. `measure.py` and `summarize.py` accept only the current version.

- **2.** No forced final compaction (`last_refresh_complete`). Version 1 forced one; its results are historical ([history.md](../../../docs/design/merged-index/history.md#2026-10-08-r5-version-1-smoke-runs)). `q3_ms` covered the base tables as well.
- **3** (2026-10-25). Two chained circuits, the refresh pre-read, and input eviction. The merged index was booked in `combined_maintenance_ms` (`index_ms + q3_ms`), not in `base_ms`.
- **4** (2026-10-26). The merged index moved into the base runtime and phase: `base_ms` includes `index_ms`, and `ivm_ms = q3_ms`.
- **5** (2026-11-04). Run reads: per reader for the index, per owner for the view worker, and the index's layout.
- **6** (2026-11-05). One runtime with one buffer cache for both circuits, and the profiler's per-circuit CPU time.
- **7** (2026-11-10). DBSP's default run placement, with no `min_storage_bytes: Some(0)`. Results of version 6 and earlier differ in file placement. In-memory runs' access counters. `Old` and `Dlt` are published.
- **8** (2026-11-10). One scan session per transaction instead of four readers' scans. `index_run_reads` becomes `{session}`; `index_session_counts` and `index_upkeep_run_reads` are new.
- **9** (2026-11-11). The driving deltas' boundary copy is booked in `forward_ms`.
- **10** (2026-11-11). The driving deltas reach the view circuit as whole batches through DBSP's `Input` operator. `session_pass` is reported.
- **11** (2026-11-12).
  - **Readers.** Each reader holds its requests and keeps only its rows, and the `requested_slice` and `partner_trace` owners are new.
  - **`delta_ms`.** It is inside `ivm_ms` (`ivm_ms = delta_ms + q3_ms`), and `forward_ms` keeps only the net-delta read.
  - **A rename.** `filtered_probes` was `filter_rejections` until 2026-11-16, without a version change.
- **12** (2026-11-16). `block_expansions` and `storage_device`.
- **13** (2026-11-17). Loading separated: runs start from images (`--images`, the driver's `--from-image`), `load` is `null` and `image` is recorded.
- **14** (2026-11-17). Every transaction is timed (`transactions`, `transaction_latency`), and refreshes are cut by `transaction_orders`.
- **15** (2026-11-18). Bloom filters storage-resident (`filter_residency`), the cache 256 MiB, and `run_counts` with `device_reads`. New images.
- **16** (2026-11-18). Base tables evicted after each base transaction (`base_eviction_ms`, `base_evicted_bytes`). `BaseState` moved out of the image sources. New images.
- **17** (2026-11-19). The prefix-filter arm (`--index-prefix-filter`, `filtered_prefix_probes`), with its own images. The file format changed. New images.
- **18** (2026-11-20). The memtable arm (`--memtable-mib`, `configuration.memtable_mib`, `run_counts` memtable fields). `spine_async.rs` and `trace/ord/**` changed, so new images. `measure.py` accepts 18 from `2275c7446`.
- **20** (2026-11-23). The memory model (`--memory-model`, `configuration.memory_model`). `spine_async.rs` and `storage/file/` changed, so new images. The merger threads' CPU and device time per refresh were already in `run_counts` (`merge_real_ms`, `merge_cpu_ms`, `device_reads` by the `background` thread), so nothing was added for them.
- **21** (2026-11-23). The compaction-memory charge (per-refresh `compaction_reservations`). `spine_async.rs` and the buffer cache changed, so new images.
- **19** (2026-11-23). `memory_pressure.before` and `.after` gain `rss_bytes`, `cache_occupancy_bytes` and `memtable_bytes` (`Runtime::memtable_live_bytes`). No image source changed, so version 18 images are reused.
- **22** (2026-11-23). Compaction memory as a job-limited pool or the charge (`--compaction-memory`, `--compaction-jobs`, `configuration.compaction_memory` and `.compaction_jobs`, per-refresh `compaction_jobs`), replacing `--charge-compaction-memory`. `spine_async.rs` changed, so new images.
- **23** (2026-12-03). The settled arms leave the runner: it always passes prefix truncation, value-header elision and the index prefix filter, and under `budgets` offers only the compaction pool (no `--compaction-memory`). The driver drops `--session-pass` and `configuration.session_pass` and always seeks. No image source changed, so version 22 images are reused.
- **24** (2026-12-03). COL's payloads widen to the union of the eleven COL queries' columns (`merged-index-col/schema.sql`); the columns Q3's tables lacked were placeholders until version 25. `col.mi`, `schema.sql`, `merged-index-col/src` and `reconstruction.rs` changed, and `ImageManifest::FORMAT` is 2 (the side store of orphan lines is packed bytes), so new images. Results of version 23 and earlier are on the narrow payload.
- **25** (2026-12-03). Q3's base tables carry COL's full columns (`base.sql` copies the three tables of `merged-index-col/schema.sql`, which a test enforces), with real dbgen values; the placeholders are gone. The image sources change in both modes: `base.sql`, `src/data.rs` (now in `IMAGE_SOURCE_PATHS`, since the load parses the new columns), `workload.rs`, `base_state.rs` and `reconstruction.rs`. Stored bytes change in both modes, so the change is not orthogonal to size and I/O measurements: new images. The view circuit (`q3.sql`), `query.sql` and the transcripts are unchanged.
- **27** (2026-12-07). Q12's view `V12` joins `V3` in the view circuit and in the one scan (decisions of 2026-12-04 and 2026-12-07). `q3_ms` is renamed `views_ms` and the profiler's `q3` is `views`, since the two views run in one transaction; each refresh and the sequence gain `reader_counts`; transcripts nest one object per view. The view circuit's tables, the native checkpoint, `merged-index-col/src` and `q3-trie-view-circuit/src` change, so new images; not run yet. See [the view circuit holds two views](#the-view-circuit-holds-two-views).
- **26** (2026-12-07). The merge of `Old` with `Dlt` for the after-state readers moves into the scan (decision of 2026-12-04): the session's `cursor_opens` is two, `positions` and `logical_steps` include the keys that only `Dlt` holds, the routing reads no driving delta (the collecting thread's `requested_slice` reads are zero), and `delta_ms` times the capture of `Dlt` plus the build of the driving deltas after the scan. The merged-index sources are image sources, so version 25 images are not reusable for size or device-byte claims; the transcripts are unchanged.
