//! Tests of the cursor read-ahead (`reader/readahead.rs`).
//!
//! Each test reads a cold file through a [`LoggingFileReader`], which records
//! the offset of every block that reaches the device (the cursor's reads and
//! the prefetch's alike), so that "each block reaches the device once" is
//! checked against the device and not against a counter of ours.

use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread::sleep,
    time::Duration,
};

use feldera_storage::file::FileId;
use feldera_storage::{FileCommitter, FileReader, FileRw, StoragePath};
use proptest::prelude::*;
use tempfile::tempdir;

use super::{backend_at, drop_swappable_cache, swappable_cache};
use crate::{
    dynamic::{DowncastTrait, DynData, Erase},
    storage::{
        backend::{BlockLocation, StorageError},
        buffer_cache::FBuf,
        file::{
            Factories, FilterPlan,
            format::BatchMetadata,
            reader::{IntervalEnd, KeyInterval, ReadaheadTargets, Reader},
            writer::{Parameters, Writer1, Writer2},
        },
    },
    trace::cursor::run_reads::RunReads,
    utils::test::init_test_logger,
};

/// Keys of column 0 are `KEY_STEP * row`, so that most intervals fall between keys.
const KEY_STEP: u64 = 10;

/// Each key of column 0 owns this many rows of column 1.
const VALUES_PER_KEY: u64 = 3;

/// Keys in the files these tests write: several data blocks in each column, and
/// a tree of more than one level once the branching factor is capped.
const KEYS: u64 = 6_000;

type OneColumn = Reader<(&'static DynData, &'static DynData, ())>;
type TwoColumn = Reader<(
    &'static DynData,
    &'static DynData,
    (&'static DynData, &'static DynData, ()),
)>;

type TwoColumnCursor<'a> = crate::storage::file::reader::Cursor<
    'a,
    DynData,
    DynData,
    (&'static DynData, &'static DynData, ()),
    (
        &'static DynData,
        &'static DynData,
        (&'static DynData, &'static DynData, ()),
    ),
>;

/// What a [`LoggingFileReader`] saw.
#[derive(Default)]
struct DeviceLog {
    /// The offset of every read, in order.
    offsets: Mutex<Vec<u64>>,
    /// Reads inside `read_block` now.
    in_flight: AtomicUsize,
    /// The most reads inside `read_block` at once.
    peak_in_flight: AtomicUsize,
}

impl DeviceLog {
    fn offsets(&self) -> Vec<u64> {
        self.offsets.lock().unwrap().clone()
    }

    fn distinct_offsets(&self) -> BTreeSet<u64> {
        self.offsets().into_iter().collect()
    }

    /// Asserts that no block reached the device twice.
    fn assert_each_block_once(&self, what: &str) {
        let offsets = self.offsets();
        assert_eq!(
            offsets.len(),
            self.distinct_offsets().len(),
            "{what}: a block reached the device twice: {offsets:?}"
        );
    }
}

/// A [`FileReader`] that logs, and optionally delays, every block read.
#[derive(Debug)]
struct LoggingFileReader {
    inner: Arc<dyn FileReader>,
    log: Arc<DeviceLog>,
    delay: Duration,
}

impl std::fmt::Debug for DeviceLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceLog").finish_non_exhaustive()
    }
}

impl FileRw for LoggingFileReader {
    fn file_id(&self) -> FileId {
        self.inner.file_id()
    }

    fn path(&self) -> &StoragePath {
        self.inner.path()
    }
}

impl FileCommitter for LoggingFileReader {
    fn commit(&self) -> Result<(), StorageError> {
        self.inner.commit()
    }
}

impl FileReader for LoggingFileReader {
    fn mark_for_checkpoint(&self) {
        self.inner.mark_for_checkpoint();
    }

    fn read_block(&self, location: BlockLocation) -> Result<Arc<FBuf>, StorageError> {
        let now = self.log.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.log.peak_in_flight.fetch_max(now, Ordering::SeqCst);
        self.log.offsets.lock().unwrap().push(location.offset);
        sleep(self.delay);
        let block = self.inner.read_block(location);
        self.log.in_flight.fetch_sub(1, Ordering::SeqCst);
        block
    }

