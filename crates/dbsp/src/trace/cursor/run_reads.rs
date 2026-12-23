//! Counts of what the cursors over single runs read.
//!
//! A *run* is one immutable sorted batch, in memory or in a file. The cursors
//! over a single run count these things in per-thread running totals:
//!
//! * `seeks`: key seeks that reach the run (`seek_key`, `seek_key_with`, and
//!   their reverse forms), in both in-memory and file runs. A
//!   `seek_key_exact` that a file run's filters answer reaches no run and
//!   counts no seek. Seeks over a [`CursorList`](super::CursorList) count once
//!   per run.
//! * `filtered_probes`: `seek_key_exact` calls that a file run's filters
//!   answer without seeking (see [`RunReads::filtered_probes`]). They cost no
//!   decode, but they are probes.
//! * `key_decodes`: keys a file run deserializes, one for each landing on a new
//!   key row (two for a reverse key seek, below) and one for each key a
//!   predicate seek probes.
//! * `value_decodes`: values a file run deserializes, one for each landing on a
//!   new value row (two for a reverse value seek, below) and one for each
//!   value a predicate seek probes. Landing on
//!   a key reads no value. The first read of a value, weight, or value move
//!   after a landing positions on the key's first value, and counts it once.
//! * `weight_decodes`: weights a file run deserializes, one for each weight
//!   that `weight`, `map_times`, or `map_values` returns.
//! * `memory_key_reads`, `memory_value_reads`, `memory_weight_reads`: the
//!   accesses of an in-memory run, counted by the same rules as the file
//!   decodes above (a landing reads a key, a value counts once per position,
//!   each returned weight reads a weight). They stay apart from the decodes,
//!   because a memory access deserializes nothing; its cost is a cache line,
//!   not a block read and a deserialization. A predicate key seek counts
//!   one key read for each probe, as the file run counts one decode for each
//!   probe. A plain key seek counts no probes in either kind of run.
//!
//! * `prefetch_blocks`: blocks that a read-ahead window asked the device for
//!   (`FileIndexedWSet::cursor_with_readahead`). Counted on the thread that
//!   moves the cursor, for the owner it moves under; the device bytes go to the
//!   same owner.
//! * `prefetch_waits` and `prefetch_wait_ns`: cursor misses that found their
//!   block being read by a prefetch and waited for it, and the time they waited.
//!   A cursor miss that claims a block the prefetch has queued but not started
//!   is an ordinary miss (it reads the block itself), and counts here as nothing.
//!
//! Only the cursors of indexed Z-set runs (`VecIndexedWSet` and
//! `FileIndexedWSet`) count. Runs of other batch types, such as Z-sets, are
//! not counted.
//!
//! A reverse seek (`seek_key_reverse`, `seek_key_with_reverse`,
//! `seek_val_reverse`, `seek_val_with_reverse`) on a file run counts two
//! decodes of the key or value when it ends on a row, whether or not the
//! cursor moved, because the reader deserializes it twice: once when it finds
//! the row, and again when it settles the position. It counts none when it
//! ends on no row. It misses one decode: a cursor before its first row stays
//! there, and the cursor cannot tell a seek that found a key from one that
//! found nothing. An in-memory run counts one read for a landing. Nothing
//! that reads merged indexes seeks backward.
//!
//! The totals are kept per thread and never reset. To count a region, take
//! [`RunReads::current`] before and after it on the same thread and subtract
//! with [`RunReads::since`]. Reads that other threads perform, such as
//! background compaction, are not in this thread's totals.
//!
//! # Attribution
//!
//! Each read is also counted for the thread's current *read owner*, the
//! component on whose behalf the run is read. The owners are the components of
//! [`Component`]; the default is [`Component::Query`], and
//! [`with_read_owner`] changes it for the duration of a closure.
//! [`RunReads::current_for`] gives one owner's totals, and the owners add up
//! to [`RunReads::current`].
//!
//! The read owner is separate from the write owner, so a read scope never
//! changes who owns the files or spines created inside it. A tokio task does
//! not inherit it.

use std::cell::Cell;
use std::ops::AddAssign;
use std::thread::LocalKey;

use serde::Serialize;

use crate::storage::attribution::Component;

