# Maintenance measurement (R5)

R5 compares two ways of maintaining the [eleven COL views](#the-views) under the same refreshes, with file-backed state:

- **Native:** Feldera's own traces.
- **Merged-index** (reconstructed mode): the joins read the Customer–Orders–Lineitem (COL) merged index instead of traces of those tables ([reconstruction.md](../../../docs/design/merged-index/reconstruction.md)).

This file says what is measured, which dimensions are decided and which are still measured, and what the results are. **Results lead with the total latency** of a transaction, `base_ms + ivm_ms`; the view and base parts are its breakdown ([decided 2026-12-23](DECISIONS.md#2026-12-23-the-total-latency-leads-the-breakdown-is-secondary)). Nothing here infers an unmeasured quantity.

- **Superseded results and version history** are in [MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md). The narrow-payload pilots (versions 14 to 23) are in [NARROW-PAYLOAD-RESULTS.md](NARROW-PAYLOAD-RESULTS.md), and the macOS smoke results (versions 2 to 11) in [history.md](../../../docs/design/merged-index/history.md).
- **The commands** are in [LINUX-HANDOFF.md](LINUX-HANDOFF.md), and driver details in [CLAUDE.md](CLAUDE.md).
- **Decisions** are in [DECISIONS.md](DECISIONS.md), with generic ones in [decisions.md](../../../docs/design/merged-index/decisions.md).
- **Raw artifacts** stay on the machine that ran them.

**Contents:**
1. [Current state](#current-state) and [pending work](#pending-linux-campaign).
2. [Synopsis](#synopsis): what the results say.
3. [Version 38, prefetch off: eleven views](#version-38-prefetch-off-the-clustered-pilots-eleven-views-2026-12-26) and [version 36: ten views](#version-36-the-clustered-pilots-ten-views-2026-12-24).
4. [Earlier results no newer run replaces](#earlier-results-no-newer-run-replaces).
5. [Dimensions](#dimensions): active and decided.
6. [The views](#the-views), [the size comparison's exclusion](#the-size-comparisons-exclusion) and [the Mac view check](#the-mac-view-check).
7. [Definitions](#definitions), [report fields](#report-fields), workloads, and [driver and runner options](#driver-and-runner-options).

## Current state

- **All eleven views, prefetch off, are measured** ([results](#version-38-prefetch-off-the-clustered-pilots-eleven-views-2026-12-26)): twelve timed pilots, one repetition each. The code is version 38 with `--prefetch-window 0`; its images are named `images-v37`, because version 38 changes no stored byte.
- **The prefetch window** (version 38, `--prefetch-window`, default 1; [batched-partner-reads.md](../../../docs/design/merged-index/batched-partner-reads.md)) is measured with COL at SF 10 for windows 0 and 4 only, window 4 with uuid keys at K = 100 and 1,000 ([results](#prefetch-window-4-uuid-keys-2026-12-27)). `MEASUREMENT_ARCHIVE.md`'s appendix lists what it changes.
- **Version 36 (ten views, `V3` to `V13`) is measured** ([results](#version-36-the-clustered-pilots-ten-views-2026-12-24)): twelve timed pilots and four `--diagnostics` reruns.

## Pending: Linux campaign

1. **Eleven views:** the prefetch windows not yet run: the default of 1, and window 4 with dbgen keys and at K = 10 (which to run is the user's). They need the `images-v37` sets, which are built on the host that runs them.
2. **Isolating one view's cost** (method decided 2026-12-14, not run): the full view set against the set without it ([how](#measuring-one-views-cost)). Which sets to run is the user's.
3. **A COL narrowed to the measured views' columns** (not decided). COL's payloads carry the columns of all eleven COL queries ([decided 2026-12-03](../../../docs/design/merged-index/decisions.md#2026-12-03-col-owns-its-schema-the-union-of-its-eleven-queries-columns)). It would be a new measurement version with new images.
4. **The campaign** (not decided): `--runs 3` per chosen arm. `summarize.py` pools the manifests.
5. **The hard-disk probe** (not decided): the pilots repeated with `--storage-path` on the hard disk, as evidence only.
6. **Pressure evidence** ([below](#pending-pressure-evidence)).

**Settings of every run.** These are the [decided settings](#decided), on the SSD:
- arm A-seek, with prefix truncation, value-header elision and the index prefix filter on, and the seek pass;
- cgroup `memory.max` 1 GiB with swap 0;
- memory target 512 MiB and cache 512 MiB (one budget; `budgets-m64` splits it into a 448 MiB cache and a 64 MiB memtable);
- base eviction on;
- no setup compaction;
- one worker;
- each run a fresh process from a copy of its image, with the inputs evicted.

**Inputs** ([handoff](LINUX-HANDOFF.md#generate-tpc-h-inputs)):
- **Base tables.** SF 10 dbgen gives 1.5 M Customers, 15 M Orders and 60 M Lines.
- **Refreshes.** Three RF1/RF2 pairs of 15,000 Orders each, plus an optional warm-up pair.
- **Requirement.** Each image's loaded size must exceed `memory.max`: 55 to 111 GB at version 36, against 1 GiB. That checks scale, not pressure.

**Storage files bypass the page cache, and inputs do not** (checked against the code):
- `StorageCacheConfig::to_custom_open_flags` (`crates/feldera-types/src/config.rs`) returns `O_DIRECT` for `FelderaCache` on Linux. `cache_flags` (`crates/dbsp/src/storage/backend.rs`) applies it when the POSIX backend opens a file. The driver selects `FelderaCache`.
- The `.tbl` inputs are read with `BufReader` over `File`, so they use the page cache. The runner evicts them inside the run's cgroup, so their reads are charged to it.
- `FBuf::ALIGNMENT` is 512 (`crates/storage/src/fbuf.rs`). A 4Kn disk, tmpfs or an overlay filesystem may fail. Use local ext4 or xfs.

## Synopsis

**Eleven views,** prefetch off, clustered customers, one repetition per pilot, both arms; K = 10, 100 and 1,000, both keys ([details](#version-38-prefetch-off-the-clustered-pilots-eleven-views-2026-12-26)):

| Question | Result |
| --- | --- |
| **Total latency** | The merged index's p50 is lower in all 24 cells. dbgen keys: by 45 to 63% in RF1 and 27 to 57% in RF2. uuid keys: by 52 to 74% in RF1 and 51 to 76% in RF2 |
| View circuit | The merged index's p50 is lower by 63 to 72% with dbgen keys and 63 to 92% with uuid keys |
| Base, index upkeep included | dbgen keys: native lower by 5 to 54%, except in RF1 at K = 10 under `stock`, where the merged index is 32% lower. uuid keys: in RF1 level at K = 10 under `stock` and native lower by 19 and 31% at K = 100 and 1,000, and under `budgets-m64` the merged index 17% lower at K = 10 and level above; in RF2 native lower by 32 to 54% |
| Prefetch window 4 (uuid keys, K = 100 and 1,000) | It lowers the total p50 in both modes, native's by 12 to 34% and the merged index's by 3 to 33%. The merged index's stays lower, by 62 to 78% ([details](#prefetch-window-4-uuid-keys-2026-12-27)) |
| `budgets-m64` against `stock` | dbgen keys: `budgets-m64` has the lower total p50 in both modes at every K, by 20 to 68%. uuid keys: lower by 34 to 46% at K = 10, and by 9 to 30% in RF1 above it; in RF2 above K = 10 native's is 0 to 3% lower, and the merged index's 17% lower at K = 100 and 2% higher at K = 1,000 |
| Disk space | The state that maintains the views is 80% (dbgen keys) and 79% (uuid) smaller in the merged-index mode, and the whole image 53% smaller with either keys |
| Memory at 1 GiB | No run was killed. Native at K = 10 under `stock` (dbgen keys) reached the limit 6.9 million times and slowed from pair to pair; with uuid keys it reached it 4,091 times |

**Ten views,** version 36, clustered customers, one repetition per pilot; K = 10, 100 and 1,000, both arms ([details](#version-36-the-clustered-pilots-ten-views-2026-12-24)):

| Question | Result |
| --- | --- |
| **Total latency** | The merged index's p50 is lower in all 24 cells. dbgen keys: by 26 to 41% in RF1 and 15 to 45% in RF2. uuid keys: by 44 to 64% in RF1 and 45 to 72% in RF2 |
| View circuit | The merged index's p50 is lower by 43 to 61% with dbgen keys and 57 to 90% with uuid keys |
| Base, index upkeep included | RF1: level, or native lower by up to 13%. RF2: native lower by 22 to 38% with dbgen keys and 18 to 53% with uuid keys |
| `budgets-m64` against `stock` | `budgets-m64` has the lower total p50 in both modes, at every K and with both keys: by 37 to 58% at K = 10, 6 to 41% at K = 100, and 4 to 21% at K = 1,000 |
| uuid against dbgen keys | uuid keys raise native's total p50 by 26 to 278% and the merged index's by 5 to 64% |
| Disk space | The state that maintains the views is 76% smaller in the merged-index mode, and the whole image 48% smaller, with either keys |
| Writes (K = 10) | The merged index's view circuit writes less per transaction: under `stock` 37% (dbgen keys) and 47% (uuid), under `budgets-m64` 50% and 35%. Its base, index upkeep included, writes 47% and 21% more under `stock`, and 44% and 46% less under `budgets-m64` |
| Process memory | The window's peak RSS is lower in the merged-index mode in 11 of the 12 pilots; in uuid, K = 100, `stock`, it is 758 MiB against native's 741 |

What a newer run has not covered (scattered customers, smaller view sets) is under [Earlier results](#earlier-results-no-newer-run-replaces). The evidence for each fixed setting is in the [Decided](#decided) table.

## Version 38, prefetch off: the clustered pilots, eleven views (2026-12-26)

**Status.** Complete: twelve timed pilots, six with each kind of keys. No `--diagnostics` rerun was run.

**Settings.** Those of [version 36](#version-36-the-clustered-pilots-ten-views-2026-12-24) (host, arms, cgroup of 1 GiB, 3 refresh pairs, one repetition), except:
- **The views.** All eleven: `V21` joins the ten of version 36.
- **Code.** Revision `9bfd2e24f`, a clean checkout, image sources digest `abf46c06ce8e…`. `verify.sh` passed at this revision on this host, with the transcripts of version 37.
- **The prefetch window is 0,** so neither mode reads ahead, as at versions 36 and 37. It is not the default, which is 1. [Window 4](#prefetch-window-4-uuid-keys-2026-12-27) is reported separately.
- **Names.** Tags `v38-pw0-t512-c512` and `v38-pw0-t512-c448-m64-budgets`; images `images-v37` (dbgen keys), native-A 121.5 GB and merged-index-A 55.3 GB, loaded in 6.4 h. The uuid pilots' tags start `v38-pw0-uuid-`, and their images are `images-v37-uuid`, native-A 121.8 GB and merged-index-A 55.5 GB, loaded in 6.1 h.

### Which mode wins each combination (eleven views)

All pilots below completed, qualified in both modes, and recorded no errors. Cells as in [version 36's table](#which-mode-wins-each-combination-version-36).

| Keys | K | Arm | Total RF1 | Total RF2 | Verdict on the total | View RF1 / RF2 | Base RF1 / RF2 |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | merged-index, 63% | merged-index, 52% | **merged-index** | merged-index 70% / merged-index 71% | merged-index 32% / native 25% |
| dbgen | 10 | budgets-m64 | merged-index, 46% | merged-index, 27% | **merged-index** | merged-index 63% / merged-index 68% | native 5% / native 42% |
| dbgen | 100 | stock | merged-index, 48% | merged-index, 52% | **merged-index** | merged-index 63% / merged-index 69% | native 37% / native 45% |
| dbgen | 100 | budgets-m64 | merged-index, 53% | merged-index, 49% | **merged-index** | merged-index 68% / merged-index 70% | native 11% / native 35% |
| dbgen | 1,000 | stock | merged-index, 45% | merged-index, 48% | **merged-index** | merged-index 66% / merged-index 70% | native 42% / native 54% |
| dbgen | 1,000 | budgets-m64 | merged-index, 57% | merged-index, 57% | **merged-index** | merged-index 71% / merged-index 72% | native 6% / native 30% |
| uuid | 10 | stock | merged-index, 52% | merged-index, 51% | **merged-index** | merged-index 63% / merged-index 75% | level / native 42% |
| uuid | 10 | budgets-m64 | merged-index, 55% | merged-index, 53% | **merged-index** | merged-index 73% / merged-index 84% | merged-index 17% / native 33% |
| uuid | 100 | stock | merged-index, 60% | merged-index, 67% | **merged-index** | merged-index 74% / merged-index 85% | native 19% / native 54% |
| uuid | 100 | budgets-m64 | merged-index, 68% | merged-index, 73% | **merged-index** | merged-index 84% / merged-index 90% | level / native 43% |
| uuid | 1,000 | stock | merged-index, 69% | merged-index, 76% | **merged-index** | merged-index 83% / merged-index 91% | native 31% / native 32% |
| uuid | 1,000 | budgets-m64 | merged-index, 74% | merged-index, 74% | **merged-index** | merged-index 85% / merged-index 92% | level / native 40% |

- **The merged index has the lower total in every combination,** by 45 to 63% in RF1 and 27 to 57% in RF2 with dbgen keys, and by 52 to 74% and 51 to 76% with uuid keys. In each one the lead is larger than with ten views.
- **View circuit.** The merged index's is 63 to 71% faster in RF1 and 68 to 72% in RF2 with dbgen keys, and 63 to 85% and 75 to 92% with uuid keys.
- **Base, index upkeep included.** With dbgen keys native's is faster by 5 to 42% in RF1 and 25 to 54% in RF2, except in RF1 at K = 10 under stock, where the merged index's is 32% faster. With uuid keys, in RF1 the two are level at K = 10 under stock and native's is 19 and 31% faster at K = 100 and 1,000, and under budgets-m64 the merged index's is 17% faster at K = 10 and level above; in RF2 native's is 32 to 54% faster.
- **Against ten views** (version 36, same host, other code and images, one repetition each): native's total p50 is 32 to 87% higher, and the merged index's between 4% lower and 39% higher, with dbgen keys; with uuid keys, 24 to 62% and 2 to 35% higher.
- **An unexplained shift in the merged index's base.** With dbgen keys, under stock at K = 100 and 1,000 its base p50 is 32 to 73% higher than with ten views, while native's is within 3%. Under budgets-m64 at the same K it is within 7%. With uuid keys the changes from ten views (RF1 / RF2) are: under stock, merged index +11 / +4% and native −2 / −4% at K = 100, and +44 / +27% and +11 / +11% at K = 1,000; under budgets-m64, −4 / −3% and +16 / +17% at K = 100, and +4 / +39% and +4 / +1% at K = 1,000; at K = 10, −1 / +6% and 0 / −4% under stock, and +1 / +17% and +22 / +15% under budgets-m64. The cause has not been looked into.
- **Native ran short of memory at K = 10 under stock** (dbgen keys). It reached `memory.max` 6.9 million times in the window, against 119,365 times with ten views, and was not killed. Its RF1 view p50 was 67, 83 and 130 ms in the three pairs, and its RF2 view p99 rose from 0.1 to 7.9 s. The merged index reached the limit 876 times in the window; With uuid keys at the same K and arm, native reached it 4,091 times and the merged index 5,520 times; native's RF1 view p50 was 73, 76 and 81 ms in the three pairs, and its RF2 view p99 rose from 160 to 193 ms. Native's RF1 total p50 is higher with dbgen keys (108.31 ms) than with uuid keys (93.42 ms) at this K and arm, the only cell in which that is so for native. The windows of all the other runs record none. A rerun of this pilot at a larger limit has not been made.

### Total latency with eleven views

**The total (`base_ms + ivm_ms`, added per transaction; ms, p50 / p95 / p99), refreshes 2 and later:**

| Keys | K | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index |
| --- | ---: | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | 108.31 / 489.55 / 1702.48 | 39.73 / 55.29 / 64.09 | 114.01 / 949.47 / 5277.70 | 55.18 / 72.47 / 82.84 |
| dbgen | 10 | budgets-m64 | 34.35 / 42.70 / 46.31 | 18.60 / 21.89 / 23.94 | 47.04 / 58.36 / 63.55 | 34.45 / 41.65 / 44.98 |
| dbgen | 100 | stock | 189.50 / 221.48 / 237.49 | 97.99 / 110.93 / 115.84 | 267.54 / 311.17 / 332.92 | 129.51 / 144.91 / 152.46 |
| dbgen | 100 | budgets-m64 | 117.42 / 136.64 / 144.33 | 55.36 / 62.63 / 66.20 | 179.38 / 202.16 / 212.04 | 91.33 / 101.84 / 106.44 |
| dbgen | 1,000 | stock | 1169.93 / 1296.53 / 1405.90 | 649.25 / 688.23 / 694.55 | 1809.35 / 2087.48 / 2323.05 | 943.37 / 1125.85 / 1164.91 |
| dbgen | 1,000 | budgets-m64 | 919.72 / 990.61 / 1011.43 | 397.50 / 415.19 / 421.37 | 1442.85 / 1544.75 / 1574.98 | 621.45 / 659.28 / 669.90 |
| uuid | 10 | stock | 93.42 / 128.71 / 153.25 | 45.07 / 61.81 / 72.78 | 132.51 / 181.56 / 216.31 | 64.64 / 85.62 / 95.45 |
| uuid | 10 | budgets-m64 | 54.25 / 67.10 / 72.76 | 24.33 / 31.29 / 34.61 | 86.94 / 113.04 / 125.18 | 41.24 / 51.59 / 55.77 |
| uuid | 100 | stock | 286.28 / 325.97 / 342.42 | 113.38 / 130.80 / 136.99 | 527.35 / 604.17 / 662.89 | 172.83 / 199.87 / 214.16 |
| uuid | 100 | budgets-m64 | 251.66 / 293.22 / 312.06 | 79.62 / 92.96 / 99.37 | 525.14 / 599.55 / 642.26 | 142.66 / 169.66 / 177.20 |
| uuid | 1,000 | stock | 2058.68 / 2323.35 / 2475.77 | 638.03 / 747.09 / 776.96 | 5792.66 / 6176.75 / 6588.90 | 1406.23 / 1782.95 / 1835.85 |
| uuid | 1,000 | budgets-m64 | 1874.20 / 2207.56 / 2235.90 | 480.70 / 509.94 / 544.22 | 5590.42 / 5966.37 / 6133.25 | 1429.84 / 1496.09 / 1529.29 |

**The breakdown:** the view circuit (`ivm_ms`, p50 / p95 / p99) and the base (`base_ms`, p50). The two p50s do not add up to the total's.

| Keys | K | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index | base RF1 / RF2, native | base RF1 / RF2, merged-index |
| --- | ---: | --- | --- | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | 94.57 / 401.71 / 1603.51 | 28.11 / 41.92 / 48.74 | 96.77 / 807.99 / 4910.97 | 28.19 / 41.37 / 48.18 | 15.71 / 19.49 | 10.67 / 26.11 |
| dbgen | 10 | budgets-m64 | 25.72 / 33.35 / 36.78 | 9.39 / 11.95 / 13.30 | 32.78 / 42.77 / 47.28 | 10.43 / 13.45 / 14.99 | 8.65 / 14.00 | 9.13 / 24.11 |
| dbgen | 100 | stock | 164.23 / 193.38 / 205.67 | 60.21 / 69.51 / 75.08 | 235.31 / 275.92 / 296.34 | 73.45 / 84.66 / 91.15 | 24.29 / 31.24 | 38.57 / 56.66 |
| dbgen | 100 | budgets-m64 | 95.36 / 112.63 / 118.82 | 30.15 / 36.03 / 38.79 | 146.27 / 169.15 / 178.83 | 43.52 / 51.11 / 54.41 | 21.82 / 30.90 | 24.56 / 47.41 |
| dbgen | 1,000 | stock | 977.77 / 1100.45 / 1183.61 | 328.78 / 352.09 / 355.78 | 1607.96 / 1879.80 / 2074.68 | 486.25 / 526.45 / 538.97 | 188.67 / 205.26 | 324.79 / 444.21 |
| dbgen | 1,000 | budgets-m64 | 753.77 / 825.36 / 842.43 | 219.74 / 237.68 / 243.01 | 1258.65 / 1359.04 / 1400.15 | 357.69 / 383.68 / 392.29 | 165.97 / 184.87 | 176.54 / 263.33 |
| uuid | 10 | stock | 77.98 / 107.76 / 126.67 | 28.90 / 43.15 / 51.13 | 111.17 / 154.41 / 182.04 | 28.33 / 41.61 / 47.81 | 14.84 / 20.95 | 15.62 / 35.85 |
| uuid | 10 | budgets-m64 | 36.73 / 48.28 / 53.91 | 9.84 / 12.70 / 14.19 | 65.76 / 90.44 / 101.36 | 10.78 / 14.23 / 15.82 | 17.37 / 20.38 | 14.39 / 30.45 |
| uuid | 100 | stock | 243.50 / 278.15 / 293.50 | 62.71 / 74.13 / 78.62 | 481.55 / 555.75 / 615.89 | 72.29 / 83.97 / 90.53 | 40.97 / 46.29 | 50.32 / 100.42 |
| uuid | 100 | budgets-m64 | 198.72 / 241.22 / 256.67 | 32.56 / 38.38 / 41.43 | 472.51 / 545.57 / 588.12 | 47.78 / 56.14 / 60.11 | 49.94 / 53.80 | 47.48 / 94.80 |
| uuid | 1,000 | stock | 1816.30 / 2086.43 / 2237.56 | 307.69 / 338.47 / 349.13 | 5126.48 / 5522.63 / 5883.18 | 462.45 / 562.66 / 574.56 | 240.78 / 652.45 | 348.02 / 955.78 |
| uuid | 1,000 | budgets-m64 | 1624.06 / 1980.44 / 2014.20 | 239.45 / 264.60 / 275.22 | 4982.32 / 5313.31 / 5468.63 | 404.68 / 433.33 / 445.17 | 238.29 / 613.98 | 243.04 / 1025.90 |

### Details of the eleven-view pilots

**Reads per transaction** (`compare_arms.py`). The scan's reads are shared by the eleven views.

| Keys | K | Arm | worker device reads, native RF1 / RF2 | worker device reads, merged-index RF1 / RF2 | index per-run seeks RF1 / RF2 | runs skipped by the filter RF1 / RF2 | index device reads RF1 / RF2 |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | 133.6 / 187.7 | 47.2 / 113.2 | 2.0 / 4.8 | 9.6 / 23.4 | 11.33 / 8.04 |
| dbgen | 10 | budgets-m64 | 65.8 / 107.9 | 31.9 / 86.8 | 3.0 / 7.2 | 2.4 / 6.1 | 5.79 / 5.72 |
| dbgen | 100 | stock | 544.8 / 839.4 | 196.2 / 268.7 | 10.9 / 39.3 | 62.7 / 184.7 | 44.00 / 62.96 |
| dbgen | 100 | budgets-m64 | 375.2 / 614.0 | 117.1 / 194.2 | 16.3 / 59.4 | 13.8 / 52.2 | 31.92 / 47.37 |
| dbgen | 1,000 | stock | 4024.5 / 6423.3 | 1463.6 / 1583.3 | 99.2 / 382.7 | 453.8 / 1670.3 | 330.89 / 945.53 |
| dbgen | 1,000 | budgets-m64 | 3375.3 / 5417.5 | 949.1 / 1042.7 | 146.0 / 563.7 | 161.5 / 651.6 | 290.97 / 591.68 |
| uuid | 10 | stock | 211.6 / 379.9 | 64.9 / 148.0 | 2.3 / 5.6 | 9.8 / 22.8 | 12.66 / 8.74 |
| uuid | 10 | budgets-m64 | 158.2 / 296.8 | 53.4 / 109.6 | 3.4 / 8.2 | 4.0 / 10.1 | 6.43 / 6.28 |
| uuid | 100 | stock | 1072.1 / 2188.1 | 249.8 / 431.4 | 12.6 / 46.4 | 49.2 / 190.8 | 48.50 / 68.99 |
| uuid | 100 | budgets-m64 | 923.4 / 1999.9 | 207.8 / 369.9 | 18.3 / 67.3 | 22.7 / 85.0 | 35.26 / 52.58 |
| uuid | 1,000 | stock | 8231.1 / 22742.7 | 1559.6 / 3068.8 | 114.6 / 452.4 | 392.7 / 1903.3 | 363.84 / 1374.12 |
| uuid | 1,000 | budgets-m64 | 7653.7 / 22515.6 | 1102.6 / 2916.8 | 163.5 / 639.9 | 248.7 / 1004.5 | 320.60 / 1251.00 |

**Pressure and memory** (after each refresh; window peak / end RSS, MiB).

| Keys | K | Arm | Mode | Pressure | Merges (merger real time) | RSS peak / end |
| --- | ---: | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | native | critical × 5 | 152,948 (8318 s) | 962 / 914 |
| dbgen | 10 | stock | merged-index | critical × 5 | 38,826 (2327 s) | 850 / 793 |
| dbgen | 10 | budgets-m64 | native | critical × 5 | 38 (187 s) | 960 / 943 |
| dbgen | 10 | budgets-m64 | merged-index | critical × 5 | 9 (30 s) | 792 / 761 |
| dbgen | 100 | stock | native | critical × 5 | 24,325 (958 s) | 877 / 871 |
| dbgen | 100 | stock | merged-index | critical × 5 | 6,881 (576 s) | 792 / 762 |
| dbgen | 100 | budgets-m64 | native | critical × 5 | 35 (177 s) | 909 / 891 |
| dbgen | 100 | budgets-m64 | merged-index | critical × 5 | 9 (27 s) | 729 / 652 |
| dbgen | 1,000 | stock | native | critical × 5 | 3,032 (348 s) | 834 / 804 |
| dbgen | 1,000 | stock | merged-index | critical × 5 | 869 (280 s) | 722 / 699 |
| dbgen | 1,000 | budgets-m64 | native | critical × 5 | 41 (194 s) | 862 / 842 |
| dbgen | 1,000 | budgets-m64 | merged-index | critical × 5 | 5 (16 s) | 707 / 640 |
| uuid | 10 | stock | native | critical × 5 | 144,155 (5028 s) | 831 / 804 |
| uuid | 10 | stock | merged-index | critical × 5 | 42,840 (2603 s) | 836 / 778 |
| uuid | 10 | budgets-m64 | native | critical × 5 | 23 (44 s) | 805 / 772 |
| uuid | 10 | budgets-m64 | merged-index | critical × 5 | 8 (91 s) | 758 / 742 |
| uuid | 100 | stock | native | critical × 5 | 29,154 (1124 s) | 740 / 720 |
| uuid | 100 | stock | merged-index | critical × 5 | 7,944 (719 s) | 775 / 752 |
| uuid | 100 | budgets-m64 | native | critical × 5 | 28 (64 s) | 755 / 733 |
| uuid | 100 | budgets-m64 | merged-index | critical × 5 | 8 (95 s) | 713 / 704 |
| uuid | 1,000 | stock | native | critical × 5 | 3,015 (190 s) | 705 / 677 |
| uuid | 1,000 | stock | merged-index | critical × 5 | 873 (371 s) | 715 / 677 |
| uuid | 1,000 | budgets-m64 | native | critical × 5 | 37 (68 s) | 727 / 697 |
| uuid | 1,000 | budgets-m64 | merged-index | critical × 5 | 10 (81 s) | 687 / 662 |

### Prefetch window 4, uuid keys (2026-12-27)

The pilots above repeated with `--prefetch-window 4` on the same host, images and code (`9bfd2e24f`), tags `v38-pw4-uuid-…`; one repetition each. In both modes a run's cursor then has up to 4 blocks per column outstanding while it visits keys known ahead of time ([batched-partner-reads.md](../../../docs/design/merged-index/batched-partner-reads.md)). All of them completed and qualified in both modes, and none reached `memory.max` in its window. dbgen keys, K = 10 and the default window of 1 are not measured.

**Which mode wins at window 4:**

| Keys | K | Arm | Total RF1 | Total RF2 | Verdict on the total | View RF1 / RF2 | Base RF1 / RF2 |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| uuid | 100 | stock | merged-index, 62% | merged-index, 66% | **merged-index** | merged-index 78% / merged-index 86% | native 15% / native 51% |
| uuid | 100 | budgets-m64 | merged-index, 67% | merged-index, 71% | **merged-index** | merged-index 87% / merged-index 92% | native 5% / native 43% |
| uuid | 1,000 | stock | merged-index, 66% | merged-index, 64% | **merged-index** | merged-index 85% / merged-index 91% | native 40% / native 56% |
| uuid | 1,000 | budgets-m64 | merged-index, 78% | merged-index, 76% | **merged-index** | merged-index 89% / merged-index 93% | merged-index 6% / native 23% |

**Total latency at window 4** (ms, p50 / p95 / p99, refreshes 2 and later):

| Keys | K | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index |
| --- | ---: | --- | --- | --- | --- | --- |
| uuid | 100 | stock | 252.53 / 285.72 / 299.38 | 96.89 / 110.35 / 114.56 | 441.05 / 507.10 / 536.52 | 151.73 / 171.25 / 180.28 |
| uuid | 100 | budgets-m64 | 217.75 / 261.97 / 283.50 | 70.88 / 82.96 / 88.11 | 440.45 / 498.72 / 525.87 | 127.50 / 142.52 / 148.99 |
| uuid | 1,000 | stock | 1612.21 / 1931.83 / 2036.13 | 540.94 / 623.25 / 642.78 | 3796.41 / 4026.12 / 4138.75 | 1369.99 / 1508.84 / 1541.62 |
| uuid | 1,000 | budgets-m64 | 1567.40 / 1949.63 / 2055.51 | 351.08 / 368.89 / 380.46 | 3925.63 / 4142.41 / 4247.36 | 958.64 / 1016.65 / 1035.18 |

**The breakdown at window 4:**

| Keys | K | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index | base RF1 / RF2, native | base RF1 / RF2, merged-index |
| --- | ---: | --- | --- | --- | --- | --- | --- | --- |
| uuid | 100 | stock | 208.95 / 240.84 / 255.07 | 46.94 / 53.66 / 56.52 | 393.35 / 451.79 / 483.28 | 54.42 / 62.52 / 66.07 | 42.17 / 47.55 | 49.78 / 96.63 |
| uuid | 100 | budgets-m64 | 170.67 / 214.70 / 238.54 | 21.61 / 24.77 / 26.76 | 388.60 / 444.70 / 471.07 | 31.63 / 35.73 / 37.48 | 46.96 / 54.67 | 49.47 / 96.24 |
| uuid | 1,000 | stock | 1408.86 / 1731.68 / 1836.52 | 204.53 / 219.55 / 230.61 | 3325.11 / 3514.88 / 3603.36 | 303.53 / 354.74 / 374.20 | 208.80 / 474.47 | 345.44 / 1070.62 |
| uuid | 1,000 | budgets-m64 | 1339.24 / 1747.73 / 1821.38 | 142.25 / 153.45 / 158.79 | 3371.63 / 3595.29 / 3666.34 | 236.06 / 252.77 / 256.24 | 225.30 / 554.19 | 211.82 / 724.35 |

**Change of the p50 from window 0 to window 4** (RF1 / RF2; negative is faster):

| K | Arm | Total, native | Total, merged-index | View, native | View, merged-index | Base, native | Base, merged-index |
| ---: | --- | --- | --- | --- | --- | --- | --- |
| 100 | stock | −12% / −16% | −15% / −12% | −14% / −18% | −25% / −25% | +3% / +3% | −1% / −4% |
| 100 | budgets-m64 | −13% / −16% | −11% / −11% | −14% / −18% | −34% / −34% | −6% / +2% | +4% / +2% |
| 1,000 | stock | −22% / −34% | −15% / −3% | −22% / −35% | −34% / −34% | −13% / −27% | −1% / +12% |
| 1,000 | budgets-m64 | −16% / −30% | −27% / −33% | −18% / −32% | −41% / −42% | −5% / −10% | −13% / −29% |

- **The merged index still has the lower total in every combination,** by 62 to 78% in RF1 and 64 to 76% in RF2, against 60 to 74% and 67 to 76% at window 0. Its lead grows in three of the eight cells (RF1 under stock at K = 100, and both refreshes under budgets-m64 at K = 1,000) and shrinks in the other five, by 1 to 12 points.
- **Window 4 lowers the total p50 in both modes in every cell:** native's by 12 to 34%, the merged index's by 3 to 33%.
- **View circuit.** The merged index's p50 falls by 25 to 42% and native's by 14 to 35%. The merged index's falls more in every cell except RF2 under stock at K = 1,000, where the two are within 1 point.
- **Base, index upkeep included.** At K = 100 both modes are within 6% of window 0. At K = 1,000 both fall, except the merged index's under stock: RF1 is level and RF2 is 12% higher, which leaves its RF2 total only 3% lower than at window 0. The cause has not been looked into.

### Disk space with eleven views

Measured on `images-v37` and `images-v37-uuid` with `image_space.py`, before any refresh. GB, the sum of run files.

| Part | native, dbgen | merged-index, dbgen | native, uuid | merged-index, uuid |
| --- | ---: | ---: | ---: | ---: |
| View operators' state (native: the operators' traces; merged-index: the traces above the trie pipeline) | 77.77 | 9.09 | 78.08 | 9.09 |
| Merged index | — | 6.78 | — | 6.96 |
| **State that maintains the views** | **77.77** | **15.87** | **78.08** | **16.05** |
| Materialized views (eleven) | 24.01 | 23.99 | 24.00 | 24.00 |
| Base tables | 15.40 | 15.40 | 15.43 | 15.43 |
| **Total compared** | **117.18** | **55.27** | **117.51** | **55.47** |
| Left out of the comparison ([the exclusion](#the-size-comparisons-exclusion)) | 4.30 | — | 4.30 | — |
| Total on disk | 121.49 | 55.27 | 121.81 | 55.47 |

- **The state that maintains the views is 80% smaller in the merged-index mode** with dbgen keys and 79% with uuid keys, and the whole image 53% smaller with either.
- **Against ten views,** native's state is 10.67 GB larger and the merged-index mode's 0.05 GB larger with dbgen keys, and 10.70 and 0.05 GB with uuid keys.
- **Columns.** COL's payloads carry the columns of all eleven COL queries, and native now holds those of the same eleven views.

## Version 36: the clustered pilots, ten views (2026-12-24)

**Status: complete.** The twelve timed pilots and the four K = 10 `--diagnostics` reruns of [the matrix](DECISIONS.md#2026-12-22-the-version-36-pilots-clustered-customers-k--10-100-and-1000) are measured. One rerun, dbgen stock, needed a second attempt ([below](#the-diagnostics-reruns-at-version-36)).

**Settings.**
- **The views.** `V3 V12 V4 V10 V5 V18 V7 V8 V22 V13`, timed together as the view circuit. `V21` (version 37) is not in these runs.
- **Host.** The fifth Linux host (from 2026-12-22), the same hardware type as the fourth: Xeon Silver 4114, 40 cores, 187 GiB, Intel SSDSC2BB48 SSD (ext4, 512-byte sectors), Ubuntu kernel 6.8.0. Governor `performance`, turbo off. Its raw artifacts go with it; the tables here are the record.
- **Code.** Revision `3057d8a63`, a clean checkout, measurement version 36, image sources digest `0d48ecbc6c58…`.
- **Run settings.** A-seek, 3 refresh pairs, target 512 MiB, cgroup 1 GiB, one repetition. stock is `rss` with a 512 MiB cache; budgets-m64 is a 448 MiB cache, a 64 MiB memtable and a pool of 2 compaction jobs. Tags `v36-t512-c512` and `v36-t512-c448-m64-budgets`, with `v36-uuid-` for uuid keys.
- **Images, `images-v36` (dbgen keys).** native-A 110.7 GB, merged-index-A 55.2 GB, before [the size comparison's exclusion](#the-size-comparisons-exclusion). The first native load failed: its compaction did not drain within the default 3,600 s. `--complete-images` reloaded it alone with `--compaction-timeout-secs 21600`, where the drain took 5,184 s, and kept the merged-index image of the first build. The load times are not comparable: the two loads had different caches and concurrency.
- **Images, `images-v36-uuid`.** native-A 111.0 GB, merged-index-A 55.4 GB, both loaded at once in 5.2 h with the same longer timeout.
- **Memory limit.** No run was OOM-killed at 1 GiB. The K = 10 stock runs reached `memory.max`, in both modes and with both keys; no other run did.

### Which mode wins each combination (version 36)

All pilots below completed, qualified in both modes, and recorded no errors. A cell names the mode with the lower p50, then how far below the other mode's p50 it is; "level" means within 5%. Refreshes 2 and later.

| Keys | K | Arm | Total RF1 | Total RF2 | Verdict on the total | View RF1 / RF2 | Base RF1 / RF2 |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | merged-index, 41% | merged-index, 34% | **merged-index** | merged-index 49% / merged-index 58% | level / native 38% |
| dbgen | 10 | budgets-m64 | merged-index, 30% | merged-index, 15% | **merged-index** | merged-index 49% / merged-index 57% | native 8% / native 34% |
| dbgen | 100 | stock | merged-index, 39% | merged-index, 45% | **merged-index** | merged-index 49% / merged-index 61% | native 6% / native 28% |
| dbgen | 100 | budgets-m64 | merged-index, 30% | merged-index, 35% | **merged-index** | merged-index 49% / merged-index 59% | native 12% / native 30% |
| dbgen | 1,000 | stock | merged-index, 33% | merged-index, 45% | **merged-index** | merged-index 47% / merged-index 60% | level / native 22% |
| dbgen | 1,000 | budgets-m64 | merged-index, 26% | merged-index, 36% | **merged-index** | merged-index 43% / merged-index 56% | native 9% / native 33% |
| uuid | 10 | stock | merged-index, 44% | merged-index, 45% | **merged-index** | merged-index 57% / merged-index 71% | native 6% / native 35% |
| uuid | 10 | budgets-m64 | merged-index, 44% | merged-index, 47% | **merged-index** | merged-index 68% / merged-index 81% | level / native 32% |
| uuid | 100 | stock | merged-index, 51% | merged-index, 58% | **merged-index** | merged-index 66% / merged-index 81% | native 7% / native 50% |
| uuid | 100 | budgets-m64 | merged-index, 52% | merged-index, 61% | **merged-index** | merged-index 76% / merged-index 86% | native 13% / native 53% |
| uuid | 1,000 | stock | merged-index, 64% | merged-index, 72% | **merged-index** | merged-index 78% / merged-index 89% | native 10% / native 22% |
| uuid | 1,000 | budgets-m64 | merged-index, 63% | merged-index, 72% | **merged-index** | merged-index 79% / merged-index 90% | level / native 18% |

- **With dbgen keys the merged index has the lower total in every combination,** by 26 to 41% in RF1 and 15 to 45% in RF2.
- **With uuid keys it is lower in every combination too, by more:** 44 to 64% in RF1 and 45 to 72% in RF2. In each combination the lead is larger than with dbgen keys.
- **The two parts pull in opposite directions.** The merged index's view circuit is 43 to 61% faster with dbgen keys and 57 to 90% with uuid keys. Its base is level or slower: native's base is up to 13% faster in RF1, and in RF2 22 to 38% with dbgen keys and 18 to 53% with uuid keys. The base includes the merged index's upkeep.
- **A transaction grows with K, a refresh does not.** The three K split the same 15,000 orders per refresh into about 6,000, 735 and 75 transactions, so p50 compares modes within one K.
- **Limits.** One repetition, clustered customers only. Version 28 measured three views on another machine, so the shift from it is not attributed to a cause.

### Total latency at version 36

**The total (`base_ms + ivm_ms`, added per transaction; ms, p50 / p95 / p99), refreshes 2 and later:**

| Keys | K | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index |
| --- | ---: | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | 57.94 / 75.84 / 86.26 | 34.39 / 49.07 / 58.26 | 73.35 / 103.03 / 260.93 | 48.30 / 64.14 / 73.75 |
| dbgen | 10 | budgets-m64 | 24.62 / 27.72 / 29.13 | 17.35 / 20.57 / 22.42 | 35.74 / 41.57 / 44.53 | 30.23 / 35.44 / 38.06 |
| dbgen | 100 | stock | 131.46 / 142.54 / 149.02 | 80.81 / 92.78 / 99.92 | 202.32 / 229.31 / 242.40 | 110.30 / 124.86 / 130.19 |
| dbgen | 100 | budgets-m64 | 76.94 / 84.12 / 90.14 | 53.52 / 59.36 / 62.41 | 131.26 / 146.04 / 155.66 | 85.70 / 94.49 / 97.47 |
| dbgen | 1,000 | stock | 699.94 / 740.80 / 752.79 | 465.73 / 489.69 / 498.63 | 1240.83 / 1358.41 / 1429.36 | 683.31 / 906.59 / 954.73 |
| dbgen | 1,000 | budgets-m64 | 551.05 / 598.50 / 617.28 | 406.14 / 428.94 / 436.32 | 1012.25 / 1061.00 / 1112.47 | 644.34 / 676.93 / 693.65 |
| uuid | 10 | stock | 73.03 / 91.83 / 104.22 | 41.21 / 58.91 / 70.16 | 107.21 / 140.49 / 158.37 | 59.17 / 80.68 / 92.20 |
| uuid | 10 | budgets-m64 | 40.03 / 48.66 / 52.66 | 22.36 / 27.70 / 30.17 | 66.40 / 85.09 / 93.38 | 35.09 / 45.65 / 49.97 |
| uuid | 100 | stock | 198.88 / 221.25 / 232.53 | 98.24 / 114.83 / 121.53 | 377.56 / 427.82 / 450.79 | 158.24 / 180.58 / 192.60 |
| uuid | 100 | budgets-m64 | 163.57 / 188.86 / 198.84 | 77.81 / 92.63 / 96.74 | 356.16 / 398.15 / 416.17 | 140.31 / 165.35 / 173.48 |
| uuid | 1,000 | stock | 1373.05 / 1524.05 / 1598.35 | 489.92 / 535.07 / 549.11 | 4002.99 / 4263.26 / 4419.04 | 1119.20 / 1402.80 / 1447.52 |
| uuid | 1,000 | budgets-m64 | 1156.53 / 1439.05 / 1482.84 | 430.00 / 461.17 / 472.19 | 3825.83 / 4079.28 / 4120.35 | 1055.97 / 1130.26 / 1150.51 |

The total leaves out the driver's own work: input checks and preparation, RF2 discovery, the net-delta read, base eviction, cleanup and sampling ([timing definitions](#timing-definitions)).

**The breakdown:** the view circuit (`ivm_ms`, p50 / p95 / p99) and the base (`base_ms`, p50). The two p50s do not add up to the total's.

| Keys | K | Arm | RF1 native | RF1 merged-index | RF2 native | RF2 merged-index | base RF1 / RF2, native | base RF1 / RF2, merged-index |
| --- | ---: | --- | --- | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | 48.04 / 64.26 / 73.60 | 24.47 / 37.66 / 43.56 | 57.98 / 83.71 / 191.40 | 24.28 / 36.73 / 42.29 | 8.94 / 14.46 | 9.09 / 23.30 |
| dbgen | 10 | budgets-m64 | 16.21 / 18.72 / 20.04 | 8.21 / 10.71 / 11.75 | 21.57 / 26.77 / 29.19 | 9.25 / 12.30 / 13.78 | 8.33 / 13.85 | 9.08 / 20.92 |
| dbgen | 100 | stock | 106.91 / 117.46 / 122.76 | 54.44 / 65.01 / 70.86 | 171.22 / 195.10 / 208.26 | 66.76 / 78.98 / 84.19 | 24.20 / 30.91 | 25.86 / 42.90 |
| dbgen | 100 | budgets-m64 | 54.11 / 60.97 / 65.18 | 27.59 / 32.81 / 35.74 | 99.56 / 113.26 / 121.33 | 40.71 / 47.53 / 51.80 | 22.63 / 31.83 | 25.72 / 45.30 |
| dbgen | 1,000 | stock | 515.26 / 546.90 / 563.09 | 275.23 / 295.25 / 302.89 | 1038.40 / 1157.54 / 1222.11 | 419.09 / 454.60 / 479.09 | 184.18 / 199.66 | 189.01 / 257.26 |
| dbgen | 1,000 | budgets-m64 | 379.28 / 427.42 / 441.22 | 217.03 / 236.58 / 243.59 | 819.36 / 869.49 / 926.70 | 359.72 / 384.36 / 392.21 | 171.88 / 189.42 | 188.86 / 281.26 |
| uuid | 10 | stock | 57.10 / 72.66 / 81.72 | 24.59 / 38.16 / 46.74 | 84.28 / 113.08 / 128.55 | 24.34 / 37.37 / 43.29 | 14.86 / 21.92 | 15.74 / 33.97 |
| uuid | 10 | budgets-m64 | 25.57 / 31.59 / 34.31 | 8.10 / 10.57 / 11.83 | 46.71 / 63.62 / 71.15 | 8.88 / 11.94 / 13.49 | 14.23 / 17.74 | 14.24 / 26.00 |
| uuid | 100 | stock | 155.91 / 176.60 / 184.08 | 52.35 / 62.34 / 68.14 | 329.77 / 378.36 / 402.38 | 61.81 / 72.94 / 79.03 | 41.86 / 48.03 | 45.24 / 96.37 |
| uuid | 100 | budgets-m64 | 119.94 / 147.94 / 157.80 | 28.38 / 34.63 / 38.70 | 308.21 / 350.93 / 367.99 | 41.77 / 49.34 / 52.55 | 43.18 / 46.13 | 49.49 / 97.60 |
| uuid | 1,000 | stock | 1148.70 / 1310.02 / 1378.44 | 248.79 / 265.25 / 270.98 | 3425.98 / 3667.15 / 3791.99 | 369.27 / 440.08 / 475.15 | 216.55 / 590.08 | 241.15 / 752.25 |
| uuid | 1,000 | budgets-m64 | 927.03 / 1214.09 / 1264.50 | 196.02 / 218.50 / 226.25 | 3212.42 / 3448.33 / 3506.99 | 316.15 / 344.74 / 352.39 | 230.17 / 607.35 | 234.23 / 739.29 |

### Details of the version 36 pilots

**Reads per transaction** (`compare_arms.py`). The scan's reads are shared by the ten views.

| Keys | K | Arm | worker device reads, native RF1 / RF2 | worker device reads, merged-index RF1 / RF2 | index per-run seeks RF1 / RF2 | runs skipped by the filter RF1 / RF2 | index device reads RF1 / RF2 |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| dbgen | 10 | stock | 93.5 / 149.6 | 37.5 / 98.9 | 2.2 / 5.3 | 9.6 / 24.7 | 12.00 / 8.91 |
| dbgen | 10 | budgets-m64 | 46.1 / 87.1 | 32.0 / 71.9 | 3.2 / 7.7 | 3.2 / 8.1 | 6.16 / 6.19 |
| dbgen | 100 | stock | 378.4 / 681.3 | 137.8 / 205.4 | 12.0 / 43.2 | 56.9 / 193.8 | 47.73 / 67.96 |
| dbgen | 100 | budgets-m64 | 215.2 / 427.5 | 117.7 / 180.1 | 17.4 / 63.5 | 17.8 / 67.4 | 33.87 / 51.26 |
| dbgen | 1,000 | stock | 2313.3 / 4569.9 | 1030.9 / 1140.0 | 108.7 / 421.3 | 441.6 / 1776.1 | 346.76 / 845.43 |
| dbgen | 1,000 | budgets-m64 | 1867.4 / 3716.7 | 961.1 / 1040.1 | 156.3 / 600.4 | 213.0 / 910.1 | 309.58 / 671.70 |
| uuid | 10 | stock | 160.2 / 291.6 | 65.4 / 141.7 | 2.0 / 4.8 | 9.2 / 21.2 | 11.40 / 7.45 |
| uuid | 10 | budgets-m64 | 106.6 / 211.5 | 53.4 / 94.7 | 3.0 / 7.3 | 2.4 / 6.1 | 5.80 / 5.52 |
| uuid | 100 | stock | 708.0 / 1542.5 | 231.2 / 405.2 | 10.9 / 39.6 | 51.1 / 166.3 | 44.42 / 58.43 |
| uuid | 100 | budgets-m64 | 581.5 / 1365.4 | 211.2 / 355.9 | 16.3 / 59.7 | 15.0 / 55.0 | 31.96 / 45.84 |
| uuid | 1,000 | stock | 5329.1 / 15903.3 | 1199.1 / 2588.8 | 99.2 / 385.6 | 453.9 / 1649.5 | 321.18 / 1142.93 |
| uuid | 1,000 | budgets-m64 | 4669.1 / 15853.7 | 1070.8 / 2380.2 | 145.2 / 564.5 | 178.9 / 747.3 | 292.79 / 946.64 |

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
| uuid | 10 | stock | native | critical × 5 | 111,633 (4269 s) | 842 / 811 |
| uuid | 10 | stock | merged-index | critical × 5 | 42,083 (2448 s) | 820 / 784 |
| uuid | 10 | budgets-m64 | native | critical × 5 | 23 (63 s) | 778 / 733 |
| uuid | 10 | budgets-m64 | merged-index | critical × 5 | 6 (51 s) | 765 / 742 |
| uuid | 100 | stock | native | critical × 5 | 21,379 (958 s) | 741 / 714 |
| uuid | 100 | stock | merged-index | critical × 5 | 7,304 (534 s) | 758 / 736 |
| uuid | 100 | budgets-m64 | native | critical × 5 | 23 (68 s) | 736 / 702 |
| uuid | 100 | budgets-m64 | merged-index | critical × 5 | 7 (56 s) | 706 / 672 |
| uuid | 1,000 | stock | native | critical × 5 | 2,196 (219 s) | 700 / 676 |
| uuid | 1,000 | stock | merged-index | critical × 5 | 757 (152 s) | 697 / 677 |
| uuid | 1,000 | budgets-m64 | native | critical × 5 | 33 (124 s) | 722 / 687 |
| uuid | 1,000 | budgets-m64 | merged-index | critical × 5 | 6 (48 s) | 691 / 650 |

### The diagnostics reruns at version 36

**Writes by kind** (`spill_kinds.py` on the `--diagnostics` reruns, which run in an 8 GiB cgroup, so their timings are not the timed pilots' and are not reported). KiB per transaction in the window, which has 36,170 transactions. "—" means no file of that kind.

| Keys, layout | Arm | Mode | view compaction | view memtable flush | view step-built | view insert spill | base compaction | base memtable flush | files in the window |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| dbgen, clustered | stock | native | 1,603.7 | — | 86.4 | 37.9 | 191.9 | — | 2,178,933 |
| dbgen, clustered | stock | merged-index | 984.5 | — | 105.5 | 5.5 | 282.5 | — | 1,663,199 |
| dbgen, clustered | budgets-m64 | native | 23.6 | 14.1 | — | — | 1.2 | 2.2 | 258 |
| dbgen, clustered | budgets-m64 | merged-index | 13.5 | 5.2 | — | — | — | 1.9 | 63 |
| uuid, clustered | stock | native | 2,180.9 | — | 86.3 | 37.9 | 264.3 | — | 2,208,378 |
| uuid, clustered | stock | merged-index | 1,099.8 | — | 106.2 | 5.5 | 320.2 | — | 1,680,964 |
| uuid, clustered | budgets-m64 | native | 33.3 | 14.2 | — | — | 1.2 | 2.3 | 250 |
| uuid, clustered | budgets-m64 | merged-index | 25.6 | 5.2 | — | — | — | 1.9 | 63 |

**The sums, KiB per transaction** (the base includes the index upkeep):

| Keys | Arm | View, native | View, merged-index | Base, native | Base, merged-index |
| --- | --- | ---: | ---: | ---: | ---: |
| dbgen | stock | 1,728.0 | 1,095.5 (37% less) | 191.9 | 282.5 (47% more) |
| dbgen | budgets-m64 | 37.7 | 18.7 (50% less) | 3.4 | 1.9 (44% less) |
| uuid | stock | 2,305.1 | 1,211.5 (47% less) | 264.3 | 320.2 (21% more) |
| uuid | budgets-m64 | 47.5 | 30.8 (35% less) | 3.5 | 1.9 (46% less) |

- **Under stock** both modes also have base insert spills, below 0.05 KiB per transaction and left out of the tables.
- **Under budgets** no insert spilled and no file was built during a step in either mode: every file is a memtable flush or a compaction output.
- **The process RSS peak** of the reruns, native and merged-index: 7.0 and 4.2 GB under stock with dbgen keys, 6.9 and 4.2 GB with uuid keys; 6.4 and 3.9 GB under budgets with dbgen keys, 6.3 and 3.9 GB with uuid keys. No run was OOM-killed. Native under stock reached `memory.max` 863 times (dbgen) and 813 times (uuid) in the window; the others never did.
- **Disk headroom.** The uuid stock rerun completed, but the 368 GB partition's free space fell to 0.4 GB during it.

**The first dbgen stock attempt failed** (2026-12-23, 8 GiB cgroup): native filled the 368 GB partition, not its memory, after it had reported two of its six refreshes. The files it had written, 673,000 of them and 58.4 GB, were all still in its storage directory, beside the 110.7 GB image copy, whereas the timed native run of the same arm wrote 75.5 GB in its window and grew by 9 GB. Why a `--diagnostics` run keeps them is not known. The second attempt had the same settings and more free disk, and is the one in the table; the free space fell to 27 GB during it.

### Disk space at version 36

Measured on `images-v36` and `images-v36-uuid` with `image_space.py`, before any refresh. GB, the sum of run files.

| Part | dbgen, native | dbgen, merged-index | uuid, native | uuid, merged-index |
| --- | ---: | ---: | ---: | ---: |
| View operators' state (native: the operators' traces; merged-index: the traces above the trie pipeline) | 67.10 | 9.04 | 67.38 | 9.05 |
| Merged index | — | 6.79 | — | 6.95 |
| **State that maintains the views** | **67.10** | **15.82** | **67.38** | **16.00** |
| Materialized views (ten) | 23.90 | 23.91 | 23.90 | 23.91 |
| Base tables | 15.42 | 15.43 | 15.43 | 15.45 |
| **Total compared** | **106.42** | **55.16** | **106.71** | **55.36** |
| Left out of the comparison (below) | 4.30 | — | 4.30 | — |
| Total on disk | 110.72 | 55.16 | 111.01 | 55.36 |

- **The state that maintains the views is 76% smaller in the merged-index mode** with either keys, and the whole image 48% smaller.
- **Left out** ([the exclusion](#the-size-comparisons-exclusion)): the four native traces that only a Nation or Region delta reads, `0-c1-193` (`SL` by `s_nationkey`, 3.92 GB), `0-c1-127` (`Customer` by `c_nationkey`, 0.38 GB), and `0-c1-161` and `0-c1-166` (Region and Nation, under 1 MB). Their ids were resolved by `trace_inventory.py` at SF 0.01 on this host, for the same circuit.
- **The merged-index mode's largest trace above the trie pipeline** is `0-c1-104`, the stored `W` that `V5`, `V7` and `V8` share: 7.04 GB, more than the index itself.
- **Not like-for-like in columns.** COL's payloads carry the columns of all eleven COL queries; native holds only those of the ten views.

## Earlier results no newer run replaces

Each row keeps information that version 36 does not give yet. The full sections are in [MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md). These runs have only the view and base medians: their totals cannot be recovered, because the raw artifacts are gone. All are one repetition at K = 10. A cell names the mode with the lower p50 and by how much, RF1 / RF2.

**Scattered customers** (version 27, `V3` and `V12`), the only scattered runs with COL's full payloads:

| Keys | Arm | View RF1 / RF2 | Base RF1 / RF2 |
| --- | --- | --- | --- |
| dbgen | stock | native 50% / native 53% | native 22% / native 63% |
| dbgen | budgets-m64 | native 44% / merged-index 10% | level / native 40% |
| uuid | stock | merged-index 12% / merged-index 59% | merged-index 18% / native 55% |
| uuid | budgets-m64 | native 48% / merged-index 58% | level / native 50% |

**The view circuit as views are added** (clustered, view p50, RF1 / RF2). The rows differ in host, and version 23 also in payload (Q3's columns only), so they do not isolate what the added views cause.

| Views (version) | dbgen, stock | dbgen, budgets-m64 | uuid, stock | uuid, budgets-m64 |
| --- | --- | --- | --- | --- |
| 1: `V3` (23) | native 18% / merged-index 17% | native 28% / native 10% | merged-index 24% / merged-index 60% | native 32% / merged-index 57% |
| 2: + `V12` (27) | native 34% / native 56% | native 7% / merged-index 12% | merged-index 29% / merged-index 58% | level / merged-index 61% |
| 3: + `V4` (28) | native 62% / native 58% | native 19% / level | merged-index 26% / merged-index 55% | level / merged-index 65% |
| 10: + `V10` to `V13` (36) | merged-index 49% / merged-index 58% | merged-index 49% / merged-index 57% | merged-index 57% / merged-index 71% | merged-index 68% / merged-index 81% |
| 11: + `V21` (38, prefetch off) | merged-index 70% / merged-index 71% | merged-index 63% / merged-index 68% | merged-index 63% / merged-index 75% | merged-index 73% / merged-index 84% |

## Dimensions

### Active

| Dimension | Arms | Selected by | Own images? | Measured | Next | Decision |
| --- | --- | --- | --- | --- | --- | --- |
| Memory model | `stock` (`rss`, 512 MiB cache, memtable off); `budgets-m64` (448 MiB cache, 64 MiB memtable, a pool of 2 compaction jobs). Both are kept for the paper | `--memory-model rss\|budgets`, `--memtable-mib`, `--compaction-jobs` | no | both arms: ten and eleven views, both keys | — | [arms](DECISIONS.md#2026-12-03-the-memory-arms-are-stock-and-budgets-the-memtables-steady-state-is-measured-first), [64 MiB](DECISIONS.md#2026-12-04-the-memtable-is-64-mib-the-matrix-runs-the-full-k--10-cross-first), [memory model](../../../docs/design/merged-index/decisions.md#2026-11-23-the-memtable-dimension-becomes-the-memory-model-rss-pressure-against-budgets) |
| Order keys | `dbgen` (default), `uuid` | `prepare_inputs.py --order-keys`; images from `<out>/base` | yes | ten and eleven views, both | — | [decision](DECISIONS.md#2026-11-19-order-keys-are-a-dimension-dbgen-sequence-uuid) |
| Transaction size | K = 10, 100, 1,000; the TPC-H batch later | `prepare_inputs.py --transaction-rows`, one `--out` per K | no | all three K: ten and eleven views, both keys | — | [decision](DECISIONS.md#2026-11-17-transaction-size-is-a-dimension-small-transactions-first) |
| Workload | clustered, scattered | the refresh list (`clustered/`, `scattered/`) | no | clustered, version 36; scattered, [version 27](#earlier-results-no-newer-run-replaces) | scattered is left out of version 36 ([2026-12-22](DECISIONS.md#2026-12-22-the-version-36-pilots-clustered-customers-k--10-100-and-1000)) | [decision](DECISIONS.md#2026-11-17-clustered-rf1-draws-tpc-cs-nurand-in-sessions-only-eligible-customers-order) |
| Device | SSD; hard disk as a probe | `--storage-path`, `--device-label` | no | SSD | the hard-disk probe, not decided | [decision](DECISIONS.md#2026-11-16-the-ssd-runs-the-campaign-the-hard-disk-only-a-pilot-probe) |
| Repetitions | 1 (pilot), 3 (campaign) | `--runs` | no | 1 | `--runs 3`, not decided | — |

### Decided

Each row is a fixed setting of every run. The reasoning is as the decision entry records it.

| Dimension | Decided setting | Dropped | Date | Reasoning | Last result |
| --- | --- | --- | --- | --- | --- |
| Prefix truncation | on (arm A), with value-header elision on; the runner always passes both encodings | arm B (prefix truncation off) and the runner's two switches | [2026-11-18](DECISIONS.md#2026-11-18-arm-b-and-the-step-pass-are-retired), [2026-12-03](DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open) | The 2026-11-18 entry records the user's decision and no further reason; native rows never qualify for either encoding. | v14: B was slower in merged-index mode (RF1 5.55 against 4.51 clustered, 8.82 against 8.06 scattered); native was the same |
| Session pass | `seek`, and the driver has no option | `step` (DBSP keeps `Pass::Step` as a test oracle) | [2026-11-18](DECISIONS.md#2026-11-18-the-step-arms-are-dropped), [2026-12-03](DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open) | Under `step` a small transaction walks about half the index from the session's start. | A-step's merged-index run read 15 GB in 49 min and was stopped |
| Setup compaction | off | on (kept as `--setup-full-compaction`) | [2026-11-09](DECISIONS.md#2026-11-09-no-setup-compaction-is-the-default-workload) | No compaction before the refreshes is the more realistic workload; the flag isolates fragmentation. | v4–6 macOS smoke ran with it on |
| Prefix filter | on; the runner always passes `--index-prefix-filter` | off | [2026-12-03](DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open) | A measured pure win: p50 down 10–13% and index seeks down about 4×, mostly CPU. | v17: merged-index off 4.56 / 3.36, on 3.98 / 3.06 |
| Compaction memory | the job-limited pool (`--compaction-jobs`, default 2) under `budgets` | the charge, deferred: it stays in the driver and DBSP as `--compaction-memory charge`, and the runner does not offer it | [2026-12-03](DECISIONS.md#2026-12-03-the-settled-arms-leave-the-runner-rss-against-budgets-stays-open) | When this was decided, `budgets` had not been measured, so a sub-arm waited for its parent. | the pool is part of `budgets-m64`; the charge is not measured |
| Filter residency | storage-resident Bloom filters, read through the buffer cache | memory-resident | [2026-11-18](DECISIONS.md#2026-11-18-bloom-filters-are-storage-resident-read-through-the-buffer-cache) | Resident filters took 305 MiB native and 461 MiB merged-index; two were never probed. A budget beats a per-spine opt-out (RocksDB's partitioned filters). | v14 window start: 361–371 MiB native and 527–528 MiB merged-index anonymous memory |
| Memory budget | one budget: the cache about equals the target; 512/512 now, halved only if pressure stays low | cache 128 MiB, then 256 MiB, separate from the target | [2026-11-18](DECISIONS.md#2026-11-18-one-memory-budget-the-cache-about-equals-the-memory-target) | With filters on storage, two layers of memory management have no point. | 512/512 reached `critical`, so it is not halved |
| Base eviction | the base tables' blocks are evicted after each base transaction | — | [2026-11-18](DECISIONS.md#2026-11-18-base-table-blocks-leave-the-cache-after-each-base-transaction) | The base's side effects on the view are mitigated in both modes. | v15: base and index blocks evicted each other from the one cache |
| Order keys | dbgen as the default | `sequence` (stopped); timestamp IDs | [2026-11-19](DECISIONS.md#2026-11-19-the-sequence-arm-is-stopped-cancelled-rows-are-a-watch-item) | `sequence`'s key space is close to dbgen's, and its run was slowed by cancelled rows at the key range's front ([watch item](../../../docs/design/merged-index/compaction.md#watch-for-cancelled-rows-at-the-front-of-the-key-range)). Timestamp IDs order like a sequence with one writer. | `sequence`: 3 h 37 min against 23 min, and 85 of 86 GB read by the driver's lookups |
| RF1 selection | clustered: TPC-C NURand in sessions of 4; scattered: uniform; only Customers whose key is not a multiple of 3 | Zipf over a permutation | [2026-11-17](DECISIONS.md#2026-11-17-clustered-rf1-draws-tpc-cs-nurand-in-sessions-only-eligible-customers-order) | Independent draws tie locality to popularity; sessions make locality its own parameter. | — |
| RF2 selection | the oldest Orders, the same in both workloads | per-workload rules | [2026-11-04](DECISIONS.md#2026-11-04-rf2-deletes-the-oldest-orders) | An analytical database ages out its oldest history. | — |
| Loading | once, into an image per mode; each run starts a new process from a copy | loading inside each run | [2026-11-17](DECISIONS.md#2026-11-17-load-once-into-an-image-each-refresh-run-is-a-new-process-from-a-copy-of-it) | Loading SF 10 under 1 GiB took 96 min and timed out before any refresh. | — |
| Cold start | inputs evicted; the cache starts empty (`--warm-up` optional, unused) | warm cache from loading | [2026-11-11](DECISIONS.md#2026-11-11-one-set-of-inputs-read-in-place-every-run-starts-cold) | Every run starts the same way from the same inputs. | — |
| Run placement | DBSP's default in both modes | `min_storage_bytes: Some(0)` | [2026-11-09](../../../docs/design/merged-index/decisions.md#2026-11-09-dbsps-default-placement-in-both-modes) | Let memory pressure decide what reaches disk. | — |
| Workers | one | — | root [CLAUDE.md](../../../CLAUDE.md) | Maintenance and loading both use one worker. | — |

### Adding a dimension, an arm, or a version

- **A decision comes first:** an entry in `DECISIONS.md` (this experiment) or `decisions.md` (generic), then a row here.
- **A new arm:** a row in Active (or a new arm in a row), its flag in the [handoff's dimension table](LINUX-HANDOFF.md#measurement-dimensions), and a dated results section.
- **A new result:** total latency first, then its breakdown. Update the Synopsis. **Move the result it replaces to [MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md) in the same commit;** keep here only what the new run does not cover.
- **A dimension that becomes decided:** move its row to Decided, with the fixed setting stated explicitly.
- **A new measurement version:** a bullet in the [archive's appendix](MEASUREMENT_ARCHIVE.md#appendix-measurement-versions), `MEASUREMENT_VERSION` in `measure.py` (the tests and `summarize.py` follow), and the version list in [CLAUDE.md](CLAUDE.md). New images are needed only if the image sources changed (`IMAGE_SOURCE_PATHS` in `measure.py`).
- **A new view:** a row in [The views](#the-views).

## The views

The view circuit maintains all the views of the build in one transaction, in both modes. Substitution-parameter filters, top-k and final groupings belong to the residual queries. Plans are in [CIRCUIT.md](CIRCUIT.md), and what each version added is in [the archive](MEASUREMENT_ARCHIVE.md#the-view-circuit-holds-eleven-views).

| View | Query | What it holds | Tables beyond COL | Reconstructed state above the trie pipeline | Since version |
| --- | --- | --- | --- | --- | ---: |
| `V3` | Q3 | Customer ⋈ Orders ⋈ Lineitem | — | — | 1 |
| `V12` | Q12 | Orders ⋈ σ(Lineitem) | — | — | 27 |
| `V4` | Q4 | the orders that have a late line | — | — | 28 |
| `V10` | Q10 | returned lines with their order, customer and nation | Nation | Nation's integral | 29 |
| `V5` | Q5 | the six-table join | Supplier, Nation, Region | a stored `W` by `l_suppkey` (shared with `V7` and `V8`); Supplier, Nation, Region | 31 |
| `V18` | Q18 | each order with its customer and the sum of its quantities | — | — | 32 |
| `V7` | Q7 | lines shipped in 1995 and 1996, with both nations | Supplier, Nation | `V5`'s stored `W`; Supplier, Nation | 34 |
| `V8` | Q8 | lines of orders placed in 1995 and 1996, with the part's type, the customer's region and the supplier's nation | Supplier, Part, Nation, Region | `V5`'s stored `W` and a second by `l_partkey`; Supplier, Part, Nation, Region | 34 |
| `V22` | Q22 | the customers with no order | — | — | 35 |
| `V13` | Q13 | every customer with each of its orders (left join) | — | — | 36 |
| `V21` | Q21 | late lines of fulfilled orders whose supplier is the only late one of an order that has another supplier | Supplier, Nation | a stored `W` of its own by `l_suppkey`; Supplier, Nation | 37 |

- **No per-view split.** `views_ms` and the run reads cover every view of the build. Only each source's `requests` and `entries_filtered` in `reader_counts` split by view. One view's cost is a difference of two builds ([how](#measuring-one-views-cost)).
- **Nation and Region are assumed unchanging.** Both modes load them first and refuse a later change ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#an-unchanging-partner-needs-no-stored-w)). RF1 and RF2 never change Customer, Supplier or Part either, so the measured refreshes do not exercise those deltas; the verified fixtures do.
- **Versions do not compare directly.** Each version from 27 adds a view or changes the state that is read, so compare the modes within one version.

### The size comparison's exclusion

Decided 2026-12-14 ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#an-unchanging-partner-needs-no-stored-w)): size comparisons leave out the native traces that only a Nation or Region delta reads. Native is then compared as if Feldera could declare those tables unchanging, which is what the reconstructed mode assumes.

| Trace | Belongs to | Id at version 36 | Id with eleven views |
| --- | --- | --- | --- |
| `Customer` by `c_nationkey` | `V10` | `0-c1-127` | `0-c1-127` |
| `Region` by `r_regionkey` | `V5` | `0-c1-161` | `0-c1-160` |
| `Nation` by `n_regionkey` | `V5` | `0-c1-166` | `0-c1-165` |
| `SL = Supplier ⋈ Lineitem` by `s_nationkey` | `V5` | `0-c1-193` | `0-c1-193` |

- **Finding them.** `trace_inventory.py` resolves the entries marked `excluded` in `expected_traces.json` from the pilot's circuit graph, never from sizes. `image_space.py --excluded ID` leaves them out of a second total. The ids are node numbers of one generated circuit: resolve them again for each version and view set.
- **What they cost.** The refreshes never change a customer, Nation or Region. The traces' share of the image is in [the disk-space table](#disk-space-at-version-36).
- **Say it beside every size comparison:** which traces were excluded and why, and that COL's payloads carry the columns of all eleven COL queries while native holds only the measured views'.

## The Mac view check

`view_check.sh` runs every view at small scale on the Mac before it lands (decided 2026-12-14; steps and runtime in [CLAUDE.md](CLAUDE.md#the-mac-view-check)). **Its sizes are at scale factor 0.01, with measurement status `smoke`: not a result, and not comparable with the SF 10 sizes above.** The runs of versions 29 to 36 are in [the archive](MEASUREMENT_ARCHIVE.md#the-mac-view-check).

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
- **Phases.** [Timing definitions](#timing-definitions) define them. The total latency comes first, with the view and the base beside it; a view figure alone is never quoted as a saving.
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
- `measurement_version` (37), `completion_boundary`, and `compaction_policy`.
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

These are current since version 11. The history of each phase is in the [archive's appendix](MEASUREMENT_ARCHIVE.md#appendix-measurement-versions).

| Field | Definition |
| --- | --- |
| **Total latency** | `base_ms + ivm_ms`, added per transaction before the percentiles are taken (`compare_arms.py`). The reported figure. It holds the merged index's upkeep, and none of the driver's own work: `checks_input_preparation_ms`, `discovery_ms`, `forward_ms`, `base_eviction_ms`, `publication_cleanup_ms`, `run_counts_sampling_ms`. |
| `total_ms` | A transaction's foreground wall time, the driver's own work included. Not the reported figure. |
| `discovery_ms` | RF2 lookups and the assembly of complete deletion rows, with their decoding. |
| `checks_input_preparation_ms` | Operational checks, workload statistics, logical-row conversion, and circuit input serialization. |
| `base_ms` | Base maintenance: the base circuit's transaction plus, in merged-index mode, `index_ms`. |
| `index_ms` | A part of `base_ms`, never added again: completing and appending `Dlt` to the merged index, and taking its snapshot, on the index's thread. Zero in native mode. |
| `forward_ms` | Reading the base circuit's net delta (`workload::net_delta`), the same in both modes. This is driver overhead, since one deployed circuit passes deltas as streams; it is in neither phase. |
| `delta_ms` | A part of `ivm_ms`: preparing the view circuit's transaction delta. Native converts the net delta into input rows; merged-index builds `ΔC`, `ΔO` and `ΔL` from `Dlt` and hands them over. The two operations are not identical, so compare with and without it. |
| `views_ms` | The view circuit's transaction, which maintains every view of the build together, plus the scan session's one collection in merged-index mode. The views run in one transaction, so their time cannot be split. |
| `ivm_ms` | `delta_ms + views_ms`: the view part of the total. |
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
- `--from-image DIR` reopens a copy of an image and runs only the refreshes. It refuses an image written with other storage settings (`ImageSettings`: mode, workers, the two encodings, the prefix filter) or with other views (`views`, the build's view set).
- **The view set is a build-time choice,** not a flag: the driver's Cargo features `view-v3`, `view-v12` and so on, one per view (default all), with the native circuit generated by `generate.sh --views LIST` for the same list. The report's `configuration.views` names the set. A native build whose generated circuit is of another set does not compile.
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
- `--views LIST`: the views both executables maintain (default all eleven, `q3.sql`'s views in its order; a nonempty list, any order, no repeats). The runner generates the native circuit for the list and builds both modes with the matching features, refuses `--images` images that hold another set, and checks `configuration.views` of every report. `--build-images` records the set in each image. See [measuring one view's cost](#measuring-one-views-cost).
- `--memtable-mib N`: the memtable arm. It must stay below half of the memory target, and is refused when building images.
- `--memory-model rss|budgets` (version 20, default `rss`): how DBSP places runs. `budgets` needs `--memtable-mib`, is refused when building images (they are built under `rss`), and is checked against `configuration.memory_model` of the driver's report.
- `--compaction-jobs N` (version 22; default 2, as RocksDB's `max_background_jobs`): the limit on the merges open at once. Under `--memory-model budgets`, compaction memory is this pool alone (version 23; the driver's `--compaction-memory charge` is deferred, and seals take no pool permit). It needs `budgets` and at least 1, is refused when building images, and is checked against `configuration.compaction_memory` and `configuration.compaction_jobs` (the effective settings, null under `rss`). Each refresh reports `compaction_jobs` (`waits`, `wait_ms`, and `peak_open_merges` since the refresh began, counted under every model) and `compaction_reservations` (`waits`, `wait_ms` and `peak_pinned_bytes`; all zero while the charge is off).
- **No session-pass option.** The driver always seeks (version 23); the report no longer names the pass.
- `--setup-full-compaction`: compact fully after loading.
- `--warm-up LIST`: run one pair before the window, untimed.
- `--diagnostics`: write `flush-log.jsonl`, `compaction-log.jsonl`, `run-contents.json` and `summary.json` per run. The logs are held in memory: at version 36 with K = 10 and `budgets-m64`, native peaked at 6.4 GB, so allow at least 8 GiB. `spill_kinds.py` classes their files by write kind.
- `--cgroup-root`, `--total-memory-bytes`: the per-run cgroup.
- `--device-label`: names the device.
- `--keep-run-storage`: keep each run's image copy.

**The refresh list** is a JSON array in execution order, of `{"rf1_orders": ..., "rf1_lines": ...}` or `{"rf2": ...}` items. A cut refresh also carries `transaction_orders`. Relative paths resolve against the list file.

**`report_problems` rejects a report unless:**
- the per-owner writes sum to the totals, and read owners write nothing;
- `delta_ms` is finite and non-negative, and `ivm_ms >= delta_ms`;
- the run reads follow the mode: native has `partner_trace` reads and no `requested_slice` reads, merged-index the reverse, and the worker never reads `merged_index`. The exception, from version 31: a reconstructed run whose `configuration.views` holds a view in `VIEWS_WITH_TRACES_ABOVE_THE_PIPELINE` (`measure.py`; currently `V5`, `V7`, `V8` and `V21`) may report `partner_trace` reads, because their stock joins above the sort boundary keep traces (a stored `W` and Supplier's integral). Every other set keeps the zero check (`view_read_problems`);
- `driver_run_reads`, the session counts, `index_upkeep_run_reads`, `profiled_cpu_ms` and `block_expansions` are well formed and sum over the refreshes;
- the transaction latencies are well formed;
- `index_prefix_filter` is on, and `memtable_mib`, `memory_model`, `compaction_memory`, `compaction_jobs` and `views` are what the runner asked for;
- the layout fallbacks are 0 for each encoding that is on;
- `measurement_version` is `MEASUREMENT_VERSION` (37).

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
- the residual queries ([deferred.md](../../../docs/design/merged-index/deferred.md));
- periodic checkpoint measurements.
