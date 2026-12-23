# q14-ivm-baseline: TPC-H Q14, Q16, Q17, Q19 and Q20 over MI_P

This experiment maintains Q14's view `V14 = Part ⋈ Lineitem` on `partkey`, Q16's view `V16`, the number of suppliers without a complaint for each brand, type and size, Q17's view `V17`, the line items whose quantity is below a fifth of their part's average, Q19's view `V19`, the same join under Q19's constant predicates, and Q20's view `V20 = Part ⋈ Partsupp` (defined in [merged-index-p](../merged-index-p/CLAUDE.md)), in two modes, native and reconstructed from the MI_P merged index, and checks that they agree. It was built for Q14, and the directory, program, and crates keep that name. It is step 5 of [new-merged-index.md](../../../docs/design/merged-index/new-merged-index.md), reduced to correctness (user decision of 2026-11-20), and its measurement, which uses Q3's image and cgroup method ("Measuring from images"). The index, its readers, and `MipViews` are in [merged-index-p](../merged-index-p/CLAUDE.md); the rules for any index and experiment are in [experiments/CLAUDE.md](../CLAUDE.md). The Q3 counterpart, whose structure this follows, is [col-ivm](../col-ivm/CLAUDE.md).

## Files

| Piece | Location |
| --- | --- |
| Base circuit: the three MI_P tables and Supplier, with primary keys, no view (generated, git-ignored) | `base.sql`, crate `q14-base-circuit` |
| Native view circuit: the keyless tables, then one file per view (generated, git-ignored). The compiler leaves out a table that no chosen view reads, and `Inputs` then drops its changes. It filters Lineitem below V19's join, so V19 has a trace of Lineitem of its own. The views share indexes widened to the union of their columns: Part's (V14, V16, V17, V19, V20), Partsupp's (V16, V20) and Lineitem's (V14, V17). V16 adds `PS ⋈ P` by supplier, the complaining suppliers, the distinct pairs of group and supplier, and the counts. V17 adds its aggregate's input and output and the join `L ⋈ P` (`expected_traces.json`) | `views/tables.sql`, `views/V14.sql` and its siblings, crate `q14-view-circuit` |
| Reconstructed view circuit, hand-written: `V14` and `V19` are one join each, `V17` an aggregate and two joins, and `V16` and `V20` share `PS ⋈ P`, all in the region `trie_pipeline`; `off_trie.rs` holds what lies above the sort boundary, V16's antijoin and count, over the `W` stored in the region `stored_w`. Three `add_input_stream` handles (`TrieInputs`) take `ΔP`, `ΔPS` and `ΔL` from `MipViews::collect`, and a fourth takes Supplier's change from the net delta (`off_trie_deltas`); `build` registers each view in a catalog as the generated circuit does; no `ERROR_VIEW` | `q14-trie-view-circuit/` |
| `Pipeline`: both circuits in one runtime, base first; `transact` runs a change and returns the net delta; `view_output` reads the views' changes and the views | `src/pipeline.rs` |
| `ManualIndex` (the index's owner thread on the runtime's buffer cache: snapshot, append, background-merge state, and save and restore into a checkpoint) and `index_rows` (the net delta folded row by row) | `src/index.rs` |
| Rows, `Change`, `ViewRows`, and `Reference` (the tests' oracle by primary key, with its own copy of the views' predicates) | `src/data.rs` |
| The build's views (`View`, `built`) | `src/views.rs` |
| Tests and the transcript | `src/verification.rs` |
| Driver: the command line (`Config`), loading, and the refreshes, each timed and checked against `Reference` unless `--no-verify`; the load program (`--write-image`) and the refresh program (`--from-image`); the JSON report (`--report`), and beside it both circuits' profile graphs (`<report>.base.graph.json`, `<report>.view.graph.json`); `main.rs` only adds the allocator | `src/driver.rs`, `src/main.rs` |
| Runner: builds both drivers and their images, then runs the refresh programs under a cgroup limit, or without one with `run --smoke` (any platform; the Mac check's pilot) | `measure.py` |
| The small-scale Mac check ([below](#the-mac-view-check)) and the traces that it expects in each image | `view_check.sh`, `expected_traces.json` |
| dbgen's base files loaded in transactions of at most `--batch` rows; refresh lists in the Q3 format (`rf1_lines` or `rf2`; `rf1_orders` ignored; `transaction_orders` refused), read before the first refresh | `src/workload.rs` |
| Generates the native pair and `plan.json`, as Q3's does, for the views of `--views` | `generate.sh` |

The Cargo feature `merged-index` builds the reconstructed mode (`q14-trie-view-circuit` in place of `q14-view-circuit`).

## The view set

The views are a build-time set, the same in both modes, so that one view's cost is the full set against the set without it, each with its own images (user decision of 2026-12-14, [experiments/CLAUDE.md](../CLAUDE.md)). The Cargo features `view-v14`, `view-v16`, `view-v17`, `view-v19` and `view-v20`, all on by default, select it in the driver and the hand-written circuit; `generate.sh --views V14` (or a list, such as `V14,V20`) selects it in the native circuit; `measure.py build --views V14` does both. `Pipeline::new` refuses a circuit whose views are not the build's, and an image records its set. The columns do not narrow for a subset, in either mode.

```bash
./generate.sh --views V14
cargo +1.96.1 test --offline --locked --no-default-features --features view-v14[,merged-index]
./generate.sh      # back to every view
```

A further view adds its file to `views/`, a feature in both `Cargo.toml`s, an entry in `src/views.rs`, its row type and reference in `src/data.rs`, its join and record in `q14-trie-view-circuit`, and its name to `generate.sh`, `measure.py`, and `verify.sh`.

## Refreshes and timing

The tables are Part, Partsupp, Lineitem, and Supplier, so TPC-H's refreshes reach the views only through Lineitem, and never change `V16` or `V20`: RF1 inserts `lineitem.tbl.uN`, and RF2 deletes every line item of the orders in `delete.N`. Both modes find RF2's line items in the base circuit's Lineitem (`Pipeline::order_lines`), since MI_P is keyed by part. Measurement follows Q3's accounting (user decision of 2026-11-20), and since 2026-11-22 Q3's method too: images, a 1 GiB cgroup, and base-block eviction (see "Measuring from images"). `Pipeline::transact` returns each transaction's `Timings`: `preparation` (the change into the base circuit's input rows), `base_circuit`, `index` (`index_rows` and `append`), `forward` (the net-delta read), `delta` (native: the net delta into the view's input rows; reconstructed: `Collection::delta_preparation`, the batch of Supplier's changes, and the hand-off to the input handles), `view` (the view transaction, and in reconstructed mode the collection's scan), `publication` (`publish` and `finish`), and `base_eviction`. The report gives per refresh `base_ms = base_circuit + index` beside `ivm_ms = delta_ms + views_ms`, where `views_ms` covers every built view, and `discovery_ms` (RF2's lookup) and `total_ms`. Each refresh also gives each view's inserted, deleted, and total rows, and in reconstructed mode `session.readers`: each shared reader's work, with each view's own requests and filtered rows. The reference's upkeep is outside every timer.

## Instances of the shared rules

- **One runtime, one cache.** `Pipeline::new` builds both circuits with `Runtime::init_circuits`. `ManualIndex::new` errors if its thread is not on `Runtime::foreground_buffer_cache(0)`; the session collects with that cache bound.
- **Transaction order.** The base circuit commits first; its net delta (`Pipeline::net_delta`, the base tables' delta streams, enabled in `new`) goes natively to the view circuit's keyless tables, whole rows for deletions, and in reconstructed mode to `index_rows`, `ManualIndex::append`, `MipViews::publish`, `collect`, the input handles, the view transaction, and `finish`. A stepped transaction has a step for each table in each circuit (`Change::steps`: suppliers, parts, Partsupp, lines); the reconstructed view's steps share one collection.
- **Supplier is outside the index.** Its net delta goes to the view circuit alone, never to `index_rows`, and it may change at any time, so reconstructed V16 stores `W` ([pipeline-boundary.md](../../../docs/design/merged-index/pipeline-boundary.md#v16-an-antijoin-above-the-boundary)). The base circuit holds it in both modes and for every view set.
- **General deltas need no owners.** Every MI_P path is made of its own row's columns (a line item's part and supplier are `l_partkey` and `l_suppkey`), so the net delta folds row by row: no `prepare`, no side store. A line item of an absent part folds under its partkey and joins nothing until the part arrives.

## Measuring from images

As in Q3 ([LINUX-HANDOFF.md](../col-ivm/LINUX-HANDOFF.md)), loading is not measured; the user asked on 2026-11-22 for Q3's method:

- **Images.** The load program (`--write-image DIR`) loads, waits for the background merges, and checkpoints both circuits and the index (`Pipeline::write_checkpoint`) into `DIR/storage`, with `DIR/image.json` (`ImageManifest`: format, storage settings, checkpoint, inputs, `LoadRecord`). The refresh program (`--from-image DIR --refresh-list F --no-verify`) checks the settings, reopens the image in place (`Pipeline::reopen`), runs one empty transaction so the outputs are published, checks that this left the views unchanged, and runs the refreshes. `DIR` must be the run's own copy.
- **Base-block eviction.** The refreshes of every program evict the base tables' blocks from the buffer cache after each base transaction (`Pipeline::set_evict_base`; `base_eviction_ms` and `base_evicted_bytes`, in neither phase), as Q3 measurement version 16 does. Loading does not evict.
- **Storage format.** `--front-code-byte-keys` and `--elide-value-headers`, Q3's arm A, for both modes' files. The index's files always carry a prefix filter over the part group in place of the whole-key filter, as Q3's do (decided for Q3 on 2026-12-03, taken over on 2026-12-20). Image format 5: V16 and Supplier.
- **Window evidence.** Per refresh, DBSP's memory pressure before and after and the storage reads by thread and owner; per run, `window_peak_rss_bytes` (`VmHWM` reset by `clear_refs` at window start).
- **Runner.** `measure.py build --storage DIR --inputs SF_DIR [--views V14]` generates the native circuits (JDK 21), builds both release drivers into `DIR/images/bin` and loads both images at once (1,000,000-row batches, 512 MiB cache). `measure.py run --storage DIR --refresh-list F --out REPORTS [--runs 3]` runs each mode `--runs` times, alternating which goes first. Each run copies its image with `cp -a`, drops the inputs and the copy from the page cache (`posix_fadvise`), and starts the refresh program in a new cgroup child with `memory.max` 1 GiB and `memory.swap.max` 0, a 512 MiB cache, a 512 MiB memory target (one budget, as in Q3 since 2026-11-18; it was a 256 MiB cache until 2026-12-20), and the `seek` pass. It samples `memory.current` (kernel 5.15 has no `memory.peak`) and records `memory.events` and `memory.stat`. A run qualifies when it succeeded, its inputs were evicted, and its image exceeds the limit. `measure.py summarize REPORTS/<ts>` prints the medians. `measure.py run --smoke` runs the refresh programs without the cgroup, the eviction and `/usr/bin/time`, on any platform; its runs never qualify, and only the Mac check uses it.
- **Cgroup setup.** Once per boot: `sudo mkdir -p /sys/fs/cgroup/q14/driver; echo +memory | sudo tee /sys/fs/cgroup/q14/cgroup.subtree_control; sudo chown -R $USER /sys/fs/cgroup/q14`. Start the runner from `bash -c 'echo $$ | sudo tee /sys/fs/cgroup/q14/driver/cgroup.procs >/dev/null && exec python3 measure.py run ...'`. Remove leftover run cgroups with `rmdir`.

## The Mac view check

Every new view gets a small-scale run on the Mac before it lands (user decision of 2026-12-14, [decisions.md](../../../docs/design/merged-index/decisions.md#2026-12-14-every-new-view-gets-a-small-scale-image-check)), as Q3's do ([col-ivm](../col-ivm/CLAUDE.md#the-mac-view-check)). `./view_check.sh` uses dbgen's files at scale factor 0.01 (from `~/Local/tpch-kit/dbgen`, or `DBGEN_DIR`) and col-ivm's `prepare_inputs.py --pairs 2` (seed 1, the clustered workload), and writes under the git-ignored `target/view-check/<timestamp>/`, with a log per step and `summary.md`; `target/view-check/data/` is reused. Its timings mean nothing; its sizes at SF 0.01 reflect the size difference between the modes (user decision of 2026-12-18).

| Step | What it checks |
| --- | --- |
| `generate`, `build-images` | `generate.sh`, then `measure.py build`: both release drivers and both images (512 MiB cache, the runner's) |
| `verified-run` | each release driver without images and without `--no-verify`: the load, RF1 and RF2, each transaction against `Reference` |
| `pilot` | `measure.py run --smoke --runs 1`: each mode's refresh program from a copy of its image, with no cgroup; its reports carry both circuits' graphs |
| `layer-blocks`, `inventory-native`, `inventory-reconstructed` | col-ivm's `trace_inventory.py` against `expected_traces.json`: every trace of each image found in the pilot's graphs by what writes it, none missing, none unlisted, and its rows equal to SQLite's counts over the base `.tbl` files. `layer_blocks` is col-ivm's binary; the first run builds it, and Q3's generated circuits if they are missing, unless `LAYER_BLOCKS` names one built in another checkout |
| `sizes` | col-ivm's `image_space.py` for each image: rows and bytes per trace |

Since Q16 the hand-written circuit has the region `trie_pipeline`, so the inventory also checks that no trace lies inside it and that the state outside it is what the file's `state_above_region` lists (V16's stored `W` and two `accumulate_trace` nodes). dbgen's 100 suppliers at scale factor 0.01 include none with a complaint, so the traces of V16's complaining suppliers are empty in both modes and hold no file; the check cannot see them. A new view adds its entries to `expected_traces.json` in the same change ([new-merged-index.md](../../../docs/design/merged-index/new-merged-index.md#mechanics) item 11).

## Tests and gate

```bash
./generate.sh                                                   # native pair; needs JDK 21 and the compiler JAR
cargo +1.96.1 test --offline --locked                           # native
cargo +1.96.1 test --offline --locked --features merged-index   # reconstructed
cargo +1.96.1 test --offline --locked -p q14-trie-view-circuit  # the hand-written circuit alone
./verify.sh                                                     # the gate
cargo +1.96.1 run --release --offline --locked [--features merged-index] -- \
  --supplier supplier.tbl --part part.tbl --partsupp partsupp.tbl --lineitem lineitem.tbl \
  --refresh-list list.json \
  [--batch 10000] [--storage-path NEW_DIR --cache-bytes B] [--memory-target-bytes B] [--session-pass seek|step] \
  [--front-code-byte-keys] [--elide-value-headers] [--report FILE] [--no-verify]
# Load program: base files and --write-image NEW_DIR; refresh program: --from-image DIR --refresh-list F --no-verify
```

- `general_transcript`: twenty-seven transactions, ten over every kind of general change (load with a line of an absent part, empty, part retyped, lines moved between parts and suppliers in three steps, part deleted with its lines kept, part inserted for waiting lines, Partsupp-only, part returned with a new type and a line in three steps, lines and a part deleted, empty in three steps), three that only V19 tells apart (lines cross the line predicate, parts change their size and container, both at once in three steps), two for V20 (a part renamed while supplies arrive, some of an absent part; parts and their supplies change at once), six for V17 (a heavy line brings light ones in, the average falls, it rises while a line outgrows it, a part changes, goes while its heavy line moves, and returns), and six for V16 (suppliers arrive for waiting supplies, some with complaints; two parts of one group; complaints come and go; suppliers, supplies and a part change at once; Supplier alone; a group loses its last supplier). "In three steps" means a step for each table. After each, every view's committed change and the materialized view must equal `Reference`'s; the contract check is on. With `Q14_GENERAL_TRANSCRIPT` set, it writes the transcript.
- `every_constant_of_v19_matches_the_reference`: each container that dbgen writes at the sizes around every arm's bounds, which V19 keeps whatever they are, and each ship instruction with each ship mode. Without it, a wrong constant in `views/V19.sql` fails no test.
- `v17_cuts_the_average_to_hundredths`: a line that is in the view under the exact average and out of it under the native one.
- `the_net_delta_has_whole_rows_for_upserts_and_deletions`; `random_general_changes_match_the_reference` (proptest, 16 sequences of random table states, in one step or one for each table); `the_transcript_does_not_depend_on_the_pass` (reconstructed only).
- Driver: `a_run_loads_and_refreshes_in_agreement_with_the_reference` (file-backed, both modes), `an_image_reopens_where_its_loader_stopped` (the image programs give the refreshes what a single verified run gives them, and refuse other storage settings), the command line's checks, the dbgen parsers, loading's batches, and the refresh lists.
- `q14-trie-view-circuit`: `general_deltas_match_the_brute_force_join` and `random_transactions_match_the_brute_force_join`, against a brute-force join with no base circuit, for every view and for each alone; `supplier_changes_match_the_brute_force_antijoin`; `the_graph_holds_one_trace_of_w_and_none_in_the_trie_pipeline`, which also checks that the antijoin reuses the stored `W`.
- `verify.sh` first tests and lints each view alone in both modes. Then it generates the native pair with every view, runs fmt, both builds' tests and Clippy, the hand-written circuit's tests, compares the two transcripts with `cmp` and each one-view transcript with the full one, checks that MI_P's `generated.rs` is fresh, runs MI_P's fmt, tests, and Clippy, checks shell syntax (`view_check.sh` included) and whitespace, runs the tests of the col-ivm scripts that the Mac check reuses (`test_trace_inventory.py`, `test_image_space.py`), compiles `measure.py`, and parses `expected_traces.json`. It does not run the check, which needs dbgen and release builds. Logs go to `target/q14-verification/<run>/`.