/// The reads of single runs on one thread; see the [module docs](self).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RunReads {
    pub seeks: u64,
    /// Exact probes (`seek_key_exact`) that a file run's filters answer with
    /// "absent", so that no seek happens. The filters run in order through
    /// `BatchFilters::maybe_contains_key`. First comes the run's key range
    /// (its minimum and maximum key). Then comes one membership filter: a
    /// Roaring bitmap, which is exact, when the key type is
    /// roaring-compatible (an integer) and the run's key span fits in a `u32`
    /// offset; otherwise a Bloom filter, which has no false negatives but some
    /// false positives. In-memory runs have no filters, so they count none.
    pub filtered_probes: u64,
    /// Group-scoped seeks that skipped a file run because its key range or its
    /// prefix filter answered that no key carries the prefix
    /// (`BatchReader::maybe_contains_prefix`). Like `filtered_probes`, they cost
    /// no seek; in-memory runs have no prefix filter and count none.
    pub filtered_prefix_probes: u64,
    pub key_decodes: u64,
    pub value_decodes: u64,
    pub weight_decodes: u64,
    pub memory_key_reads: u64,
    pub memory_value_reads: u64,
    pub memory_weight_reads: u64,
    /// Blocks that a read-ahead window requested from the device; see the
    /// [module docs](self).
    pub prefetch_blocks: u64,
    /// Cursor misses that waited for a block that a prefetch was reading.
    pub prefetch_waits: u64,
    /// The nanoseconds those misses waited.
    pub prefetch_wait_ns: u64,
}

/// One running total per owner, indexed like [`Component::ALL`].
type PerOwner = [Cell<u64>; Component::ALL.len()];

thread_local! {
    static CURRENT_READ_OWNER: Cell<Component> = const { Cell::new(Component::Query) };

    /// Whether this thread's reads are not counted now; see [`uncounted`].
    static UNCOUNTED: Cell<bool> = const { Cell::new(false) };
    static SEEKS: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static FILTERED_PROBES: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static FILTERED_PREFIX_PROBES: PerOwner =
        const { [const { Cell::new(0) }; Component::ALL.len()] };
    static KEY_DECODES: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static VALUE_DECODES: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static WEIGHT_DECODES: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static MEMORY_KEY_READS: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static MEMORY_VALUE_READS: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static MEMORY_WEIGHT_READS: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static PREFETCH_BLOCKS: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static PREFETCH_WAITS: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
    static PREFETCH_WAIT_NS: PerOwner = const { [const { Cell::new(0) }; Component::ALL.len()] };
}

impl RunReads {
    /// This thread's running totals, over all owners.
    pub fn current() -> Self {
        Component::ALL
            .into_iter()
            .map(Self::current_for)
            .fold(Self::default(), Self::plus)
    }

    /// This thread's running totals for the reads made on behalf of `owner`.
    pub fn current_for(owner: Component) -> Self {
        let total = |counter: &'static LocalKey<PerOwner>| {
            counter.with(|counts| counts[owner.index()].get())
        };
        Self {
            seeks: total(&SEEKS),
            filtered_probes: total(&FILTERED_PROBES),
            filtered_prefix_probes: total(&FILTERED_PREFIX_PROBES),
            key_decodes: total(&KEY_DECODES),
            value_decodes: total(&VALUE_DECODES),
            weight_decodes: total(&WEIGHT_DECODES),
            memory_key_reads: total(&MEMORY_KEY_READS),
            memory_value_reads: total(&MEMORY_VALUE_READS),
            memory_weight_reads: total(&MEMORY_WEIGHT_READS),
            prefetch_blocks: total(&PREFETCH_BLOCKS),
            prefetch_waits: total(&PREFETCH_WAITS),
            prefetch_wait_ns: total(&PREFETCH_WAIT_NS),
        }
    }

    /// The reads between `earlier` and `self`, both taken on this thread with
    /// [`RunReads::current`] (or both with [`RunReads::current_for`] and the
    /// same owner), `earlier` first.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            seeks: self.seeks - earlier.seeks,
            filtered_probes: self.filtered_probes - earlier.filtered_probes,
            filtered_prefix_probes: self.filtered_prefix_probes - earlier.filtered_prefix_probes,
            key_decodes: self.key_decodes - earlier.key_decodes,
            value_decodes: self.value_decodes - earlier.value_decodes,
            weight_decodes: self.weight_decodes - earlier.weight_decodes,
            memory_key_reads: self.memory_key_reads - earlier.memory_key_reads,
            memory_value_reads: self.memory_value_reads - earlier.memory_value_reads,
            memory_weight_reads: self.memory_weight_reads - earlier.memory_weight_reads,
            prefetch_blocks: self.prefetch_blocks - earlier.prefetch_blocks,
            prefetch_waits: self.prefetch_waits - earlier.prefetch_waits,
            prefetch_wait_ns: self.prefetch_wait_ns - earlier.prefetch_wait_ns,
        }
    }

    fn plus(mut self, other: Self) -> Self {
        self += other;
        self
    }
}