    fn get_size(&self) -> Result<u64, StorageError> {
        self.inner.get_size()
    }
}

/// The key of column 0 in row `row`.
fn key0(row: u64) -> u64 {
    row * KEY_STEP
}

/// A file of [`KEYS`] keys, written once and opened cold as often as a test
/// likes, each time with a fresh buffer cache and a fresh [`DeviceLog`].
struct TestFile {
    dir: tempfile::TempDir,
    path: StoragePath,
    two_columns: bool,
    factories0: Factories<DynData, DynData>,
    factories1: Factories<DynData, DynData>,
}

impl TestFile {
    fn new(two_columns: bool) -> Self {
        let factories0 = Factories::<DynData, DynData>::new::<u64, ()>();
        let factories1 = Factories::<DynData, DynData>::new::<u64, i64>();
        let dir = tempdir().unwrap();
        let backend = backend_at(&dir.path().to_string_lossy());
        // A small branching factor makes the index more than one level deep.
        let parameters = Parameters::default()
            .with_compression(None)
            .with_max_branch(6);
        let (tmp_path, _handle_to_keep_the_file): (StoragePath, Box<dyn std::any::Any>) =
            if two_columns {
                let mut writer = Writer2::new(
                    &factories0,
                    &factories1,
                    swappable_cache,
                    &*backend,
                    parameters,
                    FilterPlan::<DynData>::decide_filter(None, KEYS as usize),
                )
                .unwrap();
                for row in 0..KEYS {
                    for value in 0..VALUES_PER_KEY {
                        writer.write1((&(row * 100 + value), &1i64)).unwrap();
                    }
                    writer.write0((&key0(row), &())).unwrap();
                }
                let tmp = writer.path().clone();
                (
                    tmp,
                    Box::new(writer.into_reader(BatchMetadata::default()).unwrap()),
                )
            } else {
                let mut writer = Writer1::new(
                    &factories0,
                    swappable_cache,
                    &*backend,
                    parameters,
                    FilterPlan::<DynData>::decide_filter(None, KEYS as usize),
                )
                .unwrap();
                for row in 0..KEYS {
                    writer.write0((&key0(row), &())).unwrap();
                }
                let tmp = writer.path().clone();
                (
                    tmp,
                    Box::new(writer.close(BatchMetadata::default()).unwrap()),
                )
            };
        let path = StoragePath::from("readahead.feldera".to_string());
        let content = backend.read(&tmp_path).unwrap();
        backend.write(&path, (*content).clone()).unwrap();
        Self {
            dir,
            path,
            two_columns,
            factories0,
            factories1,
        }
    }

    /// Opens the file with an empty cache, reading through a logging reader
    /// that delays each block by `delay`.
    fn open(&self, delay: Duration) -> (OpenFile, Arc<DeviceLog>) {
        drop_swappable_cache();
        let backend = backend_at(&self.dir.path().to_string_lossy());
        let log = Arc::new(DeviceLog::default());
        let file = Arc::new(LoggingFileReader {
            inner: backend.open(&self.path).unwrap(),
            log: log.clone(),
            delay,
        });
        let any0 = self.factories0.any_factories();
        let any1 = self.factories1.any_factories();
        let open = if self.two_columns {
            OpenFile::Two(Reader::new(&[&any0, &any1], swappable_cache, file).unwrap())
        } else {
            OpenFile::One(Reader::new(&[&any0], swappable_cache, file).unwrap())
        };
        // Opening reads the trailer and the column roots, which no test
        // counts; the delay applies from here on.
        log.offsets.lock().unwrap().clear();
        log.peak_in_flight.store(0, Ordering::SeqCst);
        (open, log)
    }
}

enum OpenFile {
    One(OneColumn),
    Two(TwoColumn),
}

/// A target interval of column 0, as keys.
#[derive(Clone, Copy, Debug)]
enum End {
    Exact,
    Inclusive(u64),
    Exclusive(u64),
    Unbounded,
}

#[derive(Clone, Copy, Debug)]
struct Interval {
    start: u64,
    end: End,
}

