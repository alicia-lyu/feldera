//! What the view tests share: index rows, published transactions, and a
//! brute-force evaluation of every view over a state of the index.

use std::{collections::BTreeMap, sync::Arc};

use dbsp::{
    dynamic::{DowncastTrait, DynData},
    trace::{
        merged_index::{MergedIndexBatch, SourceSnapshot},
        BatchReader as DynamicBatchReader, BatchReaderFactories, Cursor, OrdIndexedWSetFactories,
        WithSnapshot,
    },
    typed_batch::{BatchReader, SpineSnapshot, TypedBatch},
    utils::{Tup2, Tup8},
    DBData, DynZWeight, OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use crate::{
    build_batch,
    mip_deltas::{unfold_line, unfold_part, LineRow, PartColumns, PartNode},
    Key, LineitemByPartkeySuppkeyOrderkeyLinenumberKey,
    LineitemByPartkeySuppkeyOrderkeyLinenumberPayload, PartByPartkeyKey, PartByPartkeyPayload,
    PartsuppByPartkeySuppkeyKey, PartsuppByPartkeySuppkeyPayload, Payload, StoredPayload,
};

/// A row of a run: a key, its payload, and a weight.
pub(crate) type SourceRow = (Key, Payload, i64);

/// A part's `p_container` and `p_size`, which V19's predicate tests.
pub(crate) type Package = (&'static str, i32);
/// A line item's `l_shipinstruct` and `l_shipmode`, which V19's predicate tests.
pub(crate) type Shipping = (&'static str, &'static str);

/// A package and a shipping that V19 keeps.
pub(crate) const SMALL_BOX: Package = ("SM BOX", 5);
pub(crate) const BY_AIR: Shipping = ("DELIVER IN PERSON", "AIR");

pub(crate) fn part_in(
    partkey: i64,
    part_type: &str,
    (container, size): Package,
    weight: i64,
) -> SourceRow {
    (
        Key::PartByPartkey(PartByPartkeyKey { partkey }),
        Payload::PartByPartkey(PartByPartkeyPayload {
            p_brand: "Brand#12".into(),
            p_type: part_type.into(),
            p_size: size,
            p_container: container.into(),
        }),
        weight,
    )
}

/// A part that V19 keeps.
pub(crate) fn part(partkey: i64, part_type: &str, weight: i64) -> SourceRow {
    part_in(partkey, part_type, SMALL_BOX, weight)
}

pub(crate) fn partsupp(partkey: i64, suppkey: i64, available: i32, weight: i64) -> SourceRow {
    (
        Key::PartsuppByPartkeySuppkey(PartsuppByPartkeySuppkeyKey { partkey, suppkey }),
        Payload::PartsuppByPartkeySuppkey(PartsuppByPartkeySuppkeyPayload {
            ps_availqty: available,
        }),
        weight,
    )
}

/// A line item's key: `(l_partkey, l_suppkey, l_orderkey, l_linenumber)`.
pub(crate) type LinePath = (i64, i64, i64, i32);

pub(crate) fn line_by(
    (partkey, suppkey, orderkey, linenumber): LinePath,
    price: i128,
    (instruction, mode): Shipping,
    weight: i64,
) -> SourceRow {
    (
        Key::LineitemByPartkeySuppkeyOrderkeyLinenumber(
            LineitemByPartkeySuppkeyOrderkeyLinenumberKey {
                partkey,
                suppkey,
                orderkey,
                linenumber,
            },
        ),
        Payload::LineitemByPartkeySuppkeyOrderkeyLinenumber(
            LineitemByPartkeySuppkeyOrderkeyLinenumberPayload {
                l_quantity: SqlDecimal::new(700, 2).unwrap(),
                l_extendedprice: SqlDecimal::new(price, 2).unwrap(),
                l_discount: SqlDecimal::new(4, 2).unwrap(),
                l_shipdate: Date::from_days(30),
                l_shipinstruct: instruction.into(),
                l_shipmode: mode.into(),
            },
        ),
        weight,
    )
}

/// A line item that V19 keeps.
pub(crate) fn line(path: LinePath, price: i128, weight: i64) -> SourceRow {
    line_by(path, price, BY_AIR, weight)
}

/// `row` as the readers of the parts hold it.
pub(crate) fn part_row((key, payload, weight): SourceRow) -> (PartNode, PartColumns, i64) {
    let (node, columns) = unfold_part(&key, &payload).unwrap();
    (node, columns, weight)
}

/// `row` as the readers of the line items hold it.
pub(crate) fn line_row((key, payload, weight): SourceRow) -> (PartNode, LineRow, i64) {
    let (node, columns) = unfold_line(&key, &payload).unwrap();
    (node, columns, weight)
}

/// `Old`, as runs of `batches`.
pub(crate) fn source(batches: Vec<Vec<SourceRow>>) -> SourceSnapshot {
    let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
        Vec<u8>,
        StoredPayload,
        i64,
    >();
    SourceSnapshot::with_batches(&factories, batches.into_iter().map(run).collect())
}

/// One run of `rows`.
pub(crate) fn run(rows: Vec<SourceRow>) -> Arc<MergedIndexBatch> {
    Arc::new(build_batch(rows).unwrap())
}

/// A circuit delta of `rows`.
pub(crate) fn delta<K: DBData, V: DBData>(
    rows: Vec<(K, V, i64)>,
) -> SpineSnapshot<OrdIndexedZSet<K, V>> {
    let batch = OrdIndexedZSet::from_tuples(
        (),
        rows.into_iter()
            .map(|(k, v, w)| Tup2(Tup2(k, v), w))
            .collect(),
    );
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

/// The rows of `batch` with nonzero weights.
pub(crate) fn tuples<K: DBData, V: DBData>(
    batch: &impl BatchReader<Key = K, Val = V, DynR = DynZWeight, Time = ()>,
) -> Vec<(K, V, i64)> {
    let mut cursor = batch.inner().cursor();
    let mut rows = Vec::new();
    while cursor.key_valid() {
        while cursor.val_valid() {
            let weight = **cursor.weight();
            if weight != 0 {
                rows.push((
                    cursor.key().downcast_checked::<K>().clone(),
                    cursor.val().downcast_checked::<V>().clone(),
                    weight,
                ));
            }
            cursor.step_val();
        }
        cursor.step_key();
    }
    rows
}

// ---- The views by brute force ----

/// A state of the index: net weights, no zeros.
pub(crate) type State = BTreeMap<(Key, Payload), i64>;

/// The summed weight of each `(key, payload)` over `runs`, zero sums dropped.
pub(crate) fn consolidated(runs: &[Vec<SourceRow>]) -> State {
    let rows = runs.iter().flatten().cloned();
    summed(rows.map(|(key, payload, weight)| ((key, payload), weight)))
}

/// The summed weight of each row, zero sums dropped.
pub(crate) fn summed<T: Ord>(rows: impl IntoIterator<Item = (T, i64)>) -> BTreeMap<T, i64> {
    let mut sums = BTreeMap::new();
    for (row, weight) in rows {
        *sums.entry(row).or_insert(0) += weight;
    }
    sums.retain(|_, weight| *weight != 0);
    sums
}

/// `after - before`, zeros dropped.
pub(crate) fn difference<T: Ord + Clone>(
    after: &BTreeMap<T, i64>,
    before: &BTreeMap<T, i64>,
) -> BTreeMap<T, i64> {
    let negated = before.iter().map(|(row, weight)| (row.clone(), -weight));
    summed(after.clone().into_iter().chain(negated))
}

/// The parts of a state, in the readers' form and order.
pub(crate) fn parts_of(state: &State) -> Vec<(PartNode, PartColumns, i64)> {
    in_reader_order(state, |key| matches!(key, Key::PartByPartkey(_)), part_row)
}

/// The line items of a state, in the readers' form and order.
pub(crate) fn lines_of(state: &State) -> Vec<(PartNode, LineRow, i64)> {
    in_reader_order(
        state,
        |key| matches!(key, Key::LineitemByPartkeySuppkeyOrderkeyLinenumber(_)),
        line_row,
    )
}

fn in_reader_order<V: Ord>(
    state: &State,
    is_wanted: impl Fn(&Key) -> bool,
    row: impl Fn(SourceRow) -> (PartNode, V, i64),
) -> Vec<(PartNode, V, i64)> {
    let mut rows: Vec<_> = state
        .iter()
        .filter(|((key, _), _)| is_wanted(key))
        .map(|((key, payload), weight)| row((key.clone(), payload.clone(), *weight)))
        .collect();
    rows.sort();
    rows
}

/// A row of either view in the tests: the part's key, its columns that a view
/// reads (`p_type`, `p_brand`, `p_container`), and the line item's path below
/// the part and its price.
pub(crate) type ViewRow =
    Tup8<i64, SqlString, SqlString, SqlString, i64, i64, i32, SqlDecimal<15, 2>>;

pub(crate) fn view_row(part: &PartNode, line: &LineRow, columns: &PartColumns) -> ViewRow {
    Tup8(
        part.0,
        columns.0.clone(),
        columns.1.clone(),
        columns.3.clone(),
        line.0,
        line.1,
        line.2,
        line.3,
    )
}

/// `lines ⋈ parts` on `partkey` by nested loops, keeping the pairs that
/// `keeps` accepts.
pub(crate) fn join(
    lines: &[(PartNode, LineRow, i64)],
    parts: &[(PartNode, PartColumns, i64)],
    keeps: fn(&LineRow, &PartColumns) -> bool,
) -> BTreeMap<ViewRow, i64> {
    let pairs = lines
        .iter()
        .flat_map(|line| parts.iter().map(move |part| (line, part)));
    summed(
        pairs
            .filter(|(line, part)| line.0 == part.0 && keeps(&line.1, &part.1))
            .map(|(line, part)| (view_row(&line.0, &line.1, &part.1), line.2 * part.2)),
    )
}

/// V14 keeps every pair.
pub(crate) fn v14_keeps(_line: &LineRow, _part: &PartColumns) -> bool {
    true
}

/// V19's constant predicates, written apart from the library's
/// ([`crate::q19`]).
pub(crate) fn v19_keeps(line: &LineRow, part: &PartColumns) -> bool {
    v19_keeps_line(line) && v19_keeps_part(part)
}

pub(crate) fn v19_keeps_line(line: &LineRow) -> bool {
    matches!(
        (line.7.str(), line.8.str()),
        ("DELIVER IN PERSON", "AIR" | "AIR REG")
    )
}

pub(crate) fn v19_keeps_part(part: &PartColumns) -> bool {
    let largest_size = match part.3.str().split_once(' ') {
        Some(("SM", "CASE" | "BOX" | "PACK" | "PKG")) => 5,
        Some(("MED", "BAG" | "BOX" | "PKG" | "PACK")) => 10,
        Some(("LG", "CASE" | "BOX" | "PACK" | "PKG")) => 15,
        _ => return false,
    };
    part.2 >= 1 && part.2 <= largest_size
}

/// `view`'s rows over a state.
pub(crate) fn evaluate(
    state: &State,
    keeps: fn(&LineRow, &PartColumns) -> bool,
) -> BTreeMap<ViewRow, i64> {
    join(&lines_of(state), &parts_of(state), keeps)
}