impl AddAssign for RunReads {
    fn add_assign(&mut self, other: Self) {
        self.seeks += other.seeks;
        self.filtered_probes += other.filtered_probes;
        self.filtered_prefix_probes += other.filtered_prefix_probes;
        self.key_decodes += other.key_decodes;
        self.value_decodes += other.value_decodes;
        self.weight_decodes += other.weight_decodes;
        self.memory_key_reads += other.memory_key_reads;
        self.memory_value_reads += other.memory_value_reads;
        self.memory_weight_reads += other.memory_weight_reads;
        self.prefetch_blocks += other.prefetch_blocks;
        self.prefetch_waits += other.prefetch_waits;
        self.prefetch_wait_ns += other.prefetch_wait_ns;
    }
}

/// The owner that this thread's run reads are now counted for.
pub fn current_read_owner() -> Component {
    CURRENT_READ_OWNER.get()
}

/// Runs `f` with `owner` as this thread's read owner, then restores the
/// previous owner, even if `f` panics.
pub fn with_read_owner<R>(owner: Component, f: impl FnOnce() -> R) -> R {
    struct Restore(Component);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT_READ_OWNER.set(self.0);
        }
    }
    let _restore = Restore(CURRENT_READ_OWNER.replace(owner));
    f()
}

fn increment(counter: &'static LocalKey<PerOwner>) {
    add(counter, 1);
}

/// Runs `f` with this thread's run reads not counted, then counts again, even
/// if `f` panics. For a read that belongs to no operator's work, such as
/// collecting the delta's keys to tell a cursor which keys it will visit.
pub fn uncounted<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            UNCOUNTED.set(self.0);
        }
    }
    let _restore = Restore(UNCOUNTED.replace(true));
    f()
}

fn add(counter: &'static LocalKey<PerOwner>, amount: u64) {
    if UNCOUNTED.get() {
        return;
    }
    let owner = CURRENT_READ_OWNER.get();
    counter.with(|counts| {
        let count = &counts[owner.index()];
        count.set(count.get() + amount);
    });
}

pub(crate) fn count_seek() {
    increment(&SEEKS);
}

pub(crate) fn count_filtered_probe() {
    increment(&FILTERED_PROBES);
}

pub(crate) fn count_filtered_prefix_probe() {
    increment(&FILTERED_PREFIX_PROBES);
}

pub(crate) fn count_key_decode() {
    increment(&KEY_DECODES);
}

pub(crate) fn count_value_decode() {
    increment(&VALUE_DECODES);
}

pub(crate) fn count_weight_decode() {
    increment(&WEIGHT_DECODES);
}

pub(crate) fn count_prefetch_block() {
    increment(&PREFETCH_BLOCKS);
}

/// Counts one cursor miss that waited `waited` for a block that a prefetch was
/// reading.
pub(crate) fn count_prefetch_wait(waited: std::time::Duration) {
    increment(&PREFETCH_WAITS);
    add(&PREFETCH_WAIT_NS, waited.as_nanos() as u64);
}

pub(crate) fn count_memory_key_read() {
    increment(&MEMORY_KEY_READS);
}

pub(crate) fn count_memory_value_read() {
    increment(&MEMORY_VALUE_READS);
}