impl Interval {
    fn exact(key: u64) -> Self {
        Self {
            start: key,
            end: End::Exact,
        }
    }

    fn range(start: u64, end: u64) -> Self {
        Self {
            start,
            end: End::Exclusive(end),
        }
    }

    fn contains(&self, key: u64) -> bool {
        key >= self.start
            && match self.end {
                End::Exact => key == self.start,
                End::Inclusive(end) => key <= end,
                End::Exclusive(end) => key < end,
                End::Unbounded => true,
            }
    }

    fn target(&self) -> KeyInterval<DynData> {
        let key = |key: u64| Box::new(key).erase_box();
        KeyInterval {
            start: key(self.start),
            end: match self.end {
                End::Exact => IntervalEnd::Exact,
                End::Inclusive(end) => IntervalEnd::Inclusive(key(end)),
                End::Exclusive(end) => IntervalEnd::Exclusive(key(end)),
                End::Unbounded => IntervalEnd::Unbounded,
            },
        }
    }
}

fn targets_of(intervals: &[Interval]) -> Arc<ReadaheadTargets<DynData>> {
    Arc::new(ReadaheadTargets::new(
        intervals.iter().map(Interval::target).collect(),
    ))
}

/// What a scan saw, and what it cost.
#[derive(Debug, Default, PartialEq, Eq)]
struct Scan {
    /// Every key of column 0 in an interval, with its values (for two columns).
    rows: Vec<(u64, Vec<u64>)>,
}

/// What the read-ahead did during a scan.
struct ReadaheadCounts {
    prefetch_blocks: u64,
    /// The most blocks outstanding in a column, after any cursor move.
    peak_outstanding: [usize; 2],
}

/// Visits every key in `intervals`, in order, reading the values of each in a
/// two-column file; with a read-ahead for `intervals` of window `window`, or
/// without one if `window` is zero.
fn scan(file: &OpenFile, intervals: &[Interval], window: usize) -> (Scan, ReadaheadCounts) {
    let before = RunReads::current();
    let targets = targets_of(intervals);
    let mut scan = Scan::default();
    let mut peak = [0, 0];

    macro_rules! walk {
        ($reader:expr, $readahead:expr, $values:expr) => {{
            let mut cursor = unsafe { $reader.rows().first().unwrap() };
            if window > 0 {
                cursor.set_readahead($readahead);
            }
            for interval in intervals {
                unsafe {
                    cursor
                        .advance_to_value_or_larger(interval.start.erase())
                        .unwrap()
                };
                while cursor.has_value() {
                    let key = *cursor.key().unwrap().downcast_checked::<u64>();
                    if !interval.contains(key) {
                        break;
                    }
                    let values: Vec<u64> = $values(&cursor);
                    scan.rows.push((key, values));
                    let outstanding = cursor.readahead_outstanding();
                    peak = [peak[0].max(outstanding[0]), peak[1].max(outstanding[1])];
                    unsafe { cursor.move_next().unwrap() };
                    let outstanding = cursor.readahead_outstanding();
                    peak = [peak[0].max(outstanding[0]), peak[1].max(outstanding[1])];
                }
            }
        }};
    }

    match file {
        OpenFile::One(reader) => {
            walk!(reader, reader.readahead(&targets, None, window), |_: &_| {
                Vec::new()
            })
        }
        OpenFile::Two(reader) => walk!(
            reader,
            reader.readahead_two_columns(&targets, None, window),
            values_of
        ),
    }

    let after = RunReads::current().since(before);
    (
        scan,
        ReadaheadCounts {
            prefetch_blocks: after.prefetch_blocks,
            peak_outstanding: peak,
        },
    )
}

/// The keys of column 1 that the row group under `cursor`'s key holds.
fn values_of(cursor: &TwoColumnCursor<'_>) -> Vec<u64> {
    let mut values = unsafe { cursor.next_column().unwrap().first().unwrap() };
    let mut out = Vec::new();
    while values.has_value() {
        out.push(*values.key().unwrap().downcast_checked::<u64>());
        unsafe { values.move_next().unwrap() };
    }
    out
}

