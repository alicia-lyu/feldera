# Why MI_P gains less than COL

Measured 2026-12-23. COL's version 36 pilots show the merged index's view circuit 43 to 61% faster than native and its state 76% smaller ([MEASUREMENT.md](../col-ivm/MEASUREMENT.md#synopsis)). MI_P's is slower than native when Orders and Lineitem change, and its state is 19% smaller. This page explains the difference. It changes no code, setting or default.

**The answer.** The two campaigns differ in settings, but the settings are not the cause: under the same updates on one machine, COL's view circuit still beats native's and MI_P's still does not. Three properties of the index and its views explain the results:

1. **MI_P's changes are scattered.** An order's lines share one customer, but each has its own random part. MI_P visits 4 to 16 times as many groups per changed row.
2. **Fewer views share the scan.** COL with three views also loses to native. Three of MI_P's seven views do not change at all when Orders and Lineitem change.
3. **Native keeps less state for MI_P's views,** and `V9` needs two large stored `W`s beside the index.

"Ratio" below is reconstructed (merged-index) time over native time; below 1, the index is faster. A "group" is a root key of the index with everything under it: a customer in COL, a part in MI_P.

## Settings

- **Shared by all runs:** one host (Xeon, 40 threads, Intel SSDSC2BB48 SSD), SF 1, 10 RF1/RF2 pairs, one worker, 1 GiB cgroup without swap, 512 MiB memory target, inputs evicted, no read-ahead (except in [its own section](#read-ahead-mi_ps-ratio-depends-on-the-window)). The tables show `budgets` (448 MiB cache, 64 MiB memtable, 2 compaction jobs).
- **Same updates.** Both experiments read files that `col-ivm/prepare_inputs.py` wrote from the same update sets, 149,726 changed rows in all. For MI_P, whose driver takes one transaction per list item, a script cut the lists at the same places.
- **Programs.** COL: revision `abeb0201a`, all eleven views, `--prefetch-window 0`. MI_P: the drivers of its images (pull request #17), all seven views unless stated.
- **Repetitions.** One per mode, on one image per index. MI_P's rows with one transaction per refresh have three, and the medians are shown. Loading the same data again moves MI_P's native by up to 38% (pull request #17): over its three images, 34.7 to 47.8 s for the whole refreshes, and this image, at 43.5 s, is the middle one. So MI_P's ratios of 0.95 to 1.11 do not say which mode is faster.

## The settings are not the cause

View circuit (`ivm_ms`), summed over the ten refreshes of each kind, seconds, native / reconstructed:

| Transaction | COL RF1 | COL RF2 | MI_P RF1 | MI_P RF2 |
| --- | ---: | ---: | ---: | ---: |
| about 100 rows | 16.3 / 10.5 (0.65) | 24.8 / 16.2 (0.65) | 35.2 / 36.7 (1.04) | 32.2 / 35.6 (1.11) |
| about 1,000 rows | 8.3 / 6.5 (0.79) | 16.8 / 11.0 (0.66) | 28.4 / 31.0 (1.09) | 24.2 / 30.3 (1.25) |
| the whole refresh | 6.1 / 4.8 (0.79) | 13.3 / 9.3 (0.70) | 23.2 / 29.2 (1.26) | 20.3 / 28.3 (1.39) |

- **Small transactions help MI_P's ratio, but do not turn it.** MI_P's published runs use whole refreshes, its worst case of the three.
- **The total latency** (`base_ms + ivm_ms`) keeps the order. At about 1,000 rows it is 0.90 and 0.83 for COL, 1.10 and 1.23 for MI_P.
- **`stock` agrees:** at about 1,000 rows, 0.81 and 0.65 for COL, 1.29 and 1.42 for MI_P.
- **Not tested:** SF 10, which COL's pilots use, on MI_P; transactions of about 10 rows; uuid order keys.

## 1. MI_P's changes are scattered

Groups touched per 100 changed rows, counted from the input files (whole refreshes):

| | COL | MI_P |
| --- | ---: | ---: |
| RF1, clustered customers | 4.9 | 78.7 |
| RF1, scattered customers | 19.9 | 78.7 |
| RF2 | 19.8 | 78.8 |

The scan's device reads follow. For the same RF1 rows (clustered), COL's index takes 15,737 reads and MI_P's 127,613.

**COL loses too when its changes scatter.** Only the customers of the new orders differ between these rows (RF1, whole refreshes):

| COL's workload | Index reads | Native / reconstructed | Ratio |
| --- | ---: | ---: | ---: |
| clustered | 15,737 | 6.1 / 4.8 s | 0.79 |
| scattered | 61,295 | 8.3 / 13.8 s | 1.66 |

COL's RF2 does not show this: it touches as many groups as scattered RF1, yet its ratio is 0.70. There native does about twice the work of clustered RF1.

**MI_P improves when its changes gather.** A diagnostic input gives every line of a new order the same part, so MI_P touches 20.0 groups per 100 rows, as COL does when scattered. It is artificial: TPC-H's orders do not look like this. RF1, whole refreshes:

| Views | Parts of an order | Index reads | Native / reconstructed | Ratio |
| --- | --- | ---: | ---: | ---: |
| all seven | dbgen's | 128,673 | 23.9 / 29.4 s | 1.23 |
| all seven | one part | 49,618 | 11.7 / 11.1 s | 0.95 |
| without `V9` | dbgen's | 127,734 | 14.6 / 27.1 s | 1.85 |
| without `V9` | one part | 49,556 | 7.5 / 11.4 s | 1.52 |

Gathering helps native as well, so it closes the gap with all seven views but not without `V9`. This is why scatter is only one of the causes.

## 2. Fewer views share the scan

The index is scanned once however many views read it, while native pays for each view's joins. COL at about 1,000 rows, with the three oldest views and with all eleven:

| COL's views | Index entries passed, RF1 / RF2 | Native, RF1 / RF2 | Reconstructed, RF1 / RF2 | Ratio |
| --- | ---: | ---: | ---: | ---: |
| `V3`, `V12`, `V4` | 416,913 / 1,349,511 | 1.2 / 1.6 s | 2.4 / 2.7 s | 1.89 / 1.68 |
| all eleven | 416,115 / 1,345,670 | 8.3 / 16.8 s | 6.5 / 11.0 s | 0.79 / 0.66 |

The scan passes the same entries. Native's time grows about 7 and 10 times, reconstructed's about 3 and 4 times. The same holds at about 100 rows (1.52 and 1.30 with three views, 0.65 and 0.65 with eleven).

MI_P is nearer to the three-view case:

- **Three of its seven views are idle.** In these refreshes `V2`, `V16` and `V20` change by no row. Only `V9`, `V14`, `V17` and `V19` share the scan.
- **The busy views are cheap for native.** `V14` and `V19` join a changed line with Part, whose trace is 35 MB and fits the cache.
- **Two views carry most of the partner reads.** Over the 20 refreshes, native's partner reads and the index's reads are:

  | Views | Native | Index |
  | --- | ---: | ---: |
  | all seven | 195,440 | 248,450 |
  | without `V9` | 94,312 | 239,107 |
  | without `V17` | 18,886 | 87,618 |

  Removing `V9` halves native's reads and leaves the index's. `V17`, which needs all lines of each changed part, takes most of the reads in both modes. (The row without `V17` was measured before the joins of `V2`, `V9` and `V16` were ported to shared handles.)
- **Updating Part brings the idle views in.** In pull request #17's matrix (`budgets`, all seven views) the ratio falls from 1.32 to 1.01 when Part is updated too.

## 3. Native keeps less state, and V9 stores two W's

The state that dominates has one row for (almost) every line item. In the SF 1 images:

| | Native, such traces | The index | Stored `W`s of that size |
| --- | ---: | ---: | ---: |
| COL, eleven views | 8 traces, 4.73 GB | 0.68 GB | 1, 0.70 GB |
| MI_P, seven views | 5 traces, 2.94 GB | 0.50 GB | 2, 2.28 GB |

(COL's count leaves out `v5_sl`, which only a Nation or Region change reads, as COL's size comparisons do.)

- **The index itself is small in both.** MI_P's 0.50 GB is 17% of its 2.98 GB of state.
- **`V9`'s two stored `W`s are 76% of that state.** `V9` joins Orders and Supplier, which are outside the trie, so its rows are stored once by order key and once by supplier key. In COL, `V5`, `V7` and `V8` share one such `W`.
- **They are also wide:** 1.09 and 1.19 GB, against about 0.6 GB for each of native's `V9` traces. The trie joins Part and Partsupp first, so the stored rows already carry those tables' columns. Native joins Orders first.
- **Without `V9`, MI_P's state is 61% smaller than native's** (1.68 against 0.66 GB), much nearer to COL's 76%.

## Ruled out: the buffer cache's eviction policy

When RF2 deletes the orders that RF1 has just inserted, native reads almost nothing from the device, but the index reads 72,568 blocks again (without `V9`). DBSP's default policy, S3-FIFO, is designed to drop blocks read only once early. With LRU those reads are 0. But on the normal refreshes LRU is worse in both modes: the index's RF1 reads rise from 123,079 to 179,676, and `ivm_ms` from 13.9 to 23.4 s native and from 27.4 to 36.7 s reconstructed. DBSP gives LRU a separate cache per thread, so this compares two configurations, not the policies alone. It gives no reason to leave the default.

## Read-ahead: MI_P's ratio depends on the window

Measured 2026-12-24. The sections above are without read-ahead. The [prefetch](../../../docs/design/merged-index/batched-partner-reads.md) lets both modes ask the device for blocks ahead of their cursors; `--prefetch-window` bounds the blocks outstanding per run and column, and its default is 1.

MI_P, all seven views, about 100 rows per transaction, the first three RF1/RF2 pairs, `budgets`, one image; medians of three repetitions, seconds, native / reconstructed:

| Window | View circuit RF1 | View circuit RF2 | Total RF1 | Total RF2 |
| ---: | ---: | ---: | ---: | ---: |
| 0 (off) | 13.2 / 12.4 (0.95) | 10.2 / 11.3 (1.10) | 0.98 | 1.08 |
| 1 (default) | 11.9 / 6.5 (0.55) | 9.7 / 6.5 (0.66) | 0.69 | 0.78 |
| 4 | 7.1 / 6.3 (0.89) | 5.8 / 6.4 (1.10) | 0.98 | 1.12 |
| 16 | 6.5 / 6.5 (0.99) | 5.3 / 6.4 (1.20) | 1.03 | 1.18 |
| 64 | 6.9 / 5.4 (0.78) | 6.0 / 5.2 (0.86) | 0.86 | 0.92 |

- **A window of one block serves the index scan and hardly serves native.** At window 1 the index already has most of its gain; native gets its own at 4 to 16. So MI_P's lead at the default does not show that the index is faster: at 4 and 16 the modes are level in RF1 or native leads.
- **Native does read ahead at window 1:** in the first repetition its joins asked for 37,939 blocks in RF1, against 45,179 device reads of partner traces. [Most of those requests came too late](#why-one-block-is-too-few-for-native).
- **`stock` agrees** (one repetition): 0.98 and 1.11 at window 0, 0.59 and 0.66 at 1, 0.96 and 1.19 at 16.
- **Ten pairs agree at windows 0 and 1** (three repetitions, `budgets`): 1.02 and 1.11 become 0.62 and 0.67 at about 100 rows. With transactions of about 10 rows, 0.86 and 0.93 become 0.67 and 0.74 (three pairs).
- **DBSP's aggregates do not read ahead,** but that is not the cause: a trial build whose aggregates do asked for about 1,600 more blocks, and native's time did not change by more than 3% (one repetition).

COL, eleven views, about 1,000 rows, clustered, ten pairs, `budgets`, one repetition:

| Window | View circuit RF1 | View circuit RF2 | Total RF1 | Total RF2 |
| ---: | ---: | ---: | ---: | ---: |
| 0 (off) | 8.2 / 5.9 (0.72) | 16.9 / 11.0 (0.65) | 0.86 | 0.84 |
| 1 (default) | 8.7 / 4.4 (0.50) | 15.8 / 7.1 (0.45) | 0.73 | 0.71 |
| 16 | 8.3 / 4.1 (0.49) | 15.0 / 6.3 (0.42) | 0.77 | 0.72 |

**COL's lead does not depend on the window; MI_P's does.** Report MI_P at more than one window.

### Why one block is too few for native

A trial build with extra counters (2026-12-24; not in the repository) recorded how each block that a cursor missed in the cache arrived. Same updates and settings as the MI_P table above, one repetition per window. Seconds that the thread was blocked on partner blocks, that is, native's partner traces against the index: its own device reads plus its waits for reads in progress.

| Window | Native RF1 | Index RF1 | Native RF2 | Index RF2 |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 7.5 | 7.7 | 5.1 | 6.4 |
| 1 | 5.0 | 1.0 | 3.6 | 0.9 |
| 4 | 0.9 | 1.0 | 0.3 | 1.0 |
| 16 | 0.6 | 0.9 | 0.1 | 0.7 |

- **Native's requests come too late.** At window 1, native's cursor overtook 43% (RF1) and 48% (RF2) of the blocks it had asked for: it needed the block about 20 µs after the request, before any thread had started the read, and read the block itself. One device read takes about 170 µs. It waited for a further 20% and 26%. The index scan overtook 0.3% and 0.1%, and waited for 4% and 1%.
- **What differs at window 1** (a second run, counted by column):

  | | Native RF1 / RF2 | Index RF1 / RF2 |
  | --- | ---: | ---: |
  | Requests for value blocks | 93% / 99.6% | 49% / 49% |
  | Requests made while another run's read was in flight | 33% / 26% | 66% / 59% |
  | Cursor moves per request | 4.2 / 6.5 | 14.7 / 18.8 |

  The window counts per run and column. Native's requests are nearly all in the value column, so it has about one read in flight per run where the index can have two. The index also overlaps reads across runs more often and moves further between blocks, which gives a read time to finish. How much each of the three contributes was not separated.
- **So a window of one is not the same read-ahead in both modes.** From 4 on, neither mode is blocked on partner blocks for more than about 1 s, and the view circuits differ by what is left.

## What could narrow the gap

None of these is measured or decided:

- **A narrower or shared `W` for `V9`,** for example one that leaves Part's and Partsupp's columns to a later join. It would save space and add a join.
- **Reporting updates that reach every view.** Refreshes of Orders and Lineitem alone leave three of the seven views idle.

## Artifacts

On the measuring machine only, under `out/reports/`: `x-col-*` (COL), `x-mip-*` (MI_P), `x-mip-cache-*` (the eviction policies), `pw-*` and `x-col-pwin*` (the prefetch window), `mk-*` and `mkc-*` (how blocks arrived), `v9-all-ol-*`, `v9-noV9-ol-*` and `p10-no-V17-*` (whole refreshes), `space-v9` and `space-col` (image inventories). Every run qualified. The scripts that cut the lists, gave each order one part and counted the groups are not in the repository.
