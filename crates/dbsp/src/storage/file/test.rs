use std::{
    io::Cursor,
    marker::PhantomData,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use crate::{
    DBWeight, Runtime,
    circuit::{CircuitConfig, CircuitStorageConfig},
    dynamic::{DataTrait, DowncastTrait, DynWeight, Factory, LeanVec, Vector, WithFactory},
    storage::{
        attribution::Component,
        backend::{BlockLocation, StorageBackend},
        buffer_cache::BufferCache,
        file::{
            BatchKeyFilter, PARTITION_BYTES, TouchedWindowCount,
            format::{
                BLOOM_FILTER_BLOCK_MAGIC, BatchMetadata, Compression, DATA_BLOCK_MAGIC,
                ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC, FRONT_CODED_DATA_BLOCK_MAGIC, FileTrailer,
                INCOMPATIBLE_FEATURE_ELIDED_VALUE_HEADERS, INCOMPATIBLE_FEATURE_FRONT_CODED_KEYS,
                INCOMPATIBLE_FEATURE_MODULAR_FILTERS, INCOMPATIBLE_FEATURE_PARTITIONED_FILTERS,
                MODULAR_BLOOM_FILTER_BLOCK_MAGIC, PARTITIONED_BLOOM_FILTER_BLOCK_MAGIC,
                ROARING_BITMAP_FILTER_BLOCK_MAGIC,
            },
            reader::{BulkRows, FilteredKeys, Reader},
        },
    },
    trace::{
        BatchReaderFactories, BlockExpansions, Builder, VecIndexedWSetFactories, VecWSetFactories,
        filter::BatchFilters,
        ord::vec::{indexed_wset_batch::VecIndexedWSetBuilder, wset_batch::VecWSetBuilder},
        with_read_owner,
    },
    utils::{Tup1, test::init_test_logger},
};

use super::{
    Factories, FilterPlan,
    reader::{ColumnSpec, RowGroup},
    writer::{Parameters, Writer1, Writer2},
};

use crate::storage::attribution::{CacheFill, with_cache_fill};
use crate::storage::buffer_cache::CacheAccess;
use crate::storage::file::FilterKind;
use crate::storage::{backend::StorageError, buffer_cache::FBuf};
use crate::{
    DBData,
    dynamic::{DynData, Erase},
};
use binrw::BinRead;
use feldera_storage::file::FileId;
use feldera_storage::{FileCommitter, FileReader, FileRw, StoragePath};
use feldera_types::config::{FilterResidency, StorageConfig, StorageOptions};
use proptest::prelude::*;
use rand::{Rng, seq::SliceRandom, thread_rng};
use tempfile::tempdir;

mod readahead;

feldera_macros::declare_tuple! {
    Tup65<
        T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10, T11, T12, T13, T14, T15, T16, T17, T18,
        T19, T20, T21, T22, T23, T24, T25, T26, T27, T28, T29, T30, T31, T32, T33, T34, T35,
        T36, T37, T38, T39, T40, T41, T42, T43, T44, T45, T46, T47, T48, T49, T50, T51, T52,
        T53, T54, T55, T56, T57, T58, T59, T60, T61, T62, T63, T64
    >
}

type OptString = Option<String>;
type Tup65OptString = Tup65<
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
    OptString,
>;

// Map bits to fields in MSB->LSB order so row indices remain lexicographically sorted.
fn bit_set(bits: u128, idx: usize) -> bool {
    debug_assert!(idx < 65);
    ((bits >> (64 - idx)) & 1) != 0
}

fn opt_str(bit: bool) -> Option<String> {
    if bit { Some("abc".to_string()) } else { None }
}

fn tup65_from_bits(bits: u128) -> Tup65OptString {
    Tup65(
        opt_str(bit_set(bits, 0)),
        opt_str(bit_set(bits, 1)),
        opt_str(bit_set(bits, 2)),
        opt_str(bit_set(bits, 3)),
        opt_str(bit_set(bits, 4)),
        opt_str(bit_set(bits, 5)),
        opt_str(bit_set(bits, 6)),
        opt_str(bit_set(bits, 7)),
        opt_str(bit_set(bits, 8)),
        opt_str(bit_set(bits, 9)),
        opt_str(bit_set(bits, 10)),
        opt_str(bit_set(bits, 11)),
        opt_str(bit_set(bits, 12)),
        opt_str(bit_set(bits, 13)),
        opt_str(bit_set(bits, 14)),
        opt_str(bit_set(bits, 15)),
        opt_str(bit_set(bits, 16)),
        opt_str(bit_set(bits, 17)),
        opt_str(bit_set(bits, 18)),
        opt_str(bit_set(bits, 19)),
        opt_str(bit_set(bits, 20)),
        opt_str(bit_set(bits, 21)),
        opt_str(bit_set(bits, 22)),
        opt_str(bit_set(bits, 23)),
        opt_str(bit_set(bits, 24)),
        opt_str(bit_set(bits, 25)),
        opt_str(bit_set(bits, 26)),
        opt_str(bit_set(bits, 27)),
        opt_str(bit_set(bits, 28)),
        opt_str(bit_set(bits, 29)),
        opt_str(bit_set(bits, 30)),
        opt_str(bit_set(bits, 31)),
        opt_str(bit_set(bits, 32)),
        opt_str(bit_set(bits, 33)),
        opt_str(bit_set(bits, 34)),
        opt_str(bit_set(bits, 35)),
        opt_str(bit_set(bits, 36)),
        opt_str(bit_set(bits, 37)),
        opt_str(bit_set(bits, 38)),
        opt_str(bit_set(bits, 39)),
        opt_str(bit_set(bits, 40)),
        opt_str(bit_set(bits, 41)),
        opt_str(bit_set(bits, 42)),
        opt_str(bit_set(bits, 43)),
        opt_str(bit_set(bits, 44)),
        opt_str(bit_set(bits, 45)),
        opt_str(bit_set(bits, 46)),
        opt_str(bit_set(bits, 47)),
        opt_str(bit_set(bits, 48)),
        opt_str(bit_set(bits, 49)),
        opt_str(bit_set(bits, 50)),
        opt_str(bit_set(bits, 51)),
        opt_str(bit_set(bits, 52)),
        opt_str(bit_set(bits, 53)),
        opt_str(bit_set(bits, 54)),
        opt_str(bit_set(bits, 55)),
        opt_str(bit_set(bits, 56)),
        opt_str(bit_set(bits, 57)),
        opt_str(bit_set(bits, 58)),
        opt_str(bit_set(bits, 59)),
        opt_str(bit_set(bits, 60)),
        opt_str(bit_set(bits, 61)),
        opt_str(bit_set(bits, 62)),
        opt_str(bit_set(bits, 63)),
        opt_str(bit_set(bits, 64)),
    )
}

fn test_buffer_cache() -> Option<Arc<BufferCache>> {
    thread_local! {
        static BUFFER_CACHE: Arc<BufferCache> = Arc::new(BufferCache::new(1024 * 1024));
    }
    Some(BUFFER_CACHE.with(|cache| cache.clone()))
}

fn with_roaring_enabled<F>(f: F)
where
    F: FnOnce() + Clone + Send + 'static,
{
    let mut config = CircuitConfig::default();
    config.dev_tweaks.enable_roaring = Some(true);
    let (handle, ()) = Runtime::init_circuit(config, move |_| {
        f();
        Ok(())
    })
    .unwrap();
    handle.kill().unwrap();
}

/// Runs `f` inside a circuit configured with `rate`, which is what both the
/// writer and the filter loader consult.
///
/// The rate goes through the storage options rather than the deprecated dev
/// tweak, so the tests drive the same path production does. The circuit's own
/// storage is unused: `f` reaches its batch files through its own backend.
/// Runs `f` in a runtime with Bloom filter rate `rate` and memory-resident
/// filters, the form the modular-filter tests examine.
fn with_false_positive_rate<F>(rate: f64, f: F)
where
    F: FnOnce() + Clone + Send + 'static,
{
    with_filter_options(rate, FilterResidency::Memory, f)
}

/// Runs `f` in a runtime with Bloom filter rate `rate` and filter residency
/// `residency`.
fn with_filter_options<F>(rate: f64, residency: FilterResidency, f: F)
where
    F: FnOnce() + Clone + Send + 'static,
{
    let tempdir = tempdir().unwrap();
    let config = CircuitConfig::default().with_storage(Some(
        CircuitStorageConfig::for_config(
            StorageConfig {
                path: tempdir.path().to_string_lossy().into_owned(),
                cache: Default::default(),
            },
            StorageOptions {
                bloom_false_positive_rate: Some(rate),
                filter_residency: residency,
                ..StorageOptions::default()
            },
        )
        .unwrap(),
    ));
    let (handle, ()) = Runtime::init_circuit(config, move |_| {
        f();
        Ok(())
    })
    .unwrap();
    handle.kill().unwrap();
}

fn for_each_compression_type<F>(parameters: Parameters, f: F)
where
    F: Fn(Parameters),
{
    for compression in [
        None,
        Some(Compression::Snappy),
        Some(Compression::Lz4),
        Some(Compression::Zstd),
    ] {
        print!("\n# testing with compression={compression:?}\n\n");
        f(parameters.clone().with_compression(compression));
    }
}

trait TwoColumns {
    type K0: DBData;
    type A0: DBData;
    type K1: DBData;
    type A1: DBWeight;

    fn n0() -> usize;
    fn key0(row0: usize) -> Self::K0;
    fn near0(row0: usize) -> (Self::K0, Self::K0);
    fn aux0(row0: usize) -> Self::A0;

    fn n1(row0: usize) -> usize;
    fn key1(row0: usize, row1: usize) -> Self::K1;
    fn near1(row0: usize, row1: usize) -> (Self::K1, Self::K1);
    fn aux1(row0: usize, row1: usize) -> Self::A1;
}

struct Column0<T> {
    row: usize,
    _phantom: PhantomData<T>,
}

impl<T> Column0<T> {
    pub fn new() -> Self {
        Self {
            row: 0,
            _phantom: PhantomData,
        }
    }
}

impl<T> Iterator for Column0<T>
where
    T: TwoColumns,
{
    type Item = (T::K0, T::A0);

    fn next(&mut self) -> Option<Self::Item> {
        if self.row >= T::n0() {
            None
        } else {
            let retval = Some((T::key0(self.row), T::aux0(self.row)));
            self.row += 1;
            retval
        }
    }
}

struct Column1<T> {
    row0: usize,
    row1: usize,
    _phantom: PhantomData<T>,
}

impl<T> Column1<T>
where
    T: TwoColumns,
{
    fn new() -> Self {
        Self {
            row0: 0,
            row1: 0,
            _phantom: PhantomData,
        }
    }
}

impl<T> Iterator for Column1<T>
where
    T: TwoColumns,
{
    type Item = (T::K1, T::A1);

    fn next(&mut self) -> Option<Self::Item> {
        if self.row0 >= T::n0() {
            None
        } else {
            let retval = Some((T::key1(self.row0, self.row1), T::aux1(self.row0, self.row1)));
            self.row1 += 1;
            if self.row1 >= T::n1(self.row0) {
                self.row0 += 1;
                self.row1 = 0;
            }
            retval
        }
    }
}

fn test_find<K, A, N, T>(
    row_group: &RowGroup<DynData, DynData, N, T>,
    before: &K,
    key: &K,
    after: &K,
    mut aux: A,
) where
    K: DBData,
    A: DBData,
    T: ColumnSpec,
{
    let mut tmp_key = K::default();
    let mut tmp_aux = A::default();
    let (tmp_key, tmp_aux): (&mut DynData, &mut DynData) =
        (tmp_key.erase_mut(), tmp_aux.erase_mut());

    let mut key = key.clone();
    //let (key, aux): (&mut DynData, &mut DynData) = (key.erase_mut(),
    // aux.erase_mut());

    let mut cursor = unsafe { row_group.first().unwrap() };
    unsafe { cursor.advance_to_value_or_larger(key.erase()) }.unwrap();
    assert_eq!(
        unsafe { cursor.item((tmp_key, tmp_aux)) },
        Some((key.erase_mut(), aux.erase_mut()))
    );
    assert_eq!(cursor.key(), Some(key.erase()));

    let mut cursor = unsafe { row_group.first().unwrap() };
    unsafe { cursor.advance_to_value_or_larger(before.erase()) }.unwrap();
    assert_eq!(
        unsafe { cursor.item((tmp_key, tmp_aux)) },
        Some((key.erase_mut(), aux.erase_mut()))
    );
    assert_eq!(cursor.key(), Some(key.erase()));

    let mut cursor = unsafe { row_group.first().unwrap() };
    unsafe { cursor.seek_forward_until(|k| k >= key.erase()) }.unwrap();
    assert_eq!(
        unsafe { cursor.item((tmp_key, tmp_aux)) },
        Some((key.erase_mut(), aux.erase_mut()))
    );
    assert_eq!(cursor.key(), Some(key.erase()));

    let mut cursor = unsafe { row_group.first().unwrap() };
    unsafe { cursor.seek_forward_until(|k| k >= before.erase()) }.unwrap();
    assert_eq!(
        unsafe { cursor.item((tmp_key, tmp_aux)) },
        Some((key.erase_mut(), aux.erase_mut()))
    );
    assert_eq!(cursor.key(), Some(key.erase()));

    let mut cursor = unsafe { row_group.last().unwrap() };
    unsafe { cursor.rewind_to_value_or_smaller(key.erase()) }.unwrap();
    assert_eq!(
        unsafe { cursor.item((tmp_key, tmp_aux)) },
        Some((key.erase_mut(), aux.erase_mut()))
    );
    assert_eq!(cursor.key(), Some(key.erase()));

    let mut cursor = unsafe { row_group.last().unwrap() };
    unsafe { cursor.rewind_to_value_or_smaller(after.erase()) }.unwrap();
    assert_eq!(
        unsafe { cursor.item((tmp_key, tmp_aux)) },
        Some((key.erase_mut(), aux.erase_mut()))
    );
    assert_eq!(cursor.key(), Some(key.erase()));

    let mut cursor = unsafe { row_group.last().unwrap() };
    unsafe { cursor.seek_backward_until(|k| k <= key.erase()) }.unwrap();
    assert_eq!(
        unsafe { cursor.item((tmp_key, tmp_aux)) },
        Some((key.erase_mut(), aux.erase_mut()))
    );
    assert_eq!(cursor.key(), Some(key.erase()));

    let mut cursor = unsafe { row_group.last().unwrap() };
    unsafe { cursor.seek_backward_until(|k| k <= after.erase()) }.unwrap();
    assert_eq!(
        unsafe { cursor.item((tmp_key, tmp_aux)) },
        Some((key.erase_mut(), aux.erase_mut()))
    );
    assert_eq!(cursor.key(), Some(key.erase()));
}

/// Seeks one cursor again and again, rather than starting each seek from a
/// fresh cursor as [`test_find`] does.
///
/// A cursor that has already moved resumes its search from the path it holds:
/// it compares the row it is on, then the last row of its data block, and
/// only then climbs out through its index blocks and descends again.  A seek
/// from row 0 reaches those comparisons in one order and with one path; a
/// sequence of seeks walks a cursor whose path is partly consumed, which is
/// how a merge uses one.  The targets below are spaced so that consecutive
/// seeks land in the same data block, in the next one, and several blocks
/// further on.
///
/// A target the cursor has already passed must leave it where it is.  That is
/// the promise every one of these four makes, and the comparison against the
/// current row is what keeps it.
fn test_repeated_seeks<K, A, N, T>(
    rows: &RowGroup<DynData, DynData, N, T>,
    offset: u64,
    n: usize,
    expected: impl Fn(usize) -> (K, K, K, A),
) where
    K: DBData,
    A: DBData,
    T: ColumnSpec,
{
    if n == 0 {
        return;
    }
    let mut tmp_key = K::default();
    let mut tmp_aux = A::default();
    let (tmp_key, tmp_aux): (&mut DynData, &mut DynData) =
        (tmp_key.erase_mut(), tmp_aux.erase_mut());

    let targets: Vec<usize> = [
        0, 1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987,
    ]
    .into_iter()
    .filter(|&row| row < n)
    .chain([n - 1])
    .collect();

    // Forward, by key and by predicate, each on a cursor of its own.
    for by_predicate in [false, true] {
        let mut cursor = unsafe { rows.first().unwrap() };
        let mut landed = 0;
        for &row in &targets {
            let (_before, mut key, _after, mut aux) = expected(row);
            if by_predicate {
                let target = key.clone();
                unsafe { cursor.seek_forward_until(|k| k >= target.erase()) }.unwrap();
            } else {
                unsafe { cursor.advance_to_value_or_larger(key.erase()) }.unwrap();
            }
            assert_eq!(cursor.absolute_position(), offset + row as u64);
            assert_eq!(
                unsafe { cursor.item((tmp_key, tmp_aux)) },
                Some((key.erase_mut(), aux.erase_mut()))
            );
            assert_eq!(cursor.key(), Some(key.erase()));

            // Seeking back to where it came from leaves it here.
            let (_before, mut behind, _after, _aux) = expected(landed);
            if by_predicate {
                let target = behind.clone();
                unsafe { cursor.seek_forward_until(|k| k >= target.erase()) }.unwrap();
            } else {
                unsafe { cursor.advance_to_value_or_larger(behind.erase_mut()) }.unwrap();
            }
            assert_eq!(cursor.absolute_position(), offset + row as u64);
            assert_eq!(cursor.key(), Some(key.erase()));
            landed = row;
        }
    }

    // Backward, the same way.
    for by_predicate in [false, true] {
        let mut cursor = unsafe { rows.last().unwrap() };
        let mut landed = n - 1;
        for &row in targets.iter().rev() {
            let (_before, mut key, _after, mut aux) = expected(row);
            if by_predicate {
                let target = key.clone();
                unsafe { cursor.seek_backward_until(|k| k <= target.erase()) }.unwrap();
            } else {
                unsafe { cursor.rewind_to_value_or_smaller(key.erase()) }.unwrap();
            }
            assert_eq!(cursor.absolute_position(), offset + row as u64);
            assert_eq!(
                unsafe { cursor.item((tmp_key, tmp_aux)) },
                Some((key.erase_mut(), aux.erase_mut()))
            );
            assert_eq!(cursor.key(), Some(key.erase()));

            // And a target ahead of it leaves it here.
            let (_before, mut ahead, _after, _aux) = expected(landed);
            if by_predicate {
                let target = ahead.clone();
                unsafe { cursor.seek_backward_until(|k| k <= target.erase()) }.unwrap();
            } else {
                unsafe { cursor.rewind_to_value_or_smaller(ahead.erase_mut()) }.unwrap();
            }
            assert_eq!(cursor.absolute_position(), offset + row as u64);
            assert_eq!(cursor.key(), Some(key.erase()));
            landed = row;
        }
    }
}

fn test_out_of_range<K, A, N, T>(
    row_group: &RowGroup<DynData, DynData, N, T>,
    before: &K,
    after: &K,
) where
    K: DBData,
    A: DBData,
    T: ColumnSpec,
{
    let mut tmp_key = K::default();
    let mut tmp_aux = A::default();
    let (tmp_key, tmp_aux): (&mut DynData, &mut DynData) =
        (tmp_key.erase_mut(), tmp_aux.erase_mut());

    let mut cursor = unsafe { row_group.first().unwrap() };
    unsafe { cursor.advance_to_value_or_larger(after.erase()) }.unwrap();
    assert_eq!(unsafe { cursor.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(cursor.key(), None);

    unsafe { cursor.move_first() }.unwrap();
    unsafe { cursor.seek_forward_until(|k| k >= after.erase()) }.unwrap();
    assert_eq!(unsafe { cursor.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(cursor.key(), None);

    let mut cursor = unsafe { row_group.last().unwrap() };
    unsafe { cursor.rewind_to_value_or_smaller(before.erase()) }.unwrap();
    assert_eq!(unsafe { cursor.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(cursor.key(), None);

    unsafe { cursor.move_last() }.unwrap();
    unsafe { cursor.seek_backward_until(|k| k <= before.erase()) }.unwrap();
    assert_eq!(unsafe { cursor.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(cursor.key(), None);
}

#[allow(clippy::len_zero)]
fn test_cursor_helper<K, A, N, T>(
    rows: &RowGroup<DynData, DynData, N, T>,
    offset: u64,
    n: usize,
    expected: impl Fn(usize) -> (K, K, K, A),
) where
    K: DBData,
    A: DBData,
    T: ColumnSpec,
{
    let mut tmp_key = K::default();
    let mut tmp_aux = A::default();
    let (tmp_key, tmp_aux): (&mut DynData, &mut DynData) =
        (tmp_key.erase_mut(), tmp_aux.erase_mut());

    assert_eq!(rows.len(), n as u64);

    assert_eq!(rows.len() == 0, rows.is_empty());
    assert_eq!(unsafe { rows.before() }.len(), n as u64);
    assert_eq!(
        unsafe { rows.after() }.len() == 0,
        unsafe { rows.after() }.is_empty()
    );

    if n > 0 {
        let first = unsafe { rows.first().unwrap() };
        let (_before, mut key, _after, mut aux) = expected(0);
        assert_eq!(
            unsafe { first.item((tmp_key, tmp_aux)) },
            Some((key.erase_mut(), aux.erase_mut()))
        );
        assert_eq!(first.key(), Some(key.erase()));

        let last = unsafe { rows.last().unwrap() };
        let (_before, mut key, _after, mut aux) = expected(n - 1);
        assert_eq!(
            unsafe { last.item((tmp_key, tmp_aux)) },
            Some((key.erase_mut(), aux.erase_mut()))
        );
        assert_eq!(last.key(), Some(key.erase()));
    }

    let mut forward = unsafe { rows.before() };
    assert_eq!(unsafe { forward.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(forward.key(), None);
    unsafe { forward.move_prev() }.unwrap();
    assert_eq!(unsafe { forward.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(forward.key(), None);
    unsafe { forward.move_next() }.unwrap();
    for row in 0..n {
        let (_before, mut key, _after, mut aux) = expected(row);
        assert_eq!(
            unsafe { forward.item((tmp_key, tmp_aux)) },
            Some((key.erase_mut(), aux.erase_mut()))
        );
        assert_eq!(forward.key(), Some(key.erase()));
        unsafe { forward.move_next() }.unwrap();
    }
    assert_eq!(unsafe { forward.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(forward.key(), None);
    unsafe { forward.move_next() }.unwrap();
    assert_eq!(unsafe { forward.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(forward.key(), None);

    let mut backward = unsafe { rows.after() };
    assert_eq!(unsafe { backward.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(backward.key(), None);
    unsafe { backward.move_next() }.unwrap();
    assert_eq!(unsafe { backward.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(backward.key(), None);
    unsafe { backward.move_prev() }.unwrap();
    for row in (0..n).rev() {
        let (_before, mut key, _after, mut aux) = expected(row);
        assert_eq!(
            unsafe { backward.item((tmp_key, tmp_aux)) },
            Some((key.erase_mut(), aux.erase_mut()))
        );
        assert_eq!(backward.key(), Some(key.erase()));
        unsafe { backward.move_prev() }.unwrap();
    }
    assert_eq!(unsafe { backward.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(backward.key(), None);
    unsafe { backward.move_prev() }.unwrap();
    assert_eq!(unsafe { backward.item((tmp_key, tmp_aux)) }, None);
    assert_eq!(backward.key(), None);

    for row in 0..n {
        let (before, key, after, aux) = expected(row);
        test_find(rows, &before, &key, &after, aux.clone());
    }

    test_repeated_seeks(rows, offset, n, &expected);

    let mut random = unsafe { rows.before() };
    let mut order: Vec<_> = (0..n + 10).collect();
    order.shuffle(&mut thread_rng());
    for row in order {
        unsafe { random.move_to_row(row as u64) }.unwrap();
        assert_eq!(random.absolute_position(), offset + row.min(n) as u64);
        assert_eq!(random.remaining_rows(), (n - row.min(n)) as u64);
        if row < n {
            let (_before, mut key, _after, mut aux) = expected(row);
            assert_eq!(
                unsafe { random.item((tmp_key, tmp_aux)) },
                Some((key.erase_mut(), aux.erase_mut()))
            );
            assert_eq!(random.key(), Some(key.erase()));
        } else {
            assert_eq!(unsafe { random.item((tmp_key, tmp_aux)) }, None);
            assert_eq!(random.key(), None);
        }
    }

    if n > 0 {
        let (before, _, _, _) = expected(0);
        let (_, _, after, _) = expected(n - 1);
        test_out_of_range::<K, A, N, T>(rows, &before, &after);
    }
}

fn test_cursor<K, A, N, T>(
    rows: &RowGroup<DynData, DynData, N, T>,
    n: usize,
    expected: impl Fn(usize) -> (K, K, K, A),
) where
    K: DBData,
    A: DBData,
    T: ColumnSpec,
{
    let offset = unsafe { rows.before().absolute_position() };
    test_cursor_helper(rows, offset, n, &expected);

    let start = thread_rng().gen_range(0..n);
    let end = thread_rng().gen_range(start..=n);
    let subset = rows.subset(start as u64..end as u64);
    test_cursor_helper(&subset, offset + start as u64, end - start, |index| {
        expected(index + start)
    })
}

fn test_bulk_rows<K, A, N, T>(
    mut bulk: BulkRows<DynData, DynData, N, T>,
    mut expected: impl Iterator<Item = (K, A)>,
) where
    K: DBData,
    A: DBData,
    T: ColumnSpec,
{
    let mut tmp_key = K::default();
    let mut tmp_aux = A::default();
    let (tmp_key, tmp_aux): (&mut DynData, &mut DynData) =
        (tmp_key.erase_mut(), tmp_aux.erase_mut());

    while !bulk.at_eof() {
        bulk.wait().unwrap();
        let (mut key, mut aux) = expected.next().unwrap();
        assert_eq!(
            unsafe { bulk.item((tmp_key, tmp_aux)) },
            Some((key.erase_mut(), aux.erase_mut()))
        );
        bulk.step();
    }
    assert!(expected.next().is_none());
}

fn test_multifetch_zset<K, A>(
    reader: &Reader<(&'static DynData, &'static DynWeight, ())>,
    n: usize,
    expected_fn: impl Fn(usize) -> (K, K, K, A),
) where
    K: DBData,
    A: DBWeight,
{
    let keys_factory: &dyn Factory<dyn Vector<DynData>> = WithFactory::<LeanVec<K>>::FACTORY;

    let vec_wset_factories = VecWSetFactories::new::<K, (), A>();
    let mut expected = VecWSetBuilder::new_builder(&vec_wset_factories);

    let mut keys = keys_factory.default_box();
    for i in 0..n {
        // `before` sorts between this key and the one before it, so it is in
        // the file's range and in the block a search would look in, and it is
        // not in the file.  Asking for it says that a key the file does not
        // hold is reported as missing rather than as its neighbour.
        let (before, key, _after, diff) = (expected_fn)(i);
        if rand::random() {
            keys.push_ref(&before);
        }
        if rand::random() {
            keys.push_ref(&key);
            expected.push_val_diff(().erase(), diff.erase());
            expected.push_key(key.erase());
        }
    }
    let expected = expected.done();

    let mut multifetch = reader.fetch_zset(FilteredKeys::all(&*keys)).unwrap();
    while !multifetch.is_done() {
        multifetch.wait().unwrap();
    }
    let output = multifetch.results(vec_wset_factories);
    assert_eq!(&output, &expected);
}

fn test_multifetch_two_columns<T>(
    reader: &Reader<(
        &'static DynData,
        &'static DynData,
        (&'static DynData, &'static DynWeight, ()),
    )>,
) where
    T: TwoColumns,
{
    let keys_factory: &dyn Factory<dyn Vector<DynData>> = WithFactory::<LeanVec<T::K0>>::FACTORY;

    let vec_indexed_wset_factories = VecIndexedWSetFactories::new::<T::K0, T::K1, T::A1>();
    let mut expected = VecIndexedWSetBuilder::new_builder(&vec_indexed_wset_factories);

    let mut keys = keys_factory.default_box();
    for i in 0..T::n0() {
        if rand::random() {
            keys.push_ref(&T::key0(i));

            for j in 0..T::n1(i) {
                let val = T::key1(i, j);
                let weight = T::aux1(i, j);
                expected.push_val_diff(val.erase(), weight.erase());
            }
            let key = T::key0(i);
            expected.push_key(key.erase());
        }
    }
    let expected = expected.done();

    let mut multifetch = reader
        .fetch_indexed_zset(FilteredKeys::all(&*keys))
        .unwrap();
    while !multifetch.is_done() {
        multifetch.wait().unwrap();
    }
    let output = multifetch.results(vec_indexed_wset_factories);
    assert_eq!(&output, &expected);
}

fn test_bloom<K, A>(
    filters: &BatchFilters<DynData>,
    n: usize,
    expected: impl Fn(usize) -> (K, K, K, A),
) where
    K: DBData + Erase<DynData>,
    A: DBData,
{
    let mut false_positives = 0;
    for row in 0..n {
        let (before, key, after, _aux) = expected(row);
        assert!(filters.maybe_contains_key(key.erase(), None));
        if filters.maybe_contains_key(before.erase(), None) {
            false_positives += 1;
        }
        if filters.maybe_contains_key(after.erase(), None) {
            false_positives += 1;
        }
    }
    if n >= 5 {
        // Note that, usually, `after` for row `i` is the same as `before`
        // for row `i + 1`, so the values in the data are not necessarily
        // *unique* values.
        assert!(
            false_positives < n,
            "Out of {} values not in the data, {} appeared in the Bloom filter ({:.1}% false positive rate)",
            2 * n,
            false_positives,
            false_positives as f64 / (2 * n) as f64
        );
    }
}

fn test_key_range<K, A, Aux, N>(
    reader: &Reader<(&'static DynData, &'static Aux, N)>,
    n: usize,
    expected: impl Fn(usize) -> (K, K, K, A),
) where
    K: DBData,
    A: DBData,
    Aux: DataTrait + ?Sized,
    N: ColumnSpec,
{
    let key_range = reader.key_range().unwrap();
    if n == 0 {
        assert!(key_range.is_none());
        return;
    }

    let Some((min, max)) = key_range else {
        panic!("expected non-empty key range");
    };
    let (_, expected_min, _, _) = expected(0);
    let (_, expected_max, _, _) = expected(n - 1);
    assert_eq!(min.downcast_checked::<K>(), &expected_min);
    assert_eq!(max.downcast_checked::<K>(), &expected_max);
}

fn filter_block_magic<K, A, N>(reader: &Reader<(&'static K, &'static A, N)>) -> Option<[u8; 4]>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
    (&'static K, &'static A, N): ColumnSpec,
{
    let file_size = reader.byte_size().unwrap() as usize;
    let trailer_block = reader
        .file_handle()
        .read_block(BlockLocation::new((file_size - 512) as u64, 512).unwrap())
        .unwrap();
    let trailer = FileTrailer::read_le(&mut Cursor::new(trailer_block.as_slice())).unwrap();
    let offset = if trailer.has_filter64() {
        trailer.filter_offset64
    } else {
        trailer.filter_offset
    };
    let size = if trailer.has_filter64() {
        trailer.filter_size64 as usize
    } else {
        trailer.filter_size as usize
    };
    if offset == 0 {
        return None;
    }

    let filter_block = reader
        .file_handle()
        .read_block(BlockLocation::new(offset, size).unwrap())
        .unwrap();
    let mut magic = [0u8; 4];
    magic.copy_from_slice(&filter_block[4..8]);
    Some(magic)
}

fn incompatible_features<K, A, N>(reader: &Reader<(&'static K, &'static A, N)>) -> u64
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
    (&'static K, &'static A, N): ColumnSpec,
{
    let file_size = reader.byte_size().unwrap() as usize;
    let trailer_block = reader
        .file_handle()
        .read_block(BlockLocation::new((file_size - 512) as u64, 512).unwrap())
        .unwrap();
    let trailer = FileTrailer::read_le(&mut Cursor::new(trailer_block.as_slice())).unwrap();
    trailer.incompatible_features
}

fn filter_plan_from_keys<K>(keys: &[K]) -> FilterPlan<DynData>
where
    K: DBData + Erase<DynData>,
{
    FilterPlan::from_bounds(keys.first().unwrap().erase(), keys.last().unwrap().erase())
}

fn test_two_columns<T>(parameters: Parameters)
where
    T: TwoColumns,
{
    test_two_columns_with_cache::<T>(parameters, test_buffer_cache, || ());
}

/// Runs the two-column tests with a writer and reader on `cache`. `after_write`
/// runs once the file is written, so that a test can drop the blocks that the
/// writer left in the cache and make the first read of each block a miss.
fn test_two_columns_with_cache<T>(
    parameters: Parameters,
    cache: fn() -> Option<Arc<BufferCache>>,
    after_write: impl FnOnce(),
) where
    T: TwoColumns,
{
    let factories0 = Factories::<DynData, DynData>::new::<T::K0, T::A0>();
    let factories1 = Factories::<DynData, DynData>::new::<T::K1, T::A1>();

    let tempdir = tempdir().unwrap();
    let storage_backend = <dyn StorageBackend>::new(
        &StorageConfig {
            path: tempdir.path().to_string_lossy().to_string(),
            cache: Default::default(),
        },
        &StorageOptions::default(),
    )
    .unwrap();
    let mut layer_file = Writer2::new(
        &factories0,
        &factories1,
        cache,
        &*storage_backend,
        parameters,
        FilterPlan::<DynData>::decide_filter(None, T::n0()),
    )
    .unwrap();
    let n0 = T::n0();
    for row0 in 0..n0 {
        for row1 in 0..T::n1(row0) {
            layer_file
                .write1((&T::key1(row0, row1), &T::aux1(row0, row1)))
                .unwrap();
        }
        layer_file.write0((&T::key0(row0), &T::aux0(row0))).unwrap();
    }

    let (reader, filters) = layer_file.into_reader(BatchMetadata::default()).unwrap();
    reader.evict();
    after_write();
    let rows0 = reader.rows();
    let expected0 = |row0| {
        let key0 = T::key0(row0);
        let (before0, after0) = T::near0(row0);
        let aux0 = T::aux0(row0);
        (before0, key0, after0, aux0)
    };
    test_cursor(&rows0, n0, expected0);
    test_bloom(&filters, n0, expected0);
    test_key_range(&reader, n0, expected0);

    let expected1 = |row0, row1| {
        let key1 = T::key1(row0, row1);
        let (before1, after1) = T::near1(row0, row1);
        let aux1 = T::aux1(row0, row1);
        (before1, key1, after1, aux1)
    };
    for row0 in 0..n0 {
        let rows1 = rows0.nth(row0 as u64).unwrap().next_column().unwrap();
        let n1 = T::n1(row0);
        test_cursor(&rows1, n1, |row1| expected1(row0, row1));
    }
    test_bulk_rows(reader.bulk_rows().unwrap(), Column0::<T>::new());
    test_bulk_rows(
        reader.bulk_rows().unwrap().next_column().unwrap(),
        Column1::<T>::new(),
    );
}

fn test_two_columns_multifetch<T>(parameters: Parameters)
where
    T: TwoColumns,
{
    test_two_columns_multifetch_with_cache::<T>(parameters, test_buffer_cache, || ());
}

/// The multifetch counterpart of [`test_two_columns_with_cache`].
fn test_two_columns_multifetch_with_cache<T>(
    parameters: Parameters,
    cache: fn() -> Option<Arc<BufferCache>>,
    after_write: impl FnOnce(),
) where
    T: TwoColumns,
{
    let factories0 = Factories::<DynData, DynData>::new::<T::K0, T::A0>();
    let factories1 = Factories::<DynData, DynWeight>::new::<T::K1, T::A1>();

    let tempdir = tempdir().unwrap();
    let storage_backend = <dyn StorageBackend>::new(
        &StorageConfig {
            path: tempdir.path().to_string_lossy().to_string(),
            cache: Default::default(),
        },
        &StorageOptions::default(),
    )
    .unwrap();
    let mut layer_file = Writer2::new(
        &factories0,
        &factories1,
        cache,
        &*storage_backend,
        parameters,
        FilterPlan::<DynData>::decide_filter(None, T::n0()),
    )
    .unwrap();
    let n0 = T::n0();
    for row0 in 0..n0 {
        for row1 in 0..T::n1(row0) {
            layer_file
                .write1((&T::key1(row0, row1), &T::aux1(row0, row1)))
                .unwrap();
        }
        layer_file.write0((&T::key0(row0), &T::aux0(row0))).unwrap();
    }

    let (reader, _filters) = layer_file.into_reader(BatchMetadata::default()).unwrap();
    reader.evict();
    after_write();
    test_multifetch_two_columns::<T>(&reader);
}

fn test_2_columns_helper(parameters: Parameters) {
    struct TwoInts;
    impl TwoColumns for TwoInts {
        type K0 = i32;
        type A0 = u64;
        type K1 = i32;
        type A1 = u64;

        fn n0() -> usize {
            500
        }
        fn key0(row0: usize) -> Self::K0 {
            row0 as i32 * 2
        }
        fn near0(row0: usize) -> (Self::K0, Self::K0) {
            let key0 = Self::key0(row0);
            (key0 - 1, key0 + 1)
        }
        fn aux0(_row0: usize) -> Self::A0 {
            0x1111
        }

        fn n1(_row0: usize) -> usize {
            7
        }
        fn key1(row0: usize, row1: usize) -> Self::K1 {
            (row0 + row1 * 2) as i32
        }
        fn near1(row0: usize, row1: usize) -> (Self::K1, Self::K1) {
            let key1 = Self::key1(row0, row1);
            (key1 - 1, key1 + 1)
        }
        fn aux1(_row0: usize, _row1: usize) -> Self::A1 {
            0x2222
        }
    }
    test_two_columns::<TwoInts>(parameters.clone());
    test_two_columns_multifetch::<TwoInts>(parameters);
}

#[test]
fn two_columns_uncompressed() {
    init_test_logger();
    test_2_columns_helper(Parameters::default().with_compression(None));
}

#[test]
fn two_columns_snappy() {
    init_test_logger();
    test_2_columns_helper(Parameters::default().with_compression(Some(Compression::Snappy)));
}

#[test]
fn two_columns_lz4() {
    init_test_logger();
    test_2_columns_helper(Parameters::default().with_compression(Some(Compression::Lz4)));
}

#[test]
fn two_columns_zstd() {
    init_test_logger();
    test_2_columns_helper(Parameters::default().with_compression(Some(Compression::Zstd)));
}

/// Zstd levels are a writer-side choice that must not change what reads back.
#[test]
fn two_columns_zstd_levels() {
    init_test_logger();
    for level in [1, 3, 9] {
        test_2_columns_helper(
            Parameters::default()
                .with_compression(Some(Compression::Zstd))
                .with_compression_level(Some(level)),
        );
    }
}

/// The level reaches us from user configuration, so an absurd one must still
/// produce a readable file.
///
/// Note this passes with or without the explicit clamp in `BlockWriter::new`,
/// because zstd also clamps the level itself. The clamp is kept so the
/// behaviour does not depend on that, but this test does not prove it is
/// there; it pins the observable property that any configured level works.
#[test]
fn two_columns_zstd_level_out_of_range() {
    init_test_logger();
    for level in [i32::MIN, -1000000, 1000000, i32::MAX] {
        test_2_columns_helper(
            Parameters::default()
                .with_compression(Some(Compression::Zstd))
                .with_compression_level(Some(level)),
        );
    }
}

#[test]
fn two_columns_max_branch_2_uncompressed() {
    init_test_logger();
    test_2_columns_helper(
        Parameters::default()
            .with_max_branch(2)
            .with_compression(None),
    );
}

#[test]
fn two_columns_max_branch_2_snappy() {
    init_test_logger();
    test_2_columns_helper(
        Parameters::default()
            .with_max_branch(2)
            .with_compression(Some(Compression::Snappy)),
    );
}

struct OneColumn<'a, T> {
    expected: &'a T,
    row: usize,
    n: usize,
}

impl<'a, T> OneColumn<'a, T> {
    pub fn new(expected: &'a T, n: usize) -> Self {
        Self {
            expected,
            row: 0,
            n,
        }
    }
}

impl<'a, T, K, A> Iterator for OneColumn<'a, T>
where
    T: Fn(usize) -> (K, K, K, A),
{
    type Item = (K, A);

    fn next(&mut self) -> Option<Self::Item> {
        if self.row >= self.n {
            None
        } else {
            let (_before, key, _after, aux) = (self.expected)(self.row);
            let retval = Some((key, aux));
            self.row += 1;
            retval
        }
    }
}

fn test_one_column<K, A>(n: usize, expected: impl Fn(usize) -> (K, K, K, A), parameters: Parameters)
where
    K: DBData,
    A: DBData,
{
    for reopen in [false, true] {
        let factories = Factories::<DynData, DynData>::new::<K, A>();
        let tempdir = tempdir().unwrap();
        let storage_backend = <dyn StorageBackend>::new(
            &StorageConfig {
                path: tempdir.path().to_string_lossy().to_string(),
                cache: Default::default(),
            },
            &StorageOptions::default(),
        )
        .unwrap();
        let mut writer = Writer1::new(
            &factories,
            test_buffer_cache,
            &*storage_backend,
            parameters.clone(),
            FilterPlan::<DynData>::decide_filter(None, n),
        )
        .unwrap();
        for row in 0..n {
            let (_before, key, _after, aux) = expected(row);
            writer.write0((&key, &aux)).unwrap();
        }

        let (reader, filters) = if reopen {
            println!("closing writer and reopening as reader");
            let path = writer.path().clone();
            let (_file_handle, _key_filter, _key_bounds) =
                writer.close(BatchMetadata::default()).unwrap();
            let (reader, membership_filter) = Reader::open_with_filter(
                &[&factories.any_factories()],
                test_buffer_cache,
                &*storage_backend,
                &path,
            )
            .unwrap();
            let key_range = reader.key_range().unwrap().map(Into::into);
            let filters = BatchFilters::from_file(key_range, membership_filter);
            (reader, filters)
        } else {
            println!("transforming writer into reader");
            let (reader, filters) = writer.into_reader(BatchMetadata::default()).unwrap();
            (reader, filters)
        };
        reader.evict();
        assert_eq!(reader.rows().len(), n as u64);
        test_cursor(&reader.rows(), n, &expected);
        test_bloom(&filters, n, &expected);
        test_key_range(&reader, n, &expected);
        test_bulk_rows(reader.bulk_rows().unwrap(), OneColumn::new(&expected, n));
    }
}

fn test_one_column_zset<K, A>(
    n: usize,
    expected: impl Fn(usize) -> (K, K, K, A),
    parameters: Parameters,
) where
    K: DBData,
    A: DBWeight,
{
    for reopen in [false, true] {
        let factories = Factories::<DynData, DynWeight>::new::<K, A>();
        let tempdir = tempdir().unwrap();
        let storage_backend = <dyn StorageBackend>::new(
            &StorageConfig {
                path: tempdir.path().to_string_lossy().to_string(),
                cache: Default::default(),
            },
            &StorageOptions::default(),
        )
        .unwrap();
        let mut writer = Writer1::new(
            &factories,
            test_buffer_cache,
            &*storage_backend,
            parameters.clone(),
            FilterPlan::<DynData>::decide_filter(None, n),
        )
        .unwrap();
        for row in 0..n {
            let (_before, key, _after, aux) = expected(row);
            writer.write0((&key, &aux)).unwrap();
        }

        let reader = if reopen {
            println!("closing writer and reopening as reader");
            let path = writer.path().clone();
            let (_file_handle, _key_filter, _key_bounds) =
                writer.close(BatchMetadata::default()).unwrap();
            Reader::open(
                &[&factories.any_factories()],
                test_buffer_cache,
                &*storage_backend,
                &path,
            )
            .unwrap()
        } else {
            println!("transforming writer into reader");
            let (reader, _filters) = writer.into_reader(BatchMetadata::default()).unwrap();
            reader
        };
        reader.evict();
        assert_eq!(reader.rows().len(), n as u64);
        test_key_range(&reader, n, &expected);
        test_multifetch_zset(&reader, n, &expected);
    }
}

#[test]
fn one_column_key_range() {
    init_test_logger();

    for reopen in [false, true] {
        for (label, keys) in [
            ("negative", [-30_i64, -20, -10]),
            ("positive", [10_i64, 20, 30]),
            ("mixed", [-30_i64, 0, 20]),
        ] {
            let factories = Factories::<DynData, DynData>::new::<i64, ()>();
            let tempdir = tempdir().unwrap();
            let storage_backend = <dyn StorageBackend>::new(
                &StorageConfig {
                    path: tempdir.path().to_string_lossy().to_string(),
                    cache: Default::default(),
                },
                &StorageOptions::default(),
            )
            .unwrap();
            let mut writer = Writer1::new(
                &factories,
                test_buffer_cache,
                &*storage_backend,
                Parameters::default(),
                FilterPlan::<DynData>::decide_filter(None, keys.len()),
            )
            .unwrap();
            for key in keys {
                writer.write0((&key, &())).unwrap();
            }

            let reader = if reopen {
                let path = writer.path().clone();
                let (_file_handle, _key_filter, _key_bounds) =
                    writer.close(BatchMetadata::default()).unwrap();
                Reader::open(
                    &[&factories.any_factories()],
                    test_buffer_cache,
                    &*storage_backend,
                    &path,
                )
                .unwrap()
            } else {
                let (reader, _filters) = writer.into_reader(BatchMetadata::default()).unwrap();
                reader
            };

            let Some((min, max)) = reader.key_range().unwrap() else {
                panic!("expected non-empty key range for {label}");
            };
            assert_eq!(*min.downcast_checked::<i64>(), keys[0], "{label}");
            assert_eq!(
                *max.downcast_checked::<i64>(),
                keys[keys.len() - 1],
                "{label}"
            );
        }
    }
}

#[test]
fn persists_touched_window_count_in_metadata() {
    let factories = Factories::<DynData, DynData>::new::<u32, ()>();
    let tempdir = tempdir().unwrap();
    let storage_backend = <dyn StorageBackend>::new(
        &StorageConfig {
            path: tempdir.path().to_string_lossy().to_string(),
            cache: Default::default(),
        },
        &StorageOptions::default(),
    )
    .unwrap();
    let mut writer = Writer1::new(
        &factories,
        test_buffer_cache,
        &*storage_backend,
        Parameters::default(),
        FilterPlan::<DynData>::decide_filter(None, 6),
    )
    .unwrap();

    for key in [0u32, 1, 1 << 16, (1 << 16) + 1, 3 << 16, (3 << 16) + 1] {
        writer.write0((&key, &())).unwrap();
    }

    let metadata = BatchMetadata {
        touched_window_count: TouchedWindowCount::new(3),
        ..BatchMetadata::default()
    };
    let (reader, _filters) = writer.into_reader(metadata).unwrap();
    assert_eq!(
        reader.metadata().touched_window_count,
        TouchedWindowCount::new(3)
    );
}

#[test]
fn bloom_filter_roundtrip_and_block_kind() {
    init_test_logger();

    for reopen in [false, true] {
        let factories = Factories::<DynData, DynData>::new::<i64, ()>();
        let tempdir = tempdir().unwrap();
        let storage_backend = <dyn StorageBackend>::new(
            &StorageConfig {
                path: tempdir.path().to_string_lossy().to_string(),
                cache: Default::default(),
            },
            &StorageOptions::default(),
        )
        .unwrap();

        let mut writer = Writer1::new(
            &factories,
            test_buffer_cache,
            &*storage_backend,
            Parameters::default(),
            FilterPlan::<DynData>::decide_filter(None, 3),
        )
        .unwrap();
        for key in [1i64, 3, 7] {
            writer.write0((&key, &())).unwrap();
        }

        let (reader, filters) = if reopen {
            let path = writer.path().clone();
            let (_file_handle, _key_filter, _key_bounds) =
                writer.close(BatchMetadata::default()).unwrap();
            let (reader, membership_filter) = Reader::open_with_filter(
                &[&factories.any_factories()],
                test_buffer_cache,
                &*storage_backend,
                &path,
            )
            .unwrap();
            let key_range = reader.key_range().unwrap().map(Into::into);
            let filters = BatchFilters::from_file(key_range, membership_filter);
            (reader, filters)
        } else {
            writer.into_reader(BatchMetadata::default()).unwrap()
        };

        for key in [1i64, 3, 7] {
            assert!(filters.maybe_contains_key(key.erase(), None));
        }
        assert_eq!(
            filter_block_magic(&reader),
            Some(MODULAR_BLOOM_FILTER_BLOCK_MAGIC)
        );
        // A file carrying more than one module is deliberately unreadable by
        // binaries that predate them, so they fail loudly rather than mis-parse.
        assert_eq!(
            incompatible_features(&reader),
            INCOMPATIBLE_FEATURE_MODULAR_FILTERS
        );
    }
}

#[test]
fn roaring_u32_filter_roundtrip_exact_and_block_kind() {
    init_test_logger();

    with_roaring_enabled(|| {
        for reopen in [false, true] {
            let factories = Factories::<DynData, DynData>::new::<u32, ()>();
            let tempdir = tempdir().unwrap();
            let storage_backend = <dyn StorageBackend>::new(
                &StorageConfig {
                    path: tempdir.path().to_string_lossy().to_string(),
                    cache: Default::default(),
                },
                &StorageOptions::default(),
            )
            .unwrap();

            let filter_plan = filter_plan_from_keys(&[1u32, 3, 7]);
            let mut writer = Writer1::new(
                &factories,
                test_buffer_cache,
                &*storage_backend,
                Parameters::default(),
                FilterPlan::decide_filter(Some(&filter_plan), 3),
            )
            .unwrap();
            for key in [1u32, 3, 7] {
                writer.write0((&key, &())).unwrap();
            }

            let (reader, filters) = if reopen {
                let path = writer.path().clone();
                let (_file_handle, _key_filter, _key_bounds) =
                    writer.close(BatchMetadata::default()).unwrap();
                let (reader, membership_filter) = Reader::open_with_filter(
                    &[&factories.any_factories()],
                    test_buffer_cache,
                    &*storage_backend,
                    &path,
                )
                .unwrap();
                let key_range = reader.key_range().unwrap().map(Into::into);
                let filters = BatchFilters::from_file(key_range, membership_filter);
                (reader, filters)
            } else {
                writer.into_reader(BatchMetadata::default()).unwrap()
            };

            for key in [1u32, 3, 7] {
                assert!(filters.maybe_contains_key(key.erase(), None));
            }
            for key in [0u32, 2, 9] {
                assert!(!filters.maybe_contains_key(key.erase(), None));
            }
            assert_eq!(
                filter_block_magic(&reader),
                Some(ROARING_BITMAP_FILTER_BLOCK_MAGIC)
            );
            assert_ne!(incompatible_features(&reader), 0);
        }
    });
}

#[test]
fn roaring_tup1_i32_filter_roundtrip_exact_and_block_kind() {
    init_test_logger();

    with_roaring_enabled(|| {
        for reopen in [false, true] {
            let factories = Factories::<DynData, DynData>::new::<Tup1<i32>, ()>();
            let tempdir = tempdir().unwrap();
            let storage_backend = <dyn StorageBackend>::new(
                &StorageConfig {
                    path: tempdir.path().to_string_lossy().to_string(),
                    cache: Default::default(),
                },
                &StorageOptions::default(),
            )
            .unwrap();

            let filter_plan = filter_plan_from_keys(&[Tup1(-7i32), Tup1(1), Tup1(3)]);
            let mut writer = Writer1::new(
                &factories,
                test_buffer_cache,
                &*storage_backend,
                Parameters::default(),
                FilterPlan::decide_filter(Some(&filter_plan), 3),
            )
            .unwrap();
            for key in [Tup1(-7i32), Tup1(1), Tup1(3)] {
                writer.write0((&key, &())).unwrap();
            }

            let (reader, filters) = if reopen {
                let path = writer.path().clone();
                let (_file_handle, _key_filter, _key_bounds) =
                    writer.close(BatchMetadata::default()).unwrap();
                let (reader, membership_filter) = Reader::open_with_filter(
                    &[&factories.any_factories()],
                    test_buffer_cache,
                    &*storage_backend,
                    &path,
                )
                .unwrap();
                let key_range = reader.key_range().unwrap().map(Into::into);
                let filters = BatchFilters::from_file(key_range, membership_filter);
                (reader, filters)
            } else {
                writer.into_reader(BatchMetadata::default()).unwrap()
            };

            for key in [Tup1(-7i32), Tup1(1), Tup1(3)] {
                assert!(filters.maybe_contains_key(key.erase(), None));
            }
            for key in [Tup1(-8i32), Tup1(0), Tup1(9)] {
                assert!(!filters.maybe_contains_key(key.erase(), None));
            }
            assert_eq!(
                filter_block_magic(&reader),
                Some(ROARING_BITMAP_FILTER_BLOCK_MAGIC)
            );
            assert_ne!(incompatible_features(&reader), 0);
        }
    });
}

#[test]
fn writer_without_filter_plan_uses_bloom_filter() {
    init_test_logger();

    with_roaring_enabled(|| {
        let factories = Factories::<DynData, DynData>::new::<u32, ()>();
        let tempdir = tempdir().unwrap();
        let storage_backend = <dyn StorageBackend>::new(
            &StorageConfig {
                path: tempdir.path().to_string_lossy().to_string(),
                cache: Default::default(),
            },
            &StorageOptions::default(),
        )
        .unwrap();

        let mut writer = Writer1::new(
            &factories,
            test_buffer_cache,
            &*storage_backend,
            Parameters::default(),
            FilterPlan::<DynData>::decide_filter(None, 2),
        )
        .unwrap();
        for key in [5u32, 8] {
            writer.write0((&key, &())).unwrap();
        }

        let (reader, _filters) = writer.into_reader(BatchMetadata::default()).unwrap();
        assert_eq!(
            filter_block_magic(&reader),
            Some(MODULAR_BLOOM_FILTER_BLOCK_MAGIC)
        );
    });
}

#[test]
fn roaring_i64_filter_roundtrip_uses_batch_min_offset() {
    init_test_logger();

    with_roaring_enabled(|| {
        for reopen in [false, true] {
            let factories = Factories::<DynData, DynData>::new::<i64, ()>();
            let tempdir = tempdir().unwrap();
            let storage_backend = <dyn StorageBackend>::new(
                &StorageConfig {
                    path: tempdir.path().to_string_lossy().to_string(),
                    cache: Default::default(),
                },
                &StorageOptions::default(),
            )
            .unwrap();

            let min = (i64::from(u32::MAX) * 4) + 10;
            let keys = [min, min + 3, min + 7];
            let filter_plan = filter_plan_from_keys(&keys);
            let mut writer = Writer1::new(
                &factories,
                test_buffer_cache,
                &*storage_backend,
                Parameters::default(),
                FilterPlan::decide_filter(Some(&filter_plan), keys.len()),
            )
            .unwrap();
            for key in keys {
                writer.write0((&key, &())).unwrap();
            }

            let (reader, filters) = if reopen {
                let path = writer.path().clone();
                let (_file_handle, _key_filter, _key_bounds) =
                    writer.close(BatchMetadata::default()).unwrap();
                let (reader, membership_filter) = Reader::open_with_filter(
                    &[&factories.any_factories()],
                    test_buffer_cache,
                    &*storage_backend,
                    &path,
                )
                .unwrap();
                let key_range = reader.key_range().unwrap().map(Into::into);
                let filters = BatchFilters::from_file(key_range, membership_filter);
                (reader, filters)
            } else {
                writer.into_reader(BatchMetadata::default()).unwrap()
            };

            for key in keys {
                assert!(filters.maybe_contains_key((&key) as &DynData, None));
            }
            for key in [min - 1, min + 4, min + 9] {
                assert!(!filters.maybe_contains_key((&key) as &DynData, None));
            }
            assert_eq!(
                filter_block_magic(&reader),
                Some(ROARING_BITMAP_FILTER_BLOCK_MAGIC)
            );
        }
    });
}

#[test]
fn roaring_u64_filter_roundtrip_uses_batch_min_offset() {
    init_test_logger();

    with_roaring_enabled(|| {
        let factories = Factories::<DynData, DynData>::new::<u64, ()>();
        let tempdir = tempdir().unwrap();
        let storage_backend = <dyn StorageBackend>::new(
            &StorageConfig {
                path: tempdir.path().to_string_lossy().to_string(),
                cache: Default::default(),
            },
            &StorageOptions::default(),
        )
        .unwrap();

        let base = (u64::from(u32::MAX) << 8) + 11;
        let keys = [base, base + 2, base + 9];
        let filter_plan = filter_plan_from_keys(&keys);
        let mut writer = Writer1::new(
            &factories,
            test_buffer_cache,
            &*storage_backend,
            Parameters::default(),
            FilterPlan::decide_filter(Some(&filter_plan), keys.len()),
        )
        .unwrap();
        for key in keys {
            writer.write0((&key, &())).unwrap();
        }

        let (reader, filters) = writer.into_reader(BatchMetadata::default()).unwrap();
        for key in keys {
            assert!(filters.maybe_contains_key((&key) as &DynData, None));
        }
        for key in [base - 1, base + 3, base + 20] {
            assert!(!filters.maybe_contains_key((&key) as &DynData, None));
        }
        assert_eq!(
            filter_block_magic(&reader),
            Some(ROARING_BITMAP_FILTER_BLOCK_MAGIC)
        );
    });
}

#[test]
fn i64_keys_fallback_to_bloom_when_span_exceeds_u32() {
    init_test_logger();

    with_roaring_enabled(|| {
        let factories = Factories::<DynData, DynData>::new::<i64, ()>();
        let tempdir = tempdir().unwrap();
        let storage_backend = <dyn StorageBackend>::new(
            &StorageConfig {
                path: tempdir.path().to_string_lossy().to_string(),
                cache: Default::default(),
            },
            &StorageOptions::default(),
        )
        .unwrap();

        let max = i64::from(u32::MAX) + 1;
        let filter_plan = FilterPlan::from_bounds((&0i64) as &DynData, (&max) as &DynData);
        let mut writer = Writer1::new(
            &factories,
            test_buffer_cache,
            &*storage_backend,
            Parameters::default(),
            FilterPlan::decide_filter(Some(&filter_plan), 2),
        )
        .unwrap();
        for key in [0i64, max] {
            writer.write0((&key, &())).unwrap();
        }

        let (reader, _filters) = writer.into_reader(BatchMetadata::default()).unwrap();
        assert_eq!(
            filter_block_magic(&reader),
            Some(MODULAR_BLOOM_FILTER_BLOCK_MAGIC)
        );
    });
}

fn test_i64_helper(parameters: Parameters) {
    init_test_logger();
    test_one_column(
        1000,
        |row| (row as u64 * 2, row as u64 * 2 + 1, row as u64 * 2 + 2, ()),
        parameters,
    );
}

#[test]
fn test_i64() {
    for_each_compression_type(Parameters::default(), test_i64_helper);
}

#[test]
fn test_i64_max_branch_32() {
    for_each_compression_type(Parameters::default().with_max_branch(32), test_i64_helper);
}

#[test]
fn test_i64_max_branch_3_uncompressed() {
    test_i64_helper(
        Parameters::default()
            .with_max_branch(3)
            .with_compression(None),
    );
}

#[test]
fn test_i64_max_branch_3_snappy() {
    test_i64_helper(
        Parameters::default()
            .with_max_branch(3)
            .with_compression(Some(Compression::Snappy)),
    );
}

#[test]
fn test_i64_max_branch_2_uncompressed() {
    test_i64_helper(
        Parameters::default()
            .with_max_branch(2)
            .with_compression(None),
    );
}

#[test]
fn test_i64_max_branch_2_snappy() {
    test_i64_helper(
        Parameters::default()
            .with_max_branch(2)
            .with_compression(Some(Compression::Snappy)),
    );
}

#[test]
fn test_string() {
    fn f(x: usize) -> String {
        format!("{x:09}")
    }

    init_test_logger();
    for_each_compression_type(Parameters::default(), |parameters| {
        test_one_column(
            1000,
            |row| (f(row * 2), f(row * 2 + 1), f(row * 2 + 2), ()),
            parameters,
        )
    });
}

#[test]
fn test_tuple() {
    init_test_logger();
    for_each_compression_type(Parameters::default(), |parameters| {
        let expected = |row| {
            (
                (row as u64, 0),
                (row as u64, 1),
                (row as u64, 2),
                row as u64 + 1,
            )
        };
        test_one_column(1000, &expected, parameters.clone());
        test_one_column_zset(1000, &expected, parameters);
    });
}

#[test]
fn test_tup65_option_string() {
    init_test_logger();
    for_each_compression_type(Parameters::default(), |parameters| {
        test_one_column(
            1_000usize,
            |row| {
                let bits = row as u128 * 2 + 1;
                let before = tup65_from_bits(bits - 1);
                let key = tup65_from_bits(bits);
                let after = tup65_from_bits(bits + 1);
                (before, key, after, ())
            },
            parameters,
        );
    });
}

#[test]
fn test_big_values() {
    fn v(row: usize) -> Vec<i64> {
        (0..row as i64).collect()
    }
    init_test_logger();
    for_each_compression_type(Parameters::default(), |parameters| {
        test_one_column(
            500,
            |row| (v(row * 2), v(row * 2 + 1), v(row * 2 + 2), ()),
            parameters,
        )
    });
}

/// Builds a storage backend rooted at `dir`.
fn backend_at(dir: &str) -> Arc<dyn StorageBackend> {
    <dyn StorageBackend>::new(
        &StorageConfig {
            path: dir.to_string(),
            cache: Default::default(),
        },
        &StorageOptions::default(),
    )
    .unwrap()
}

/// Writes `keys` into a batch file under `dir`.
///
/// # Arguments
///
/// - `dir`: directory to write the batch into.
/// - `keys`: keys to write, in order.
///
/// # Returns
///
/// The path of the finished file, which the tests reopen through a fresh
/// backend.
fn write_u32_batch(dir: &str, keys: &[u32]) -> StoragePath {
    let factories = Factories::<DynData, DynData>::new::<u32, ()>();
    let storage_backend = backend_at(dir);
    let mut writer = Writer1::new(
        &factories,
        test_buffer_cache,
        &*storage_backend,
        Parameters::default(),
        FilterPlan::<DynData>::decide_filter(None, keys.len()),
    )
    .unwrap();
    for key in keys {
        writer.write0((key, &())).unwrap();
    }
    let tmp_path = writer.path().clone();
    // The handle must outlive the copy: dropping it removes the file.
    let (_file_handle, _filter, _bounds) = writer.close(BatchMetadata::default()).unwrap();

    // The writer picks its own file name, which a later backend instance has
    // no way to learn, so the batch is renamed to something the tests can ask
    // for by name.
    let stable_path = StoragePath::from("batch.feldera".to_string());
    let content = storage_backend.read(&tmp_path).unwrap();
    storage_backend
        .write(&stable_path, (*content).clone())
        .unwrap();
    storage_backend.delete(&tmp_path).unwrap();
    stable_path
}

/// Opens a batch file written by [`write_u32_batch`].
///
/// # Arguments
///
/// - `dir`: directory holding the batch.
/// - `path`: the batch's path, as returned by [`write_u32_batch`].
///
/// # Returns
///
/// - the batch's filter chain;
/// - the magic of the filter block on disk, or `None` when it has no filter;
/// - the file's incompatible feature bits.
fn open_u32_batch(dir: &str, path: &StoragePath) -> (BatchFilters<DynData>, Option<[u8; 4]>, u64) {
    open_u32_batch_with_cache(dir, path, test_buffer_cache)
}

/// Like [`open_u32_batch`], reading through `cache`, which a storage-resident
/// filter also reads its partitions through.
fn open_u32_batch_with_cache(
    dir: &str,
    path: &StoragePath,
    cache: fn() -> Option<Arc<BufferCache>>,
) -> (BatchFilters<DynData>, Option<[u8; 4]>, u64) {
    let factories = Factories::<DynData, DynData>::new::<u32, ()>();
    let storage_backend = backend_at(dir);
    let (reader, membership_filter): (Reader<(&'static DynData, &'static DynData, ())>, _) =
        Reader::open_with_filter(
            &[&factories.any_factories()],
            cache,
            &*storage_backend,
            path,
        )
        .unwrap();
    let magic = filter_block_magic(&reader);
    let features = incompatible_features(&reader);
    let key_range = reader.key_range().unwrap().map(Into::into);
    (
        BatchFilters::from_file(key_range, membership_filter),
        magic,
        features,
    )
}

/// The configured rate selects the module count, and a one-module filter is
/// written in the original encoding so older binaries can still read the file.
#[test]
fn rate_selects_the_module_count_and_the_block_encoding() {
    init_test_logger();

    for (rate, expected_magic) in [
        (1e-4, Some(MODULAR_BLOOM_FILTER_BLOCK_MAGIC)),
        (1e-3, Some(MODULAR_BLOOM_FILTER_BLOCK_MAGIC)),
        (1e-2, Some(MODULAR_BLOOM_FILTER_BLOCK_MAGIC)),
        (1e-1, Some(BLOOM_FILTER_BLOCK_MAGIC)),
        (1.0, None),
    ] {
        let tempdir = tempdir().unwrap();
        let dir = tempdir.path().to_string_lossy().to_string();
        let keys: Vec<u32> = (0..2_000u32).map(|k| k * 2).collect();

        with_false_positive_rate(rate, move || {
            let path = write_u32_batch(&dir, &keys);
            let (filters, magic, features) = open_u32_batch(&dir, &path);
            assert_eq!(magic, expected_magic, "rate {rate:e} wrote the wrong block");

            for key in &keys {
                assert!(
                    filters.maybe_contains_key(key as &DynData, None),
                    "rate {rate:e}: filter rejected stored key {key}"
                );
            }

            // Only a multi-module file is closed to older binaries. A file with
            // one module, or none, stays readable by them.
            let expected_features = if rate < 0.05 {
                INCOMPATIBLE_FEATURE_MODULAR_FILTERS
            } else {
                0
            };
            assert_eq!(
                features, expected_features,
                "rate {rate:e} set the wrong incompatible features"
            );

            let kind = filters.membership_filter_kind();
            if expected_magic.is_none() {
                assert_eq!(
                    kind,
                    FilterKind::None,
                    "rate {rate:e} should write no filter"
                );
            } else {
                assert_eq!(kind, FilterKind::Bloom, "rate {rate:e} should write Bloom");
            }
        });
    }
}

/// Lowering the rate sheds modules when the file is loaded, without rewriting
/// it and without ever losing a key.
#[test]
fn lowering_the_rate_evicts_modules_on_load() {
    init_test_logger();

    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    let keys: Vec<u32> = (0..4_000u32).map(|k| k * 2).collect();
    let path = Arc::new(Mutex::new(None));

    // Write at the most accurate rate, so the file holds four modules.
    {
        let (dir, keys, path) = (dir.clone(), keys.clone(), path.clone());
        with_false_positive_rate(1e-4, move || {
            *path.lock().unwrap() = Some(write_u32_batch(&dir, &keys));
        });
    }
    let path = path.lock().unwrap().clone().unwrap();

    // Reload it under progressively coarser rates. Each one keeps fewer bytes
    // resident, and none of them may lose a key.
    let mut previous_bytes = usize::MAX;
    for rate in [1e-4, 1e-3, 1e-2, 1e-1] {
        let (dir, keys, path) = (dir.clone(), keys.clone(), path.clone());
        let bytes = Arc::new(Mutex::new(0));
        {
            let bytes = bytes.clone();
            with_false_positive_rate(rate, move || {
                let (filters, magic, _features) = open_u32_batch(&dir, &path);
                assert_eq!(
                    magic,
                    Some(MODULAR_BLOOM_FILTER_BLOCK_MAGIC),
                    "the file on disk is unchanged by loading it"
                );
                assert_eq!(filters.membership_filter_kind(), FilterKind::Bloom);
                for key in &keys {
                    assert!(
                        filters.maybe_contains_key(key as &DynData, None),
                        "rate {rate:e}: eviction lost key {key}"
                    );
                }
                *bytes.lock().unwrap() = filters.stats().membership_filter.size_byte;
            });
        }
        let bytes = *bytes.lock().unwrap();
        assert!(
            bytes < previous_bytes,
            "rate {rate:e} kept {bytes} bytes resident, no less than the {previous_bytes} before it"
        );
        previous_bytes = bytes;
    }
}

/// A rate of one drops the filter entirely at load time, even for a file that
/// was written with modules.
#[test]
fn a_rate_of_one_drops_an_existing_filter_on_load() {
    init_test_logger();

    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    let keys: Vec<u32> = (0..1_000u32).collect();
    let path = Arc::new(Mutex::new(None));

    {
        let (dir, keys, path) = (dir.clone(), keys.clone(), path.clone());
        with_false_positive_rate(1e-4, move || {
            *path.lock().unwrap() = Some(write_u32_batch(&dir, &keys));
        });
    }
    let path = path.lock().unwrap().clone().unwrap();

    with_false_positive_rate(1.0, move || {
        let (filters, _magic, _features) = open_u32_batch(&dir, &path);
        assert_eq!(filters.membership_filter_kind(), FilterKind::None);
        assert_eq!(filters.stats().membership_filter.size_byte, 0);
        // Without a membership filter every in-range key must still be accepted.
        for key in &keys {
            assert!(filters.maybe_contains_key(key as &DynData, None));
        }
    });
}

/// A [`FileReader`] that tallies the bytes the reads it forwards ask for.
#[derive(Debug)]
struct CountingFileReader {
    inner: Arc<dyn FileReader>,
    bytes: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
}

impl FileRw for CountingFileReader {
    fn file_id(&self) -> FileId {
        self.inner.file_id()
    }

    fn path(&self) -> &StoragePath {
        self.inner.path()
    }
}

impl FileCommitter for CountingFileReader {
    fn commit(&self) -> Result<(), StorageError> {
        self.inner.commit()
    }
}

impl FileReader for CountingFileReader {
    fn mark_for_checkpoint(&self) {
        self.inner.mark_for_checkpoint();
    }

    fn read_block(&self, location: BlockLocation) -> Result<Arc<FBuf>, StorageError> {
        self.bytes.fetch_add(location.size, Ordering::Relaxed);
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.inner.read_block(location)
    }

    fn get_size(&self) -> Result<u64, StorageError> {
        self.inner.get_size()
    }
}

/// Opens a batch file, counting what loading its membership filter reads.
///
/// The filter block is read on demand, so counting around that one call leaves
/// out the trailer and index reads and measures the filter alone.
///
/// # Arguments
///
/// - `dir`: directory holding the batch.
/// - `path`: the batch's path, as returned by [`write_u32_batch`].
///
/// # Returns
///
/// - the batch's filter chain;
/// - bytes the reads asked for, filter block only;
/// - number of reads issued.
fn open_u32_batch_counting(dir: &str, path: &StoragePath) -> (BatchFilters<DynData>, usize, usize) {
    let factories = Factories::<DynData, DynData>::new::<u32, ()>();
    let storage_backend = backend_at(dir);
    let bytes = Arc::new(AtomicUsize::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let counting = Arc::new(CountingFileReader {
        inner: storage_backend.open(path).unwrap(),
        bytes: bytes.clone(),
        calls: calls.clone(),
    });
    let reader: Reader<(&'static DynData, &'static DynData, ())> =
        Reader::new(&[&factories.any_factories()], test_buffer_cache, counting).unwrap();
    let key_range = reader.key_range().unwrap().map(Into::into);

    let before = (bytes.load(Ordering::Relaxed), calls.load(Ordering::Relaxed));
    let membership_filter = reader.membership_filter().unwrap();
    let filter_bytes = bytes.load(Ordering::Relaxed) - before.0;
    let filter_calls = calls.load(Ordering::Relaxed) - before.1;

    (
        BatchFilters::from_file(key_range, membership_filter),
        filter_bytes,
        filter_calls,
    )
}

/// A coarse rate reads only the modules it needs, not the whole filter block.
///
/// This is what the recorded per-module bit counts buy. Without them a reader
/// would have to read every module to learn what a prefix of them is worth, and
/// dropping modules would save memory but no I/O.
#[test]
fn a_coarse_rate_reads_only_the_modules_it_keeps() {
    init_test_logger();

    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    // Enough keys that a module spans many sectors, so the saving cannot hide
    // in the rounding up to the 512-byte read granularity.
    let keys: Vec<u32> = (0..20_000u32).map(|k| k * 3).collect();
    let path = Arc::new(Mutex::new(None));

    {
        let (dir, keys, path) = (dir.clone(), keys.clone(), path.clone());
        with_false_positive_rate(1e-4, move || {
            *path.lock().unwrap() = Some(write_u32_batch(&dir, &keys));
        });
    }
    let path = path.lock().unwrap().clone().unwrap();

    // Coarse first: a shared cache could only make the later, finer open
    // cheaper, so it cannot manufacture the difference asserted below.
    let measure = |rate: f64| {
        let (dir, keys, path) = (dir.clone(), keys.clone(), path.clone());
        let result = Arc::new(Mutex::new((0usize, 0usize, 0usize)));
        {
            let result = result.clone();
            with_false_positive_rate(rate, move || {
                let (filters, bytes, calls) = open_u32_batch_counting(&dir, &path);
                for key in &keys {
                    assert!(
                        filters.maybe_contains_key(key as &DynData, None),
                        "rate {rate:e}: a prefix read lost key {key}"
                    );
                }
                *result.lock().unwrap() =
                    (bytes, filters.stats().membership_filter.size_byte, calls);
            });
        }
        *result.lock().unwrap()
    };

    let (coarse_read, coarse_resident, _coarse_calls) = measure(1e-1);
    let (fine_read, fine_resident, fine_calls) = measure(1e-4);

    // The finest rate cannot shed a module, so it must not pay to find that
    // out: one read of the block, as before any of this existed.
    assert_eq!(
        fine_calls, 1,
        "1e-4 read the filter block in {fine_calls} calls, not the one it needs"
    );

    assert!(
        coarse_resident < fine_resident,
        "1e-1 kept {coarse_resident} bytes resident, 1e-4 kept {fine_resident}"
    );
    assert!(
        coarse_read < fine_read,
        "1e-1 read {coarse_read} bytes of filter, no fewer than the {fine_read} that 1e-4 read"
    );

    // Reads are issued in 512-byte sectors, so a module dropped is a module not
    // read, give or take the sector the header shares with the first of them.
    let unread = fine_read - coarse_read;
    let evicted = fine_resident - coarse_resident;
    assert!(
        unread + 512 >= evicted,
        "evicting {evicted} bytes of modules only avoided reading {unread}"
    );
}

/// A filter written in the original encoding loads whole whatever the rate.
///
/// One module is written as `LFFB`, the encoding that predates modular filters,
/// and such a filter has no ladder to descend: the rate can drop it entirely or
/// leave it alone, and nothing in between. The modular path has its own tests
/// for shedding; this pins that the legacy path does not try to.
#[test]
fn a_legacy_filter_has_no_ladder_to_descend() {
    init_test_logger();

    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    let keys: Vec<u32> = (0..4_000u32).map(|k| k * 2).collect();
    let path = Arc::new(Mutex::new(None));

    // 1e-1 is one module, so the writer uses the original encoding.
    {
        let (dir, keys, path) = (dir.clone(), keys.clone(), path.clone());
        with_false_positive_rate(1e-1, move || {
            *path.lock().unwrap() = Some(write_u32_batch(&dir, &keys));
        });
    }
    let path = path.lock().unwrap().clone().unwrap();

    // Loading it at any rate that wants a filter gives back all of it, whether
    // the rate is coarser or finer than the one it was written at.
    let mut sizes = Vec::new();
    for rate in [1e-1, 1e-2, 1e-4] {
        let (dir, keys, path) = (dir.clone(), keys.clone(), path.clone());
        let size = Arc::new(Mutex::new(0));
        {
            let size = size.clone();
            with_false_positive_rate(rate, move || {
                let (filters, magic, _features) = open_u32_batch(&dir, &path);
                assert_eq!(
                    magic,
                    Some(BLOOM_FILTER_BLOCK_MAGIC),
                    "rate {rate:e}: the file on disk is unchanged by loading it"
                );
                assert_eq!(filters.membership_filter_kind(), FilterKind::Bloom);
                for key in &keys {
                    assert!(
                        filters.maybe_contains_key(key as &DynData, None),
                        "rate {rate:e}: a legacy filter lost key {key}"
                    );
                }
                *size.lock().unwrap() = filters.stats().membership_filter.size_byte;
            });
        }
        sizes.push(*size.lock().unwrap());
    }
    assert!(sizes[0] > 0, "the legacy filter measured zero bytes");
    assert!(
        sizes.iter().all(|size| *size == sizes[0]),
        "a legacy filter changed size with the rate: {sizes:?}"
    );

    // A rate of one drops it outright, the one thing the rate can do to it.
    with_false_positive_rate(1.0, move || {
        let (filters, _magic, _features) = open_u32_batch(&dir, &path);
        assert_eq!(filters.membership_filter_kind(), FilterKind::None);
        assert_eq!(filters.stats().membership_filter.size_byte, 0);
        for key in &keys {
            assert!(filters.maybe_contains_key(key as &DynData, None));
        }
    });
}

/// Byte-string keys shaped like the merged index's folded keys: many keys
/// share long prefixes, so front coding has work to do.
struct FoldedKeys;

impl FoldedKeys {
    /// Customer, order, and line of row `row0`: 8 lines per order, 4 orders
    /// per customer.
    fn fields(row0: usize) -> (u64, u64, u32) {
        let (line, order) = (row0 % 8, row0 / 8);
        ((order / 4) as u64, order as u64, line as u32)
    }
}

impl TwoColumns for FoldedKeys {
    type K0 = Vec<u8>;
    type A0 = ();
    type K1 = i64;
    type A1 = i64;

    fn n0() -> usize {
        3000
    }
    fn key0(row0: usize) -> Self::K0 {
        let (customer, order, line) = Self::fields(row0);
        let mut key = vec![1];
        key.extend_from_slice(&customer.to_be_bytes());
        key.push(2);
        key.extend_from_slice(&order.to_be_bytes());
        key.push(3);
        key.extend_from_slice(&line.to_be_bytes());
        key.extend_from_slice(&[0, 3]);
        key
    }
    fn near0(row0: usize) -> (Self::K0, Self::K0) {
        // Consecutive keys differ before their last byte, so dropping the
        // last byte sorts just before the key and appending a byte sorts just
        // after it.
        let key = Self::key0(row0);
        let mut after = key.clone();
        after.push(0);
        (key[..key.len() - 1].to_vec(), after)
    }
    fn aux0(_row0: usize) -> Self::A0 {}

    fn n1(row0: usize) -> usize {
        1 + row0 % 3
    }
    fn key1(row0: usize, row1: usize) -> Self::K1 {
        (row0 * 4 + row1 * 2) as i64
    }
    fn near1(row0: usize, row1: usize) -> (Self::K1, Self::K1) {
        let key1 = Self::key1(row0, row1);
        (key1 - 1, key1 + 1)
    }
    fn aux1(_row0: usize, row1: usize) -> Self::A1 {
        row1 as i64 + 1
    }
}

fn front_coded(parameters: Parameters) -> Parameters {
    parameters.with_front_code_byte_keys(true)
}

#[test]
fn front_coded_two_columns_uncompressed() {
    init_test_logger();
    let parameters = front_coded(Parameters::default().with_compression(None));
    test_two_columns::<FoldedKeys>(parameters.clone());
    test_two_columns_multifetch::<FoldedKeys>(parameters);
}

#[test]
fn front_coded_two_columns_snappy() {
    init_test_logger();
    let parameters = front_coded(Parameters::default().with_compression(Some(Compression::Snappy)));
    test_two_columns::<FoldedKeys>(parameters.clone());
    test_two_columns_multifetch::<FoldedKeys>(parameters);
}

#[test]
fn front_coded_two_columns_zstd() {
    init_test_logger();
    let parameters = front_coded(Parameters::default().with_compression(Some(Compression::Zstd)));
    test_two_columns::<FoldedKeys>(parameters.clone());
    test_two_columns_multifetch::<FoldedKeys>(parameters);
}

#[test]
fn byte_keys_are_unchanged_without_the_switch() {
    init_test_logger();
    test_two_columns::<FoldedKeys>(Parameters::default().with_compression(None));
}

/// Writes the [`FoldedKeys`] file with `parameters` and returns its reader.
fn write_folded_keys(
    parameters: Parameters,
) -> (
    Reader<(
        &'static DynData,
        &'static DynData,
        (&'static DynData, &'static DynData, ()),
    )>,
    tempfile::TempDir,
) {
    let factories0 = Factories::<DynData, DynData>::new::<Vec<u8>, ()>();
    let factories1 = Factories::<DynData, DynData>::new::<i64, i64>();
    let tempdir = tempdir().unwrap();
    let storage_backend = <dyn StorageBackend>::new(
        &StorageConfig {
            path: tempdir.path().to_string_lossy().to_string(),
            cache: Default::default(),
        },
        &StorageOptions::default(),
    )
    .unwrap();
    let mut writer = Writer2::new(
        &factories0,
        &factories1,
        test_buffer_cache,
        &*storage_backend,
        parameters,
        None,
    )
    .unwrap();
    for row0 in 0..FoldedKeys::n0() {
        for row1 in 0..FoldedKeys::n1(row0) {
            writer
                .write1((&FoldedKeys::key1(row0, row1), &FoldedKeys::aux1(row0, row1)))
                .unwrap();
        }
        writer
            .write0((&FoldedKeys::key0(row0), &FoldedKeys::aux0(row0)))
            .unwrap();
    }
    let (reader, _filters) = writer.into_reader(BatchMetadata::default()).unwrap();
    reader.evict();
    (reader, tempdir)
}

/// The front-coded data blocks of `reader`'s file, as stored on disk.
fn front_coded_blocks<N>(reader: &Reader<(&'static DynData, &'static DynData, N)>) -> Vec<Arc<FBuf>>
where
    (&'static DynData, &'static DynData, N): ColumnSpec,
{
    blocks_with_magic(reader, FRONT_CODED_DATA_BLOCK_MAGIC)
}

/// The data blocks of `reader`'s file that start with `magic`, as stored on
/// disk. Blocks start on 512-byte boundaries, and the decoder ignores bytes
/// after a block.
fn blocks_with_magic<N>(
    reader: &Reader<(&'static DynData, &'static DynData, N)>,
    magic: [u8; 4],
) -> Vec<Arc<FBuf>>
where
    (&'static DynData, &'static DynData, N): ColumnSpec,
{
    let file_size = reader.byte_size().unwrap();
    (0..file_size - 512)
        .step_by(512)
        .filter_map(|offset| {
            let len = (file_size - 512 - offset).min(64 * 1024) as usize;
            let block = reader
                .file_handle()
                .read_block(BlockLocation::new(offset, len).unwrap())
                .unwrap();
            (block[4..8] == magic).then_some(block)
        })
        .collect()
}

#[test]
fn front_coding_shrinks_byte_keys_and_marks_the_file() {
    init_test_logger();
    let plain = Parameters::default().with_compression(None);
    let (unencoded, _dir) = write_folded_keys(plain.clone());
    let (encoded, _dir2) = write_folded_keys(front_coded(plain));

    assert_eq!(
        incompatible_features(&unencoded) & INCOMPATIBLE_FEATURE_FRONT_CODED_KEYS,
        0
    );
    assert_ne!(
        incompatible_features(&encoded) & INCOMPATIBLE_FEATURE_FRONT_CODED_KEYS,
        0
    );
    assert!(front_coded_blocks(&unencoded).is_empty());
    assert!(!front_coded_blocks(&encoded).is_empty());
    assert!(
        encoded.byte_size().unwrap() < unencoded.byte_size().unwrap(),
        "front coding must shrink the file: {} vs {} bytes",
        encoded.byte_size().unwrap(),
        unencoded.byte_size().unwrap()
    );
}

#[test]
fn integer_keys_are_never_front_coded() {
    init_test_logger();
    let tempdir = tempdir().unwrap();
    let storage_backend = <dyn StorageBackend>::new(
        &StorageConfig {
            path: tempdir.path().to_string_lossy().to_string(),
            cache: Default::default(),
        },
        &StorageOptions::default(),
    )
    .unwrap();
    let factories = Factories::<DynData, DynData>::new::<i64, ()>();
    let mut writer = Writer1::new(
        &factories,
        test_buffer_cache,
        &*storage_backend,
        front_coded(Parameters::default().with_compression(None)),
        None,
    )
    .unwrap();
    for key in 0..10_000i64 {
        writer.write0((&key, &())).unwrap();
    }
    let (reader, _) = writer.into_reader(BatchMetadata::default()).unwrap();
    assert_eq!(
        incompatible_features(&reader) & INCOMPATIBLE_FEATURE_FRONT_CODED_KEYS,
        0
    );
}

#[test]
fn corrupt_front_coded_blocks_fail_without_panicking() {
    init_test_logger();
    let (reader, _dir) =
        write_folded_keys(front_coded(Parameters::default().with_compression(None)));
    let block = front_coded_blocks(&reader).into_iter().next().unwrap();
    let original = super::front_code::decode(&block).unwrap();

    // Any single-byte change decodes to an error or, if it falls in padding
    // after the block, to the original block.
    for position in 4..block.len().min(2048) {
        let mut mutated = block.as_slice().to_vec();
        mutated[position] ^= 0x5a;
        if let Ok(decoded) = super::front_code::decode(&mutated) {
            assert_eq!(decoded.as_slice(), original.as_slice(), "byte {position}");
        }
    }
    // Truncation is always an error before the end of the encoded content.
    for len in 0..64 {
        assert!(
            super::front_code::decode(&block[..len]).is_err(),
            "{len} bytes"
        );
    }
}

/// Sorted, distinct byte strings over a small alphabet, so that neighbours
/// share prefixes. With `fixed_len`, every string has that length and the
/// data blocks use a stride value map; otherwise lengths vary and they use
/// an array value map.
fn sorted_byte_strings(fixed_len: Option<usize>) -> impl Strategy<Value = Vec<Vec<u8>>> {
    let lengths = match fixed_len {
        Some(len) => len..=len,
        None => 0..=48,
    };
    prop::collection::btree_set(prop::collection::vec(0u8..4, lengths), 3..800)
        .prop_map(|set| set.into_iter().collect())
}

/// Checks a front-coded one-column file of every other string in `strings`,
/// with the strings between them as seek targets.
fn check_front_coded_byte_keys(mut strings: Vec<Vec<u8>>, compression: Option<Compression>) {
    if strings.len() % 2 == 0 {
        strings.pop();
    }
    let n = strings.len() / 2;
    test_one_column(
        n,
        |row| {
            (
                strings[row * 2].clone(),
                strings[row * 2 + 1].clone(),
                strings[row * 2 + 2].clone(),
                (),
            )
        },
        front_coded(Parameters::default().with_compression(compression)),
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn front_coded_variable_length_keys_read_back(
        strings in sorted_byte_strings(None),
        snappy in any::<bool>(),
    ) {
        check_front_coded_byte_keys(strings, snappy.then_some(Compression::Snappy));
    }

    #[test]
    fn front_coded_fixed_length_keys_read_back(
        strings in (7usize..=9).prop_flat_map(|len| sorted_byte_strings(Some(len))),
    ) {
        check_front_coded_byte_keys(strings, None);
    }
}

/// Byte-string values with an `i64` weight, shaped like the merged index's
/// packed payloads: they vary in length, and each group's values are sorted.
struct ByteValues;

impl TwoColumns for ByteValues {
    type K0 = i64;
    type A0 = ();
    type K1 = Vec<u8>;
    type A1 = i64;

    fn n0() -> usize {
        2000
    }
    fn key0(row0: usize) -> Self::K0 {
        row0 as i64 * 4
    }
    fn near0(row0: usize) -> (Self::K0, Self::K0) {
        let key = Self::key0(row0);
        (key - 1, key + 1)
    }
    fn aux0(_row0: usize) -> Self::A0 {}

    fn n1(row0: usize) -> usize {
        1 + row0 % 3
    }
    /// The index of the value, a marker, and a filler whose length varies
    /// from 0 to 36 bytes, so values are not all the same size.
    fn key1(row0: usize, row1: usize) -> Self::K1 {
        let mut value = vec![0, row1 as u8, 0x80];
        value.resize(3 + (row0 * 5 + row1 * 7) % 37, 0xa5);
        value
    }
    fn near1(row0: usize, row1: usize) -> (Self::K1, Self::K1) {
        let value = Self::key1(row0, row1);
        let mut after = value.clone();
        after.push(0);
        (vec![0, row1 as u8, 0x7f], after)
    }
    fn aux1(row0: usize, row1: usize) -> Self::A1 {
        (row0 * 3 + row1) as i64 - 1000
    }
}

fn elided(parameters: Parameters) -> Parameters {
    parameters.with_elide_value_headers(true)
}

type TwoColumnReader = Reader<(
    &'static DynData,
    &'static DynData,
    (&'static DynData, &'static DynData, ()),
)>;

/// Writes the two-column file of `T` with `parameters` and returns its reader.
fn write_two_columns<T: TwoColumns>(
    parameters: Parameters,
) -> (TwoColumnReader, tempfile::TempDir) {
    write_two_columns_with_cache::<T>(parameters, test_buffer_cache)
}

/// [`write_two_columns`] with the writer and the reader on `cache`.
fn write_two_columns_with_cache<T: TwoColumns>(
    parameters: Parameters,
    cache: fn() -> Option<Arc<BufferCache>>,
) -> (TwoColumnReader, tempfile::TempDir) {
    let factories0 = Factories::<DynData, DynData>::new::<T::K0, T::A0>();
    let factories1 = Factories::<DynData, DynData>::new::<T::K1, T::A1>();
    let tempdir = tempdir().unwrap();
    let storage_backend = <dyn StorageBackend>::new(
        &StorageConfig {
            path: tempdir.path().to_string_lossy().to_string(),
            cache: Default::default(),
        },
        &StorageOptions::default(),
    )
    .unwrap();
    let mut writer = Writer2::new(
        &factories0,
        &factories1,
        cache,
        &*storage_backend,
        parameters,
        None,
    )
    .unwrap();
    for row0 in 0..T::n0() {
        for row1 in 0..T::n1(row0) {
            writer
                .write1((&T::key1(row0, row1), &T::aux1(row0, row1)))
                .unwrap();
        }
        writer.write0((&T::key0(row0), &T::aux0(row0))).unwrap();
    }
    let (reader, _filters) = writer.into_reader(BatchMetadata::default()).unwrap();
    reader.evict();
    (reader, tempdir)
}

#[test]
fn elided_value_headers_two_columns() {
    init_test_logger();
    for compression in [None, Some(Compression::Snappy), Some(Compression::Zstd)] {
        let parameters = elided(Parameters::default().with_compression(compression));
        test_two_columns::<ByteValues>(parameters.clone());
        test_two_columns_multifetch::<ByteValues>(parameters);
    }
}

#[test]
fn byte_values_are_unchanged_without_the_switch() {
    init_test_logger();
    test_two_columns::<ByteValues>(Parameters::default().with_compression(None));
    let (reader, _dir) =
        write_two_columns::<ByteValues>(Parameters::default().with_compression(None));
    assert_eq!(
        incompatible_features(&reader) & INCOMPATIBLE_FEATURE_ELIDED_VALUE_HEADERS,
        0
    );
    assert!(blocks_with_magic(&reader, ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC).is_empty());
}

#[test]
fn eliding_value_headers_shrinks_the_file_and_marks_it() {
    init_test_logger();
    let plain = Parameters::default().with_compression(None);
    let (unencoded, _dir) = write_two_columns::<ByteValues>(plain.clone());
    let (encoded, _dir2) = write_two_columns::<ByteValues>(elided(plain));

    assert_eq!(
        incompatible_features(&encoded) & INCOMPATIBLE_FEATURE_ELIDED_VALUE_HEADERS,
        INCOMPATIBLE_FEATURE_ELIDED_VALUE_HEADERS
    );
    // The two transforms have separate switches, magics, and feature bits.
    assert_eq!(
        incompatible_features(&encoded) & INCOMPATIBLE_FEATURE_FRONT_CODED_KEYS,
        0
    );
    assert!(front_coded_blocks(&encoded).is_empty());
    assert!(!blocks_with_magic(&encoded, ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC).is_empty());
    assert!(
        encoded.byte_size().unwrap() < unencoded.byte_size().unwrap(),
        "eliding must shrink the file: {} vs {} bytes",
        encoded.byte_size().unwrap(),
        unencoded.byte_size().unwrap()
    );
}

#[test]
fn front_coding_does_not_elide_value_headers() {
    init_test_logger();
    let (reader, _dir) =
        write_folded_keys(front_coded(Parameters::default().with_compression(None)));
    assert_eq!(
        incompatible_features(&reader) & INCOMPATIBLE_FEATURE_ELIDED_VALUE_HEADERS,
        0
    );
    assert!(blocks_with_magic(&reader, ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC).is_empty());
}

#[test]
fn only_byte_string_values_with_a_weight_are_elided() {
    init_test_logger();
    // The folded-keys file has byte-string keys with an empty auxiliary
    // value, and `i64` values with `i64` weights. Neither has the layout, so
    // the switch changes nothing.
    let (reader, _dir) = write_folded_keys(elided(Parameters::default().with_compression(None)));
    assert_eq!(
        incompatible_features(&reader) & INCOMPATIBLE_FEATURE_ELIDED_VALUE_HEADERS,
        0
    );
    assert!(blocks_with_magic(&reader, ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC).is_empty());
}

#[test]
fn corrupt_elided_value_blocks_fail_without_panicking() {
    init_test_logger();
    let (reader, _dir) =
        write_two_columns::<ByteValues>(elided(Parameters::default().with_compression(None)));
    let block = blocks_with_magic(&reader, ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC)
        .into_iter()
        .next()
        .unwrap();
    let original = super::front_code::decode(&block).unwrap();

    // Any single-byte change decodes to an error or, if it falls in padding
    // after the block, to the original block.
    for position in 4..block.len().min(2048) {
        let mut mutated = block.as_slice().to_vec();
        mutated[position] ^= 0x5a;
        if let Ok(decoded) = super::front_code::decode(&mutated) {
            assert_eq!(decoded.as_slice(), original.as_slice(), "byte {position}");
        }
    }
    for len in 0..64 {
        assert!(
            super::front_code::decode(&block[..len]).is_err(),
            "{len} bytes"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// Arbitrary bytes behind the elided-value magic never panic the decoder.
    #[test]
    fn arbitrary_elided_value_blocks_never_panic(
        body in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        let mut block = vec![0; 4];
        block.extend_from_slice(&ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC);
        block.extend_from_slice(&body);
        let _ = super::front_code::decode(&block);
    }

    /// Sorted byte strings of every length from 0 to 48 survive elision,
    /// including the empty string and strings that fill their padding.
    #[test]
    fn elided_variable_length_values_read_back(
        strings in sorted_byte_strings(None),
        snappy in any::<bool>(),
    ) {
        check_elided_byte_values(strings, snappy.then_some(Compression::Snappy));
    }
}

/// Writes `strings` as one group of a two-column file's value level, with
/// elision on, and reads them back with their weights.
fn check_elided_byte_values(strings: Vec<Vec<u8>>, compression: Option<Compression>) {
    let factories0 = Factories::<DynData, DynData>::new::<i64, ()>();
    let factories1 = Factories::<DynData, DynData>::new::<Vec<u8>, i64>();
    let tempdir = tempdir().unwrap();
    let storage_backend = <dyn StorageBackend>::new(
        &StorageConfig {
            path: tempdir.path().to_string_lossy().to_string(),
            cache: Default::default(),
        },
        &StorageOptions::default(),
    )
    .unwrap();
    let mut writer = Writer2::new(
        &factories0,
        &factories1,
        test_buffer_cache,
        &*storage_backend,
        elided(Parameters::default().with_compression(compression)),
        None,
    )
    .unwrap();
    for (index, string) in strings.iter().enumerate() {
        writer.write1((string, &(index as i64 - 7))).unwrap();
    }
    writer.write0((&0i64, &())).unwrap();
    let (reader, _filters) = writer.into_reader(BatchMetadata::default()).unwrap();
    reader.evict();

    let rows0 = reader.rows();
    let rows1 = rows0.nth(0).unwrap().next_column().unwrap();
    // SAFETY: the file was written with `Vec<u8>` values and `i64` weights.
    let mut cursor = unsafe { rows1.first() }.unwrap();
    for (index, string) in strings.iter().enumerate() {
        let found = cursor.key().unwrap().downcast_checked::<Vec<u8>>();
        assert_eq!(found, string, "value {index}");
        let mut weight = 0i64;
        unsafe { cursor.aux(weight.erase_mut()) }.unwrap();
        assert_eq!(weight, index as i64 - 7, "weight {index}");
        unsafe { cursor.move_next() }.unwrap();
    }
    assert!(!cursor.has_value());
}

/// Both disk encodings at once, as the merged index's files are written:
/// folded byte-string keys, then byte-string values with an `i64` weight.
/// `ROWS` is the number of keys, so that a test can pick where the last
/// blocks end.
struct FoldedKeysAndByteValues<const ROWS: usize>;

/// Enough rows for many blocks in each column.
type BothEncodingsRows = FoldedKeysAndByteValues<3000>;

impl<const ROWS: usize> TwoColumns for FoldedKeysAndByteValues<ROWS> {
    type K0 = Vec<u8>;
    type A0 = ();
    type K1 = Vec<u8>;
    type A1 = i64;

    fn n0() -> usize {
        ROWS
    }
    fn key0(row0: usize) -> Self::K0 {
        FoldedKeys::key0(row0)
    }
    fn near0(row0: usize) -> (Self::K0, Self::K0) {
        FoldedKeys::near0(row0)
    }
    fn aux0(_row0: usize) -> Self::A0 {}

    fn n1(row0: usize) -> usize {
        ByteValues::n1(row0)
    }
    fn key1(row0: usize, row1: usize) -> Self::K1 {
        ByteValues::key1(row0, row1)
    }
    fn near1(row0: usize, row1: usize) -> (Self::K1, Self::K1) {
        ByteValues::near1(row0, row1)
    }
    fn aux1(row0: usize, row1: usize) -> Self::A1 {
        ByteValues::aux1(row0, row1)
    }
}

thread_local! {
    static SWAPPABLE_CACHE: std::cell::RefCell<Arc<BufferCache>> =
        std::cell::RefCell::new(Arc::new(BufferCache::new(64 * 1024 * 1024)));
}

/// A buffer cache large enough to hold every block of a test file, which
/// [`drop_swappable_cache`] empties. `Reader::evict` does nothing outside a
/// runtime with eager eviction, and the writer leaves its blocks in the cache,
/// so a test that counts misses needs this.
fn swappable_cache() -> Option<Arc<BufferCache>> {
    Some(SWAPPABLE_CACHE.with(|cache| cache.borrow().clone()))
}

/// Empties [`swappable_cache`]: the next read of every block is a miss.
fn drop_swappable_cache() {
    SWAPPABLE_CACHE
        .with(|cache| *cache.borrow_mut() = Arc::new(BufferCache::new(64 * 1024 * 1024)));
}

/// Arm A's disk format: prefix-truncated keys and elided value headers.
fn both_encodings(parameters: Parameters) -> Parameters {
    elided(front_coded(parameters))
}

/// Writes the both-encodings file of `ROWS` keys, with the buffer cache empty
/// afterwards.
fn write_cold_both_encodings<const ROWS: usize>(
    compression: Option<Compression>,
) -> (TwoColumnReader, tempfile::TempDir) {
    let parameters = both_encodings(Parameters::default().with_compression(compression));
    let written =
        write_two_columns_with_cache::<FoldedKeysAndByteValues<ROWS>>(parameters, swappable_cache);
    drop_swappable_cache();
    written
}

/// Reads every block of both columns of `reader`, through the buffer cache.
fn read_both_columns_in_bulk<const ROWS: usize>(reader: &TwoColumnReader) {
    test_bulk_rows(
        reader.bulk_rows().unwrap(),
        Column0::<FoldedKeysAndByteValues<ROWS>>::new(),
    );
    test_bulk_rows(
        reader.bulk_rows().unwrap().next_column().unwrap(),
        Column1::<FoldedKeysAndByteValues<ROWS>>::new(),
    );
}

/// The block expansions that `f` makes on this thread, in total.
fn expansions_during(f: impl FnOnce()) -> BlockExpansions {
    let earlier = BlockExpansions::current();
    f();
    BlockExpansions::current().since(earlier)
}

/// Every cursor, filter, and multifetch test, with both encodings on, under
/// each compression the single-encoding tests use, reading a file whose
/// blocks are all misses. The key column must expand prefix-truncated blocks
/// and the value column elided ones.
#[test]
fn both_encodings_two_columns() {
    init_test_logger();
    for compression in [None, Some(Compression::Snappy), Some(Compression::Zstd)] {
        let parameters = both_encodings(Parameters::default().with_compression(compression));

        // The cursor tests cover forward, reverse, and exact seeks, and they
        // run the Bloom and key-range probes.
        let expanded = expansions_during(|| {
            test_two_columns_with_cache::<BothEncodingsRows>(
                parameters.clone(),
                swappable_cache,
                drop_swappable_cache,
            );
        });
        assert!(expanded.prefix_truncated_blocks > 0, "{compression:?}");
        assert!(expanded.elided_blocks > 0, "{compression:?}");

        let expanded = expansions_during(|| {
            test_two_columns_multifetch_with_cache::<BothEncodingsRows>(
                parameters.clone(),
                swappable_cache,
                drop_swappable_cache,
            );
        });
        assert!(expanded.prefix_truncated_blocks > 0, "{compression:?}");
        assert!(expanded.elided_blocks > 0, "{compression:?}");

        let (reader, _dir) = write_cold_both_encodings::<3000>(compression);
        assert_eq!(
            incompatible_features(&reader)
                & (INCOMPATIBLE_FEATURE_FRONT_CODED_KEYS
                    | INCOMPATIBLE_FEATURE_ELIDED_VALUE_HEADERS),
            INCOMPATIBLE_FEATURE_FRONT_CODED_KEYS | INCOMPATIBLE_FEATURE_ELIDED_VALUE_HEADERS,
            "{compression:?}"
        );
        // Each column holds its own encoding: reading one row of a column
        // expands one block of that column's encoding and none of the other.
        let rows0 = reader.rows();
        let keys = expansions_during(|| {
            rows0.nth(5).unwrap();
        });
        assert_eq!(keys.prefix_truncated_blocks, 1, "{compression:?}");
        assert_eq!(keys.elided_blocks, 0, "{compression:?}");
        let values = expansions_during(|| {
            let rows1 = rows0.nth(5).unwrap().next_column().unwrap();
            // SAFETY: the file was written with `Vec<u8>` values and `i64` weights.
            unsafe { rows1.first() }.unwrap();
        });
        assert_eq!(values.prefix_truncated_blocks, 0, "{compression:?}");
        assert_eq!(values.elided_blocks, 1, "{compression:?}");
    }
}

/// With no compression the blocks sit on disk as written, so their magics
/// show that the file holds both kinds.
#[test]
fn both_encodings_put_both_magics_on_disk() {
    init_test_logger();
    let (reader, _dir) = write_cold_both_encodings::<3000>(None);
    assert!(!front_coded_blocks(&reader).is_empty());
    assert!(!blocks_with_magic(&reader, ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC).is_empty());
}

/// A miss expands the block, in full, once; a hit expands nothing; a block
/// written in no encoding expands nothing.
#[test]
fn a_cache_miss_expands_one_block_and_a_hit_none() {
    init_test_logger();
    for compression in [None, Some(Compression::Snappy), Some(Compression::Zstd)] {
        let (reader, _dir) = write_cold_both_encodings::<3000>(compression);
        let rows0 = reader.rows();

        let miss = expansions_during(|| {
            rows0.nth(5).unwrap();
        });
        assert_eq!(miss.prefix_truncated_blocks, 1, "{compression:?}");
        assert!(
            miss.prefix_truncated_expanded_bytes > miss.prefix_truncated_encoded_bytes,
            "{compression:?}: {miss:?}"
        );
        assert_eq!(miss.elided_blocks, 0);

        let hit = expansions_during(|| {
            rows0.nth(5).unwrap();
        });
        assert_eq!(hit, BlockExpansions::default(), "{compression:?}");

        // Once the file's blocks are all cached, a whole read expands nothing.
        read_both_columns_in_bulk::<3000>(&reader);
        let warm = expansions_during(|| read_both_columns_in_bulk::<3000>(&reader));
        assert_eq!(warm, BlockExpansions::default(), "{compression:?}");

        // Emptying the cache makes the next read a miss again.
        drop_swappable_cache();
        let again = expansions_during(|| {
            rows0.nth(5).unwrap();
        });
        assert_eq!(again.prefix_truncated_blocks, 1, "{compression:?}");
    }

    let (plain, _dir) = write_two_columns_with_cache::<BothEncodingsRows>(
        Parameters::default().with_compression(None),
        swappable_cache,
    );
    drop_swappable_cache();
    let unencoded = expansions_during(|| read_both_columns_in_bulk::<3000>(&plain));
    assert_eq!(unencoded, BlockExpansions::default());
}

/// A block's expansion is charged to the read owner that misses, and to that
/// owner alone.
#[test]
fn a_block_expansion_is_charged_to_the_read_owner() {
    init_test_logger();
    let (reader, _dir) = write_cold_both_encodings::<3000>(None);
    let rows0 = reader.rows();
    let query = BlockExpansions::current_for(Component::Query);
    let index = BlockExpansions::current_for(Component::MergedIndex);
    with_read_owner(Component::MergedIndex, || {
        rows0.nth(5).unwrap();
    });
    assert_eq!(BlockExpansions::current_for(Component::Query), query);
    let charged = BlockExpansions::current_for(Component::MergedIndex).since(index);
    assert_eq!(charged.prefix_truncated_blocks, 1);
}

/// The number of keys at which the last block of a column is too small to save
/// a sector when encoded, so that, with no compression, the file holds encoded
/// blocks and blocks that fell back to the plain layout. It depends on the
/// block sizing of the writer and on `FoldedKeys` and `ByteValues`; the test
/// below fails if it drifts.
const MIXED_ROWS: usize = 250;

/// A file whose last block saves no whole sector when encoded keeps that
/// block as it is, next to the encoded ones, and reads back whole. A cold
/// read expands each encoded block once and no other.
#[test]
fn a_file_mixing_encoded_and_fallback_blocks_reads_back() {
    init_test_logger();
    let (reader, _dir) = write_cold_both_encodings::<MIXED_ROWS>(None);
    let key_blocks = front_coded_blocks(&reader).len();
    let value_blocks = blocks_with_magic(&reader, ELIDED_VALUE_HEADERS_DATA_BLOCK_MAGIC).len();
    let plain_blocks = blocks_with_magic(&reader, DATA_BLOCK_MAGIC).len();
    assert!(key_blocks > 0 && value_blocks > 0);
    assert!(plain_blocks > 0, "no block fell back to the plain layout");

    let expanded = expansions_during(|| read_both_columns_in_bulk::<MIXED_ROWS>(&reader));
    assert_eq!(expanded.prefix_truncated_blocks, key_blocks as u64);
    assert_eq!(expanded.elided_blocks, value_blocks as u64);

    // The cursor, filter, and multifetch tests read the same layout.
    let parameters = both_encodings(Parameters::default().with_compression(None));
    test_two_columns_with_cache::<FoldedKeysAndByteValues<MIXED_ROWS>>(
        parameters.clone(),
        swappable_cache,
        drop_swappable_cache,
    );
    test_two_columns_multifetch_with_cache::<FoldedKeysAndByteValues<MIXED_ROWS>>(
        parameters,
        swappable_cache,
        drop_swappable_cache,
    );
}

/// Writes `keys` as a batch with a storage-resident filter and returns the
/// batch's path and the filter the writer handed back.
fn write_u32_batch_with_filter(dir: &str, keys: &[u32]) -> (StoragePath, Option<BatchKeyFilter>) {
    let factories = Factories::<DynData, DynData>::new::<u32, ()>();
    let storage_backend = backend_at(dir);
    let mut writer = Writer1::new(
        &factories,
        test_buffer_cache,
        &*storage_backend,
        Parameters::default(),
        FilterPlan::<DynData>::decide_filter(None, keys.len()),
    )
    .unwrap();
    for key in keys {
        writer.write0((key, &())).unwrap();
    }
    let tmp_path = writer.path().clone();
    let (_file_handle, filter, _bounds) = writer.close(BatchMetadata::default()).unwrap();
    let stable_path = StoragePath::from("batch.feldera".to_string());
    let content = storage_backend.read(&tmp_path).unwrap();
    storage_backend
        .write(&stable_path, (*content).clone())
        .unwrap();
    (stable_path, filter)
}

/// A 64 MiB cache: its 256 shards of 256 KiB each hold a filter partition
/// with room to spare. ([`test_buffer_cache`]'s shards are 4 KiB, smaller than
/// a partition with its bookkeeping, so it never keeps one.)
fn large_test_buffer_cache() -> Option<Arc<BufferCache>> {
    thread_local! {
        static BUFFER_CACHE: Arc<BufferCache> = Arc::new(BufferCache::new(64 * 1024 * 1024));
    }
    Some(BUFFER_CACHE.with(|cache| cache.clone()))
}

/// A 2 MiB cache: shards of 8 KiB, one partition each.
fn small_test_buffer_cache() -> Option<Arc<BufferCache>> {
    thread_local! {
        static BUFFER_CACHE: Arc<BufferCache> = Arc::new(BufferCache::new(2 * 1024 * 1024));
    }
    Some(BUFFER_CACHE.with(|cache| cache.clone()))
}

/// The even keys `0, 2, ..., 2 * (n - 1)`: every odd key in between is in
/// range but absent, so only the membership filter can reject it.
fn even_keys(n: u32) -> Vec<u32> {
    (0..n).map(|k| k * 2).collect()
}

/// A storage-resident filter is written as partitions, read back as a handle
/// with nothing loaded, and loads exactly one partition per probe that misses
/// the cache.
#[test]
fn storage_resident_filter_reads_one_partition_per_probe() {
    init_test_logger();
    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    with_filter_options(1e-4, FilterResidency::Storage, move || {
        let keys = even_keys(20_000);
        let (path, written) = write_u32_batch_with_filter(&dir, &keys);
        assert!(
            matches!(written, Some(BatchKeyFilter::PartitionedStored(_))),
            "the writer hands the new batch a stored filter, not its bits"
        );

        let (filters, magic, features) =
            open_u32_batch_with_cache(&dir, &path, large_test_buffer_cache);
        assert_eq!(magic, Some(PARTITIONED_BLOOM_FILTER_BLOCK_MAGIC));
        assert_ne!(features & INCOMPATIBLE_FEATURE_PARTITIONED_FILTERS, 0);
        assert_eq!(filters.membership_filter_kind(), FilterKind::Bloom);

        let before = filters.stats().membership_filter;
        assert!(
            before.size_byte < 1024,
            "{} bytes memory-resident",
            before.size_byte
        );
        assert!(before.stored_byte >= PARTITION_BYTES);
        assert_eq!(before.partition_loads + before.partition_cache_hits, 0);

        for key in &keys {
            assert!(filters.maybe_contains_key(key as &DynData, None));
        }
        // The odd keys below the largest stored key: in range, so the range
        // filter passes them on to the membership filter.
        let absent: Vec<u32> = keys[..keys.len() - 1].iter().map(|key| key + 1).collect();
        let rejected = absent
            .iter()
            .filter(|key| !filters.maybe_contains_key(*key as &DynData, None))
            .count();
        assert!(
            rejected * 100 >= absent.len() * 99,
            "only {rejected} of {} absent keys rejected",
            absent.len()
        );

        let after = filters.stats().membership_filter;
        let probes = after.hits + after.misses;
        assert_eq!(probes, keys.len() + absent.len());
        assert_eq!(after.partition_loads + after.partition_cache_hits, probes);
        // The whole filter fits the test cache, so each partition is read once.
        assert_eq!(after.partition_loads, after.stored_byte / PARTITION_BYTES);
    });
}

/// A filter larger than the cache has its partitions evicted, and a probe
/// reads an evicted partition again and answers as before.
#[test]
fn storage_resident_filter_survives_eviction() {
    init_test_logger();
    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    with_filter_options(1e-4, FilterResidency::Storage, move || {
        // About 3.6 MB of filter, against a 2 MiB cache.
        let keys = even_keys(1_500_000);
        let (path, _) = write_u32_batch_with_filter(&dir, &keys);
        let (filters, _, _) = open_u32_batch_with_cache(&dir, &path, small_test_buffer_cache);
        let partitions = filters.stats().membership_filter.stored_byte / PARTITION_BYTES;
        assert!(partitions * PARTITION_BYTES > 2 * 1024 * 1024);
        // A tenth of the keys, in order: they hash to partitions at random, so
        // the probes keep evicting partitions and reading them back.
        for key in keys.iter().step_by(10) {
            assert!(filters.maybe_contains_key(key as &DynData, None));
        }
        let stats = filters.stats().membership_filter;
        assert!(
            stats.partition_cache_hits > 0,
            "the cache kept no partition"
        );
        assert!(
            stats.partition_loads > partitions,
            "{} loads of {partitions} partitions: nothing was evicted and reread",
            stats.partition_loads
        );
    });
}

/// A file written with a memory-resident filter still loads it whole under
/// storage residency: the setting decides how new files are written.
#[test]
fn memory_resident_file_loads_under_storage_residency() {
    init_test_logger();
    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    let keys = even_keys(2_000);
    {
        let (dir, keys) = (dir.clone(), keys.clone());
        with_filter_options(1e-4, FilterResidency::Memory, move || {
            write_u32_batch(&dir, &keys);
        });
    }
    with_filter_options(1e-4, FilterResidency::Storage, move || {
        let path = StoragePath::from("batch.feldera".to_string());
        let (filters, magic, _) = open_u32_batch(&dir, &path);
        assert_eq!(magic, Some(MODULAR_BLOOM_FILTER_BLOCK_MAGIC));
        let stats = filters.stats().membership_filter;
        assert!(stats.size_byte > 2_000);
        assert_eq!(stats.stored_byte, 0);
        for key in &keys {
            assert!(filters.maybe_contains_key(key as &DynData, None));
        }
    });
}

/// A partition that fails its checksum makes the filter answer "might be
/// present", so a corrupt filter can cost a lookup but never lose a key.
#[test]
fn corrupt_partition_admits_every_key() {
    init_test_logger();
    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    with_filter_options(1e-4, FilterResidency::Storage, move || {
        let keys = even_keys(2_000);
        let (path, _) = write_u32_batch_with_filter(&dir, &keys);
        let backend = backend_at(&dir);
        let mut content = (*backend.read(&path).unwrap()).clone();
        // The first partition starts at the first sector after the data, so
        // corrupt every partition by flipping a bit in each 4 KiB block that
        // carries the partition magic.
        let mut corrupted = 0;
        let mut offset = 0;
        while offset + PARTITION_BYTES <= content.len() {
            if content[offset + 4..offset + 8] == *b"LFPP" {
                content[offset + 100] ^= 1;
                corrupted += 1;
                offset += PARTITION_BYTES;
            } else {
                offset += 512;
            }
        }
        assert!(corrupted > 0);
        backend.write(&path, content).unwrap();
        let (filters, _, _) = open_u32_batch(&dir, &path);
        // In-range absent keys, which only the membership filter could reject.
        for key in &keys[..keys.len() - 1] {
            assert!(filters.maybe_contains_key(&(*key + 1) as &DynData, None));
        }
    });
}

/// A rate of one writes no filter under storage residency either.
#[test]
fn storage_residency_with_a_rate_of_one_writes_no_filter() {
    init_test_logger();
    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    with_filter_options(1.0, FilterResidency::Storage, move || {
        let (path, written) = write_u32_batch_with_filter(&dir, &even_keys(100));
        assert!(written.is_none());
        let (filters, magic, _) = open_u32_batch(&dir, &path);
        assert_eq!(magic, None);
        assert_eq!(filters.membership_filter_kind(), FilterKind::None);
    });
}

type U32Reader = Reader<(&'static DynData, &'static DynData, ())>;

/// Writes `keys` through `large_test_buffer_cache` and returns a reader on the file just
/// written, which shares its cache entries.
fn write_u32_file_through_large_cache(dir: &str, keys: &[u32]) -> U32Reader {
    let factories = Factories::<DynData, DynData>::new::<u32, ()>();
    let storage_backend = backend_at(dir);
    let mut writer = Writer1::new(
        &factories,
        large_test_buffer_cache,
        &*storage_backend,
        Parameters::default(),
        FilterPlan::<DynData>::decide_filter(None, keys.len()),
    )
    .unwrap();
    for key in keys {
        writer.write0((key, &())).unwrap();
    }
    let (reader, _filters) = writer.into_reader(BatchMetadata::default()).unwrap();
    reader
}

/// Reads every row of `reader`, block by block.
fn read_every_row(reader: &U32Reader) {
    let mut bulk = reader.bulk_rows().unwrap();
    while !bulk.at_eof() {
        bulk.wait().unwrap();
        bulk.step();
    }
}

fn cache_hits(reader: &U32Reader) -> u64 {
    reader
        .cache_stats()
        .0
        .values()
        .map(|accesses| accesses[CacheAccess::Hit].count)
        .sum()
}

/// Under `NoFill` the writer inserts no data or index block and the reader
/// inserts none after a miss, but the reader still uses a block that is cached.
#[test]
fn no_fill_inserts_no_block_yet_hits_a_cached_one() {
    init_test_logger();
    let tempdir = tempdir().unwrap();
    let dir = tempdir.path().to_string_lossy().to_string();
    with_filter_options(1.0, FilterResidency::Memory, move || {
        let keys = even_keys(20_000);
        let occupancy = || large_test_buffer_cache().unwrap().occupancy().0;

        // A file written under `Fill` leaves its blocks in the cache, and a read of it
        // under `NoFill` hits them without changing the occupancy.
        let start = occupancy();
        let cached = write_u32_file_through_large_cache(&dir, &keys);
        let after_cached_write = occupancy();
        let filled_by_write = after_cached_write - start;
        assert!(filled_by_write > 10_000, "{filled_by_write} bytes cached");
        with_cache_fill(CacheFill::NoFill, || read_every_row(&cached));
        assert!(cache_hits(&cached) > 0, "a cached block was not used");
        assert_eq!(occupancy(), after_cached_write);

        // A file written under `NoFill` caches no block. Only the trailer, which keeps
        // today's path, enters the cache.
        let uncached = with_cache_fill(CacheFill::NoFill, || {
            write_u32_file_through_large_cache(&dir, &keys)
        });
        let after_uncached_write = occupancy();
        assert!(
            (after_uncached_write - after_cached_write) * 10 < filled_by_write,
            "NoFill write cached {} bytes, Fill {filled_by_write}",
            after_uncached_write - after_cached_write
        );

        // A read of it under `NoFill` misses and inserts nothing.
        let hits_before = cache_hits(&uncached);
        with_cache_fill(CacheFill::NoFill, || read_every_row(&uncached));
        assert_eq!(cache_hits(&uncached), hits_before);
        assert_eq!(occupancy(), after_uncached_write);

        // The same read under `Fill` inserts the blocks it misses.
        read_every_row(&uncached);
        assert!(occupancy() - after_uncached_write > 10_000);
    });
}