pub(crate) fn count_memory_weight_read() {
    increment(&MEMORY_WEIGHT_READS);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_subtracts_each_count() {
        let earlier = RunReads::current();
        count_seek();
        count_filtered_probe();
        count_filtered_probe();
        count_filtered_probe();
        count_filtered_probe();
        count_key_decode();
        count_key_decode();
        count_value_decode();
        count_weight_decode();
        count_weight_decode();
        count_weight_decode();
        count_memory_key_read();
        count_memory_key_read();
        count_memory_key_read();
        count_memory_key_read();
        count_memory_key_read();
        count_memory_value_read();
        count_memory_value_read();
        count_memory_weight_read();
        for _ in 0..6 {
            count_filtered_prefix_probe();
        }
        assert_eq!(
            RunReads::current().since(earlier),
            RunReads {
                seeks: 1,
                filtered_probes: 4,
                filtered_prefix_probes: 6,
                key_decodes: 2,
                value_decodes: 1,
                weight_decodes: 3,
                memory_key_reads: 5,
                memory_value_reads: 2,
                memory_weight_reads: 1,
                ..RunReads::default()
            }
        );
    }

    #[test]
    fn add_assign_adds_each_count() {
        let mut sum = RunReads {
            seeks: 1,
            filtered_probes: 5,
            filtered_prefix_probes: 9,
            key_decodes: 2,
            value_decodes: 3,
            weight_decodes: 4,
            memory_key_reads: 6,
            memory_value_reads: 7,
            memory_weight_reads: 8,
            ..RunReads::default()
        };
        sum += RunReads {
            seeks: 10,
            filtered_probes: 50,
            filtered_prefix_probes: 90,
            key_decodes: 20,
            value_decodes: 30,
            weight_decodes: 40,
            memory_key_reads: 60,
            memory_value_reads: 70,
            memory_weight_reads: 80,
            ..RunReads::default()
        };
        assert_eq!(
            sum,
            RunReads {
                seeks: 11,
                filtered_probes: 55,
                filtered_prefix_probes: 99,
                key_decodes: 22,
                value_decodes: 33,
                weight_decodes: 44,
                memory_key_reads: 66,
                memory_value_reads: 77,
                memory_weight_reads: 88,
                ..RunReads::default()
            }
        );
    }

    #[test]
    fn counts_stay_on_their_thread() {
        let earlier = RunReads::current();
        std::thread::spawn(count_seek).join().unwrap();
        assert_eq!(RunReads::current().since(earlier), RunReads::default());
    }

    const ONE_SEEK: RunReads = RunReads {
        seeks: 1,
        filtered_probes: 0,
        filtered_prefix_probes: 0,
        key_decodes: 0,
        value_decodes: 0,
        weight_decodes: 0,
        memory_key_reads: 0,
        memory_value_reads: 0,
        memory_weight_reads: 0,
        prefetch_blocks: 0,
        prefetch_waits: 0,
        prefetch_wait_ns: 0,
    };

    /// The reads that `f` makes, in total and for each owner.
    fn reads_by_owner(f: impl FnOnce()) -> (RunReads, [RunReads; Component::ALL.len()]) {
        let earlier_total = RunReads::current();
        let earlier = Component::ALL.map(RunReads::current_for);
        f();
        let later = Component::ALL.map(RunReads::current_for);
        let by_owner = std::array::from_fn(|i| later[i].since(earlier[i]));
        (RunReads::current().since(earlier_total), by_owner)
    }

    #[test]
    fn reads_count_for_the_query_by_default() {
        let (total, [query, base, index, ..]) = reads_by_owner(count_seek);
        assert_eq!(total, ONE_SEEK);
        assert_eq!(query, ONE_SEEK);
        assert_eq!(base, RunReads::default());
        assert_eq!(index, RunReads::default());
    }

    #[test]
    fn a_read_scope_attributes_its_reads() {
        let (total, [query, _, index, ..]) = reads_by_owner(|| {
            with_read_owner(Component::MergedIndex, count_seek);
            count_seek();
        });
        assert_eq!(total.seeks, 2);
        assert_eq!(index, ONE_SEEK);
        assert_eq!(query, ONE_SEEK);
    }

    #[test]
    fn nested_scopes_restore_the_outer_owner() {
        let (_, [query, base, index, ..]) = reads_by_owner(|| {
            with_read_owner(Component::MergedIndex, || {
                with_read_owner(Component::BaseRelation, count_seek);
                assert_eq!(current_read_owner(), Component::MergedIndex);
                count_seek();
            });
        });
        assert_eq!(current_read_owner(), Component::Query);
        assert_eq!(base, ONE_SEEK);
        assert_eq!(index, ONE_SEEK);
        assert_eq!(query, RunReads::default());
    }

    #[test]
    fn a_panic_restores_the_owner() {
        let (_, [query, _, index, ..]) = reads_by_owner(|| {
            let result = std::panic::catch_unwind(|| {
                with_read_owner(Component::MergedIndex, || panic!("inside the scope"))
            });
            assert!(result.is_err());
            count_seek();
        });
        assert_eq!(query, ONE_SEEK);
        assert_eq!(index, RunReads::default());
    }
}
