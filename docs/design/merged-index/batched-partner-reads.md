# Batched partner reads: a buffer-cache prefetch in both modes

Decided 2026-12-23 ([decisions.md](decisions.md#2026-12-23-partner-reads-are-prefetched-into-the-buffer-cache-in-both-modes)). Both modes read partner state one block at a time. This page defines the prefetch that batches those reads in both modes, and why DBSP's own batched read, `fetch_join`, is not used.

## The problem

A pull request on the MI_P work (#17, Linux, SF 1) found that a join's partner reads go to the device one block at a time. Reconstructed mode waited on the device for about 30 s of a 65 s process, over about 250,000 single-block reads. Turning on `fetch_join` sped up native only (its IVM time fell by about 30%), which made the comparison unfair.

## The existing design

- **A cursor miss reads one block.** A file cursor's seek or step needs a block and asks the buffer cache for it (`cache.get`, keyed by `CacheKey::new(file_id, offset)`). On a miss it calls `read_block` on the file, waits for the device, and inserts the block (`DataBlock::new` and `IndexBlock::new` in `storage/file/reader.rs`). Nothing records a read in progress, so a second reader of the same block would read it again.
- **`fetch` reads many blocks, differently.** `BatchReader::fetch` (`fetch_zset.rs`, `fetch_indexed_zset.rs` in `storage/file/reader/`) takes the delta's exact keys, walks each file run's index blocks, issues `read_async` for every needed block at once, and then decodes every matching row into a fresh in-memory run. `JoinTrace` calls it when the `fetch_join` tweak is on.
- **The index scan reads prefix ranges.** `ScanSession` seeks `RunMerge`'s run cursors to the first key of each touched group and steps through the group. It has no exact keys, and it does not call `fetch`.

## Why not `fetch_join`

The user rejected fetching into memory on 2026-12-23. It makes a second copy, and it serves only one of the two modes. In detail:

1. **A second, decoded copy outside both budgets.** For each transaction, `fetch` decodes every matching row out of the file blocks into a new `VecIndexedWSet`, beside the blocks already in the cache. The join then reads the copy and not the runs. The copy is not a spine run: `FetchList` hands it to the join as a cursor factory, and it is dropped after the step. It is built under `budgets` too, but it sits outside both budgets, the cache (reads) and the memtable (writes), so `budgets` would not account for its memory.
2. **Reads the counters cannot see.** Fetch0 and Fetch1 deserialize by hand and count no seek and no decode, and the copy is read as a memory run. This is why the decision of 2026-11-04 turned `fetch_join` off. Keeping it would mean new counting inside the fetch code, with counts that no longer mean what a cursor's counts mean.
3. **The whole delta at once.** It issues the reads for every key of the delta before the join starts, so it is unbounded per transaction. That is the cache thrashing that the window below avoids.
4. **Exact keys, native only.** It takes exact keys, and only the join calls it. The index scan reads prefix ranges, so reconstructed mode would need a second mechanism of a different access style, which the fair-mechanism rule forbids.

`fetch_join` stays off (`fetch_join = Some(false)` in the driver). Cursors still do every counted read.

## What this design mirrors

- The walk of the file's block tree is Fetch0 and Fetch1's: descend every index-block child whose bounds meet a target, and in a two-column file ask for the second column's blocks of the matched rows. It reads the same blocks `fetch` would.
- Blocks go into the same `BufferCache` that the cursors use, under the same key. Nothing new is stored: after the prefetch, a block is in the cache as it would be after a miss.
- The prefetch reads through the file's `read_block`, charged to the read owner and thread kind current when the block was requested (`ReadCharge`), as `read_async` charges.
- Prior art for the window: RocksDB's iterator readahead with `async_io`, which is bounded and driven by the iterator's position, and Linux's file readahead window, where a page under I/O is locked and a reader waits on the lock.

## What is new

**Storage keeps the prefetch to itself.** The index level and the join only declare, once, which keys they will visit, as sorted and disjoint intervals: an exact key is `[k, k]`, and a touched group is `[g, successor(g))`. They never drive the prefetch. A cursor that carries targets tells the prefetch where it is each time it moves.

### Pending slots: one read per block

The buffer cache gains a second small map under the same key, for blocks a prefetch has requested and that no thread has finished with (`storage/buffer_cache/cache/pending.rs`, `PendingReads`). A slot is in one of five states:

```text
Queued ──claimed by a prefetch task──▶ Reading ──pread done──▶ Ready ──taken──▶ Parsing ──▶ Done
   └──claimed by a cursor miss────────▶ Reading (the cursor reads it itself)
```

The cursor's miss path is "cache, then pending slot, then device":

```text
on a cache miss of block b:
    match pending.resolve_miss(b):
        no slot        -> read b from the device, as before
        Queued         -> claim the slot (it becomes Reading), read b synchronously;
                          the prefetch task finds the slot claimed and skips b
        Reading/Parsing-> wait for the thread that has b (one device read at most), then
                          look in the cache again; read b only if it is not there
        Ready(bytes)   -> take the bytes, decompress and parse them, insert b into the cache
    finish the slot after the insert, which wakes the waiters
```

- **A cursor never waits behind a queue.** On a Queued slot it claims the block and reads it at once. A wait happens only on a `pread` that is already at the device, so it takes at most one device read, never longer than issuing its own, and it saves the second read.
- **Each block reaches the device at most once.** The tests check this at the device, with a file reader that logs every `read_block`.
- **The consumer parses.** The prefetch task only does the `pread` and stores the raw bytes in the slot. The thread that needs the block decompresses and parses it, so block expansions are counted for the consumer, and the cache-fill policy (`CacheFill`) that applies is the consumer's.
- **A failed prefetch is silent.** The slot is finished with no bytes, and the cursor that needs the block reads it again and reports its own error.

### The read-ahead window

`BatchReader::cursor_with_readahead(targets, window)` returns the ordinary cursor of a run. An in-memory run returns its plain cursor. A file run attaches a `Readahead` to its key cursor, after its filters drop the targets the run cannot hold: exact keys through the key range and the membership filter, prefixes through the key range and the prefix filter (`BatchFilters::readahead_pass`). The window `W` is the most blocks outstanding per run and per column. A block is outstanding from the request until a thread takes its bytes or the cursor passes it.

```text
advance(row):                       # called by the cursor after each move; nothing else calls it
    for each entry whose rows end at or before `row`:      # behind the cursor
        abandon its slot
    for each entry, in file order, until the window is full:
        match poll(entry.block):
            in the cache                  -> expand it:
                index block  -> push the children that meet a target
                data block   -> for each target, binary-search the rows of its keys;
                                in a two-column file, ask the second column for
                                the rows those keys own (one request per run of adjacent keys)
            pending, not finished         -> keep waiting
            Ready                         -> take and parse it, then expand it
            nothing                       -> issue(entry.block) if the column's window allows
```

- **The window counts per column.** A group's keys and values sit in separate data blocks of the two-column file, so one block in total would always leave one of the two to a synchronous read. Each column has its own window of `W` blocks, so a scan over `R` runs keeps at most about `2R` reads in flight.
- **Position is a row.** The cursor tells the read-ahead its row in column 0, which is cheaper than a key and has the same order. An entry is behind the cursor when its rows end at or before that row.
- **It reads no row.** The walk compares keys inside the index and data blocks without building rows. A later cursor seek does the deserialization, counted as always.
- **No fill, no read-ahead.** Under `with_cache_fill(NoFill)` the cursor's blocks never enter the cache, so a read-ahead would only waste reads; none is created.
- **The window is one block by default.** In an LSM the parallelism is across runs, and within one run consecutive targets mostly share a block. The default `--prefetch-window 1` is the user's choice of 2026-12-23. `0` turns the read-ahead off.

### Callers, behind one tweak

`prefetch_window` in `DevTweaks` (`feldera-types`) is the window for the joins; unset or 0 is off.

- **The index scan.** `ScanSession::with_readahead` builds the groups' intervals from the touched groups that `capture` already produced and gives them to `RunMerge::with_readahead`, which opens each `Old` run's cursor with them. The scan runs on the driver's thread, which has no runtime, so the window reaches it through `TransactionViews::set_readahead_window`, which the driver sets from the same flag. The cursors open inside the scan's read-owner scope, so the bytes are charged to the merged index.
- **The native join.** `JoinTrace` (`operator/dynamic/join.rs`, beside the `fetch_join` branch) opens the partner trace's cursor with the delta's keys as targets when the delta drives, the partner is the operator's own trace, and the tweak is set. It is created under the `PartnerTrace` owner. The delta's keys are collected with run-read counting suspended (`uncounted`), because the join counts them when it reads them. A partner supplied by a snapshot reader is a slice in memory and needs none.

### Counters

`RunReads` gains `prefetch_blocks` (blocks the read-ahead asked the device for), `prefetch_waits` and `prefetch_wait_ns` (cursor misses that waited for a block in progress, and how long). They count for the read owner current at the time, in both modes. Seeks and decodes keep their meaning: cursors still do every one. Backend bytes are charged once, at the request, to the owner the cursor was opened under. A block that a cursor read itself, claiming a Queued slot, counts as an ordinary miss.

## Tests

- `storage::file::test::readahead`: every block reaches the device once, the read-ahead reads the blocks the scan needs and no others, at most `W` blocks per column are outstanding after each move, a cursor waits for a slow read instead of reading again, and the contract holds for empty, past-the-end, single-key, many-block, adjacent and whole-file intervals, one and two columns, and random intervals and windows (a proptest).
- `storage::buffer_cache::cache::pending::tests`: the slot states, including the claim of a Queued slot and the wait on a Reading one.
- `merged_index::session::tests`: a session reads the same entries with the same cursor counts with and without read-ahead, and a run that holds none of the touched groups requests no block.
- `operator::dynamic::join::test::a_join_over_file_runs_is_unchanged_by_the_prefetch_window`: the same output with the tweak on and off, over file-backed traces.