/// The rows that a scan of `intervals` must find.
fn expected_rows(intervals: &[Interval], two_columns: bool) -> Vec<(u64, Vec<u64>)> {
    let mut rows = Vec::new();
    for interval in intervals {
        for row in 0..KEYS {
            if interval.contains(key0(row)) {
                let values = if two_columns {
                    (0..VALUES_PER_KEY).map(|value| row * 100 + value).collect()
                } else {
                    Vec::new()
                };
                rows.push((key0(row), values));
            }
        }
    }
    rows
}

/// Scans `intervals` of a cold file without and with a read-ahead, and checks
/// the whole contract: the same rows, no block read twice, the same blocks read
/// and at most `window` outstanding per column. Returns the read-ahead's counts.
fn check(file: &TestFile, intervals: &[Interval], window: usize) -> ReadaheadCounts {
    let what = format!("{intervals:?}, window {window}");

    let (plain_file, plain_log) = file.open(Duration::ZERO);
    let (plain, _) = scan(&plain_file, intervals, 0);
    assert_eq!(
        plain.rows,
        expected_rows(intervals, file.two_columns),
        "{what}"
    );
    plain_log.assert_each_block_once(&format!("plain scan of {what}"));
    drop(plain_file);

    let (ahead_file, ahead_log) = file.open(Duration::ZERO);
    let (ahead, counts) = scan(&ahead_file, intervals, window);
    drop(ahead_file);

    assert_eq!(
        ahead, plain,
        "{what}: the read-ahead changed what the scan saw"
    );
    ahead_log.assert_each_block_once(&format!("read-ahead scan of {what}"));
    assert_eq!(
        ahead_log.distinct_offsets(),
        plain_log.distinct_offsets(),
        "{what}: the read-ahead read other blocks than the scan needs"
    );
    assert!(
        counts.peak_outstanding.iter().all(|&n| n <= window),
        "{what}: {:?} blocks outstanding with window {window}",
        counts.peak_outstanding
    );
    counts
}

#[test]
fn a_scan_with_read_ahead_reads_each_block_once_in_both_file_shapes() {
    init_test_logger();
    for two_columns in [false, true] {
        let file = TestFile::new(two_columns);
        let last = key0(KEYS - 1);
        for window in [1, 2, 8] {
            // The cases that the interval walk must get right.
            let cases: Vec<Vec<Interval>> = vec![
                // Empty: it starts and ends at the same key.
                vec![Interval::range(key0(100), key0(100))],
                // One past the last key.
                vec![Interval::range(last + 1, last + 100)],
                vec![Interval::exact(last + 1)],
                // A single key, present and absent.
                vec![Interval::exact(key0(2_500))],
                vec![Interval::exact(key0(2_500) + 1)],
                // The last key.
                vec![Interval::exact(last)],
                // Many data blocks of each column.
                vec![Interval::range(key0(300), key0(5_000))],
                // Adjacent intervals, and one that follows the other by a key.
                vec![
                    Interval::range(key0(10), key0(900)),
                    Interval::range(key0(900), key0(1_800)),
                    Interval::range(key0(1_801), key0(2_000)),
                ],
                // Exact keys spread over the file.
                (0..40)
                    .map(|i| Interval::exact(key0(i * 149 + 3)))
                    .collect(),
                // The whole file.
                vec![Interval {
                    start: 0,
                    end: End::Unbounded,
                }],
                vec![Interval {
                    start: 0,
                    end: End::Inclusive(last),
                }],
            ];
            for intervals in cases {
                check(&file, &intervals, window);
            }
        }
    }
}

#[test]
fn an_interval_spanning_many_blocks_is_prefetched_in_windows() {
    init_test_logger();
    let file = TestFile::new(true);
    let intervals = [Interval::range(key0(300), key0(5_000))];
    let (open, log) = file.open(Duration::ZERO);
    let (_scan, counts) = scan(&open, &intervals, 2);
    assert!(
        counts.prefetch_blocks > 10,
        "an interval over many blocks should prefetch many: {}",
        counts.prefetch_blocks
    );
    assert!(counts.prefetch_blocks as usize <= log.offsets().len());
}

