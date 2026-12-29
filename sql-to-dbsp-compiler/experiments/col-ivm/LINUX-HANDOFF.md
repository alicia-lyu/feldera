# Linux handoff

The commands for running R5 on a Linux machine, in the order they are run. It is written for a fresh agent on a fresh machine.

- **What is measured and why**, which dimensions are decided, and the results: [MEASUREMENT.md](MEASUREMENT.md).
- **Decisions:** [DECISIONS.md](DECISIONS.md).

**Eleven views (measurement version 37; eleven from version 37, ten from version 36, nine from version 35, eight from version 34, six from version 32, five from version 31, four from version 29, three from version 28, two from version 27).** Every run maintains Q3's `V3`, Q12's `V12`, from version 28 Q4's `V4`, from version 29 Q10's `V10`, from version 31 Q5's `V5`, from version 32 Q18's `V18`, from version 34 Q7's `V7` and Q8's `V8`, from version 35 Q22's `V22`, from version 36 Q13's `V13`, and from version 37 Q21's `V21` together, in one view circuit and, in merged-index mode, from one scan of COL. There is no runtime switch and no per-query arm: the views are a build-time set, the same in both modes (`measure.py --views`, [MEASUREMENT.md](MEASUREMENT.md#measuring-one-views-cost)), and the default is all eleven. Each run therefore measures all the queries of its set:
- **Time** is one figure for all the views, `views_ms` (it was `q3_ms`); the views run in one transaction, so their time cannot be split.
- **Reads** of the scan (positions, seeks, run reads) are shared by the views. The per-reader counters, `reader_counts` (version 30 on), are one row per reader, labeled with the views it serves, and only each consumer's own source (`sources`: its `requests` before the union and its `entries_filtered`, from version 33) splits by view ([MEASUREMENT.md](MEASUREMENT.md#the-views)).
- **Images** of version 36 and earlier are refused: build `images-v37` ([below](#version-37-rebuild-the-images)).
- **Nation** is a base file from version 29: `V10` joins it. Generate `nation.tbl` with dbgen (`-T n`), pass it to the load (`--nation`), and prepare the refreshes from a `--base` directory that has it. From version 31, `supplier.tbl` (`-T s`) and `region.tbl` (`-T r`) too (`--supplier`, `--region`), and from version 34 `part.tbl` (`-T P`, `--part`).

**Markers.**
- **"Verified"** means checked on the first Linux host.
- **"Unverified"** means it could not be checked there or from the repository.

**The first Linux host** (2026-11-17), an Emulab/CloudLab-style bare-metal node:
- Ubuntu 24.04.5 with the GA kernel 6.8.0;
- two Xeon Silver 4114 (40 logical cores) and 187 GiB RAM;
- an Intel SSDSC2BB48 SSD (480 GB) and a Seagate ST1200MM0088 hard disk (1.2 TB), both with 512-byte logical sectors.

## Pending: split the driver thread's reads by phase

Requested 2026-12-28, for the next measurement version.

- **What is timed.** RF2's discovery, the lookup of the orders a refresh deletes, is timed as `discovery_ms`. Validating each change (`validate_discovered`, `validate` in `transact_inner`) is inside `checks_input_preparation_ms`. TXN latency, `base_ms + ivm_ms`, includes neither.
- **What is not split.** `run_counts.device_reads` is sampled once per whole transaction (`RunCountSampler::sample`). So the reads of discovery and of validation both land under the driver thread's `other`/`query` owner, and they cannot be told apart from each other. At version 38, dbgen, K = 100, budgets, that owner has 87 reads per transaction in native and 104 in the merged index.
- **Wanted.** Sample the run counters before and after discovery and before and after validation, or give each phase a read owner of its own. Then report each phase's reads beside its time.
- **Scale.** At version 38, dbgen, K = 10, budgets, discovery took 101–111 s per RF2 refresh in native and 53–71 s in the merged index.
- **Until then**, the COL results deck leaves these reads out of its read breakdown, in both modes (`EXCLUDED_SEGMENTS` in `docs/design/merged-index/slides-col-results/data/extract_latency.py`).

## Version 37: rebuild the images

Version 37 adds Q21's view `V21` (decided 2026-12-22, [DECISIONS.md](DECISIONS.md#2026-12-22-q21-is-the-eleventh-view)). The native view circuit gained `V21`'s plan and the columns `o_orderstatus` (`Orders`) and `s_name` (`Supplier`), and the index crate's, DBSP's and the trie circuit's sources changed (`O+` carries the order status; `distinct` has a supplied reader), so every image of version 36 or earlier is invalid; build the whole set as `images-v37` (and `images-v37-uuid`). The measurement-version gate in `measure.py` refuses a report of any other version. Nothing of version 37 has been built for, or measured on, a Linux host; the Mac view check ran on 2026-12-22 ([MEASUREMENT.md](MEASUREMENT.md#the-mac-view-check)).

- **Inputs.** The files of version 36; `V21` joins Supplier and Nation, which are already inputs (`--supplier` now also reads `s_name`, a column of the same file), so `OFF_TRIE_INPUTS["V21"]` is `("nation", "supplier")` and the prepared refreshes are unchanged.
- **Pass criterion.** The rules of `check_manifest.py`'s module docstring, which `view_check.sh` runs; `V21`'s five readers and its sources on `O+` and `L-` must have requests above 0.
- **The guard's listing** gains V21's third stored `W` above the trie pipeline (an integral of Supplier's is shared; Nation's integral is the existing one).

## Version 36: rebuild the images

Version 36 adds Q13's view `V13` (decided 2026-12-22, [DECISIONS.md](DECISIONS.md#2026-12-22-q13-is-the-tenth-view)). The native view circuit gained `V13`'s plan and the column `o_comment` in its `Orders` table, and the index crate's and the trie circuit's sources changed (`O⁻` is a shared reader), so every image of version 35 or earlier is invalid; build the whole set as `images-v36` (and `images-v36-uuid`). The measurement-version gate in `measure.py` refuses a report of any other version. Nothing of version 36 has been built for, or measured on, a Linux host; the Mac view check ran on 2026-12-22 ([MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md#the-mac-view-check)).

- **Inputs.** The files of version 35; `V13` reads no file beyond the COL tables, so `OFF_TRIE_INPUTS` and the prepared refreshes are unchanged.
- **Pass criterion.** The rules of `check_manifest.py`'s module docstring, which `view_check.sh` runs; `V13`'s source on `C+` and its sources on `O-` (reported as one entry, `V13`) must each have requests above 0.
- **The guard's listing** is unchanged: `V13` keeps no state above the trie pipeline.

## Version 35: rebuild the images

Version 35 adds Q22's view `V22` (decided 2026-12-21, [DECISIONS.md](DECISIONS.md#2026-12-21-q22-is-the-ninth-view)). The native view circuit gained `V22`'s plan and the index crate's and the trie circuit's sources changed, so every image of version 34 or earlier is invalid; build the whole set as `images-v35` (and `images-v35-uuid`). The measurement-version gate in `measure.py` refuses a report of any other version. Nothing of version 35 has been built for, or measured on, a Linux host; the Mac view check ran on 2026-12-21 ([MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md#the-mac-view-check)).

- **Inputs.** The files of version 34; `V22` reads no file beyond the COL tables, so `OFF_TRIE_INPUTS` and the prepared refreshes are unchanged.
- **Pass criterion.** The rules of `check_manifest.py`'s module docstring, which `view_check.sh` runs; `V22`'s `N+`, `D-` and `C+` source must each have requests above 0. `V4`'s `N+` and `D-` rows have the same names, so read each by its consumers.
- **The guard's listing** is unchanged: `V22` keeps no state above the trie pipeline.

## Version 34: rebuild the images

Version 34 adds Q7's view `V7` and Q8's view `V8` and the Part table (decided 2026-12-21, [DECISIONS.md](DECISIONS.md#2026-12-21-q7-and-q8-are-the-seventh-and-eighth-views)). The native tables changed (Part, `l_partkey`) and the index crate's and the trie circuit's sources changed, so every image of version 33 or earlier is invalid; build the whole set as `images-v34` (and `images-v34-uuid`). The measurement-version gate in `measure.py` refuses a report of any other version. Nothing of version 34 has been built for, or measured on, a Linux host; the Mac view check ran on 2026-12-21 ([MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md#the-mac-view-check)).

- **Inputs.** The files of version 33 and `part.tbl` (dbgen `-T P`), passed to the load as `--part`; prepare the refreshes again from a `--base` directory that has it. A build without `V8` does not need it (`OFF_TRIE_INPUTS`).
- **Pass criterion.** The rules of `check_manifest.py`'s module docstring, which `view_check.sh` runs; `J+`'s `V7` source must have `entries_filtered` above 0.
- **The guard's listing** has two `stored_w` regions (`W_s`, `W_p`) and the operator traces of Supplier and Part.

## Version 33: rebuild the images

Version 33 changes the shape of `reader_counts` and the aggregate's definition, with no change to any view's output (decided 2026-12-19, [DECISIONS.md](DECISIONS.md#2026-12-19-the-report-gives-each-sources-counts-the-manifest-checks-coverage)). Each row's `requests_by_view` becomes `sources`, each consumer's own `requests` and `entries_filtered`, and the row's own `entries_filtered` is gone (it was the sum of its sources'). The index crate's sources changed (`merged-index-col/src`), so every reconstructed image is invalid; the digest is one per image set, so build the whole set as `images-v33` (and `images-v33-uuid`). The measurement-version gate in `measure.py` refuses a report of any other version. Version 32's images were never built on a Linux host, so nothing is retired. Nothing of version 33 has been built for, or measured on, a Linux host; the Mac view check passed at version 33 on 2026-12-20 ([MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md#the-mac-view-check)).

- **Inputs.** The same files as version 32.
- **Pass criterion.** The rules of `check_manifest.py`'s module docstring, which `view_check.sh` runs and the pilot checklist cites ([Pilot command](#pilot-command), "Every view").
- **`S+` has no request filter.** `V18` is `SUM(l_quantity)` over every line, so the reader runs no filter (it ran an always-true one at version 32); Q18's `> 300` is a `HAVING` on the sum, the residual query's. Its requests are unchanged ([CIRCUIT.md](CIRCUIT.md#the-per-order-aggregate-reconstructed-v4-and-v18)).

## Version 32: rebuild the images

Superseded by version 33 (above); kept for what version 32 added.

Version 32 adds Q18's view `V18` as a consumer of the chain that shares Q4's per-order aggregate (decided 2026-12-18, [DECISIONS.md](DECISIONS.md#2026-12-18-q18-is-the-sixth-view)). Both modes' images are invalid: the view circuits' Orders and Lineitem tables widened (`o_totalprice`, `l_quantity`), the native view circuit gained `V18`'s plan, and the index crate's sources changed (`merged-index-col/src`, `q3-trie-view-circuit/src`), so its set was to be built as `images-v32` (superseded by version 33 above, which also invalidates it; no version 32 image was built). Nothing of version 32 has been built for, or measured on, a Linux host; the Mac view check passed on 2026-12-18 ([MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md#the-mac-view-check)).

- **Inputs.** The same files as version 31; `V18` reads only columns of the tables already loaded. Prepare the refreshes again only if `prepare_inputs.py` was not run at version 31 with the six tables.
- **Reader labels.** The chain (`C+`, `O-`, and `L-`'s chain consumer) is labeled `V3+V10+V5+V18`, `L-` as a whole `V3+V12+V10+V5+V18`, and `J+`'s `sources` has the keys `V3+V5+V18` (the one every-line source that V3, V5 and V18 share) and `V10`. `S+` and `Q-` are `V18`'s own.
- **Pilot evidence.** On the Mac pilot, `S+` and `Q-` each took 10 requests. The pass rules are version 33's.
- **The excluded traces.** The same four as at version 31 (`Customer` by `c_nationkey`, `R` by `r_regionkey`, `N` by `n_regionkey`, `SL` by `s_nationkey`); no V18 trace is excluded. Confirm the ids on the host: `trace_inventory.py` resolves them from the graph.
- **The native inventory** gains seven traces and widens six, listed in `expected_traces.json`; the counts of any trace of several files, keys and values alike, are lower bounds (decided 2026-12-19).
- **Time and size** of the image build were not measured at versions 31 and 32.
- **Transcripts.** `./verify.sh` reproduces RF1/RF2 `c79dc7c9fea4406b882a6b4565d37a9ec793747da436dbe8c7f99eaa795d29df` (13 entries) and general `6e05cf16839cacb452e7511ba3d5cafe302e24f2680f15c40877524f32b0af1a` (64 entries), native and merged-index byte for byte.

## Version 31: rebuild the images

Superseded by version 32 (above); kept for what version 31 added.

Version 31 adds Q5's view `V5` as the chain's third consumer (decided 2026-12-15 and 2026-12-16, [DECISIONS.md](DECISIONS.md#2026-12-15-q5-is-the-fifth-view)). Both modes' images are invalid: the base circuit gained Supplier and Region, the native view circuit gained `V5`'s plan, and the reconstructed layout changed (`q3-trie-view-circuit/src`, `merged-index-col/src`), so build the whole set as `images-v31` (and `images-v31-uuid`). The measurement-version gate in `measure.py` refuses a report of any other version. Nothing of version 31 has been built or measured on a Linux host.

- **Inputs.** Generate `supplier.tbl` and `region.tbl` beside the other base files, pass them to the load (`--supplier`, `--region`), and prepare the refreshes again from a `--base` directory that has them (`prepare_inputs.py` copies them). The refreshes never touch Supplier, Nation or Region.
- **Reader labels.** `C+`, `O-` and the chain's `L-` consumer are labeled `V3+V10+V5`; `J+`'s sources are `V3+V5` and `V10` (V3 and V5 share the every-line source, so there is no per-view count for them apart).
- **The excluded traces.** Three native traces are excluded from size comparisons, `R` by `r_regionkey`, `N` by `n_regionkey` and `SL` by `s_nationkey`, beside `Customer` by `c_nationkey`; `trace_inventory.py` resolves all four from the graph (`expected_traces.json`). Confirm the ids on the host.

The steps below are version 30's and 29's, with `images-v37` for the image names.

## Version 30: rebuild the images

Version 30 shares deltas, the chain and readers among the views (decided 2026-12-15, [view-sharing.md](../../../docs/design/merged-index/view-sharing.md)) and changes the shape of `reader_counts`; no view's output changes. It changes the index crate's sources, so every earlier reconstructed image is invalid, and the digest is one per image set, so build the whole set. No version 29 image was built on a Linux host, so there is nothing to retire there. The steps below are version 29's, with `images-v31` for `images-v29`.

Version 29 adds Q10's view `V10` (measurement version 29, [DECISIONS.md](DECISIONS.md#2026-12-14-q10-is-the-fourth-view-the-first-above-a-sort-boundary)), the first view with a table outside the merged index. It changes the native base and view circuits (a Nation table; the view tables widen by Q10's columns; `V10`'s joins and traces; the shared `Orders` by `o_orderkey` trace gains `o_custkey`), `merged-index-col/src`, `q3-trie-view-circuit/src` and `src/data.rs`, all image sources, and `ImageManifest::FORMAT` is 3, so every image set of version 28 or earlier is refused, and the change is under test, so the image-reuse rule does not apply. Nothing of version 29 has been built or measured: the figures a host records are the first. On the Linux host:

1. Pull the branch, and regenerate the native circuits: `./generate.sh` in `col-ivm` (JDK 21; the generated crates are not tracked).
2. **Nation.** Generate `nation.tbl` beside the other base files (`DSS_PATH=. "$DSS_CONFIG/dbgen" -s 10 -T n -f`, [Generate TPC-H inputs](#generate-tpc-h-inputs)). Prepare the refreshes again from a `--base` directory that has it: `prepare_inputs.py` copies `nation.tbl` into `<out>/base/` and its manifest, and `measure.py --images` refuses refreshes prepared without it (`prepared without nation`). The refreshes themselves are unchanged (they never touch Nation).
3. Build the image sets as [Build the images](#build-the-images) describes, named `images-v36` and, for uuid order keys, `images-v36-uuid`. `linux/build-images.sh` passes Nation, Supplier, Region and Part. At version 36 a dbgen set takes 166 GB, and its native load needs `--compaction-timeout-secs 21600` ([the settings](MEASUREMENT.md#version-36-the-clustered-pilots-ten-views-2026-12-24)).
4. **The view set.** The full set is the eleven views. One view's cost is the full set against the set without it, each with its own images ([MEASUREMENT.md](MEASUREMENT.md#measuring-one-views-cost)): for `V10`, a second set built with `--views V3,V12,V4` (no `--nation` needed, named for example `images-v36-no-v10`), and the same campaign on each. Decided 2026-12-15: build only the full set (`images-v36` at version 36) now; the set without `V10` waits for the cost campaign ([DECISIONS.md](DECISIONS.md#2026-12-14-q10-is-the-fourth-view-the-first-above-a-sort-boundary)).
5. Run `./verify.sh`; its transcripts have a `V10` object per entry, and the native and merged-index transcripts must still match byte for byte. At versions 29 and 30 the RF1/RF2 transcript is 13 entries, SHA-256 `4e37784fd5279395e6a98877819e76f5d8c4247af80b1b907b37f5f8dd958e43`, and the general one 34 entries, `6b9ab436be0f38071e4d3cefb947f1669b26f072b4f46793b2f1f4f2bf2400ce`; a later revision that changes neither the views nor the fixtures must reproduce them. The `V3`, `V12` and `V4` objects of every entry equal version 28's (RF1/RF2 `5ae88b6e4eb5941f…`, general `66ec872379c6f233…`), row for row. The time of `verify.sh` at version 29 is unmeasured on a Linux host (about 25 min on the 2026-12-14 Mac with a warm build).
6. **The reader health check, merged-index runs.** The `J+` row's `V10` source has `entries_filtered` above 0 (the `ΔL` lines that `V10` did not return; the every-line source of `V3`, `V5` and `V18` has no filter): the rules are `check_manifest.py`'s docstring, cited under [Pilot command](#pilot-command) ("Every view"). A pilot with that source at 0 means σ is not reaching the gate.
7. **Which trace to exclude from size comparisons.** `image_space.py --excluded ID` leaves out the native trace that only `C⁺ ← ΔN` reads, `Customer` by `c_nationkey` ([MEASUREMENT.md](MEASUREMENT.md#the-size-comparisons-exclusion)). The Mac view check of 2026-12-14 found it: `0-c1-118` ([MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md#the-mac-view-check)). The id is a node number of the generated circuit, so confirm it on the host instead of finding it: `trace_inventory.py` resolves it from a pilot's `driver.q3.graph.json` and the generated `lib.rs`, never from sizes (`python3 trace_inventory.py --mode native --expected expected_traces.json --image "$R5_OUT/images-v31/native-A" --runs <pilot>/runs --tables "$DBGEN_OUT" --generated q3-view-circuit/src/lib.rs --excluded-out <file>`, after building `layer_blocks`). At SF 10 a trace may have many files, so the inventory's key counts are lower bounds there; a different id means the plan changed.

## Version 28: rebuild the images (history)

Version 28 adds Q4's view `V4` (measurement version 28, [DECISIONS.md](DECISIONS.md#2026-12-07-q4-is-the-third-view-in-the-program)). It changes the native view circuit (the aggregate's traces and the join's), `merged-index-col/src` and `q3-trie-view-circuit/src`, all image sources, so every image set built at version 27 or earlier is refused (`image_sources_problems`), and the change is under test, so the image-reuse rule does not apply. On the Linux host:

1. Pull the branch, and regenerate the native circuits: `./generate.sh` in `col-ivm` (JDK 21; the generated crates are not tracked).
2. Build the image sets as [Build the images](#build-the-images) describes, named `images-v28` and, for uuid order keys, `images-v28-uuid`. On the host of 2026-12-09 each set took about 2.3 h (two release builds, then the two loads at once: native 107 min, merged-index 134 min) and about 62 GB: each image about 31 GB, in both key orders.
3. Run `./verify.sh`; its transcripts have a `V4` object per entry, and the native and merged-index transcripts must still match byte for byte. At version 28 (revision `37c004ea1`, 2026-12-09) the RF1/RF2 transcript is 13 entries, SHA-256 `5ae88b6e4eb5941f…`, and the general one 24 entries, `66ec872379c6f233…`; a later revision that changes neither the views nor the fixtures must reproduce them. `verify.sh` took 28 min on the host of 2026-12-09, beside an image build.
4. Rerun the pilots or the K = 10 cross at version 28 only if the user asks. Version 27's cross compares `V3` and `V12`; version 28's numbers are not comparable with it. The user asked on 2026-12-09, for clustered customers only ([DECISIONS.md](DECISIONS.md#2026-12-09-the-version-28-cross-runs-clustered-customers-only)): stock and budgets-m64 × {dbgen, uuid}, four timed pilots. They ran on 2026-12-09 to 10 ([results](MEASUREMENT_ARCHIVE.md#version-28-the-clustered-k--10-pilots-v3-v12-and-v4-2026-12-10)) as four calls of `linux/run-pilot.sh clustered 10`, one per tag, since the uuid pilots need their own images and inputs (`R5_IMAGES`, `R5_INPUTS_ARM=uuid`, `R5_TAG`, `R5_CACHE_BYTES`, and `R5_EXTRA` for budgets' flags). Wall times, both modes and the build included: dbgen stock 60 min, dbgen budgets 42 min, uuid stock 85 min, uuid budgets 58 min, about 4.1 h in all. Analyse each with `python3 compare_arms.py <manifest.json>`.

## Quick start for an agent

The scripts in [`linux/`](linux/) are what ran on the first host, set to the decided settings. Each one's header gives its use and variables. Times are from the first host.

1. **Check the machine:** "Machine and OS" and "Pre-flight checks" below.
2. **Disks:** only with the user's approval ("Prepare the disks").
3. **Toolchain:** about 1 h cold. `cp linux/r5-env.sh.example ~/r5-env.sh` and edit the paths. A fresh agent shell has no `cargo` on `PATH`, so every command starts with `. ~/r5-env.sh`.
4. **Inputs:** dbgen takes about 10 min (`nation.tbl`, `supplier.tbl`, `region.tbl` and `part.tbl` add little), then `prepare_inputs.py` per transaction size ("Generate TPC-H inputs", "Prepare the workloads").
5. **The cgroup tree:** `linux/setup-cgroup.sh` (`sudo`). Rerun it after every reboot.
6. **Images:** `linux/build-images.sh images-v37` (the current version; needs `nation.tbl`, `supplier.tbl`, `region.tbl` and `part.tbl`), 166 GB at version 36 with dbgen keys (110.7 GB native, 55.2 GB merged-index), and more while loading: the storage peaked at 167 GB for native and 69 GB for merged-index. Pass `--compaction-timeout-secs 21600`: native's compaction took 5,184 s to drain, above the default of 3,600 s. Build the sets one after the other: each load takes a share of `MemAvailable`, so two sets at once oversubscribe the host.
7. **Arms:** list them in a file like [`linux/arms/memtable-2026-11-20.txt`](linux/arms/memtable-2026-11-20.txt), then run `linux/run-arms.sh "$R5_OUT/<images>" <arms file>`. Three arms with their diagnostics reruns took about 6 h. One pilot alone is `linux/run-pilot.sh clustered 10`, with `R5_IMAGES` set.
8. **Analysis:**
   - `python3 compare_arms.py <manifest.json>...` gives the view-first tables: latency per phase, reads, index seeks and skips, base, pressure, merges, runs, the memtable and RSS.
   - `python3 spill_kinds.py <diag manifest.json>` gives the writes by kind. It takes the manifest file, not its directory.
9. **Record:** a dated section of [MEASUREMENT.md](MEASUREMENT.md) and its Synopsis row. Settings the user has not chosen stay open: report, then ask.

**Agent habits that saved time:**
- **Long jobs** (builds, images, arms) run as background shell tasks with a log file. Auto mode refuses `nohup` and `setsid`, and the task's notification says when it ends. Don't poll more often than the job's natural step: an arm takes 40–80 min.
- **Keep the checkout clean** from the first pilot to "all done". Each manifest records `revision` and `git_status_short`, and `run-pilot.sh` refuses a dirty checkout. Edit docs in a separate worktree, `git worktree add ../feldera-docs origin/main`, and push from there.
- **New measurement versions** need new images when an image source changed (`IMAGE_SOURCE_PATHS`). Smoke a new version at SF 0.01 first ("Prepare the workloads"). A version mismatch fails the run at once, with "measurement_version is N, expected M".
- **librdkafka** may be missing. Check the adapters crate without `with-kafka` (see "Toolchain").
- **Write multi-line edit scripts to a file** instead of a shell heredoc: a doc that quotes `<<'EOF'` ends the heredoc early.

## Machine and OS

- **Architecture: x86_64.** The dbgen build and the JDK path assume it; aarch64 is untested.
- **OS.** An Ubuntu LTS on bare metal or a full VM with root, not a container (unverified).
  - **Kernel 6.8 works** (verified). There, `memory.peak` is read-only, so the window peak falls back (see the pre-flight table).
  - **Kernel 6.12 or later** also lets `memory.peak` be reset (unverified).
- **CPU.** At least 8 cores, for the worker, the index thread, compaction and the build (unverified). The runs use one DBSP worker, so more cores speed only the build.
  - **Pin the frequency after the build.** With `intel_pstate` (`cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_driver`):

    ```bash
    echo performance | sudo tee /sys/devices/system/cpu/cpu*/cpufreq/scaling_governor
    echo 1 | sudo tee /sys/devices/system/cpu/intel_pstate/no_turbo
    ```

  - **Neither setting survives a reboot.** Testbed images often default to `powersave` (verified).
- **RAM.** At least 32 GiB, for the release builds (unverified). Runs are capped at 1 GiB by the cgroup.
- **Disks.** One SSD for the inputs, the build, the images and the runs, and one hard disk for the probe only.
  - **Requirements.** Both need 512-byte logical sectors (`O_DIRECT`, `FBuf::ALIGNMENT`; a 4Kn drive may fail) and ext4 or xfs.
  - **Listing them.** `lsblk -d -o NAME,ROTA,MODEL,SIZE,LOG-SEC,PHY-SEC` (`ROTA` 0 is the SSD).

## Pre-flight checks

Run these before building anything. Each failure is loud at startup rather than corrupting results.

| Check | Command | If it fails |
| --- | --- | --- |
| Unified cgroup v2 with the memory controller | `stat -fc %T /sys/fs/cgroup` prints `cgroup2fs`; `cat /sys/fs/cgroup/cgroup.controllers` lists `memory` | The machine cannot qualify a run. Stop and report. |
| Kernel 5.19 or later, for `memory.peak` | `uname -r` | Runs complete, with `memory.peak` `null`. Report the version. |
| Swap accounting on | after the [cgroup recipe](#cgroup-v2-root), `ls /sys/fs/cgroup/r5/driver/memory.swap.max` | `configure_cgroup` fails on the first run. Enable it or report. |
| Delegation works | the recipe, then `cat /proc/self/cgroup` prints `0::/r5/driver` | Adapt the recipe; never run without `--cgroup-root`. |
| Storage path takes 512-byte `O_DIRECT` | `df -T <dir>` shows ext4 or xfs; `sudo blockdev --getss <device>` prints 512 | Use another filesystem or disk. |
| `clear_refs` resets the peak | `grep VmHWM /proc/self/status; echo 5 > /proc/self/clear_refs; grep VmHWM /proc/self/status` | `window_peak_rss_bytes` is `null`, with `window_peak_rss_error` set. Works on 6.8 (verified). |
| `memory.peak` resets by writing to it (6.12 or later, unverified) | in the cgroup: `exec 3<>/sys/fs/cgroup/r5/driver/memory.peak; echo reset >&3; cat /proc/self/fd/3` | Not a failure: `peak` falls back to the sampled `memory.current` maximum. On 6.8 the `exec` fails with "Permission denied" (verified). |
| Disk room | `df -h <dir>` against [the budget](#storage-path-and-disk-budget) | Free space, or lower `--runs`. |

## Prepare the disks

Skip this if each device already has an ext4 or xfs filesystem with room. On the first host the root was 64 GB of ext3, about 375 GB of the SSD was unallocated, and the hard disk was blank.

**Get the user's approval before writing any partition table.** First inspect:

```bash
lsblk -d -o NAME,ROTA,MODEL,SIZE,LOG-SEC,PHY-SEC
sudo parted -s /dev/sda unit GB print free   # the unallocated block
sudo parted -s /dev/sdb print                # "unrecognised disk label" means blank
```

Then, with the device names checked against that output:

```bash
sudo sgdisk -n 4:0:0 -t 4:8300 -c 4:r5-ssd /dev/sda     # a partition in the largest free block
sudo sgdisk -o -n 1:0:0 -t 1:8300 -c 1:r5-hdd /dev/sdb  # -o: new GPT, whole disk
sudo partprobe /dev/sda /dev/sdb
sudo mkfs.ext4 -q -L r5-ssd /dev/sda4
sudo mkfs.ext4 -q -L r5-hdd /dev/sdb1
sudo mkdir -p /mnt/ssd /mnt/hdd
for p in sda4:/mnt/ssd sdb1:/mnt/hdd; do
  echo "UUID=$(sudo blkid -s UUID -o value /dev/${p%%:*}) ${p#*:} ext4 defaults,noatime,nofail 0 2" |
    sudo tee -a /etc/fstab
done
sudo systemctl daemon-reload && sudo mount -a
sudo chown "$USER": /mnt/ssd /mnt/hdd
sudo blockdev --getss /dev/sda4 /dev/sdb1   # both must print 512
```

- **A harmless warning.** `sgdisk` and `parted` may warn that "not all of the space available ... appears to be used".
- **Where things go.** `$DBGEN_OUT`, `$R5_INPUTS` and `$R5_OUT` go on `/mnt/ssd`. The clone may stay on the root if it has room: about 18 GB after `verify.sh` (verified).

## State a clone needs

- **Branch `main`.** The fork works on `main`, so a plain clone is right. Before cloning, check that `origin` has the commit: `git rev-list --count origin/main..HEAD` prints 0.
- **Generated files.** `q3-base-circuit/src/{lib,stubs}.rs`, `q3-view-circuit/src/{lib,stubs}.rs` and `plan.json` are generated and git-ignored. `measure.py` runs `generate.sh`. `q3-trie-view-circuit/` is tracked.
- **Raw artifacts** are git-ignored and stay on the machine.

## Toolchain

On Ubuntu 24.04 (verified on a host that had only Python, gcc, make and git):

```bash
sudo apt-get update
sudo apt-get install -y openjdk-21-jdk-headless maven graphviz build-essential pkg-config \
  libssl-dev cmake clang
curl -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain none --profile minimal
. "$HOME/.cargo/env"
rustup toolchain install 1.96.1 --profile minimal -c rustfmt -c clippy
```

- **Rust 1.96.1.** Give each component its own `-c`: rustup 1.29 rejects `--component rustfmt clippy` (verified). Every cargo command passes `+1.96.1`. Export `RUSTUP_TOOLCHAIN=1.96.1` too, since some scripts call plain `cargo`.
- **Java.** JDK 21 and Maven, with `JAVA_HOME=/usr/lib/jvm/java-21-openjdk-amd64` first on `PATH` (verified).
- **The SQL compiler.** `./build.sh` in `sql-to-dbsp-compiler`. It needs the network for Calcite and Maven, took about two minutes (verified), and ends with "Parser generated successfully". Check that `SQL-compiler/target/sql2dbsp-jar-with-dependencies.jar` exists.
- **Fetch dependencies once, after the compiler is built.** The runner builds with `--offline --locked`. `col-ivm` and `merged-index-col` are separate workspaces. Run `./generate.sh` first, since without it `cargo fetch` fails with "no targets specified in the manifest" (verified):

  ```bash
  # in sql-to-dbsp-compiler/experiments/col-ivm (compiler built)
  ./generate.sh
  cargo +1.96.1 fetch --locked
  # in sql-to-dbsp-compiler/experiments/merged-index-col, and at the repository root
  cargo +1.96.1 fetch --locked
  ```

- **The adapters crate** (`dbsp_adapters`) needs librdkafka for its default `with-kafka` feature, which the first host lacks. Check it with every other default feature (verified 2026-11-20):

  ```bash
  cargo +1.96.1 check --offline -p dbsp_adapters --no-default-features --features \
    with-deltalake,with-iceberg,with-avro,with-nexmark,with-pubsub,with-redis,with-nats,with-postgres-cdc,with-dynamodb,with-heap-profiling,with-s2
  ```

- **Python** 3.9 or later, with no third-party imports. Also `git`, `make` and `gcc` for dbgen.

**A shell setup file.** Agent harnesses start a fresh shell for each command, so put the environment in one file, and edit its paths:

```bash
cp linux/r5-env.sh.example ~/r5-env.sh
```

**Pre-build the release executables** with `-j"$(nproc)"`: `measure.py` builds with `-j2`, which took 56 minutes from a cold target (verified). Build both modes:

```bash
cargo +1.96.1 build --release --offline --locked -j"$(nproc)"
cargo +1.96.1 build --release --offline --locked -j"$(nproc)" --features merged-index
```

## Generate TPC-H inputs

**Build dbgen** from tpch-kit (`https://github.com/gregrahn/tpch-kit.git`):

```bash
cd tpch-kit/dbgen
make MACHINE=LINUX DATABASE=POSTGRESQL
```

**Generate**, from inside a fresh `$DBGEN_OUT`:

```bash
export DSS_CONFIG=/path/to/tpch-kit/dbgen
cd "$DBGEN_OUT"
DSS_PATH=. "$DSS_CONFIG/dbgen" -s 10 -T c -f   # customer.tbl
DSS_PATH=. "$DSS_CONFIG/dbgen" -s 10 -T n -f   # nation.tbl (25 rows at any scale)
DSS_PATH=. "$DSS_CONFIG/dbgen" -s 10 -T s -f   # supplier.tbl
DSS_PATH=. "$DSS_CONFIG/dbgen" -s 10 -T r -f   # region.tbl
DSS_PATH=. "$DSS_CONFIG/dbgen" -s 10 -T P -f   # part.tbl (capital P)
DSS_PATH=. "$DSS_CONFIG/dbgen" -s 10 -T o -f   # orders.tbl and lineitem.tbl
DSS_PATH=. "$DSS_CONFIG/dbgen" -s 10 -U 4      # update sets 1-4: orders.tbl.uN, lineitem.tbl.uN, delete.N
```

**Watch for:**
- **`-s 10` on every call.** A bare `-U` uses scale factor 1.
- **No `-f` with `-U`.** dbgen then ignores `-U` and regenerates the base tables.
- **A short `DSS_PATH`.** Update paths are formatted into a 128-byte buffer (`upath` in `print.c`), and a long path crashed dbgen.

**What it produces:**
- **The update sets.** Sets 1 to 3 are the measured pairs and set 4 is the optional warm-up pair. Each set has 15,000 Orders and 15,000 deletes at SF 10, with about 60,000 Lines.
- **The base tables:** 1,500,000 Customers, 15,000,000 Orders and 59,986,052 Lines, about 9.7 GB.
- **Time:** about ten minutes (verified, tpch-kit `852ad0a`).

## Prepare the workloads

`prepare_inputs.py` writes one directory per transaction size, and each holds both workloads. Its module docstring states the selection rules; the decided rules are in [MEASUREMENT.md](MEASUREMENT.md#decided).

```bash
for rows in 10 100 1000; do
  python3 prepare_inputs.py --base "$DBGEN_OUT" --updates "$DBGEN_OUT" --out "$R5_INPUTS/k$rows" \
    --seed 1 --pairs 3 --warm-up --transaction-rows "$rows"
done
```

- **`--transaction-rows K`** cuts every RF1 and RF2 set into transactions of about K rows of whole Orders, where an Order counts 1 + its Lineitems. The window applies all of RF1 1, then all of RF2 1, and so on.
- **`--order-keys dbgen|sequence|uuid`** (default `dbgen`) chooses the Order keys. `uuid` writes re-keyed base tables into `<out>/base/`, which need their own images. Its sort uses GNU `sort`, so `<out>` needs room for about twice `lineitem.tbl`. Example:

  ```bash
  python3 prepare_inputs.py --base "$DBGEN_OUT" --updates "$DBGEN_OUT" --out "$R5_INPUTS/uuid-k10" \
    --seed 1 --pairs 3 --warm-up --transaction-rows 10 --order-keys uuid
  ```

- **`--warm-up`** also writes `<workload>/warm-up/` from update set 4.
- **The output.** For each of `clustered/` and `scattered/`: the `rf1-orders-K.tbl`, `rf1-lines-K.tbl` and `rf2-delete-K.tbl` files, and a `refreshes.json` ordered RF1 1, RF2 1, RF1 2, and so on.
  - `prepare-manifest.json` records the seed, the counts, each pair's distinct Customers, and every SHA-256.
  - The script refuses an `--out` that already holds a workload.
  - At SF 10 a dbgen-keyed size takes about 160 s, and a `uuid` one about 15 min, since it re-sorts `lineitem.tbl` (the host of 2026-12-09).

## Measurement dimensions

How each active dimension is selected, and whether it needs its own images. The reasons are in [MEASUREMENT.md](MEASUREMENT.md#dimensions).

| Dimension | Selected by | Own images? |
| --- | --- | --- |
| Transaction size | the refresh list's directory, `$R5_INPUTS/k<K>` (`--transaction-rows`) | no |
| Workload | `clustered/` or `scattered/` refresh list | no |
| Order keys | `$R5_INPUTS/<keys>-k<K>` (`--order-keys`), with images built from its `base/` | yes |
| Memtable | `--memtable-mib N` on the campaign; below half of `--memory-target-bytes` | no |
| Memory model | `--memory-model rss\|budgets` on the campaign (default `rss`); `budgets` needs `--memtable-mib`, and is refused when building images | no, but version 20 images are new |
| Compaction memory | `--compaction-jobs N` (default 2, the pool's limit) on the campaign, with `--memory-model budgets`; refused when building images. The charge (`--compaction-memory charge`) is the driver's only, deferred | no, but version 22 images are new |
| Memory budget | `--cache-bytes` and `--memory-target-bytes` (decided: one budget, 512/512) | no |
| Device | `--storage-path` and `--device-label ssd\|hdd` | no |
| Repetitions | `--runs` (1 for a pilot, 3 for the campaign) | no |

**Images**, which [Build the images](#build-the-images) describes:
- **Naming.** Name each set `$R5_OUT/images-v<version>[-<keys>]`, for example `images-v37` or `images-v37-uuid`, and `images-v37-no-v21` for the set without `V21` (`--views V3,V12,V4,V10,V5,V18,V7,V8,V22,V13`). Version 18 and earlier sets named the prefix-filter arm `-pf`; every set now has it.
- **When to rebuild.** A campaign refuses an image whose sources changed (`IMAGE_SOURCE_PATHS` in `measure.py`), so a measurement version that touches them needs new sets.

**Decided settings** apply to every run and are not options here: prefix truncation, value-header elision and the index prefix filter on (`measure.py` always passes them to the driver), the seek pass (the driver has no other), compaction memory as the pool, no setup compaction, base eviction, and storage-resident filters ([MEASUREMENT.md](MEASUREMENT.md#decided)).

## Build the images

Loading is not measured. It runs once per image set, with no cgroup limit and no memory target, and every measured run starts a new process from its own copy of an image.

`linux/build-images.sh <name> [flags]` wraps the command below. It refuses a dirty checkout or an existing set.

```bash
# in sql-to-dbsp-compiler/experiments/col-ivm; a new directory on the SSD
python3 measure.py --build-images "$R5_OUT/images-v37" \
  --customer "$DBGEN_OUT/customer.tbl" --nation "$DBGEN_OUT/nation.tbl" \
  --supplier "$DBGEN_OUT/supplier.tbl" --region "$DBGEN_OUT/region.tbl" \
  --part "$DBGEN_OUT/part.tbl" \
  --orders "$DBGEN_OUT/orders.tbl" --lineitem "$DBGEN_OUT/lineitem.tbl" \
  --device-label ssd
```

- **What it builds.** Both release executables, then two loads at once, writing `native-A` and `merged-index-A` (the suffix names the arm that survived, prefix truncation on).
  - **The refresh program reopens only an image with its own storage settings** (`ImageSettings`: mode, workers, the two encodings, the prefix filter); `measure.py` always loads and refreshes with the same ones.
  - **A failed load** is reported only after every load finishes, and each completed image is kept.
- **Load settings** (`LOAD_MEMORY_SHARE`, `LOAD_BATCH`, `LOAD_COMPACTION_TIMEOUT_SECS`, `LOAD_MODE_WEIGHTS`; decisions of 2026-11-17 and 2026-11-18).
  - **Cache.** 75% of `MemAvailable`, split evenly between the two loads (`load_cache_bytes`; 64 GiB each on a 187 GiB host). Only `--complete-images` splits by mode weight, merged-index twice native (`LOAD_MODE_WEIGHTS`).
  - **Transactions.** 1,000,000 rows, with a 3600 s wait for merges by default. **At ten views that is too short for native** (version 36, 2026-12-23: the load failed at 3,600 s; its drain took 5,184 s when loaded alone). Pass `--compaction-timeout-secs 21600` to `linux/build-images.sh`; the limit does not change the image. If one image fails, `--complete-images` keeps the other.
  - **Overrides.** Don't pass the campaign's `--cache-bytes` or `--batch` here: no full compaction follows loading, so the batch shapes the runs, and every image of a set must use the same settings.
- **Why the cache is sized from the host.** A merged-index load reads customer groups scattered over the index while it loads in `orderkey` order. With a small cache it read the SSD (17 to 29 GB at 16 GiB per load) and slowed to under 1% of `lineitem.tbl` per minute (verified).
- **Time and size.** Version 36, ten views, dbgen keys (2026-12-23): native 110.7 GB in 4.3 h (loaded alone), merged-index 55.2 GB in 4.5 h (loaded beside native). Storage peaked at 167 GB for the native load and 69 GB for the merged-index load, and a run copies its mode's image, so two sets do not fit on a 368 GB partition. Version 28 (2026-12-09): about 2.3 h for a set of two, and about 62 GB, each image about 31 GB in either key order. Version 27's `images-v27` was 29.7 and 30.3 GB; version 23's about 19.5 and 17.4 GB.
- **`--complete-images DIR`** loads, at once, the images that `images.json` lacks, with the executables recorded there. An empty image directory keeps it from starting that load.
- **`images.json`** records the settings, revision, input hashes, executables' SHA-256, `image_sources_sha256`, and each image's size and load time.
  - **The image.** Each image is `storage/` (one DBSP checkpoint of both circuits, plus the merged index and its orphan lines) and `image.json`. The checkpoint writes every in-memory run to a file.
  - **Images built before the digest** take it with `--adopt-image-sources DIR`, after `git diff` shows no image source or generator changed.

### Disk space of an image

To break an image set's size down by trace, as [MEASUREMENT.md](MEASUREMENT.md#disk-space-at-version-36) does, build the `layer_blocks` binary once and run `image_space.py` on both images (at version 29, run `native-A` alone with `--excluded ID` for the native trace that size comparisons leave out; the merged-index image has no such id, [MEASUREMENT.md](MEASUREMENT.md#the-size-comparisons-exclusion)). `--runs` takes any pilot's `runs/` directory from the same checkout, to label each trace with the operators that write and read it:

```bash
cargo +1.96.1 build --release --offline --locked --bin layer_blocks
python3 image_space.py --runs "$R5_OUT/pilot-A-seek-clustered-k10-v37-t512-c512/runs" \
  "$R5_OUT/images-v37/native-A" "$R5_OUT/images-v37/merged-index-A"
```

It writes nothing, so it can run beside a pilot. It took 1.3 s for `native-A` and 1.5 s for `merged-index-A` at version 28 (2026-12-10), each about 31 GB. On `images-v28` it reproduces [MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md#disk-space-at-version-28)'s measured columns, 6.814 GB of native operator traces and 6.786 GB of merged index.

## cgroup v2 root

`measure.py` creates one child cgroup per run under `--cgroup-root` and moves the run into it (`cgroup_available`, `configure_cgroup`, `enter_cgroup`, `verify_membership`). It requires:

- the unified hierarchy, with `memory` in the root's `cgroup.controllers` and `cgroup.subtree_control`;
- a root writable by the user, with no ancestor's `memory.max` below `--total-memory-bytes`;
- each child's `memory.max` and `memory.swap.max` (0) written and read back;
- the child moves itself in from a `preexec_fn`. The kernel requires write access to the common ancestor's `cgroup.procs`, so `measure.py` must sit in a leaf next to the run cgroups.

The recipe (verified, Ubuntu 24.04, kernel 6.8). `linux/setup-cgroup.sh` runs it with the delegation and swap checks; `--clean` also removes the finished runs' children:

```bash
sudo mkdir -p /sys/fs/cgroup/r5/driver
echo +memory | sudo tee /sys/fs/cgroup/cgroup.subtree_control   # harmless if already enabled
echo +memory | sudo tee /sys/fs/cgroup/r5/cgroup.subtree_control
sudo chown -R "$USER" /sys/fs/cgroup/r5
```

- **The tree does not survive a reboot.**
- **The runner never removes the child cgroups.** After the runs:

  ```bash
  find /sys/fs/cgroup/r5 -mindepth 1 -maxdepth 1 -name 'r5-*' -type d -exec rmdir {} +
  ```

**Move the shell and start `measure.py` in one command.** Only the moved shell's descendants inherit the cgroup, and an agent's tool starts a fresh shell for each command:

```bash
bash -c 'echo $$ | sudo tee /sys/fs/cgroup/r5/driver/cgroup.procs >/dev/null &&
  grep -qx "0::/r5/driver" /proc/self/cgroup && exec python3 measure.py ...'
```

The first move needs `sudo`, since the source and destination share only the real root. A `measure.py` left in `0::/user.slice/...` fails in `enter_cgroup`.

## Storage path and disk budget

- **`--storage-path`** goes on local ext4 or xfs, not tmpfs or an overlay.
- **The inputs are shared.** Every run reads `$DBGEN_OUT` and `$R5_INPUTS` in place. Don't edit, touch or regenerate them: each run checks their sizes and modification times against the campaign's record.
- **A run's copy.** Each run copies its image into `<run dir>/image` (`cp -a`, outside its cgroup) and deletes the copy once its report is recorded. `--keep-run-storage` keeps it. A failed run keeps its copy, and the campaign stops.
- **The SSD therefore holds:**
  - the inputs, about 10 GB, plus about twice `lineitem.tbl` for a uuid preparation;
  - each image set, about 35 GB;
  - one run's copy at a time, about 20 GB;
  - the loads' peak while building, about 31 to 38 GB per load, two at once;
  - the build, about 18 GB.
- **Run counts.** One campaign of `--runs N` makes `2N` runs, native and merged-index. A pilot is `--runs 1`.

## Pilot command

`linux/run-pilot.sh <workload> <rows>` runs it. That script moves itself into the cgroup, refuses existing outputs and a dirty checkout, and takes the arm from `R5_IMAGES`, `R5_TAG`, `R5_EXTRA` and `R5_CACHE_BYTES`. `linux/run-arms.sh` runs a list of arms, then their diagnostics reruns.

By hand: run from `sql-to-dbsp-compiler/experiments/col-ivm`, inside the cgroup tree (see above), with fresh `--report` and `--storage-path` values each time. The current baseline pilot:

```bash
python3 measure.py \
  --images "$R5_OUT/images-v37" \
  --refresh-list "$R5_INPUTS/k10/clustered/refreshes.json" \
  --report "$R5_OUT/pilot-A-seek-clustered-k10-<tag>/manifest.json" \
  --storage-path "$R5_OUT/pilot-A-seek-clustered-k10-<tag>/runs" \
  --cgroup-root /sys/fs/cgroup/r5 \
  --total-memory-bytes 1073741824 \
  --cache-bytes 536870912 \
  --memory-target-bytes 536870912 \
  --runs 1 \
  --no-verify \
  --device-label ssd
```

- **`<tag>`** names the arm, for example `v37-t512-c512` for version, target and cache. Add `-m64` for `--memtable-mib 64`, or `-diag` for a `--diagnostics` rerun.
- **`--images`:** the image set of the arm. It must have been built by `measure.py --build-images` at a version that has the prefix filter (17 or later, built with `--index-prefix-filter`); the driver refuses an image with other storage settings.
- **`--refresh-list`:** the dimension's inputs, `k<K>/<workload>` or `<keys>-k<K>/<workload>`.
- **`--total-memory-bytes`:** a 1 GiB `memory.max`, with no swap. Use at least 8 GiB with `--diagnostics`, whose logs are held in memory: at version 36 with K = 10 and `budgets-m64`, native peaked at 6.4 GB.
- **`--cache-bytes`, `--memory-target-bytes`:** the one budget, 512/512 ([decision](DECISIONS.md#2026-11-18-one-memory-budget-the-cache-about-equals-the-memory-target)). The cache is a whole number of MiB. In the memtable arms the cache is 448 MiB, with `--memtable-mib 64` or without it.
- **`--no-verify`:** required to qualify.
- **No flags for the decided settings.** `measure.py` passes prefix truncation, value-header elision and the index prefix filter itself (decided 2026-12-03), and the driver always seeks.
- **`--warm-up LIST`:** runs one pair untimed before the window. Leave it out unless the user asks for the warm arm.

**Pass criterion, per pilot:**
1. **The manifest.** Its `status` is `complete` and `errors` is empty.
2. **Both runs qualify.** Each run's `qualification.status` is `qualifying`. That requires:
   - Linux with the cgroup verified (`cgroup.enforced`);
   - the inputs and the image copy evicted (`cgroup.proof.inputs_evicted`);
   - verification off;
   - the image's loaded size above the limit (`image.load.observed_storage_bytes`).

   A qualifying run shows scale, not pressure.

**Then read the evidence** in each run's `driver.json`, as evidence, not proof of pressure:
- **Window RSS.** `sequence.window_peak_rss_bytes` and `window_end_rss_bytes` are numbers, and `window_peak_rss_error` is `null`.
- **`sequence.cgroup`.** It is not `null`. If `peak.window_peak_supported` is false, which it always is on 6.8, use `max_sampled_memory_current_bytes`, a lower bound.
- **Input eviction.** `inputs_evicted.evicted` is true.
- **Pressure, two ways.** `refreshes[].memory_pressure` is DBSP's level, and `cgroup.delta` (`pgscan`, `pgsteal`, `workingset_refault_*`, `memory.events max`) is the kernel's. Report them apart.
- **The version and fallbacks.** `measurement_version` is 36, and the `layout_fallbacks` of `front_coding` and `value_header_elision` are 0. The runner gates on both.
- **The arm.** `configuration.index_prefix_filter` is on, and `configuration.memtable_mib`, `memory_model`, `compaction_memory` and `compaction_jobs` are as asked. The runner checks this too.
- **The phases.** `delta_ms`, `views_ms` (all the views), `ivm_ms` and `base_ms`, with their `transaction_latency` percentiles.
- **Every view, merged-index runs.** `refreshes[].reader_counts` and `sequence.reader_counts` (version 30; the shape of version 33 on) are one row per reader, labeled with the built views it serves (`consumers`; the labels of the full set are in `check_manifest.py`'s module docstring), with `requests` (the union of the sources), `keys_kept` and `values_taken`, which are shared work and are never divided among views, and `sources`, each consumer's own `requests` before the union and its `entries_filtered`. A row has no `entries_filtered` of its own: it is the sum of its sources'. `check_manifest.py` reads these rows (`view_check.sh` runs it); read them yourself too:
  - **The rules.** `check_manifest.py`'s module docstring is the one home of the pass rules (which sources must filter, which readers must take requests, how a row's counts relate to its sources'); it exits 1 on a violation, and the rules are not restated here. That a source's filter cannot hide another's, and that `D-` and `Q-` request at least as many as `N+` and `S+`, follow from the code and are tested there, so they are not read from a report.
  - **What else to expect.** `C+`, `O-`, `L-`, `D-`, `S+` and `Q-` have no request filter, so their `entries_filtered` is 0 by construction. RF1 and RF2 change no customer, so only `V13`'s `ΔO`-driven source (`q13::OrderDriving`) makes `O-` request, at each changed order's customer; `C+` requests each changed order's customer, and `L-`'s chain source each changed order's node (`ΔJ` has a row where `ΔO` meets its customer).
  - **Elsewhere.** `compare_arms.py` prints the rows per phase, per transaction; `summarize.py` does not. One view's cost still comes from the build-time view set, not from these rows.
- **Reads and spines.**
  - the run reads per owner;
  - `filtered_probes` and `filtered_prefix_probes`;
  - `block_expansions`;
  - `run_counts`, with each spine's runs, merges, memtable fields and `device_reads` by thread.
- **The writes.** With `--diagnostics`, `python3 spill_kinds.py <manifest>` classes the window's files by write kind.

## Hard-disk probe

The hard disk gets only pilots, as a probe ([decision](DECISIONS.md#2026-11-16-the-ssd-runs-the-campaign-the-hard-disk-only-a-pilot-probe)). It has not run yet. Run it after the SSD pilots of the arms the user chooses.

**What changes.** Repeat each pilot with its run directories on the hard disk; every other flag stays:

```bash
--report "$R5_OUT/pilot-hdd-<arm>-<workload>-<tag>/manifest.json" \
--storage-path "$HDD_MOUNT/r5/pilot-hdd-<arm>-<workload>-<tag>/runs" \
--device-label hdd
```

- **What stays on the SSD.** The inputs, the images and the build. Each run copies its image to the hard disk, so the probe changes only where the maintained state lives.
- **How to report it.** The pass criterion applies, and `storage_device.rotational` is `true`. Report the probe as evidence only, never summarized with the SSD manifests, until the user decides a comparison.

## Campaign

Run a campaign per arm the user chooses, after its pilot passes: the pilot command with `--runs 3` and fresh destinations, `campaign-<arm>-<workload>-<tag>`. `R5_RUNS=3 linux/run-pilot.sh …` does both. The remaining arms are listed in [MEASUREMENT.md](MEASUREMENT.md#pending-linux-campaign).

**Then check:**
- each manifest's `configuration`, which must show the arm;
- that the input hashes match across the manifests compared.

**Summarize** the manifests together:

```bash
python3 summarize.py "$R5_OUT"/campaign-*/manifest.json --out "$R5_OUT/summary"
```

`summarize.py` labels each manifest by its parent directory, so each needs its own.

## Report back

**Report, total latency first** ([decided 2026-12-23](DECISIONS.md#2026-12-23-the-total-latency-leads-the-breakdown-is-secondary)):
- **Setup.** The pre-flight results, with `uname -r`, and the storage path's filesystem and sector size.
- **Outcome.** Each manifest's `status` and `errors`, each run's `qualification`, and `cgroup.proof.inputs_evicted`.
- **Window evidence.** `window_peak_rss_error` and `peak.window_peak_supported`.
- **Provenance.**
  - `manifest.revision`;
  - `git_status_short`, which must be empty: don't edit the checkout during a campaign, and use a separate worktree for edits;
  - `measurement_version`, `storage_device`, and the arm's `configuration`.
- **Timing.** The total, `base_ms + ivm_ms` per transaction, with its p50, p95 and p99 (`compare_arms.py`), first. Then its breakdown: `ivm_ms` (with `delta_ms` and `views_ms`) and `base_ms`. Never add two percentiles. Say that `views_ms` covers all the build's views together (`configuration.views`).
- **Per reader.** The `reader_counts` rows, labeled with the views each reader serves, merged-index runs only; native has no reader counters.
- **Reads, writes and spines.** The run reads as `summarize.py` prints them (shared by all the views), `block_expansions`, the per-phase and spine tables of `compare_arms.py`, and for diagnostics runs the `spill_kinds.py` table.
- **Pressure** per refresh, in both modes.
- **Paths** of the manifests and of `summary.md`. The raw artifacts stay on the machine.

Then record the results in a dated section of [MEASUREMENT.md](MEASUREMENT.md) and update its Synopsis. Move the results they replace to [MEASUREMENT_ARCHIVE.md](MEASUREMENT_ARCHIVE.md) in the same commit.

## Known limits

- **The `step` pass cannot finish at small transactions.** `ScanSession::next_group` under `Pass::Step` steps one entry at a time from the first key of `Old`, so a transaction of about 10 rows walks about half the index (about 76 million entries at SF 10). A-step clustered's merged-index run read 15 GB in 49 minutes and was stopped. If the pass returns, run it only at the TPC-H batch size, or after it seeks to each transaction's first group.
- **Without `--cgroup-root`, a Linux run is `nonqualifying`,** yet the campaign reports `status: complete`. Read each run's `qualification`.
- **`memory.peak`, `memory.events` and `io.stat` are read once, after the run exits.** They cover the whole refresh process: eviction, restore, republish, warm-up and the refreshes. Loading ran elsewhere. `/proc/self/io` is per interval but process-wide.
- **DBSP's pressure follows process RSS only**, while `memory.max` also charges page cache ([two pressure signals](MEASUREMENT.md#two-pressure-signals)). In every pilot so far DBSP's target bound (`critical`) and the kernel's limit did not (`memory.events max` 0).
- **The jemalloc allocator** and its `malloc_conf` (`prof:true,prof_active:true,lg_prof_sample:19`) are defined once, in `src/main.rs`. Whether the symbol takes effect from the driver on Linux is unverified.
- **The campaign runs one COL scan for all the views** (the queries and their readers are in [merged-index-col/CLAUDE.md](../merged-index-col/CLAUDE.md)). Reader or scan changes must not land on a campaign's revision while it runs.
- **No per-view time or read split in one build.** `views_ms` and the run reads cover all the views of the build (the full set, unless `measure.py --views` built fewer; one view's cost is the full set against the set without it, [MEASUREMENT.md](MEASUREMENT.md#measuring-one-views-cost)); results of version 26 and earlier measured `V3` alone, and version 27's measured `V3` and `V12`, and version 28's measured three, so none compares directly with version 30's (version 29's reader counts also differ by design: the readers are shared since version 30).
- **Q12's line-item partners are decoded before its predicate is tested.** The index keeps every line, so `V12`'s `L⁻` decodes all of a changed order's lines, while native's trace for `V12` holds only the lines that pass. This is a caveat of the index, not a fault of the run ([DECISIONS.md](DECISIONS.md#2026-12-04-q12-is-a-second-view-in-q3s-program-structure-fixed-2026-12-07)).
- **A seek expands at most one encoded block, in full, on a cache miss**, and the cache holds the expanded bytes ([storage-layout.md](../../../docs/design/merged-index/storage-layout.md#prefix-truncation-on-the-read-path)).
- **`FelderaCache` needs whole 512-byte sectors.** Under `O_DIRECT` every read and write must be whole sectors. The fix (verified, 2026-11-17): whole-file metadata (the checkpoint catalog, operator state) goes through the page cache (`PosixBackend::read` and `write`), and batch files keep `O_DIRECT`.
- **`summarize.py` pools percentiles over every refresh** and prints no memtable, spine or skipped-run fields. For arm comparisons over refreshes 2 to 6, use `compare_arms.py`.
- **The first host expired on 2026-11-21,** and its inputs, images and raw artifacts went with it. The figures survive only in [NARROW-PAYLOAD-RESULTS.md](NARROW-PAYLOAD-RESULTS.md). A new host rebuilds the inputs and images, at the then-current measurement version.
- **Claims.** Make none without raw artifacts: of runtime pressure, of reclaim, of beyond-memory behavior, of equal-memory performance, of a disk saving, or of a maintenance-only I/O figure.
  - **The pilots are one repetition each.** No three-repetition campaign has run.
  - **The window fields are evidence, not proof.**
