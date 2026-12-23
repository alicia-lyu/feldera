# Narrow-payload results (versions 14 to 23)

The dated results of R5's one-repetition pilots on the narrow payload: measurement version 23 and earlier, SF 10, A-seek, K = 10, on the SSD. "Narrow" means native's base tables and the index's payloads hold Q3's columns only.

These results are the evidence behind the decided dimensions in the [Decided table of MEASUREMENT.md](MEASUREMENT.md#decided), and they are authoritative, not history. They sit apart because they do not compare with later runs: from version 24 the payloads are wide (the union of the eleven COL queries' columns), and from version 27 the view circuit maintains two views. The next campaign's figures go in [MEASUREMENT.md](MEASUREMENT.md).

Definitions, report fields and phase accounting are in [MEASUREMENT.md](MEASUREMENT.md#definitions); decisions are in [DECISIONS.md](DECISIONS.md).

**Setup shared by every section** (a section states only what differs):

- **Host.** Xeon Silver 4114, kernel 6.8, turbo off; the first Linux host for versions 14 to 18 (expired 2026-11-21), the second for version 23.
- **Pilot.** A-seek, K = 10, one repetition per arm, SF 10 images, per-transaction figures in ms.
- **Memory.** cgroup `memory.max` 1 GiB, DBSP memory target 512 MiB.

**Contents:**

1. [Linux pilots at K = 10 (2026-11-18)](#linux-pilots-at-k--10-2026-11-18)
2. [One budget at 512 MiB, base tables evicted (2026-11-19)](#one-budget-at-512-mib-base-tables-evicted-2026-11-19)
3. [Prefix-filter A/B and the uuid order keys (2026-11-20)](#prefix-filter-ab-and-the-uuid-order-keys-2026-11-20)
4. [Memtable at 512 MiB (2026-11-20)](#memtable-at-512-mib-2026-11-20)
5. [Memory model: stock against budgets, and the memtable's steady state (2026-12-04)](#memory-model-stock-against-budgets-and-the-memtables-steady-state-2026-12-04)
6. [Memory model: the K = 10 cross (2026-12-05)](#memory-model-the-k--10-cross-2026-12-05)

## Linux pilots at K = 10 (2026-11-18)

The first SSD pilots, from the SF 10 images of revision `da074ff7e` (measurement version 14).

**Settings:**
- **Workloads.** `prepare_inputs.py --transaction-rows 10 --seed 1 --pairs 3`: about 12.5 rows per transaction, and 18,041 RF1 and 18,129 RF2 transactions per window. Clustered draws one Customer per transaction.
- **Memory.** Cache 128 MiB (the cgroup and the memory target are as in the intro).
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

**Settings.** Clustered, version 16 images (revision `727c76c52`):
- cache 512 MiB ([one budget](DECISIONS.md#2026-11-18-one-memory-budget-the-cache-about-equals-the-memory-target));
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

**Settings.** Clustered, version 17 (revision `d4010417d`), one repetition per arm; otherwise the settings of the 512/512 pilot above. There are three image sets:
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

**Settings.** Measurement version 18, revision `2275c7446`, images `images-v18-pf`. The pilot is clustered, dbgen keys, prefix filters on, one repetition per arm. The arms, from the [decision](DECISIONS.md#2026-11-20-the-memtable-arm-splits-one-512-mib-budget-448-mib-cache-64-mib-memtable):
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
- **Host and code.** The second Linux host (governor `performance`; Intel SSDSC2BB48 SSD). Measurement version 23 on the narrow payload, revision `13b7efaf7` (images) and `03dc625f7` (runs); the two differ only in docs and arms files. Images `images-v23`.
- **Pilot.** Clustered, dbgen keys, prefix filter on, one repetition per arm. Three refresh pairs (30,145 transactions in refreshes 2 to 6), and six pairs (66,269 in refreshes 2 to 12) for the longer window.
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
- **Host and code** as above: version 23, runs from `03dc625f7`, images `images-v23` (dbgen) and `images-v23-uuid`, reused under the [image-reuse rule](../../../docs/design/merged-index/decisions.md#2026-12-04-reuse-images-when-a-new-versions-change-is-orthogonal-or-adjacent-to-the-test). 3 refresh pairs. Arm files `linux/arms/memory-model-2026-12-03.txt` (dbgen) and `linux/arms/k10-cross-uuid-2026-12-04.txt` (uuid).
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