/// Keys the slow-device test scans.
const SLOW_KEYS: u64 = 120;

#[test]
fn a_cursor_waits_for_a_prefetch_in_progress_instead_of_reading_again() {
    init_test_logger();
    let file = TestFile::new(false);
    drop_swappable_cache();
    let backend = backend_at(&file.dir.path().to_string_lossy());
    let log = Arc::new(DeviceLog::default());
    let any0 = file.factories0.any_factories();
    let slow = Arc::new(LoggingFileReader {
        inner: backend.open(&file.path).unwrap(),
        log: log.clone(),
        delay: Duration::from_millis(20),
    });
    let reader: OneColumn = Reader::new(&[&any0], swappable_cache, slow).unwrap();
    log.offsets.lock().unwrap().clear();

    let before = RunReads::current();
    let intervals = [Interval::range(0, key0(SLOW_KEYS))];
    let targets = targets_of(&intervals);
    let mut cursor = unsafe { reader.rows().first().unwrap() };
    cursor.set_readahead(reader.readahead(&targets, None, 1));
    // Let the prefetch of the next block start its slow read, so that the
    // cursor, which reaches that block at once, finds it being read.
    sleep(Duration::from_millis(5));
    let mut seen = 0;
    while cursor.has_value() && cursor.key().unwrap().downcast_checked::<u64>() < &key0(SLOW_KEYS) {
        seen += 1;
        unsafe { cursor.move_next().unwrap() };
    }
    drop(cursor);
    let counts = RunReads::current().since(before);

    assert_eq!(seen, SLOW_KEYS);
    log.assert_each_block_once("a slow device");
    assert!(
        counts.prefetch_waits > 0,
        "a scan faster than a 20 ms device must have waited for a prefetch"
    );
}

/// A sorted list of disjoint intervals, from random cut points.
fn intervals_from(cuts: Vec<u64>, shapes: Vec<u8>) -> Vec<Interval> {
    let mut cuts: Vec<u64> = cuts.into_iter().map(|cut| cut % (KEYS + 50)).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut intervals = Vec::new();
    let mut shapes = shapes.into_iter().cycle();
    let mut cuts = cuts.into_iter().peekable();
    while let Some(start) = cuts.next() {
        let start_key = key0(start) + (shapes.next().unwrap_or(0) % 2) as u64;
        let Some(&next) = cuts.peek() else {
            intervals.push(Interval::exact(start_key));
            break;
        };
        match shapes.next().unwrap_or(0) % 3 {
            0 => intervals.push(Interval::exact(start_key)),
            1 => intervals.push(Interval::range(start_key, key0(next))),
            _ => intervals.push(Interval {
                start: start_key,
                end: End::Inclusive(key0(next) - 1),
            }),
        }
    }
    intervals.retain(|interval| match interval.end {
        End::Exclusive(end) => end > interval.start,
        _ => true,
    });
    // Exact keys that a previous interval's end covers would overlap it.
    let mut disjoint: Vec<Interval> = Vec::new();
    for interval in intervals {
        let overlaps = disjoint.last().is_some_and(|last| match last.end {
            End::Exact => last.start >= interval.start,
            End::Inclusive(end) => end >= interval.start,
            End::Exclusive(end) => end > interval.start,
            End::Unbounded => true,
        });
        if !overlaps {
            disjoint.push(interval);
        }
    }
    disjoint
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// Random intervals and windows, over a file of each shape: the scan sees
    /// what it sees without a read-ahead, and no block reaches the device twice.
    #[test]
    fn random_intervals_and_windows_match_a_plain_scan(
        cuts in prop::collection::vec(0..u64::MAX, 1..12),
        shapes in prop::collection::vec(any::<u8>(), 1..8),
        window in 1usize..5,
        two_columns in any::<bool>(),
    ) {
        thread_local! {
            static FILES: [TestFile; 2] = [TestFile::new(false), TestFile::new(true)];
        }
        let intervals = intervals_from(cuts, shapes);
        FILES.with(|files| {
            check(&files[two_columns as usize], &intervals, window);
        });
    }
}
