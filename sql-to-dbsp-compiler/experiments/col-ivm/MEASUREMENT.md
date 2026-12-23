# Maintenance measurement (R5)

R5 compares two ways of maintaining `V3 = Customer ⋈ Orders ⋈ Lineitem` (Q3's view) and, since version 27, `V12 = Orders ⋈ σ(Lineitem)` (Q12's view), since version 28, `V4`, the orders that have a late line (Q4's view), since version 29, `V10`, Q10's returned lines with their order, customer and nation, since version 31, `V5`, Q5's six-table join with Supplier, Nation and Region, since version 32, `V18`, Q18's per-order sums, since version 34, `V7` and `V8`, Q7's and Q8's joins with Supplier, Nation, and for Q8 Part and Region, and, since version 35, `V22`, Q22's customers with no order, and, since version 36, `V13`, Q13's customers with each of their orders ([below](#the-view-circuit-holds-eleven-views)) under the same refreshes, with file-backed state:

- **Native:** Feldera's own traces.
- **Merged-index** (reconstructed mode): the joins read the Customer–Orders–Lineitem (COL) merged index instead of four traces ([reconstruction.md](../../../docs/design/merged-index/reconstruction.md)).

This file says what is measured, which dimensions are decided and which are still measured, and what the results are. The results of version 27 and later land here. The dated results of version 23 and earlier are in [NARROW-PAYLOAD-RESULTS.md](NARROW-PAYLOAD-RESULTS.md).

- **The commands** are in [LINUX-HANDOFF.md](LINUX-HANDOFF.md).
- **Driver details** are in [CLAUDE.md](CLAUDE.md).
- **The narrow-payload pilots** (versions 14 to 23) are in [NARROW-PAYLOAD-RESULTS.md](NARROW-PAYLOAD-RESULTS.md).
- **Decisions** are in [DECISIONS.md](DECISIONS.md), with generic ones in [decisions.md](../../../docs/design/merged-index/decisions.md).
- **History.** macOS smoke results (versions 2 to 11) and the record-size investigation are in [history.md](../../../docs/design/merged-index/history.md).
- **Raw artifacts** stay on the machine that ran them.

Nothing here infers an unmeasured quantity.

**Contents:**
1. [Current state](#current-state).
2. [Pending: Linux campaign](#pending-linux-campaign).
3. [Version 36: the clustered pilots, ten views](#version-36-the-clustered-pilots-ten-views-2026-12-23-in-progress), then [version 28: the clustered K = 10 pilots](#version-28-the-clustered-k--10-pilots-v3-v12-and-v4-2026-12-10), with [the comparison against version 27](#against-the-version-27-clustered-cells), and [disk space at version 28](#disk-space-at-version-28).
4. [Version 27: the K = 10 cross](#version-27-the-k--10-cross-v3-and-v12-2026-12-08), with [the comparison against version 23](#against-the-version-23-cross).
5. [Synopsis](#synopsis): which measurement decided which dimension.
6. [Dimensions](#dimensions): active and decided.
7. [The view circuit holds eleven views](#the-view-circuit-holds-eleven-views), [the Mac view check](#the-mac-view-check), definitions, report fields, workloads and options.
8. [Appendix: measurement versions](#appendix-measurement-versions).

## Current state

- **Version 38 adds the prefetch window** (`--prefetch-window`, default 1; [what it changes](#appendix-measurement-versions)). Only local smoke runs have been made; no campaign has run at version 38, and no result below is of it.
- **Version 37 is built and verified, not measured.** It adds `V21` (Q21, the eleventh and last COL view: the late lines of fulfilled orders whose supplier is the only late one of an order that has another supplier) and the columns `o_orderstatus` and `s_name` of the view circuit's `Orders` and `Supplier` tables, and no input file ([what it changes](#the-eleventh-view-v21-version-37)). Both modes' images are invalid. Only the Mac view check of 2026-12-22 ran ([results](#the-mac-view-check)); no image has been built for a Linux run, and every number below of a measured run is of version 36 or earlier.
- **Version 36 (ten views, `V3` to `V13`) is being measured** ([results so far](#version-36-the-clustered-pilots-ten-views-2026-12-23-in-progress)). It adds `V13` (Q13, the tenth view) and the column `o_comment` of the view circuit's `Orders` table ([what it changes](#the-tenth-view-v13-version-36)). With dbgen keys the merged index wins the view circuit in both refreshes, both arms and at K = 10, 100 and 1,000, by 43 to 61%; native wins the base RF2 by 22 to 38%.
- **Version 35 is built and verified, not measured.** It adds `V22` (Q22, the ninth view: the customers with no order) and no table ([what it changes](#the-ninth-view-v22-version-35)). Both modes' images are invalid. Only the Mac view check of 2026-12-21 ran ([results](#the-mac-view-check)); no image has been built for a Linux run, and every number below of a measured run is of version 28 or earlier, or of version 36.
- **Version 34 is built and verified, not measured.** It adds `V7` and `V8` (Q7 and Q8, the seventh and eighth views) and Part ([what it changes](#the-seventh-and-eighth-views-v7-and-v8-version-34)). Both modes' images are invalid. Only the Mac view check of 2026-12-21 ran ([results](#the-mac-view-check)); no image has been built for a Linux run, and every number below of a measured run is of version 28 or earlier, or of version 36.
- **Version 33 is built and verified, not measured.** It changes the shape of `reader_counts` (each source's own `requests` and `entries_filtered`, in `sources`) and states the per-order aggregate's σ and weight in one place, with no change to any view's output ([what it changes](#reader-counts-by-source-version-33)). It follows version 32 (`V18`, the sixth view: a second aggregate over the per-order aggregate's code, with a sum, widening Orders and Lineitem, [what it changes](#the-sixth-view-v18-version-32)). No image has been built for a Linux run and no run made at version 32 or 33, and every earlier image is invalid; every number below of a measured run is of version 28 or earlier, or of version 36.
- **Version 31 (`V5`, the fifth view) is built and verified, not measured.** It adds Supplier and Region and the stored `W` ([what it changes](#the-fifth-view-v5-version-31)). No image has been built and no run made at version 31, and every earlier image is invalid; every number below is of version 28 or earlier, or of version 36.
- **Version 29 (`V10`, the fourth view) is built and verified, not measured.** It adds the first table outside the merged index, Nation ([what it changes](#the-view-circuit-holds-eleven-views)). No image has been built and no run made at version 29 (the images are the Linux host's, [LINUX-HANDOFF.md](LINUX-HANDOFF.md#version-31-rebuild-the-images)): every number below is of version 28 or earlier, on three views.
- **The version 28 clustered pilots are measured** (`V3`, `V12` and `V4`; 2026-12-09 to 10): stock and budgets-m64 × {dbgen, uuid}, clustered customers only ([decided 2026-12-09](DECISIONS.md#2026-12-09-the-version-28-cross-runs-clustered-customers-only)), 4 of 4 timed pilots, each qualifying in both modes ([results](#version-28-the-clustered-k--10-pilots-v3-v12-and-v4-2026-12-10)):
  - With dbgen keys native wins under stock (by 62% RF1, 58% RF2). Under budgets native wins RF1 by 19% and RF2 is level; at version 27 the merged index won it by 12%.
  - With uuid keys the merged index wins RF2 under both arms (55% stock, 65% budgets) and RF1 under stock (26%); RF1 under budgets is level.
  - Against the version 27 clustered cells, the merged index's view p50 grew more than native's in 7 of 8 refresh cells ([comparison](#against-the-version-27-clustered-cells)); the cause, `V4` or the host, is not isolated.
  - Native wins the base RF2 in every combination, by 50 to 61%.
- **Disk space** ([measured and modelled](#disk-space-at-version-28)): native's operator traces take 6.81 GB and the merged index 6.79 GB. The totals are close at this mix of views, not in general, and the comparison is not like-for-like: COL's payloads carry the columns of all eleven COL queries, of which about 2.7 GB (by the model) no current view reads.
- **Previous:** the version 27 K = 10 cross (`V3` and `V12`, 8 combinations, 2026-12-08; [results](#version-27-the-k--10-cross-v3-and-v12-2026-12-08)), and its comparison against version 23 ([below](#against-the-version-23-cross)). Its uuid `--diagnostics` reruns were never run ([open items](#open-items-of-the-version-27-cross)).
- **Undecided** (the user's): the version 28 `--diagnostics` reruns and their cgroup limit; a COL narrowed to the measured views' columns; K = 100 and 1,000, `--runs 3`, and the hard-disk probe ([Pending](#pending-linux-campaign)). How to isolate one view's cost is [decided](#measuring-one-views-cost) (2026-12-14); no such campaign has run.

## Pending: Linux campaign

**The first Linux host expired on 2026-11-21.** Every `/mnt/ssd/...` artifact path in this file and in [NARROW-PAYLOAD-RESULTS.md](NARROW-PAYLOAD-RESULTS.md) is gone with it; the tables are the record. A new host starts from [LINUX-HANDOFF.md](LINUX-HANDOFF.md#quick-start-for-an-agent), with new inputs and images.

**Version 27's arm files** in `linux/arms/` keep their version 23 tags by the user's choice; the Linux agent retags them locally ([handoff](LINUX-HANDOFF.md#quick-start-for-an-agent)).

**Settings of every run.** These are the decided settings above, on the SSD:
- arm A-seek, with prefix truncation, value-header elision and the index prefix filter on, and the seek pass;
- cgroup `memory.max` 1 GiB with swap 0;
- memory target 512 MiB and cache 512 MiB (one budget);
- base eviction on;
- no setup compaction;
- one worker;
- each run a fresh process from a copy of its image, with the inputs evicted.

**Remaining, by active dimension:**
1. **The memory model, the one open A/B.** The `rss` arms are [measured](NARROW-PAYLOAD-RESULTS.md#memtable-at-512-mib-2026-11-20). `budgets` (decided 2026-11-23) is built (v20), with compaction memory as a pool of merge permits (v22, `--compaction-jobs`; the charge is deferred, decided 2026-12-03). The arms are `stock` (`rss`, memtable off) and `budgets`; `rss` with the memtable is dropped (decided 2026-12-03, [the entry](DECISIONS.md#2026-12-03-the-memory-arms-are-stock-and-budgets-the-memtables-steady-state-is-measured-first)). Decided 2026-12-04 ([the entry](DECISIONS.md#2026-12-04-the-memtable-is-64-mib-the-matrix-runs-the-full-k--10-cross-first)): `budgets` uses a 64 MiB memtable, and the matrix is the full K = 10 cross, both arms × {dbgen, uuid} × {clustered, scattered}, 8 combinations. On version 23 images it is [measured](NARROW-PAYLOAD-RESULTS.md#memory-model-the-k--10-cross-2026-12-05) (2026-12-05), at version 27 [measured again](#version-27-the-k--10-cross-v3-and-v12-2026-12-08) (2026-12-08), and at version 28 for clustered customers only ([2026-12-10](#version-28-the-clustered-k--10-pilots-v3-v12-and-v4-2026-12-10)). Version 27's four uuid `--diagnostics` reruns were never run; that host has expired ([open items](#open-items-of-the-version-27-cross)).
2. **Isolating one view's cost (decided 2026-12-14, not run).** A view's cost is the full view set against the set without it, built at build time in both modes, each with its own images ([how](#measuring-one-views-cost); [decision](../../../docs/design/merged-index/decisions.md#2026-12-14-one-views-cost-comes-from-a-build-time-view-set)). The shift from version 23 to 27 mixes wide payloads, the scan change and `V12`, and the shift from version 27 to 28 mixes `V4` and the host ([comparison](#against-the-version-27-clustered-cells)); a campaign over the sets `V3,V12` and `V3,V12,V4` on one host would separate `V4`, and `V3,V4` against all three `V12`. Which sets to run is the user's.
3. **A COL narrowed to the measured views' columns (not decided).** COL's payloads carry the columns of all eleven COL queries ([decided 2026-12-03](../../../docs/design/merged-index/decisions.md#2026-12-03-col-owns-its-schema-the-union-of-its-eleven-queries-columns)), while native's view circuit holds only `V3`'s, `V12`'s and `V4`'s. A build whose `col.mi` payloads hold only those views' columns would give a like-for-like size and show what decoding the unused columns costs the scan ([disk space](#disk-space-at-version-28)). It is a new measurement version with new images.
4. **The version 28 `--diagnostics` reruns (not decided).** None has run. They feed only the writes-by-kind table; version 27's first uuid rerun was OOM-killed at 2 GiB, so the limit is the user's to choose (8 GiB was proposed, with the memory target and cache unchanged).
5. **K = 100 and 1,000 (decided 2026-12-22, running at version 36** for clustered customers, [the entry](DECISIONS.md#2026-12-22-the-version-36-pilots-clustered-customers-k--10-100-and-1000)**).** Scattered and uuid at K = 10 are in the cross (item 1). Each K needs its own inputs, and uuid its own images.
6. **The campaign.** `--runs 3` per chosen arm, after its pilot passes. `summarize.py` pools the manifests.
7. **The hard-disk probe.** The pilots, repeated with `--storage-path` on the hard disk. This is evidence only.

**Inputs** ([handoff](LINUX-HANDOFF.md#generate-tpc-h-inputs)):
- **Base tables.** SF 10 dbgen gives 1.5 M Customers, 15 M Orders and 60 M Lines.
- **Refreshes.** Three RF1/RF2 pairs of 15,000 Orders each, plus an optional warm-up pair.
- **Requirement.** Each image's loaded size must exceed `memory.max`: 17 to 20 GB against 1 GiB. That checks scale, not pressure.

**Storage files bypass the page cache, and inputs do not** (checked against the code):
- `StorageCacheConfig::to_custom_open_flags` (`crates/feldera-types/src/config.rs`) returns `O_DIRECT` for `FelderaCache` on Linux. `cache_flags` (`crates/dbsp/src/storage/backend.rs`) applies it when the POSIX backend opens a file. The driver selects `FelderaCache`.
- The `.tbl` inputs are read with `BufReader` over `File`, so they use the page cache. The runner evicts them inside the run's cgroup, so their reads are charged to it.
- `FBuf::ALIGNMENT` is 512 (`crates/storage/src/fbuf.rs`). A 4Kn disk, tmpfs or an overlay filesystem may fail. Use local ext4 or xfs.

## Version 36: the clustered pilots, ten views (2026-12-23, in progress)

**Status.** The six dbgen timed pilots are measured. The six uuid timed pilots (K = 10, 100 and 1,000) are not yet recorded here. Of the four K = 10 `--diagnostics` reruns, dbgen budgets-m64 completed, dbgen stock failed when the disk filled ([below](#the-diagnostics-reruns-at-version-36)), and the two uuid ones have not run ([the matrix](DECISIONS.md#2026-12-22-the-version-36-pilots-clustered-customers-k--10-100-and-1000)).

**Settings.**
- **The views.** `V3 V12 V4 V10 V5 V18 V7 V8 V22 V13`, timed together in `ivm_ms`. `V21` (version 37) is not in these runs.
- **Host.** The fifth Linux host (from 2026-12-22), the same hardware type as the fourth: Xeon Silver 4114, 40 cores, 187 GiB, Intel SSDSC2BB48 SSD (ext4, 512-byte sectors), Ubuntu kernel 6.8.0. Governor `performance`, turbo off. Its raw artifacts go with it; the tables here are the record.
- **Code.** Revision `3057d8a63`, a clean checkout, measurement version 36, image sources digest `0d48ecbc6c58…`.
- **Run settings.** As version 28: A-seek, 3 refresh pairs, target 512 MiB, cgroup 1 GiB, one repetition. stock is `rss` with a 512 MiB cache; budgets-m64 is a 448 MiB cache, a 64 MiB memtable and a pool of 2 compaction jobs. Tags `v36-t512-c512` and `v36-t512-c448-m64-budgets`.
- **Images, `images-v36` (dbgen keys).** native-A 110.7 GB, merged-index-A 55.2 GB, before [the size comparison's exclusion](#the-size-comparisons-exclusion). The first native load failed: its compaction did not drain within the default 3,600 s. `--complete-images` reloaded it alone with `--compaction-timeout-secs 21600`, where the drain took 5,184 s, and kept the merged-index image of the first build. The load times are not comparable: the two loads had different caches and concurrency.

### Which mode wins each combination (version 36)

All pilots below completed, qualified in both modes, and recorded no errors. A cell names the mode with the lower p50, then how far below the other mode's p50 it is; "level" means within 5%. Refreshes 2 and later.

| Keys | K | Arm | View RF1 | View RF2 | View verdict | Base (amortized) RF1 / RF2 |
| --- | ---: | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | merged-index, 49% | merged-index, 58% | **merged-index** | level / native 38% |
| dbgen | 10 | budgets-m64 | merged-index, 49% | merged-index, 57% | **merged-index** | native 8% / native 34% |
| dbgen | 100 | stock | merged-index, 49% | merged-index, 61% | **merged-index** | native 6% / native 28% |
| dbgen | 100 | budgets-m64 | merged-index, 49% | merged-index, 59% | **merged-index** | native 12% / native 30% |
| dbgen | 1,000 | stock | merged-index, 47% | merged-index, 60% | **merged-index** | level / native 22% |
| dbgen | 1,000 | budgets-m64 | merged-index, 43% | merged-index, 56% | **merged-index** | native 9% / native 33% |

- **A transaction grows with K, a refresh does not.** The three K split the same 15,000 orders per refresh into about 6,000, 735 and 75 transactions, so p50 compares modes within one K.
- **Limits.** One repetition, clustered customers only. Version 28 measured three views on another machine, so the shift from it is not attributed to a cause.

### Details of the version 36 pilots

**The view circuit (`ivm_ms` per transaction, ms, p50 / p95 / p99), refreshes 2 and later, with base `base_ms` p50 (amortized) last:**

| Keys | K | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index | base p50 RF1 / RF2, native | base p50 RF1 / RF2, merged-index |
| --- | ---: | --- | --- | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | 48.04 / 64.26 / 73.60 | 24.47 / 37.66 / 43.56 | 57.98 / 83.71 / 191.40 | 24.28 / 36.73 / 42.29 | 8.94 / 14.46 | 9.09 / 23.30 |
| dbgen | 10 | budgets-m64 | 16.21 / 18.72 / 20.04 | 8.21 / 10.71 / 11.75 | 21.57 / 26.77 / 29.19 | 9.25 / 12.30 / 13.78 | 8.33 / 13.85 | 9.08 / 20.92 |
| dbgen | 100 | stock | 106.91 / 117.46 / 122.76 | 54.44 / 65.01 / 70.86 | 171.22 / 195.10 / 208.26 | 66.76 / 78.98 / 84.19 | 24.20 / 30.91 | 25.86 / 42.90 |
| dbgen | 100 | budgets-m64 | 54.11 / 60.97 / 65.18 | 27.59 / 32.81 / 35.74 | 99.56 / 113.26 / 121.33 | 40.71 / 47.53 / 51.80 | 22.63 / 31.83 | 25.72 / 45.30 |
| dbgen | 1,000 | stock | 515.26 / 546.90 / 563.09 | 275.23 / 295.25 / 302.89 | 1038.40 / 1157.54 / 1222.11 | 419.09 / 454.60 / 479.09 | 184.18 / 199.66 | 189.01 / 257.26 |
| dbgen | 1,000 | budgets-m64 | 379.28 / 427.42 / 441.22 | 217.03 / 236.58 / 243.59 | 819.36 / 869.49 / 926.70 | 359.72 / 384.36 / 392.21 | 171.88 / 189.42 | 188.86 / 281.26 |

**Reads per transaction** (`compare_arms.py`). The scan's reads are shared by the ten views.

| Keys | K | Arm | worker device reads, native RF1 / RF2 | worker device reads, merged-index RF1 / RF2 | index per-run seeks RF1 / RF2 | runs skipped by the filter RF1 / RF2 | index device reads RF1 / RF2 |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | 93.5 / 149.6 | 37.5 / 98.9 | 2.2 / 5.3 | 9.6 / 24.7 | 12.00 / 8.91 |
| dbgen | 10 | budgets-m64 | 46.1 / 87.1 | 32.0 / 71.9 | 3.2 / 7.7 | 3.2 / 8.1 | 6.16 / 6.19 |
| dbgen | 100 | stock | 378.4 / 681.3 | 137.8 / 205.4 | 12.0 / 43.2 | 56.9 / 193.8 | 47.73 / 67.96 |
| dbgen | 100 | budgets-m64 | 215.2 / 427.5 | 117.7 / 180.1 | 17.4 / 63.5 | 17.8 / 67.4 | 33.87 / 51.26 |
| dbgen | 1,000 | stock | 2313.3 / 4569.9 | 1030.9 / 1140.0 | 108.7 / 421.3 | 441.6 / 1776.1 | 346.76 / 845.43 |
| dbgen | 1,000 | budgets-m64 | 1867.4 / 3716.7 | 961.1 / 1040.1 | 156.3 / 600.4 | 213.0 / 910.1 | 309.58 / 671.70 |

**Pressure and memory** (after each refresh; window peak / end RSS, MiB).

| Keys | K | Arm | Mode | Pressure | Merges (merger real time) | RSS peak / end |
| --- | ---: | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | native | critical × 5 | 90,437 (3435 s) | 933 / 904 |
| dbgen | 10 | stock | merged-index | critical × 5 | 36,964 (2120 s) | 828 / 792 |
| dbgen | 10 | budgets-m64 | native | critical × 5 | 18 (44 s) | 903 / 878 |
| dbgen | 10 | budgets-m64 | merged-index | critical × 5 | 6 (27 s) | 788 / 758 |
| dbgen | 100 | stock | native | critical × 5 | 17,607 (771 s) | 836 / 823 |
| dbgen | 100 | stock | merged-index | critical × 5 | 6,636 (502 s) | 770 / 748 |
| dbgen | 100 | budgets-m64 | native | critical × 5 | 21 (58 s) | 849 / 820 |
| dbgen | 100 | budgets-m64 | merged-index | critical × 5 | 6 (25 s) | 725 / 712 |
| dbgen | 1,000 | stock | native | critical × 5 | 2,189 (167 s) | 794 / 761 |
| dbgen | 1,000 | stock | merged-index | critical × 5 | 757 (166 s) | 714 / 685 |
| dbgen | 1,000 | budgets-m64 | native | critical × 5 | 21 (56 s) | 817 / 806 |
| dbgen | 1,000 | budgets-m64 | merged-index | critical × 5 | 8 (34 s) | 700 / 649 |

### The diagnostics reruns at version 36

**Writes by kind** (`spill_kinds.py` on the `--diagnostics` reruns, which run in an 8 GiB cgroup, so their timings are not the timed pilots' and are not reported). KiB per transaction in the window, which has 36,170 transactions. "—" means no file of that kind.

| Keys, layout | Arm | Mode | view compaction | view memtable flush | base compaction | base memtable flush | files in the window |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| dbgen, clustered | budgets-m64 | native | 23.6 | 14.1 | 1.2 | 2.2 | 258 |
| dbgen, clustered | budgets-m64 | merged-index | 13.5 | 5.2 | — | 1.9 | 63 |

- **The view circuit writes 18.7 KiB per transaction with the merged index and 37.7 KiB natively,** 50% less. The base tables write 1.9 and 3.4 KiB.
- **No insert spilled and no file was built during a step** in either mode under budgets: every file is a memtable flush or a compaction output.
- **The process RSS peak** of the rerun was 6.4 GB native and 3.9 GB merged-index.

**The dbgen stock rerun failed** (2026-12-23, 8 GiB cgroup): native filled the 368 GB partition after it had reported two of its six refreshes. The files it had written, 673,000 of them and 58.4 GB, were all still in its storage directory, beside the 110.7 GB image copy, whereas the timed native run of the same arm wrote 75.5 GB in its window and grew by 9 GB. Why a `--diagnostics` run keeps them is not known. Its process RSS after the first refresh was 1.94 GB, against 0.93 GB in the timed run.

### Disk space at version 36 (dbgen keys)

Measured on `images-v36` with `image_space.py`, before any refresh. GB, the sum of run files.

| Part | native | merged-index |
| --- | ---: | ---: |
| View operators' state (native: the operators' traces; merged-index: the traces above the trie pipeline) | 67.10 | 9.04 |
| Merged index | — | 6.79 |
| **State that maintains the views** | **67.10** | **15.82** |
| Materialized views (ten) | 23.90 | 23.91 |
| Base tables | 15.42 | 15.43 |
| **Total compared** | **106.42** | **55.16** |
| Left out of the comparison (below) | 4.30 | — |
| Total on disk | 110.72 | 55.16 |

- **The state that maintains the views is 76% smaller in the merged-index mode**, and the whole image 48% smaller.
- **Left out** ([the exclusion](#the-size-comparisons-exclusion)): the four native traces that only a Nation or Region delta reads, `0-c1-193` (`SL` by `s_nationkey`, 3.92 GB), `0-c1-127` (`Customer` by `c_nationkey`, 0.38 GB), and `0-c1-161` and `0-c1-166` (Region and Nation, under 1 MB). Their ids were resolved by `trace_inventory.py` at SF 0.01 on this host, for the same circuit.
- **The merged-index mode's largest trace above the trie pipeline** is `0-c1-104`, the stored `W` that `V5`, `V7` and `V8` share: 7.04 GB, more than the index itself.
- **Not like-for-like in columns.** COL's payloads carry the columns of all eleven COL queries; native holds only those of the ten views.

## Version 28: the clustered K = 10 pilots, V3, V12 and V4 (2026-12-10)

**Settings.**
- **The pilots:** stock and budgets-m64 × {dbgen, uuid order keys}, clustered customers only, 4 combinations ([decided 2026-12-09](DECISIONS.md#2026-12-09-the-version-28-cross-runs-clustered-customers-only)). No `--diagnostics` reruns ([Pending](#pending-linux-campaign), item 4).
- **Host.** The fourth Linux host (from 2026-12-09), the same CloudLab hardware as the third: Cisco UCS C220 M5, Xeon Silver 4114, 40 cores, 187 GiB, Intel SSDSC2BB48 SSD (ext4, 512-byte sectors), Ubuntu kernel 6.8.0. It is a different machine from version 27's; its raw artifacts go with it, and the tables here are the record.
- **Code and images.** Revision `37c004ea1`, a clean checkout, measurement version 28, image sources digest `e91955cf5acb…`. `images-v28`: native-A and merged-index-A 30.9 GB each; `images-v28-uuid`: 31.1 GB each.
- **Run settings.** As version 27: A-seek, K = 10, 3 refresh pairs, target 512 MiB, cgroup 1 GiB, one repetition. stock is `rss` with a 512 MiB cache; budgets-m64 is a 448 MiB cache, a 64 MiB memtable and a pool of 2 compaction jobs. A script outside the checkout ran `linux/run-pilot.sh clustered 10` four times, tags `v28-t512-c512`, `v28-t512-c448-m64-budgets`, `v28-uuid-t512-c512` and `v28-uuid-t512-c448-m64-budgets`.
- **What the views are.** `views_ms`, and so `ivm_ms`, times `V3`, `V12` and `V4` together. Compare modes within version 28.

### Which mode wins each combination (version 28)

All 4 timed pilots completed, qualified in both modes, and recorded no errors. A cell names the mode with the lower p50, then how far below the other mode's p50 it is; "level" means within 5%. Refreshes 2 and later.

| Keys | Arm | View RF1 | View RF2 | View verdict | Base (amortized) RF1 / RF2 |
| --- | --- | --- | --- | --- | --- |
| dbgen | stock | native, 62% | native, 58% | **native** | native 14% / native 61% |
| dbgen | budgets-m64 | native, 19% | level | native RF1 | level / native 50% |
| uuid | stock | merged-index, 26% | merged-index, 55% | **merged-index** | native 21% / native 57% |
| uuid | budgets-m64 | level | merged-index, 65% | **merged-index** | native 12% / native 52% |

- **With dbgen keys native wins RF1 under both arms and RF2 under stock.** Under budgets RF2 is level (2.55 against 2.56 ms); at version 27 the merged index won it by 12%.
- **With uuid keys the merged index wins RF2 under both arms**, as at version 27, and RF1 under stock.
- **Native wins the base RF2 everywhere**, by 50 to 61%, since index upkeep is base work.
- **Limits.** One repetition at K = 10, clustered customers only.

### Against the version 27 clustered cells

Between the two, `V4` joined the view circuit and the scan, and the host changed (same hardware type, another machine). The shifts are measured; their cause is not ([Pending](#pending-linux-campaign), item 2).

**View p50** (`ivm_ms`, ms, version 27 → 28, RF1 / RF2):

| Keys | Arm | native | merged-index |
| --- | --- | --- | --- |
| dbgen | stock | 3.81 → 2.89 (−24%) / 2.13 → 2.83 (+33%) | 5.77 → 7.55 (+31%) / 4.84 → 6.69 (+38%) |
| dbgen | budgets-m64 | 2.23 → 2.35 (+5%) / 2.28 → 2.55 (+12%) | 2.40 → 2.90 (+21%) / 2.00 → 2.56 (+28%) |
| uuid | stock | 7.72 → 11.52 (+49%) / 12.00 → 17.90 (+49%) | 5.48 → 8.52 (+55%) / 4.99 → 8.02 (+61%) |
| uuid | budgets-m64 | 2.46 → 2.92 (+19%) / 6.28 → 9.27 (+48%) | 2.43 → 3.07 (+26%) / 2.42 → 3.23 (+33%) |

- **The merged index's p50 grew more than native's in 7 of 8 refresh cells;** the exception is uuid budgets RF2. With `V12` (version 23 → 27) it was the other way under budgets.
- **What each mode does for `V4`, from the code; the cost of each part is not measured.** Native keeps `V4`'s state in two traces ([disk space](#disk-space-at-version-28)) and its operators read them. The merged index keeps no `V4` state. In the one scan, its hook opens each order that `N⁺` requests or `ΔO` touches and counts the order's late lines before and after from their decoded payloads (`Q4Query::visit` in `merged-index-col/src/q4.rs`), and three more readers build partner runs. So `V4` adds work to every transaction's scan, where native adds reads of maintained state. `V12`'s two readers, by contrast, added no hook.
- **Native's dbgen stock RF1 fell 24%** while it took on a view. As with its RF2 drop from version 23 to 27, these artifacts do not explain it.

### Details of the version 28 pilots

**The view circuit (`ivm_ms` per transaction, ms, p50 / p95 / p99), refreshes 2 and later, with base `base_ms` p50 (amortized) last:**

| Keys | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index | base p50 RF1 / RF2, native | base p50 RF1 / RF2, merged-index |
| --- | --- | --- | --- | --- | --- | --- | --- |
| dbgen | stock | 2.89 / 10.87 / 13.08 | 7.55 / 11.87 / 14.08 | 2.83 / 11.13 / 13.69 | 6.69 / 10.47 / 12.12 | 3.25 / 6.30 | 3.78 / 16.07 |
| dbgen | budgets-m64 | 2.35 / 2.55 / 2.64 | 2.90 / 3.71 / 4.61 | 2.55 / 3.03 / 3.57 | 2.56 / 3.59 / 4.14 | 2.98 / 6.30 | 3.02 / 12.53 |
| uuid | stock | 11.52 / 16.87 / 19.95 | 8.52 / 14.90 / 17.28 | 17.90 / 25.66 / 30.15 | 8.02 / 14.13 / 16.43 | 11.58 / 11.86 | 14.71 / 27.29 |
| uuid | budgets-m64 | 2.92 / 4.44 / 5.40 | 3.07 / 4.06 / 5.01 | 9.27 / 13.54 / 16.30 | 3.23 / 4.65 / 5.43 | 5.35 / 8.21 | 6.08 / 17.06 |

**Reads per transaction** (`compare_arms.py`). The scan's reads are shared by the three views.

| Keys | Arm | worker device reads, native RF1 / RF2 | worker device reads, merged-index RF1 / RF2 | index per-run seeks RF1 / RF2 | runs skipped by the filter RF1 / RF2 | index device reads RF1 / RF2 |
| --- | --- | --- | --- | --- | --- | --- |
| dbgen | stock | 10.7 / 25.2 | 10.0 / 64.1 | 2.5 / 6.3 | 7.9 / 23.6 | 6.75 / 1.53 |
| dbgen | budgets-m64 | 10.0 / 23.0 | 10.0 / 40.4 | 3.5 / 8.4 | 2.0 / 4.0 | 4.12 / 1.33 |
| uuid | stock | 68.6 / 95.9 | 50.4 / 90.1 | 2.6 / 6.6 | 7.8 / 24.0 | 7.13 / 3.03 |
| uuid | budgets-m64 | 22.4 / 53.7 | 23.5 / 59.1 | 3.6 / 8.8 | 2.0 / 5.3 | 4.38 / 2.66 |

**Readers per view** (merged-index runs, per transaction: requests, entries filtered, keys kept, values taken). The counters are identical in all four pilots, so one row per phase is shown. `V3`'s and `V12`'s equal version 27's clustered rows.

| Phase | V3 C+ | V3 O- | V3 J+ | V3 L- | V12 O+ | V12 L- | V4 N+ | V4 D- | V4 O+ |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| RF1 | 1.0 / 0 / 1.0 / 1.0 | 0 / 0 / 0 / 0 | 2.5 / 0 / 2.5 / 2.5 | 2.5 / 0 / 0 / 0 | 0.9 / 8.8 / 0.9 / 0.9 | 2.5 / 0 / 0 / 0 | 2.3 / 3.7 / 2.3 / 2.3 | 2.5 / 0 / 0 / 0 | 2.3 / 3.7 / 2.3 / 2.3 |
| RF2 | 2.5 / 0 / 2.5 / 2.5 | 0 / 0 / 0 / 0 | 2.5 / 0 / 0 / 0 | 2.5 / 0 / 10.0 / 10.0 | 0.9 / 8.8 / 0.9 / 1.9 | 2.5 / 0 / 10.0 / 10.0 | 2.3 / 3.7 / 0 / 0 | 2.5 / 0 / 2.3 / 2.3 | 2.3 / 3.7 / 2.3 / 4.6 |

`V4`'s counters are what the workload implies: `N⁺` and `O⁺` request the 2.3 orders per transaction that have a late line in `ΔL`, and filter the 3.7 `ΔL` entries that are not late. In RF1 the orders are new, so `D⁻` keeps none and `N⁺` keeps each. In RF2 the orders are deleted, so `N⁺` keeps none (count 0 after) and `D⁻` keeps each.

**Pressure and memory** (after each refresh; window peak / end RSS, MiB).

| Keys | Arm | Mode | Pressure | Merges (merger real time) | RSS peak / end |
| --- | --- | --- | --- | --- | --- |
| dbgen | stock | native | low low low critical critical | 45,411 (730 s) | 710 / 705 |
| dbgen | stock | merged-index | critical × 5 | 22,711 (1082 s) | 752 / 739 |
| dbgen | budgets-m64 | native | low × 5 | 2 (37 s) | 350 / 296 |
| dbgen | budgets-m64 | merged-index | critical × 5 | 2 (36 s) | 723 / 694 |
| uuid | stock | native | critical × 5 | 47,309 (1359 s) | 711 / 692 |
| uuid | stock | merged-index | critical × 5 | 24,094 (1209 s) | 751 / 722 |
| uuid | budgets-m64 | native | critical × 5 | 1 (6 s) | 683 / 638 |
| uuid | budgets-m64 | merged-index | critical × 5 | 3 (61 s) | 707 / 686 |

Under stock, native completed 45,411 and 47,309 merges against version 27's 33,464 and 35,039 (clustered dbgen and uuid); the merged index 22,711 and 24,094 against 18,973 and 19,738.

## Disk space at version 28

Each figure below is either **measured** on `images-v28` (dbgen keys), from the block statistics of each layer file attributed to its trace through the checkpoint's spine metadata, or **modelled**, as rows × bytes per item. The two sources of bytes per item:
- **Native** traces hold rkyv-archived items; their sizes were taken by serializing real items through DBSP's serializer (`dbsp::storage::file::to_bytes`). They match the measured value levels within 1 to 2%.
- **The merged index** holds the packed encoding (`crates/fxp/src/dbsp_impl.rs`, `crates/sqllib/src/packed_field.rs`), whose widths are computed from the types and the average string lengths of the dbgen `.tbl` files.

To reproduce the measured columns: `python3 image_space.py --runs <pilot>/runs <images>/native-A <images>/merged-index-A`, after building `layer_blocks` ([handoff](LINUX-HANDOFF.md#disk-space-of-an-image)). `layer_blocks`'s test `archived_items_have_the_sizes_the_space_model_uses` pins the native bytes per item of the model; `merged-index-col`'s `packed_payloads_have_golden_bytes` pins the packed encoding.

**Measured, by part.** The base tables (14.88 GB: `Lineitem` 11.59, `Orders` 2.87, `Customer` 0.43) and the materialized views (9.23 GB: `V3` 8.21, `V4` 0.59, `V12` 0.43) are the same in both images. What differs is how each mode holds the views' partner state:

| Native trace (operator) | Used by | Key rows × B | Value rows × B | Measured GB | Model GB |
| --- | --- | --- | --- | ---: | ---: |
| `Lineitem` by `l_orderkey`, `V3`'s columns | `V3` | 15.00 M × 11.8 | 59.99 M × 64.5 | 4.106 | 4.00 |
| `J` (`Orders` ⋈ `Customer`) by `o_orderkey` | `V3` | 15.00 M × 11.0 | 15.00 M × 40.4 | 0.785 | 0.77 |
| `Orders` by `o_orderkey`, `(o_orderpriority, o_orderdate)` (`s10`) | `V12`, `V4` | 15.00 M × 11.0 | 15.00 M × 32.3 | 0.661 | 0.65 |
| `Orders` by `o_custkey` | `V3` | 3.15 M × 11.0 | 15.00 M × 24.2 | 0.400 | 0.40 |
| σ(`Lineitem`) by `l_orderkey` | `V12` | 5.70 M × 11.0 | 7.19 M × 32.3 | 0.304 | 0.29 |
| `D`, the upsert's output, which the join also reads (orders with a late line) | `V4` | 13.75 M × 11.0 | 13.75 M × 8.0 | 0.271 | 0.26 |
| The aggregate's input integral: each order's late-line count, as the weight of a key-only row | `V4` | 13.75 M × 16.1 | — | 0.230 | 0.22 |
| `Customer` by `c_custkey` | `V3` | 1.50 M × 11.0 | 1.50 M × 24.2 | 0.057 | 0.05 |
| **Total** | | | | **6.81** | **6.64** |

| Merged index relation | Packed payload, B | Value item, B (+1 length, +8 weight, +2 offset) | Rows × (item + 13.1 B key) | Model GB |
| --- | ---: | ---: | --- | ---: |
| `Lineitem`, 10 columns | 53.3 | 64.3 | 59.99 M × 77.4 | 4.64 |
| `Orders`, 6 columns | 76.9 (49.5 of it `o_comment`) | 87.9 | 15.00 M × 101.0 | 1.52 |
| `Customer`, 7 columns | 160.5 (73.5 of it `c_comment`) | 171.5 | 1.50 M × 184.6 | 0.28 |
| **Total**, with 0.20 GB of index blocks (measured) | | | 76.49 M | **6.64** (measured **6.79**) |

The merged index measured 76,486,052 entries, 13.1 B per key and 72.9 B per value (the model's mean value item is 71.0 B). In both modes the remainder is index blocks, Bloom filters and sector padding.

**Why the totals are close.** The largest term is the 60 M line items, and it costs about the same per line in both modes:
- **Native** stores 4 columns per line (`l_linenumber`, `l_extendedprice`, `l_discount`, `l_shipdate`) in a 64-byte item. Its two decimals are archived as 16 bytes each, aligned to 16.
- **The merged index** stores 10 columns per line in about 64 bytes, its decimals packed into 8 and 2 bytes. Its key costs 13.1 B per line, where native's `Lineitem` trace shares one 11-byte order key among an order's four lines.

The smaller terms roughly cancel. Native keeps three narrow copies of `Orders` against the merged index's one wide one; native keeps the σ(`Lineitem`) copy and `D`, while the merged index keeps `Customer`'s full columns. The closeness is therefore specific to this mix of views and this encoding, not a general convergence.

**Not like-for-like.** COL's payloads carry the columns of all eleven COL queries ([decided 2026-12-03](../../../docs/design/merged-index/decisions.md#2026-12-03-col-owns-its-schema-the-union-of-its-eleven-queries-columns)); native's view circuit holds only those of `V3`, `V12` and `V4`. Modelled, the columns that no current view reads take about 2.7 GB of the merged index:

| Relation | Columns no current view reads | Packed B per row | Rows | Model GB |
| --- | --- | ---: | ---: | ---: |
| `Lineitem` | `l_partkey`, `l_suppkey`, `l_quantity`, `l_returnflag` | 26 | 59.99 M | 1.56 |
| `Orders` | `o_comment` | 49.5 | 15.00 M | 0.74 |
| `Orders` | `o_orderstatus`, `o_totalprice` | 10 | 15.00 M | 0.15 |
| `Customer` | `c_name`, `c_address`, `c_nationkey`, `c_phone`, `c_acctbal` | 77 | 1.50 M | 0.12 |
| `Customer` | `c_comment` | 73.5 | 1.50 M | 0.11 |
| **Total** | | | | **2.68** |

A COL that held only the three views' columns would take about 4.1 GB by this model, against native's 6.81 GB measured. That is not measured; a narrowed build would measure it ([Pending](#pending-linux-campaign), item 3).

**As views are added.** The merged index's size stays fixed until a query needs a column COL lacks, which none of the eleven COL queries does. Native grows with each view's operator state, measured from the traces above:
- `V3` owns 5.35 GB.
- `V12` added 0.97 GB (σ(`Lineitem`) and `s10`).
- `V4` added 0.50 GB (the aggregate's input integral and `D`), since it shares `s10` with `V12`.
- `V10` adds five native traces (version 29, not measured): `σ(L)` by `o_orderkey`, `N`, `C` by `c_nationkey` (excluded from comparisons, [above](#the-size-comparisons-exclusion)), and `LO` and `NC` by `o_custkey` and `c_custkey`. The bytes per row of one item of each are pinned in `layer_blocks`' test (64, 24, 240, 64 and 240 B, with the dbgen average string lengths); the rows and so the sizes of an image are to be measured.

## Version 27: the K = 10 cross, V3 and V12 (2026-12-08)

**Settings.**
- **The cross:** stock and budgets-m64 × {dbgen, uuid order keys} × {clustered, scattered}, 8 combinations ([decided 2026-12-04](DECISIONS.md#2026-12-04-the-memtable-is-64-mib-the-matrix-runs-the-full-k--10-cross-first), rerun at version 27 per [2026-12-07](DECISIONS.md#2026-12-07-the-directory-is-col-ivm-and-the-k--10-cross-reruns-at-version-27)).
- **Host.** The third Linux host, CloudLab `c220g5-120125` (Ubuntu, kernel 6.8.0, 40 cores, 187 GiB, Intel SSDSC2BB48 SSD, Toshiba AL14SEB120N hard disk, 512-byte sectors). It expires on 2026-12-08 at 19:10 UTC, and its raw artifacts go with it; the tables here are the record. The version 23 cross ran on another node.
- **Code and images.** Revision `909bf06cd`, a clean checkout, measurement version 27, image sources digest `e0b24256d5a4…`. The images are `images-v27` and `images-v27-uuid`, built on this host. In `images-v27`, native-A is 29.7 GB and merged-index-A 30.3 GB (version 23: about 19.5 and 17.4 GB).
- **Run settings.** A-seek, K = 10, 3 refresh pairs, target 512 MiB, cgroup 1 GiB, one repetition. stock is `rss` with a 512 MiB cache. budgets is a 448 MiB cache with a 64 MiB memtable and a pool of 2 compaction jobs.
- **Arms files.** `linux/arms/memory-model-2026-12-03.txt` and `k10-cross-uuid-2026-12-04.txt`, retagged locally to `v27-*`. A script outside the checkout ran the 8 timed pilots first, then the `--diagnostics` reruns.
- **Against version 23.** `views_ms`, and so `ivm_ms`, times `V3` and `V12` together, and the payloads are COL's full columns. Compare verdicts within each version, as [below](#against-the-version-23-cross); a millisecond difference between the versions mixes several changes.

### Which mode wins each combination

All 8 timed pilots completed, qualified in both modes, and passed `report_problems` with no errors. A cell names the mode with the lower p50, then how far below the other mode's p50 it is. "Level" means within 5%. The view columns come from `ivm_ms`, which covers `V3` and `V12` together, and the base column from `base_ms`, amortized; both are in the table below.

| Keys, layout | Arm | View RF1 | View RF2 | View verdict | Base (amortized) RF1 / RF2 |
| --- | --- | --- | --- | --- | --- |
| dbgen, clustered | stock | native, 34% | native, 56% | **native** | native 31% / native 62% |
| dbgen, clustered | budgets-m64 | native, 7% | merged-index, 12% | split | level / native 44% |
| dbgen, scattered | stock | native, 50% | native, 53% | **native** | native 22% / native 63% |
| dbgen, scattered | budgets-m64 | native, 44% | merged-index, 10% | split | level / native 40% |
| uuid, clustered | stock | merged-index, 29% | merged-index, 58% | **merged-index** | level / native 47% |
| uuid, clustered | budgets-m64 | level | merged-index, 61% | **merged-index** | native 7% / native 46% |
| uuid, scattered | stock | merged-index, 12% | merged-index, 59% | **merged-index** | merged-index 18% / native 55% |
| uuid, scattered | budgets-m64 | native, 48% | merged-index, 58% | split | level / native 50% |

- **With dbgen keys, native wins the view under stock.** Under budgets, native wins RF1 and the merged index wins RF2 by 10 to 12%.
- **With uuid keys, the merged index wins RF2 everywhere, by 58 to 61%.** RF1 depends on the arm and the layout. Under stock the merged index wins it (by 29% clustered, 12% scattered). Under budgets RF1 is level when clustered, and native wins it by 48% when scattered.
- **Native wins the base RF2 in every combination,** by 40 to 63%, since index upkeep is base work. The base RF1 is level or close in most combinations. The merged index wins it only in uuid scattered stock, by 18%.
- **Budgets lowers the view's p95 in all 16 cells** (8 combinations × 2 modes). The p50 falls in 14 of 16. The exceptions are native RF2 with dbgen keys: 2.13 → 2.28 ms clustered, and 2.23 → 2.22 ms scattered (level).
- **The view readers** do the same work in every combination of a layout. Only `V3.C+` in RF1 differs: 1.0 requests per transaction clustered against 2.5 scattered. `V12.O+` filters 8.8 entries per transaction in every combination.
- **Limits.** These verdicts rest on one repetition at K = 10. A pilot is evidence, not a campaign (`--runs 3` is undecided).

### Against the version 23 cross

The [version 23 cross](NARROW-PAYLOAD-RESULTS.md#memory-model-the-k--10-cross-2026-12-05) (2026-12-05) ran the same 8 combinations, maintaining `V3` alone over narrow payloads. Between the two, four things changed: wide payloads (version 25), `Dlt` as a source of the scan (26), `V12` in the view circuit and the scan (27), and the host. So the shifts below are measured, but their cause is not: no run separates `V12` from the rest ([Pending](#pending-linux-campaign), item 2).

**Verdict shifts** (view p50; "level" means within 5%):

| Keys, layout | Arm | Version 23 (`V3`) | Version 27 (`V3` + `V12`) |
| --- | --- | --- | --- |
| dbgen, clustered | stock | split: native RF1 18%, merged-index RF2 17% | **native**: RF1 34%, RF2 56% |
| dbgen, clustered | budgets-m64 | **native**: RF1 28%, RF2 10% | split: native RF1 7%, merged-index RF2 12% |
| dbgen, scattered | stock | **native**: RF1 46%, RF2 level | **native**: RF1 50%, RF2 53% |
| dbgen, scattered | budgets-m64 | **native**: RF1 50%, RF2 level | split: native RF1 44%, merged-index RF2 10% |
| uuid, clustered | stock | **merged-index**: RF1 24%, RF2 60% | **merged-index**: RF1 29%, RF2 58% |
| uuid, clustered | budgets-m64 | split: native RF1 32%, merged-index RF2 57% | **merged-index**: RF1 level, RF2 61% |
| uuid, scattered | stock | **merged-index**: RF1 level, RF2 57% | **merged-index**: RF1 12%, RF2 59% |
| uuid, scattered | budgets-m64 | split: native RF1 52%, merged-index RF2 50% | split: native RF1 48%, merged-index RF2 58% |

**How each mode's view p50 moved** (version 23 → 27, ms, RF1 / RF2):

| Keys, layout | Arm | native | merged-index |
| --- | --- | --- | --- |
| dbgen, clustered | stock | 3.07 → 3.81 (+24%) / 3.60 → 2.13 (−41%) | 3.73 → 5.77 (+55%) / 2.99 → 4.84 (+62%) |
| dbgen, scattered | stock | 3.10 → 3.76 (+21%) / 3.49 → 2.23 (−36%) | 5.76 → 7.59 (+32%) / 3.40 → 4.72 (+39%) |
| uuid, clustered | stock | 5.10 → 7.72 (+51%) / 8.23 → 12.00 (+46%) | 3.86 → 5.48 (+42%) / 3.27 → 4.99 (+53%) |
| uuid, scattered | stock | 5.43 → 8.35 (+54%) / 7.83 → 12.05 (+54%) | 5.40 → 7.38 (+37%) / 3.36 → 4.94 (+47%) |
| dbgen, clustered | budgets-m64 | 1.57 → 2.23 (+42%) / 1.65 → 2.28 (+38%) | 2.18 → 2.40 (+10%) / 1.83 → 2.00 (+9%) |
| dbgen, scattered | budgets-m64 | 1.81 → 2.24 (+24%) / 1.85 → 2.22 (+20%) | 3.62 → 3.97 (+10%) / 1.86 → 1.99 (+7%) |
| uuid, clustered | budgets-m64 | 1.34 → 2.46 (+84%) / 3.89 → 6.28 (+61%) | 1.96 → 2.43 (+24%) / 1.68 → 2.42 (+44%) |
| uuid, scattered | budgets-m64 | 1.82 → 2.19 (+20%) / 4.10 → 5.89 (+44%) | 3.76 → 4.19 (+11%) / 2.03 → 2.45 (+21%) |

- **Under budgets the merged index's view grew less than native's in all 8 refresh cells:** 7 to 44% against 20 to 84%. That is what moved the dbgen RF2 verdicts to the merged index and closed uuid clustered RF1. It fits the design: native maintains `V12` with its own joins and two more indexes and traces, while the merged index serves it from the same COL scan with two more readers. The runs show the difference, not its cause.
- **Under stock with dbgen keys the merged index's view grew 32 to 62%,** and native's RF2 p50 fell 36 to 41% while its p95 rose (6.26 → 8.13 ms clustered). A lower median with more work is not explained by these artifacts, so treat the two dbgen stock RF2 flips with caution until a repetition or the isolating run.
- **Under stock with uuid keys** both modes grew 37 to 54%; the merged index grew less in 3 of 4 cells, and the verdicts held.
- **The base barely moved.** Native wins the base RF2 everywhere in both versions (48 to 64% at version 23, 40 to 63% at version 27); the base RF1 stays level or close.
- **Budgets still lowers the view's tail in both modes,** as at version 23: p95 in all 16 cells.

### Details of the version 27 cross

**The view circuit (`ivm_ms` per transaction, ms, p50 / p95 / p99), refreshes 2 and later, with base `base_ms` p50 (amortized) last:**

| Keys, layout | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index | base p50 RF1 / RF2, native | base p50 RF1 / RF2, merged-index |
| --- | --- | --- | --- | --- | --- | --- | --- |
| dbgen, clustered | stock | 3.81 / 7.84 / 9.62 | 5.77 / 9.76 / 12.02 | 2.13 / 8.13 / 9.92 | 4.84 / 7.99 / 9.72 | 2.94 / 6.52 | 4.27 / 17.32 |
| dbgen, clustered | budgets-m64 | 2.23 / 2.51 / 2.61 | 2.40 / 3.34 / 4.91 | 2.28 / 2.87 / 3.40 | 2.00 / 3.00 / 3.55 | 3.16 / 7.04 | 3.10 / 12.68 |
| dbgen, scattered | stock | 3.76 / 8.99 / 11.09 | 7.59 / 11.98 / 15.21 | 2.23 / 9.20 / 11.54 | 4.72 / 7.61 / 9.27 | 3.10 / 6.60 | 3.96 / 17.85 |
| dbgen, scattered | budgets-m64 | 2.24 / 2.62 / 2.80 | 3.97 / 6.08 / 7.44 | 2.22 / 2.74 / 3.14 | 1.99 / 2.96 / 3.46 | 3.33 / 7.20 | 3.20 / 12.10 |
| uuid, clustered | stock | 7.72 / 12.43 / 15.31 | 5.48 / 8.77 / 10.91 | 12.00 / 18.53 / 22.20 | 4.99 / 7.84 / 9.61 | 11.85 / 12.15 | 12.39 / 22.75 |
| uuid, clustered | budgets-m64 | 2.46 / 3.39 / 4.02 | 2.43 / 3.34 / 4.49 | 6.28 / 9.13 / 10.81 | 2.42 / 3.72 / 4.41 | 5.38 / 8.84 | 5.80 / 16.47 |
| uuid, scattered | stock | 8.35 / 13.12 / 15.91 | 7.38 / 11.21 / 13.51 | 12.05 / 18.40 / 22.14 | 4.94 / 7.63 / 9.14 | 11.50 / 12.09 | 9.46 / 26.90 |
| uuid, scattered | budgets-m64 | 2.19 / 3.12 / 3.66 | 4.19 / 6.63 / 8.26 | 5.89 / 8.81 / 10.67 | 2.45 / 3.79 / 4.62 | 6.08 / 8.69 | 6.15 / 17.40 |

**Reads per transaction** (`compare_arms.py`). The scan's reads are shared by both views.

| Keys, layout | Arm | worker device reads, native RF1 / RF2 | worker device reads, merged-index RF1 / RF2 | index per-run seeks RF1 / RF2 | runs skipped by the filter RF1 / RF2 | index device reads RF1 / RF2 |
| --- | --- | --- | --- | --- | --- | --- |
| dbgen, clustered | stock | 10.7 / 25.9 | 10.0 / 64.0 | 2.5 / 6.3 | 7.8 / 23.7 | 6.34 / 1.54 |
| dbgen, clustered | budgets-m64 | 10.0 / 24.2 | 10.0 / 40.9 | 3.5 / 8.4 | 1.9 / 4.0 | 4.12 / 1.33 |
| dbgen, scattered | stock | 11.2 / 25.6 | 10.0 / 70.6 | 5.9 / 6.0 | 25.7 / 22.4 | 14.10 / 1.54 |
| dbgen, scattered | budgets-m64 | 10.0 / 24.0 | 10.0 / 40.9 | 8.3 / 8.4 | 5.1 / 4.0 | 9.74 / 1.33 |
| uuid, clustered | stock | 61.4 / 78.4 | 50.5 / 90.0 | 2.6 / 6.6 | 7.9 / 24.4 | 6.66 / 3.02 |
| uuid, clustered | budgets-m64 | 18.9 / 43.1 | 22.8 / 59.1 | 3.6 / 8.8 | 2.0 / 5.3 | 4.38 / 2.66 |
| uuid, scattered | stock | 63.4 / 78.0 | 37.8 / 113.9 | 6.1 / 6.4 | 24.4 / 23.9 | 14.52 / 3.04 |
| uuid, scattered | budgets-m64 | 22.7 / 43.0 | 22.8 / 59.1 | 8.6 / 8.8 | 5.3 / 5.2 | 10.35 / 2.63 |

**Readers per view** (merged-index runs, per transaction: requests, entries filtered, keys kept, values taken). `V12.O+` filters the `ΔL` lines that fail Q12's predicate. The counters depend on the workload, not on the memory model: budgets-m64's are identical to stock's in each combination checked, so one row pair per keys and layout is shown. uuid keys give the same counters as dbgen keys in the same layout (checked in all 8 combinations).

| Keys, layout | Arms | Phase | V3 C+ | V3 O- | V3 J+ | V3 L- | V12 O+ | V12 L- |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| dbgen, clustered | both | RF1 | 1.0 / 0 / 1.0 / 1.0 | 0 / 0 / 0 / 0 | 2.5 / 0 / 2.5 / 2.5 | 2.5 / 0 / 0 / 0 | 0.9 / 8.8 / 0.9 / 0.9 | 2.5 / 0 / 0 / 0 |
| dbgen, clustered | both | RF2 | 2.5 / 0 / 2.5 / 2.5 | 0 / 0 / 0 / 0 | 2.5 / 0 / 0 / 0 | 2.5 / 0 / 10.0 / 10.0 | 0.9 / 8.8 / 0.9 / 1.9 | 2.5 / 0 / 10.0 / 10.0 |
| dbgen, scattered | both | RF1 | 2.5 / 0 / 2.5 / 2.5 | 0 / 0 / 0 / 0 | 2.5 / 0 / 2.5 / 2.5 | 2.5 / 0 / 0 / 0 | 0.9 / 8.8 / 0.9 / 0.9 | 2.5 / 0 / 0 / 0 |
| dbgen, scattered | both | RF2 | 2.5 / 0 / 2.5 / 2.5 | 0 / 0 / 0 / 0 | 2.5 / 0 / 0 / 0 | 2.5 / 0 / 10.0 / 10.0 | 0.9 / 8.8 / 0.9 / 1.9 | 2.5 / 0 / 10.0 / 10.0 |

**Writes by kind** (`spill_kinds.py` on the `--diagnostics` reruns, which run in a 2 GiB cgroup, so their timings are not the timed pilots'). KiB per transaction in the window, with files per transaction in parentheses. The window has 36,170 transactions. Under budgets the memtables absorb the inserts: a refresh writes only memtable flushes and a few large compactions (mean 350 MiB per file).

| Keys, layout | Arm | Mode | base compaction | view compaction | view insert spill | view step-built | memtable flush, base + view | files in the window |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| dbgen, clustered | stock | native | 293.8 (0.21) | 313.7 (0.66) | 4.6 (2.21) | 18.5 (8.48) | — | 418,349 |
| dbgen, clustered | stock | merged-index | 332.5 (0.24) | 245.5 (0.31) | 9.8 (4.42) | 14.6 (6.29) | — | 407,205 |
| dbgen, clustered | budgets-m64 | native | — | 19.8 (0.00) | — | — | 3.8 (0.00) | 20 |
| dbgen, clustered | budgets-m64 | merged-index | — | 19.5 (0.00) | — | — | 3.3 (0.00) | 12 |
| dbgen, scattered | stock | native | 296.3 (0.22) | 318.6 (0.67) | 4.6 (2.22) | 18.6 (8.53) | — | 420,977 |
| dbgen, scattered | stock | merged-index | 359.5 (0.26) | 260.7 (0.33) | 10.4 (4.69) | 15.6 (6.68) | — | 432,887 |
| dbgen, scattered | budgets-m64 | native | — | 19.8 (0.00) | — | — | 3.8 (0.00) | 20 |
| dbgen, scattered | budgets-m64 | merged-index | — | 19.5 (0.00) | — | — | 3.3 (0.00) | 12 |

**Pressure and memory** (after each refresh; window peak / end RSS, MiB).

| Keys, layout | Arm | Mode | Pressure | Merges (merger real time) | RSS peak / end |
| --- | --- | --- | --- | --- | --- |
| dbgen, clustered | stock | native | low low critical critical critical | 33,464 (633 s) | 706 / 693 |
| dbgen, clustered | stock | merged-index | critical × 5 | 18,973 (1029 s) | 746 / 734 |
| dbgen, clustered | budgets-m64 | native | low × 5 | 2 (37 s) | 330 / 282 |
| dbgen, clustered | budgets-m64 | merged-index | critical × 5 | 2 (37 s) | 716 / 686 |
| dbgen, scattered | stock | native | low low critical critical critical | 33,384 (676 s) | 701 / 696 |
| dbgen, scattered | stock | merged-index | critical × 5 | 18,914 (1068 s) | 765 / 736 |
| dbgen, scattered | budgets-m64 | native | low × 5 | 2 (40 s) | 331 / 272 |
| dbgen, scattered | budgets-m64 | merged-index | critical × 5 | 2 (36 s) | 721 / 690 |
| uuid, clustered | stock | native | critical × 5 | 35,039 (1189 s) | 702 / 693 |
| uuid, clustered | stock | merged-index | critical × 5 | 19,738 (1114 s) | 748 / 725 |
| uuid, clustered | budgets-m64 | native | critical × 5 | 2 (40 s) | 672 / 607 |
| uuid, clustered | budgets-m64 | merged-index | critical × 5 | 3 (60 s) | 702 / 677 |
| uuid, scattered | stock | native | critical × 5 | 35,047 (1208 s) | 699 / 696 |
| uuid, scattered | stock | merged-index | critical × 5 | 19,847 (1111 s) | 765 / 722 |
| uuid, scattered | budgets-m64 | native | critical × 5 | 0 (0 s) | 674 / 640 |
| uuid, scattered | budgets-m64 | merged-index | critical × 5 | 3 (65 s) | 704 / 684 |

### Open items of the version 27 cross

**Progress.** Each row marks a combination whose timed pilot has completed, qualified in both modes, and passed `report_problems`. The diagnostics reruns run after all 8 timed pilots.

| Keys, layout | Arm | Timed pilot | `--diagnostics` rerun |
| --- | --- | --- | --- |
| dbgen, clustered | stock | done | done |
| dbgen, clustered | budgets-m64 | done | done |
| dbgen, scattered | stock | done | done |
| dbgen, scattered | budgets-m64 | done | done |
| uuid, clustered | stock | done | **failed**: native OOM-killed at 2 GiB after 5 refreshes |
| uuid, clustered | budgets-m64 | done | **not finished**: native's run fit in 2 GiB; merged-index's was still running at 18:58 UTC (1.6 GiB, no OOM kill) when the host was about to expire. Rerun on a new host |
| uuid, scattered | stock | done | pending: needs a new host |
| uuid, scattered | budgets-m64 | done | pending: needs a new host |

**Superseded by version 28.** The version 28 pilots replaced this cross as the current measurement, and its uuid reruns were not run on the host of 2026-12-09. Running them now needs version 27 images built from a checkout at revision `909bf06cd`; whether to is the user's call, beside the version 28 reruns ([Pending](#pending-linux-campaign), item 4). What such a host would run:

**The reruns.** The open items are the `--diagnostics` reruns of the four uuid combinations, which feed only the writes-by-kind table. The first attempt (uuid, clustered, stock; 2026-12-08) failed: native's run was OOM-killed at the 2 GiB limit (`memory.events` `oom_kill 1`, `memory.peak` 2 GiB) after 5 refreshes, though its timed run qualified at 1 GiB. The dbgen reruns fit in 2 GiB. So the uuid reruns need a larger limit, or a look at what `--diagnostics` holds in memory with uuid keys; the limit is the user's to choose.
- **Setup.** Follow [the handoff](LINUX-HANDOFF.md#quick-start-for-an-agent) at revision `909bf06cd`, or at a later revision whose image sources digest is unchanged: `images-v27` recorded `image_sources_sha256` `e0b24256d5a4…`.
- **Inputs and images.** Prepare `uuid-k10` (`--order-keys uuid --seed 1 --pairs 3 --warm-up --transaction-rows 10`). Then build `images-v27-uuid` from its `base/` (`R5_BASE=$R5_INPUTS/uuid-k10/base linux/build-images.sh images-v27-uuid`, about 2.2 h).
- **Runs.** Rerun each pending combination with `--diagnostics` in a cgroup above 2 GiB (`R5_TOTAL_BYTES`; see above). Use the tags `v27-uuid-t512-c512-diag` (cache 512 MiB) and `v27-uuid-t512-c448-m64-budgets-diag` (cache 448 MiB, `--memory-model budgets --memtable-mib 64 --compaction-jobs 2`). Each takes about 1.5 to 2 h.
- **Analysis.** `python3 spill_kinds.py <manifest.json>`, then add its rows to the writes table above.

## Synopsis

**How to read the table:**
- Every figure is from one-repetition pilots: SF 10, A-seek, K = 10, clustered unless noted, on the SSD, as recorded in [NARROW-PAYLOAD-RESULTS.md](NARROW-PAYLOAD-RESULTS.md). Rows up to version 18 are from the first Linux host; version 23 rows from the second (2026-12-04); the version 27 row from the third (2026-12-08); the version 28 entries from the fourth (2026-12-10).
- The view column is per-transaction `ivm_ms` p50 in ms, RF1 / RF2, over refreshes 2 to 6. The pilots of 2026-11-18 pool every refresh.
- Base is amortized over the views an index would serve, so it comes last ([decision](DECISIONS.md#2026-11-18-base-table-blocks-leave-the-cache-after-each-base-transaction)).
- Rows differ in measurement version and settings: compare within a row, not across rows.
- **Every figure is a pilot on the narrow payload** (version 23 and earlier; Q3's columns only) except the views-maintained row, whose version 27 and 28 entries have wide payloads and two or three views. Compare within a row.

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
| Memory model (was: memtable) | `rss`: 512/512; 448 cache; 448 + 64 MiB memtable (v18). `stock` against `budgets` with memtable 16, 32 and 64 MiB, and 6 pairs (v23) | v23 stock → budgets-m64: native 3.07 → 1.57 / 3.60 → 1.65, merged-index 3.73 → 2.18 / 2.99 → 1.83; p95 down 42 to 67% and p99 47 to 71%. ([results](NARROW-PAYLOAD-RESULTS.md#memory-model-stock-against-budgets-and-the-memtables-steady-state-2026-12-04)). K = 10 cross, 8 of 8 combinations: budgets is faster in every cell; with uuid keys under budgets, merged-index RF2 1.68 against native 3.89 (clustered), native RF1 1.34 against 1.96 ([results](NARROW-PAYLOAD-RESULTS.md#memory-model-the-k--10-cross-2026-12-05)) | v23 stock → budgets-m64: native 3.06 → 2.92 / 6.16 → 5.43, merged-index 3.27 → 3.22 / 14.24 → 10.51 | **Active, the one open A/B:** `stock` (`rss`, 512, memtable off) against `budgets` (cache + memtable = 512, compaction pool), both kept for the paper ([decided 2026-12-03](DECISIONS.md#2026-12-03-the-memory-arms-are-stock-and-budgets-the-memtables-steady-state-is-measured-first)); the matrix uses a 64 MiB memtable (decided 2026-12-04). `rss` with the memtable is dropped, its v18 result [kept](NARROW-PAYLOAD-RESULTS.md#memtable-at-512-mib-2026-11-20) |
| Views maintained | `V3` (to v26); `V3` + `V12` (v27); `V3` + `V12` + `V4` (v28, clustered); `V10` joins at v29 (built, not measured) | v27 K = 10 cross: with dbgen keys native wins under stock, and under budgets the merged index wins RF2 by 10 to 12%; with uuid keys the merged index wins RF2 by 58 to 61%. Against v23, under budgets the merged index's p50 grew 7 to 44% and native's 20 to 84% ([comparison](#against-the-version-23-cross)). v28 clustered: native wins with dbgen keys (RF2 level under budgets), the merged index with uuid keys (RF2 by 55 to 65%); from v27 the merged index's p50 grew more than native's in 7 of 8 cells ([comparison](#against-the-version-27-clustered-cells)) | native wins RF2 in every combination: by 40 to 63% (v27), 50 to 61% (v28) | **Measured 2026-12-08** (v27, 8 of 8 timed pilots) and **2026-12-10** (v28, 4 clustered pilots); `V12` and `V4` are always on ([decided 2026-12-04](DECISIONS.md#2026-12-04-q12-is-a-second-view-in-q3s-program-structure-fixed-2026-12-07)) |
| Workload | clustered, scattered (v14) | clustered: native 3.77 / 4.63, merged-index 4.51 / 3.07; scattered: native 4.30 / 4.44, merged-index 8.06 / 3.14 | 1.0–1.4 / 1.1–1.9 | **Active:** scattered is in the v23 and v27 crosses |
| Transaction size | K = 10 | as above | — | **Active:** K = 100 and 1,000 not decided |
| Device | SSD | as above | — | **Active:** the hard-disk probe has not run |

What the rows add up to, so far:
- **Where the merged index helps.** Through version 23 its view was faster on deletes (RF2) in every setting. At version 27 that holds with uuid keys (58 to 61%) and under budgets with dbgen keys (10 to 12%), but not under stock with dbgen keys. It holds its latency when Order keys are random, while native's doubles.
- **Where it pays.** With dbgen keys its inserts (RF1) are slower, since each transaction lands on a new customer's group (first-touch reads), and most of all with scattered customers. With uuid keys its RF1 is the faster one.
- **The prefix filter** cut the index's seeks by three quarters and its RF1 median by 13%.
- **The memtable** under `rss` (v18) cut the merged index's p99 by 27 to 36% and its writes by 94%, since background compaction nearly stopped. Medians barely moved.
- **A second view** (v27) cost native more than the merged index under budgets in every cell (p50 +20 to 84% against +7 to 44% from v23), consistent with the one shared scan; the cause is not isolated.
- **A third view** (v28, `V4`) went the other way: the merged index's p50 grew more than native's in 7 of 8 clustered cells. Its hook recounts each touched order's late lines every transaction, where native reads its maintained state; the host changed too, so the cause is not isolated.
- **Disk space** (v28): native's operator traces (6.81 GB) and the merged index (6.79 GB) are about equal at three views, because 60 M line items cost about 64 B each in both encodings. The merged index carries the eleven COL queries' columns, about 2.7 GB of which no current view reads (model); native grows with each view ([details](#disk-space-at-version-28)).
- **`budgets`** (v23) cut the view's median by 39 to 54% against `stock` in both modes, its p99 by 47 to 71%, and wrote 0.5 to 6% of stock's bytes (4% over 6 pairs), with almost no compaction.
- **Pressure.** Every run since the 512 MiB cache is at `critical` pressure, which is the target regime ([one budget](NARROW-PAYLOAD-RESULTS.md#one-budget-at-512-mib-base-tables-evicted-2026-11-19)). The exceptions are native with the memtable under `rss` (v18), which stayed `low`, and stock native (v23), `low` until refresh 4. Under `budgets` the level is reported but drives no placement or compaction.

## Dimensions

### Active

| Dimension | Arms | Selected by | Own images? | Now | Next | Decision |
| --- | --- | --- | --- | --- | --- | --- |
| Memory model | `rss` (memtable off, or `--memtable-mib N`); `budgets`, with compaction memory as a job-limited pool | `--memtable-mib`; `--memory-model rss\|budgets` (v20); `--compaction-jobs N` (v22) | no for `rss`; `budgets` changes image sources | `stock` (`rss`, memtable off); `rss` with the memtable dropped (its v18 result [kept](NARROW-PAYLOAD-RESULTS.md#memtable-at-512-mib-2026-11-20)) | [measured 2026-12-04](NARROW-PAYLOAD-RESULTS.md#memory-model-stock-against-budgets-and-the-memtables-steady-state-2026-12-04): the pilot, the sweep and six pairs; [the K = 10 cross measured 2026-12-05](NARROW-PAYLOAD-RESULTS.md#memory-model-the-k--10-cross-2026-12-05), 8 of 8 combinations on version 23 images; next, the version 27 cross; K = 100 and 1,000, `--runs 3` and the hard-disk probe are the user's to decide | [split](DECISIONS.md#2026-11-20-the-memtable-arm-splits-one-512-mib-budget-448-mib-cache-64-mib-memtable), [design](../../../docs/design/merged-index/decisions.md#2026-11-19-the-memtable-counts-in-rss-soft-capped-by-its-budget), [memory model](../../../docs/design/merged-index/decisions.md#2026-11-23-the-memtable-dimension-becomes-the-memory-model-rss-pressure-against-budgets) |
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

## The view circuit holds eleven views

From version 29 the view circuit also maintains Q10's `V10 = σ(Lineitem) ⋈ Orders ⋈ Customer ⋈ Nation` (`l_returnflag = 'R'`, the predicate with no substitution parameter), the workbook's twelve columns ([DECISIONS.md](DECISIONS.md#2026-12-14-q10-is-the-fourth-view-the-first-above-a-sort-boundary)). It is the first view with a table outside the merged index, so it adds more than a view:

- **`views_ms` covers four views**, and `reader_counts` gains `V10`'s four readers, `C+`, `O-`, `J+` and `L-` ([merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q10-readers-srcq10rs-srcq10)). `V10.J+` filters the `ΔL` lines that are not returned: its `entries_filtered` is above 0. Reads still cannot be split per view.
- **Reconstructed `V10`.** The scan session maintains the trie pipeline `W = σ(L) ⋈ (O ⋈ C)` (two snapshot-reader joins inside the `trie_pipeline` region) and emits `ΔW`. Above a sort boundary, in stock DBSP, `ΔW` is re-indexed on `c_nationkey` and joined to Nation's integral by `stream_join`, an index nested-loop join. There is no stored `W`: Nation is assumed unchanging, so the term `W⁻ ⋈ ΔN` is zero ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#an-unchanging-partner-needs-no-stored-w)). The only state above the boundary is Nation's integral, 25 rows.
- **Native `V10`** is the optimizer's plan, bushy: `LO = σ(L) ⋈ O` by `o_orderkey`, `NC = N ⋈ C` by `c_nationkey`, then `LO ⋈ NC` by `o_custkey` ([CIRCUIT.md](CIRCUIT.md#v10-native)). Native keeps the optimizer's plan, and a plan for a Nation that changes, since Feldera has no declaration that a table is static.
- **The guard.** Nation loads in the first load transaction, before any order or line, and both modes refuse a change to it afterwards (`Pipeline::nation_open`, since version 31 `Pipeline::unchanging_tables_open`, tested by `a_nation_change_after_a_load_is_refused_in_both_modes`). Nation reaches the base circuit's `Nation` table (primary key) and, in reconstructed mode, a stock input handle; it never reaches the index. The load takes `--nation` (`measure.py --nation`, from `nation.tbl`; `prepare_inputs.py` copies it into `<out>/base/` and its manifest).
- **The state above the boundary is reported.** `sequence.state_above_the_trie_pipeline` lists the stock operators' state outside the region (the integral of Nation; `null` in native mode); the driver still refuses any trace or integral inside the region. `rf1_rf2_match_full_join` asserts that nothing is inside the region and that the state outside it is the listed `integrate` state, with no trace of `W`; the graph test pins the full set's snapshot-reader joins and aggregates.
- **The worked-transaction tally** of native reads gains a `V10` row (0 probes, 4 key, 3 value and 3 weight reads, from `OPERATOR_TALLY`), not itemized by operator: the totals are 11 probes, 29 keys, 54 values and 51 weights.
- **New images.** The native base and view circuits change (Nation; the tables widen by Q10's columns), `merged-index-col/src` and `q3-trie-view-circuit/src` change, the image format is 3 (the base circuit has a Nation table), and the load program takes `--nation`, so every earlier image is invalid; the change is under test. A view set without `V10` also needs its own images ([how to measure one view](#measuring-one-views-cost)). Nothing about version 29's image time or size is measured.
- **`V3`'s, `V12`'s and `V4`'s results are not comparable with version 28's:** both modes now also maintain `V10`.

### The fifth view, `V5` (version 31)

From version 31 the view circuit also maintains Q5's `V5 = Customer ⋈ Orders ⋈ Lineitem ⋈ Supplier ⋈ Nation ⋈ Region`, the workbook's eight columns ([DECISIONS.md](DECISIONS.md#2026-12-15-q5-is-the-fifth-view)). It is the chain's third consumer and the first view whose off-trie partner can change.

- **`views_ms` covers five views.** The chain's consumer label is `V3+V10+V5` (`L-`, `C+`, `O-`); `J+`'s sources are `V3+V5` and `V10`, because V3 and V5 share the every-line source (decided 2026-12-16), and `L-` carries the chain and `V12`. Version 32 adds `V18` to the chain's label ([below](#the-sixth-view-v18-version-32)).
- **Reconstructed `V5`.** Above the sort boundary, `ΔW` is re-indexed by `l_suppkey` and its integral is the stored `W`, in the named region `stored_w`. Supplier joins it, with `s_nationkey = c_nationkey` in the output function; Nation and Region follow by index nested loop, and Nation's integral is shared with `V10` ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#a-partner-that-can-change-the-stored-w)). `sequence.state_above_the_trie_pipeline` lists `integrate` ×2 (Nation, Region), `shard_accumulate_trace` ×1 (Supplier) and `stored_w` ×1.
- **Native `V5`** is the optimizer's bushy plan, `J ⋈ ((S ⋈ L) ⋈ (R ⋈ N))` ([CIRCUIT.md](CIRCUIT.md#v5-native-and-reconstructed)).
- **The guard** covers Nation and Region (`Pipeline::unchanging_tables_open`). Region loads in the first batch with Nation; Supplier is not guarded and loads in its own batches after the customers, before any order. The load takes `--supplier` and `--region` as it takes `--nation`.
- **RF1 and RF2 never change Supplier**, so `W⁻ ⋈ ΔS` never fires in measurement: the stored `W` costs load time and image size, not refresh time. `general_fixtures` and `random_change` exercise the term, so the verified run covers it and the measured refreshes do not.
- **The size comparison's exclusion** gains three native traces ([below](#the-size-comparisons-exclusion)).
- **Images.** Both modes' images are invalid: the base circuit gained Supplier and Region, the native view circuit gained `V5`'s plan, and the reconstructed layout changed. A view set without `V5` also needs its own images. Nothing about version 31's image time or size is measured.
- **`V3`'s, `V12`'s, `V4`'s and `V10`'s view objects are unchanged** against version 30 in every transcript entry; their results are not comparable with version 30's, since both modes now also maintain `V5`.

### The sixth view, `V18` (version 32)

From version 32 the view circuit also maintains Q18's `V18`, one row for each order with the customer's and order's columns and the sum of its lines' quantities, the workbook's seven columns without the `> 300` predicate and the limit ([DECISIONS.md](DECISIONS.md#2026-12-18-q18-is-the-sixth-view)). It is a consumer of the chain and the second view over an aggregate, and the first whose aggregate sums a value.

- **`views_ms` covers six views.** `reader_counts` gains two readers, `S+` and `Q-`, both labeled `V18`, and the chain's labels gain V18: `V3+V10+V5+V18` (`C+`, `O-`, `L-`'s chain consumer), `L-` for `V3+V12+V10+V5+V18`, and `J+`'s sources are `V3+V5+V18` and `V10` (V18 names V3's every-line source, so there is no per-view count for the three apart). The manifest rules are `check_manifest.py`'s docstring ([below](#reader-counts-by-source-version-33)).
- **Reconstructed `V18`.** One sum per order, projected into both `sum_quantity` and `order_quantity` (native aggregates Lineitem twice; the sums are equal), and `V18 = J ⋈ Q` with `ΔV18 = ΔQ ⋈ J⁺ + Q⁻ ⋈ ΔJ`. Nothing of V18 is above the trie pipeline, so it adds no state outside the region: `sequence.state_above_the_trie_pipeline` is as at version 31.
- **Native `V18`** is the optimizer's plan, which keeps Lineitem's quantity sum twice ([CIRCUIT.md](CIRCUIT.md#v18-native-and-reconstructed)); it adds seven traces (`aggregate_input`, `Q`, `LO`, `LOC`, the outer aggregate's input and output, and the view) and widens six others: `C` by `c_custkey` gains `c_name` (so do the join traces `V3`'s `J` and `V5`'s `J`, which carry it), `L` by `l_orderkey` gains `l_quantity`, and Orders by `o_orderkey` gains `o_totalprice` (so does `V10`'s `LO`). None is excluded from size comparisons: no V18 trace is read only by an unchanging table's delta term.
- **RF1 and RF2** insert and delete orders with their lines and never change a customer, so they exercise `ΔQ ⋈ J⁺` and the orders of `ΔJ` that come from `ΔO`; the customer-driven part of `ΔJ` is covered by the general fixtures (`q18-customer-renamed`), not by measured refreshes.
- **`V3`'s, `V12`'s, `V4`'s, `V10`'s and `V5`'s results are not comparable with version 31's:** both modes now also maintain `V18`, and the tables are wider.
- **New images.** The native base circuit is unchanged, the view circuits' Orders and Lineitem tables widened by `o_totalprice` and `l_quantity`, and the index crate's sources changed, so every earlier image is invalid; the change is under test. Nothing about version 32's image time or size is measured.

### Reader counts by source (version 33)

Version 33 changes what `reader_counts` reports, and where its checks stand, with no change to any view's output (decided 2026-12-19, [DECISIONS.md](DECISIONS.md#2026-12-19-the-report-gives-each-sources-counts-the-manifest-checks-coverage)).

- **The sources.** A shared reader holds one partner batch. Each view's source over it has its own request list, its own filter and its own counts, so one view's filter drops only its own requests, and the union of the sources' requests is what the reader reads. A row's `requests_by_view` (version 30) kept only each source's `requests`; its `entries_filtered` was the sum over the sources, so a report could not say which view's filter fired. A row now has `sources`: `{consumer: {"requests", "entries_filtered"}}`, and no `entries_filtered` of its own, which is the sum of its sources'. The field definitions are under [Report fields](#report-fields).
- **The checks.** `check_manifest.py` checks coverage only; its module docstring is the one home of the rules ([LINUX-HANDOFF.md](LINUX-HANDOFF.md#version-33-rebuild-the-images) cites it). What the code fixes, such as one source's filter not hiding another's, is tested where it lives.
- **`S+` has no filter.** `PerNodeAggregate` now states an aggregate's σ and weight once (`FILTERS_CHILDREN`, `takes_part`, `contribution`); `V18` is `SUM(l_quantity)` over every line, so `S+` runs no request filter where it ran an always-true one at version 32; Q18's `> 300` is a `HAVING` on the sum with a substitution parameter, so it is the residual query's (decision of 2026-12-04). Its requests do not change. The aggregate's input is a per-transaction stream made from `ΔL`, stored nowhere ([CIRCUIT.md](CIRCUIT.md#the-per-order-aggregate-reconstructed-v4-and-v18)).
- **New images** for the reconstructed mode (the index crate's sources changed); native's circuit and transcripts are unchanged. Nothing about version 33's image time or size is measured.

### The size comparison's exclusion

Decided 2026-12-14 ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#an-unchanging-partner-needs-no-stored-w)): size comparisons leave out the native traces that only a `ΔN` term reads, so that native is compared as if Feldera could declare Nation unchanging, and both modes run under the same assumption. In `V10`'s bushy plan that is one trace, `Customer` by `c_nationkey`, which only `C⁺ ← ΔN` of `NC = N ⋈ C` reads (`NC` becomes `ΔC ⋈ N⁺`). `N`, `NC` and `LO` stay, since customer changes are not assumed away, and so does `σ(L)` by `o_orderkey`.

From version 31, `V5` adds three: `R` by `r_regionkey`, `N` by `n_regionkey` and `SL = S ⋈ L` by `s_nationkey`, which only a Nation or Region delta reads. `V5`'s `J` trace is not excluded: it is native state in its own right, keyed by `(c_nationkey, o_orderkey)` where `V3`'s is keyed by `o_orderkey`, and a customer or order change reads it ([CIRCUIT.md](CIRCUIT.md#v5-native)). `trace_inventory.py` marks each excluded trace with `excluded` in `expected_traces.json`, and tells the two `O ⋈ C` join traces, which `found_by` describes alike because it names their inputs, apart by an optional `occurrence` in `found_by` (as it does the two `Z^-1 in integrate` state files).

- **Finding it.** In a pilot's `driver.q3.graph.json` the trace is the one whose readers are `NC`'s `JoinTrace` alone, and whose writer is the re-index of `Customer` on its fifth column (`c_nationkey`; [CIRCUIT.md](CIRCUIT.md#v10-native)). Its persistent id is `<worker>-c1-<node>`, which `image_space.py --excluded ID` marks in its table and leaves out of a second total. Nothing is inferred from sizes: the id comes from the graph. `trace_inventory.py` resolves it (the entry marked `excluded` in `expected_traces.json`), and the Mac view check found `0-c1-118` ([below](#the-mac-view-check)); a Linux host confirms it.
- **What it costs, from the code.** RF1 and RF2 never change a customer, so the excluded trace costs no refresh time; it costs load time and image size. How much is not measured.
- **Say it beside every size comparison:** which traces were excluded and why, and that COL's payloads carry the columns of all eleven COL queries while native holds only the measured views' ([disk space](#disk-space-at-version-28)).

### The seventh and eighth views, `V7` and `V8` (version 34)

From version 34 the view circuit also maintains Q7's `V7` and Q8's `V8` ([DECISIONS.md](DECISIONS.md#2026-12-21-q7-and-q8-are-the-seventh-and-eighth-views)). Both are consumers of the chain with Supplier above the boundary, and V8 also joins Part, the first table beyond Supplier that may change.

- **`views_ms` covers eight views.** `reader_counts` gains `J+`'s `V7` source, which filters (`FILTERING_SOURCES` in `check_manifest.py` names it); the chain's labels gain `V7` and `V8`, and `J+`'s sources are `V3+V5+V18+V8` (every line), `V10` and `V7`.
- **Reconstructed.** V5, V7, and V8 share one stored `W`, `W_s` keyed by `l_suppkey`, through `shared_pipeline_output` ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#the-boundary-join)); V8 stores a second, `W_p` keyed by `l_partkey`. The guard's listing has two `stored_w` regions. The index's payloads are unchanged (Lineitem's payload already held `l_partkey`), and the circuit's line row gains it ([col-columns.md](../../../docs/design/merged-index/col-columns.md)).
- **Native** is the optimizer's bushy plan for each ([CIRCUIT.md](CIRCUIT.md#v7-and-v8-native-and-reconstructed)).
- **Part is a base file** (`--part`, from `part.tbl`; `OFF_TRIE_INPUTS` in `measure.py` maps each view to the files it needs: V7 Nation and Supplier, V8 also Region and Part). The base circuit gains a Part table.
- **New images.** The native base and view circuits changed (Part; `l_partkey`), and the index crate's and the trie circuit's sources changed, so every earlier image is invalid. Nothing about version 34's image time or size is measured beyond [the Mac view check](#the-mac-view-check).
- **The earlier views' results are not comparable with version 33's:** both modes now also maintain `V7` and `V8`.

### The ninth view, `V22` (version 35)

From version 35 the view circuit also maintains Q22's `V22 = SELECT c_custkey, c_phone, c_acctbal FROM Customer WHERE NOT EXISTS (SELECT * FROM Orders WHERE o_custkey = c_custkey)` ([DECISIONS.md](DECISIONS.md#2026-12-21-q22-is-the-ninth-view)). The workbook's country-code and balance filters belong to the residual query. It is the first `NOT EXISTS`, and the first view whose aggregate sits at customer depth.

- **`views_ms` covers nine views.** `reader_counts` gains `V22`'s `N+` and `D-` rows (the names of `V4`'s, told apart by their consumers) and a `V22` source on `C+`, whose consumers are now `V3+V10+V5+V18+V7+V8+V22`.
- **No new input.** `V22` reads no table outside COL (`c_phone` and `c_acctbal` are `V10`'s columns), so `OFF_TRIE_INPUTS` and the prepared refreshes are unchanged, and it keeps no state above the trie pipeline (the guard's listing is the same).
- **Native** is the optimizer's plan: a `MIN` of the constant `true` over Orders by customer, marked distinct and left-joined from Customer, keeping the rows that the join pads with `NULL` ([CIRCUIT.md](CIRCUIT.md#v22-native-and-reconstructed)). It adds four traces: the aggregate's input, its output, the marked output that the join reads, and the view's integral. The join reuses the shared Customer trace, which the compiler widened with `c_phone` and `c_acctbal`, so the descriptors in `expected_traces.json` that name it changed.
- **Reconstructed** counts instead of taking `MIN` and joins with DBSP's left join over supplied snapshot readers (`ΔC ⋈ D⁻ + C⁺ ⋈ ΔD`); the reads are the same.
- **New images.** The native view circuit changed and the index crate's and the trie circuit's sources changed, so every earlier image is invalid. Nothing about version 35's image time or size is measured beyond [the Mac view check](#the-mac-view-check).
- **The earlier views' results are not comparable with version 34's:** both modes now also maintain `V22`. The earlier views' transcripts are unchanged ([CLAUDE.md](CLAUDE.md#verification-r3-r4)).

### The tenth view, `V13` (version 36)

From version 36 the view circuit also maintains Q13's `V13 = SELECT c_custkey, o_orderkey, o_comment FROM Customer LEFT JOIN Orders ON c_custkey = o_custkey` ([DECISIONS.md](DECISIONS.md#2026-12-22-q13-is-the-tenth-view)). Q13's `o_comment NOT LIKE` filter has substitution parameters and sits on the join's nullable side, so it belongs to the residual count. It is a left join with no aggregate, the second view (after `V22`) whose join is a left join.

- **`views_ms` covers ten views.** `O-` becomes a shared reader of the chain and `V13`: its `reader_counts` row has consumers `V3+V10+V5+V18+V7+V8+V13` and two sources, the chain's label and `V13` (which sums `V13`'s two sources, one driven by `ΔC` and one by `ΔO`). `C+` gains a `V13` source, so its consumers are `V3+V10+V5+V18+V7+V8+V22+V13`. `V13` has no reader of its own.
- **One more column.** The view circuit's `Orders` table gained `o_comment` (the index payload already held it), and so the chain's order columns, `J` and `W` rows carry it; the stored `W_s` projects its own columns and is unchanged.
- **No new input.** `V13` reads no table outside COL, so `OFF_TRIE_INPUTS` and the prepared refreshes are unchanged, and it keeps no state above the trie pipeline (the guard's listing is the same).
- **Native** is the optimizer's plan, one left join of Customer with Orders by customer, no aggregate ([CIRCUIT.md](CIRCUIT.md#v13-native-and-reconstructed)).
- **Reconstructed** joins with DBSP's left join over supplied snapshot readers, reading the other expansion (`ΔC ⋈ O⁻ + C⁺ ⋈ ΔO`, with `ΔO` saturated against `O⁻`); the reads are the same.
- **New images.** The native view circuit changed (`V13` and the column) and the index crate's and the trie circuit's sources changed, so every earlier image is invalid. Nothing about version 36's image time or size is measured beyond [the Mac view check](#the-mac-view-check).
- **The earlier views' results are not comparable with version 35's:** both modes now also maintain `V13`. The earlier views' transcripts are unchanged ([CLAUDE.md](CLAUDE.md#verification-r3-r4)).

### The eleventh view, `V21` (version 37)

From version 37 the view circuit also maintains Q21's `V21 = SELECT o_custkey, o_orderkey, l1.l_linenumber, s_name, n_name FROM Supplier JOIN Lineitem l1 JOIN Orders JOIN Nation WHERE o_orderstatus = 'F' AND l1 is late AND EXISTS (another supplier's line of the order) AND NOT EXISTS (another supplier's late line of the order)` ([DECISIONS.md](DECISIONS.md#2026-12-22-q21-is-the-eleventh-view)). Q21's `n_name = 'SAUDI ARABIA'`, the grouping on `s_name` and the top 100 belong to the residual query. It is the first view with an `EXISTS` and a `NOT EXISTS` together.

- **`views_ms` covers eleven views.** `reader_counts` gains `V21`'s five readers (`LO-`, `P+`, `N+`, `D-`, `LO+`) and a `V21` source on each of `O+` (consumers now `V12+V4+V21`) and `L-` (consumers now `V3+V12+V10+V5+V18+V7+V8+V21`; V21's two sources, on the late lines of `ΔL` and on `ΔO`, are one entry).
- **Two more columns.** The view circuit's `Orders` gained `o_orderstatus` and its `Supplier` `s_name` (the index payloads already held both); the chain's order columns carry the status as their last column, and `O+`'s value is `(o_orderdate, o_orderpriority, o_orderstatus)`. The Supplier trace holds `(s_nationkey, s_name)`, shared by `V5`, `V7`, `V8` and `V21`.
- **No new input.** `V21` joins Supplier and Nation (inputs since versions 31 and 29), so the prepared refreshes are unchanged. It keeps a third stored `W` above the trie pipeline (keyed by `l_suppkey`, V21's own).
- **Native** is the optimizer's plan: a `distinct`, two aggregates and a left join ([CIRCUIT.md](CIRCUIT.md#v21-native)).
- **Reconstructed** keeps the operators and replaces their traced reads with five readers; the subqueries run below Supplier and Nation, `MIN` is a linear count, and one aggregate has the tuple total `(n_other, late_other)` ([CIRCUIT.md](CIRCUIT.md#v21-reconstructed)). DBSP's `distinct` takes a supplied reader (reader class `ZSetInput`).
- **New images.** The native view circuit changed (`V21` and the columns) and the index crate's, DBSP's and the trie circuit's sources changed, so every earlier image is invalid.
- **The earlier views' results are not comparable with version 36's:** both modes now also maintain `V21`. The earlier views' transcripts are unchanged ([CLAUDE.md](CLAUDE.md#verification-r3-r4)).

### The three views of version 28

From version 28 the view circuit also maintains Q4's `V4`, and everything below, down to [the two views of version 27](#the-two-views-of-version-27), was written for three views; the version 27 text, which the version 27 cross measured, names two. `V4` is the orders that have a late line (`l_commitdate < l_receiptdate`, the predicate with no substitution parameter), with columns `o_orderkey`, `o_orderdate` and `o_orderpriority` ([DECISIONS.md](DECISIONS.md#2026-12-07-q4-is-the-third-view-in-the-program)). What version 28 adds:

- **`views_ms` covers three views**, and `reader_counts` gains `V4`'s `N+`, `D-` and `O+` ([merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md#q4-readers-srcq4rs-srcq4)). Reads still cannot be split per view.
- **The graph check.** The reconstructed view circuit's graph holds four snapshot-reader joins (`J`, `V3`'s, `V12`'s and `V4`'s) and one snapshot-reader aggregate (`aggregate_linear_with_snapshot_readers`), and no trace inside the `trie_pipeline` region (no `shard_accumulate_trace`, `accumulate_trace`, or integral cluster there); `rf1_rf2_match_full_join` asserts it, and that no operator trace lies outside the region either.
- **The native operators** of `V4` are in [CIRCUIT.md](CIRCUIT.md#v4-native): an incremental aggregate over the late lines and a join with `Orders`, whose index (`s10`, `Orders` by `o_orderkey` with `o_orderpriority` and `o_orderdate`) the compiler shares with `V12`'s. The native image holds two traces of `V4`'s own, 13.75 M rows each: the aggregate's input integral, each order's late-line count (0.230 GB), and `D`, the upsert's output, which the join also reads (0.271 GB) ([disk space](#disk-space-at-version-28)). They are maintained state, not recomputed: the reconstructed circuit has no such state and recounts an order's late lines in the scan each transaction (`Q4Query::visit`).
- **The worked-transaction tally** of native reads gains a `V4` row (4 probes, 7 key, 8 value, and 8 weight reads in `main.rs`'s `OPERATOR_TALLY`), not itemized by operator.
- **New images.** The native view circuit gains `V4`'s traces, and `merged-index-col/src` and `q3-trie-view-circuit/src` change, so the image digest differs and version 27 images are invalid. The change is under test, so [the image-reuse rule](../../../docs/design/merged-index/decisions.md#2026-12-04-reuse-images-when-a-new-versions-change-is-orthogonal-or-adjacent-to-the-test) does not apply. The version 28 images and pilots are [above](#version-28-the-clustered-k--10-pilots-v3-v12-and-v4-2026-12-10). `V3`'s and `V12`'s results are not comparable with version 27's, since both modes now also maintain `V4`.
- **Whole-payload decoding includes the unused columns.** A position's payloads of `Old` are decoded whole for every keeper (decided 2026-12-07), so the scan decodes the columns of the eleven COL queries, not only the three views'; decoding only the requested columns is [deferred](../../../docs/design/merged-index/deferred.md#decode-only-the-requested-columns). Their cost is not measured ([Pending](#pending-linux-campaign), item 3).
- **The views are a build-time set** (2026-12-14, [decision](../../../docs/design/merged-index/decisions.md#2026-12-14-one-views-cost-comes-from-a-build-time-view-set)). A build may maintain a subset of the five, the same in both modes ([how to measure one view](#measuring-one-views-cost)). Everything on this page that says "the three views" is version 28's full set; version 29 has four views and, from version 31, the default, full set has five. A report says which set it ran in `configuration.views`, and an image records it.

### The two views of version 27

From version 27 the view circuit maintains Q3's `V3` and Q12's `V12` in one transaction (user decisions of 2026-12-04 and 2026-12-07, [DECISIONS.md](DECISIONS.md#2026-12-04-q12-is-a-second-view-in-q3s-program-structure-fixed-2026-12-07)). What that changes in what the report means:

- **The view phase is one number.** `views_ms` times both views, and `ivm_ms = delta_ms + views_ms`. Reads cannot be split per view either: the native operators' reads are under `query` and `partner_trace`, and the reconstructed session's under `merged_index`, whichever view's join made them. The scan's positions and seeks are shared by the two views. Per-reader counters are reported once per reader, labeled with the views it serves (version 30; before it, per view), and only each consumer's own requests are split by view.
- **The trace check covers `V12`.** The reconstructed circuit has no historical join traces, and the driver refuses a run whose view circuit's graph holds a trace inside the `trie_pipeline` region (`traces_by_region` in `run`; before 2026-12-09 it refused any `shard_accumulate_trace`, which came to the same today); both views' joins are in that one graph and region, and `rf1_rf2_match_full_join` asserts the graph holds three snapshot-reader joins (`J`, `V3`, `V12`) and no trace in or above the region.
- **Which native indexes `ShareIndexes` merged.** None between the views. The generated native circuit (`q3-view-circuit/src/lib.rs`, from `q3.sql`, optimization level 2) holds five index operators: `Customer` by `c_custkey`; `Orders` by `o_custkey` (for `J`); `Lineitem` by `l_orderkey` with `V3`'s columns; `Orders` by `o_orderkey` with `o_orderpriority`; and `Lineitem` by `l_orderkey` with `V12`'s columns, below Q12's filter (`flat_map_index`). `V3`'s and `V12`'s indexes differ in key or in value columns, so no two were shared. `V12`'s join therefore has traces of its own, which the native checkpoint now saves.
- **σ is applied as the compiler places it.** Native filters `Lineitem` below the `V12` join, so its `Lineitem` index holds only the lines that pass. Reconstructed applies σ to `ΔL` before the join and to each line of the partner `L⁻` inside it; the index holds every line, and `L⁻` decodes every line of a changed order to test σ (a caveat of an index shared by eleven queries). `O⁺` requests only the `ΔL` lines that pass σ, as native probes only those.
- **New images.** The native checkpoint gains `V12`'s traces and the view circuit's tables widen to the union of Q3's and Q12's columns (`o_orderpriority`, `l_commitdate`, `l_receiptdate`, `l_shipmode`), and the reconstructed side changes `merged-index-col/src` and `q3-trie-view-circuit/src`: the image sources digest differs, so version 26 images are invalid. This change is under test (the views' costs are what the runs measure), so [the image-reuse rule](../../../docs/design/merged-index/decisions.md#2026-12-04-reuse-images-when-a-new-versions-change-is-orthogonal-or-adjacent-to-the-test) does not apply.
- **`V3`'s results are not comparable with version 26's.** Both modes now also maintain `V12`, so `views_ms`, the view reads and the sizes include it. Compare modes at version 27 only.

## The Mac view check

`view_check.sh` runs every view at small scale on the Mac before it lands (decided 2026-12-14; steps and runtime in [CLAUDE.md](CLAUDE.md#the-mac-view-check)). **Every size below is at scale factor 0.01 on a Mac, with measurement status `smoke`: a smoke size, not a result, and not comparable with the SF 10 sizes above or with a Linux run.** At this scale each trace is one to five files, so its bytes are mostly block padding. Nothing here is a timing, and none is a claim about savings. Raw artifacts (`target/view-check/full/20261215T044337Z/`) are local only.

**First run, `V10` (version 29, full set, 2026-12-14).** All steps passed:

- **Verified run.** Both modes loaded and refreshed (two RF1/RF2 pairs, the clustered workload) with every transaction checked against the Rust reference join.
- **Images and pilot.** Both images built, the 1-run pilot ran from them, and `report_problems` and the reader checks passed. `V10.J+` had `entries_filtered` 119 on 15 requests (the `ΔL` lines that were not returned); `V12.O+` 139, and `V4.N+` and `V4.O+` equal at 64 on 34 requests.
- **Inventory.** Native: 21 traces (4 base tables, 13 operator traces, 4 views) and two 32-byte delay files; reconstructed: 9 traces (4 base tables, 4 views, the merged index), one 32-byte delay file and one of Nation's integral. Every row count equals SQLite's; the key level's count is exact for a one-file trace and a lower bound otherwise (`V10`'s `LO` trace has two files and 1,475 key rows against 992 distinct keys).
- **The trace guard, in the release run.** `sequence.state_above_the_trie_pipeline` lists only `integrate` (Nation's integral), and nothing lies inside `trie_pipeline`, in the verified run and in the pilot.

**The excluded trace.** [The size comparison's exclusion](#the-size-comparisons-exclusion) is, in this build's native image, the persistent id `0-c1-118` (worker 0, circuit 1, node 118): `Customer` by `c_nationkey`, written by the `Map` of the generated `lib.rs`, read by `NC`'s `JoinTrace` alone. `trace_inventory.py` finds it from the graph and the generated source, never from its size, and `view_check.sh` passes it to `image_space.py --excluded`. The node number belongs to this circuit's generation: a Linux host with the same compiler and view set should get the same id, and confirms it with the inventory instead of finding it.

**Per-trace bytes of the run files**, measured by `layer_blocks` (an image's checkpoint, one worker):

| Part | Native | Reconstructed |
| --- | ---: | ---: |
| Base tables (the same in both) | 14,839,296 | 14,839,296 |
| Materialized views (the same in both) | 14,131,712 | 14,131,712 |
| Operator traces of the views (13 traces) | 9,859,072 | none |
| The merged index (2 files) | none | 6,811,136 |
| **Total** | **38,830,080** | **35,782,144** |
| **Total without the excluded trace** (382,464 bytes) | **38,447,616** | 35,782,144 |

The five traces `V10` adds natively, in bytes (rows are key level / value level): `σ(L)` by `l_orderkey`, 1,058,304 (6,518 / 14,902); `N`, 2,560 (25 / 25); `Customer` by `c_nationkey`, 382,464, excluded (25 / 1,500); `LO`, 996,352 (1,475 / 14,902); `NC`, 402,432 (1,500 / 1,500). Nation's integral in the reconstructed image is a 1,648-byte state file (`z1-0-c1-66.dat`), which is not a run file and so is in no total above. As before, COL's payloads carry the columns of all eleven COL queries and native holds only the four views' ([disk space](#disk-space-at-version-28)).

**Second run, `V5` (version 31, full set, 2026-12-16, revision `fb70465bf`; `target/view-check/full/20261216T182555Z/`).** All steps passed: the verified run of both modes, both image builds, the pilot with `report_problems` and the reader checks, both inventories, and the sizes.

- **The trace guard.** Reconstructed mode lists four entries above `trie_pipeline` and nothing inside it: Nation's integral, the stored `W` (`stored_w`), Supplier's trace (`shard_accumulate_trace`) and Region's integral. Native lists none, as before.
- **Inventory.**
  - Native: 26 operator and view traces in circuit 1 and six base tables. Four of them are excluded from size comparisons: `V10`'s Customer by `c_nationkey`, and `V5`'s Region by `r_regionkey`, Nation by `n_regionkey` and `SL` by `s_nationkey`. Native keeps its own `J` trace for `V5`, keyed by `(c_nationkey, o_orderkey)` (15,000 rows), and reuses `V3`'s Orders and Customer traces by custkey. It is counted.
  - Reconstructed: the stored `W` (60,175 value rows; 500 key-level rows over five files, against 100 distinct suppliers) and Supplier's trace (100 rows) are its only operator traces. Region's integral is a 368-byte state file, and Nation's, shared by `V10` and `V5`, is a 1,848-byte state file.
- **Run files.** Native: 54,878,208 bytes, or 50,545,664 without the excluded traces. Reconstructed: 41,085,440.
- **A plan difference in the gap.** Native's `V5` `J` trace exists because the optimizer puts the nation equality in the join key. Reconstructed keys Supplier's join on suppkey and applies the nation equality as a filter, so it has no such trace. Each mode runs its own plan, but this difference widens the size gap in reconstructed mode's favor; a size report states it.
- **The first attempt failed on a stale check, not on a view.** `report_problems` still required zero `partner_trace` reads from a reconstructed run, but `V5`'s stock joins above the sort boundary read the stored `W` and Supplier's trace. The check now accepts those reads when the run's view set includes `V5`.

**The same check at SF 0.1 (2026-12-18, revision `5333e32bf`; `target/view-check/full-sf0.1/20261218T180710Z/`).** All steps passed. Every part grew about tenfold from SF 0.01, so sizes at SF 0.01 reflect the size difference between the modes, and size checks stay there ([decided 2026-12-18](../../../docs/design/merged-index/decisions.md#2026-12-18-the-view-checks-sizes-at-sf-001-reflect-the-size-difference)). In MB of run files, from `image_space.file_owners`, native without its four excluded traces:

| Part | SF 0.01 native | SF 0.01 reconstructed | SF 0.1 native | SF 0.1 reconstructed |
| --- | ---: | ---: | ---: | ---: |
| Operator state of the views | 21.26 | 4.98 | 212.73 | 49.63 |
| Output views | 14.41 | 14.42 | 143.67 | 143.69 |
| The merged index | none | 6.81 | none | 68.12 |
| Base tables | 14.87 | 14.87 | 148.91 | 148.91 |

`V5`'s own state at SF 0.1: native 117.8 (`SLRN` 71.71, Lineitem by suppkey 39.27, `J` 6.82), against reconstructed 49.63 (the stored `W` 49.60).

**Third run, `V18` (version 32, full set, 2026-12-18, revision `54de3f54f`; `target/view-check/full/20261218T232150Z/`).** All steps passed (the verified run of both modes, both image builds, the pilot with `check_manifest.py`, both inventories, the sizes). Two earlier attempts failed before it, none on a fault of a view: the driver's own report still said version 31 (`measure.py` refused it), and the inventory could not read the native circuit's Orders input, whose `add_input_zset` call rustfmt had wrapped onto the next line, nor list V18's traces. The generated native circuit also needed three more Clippy allowances (`needless_borrow`, `unnecessary_literal_unwrap` and `double_parens`, in `generate.sh`).

- **The trace guard.** Reconstructed mode lists the same four entries above `trie_pipeline` as at version 31 (Nation's integral, the stored `W`, Supplier's trace, Region's integral) and nothing inside it; native lists none.
- **Reader counters of the pilot** (`reader_counts`, four refreshes, one repetition): `S+` and `Q-` took 10 requests each and filtered 0; `S+` kept 10 keys and took 10 values; `Q-` kept and took none. `J+` served 10 requests to the `V3+V5+V18` source and 4 to `V10`'s, with 25 entries filtered; `L-` took 10 requests from each of the chain and `V12`.
- **Inventory.** Native: 39 traces (6 base tables and 33 operator and view traces, seven of them V18's) and two 32-byte delay files; reconstructed: `view_v18`'s integral is its only new trace. Every one-file trace's counts equal SQLite's and every other trace's are at least SQLite's: the counts of a trace of several files are lower bounds, since a key or a (key, value) pair may lie in several runs (decided 2026-12-19, [DECISIONS.md](DECISIONS.md#2026-12-19-trace-counts-assume-values-may-repeat)); `V18`'s `LO` and `LOC` show it, since the lines of an order with one quantity share a value.
- **Run files.** Native: 76,026,368 bytes, or 71,693,824 without the excluded traces. Reconstructed: 43,394,560. `V18`'s own native traces are 17,374,720 bytes (`Q`'s input and output integrals, `LO`, `LOC`, and the outer aggregate's input and output) and its materialized view 2,310,144, from the file sizes of the pilot's image. The widened traces of earlier views are in the totals and not itemized.
- **The excluded traces** are the same four (`0-c1-124`, `0-c1-176`, `0-c1-181`, `0-c1-190`); no V18 trace is excluded.

**Fourth run (version 33, full set, 2026-12-20, revision `a8fc13e08`; `target/view-check/full/20261220T010009Z/`).** All steps passed, in 502 s: the verified run of both modes, both image builds, the pilot with `check_manifest.py` at its version 33 rules, both inventories, and the sizes. The data was reused from the earlier runs. The pilot's `reader_counts` rows (four refreshes, summed) give each source's own counts, in `requests` / `entries_filtered`:

| Reader | Source | requests | entries filtered |
| --- | --- | ---: | ---: |
| `O+` (`V12+V4`) | `V12` | 13 | 139 |
| `O+` (`V12+V4`) | `V4` | 34 | 64 |
| `J+` (`V3+V10+V5+V18`) | `V10` | 15 | 119 |
| `J+` (`V3+V10+V5+V18`) | `V3+V5+V18` | 40 | 0 |
| `N+` (`V4`) | `V4` | 34 | 64 |
| `S+`, `Q-`, `D-` (`V18`, `V18`, `V4`) | the view's own | 40 each | 0 |

Each filtering source's count is its own, and equals the figure that the version 29 pilot of the same data reported for the same filter (`V12` 139, `V4` 64, `V10` 119 on 15 requests; [above](#the-mac-view-check)), and `N+`'s equals `V4`'s source of `O+` in requests and in filtered entries. The `entries_filtered` of `S+` is 0 because it has no request filter now, not because a filter passed every line.

**Fifth run (version 34, full set, 2026-12-21; `target/view-check/full/20261221T212937Z/`, local only).** SF 0.01 on the Mac, eight views; every step passed (the verified run against the Rust reference in both modes, both `check_manifest` runs, and the inventory in both modes). Measured figures only, all of the pilot's four refreshes summed.

The pilot's `reader_counts` give each source's own counts, in `requests` / `entries_filtered`:

| Reader | Source | requests | entries filtered |
| --- | --- | ---: | ---: |
| `J+` | `V7` | 16 | 97 |
| `J+` | `V10` | 15 | 119 |
| `J+` | `V3+V5+V18+V8` (every line) | 40 | 0 |
| `L-` | the chain | 40 | 0 |
| `L-` | `V12` | 40 | 0 |

State above the boundary, reconstructed:

| Trace | Files | Size (GB) | Value rows |
| --- | ---: | ---: | ---: |
| `W_s` (`stored_w`, shared by `V5`, `V7`, `V8`) | 5 | 0.007 | 60,175 |
| `W_p` (`stored_w`, `V8`) | 2 | 0.002 | 18,043 |
| Part's trace | not recorded | under 0.001 | 2,000 |

The value rows of a trace of several files are lower bounds, not distinct counts ([decided 2026-12-19](DECISIONS.md#2026-12-19-trace-counts-assume-values-may-repeat)). The materialized views' integrals: `V7` 0.002 GB, `V8` 0.003 GB. Native: `V7` adds seven traces, about 0.007 GB, and `V8` eight, about 0.024 GB (largest `LP ⋈ NS` 0.009, `LP` 0.007, Lineitem by `l_partkey` 0.005); the two share `NS = N ⋈ S` and Supplier by `s_nationkey`. The native views have 17,973 rows (`V7`) and 18,043 (`V8`).

**Run files of the whole image** (bytes of each checkpoint's run files, by trace; the parts follow each trace's writer and reader in `sizes.md`):

| Part | Native | Reconstructed |
| --- | ---: | ---: |
| Base tables (the same in both; Part is new) | 15,396,352 | 15,396,352 |
| Materialized views | 21,988,864 | 21,995,520 |
| Operator state of the views | 66,034,176 | 9,058,816 |
| The merged index (2 files) | none | 6,811,136 |
| Excluded traces (four) | 4,332,544 | none |
| **Total** | **107,751,936** | **53,261,824** |
| **Total without the excluded traces** | **103,419,392** | 53,261,824 |

Against version 32's third run (native 71,693,824 without the excluded traces, reconstructed 43,394,560), `V7` and `V8` add 31,725,568 bytes natively and 9,867,264 reconstructed. Reconstructed's operator state is `W_s`, `W_p`, Supplier's and Part's traces; no new trace is excluded.

**Surprises of the first run, none about the views.** (1) The local dbgen build writes no trailing `|`, so the `.tbl` reader of the inventory takes either form. (2) A delay operator's state is a `z1-*.dat` file, not a run file, so `image_space.py` never lists Nation's integral; the inventory lists such files separately.

**Sixth run (version 35, full set, 2026-12-21; `target/view-check/full/20261222T023446Z/`, local only).** SF 0.01 on the Mac, nine views; every step passed (the verified run against the Rust reference in both modes, both `check_manifest` runs, and the inventory in both modes). The first attempt (`20261222T022342Z/`) passed everything through the manifests and stopped at the native inventory: `trace_inventory.py` could not describe `V22`'s two new shapes (a constant value built from a static, and a `map_index` over an aggregate's output), and `expected_traces.json` lacked the four native traces and named the widened Customer trace by its old columns; the second run is of the same revision plus those fixes. Measured figures only, all of the pilot's four refreshes summed.

The pilot's `reader_counts` of `V22`, in `requests` / `entries_filtered` (reconstructed; `entries_filtered` is 0 because `V22`'s readers have no request filter):

| Reader | Source | requests | entries filtered |
| --- | --- | ---: | ---: |
| `N+` | `V22` | 3 | 0 |
| `D-` | `V22` | 3 | 0 |
| `C+` | `V22` | 3 | 0 |

`V4`'s `N+` and `D-` rows are separate (8 and 10 requests). Native adds four traces for `V22`: the aggregate's input, its output and the marked output, each of 1,000 key rows and 1,000 value rows, and the view's integral. The image holds 2,500 key rows of that integral against 500 in SQLite; key rows of a trace of several files are lower bounds, not distinct counts ([decided 2026-12-19](DECISIONS.md#2026-12-19-trace-counts-assume-values-may-repeat)), and the inventory passes. Every other `V22` row count equals SQLite's.

**Run files of the whole image** (bytes of each checkpoint's run files, as in the fifth run):

| Part | Native | Reconstructed |
| --- | ---: | ---: |
| Run files, all traces | 108,105,728 | 53,433,344 |
| Of which the excluded traces (four) | 4,332,544 | none |
| **Without the excluded traces** | **103,773,184** | 53,433,344 |

Against version 34's run (native 103,419,392 without the excluded traces, reconstructed 53,261,824), `V22` adds 353,792 bytes natively and 171,520 reconstructed. The excluded traces are the same four as at version 34. These are smoke sizes of a Mac run, not a result and not a claim about savings.

**Seventh run (version 36, full set, 2026-12-22; `target/view-check/full/20261222T211700Z/`, local only).** SF 0.01 on the Mac, ten views; every step passed (the verified run against the Rust reference in both modes, both `check_manifest` runs, and the inventory in both modes). The first attempt (`20261222T205910Z/`) passed everything through the manifests and stopped at the native inventory: `expected_traces.json` lacked `V13`'s two native traces; the second run is of the same revision plus those entries. Measured figures only, from the pilot's sequence totals.

The pilot's `reader_counts` of `V13`, in `requests` / `entries_filtered` (reconstructed; no source of `O-` or `C+` has a request filter):

| Reader | Source | requests | entries filtered |
| --- | --- | ---: | ---: |
| `O-` | `V13` | 26 | 0 |
| `O-` | the chain (`V3+V10+V5+V18+V7+V8`) | 0 | 0 |
| `C+` | `V13` | 26 | 0 |

`O-` kept 459 keys and took 459 values, all for `V13`: RF1 and RF2 change no customer, so the chain's source requests nothing, while `V13`'s saturation reads `O-` at each changed order's customer. `C+`'s other two sources, the chain's and `V22`'s, also took 26 requests each. Native adds two traces for `V13`: Orders by `o_custkey` with the order's key and comment (1,000 key rows, 15,000 value rows) and the view's integral, which holds 17,500 key rows against 15,500 in SQLite (a lower bound, as for `V22`); its left join reads Customer from the trace that `V3` and `V22` already share. Every other `V13` row count equals SQLite's.

**Run files of the whole image** (bytes of each checkpoint's run files, as in the fifth run):

| Part | Native | Reconstructed |
| --- | ---: | ---: |
| Run files, all traces | 111,482,880 | 55,339,520 |
| Of which the excluded traces (four) | 4,332,544 | none |
| **Without the excluded traces** | **107,150,336** | 55,339,520 |

Against version 35's run, `V13` adds 3,377,152 bytes natively and 1,906,176 reconstructed. The excluded traces are the same four as at version 35. These are smoke sizes of a Mac run, not a result and not a claim about savings.

**Eighth run (version 37, full set, 2026-12-22; `target/view-check/full/20261223T003331Z/`, local only).** SF 0.01 on the Mac, eleven views; every step passed (the verified run against the Rust reference in both modes, both `check_manifest` runs, and the inventory in both modes). Two earlier attempts stopped before it: the first (`20261222T235644Z/`) passed the verified run and stopped at `check_manifest` (`L-` reported 40 requests against a `V21` source of 74, since that source is the sum of its two sources on the late lines of `ΔL` and on `ΔO`, which can ask for the same order; `check_manifest.py` now takes a summed source out of the lower bound, `SUMMED_SOURCES`), the second at the native inventory (`expected_traces.json` lacked `V21`'s traces and had the widened descriptors of `Lineitem` and `Supplier`). Measured figures only, from the pilot's sequence totals.

The pilot's `reader_counts` of `V21`, in `requests` / `entries_filtered` (reconstructed):

| Reader | Source | requests | entries filtered |
| --- | --- | ---: | ---: |
| `LO-` | `V21` | 40 | 0 |
| `P+` | `V21` | 40 | 0 |
| `N+` | `V21` | 40 | 0 |
| `D-` | `V21` | 40 | 0 |
| `LO+` | `V21` | 40 | 0 |
| `O+` | `V21` (the same late-line source as `V4`'s) | 34 | 64 |
| `L-` | `V21` (the late lines of `ΔL` and `ΔO`, summed) | 74 | 64 |

`L-` kept 74 keys and took 74 values, and `O+` kept 34 and took 51. The hook asks for every order it opens, so the hook-built readers have 40 requests each, the orders of the changed lines and orders. Native adds, for `V21`, its own `Nation ⋈ Supplier` join, the late-line and fulfilled-order traces, `LO`, the pair pipeline's traces (the distinct, the two aggregates' input and output integrals and the two joins with the late lines) and the view's integral (1,057 key rows, equal to SQLite's); it widens the shared `Lineitem` trace by `l_suppkey` and the `Supplier` traces by `s_name`. Reconstructed adds one trace, `V21`'s stored `W` (100 key rows, 1,057 value rows, both equal to SQLite's), and the view's integral. Every other `V21` row count equals SQLite's or is a lower bound on a trace of several files (`LO`'s key level 200 against 100, the first aggregate's input 17,457 against 17,454).

**Run files of the whole image** (bytes of each checkpoint's run files, as in the fifth run):

| Part | Native | Reconstructed |
| --- | ---: | ---: |
| Run files, all traces | 122,215,936 | 55,481,344 |
| Of which the excluded traces (four) | 4,332,544 | none |
| **Without the excluded traces** | **117,883,392** | 55,481,344 |

Against version 36's run, `V21` adds 10,733,056 bytes natively and 141,824 reconstructed. The excluded traces are the same four as at version 36. These are smoke sizes of a Mac run, not a result and not a claim about savings.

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
- `reader_counts` (version 27; merged-index only, `null` in native): what each reader did. From version 30 it is an array with one row per reader, labeled with the built views it serves (`consumers`: `V3+V10+V5+V18` for the chain, which four views share, `V12+V4`, `V3+V12+V10+V5+V18` for `L-`, `V4`, `V18` for `S+` and `Q-`; a view outside the set is not named), each row `{"reader", "consumers", "requests", "keys_kept", "values_taken", "sources"}` (version 33; at versions 30 to 32 it had `entries_filtered` and `requests_by_view` in place of `sources`). Readers: `C+`, `O-`, `J+` (the chain), `O+`, `L-` (shared), `N+`, `D-` (`V4`'s), `S+`, `Q-` (`V18`'s, version 32). Versions 27 to 29 reported `{view: {reader: counters}}` instead. `requests` is the number of distinct request prefixes at the end (the union of the sources), `keys_kept` (entries kept), and `values_taken` (values taken from decoded payloads; a decode shared by several readers counts for each that took it, so the sum over readers can exceed the session's `payload_decodes_old`). These are the reader's shared work and are never divided among its views. `sources` is the one per-view figure: for each built consumer, `{consumer: {"requests", "entries_filtered"}}`, its own requests counted before the union and the driving entries whose rows all failed its own request filter, so they made no request (`V12` and `V4` for `O+`; the chain `V3+V10+V5` and `V12` for `L-`; `V3+V5` and `V10` for `J+`, whose two line sources are reported apart, V3 and V5 sharing the every-line one; the chain alone for `C+` and `O-`). It is exact, since each view's filter is evaluated on its own; the row's `requests` lies between the largest source's and the sum of the sources'. A row has no `entries_filtered` of its own, since it is the sum of its sources'; a source with no filter has 0. Where changes go: a new reader or source is added to this list and to `check_manifest.py`. The rows are also in `sequence`, summed. The scan's positions, seeks and run reads are shared by the views and cannot be split. One view's cost comes from the build-time view set: the full set against the set without it.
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
| `views_ms` | The view circuit's transaction, which maintains `V3`, `V12`, and (from version 28) `V4` together, plus the scan session's one collection in merged-index mode. The two views run in one transaction, so their time cannot be split (it was `q3_ms` until version 26, when the circuit held `V3` alone). |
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
- `--from-image DIR` reopens a copy of an image and runs only the refreshes. It refuses an image written with other storage settings (`ImageSettings`: mode, workers, the two encodings, the prefix filter) or with other views (`views`, the build's view set; an image without it, written before the set existed, holds all three).
- **The view set is a build-time choice,** not a flag: the driver's Cargo features `view-v3`, `view-v12` and `view-v4` (default all), with the native circuit generated by `generate.sh --views LIST` for the same list. The report's `configuration.views` names the set. A native build whose generated circuit is of another set does not compile.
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
- `--views LIST`: the views both executables maintain (default `V3,V12,V4`, `q3.sql`'s views in its order; a nonempty list, any order, no repeats). The runner generates the native circuit for the list and builds both modes with the matching features, refuses `--images` images that hold another set, and checks `configuration.views` of every report. `--build-images` records the set in each image. See [measuring one view's cost](#measuring-one-views-cost).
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
- the run reads follow the mode: native has `partner_trace` reads and no `requested_slice` reads, merged-index the reverse, and the worker never reads `merged_index`. The exception, from version 31: a reconstructed run whose `configuration.views` holds a view in `VIEWS_WITH_TRACES_ABOVE_THE_PIPELINE` (`measure.py`; currently `{"V5"}`) may report `partner_trace` reads, because `V5`'s stock joins above the sort boundary keep traces (the stored `W` and Supplier's integral). Every other set keeps the zero check (`view_read_problems`);
- `driver_run_reads`, the session counts, `index_upkeep_run_reads`, `profiled_cpu_ms` and `block_expansions` are well formed and sum over the refreshes;
- the transaction latencies are well formed;
- `index_prefix_filter` is on, and `memtable_mib`, `memory_model`, `compaction_memory`, `compaction_jobs` and `views` are what the runner asked for;
- the layout fallbacks are 0 for each encoding that is on;
- `measurement_version` is `MEASUREMENT_VERSION` (29).

The runner builds and keeps separate native and merged-index executables. It starts a fresh process and storage directory per mode and repetition.

### Measuring one view's cost

`views_ms` times every view of the build in one transaction, and the reads cannot be split per view, so one view's cost is the difference of two builds (user decision of 2026-12-14, [decisions.md](../../../docs/design/merged-index/decisions.md#2026-12-14-one-views-cost-comes-from-a-build-time-view-set)). A runtime switch that disables a view was rejected: native's view circuit is generated from `q3.sql` as one unit (`V12` and `V4` share the `Orders` by `o_orderkey` trace), a checkpoint restores only into the same circuit, and reconstructed mode may keep stock state of its own. The steps:

1. **Build images of both sets,** each in a directory of its own, with the same inputs and settings: `measure.py --build-images FULL --views V3,V12,V4,V10 …` and `measure.py --build-images WITHOUT_V10 --views V3,V12,V4 …`. The loaded state differs (native's checkpoint has no traces of the dropped view), and so do the images' sizes. A set without `V10` needs no `--nation`, but may be given one, so that both sets' base circuits load the same rows.
2. **Run the same campaign on each:** `measure.py --images FULL --views V3,V12,V4,V10 …` and `measure.py --images WITHOUT_V10 --views V3,V12,V4 …`, on one host, with the same refresh lists, arms and cgroup limit. The runner refuses images and reports of another set, and the driver refuses an image of another set at startup.
3. **Compare, mode by mode,** the view phase of the two campaigns: `views_ms`, `ivm_ms`, the view reads and the `reader_counts` rows (the subset's rows name only its own views, and a reader the dropped view alone used is absent). The dropped view's marginal cost is the full set's figure against the set without it. The base phase and the index upkeep are the same in both and are reported beside it.
4. **State what the difference contains.** It is the view's cost in the presence of the others, and it depends on which others: native shares an index between views when their keys and columns agree (the compiler merged `V4`'s `Orders` index with `V12`'s), so dropping one view can leave the other with an index of its own. Without `V3` the native circuit has no Customer input, and without `V10` it has no Nation input (the base circuit keeps its Nation table in both sets). Report only measured quantities, and name the two sets. For `V10`, name the traces left out of the size comparison ([the exclusion](#the-size-comparisons-exclusion)).

A subset's transcripts are the full set's with the dropped view's objects removed; `verify.sh` checks it for the last view (`DROPPED_VIEW`) in both modes.

## Deferred

These are deferred:
- broader updates;
- residual Q3 ([deferred.md](../../../docs/design/merged-index/deferred.md));
- periodic checkpoint measurements;
- Q5, Q7, Q8 and Q21 (the other views above a sort boundary; Q10 is `V10`).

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
- **38** (2026-12-23). Both modes read ahead for partner reads: `--prefetch-window <blocks>` (default 1, 0 off; `configuration.prefetch_window`), the most blocks one run's cursor has outstanding per column, into the shared buffer cache ([batched-partner-reads.md](../../../docs/design/merged-index/batched-partner-reads.md)). `fetch_join` stays off. Every run-read group gains `prefetch_blocks`, `prefetch_waits` and `prefetch_wait_ns`. Not an image setting. Results of version 37 and earlier have no window.
- **37** (2026-12-22). Q21's view `V21` joins the one scan with five readers of its own and sources on the shared `O+` and `L-` (decided 2026-12-22, [DECISIONS.md](DECISIONS.md#2026-12-22-q21-is-the-eleventh-view)); no input file is added, the view circuit's `Orders` gains `o_orderstatus` and `Supplier` `s_name`, and `views_ms` covers eleven views ([above](#the-eleventh-view-v21-version-37)). Transcripts gain a `V21` object per entry: RF1/RF2 `98e54d38…ccf3`, 13 entries; general `c5419e79…5f0f`, 133 entries (22 new `q21-*` fixtures); the other ten views' objects are unchanged ([CLAUDE.md](CLAUDE.md#verification-r3-r4)). Both modes' images are invalid; Linux image sets are `images-v37`. The Mac view check ran on 2026-12-22 ([eighth run](#the-mac-view-check)); no Linux run yet.
- **36** (2026-12-22). Q13's view `V13` joins the one scan as a consumer of the shared `O-` and `C+`, with no reader of its own (decided 2026-12-22, [DECISIONS.md](DECISIONS.md#2026-12-22-q13-is-the-tenth-view)); no input file is added, the view circuit's `Orders` gains `o_comment`, and `views_ms` covers ten views ([above](#the-tenth-view-v13-version-36)). `O-` becomes a shared reader and `C+` gains `V13`'s source in `reader_counts`. Transcripts gain a `V13` object per entry: RF1/RF2 `9fa718ff…fbfc`, 13 entries; general `29bd3ff2…2741`, 111 entries (17 new `q13-*` fixtures); the other nine views' objects are unchanged ([CLAUDE.md](CLAUDE.md#verification-r3-r4)). Both modes' images are invalid (the native view circuit changed and the index crate's sources changed); Linux image sets are `images-v36`. The Mac view check ran on 2026-12-22 ([seventh run](#the-mac-view-check)); no Linux run yet.
- **35** (2026-12-21). Q22's view `V22` joins the chain's consumers in the one scan, with its own readers (decided 2026-12-21, [DECISIONS.md](DECISIONS.md#2026-12-21-q22-is-the-ninth-view)); no table is added, and `views_ms` covers nine views ([above](#the-ninth-view-v22-version-35)). `reader_counts` gains `V22`'s `N+` and `D-` and a `V22` source on `C+`. Transcripts gain a `V22` object per entry: RF1/RF2 `20c27024…7c85`, 13 entries; general `1b7503c9…86dc`, 94 entries (16 new `q22-*` fixtures); the other eight views' objects are unchanged ([CLAUDE.md](CLAUDE.md#verification-r3-r4)). Both modes' images are invalid (the native view circuit changed and the index crate's sources changed); Linux image sets are `images-v35`. The Mac view check ran on 2026-12-21 ([sixth run](#the-mac-view-check)); no Linux run yet.
- **34** (2026-12-21). Q7's view `V7` and Q8's view `V8` join the chain as consumers (decided 2026-12-21, [DECISIONS.md](DECISIONS.md#2026-12-21-q7-and-q8-are-the-seventh-and-eighth-views)); Part is a base table (`--part`), Lineitem's view-circuit table gains `l_partkey`, and `views_ms` covers eight views ([above](#the-seventh-and-eighth-views-v7-and-v8-version-34)). V5, V7, and V8 share `W_s` and V8 stores `W_p` (`shared_pipeline_output`). Transcripts gain a `V7` and a `V8` object per entry: RF1/RF2 `530fb217…54e6`, 13 entries; general `11a5cf5e…633fc`, 78 entries (14 new `q7-*` and `q8-*` fixtures). Both modes' images are invalid (the native tables changed and the index crate's sources changed); Linux image sets are `images-v34`. The Mac view check ran on 2026-12-21 ([fifth run](#the-mac-view-check)); no Linux run yet.
- **33** (2026-12-19). `reader_counts` gives each source's counts (decided 2026-12-19, [DECISIONS.md](DECISIONS.md#2026-12-19-the-report-gives-each-sources-counts-the-manifest-checks-coverage)): a row's `requests_by_view` and `entries_filtered` become `sources`, `{consumer: {"requests", "entries_filtered"}}`; `PerNodeAggregate` states the aggregate's σ and weight once ([above](#reader-counts-by-source-version-33)). No view's output changes: the transcripts equal version 32's (RF1/RF2 `c79dc7c9…9df`, 13 entries; general `6e05cf16…af1a`, 64 entries). The reconstructed images are invalid (the index crate's sources changed); Linux image sets are `images-v33`. The Mac view check passed on 2026-12-20 ([fourth run](#the-mac-view-check)); no Linux run yet.
- **32** (2026-12-18). Q18's view `V18` joins the chain as a consumer and shares Q4's per-order aggregate (decision of 2026-12-18): Orders gains `o_totalprice` and Lineitem `l_quantity` in `q3.sql`, `views_ms` covers six views, `reader_counts` gains `S+` and `Q-` and the chain's labels gain V18 ([above](#the-sixth-view-v18-version-32)); `expected_traces.json` gains V18's native traces, and `trace_inventory.py`'s value counts are lower bounds across files (decided 2026-12-19). Transcripts gain a `V18` object per entry (the `V3`, `V12`, `V4`, `V10` and `V5` objects are unchanged entry for entry against version 31): RF1/RF2 `c79dc7c9…9df`, 13 entries; general `6e05cf16…af1a`, 64 entries (13 new `q18-*` fixtures). Both modes' images are invalid; Linux image sets are `images-v32`. The Mac view check passed on 2026-12-18 ([third run](#the-mac-view-check)); no Linux run yet.
- **31** (2026-12-16). Q5's view `V5` joins the chain as its third consumer (decisions of 2026-12-15 and 2026-12-16): Supplier and Region are base tables loaded in their own batches (Region with Nation), `l_suppkey` joins the chain's line columns and `n_regionkey` Nation's, the stored `W` is the region `stored_w`, and the unchanging-tables guard covers Nation and Region. `views_ms` covers five views; `reader_counts` labels follow ([above](#the-fifth-view-v5-version-31)); `expected_traces.json` gains V5's traces and a `stored_w` class, and `trace_inventory.py` an optional `occurrence`. Transcripts gain a `V5` object per entry (the `V3`, `V12`, `V4` and `V10` objects are unchanged entry for entry against version 30): RF1/RF2 `97d50016…a743`, 13 entries; general `dec74cbf…a66355`, 51 entries (17 new `q5-*` fixtures). Both modes' images are invalid; Linux image sets are `images-v31`. The Mac view check passed on 2026-12-16 ([second run](#the-mac-view-check)); no Linux run yet.
- **30** (2026-12-15). The views share deltas, a chain and readers, with no change to any view's output (decided 2026-12-15, [view-sharing.md](../../../docs/design/merged-index/view-sharing.md)). `reader_counts` is one row per reader, labeled with the views it serves, with the shared counters and `requests_by_view` (see its definition above), where versions 27 to 29 reported `{view: {reader: counters}}`. The reconstructed images are invalid (the index crate's sources are image sources, and the digest is one per image set); native's circuit and transcripts are unchanged. Results of version 29 do not compare directly: the circuit has four snapshot-reader joins at the full set where it had six, and the run counters differ by design. Transcripts are unchanged (RF1/RF2 `4e37784f…958e43`, 13 entries; general `6b9ab436…2400ce`, 34 entries).
- **29** (2026-12-14). Q10's view `V10` joins the three views in the view circuit and the one scan (decisions of 2026-12-14): the first view with a table outside the merged index. `views_ms` covers four views; `reader_counts` gains `V10`'s `C+`, `O-`, `J+` and `L-`; transcripts gain a `V10` object per entry (the `V3`, `V12` and `V4` objects are unchanged), and the general transcript has ten more fixtures (34 entries). Nation is a base table loaded first (`--nation`; `ImageManifest::FORMAT` is 3); the report gains `sequence.state_above_the_trie_pipeline`. The native base and view circuits, `merged-index-col/src`, `q3-trie-view-circuit/src` and `data.rs` change, so new images for both view sets; not run yet. See [the view circuit holds four views](#the-view-circuit-holds-eleven-views).
- **Still 28** (2026-12-14). The views become a build-time set (`--views`, `configuration.views`, `ImageSettings.views`), with no change to a full-set build's behavior: the image digest moves, the transcripts are byte-identical, and version 28 images stay valid ([CLAUDE.md](CLAUDE.md#measurement-versions-11-to-33)).
- **28** (2026-12-08). Q4's view `V4` joins `V3` and `V12` in the view circuit and in the one scan (decisions of 2026-12-07 and 2026-12-08). `views_ms` covers three views; `reader_counts` gains `V4`'s `N+`, `D-` and `O+`; transcripts gain a `V4` object per entry (the `V3` and `V12` objects are unchanged), and the general transcript has eight more fixtures (24 entries). The native view circuit, `merged-index-col/src` and `q3-trie-view-circuit/src` change, so new images. Measured 2026-12-10, clustered customers only ([results](#version-28-the-clustered-k--10-pilots-v3-v12-and-v4-2026-12-10)). See [the three views of version 28](#the-three-views-of-version-28).
- **27** (2026-12-07). Q12's view `V12` joins `V3` in the view circuit and in the one scan (decisions of 2026-12-04 and 2026-12-07). `q3_ms` is renamed `views_ms` and the profiler's `q3` is `views`, since the two views run in one transaction; each refresh and the sequence gain `reader_counts`; transcripts nest one object per view. The view circuit's tables, the native checkpoint, `merged-index-col/src` and `q3-trie-view-circuit/src` change, so new images; not run yet. See [the two views of version 27](#the-two-views-of-version-27).
- **26** (2026-12-07). The merge of `Old` with `Dlt` for the after-state readers moves into the scan (decision of 2026-12-04): the session's `cursor_opens` is two, `positions` and `logical_steps` include the keys that only `Dlt` holds, the routing reads no driving delta (the collecting thread's `requested_slice` reads are zero), and `delta_ms` times the capture of `Dlt` plus the build of the driving deltas after the scan. The merged-index sources are image sources, so version 25 images are not reusable for size or device-byte claims; the transcripts are unchanged.
