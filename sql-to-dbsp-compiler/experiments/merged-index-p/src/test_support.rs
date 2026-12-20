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
    utils::{Tup2, Tup4, Tup6, Tup8, Tup9},
    DBData, DynZWeight, OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use crate::{
    build_batch,
    mip_deltas::{
        unfold_line, unfold_part, unfold_supply, LineRow, PartColumns, PartNode, SupplyRow,
    },
    q17::JoinedPart,
    q9::{PricedPart, SoldLine, SupplyNode},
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

/// A part of `part_type`, whose name is derived from the type so that a change of
/// type is a change of name too.
pub(crate) fn part_in(
    partkey: i64,
    part_type: &str,
    (container, size): Package,
    weight: i64,
) -> SourceRow {
    (
        Key::PartByPartkey(PartByPartkeyKey { partkey }),
        Payload::PartByPartkey(PartByPartkeyPayload {
            p_name: format!("{part_type} name").as_str().into(),
            p_mfgr: format!("{part_type} maker").as_str().into(),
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
            ps_supplycost: SqlDecimal::new(i128::from(available), 2).unwrap(),
        }),
        weight,
    )
}

/// A line item's key: `(l_partkey, l_suppkey, l_orderkey, l_linenumber)`.
pub(crate) type LinePath = (i64, i64, i64, i32);

/// A line item of `quantity` and `price`, in hundredths, at a discount of 4 %.
fn line_item(
    (partkey, suppkey, orderkey, linenumber): LinePath,
    quantity: i128,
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
                l_quantity: SqlDecimal::new(quantity, 2).unwrap(),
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

pub(crate) fn line_by(path: LinePath, price: i128, shipping: Shipping, weight: i64) -> SourceRow {
    line_item(path, 700, price, shipping, weight)
}

/// A line item of `quantity` hundredths, which V17's average and predicate read.
pub(crate) fn line_of(path: LinePath, quantity: i128, weight: i64) -> SourceRow {
    line_item(path, quantity, 1_000, BY_AIR, weight)
}

/// `line_of` at another discount, in hundredths, which V9 and V14 read.
pub(crate) fn discounted_line_of(
    path: LinePath,
    quantity: i128,
    discount: i128,
    weight: i64,
) -> SourceRow {
    let (key, mut payload, weight) = line_of(path, quantity, weight);
    if let Payload::LineitemByPartkeySuppkeyOrderkeyLinenumber(line) = &mut payload {
        line.l_discount = SqlDecimal::new(discount, 2).unwrap();
    }
    (key, payload, weight)
}

/// A line item that V19 keeps.
pub(crate) fn line(path: LinePath, price: i128, weight: i64) -> SourceRow {
    line_by(path, price, BY_AIR, weight)
}

/// A supply of `cost` hundredths and five available.
pub(crate) fn partsupp_at(partkey: i64, suppkey: i64, cost: i128, weight: i64) -> SourceRow {
    (
        Key::PartsuppByPartkeySuppkey(PartsuppByPartkeySuppkeyKey { partkey, suppkey }),
        Payload::PartsuppByPartkeySuppkey(PartsuppByPartkeySuppkeyPayload {
            ps_availqty: 5,
            ps_supplycost: SqlDecimal::new(cost, 2).unwrap(),
        }),
        weight,
    )
}

/// `row` as the readers of the parts hold it.
pub(crate) fn part_row((key, payload, weight): SourceRow) -> (PartNode, PartColumns, i64) {
    let (node, columns) = unfold_part(&key, &payload).unwrap();
    (node, columns, weight)
}

/// `row` as the readers of the supplies hold it.
pub(crate) fn supply_row((key, payload, weight): SourceRow) -> (PartNode, SupplyRow, i64) {
    let (node, columns) = unfold_supply(&key, &payload).unwrap();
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

/// The supplies of a state, in the readers' form and order.
pub(crate) fn supplies_of(state: &State) -> Vec<(PartNode, SupplyRow, i64)> {
    in_reader_order(
        state,
        |key| matches!(key, Key::PartsuppByPartkeySuppkey(_)),
        supply_row,
    )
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

/// A row of V14 or V19 in the tests: the part's key, its columns that a view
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

/// A row of V20 in the tests: `(p_partkey, p_name, ps_suppkey, ps_availqty)`.
pub(crate) type SupplyViewRow = Tup4<i64, SqlString, i64, i32>;

pub(crate) fn supply_view_row(
    part: &PartNode,
    supply: &SupplyRow,
    columns: &PartColumns,
) -> SupplyViewRow {
    Tup4(part.0, columns.4.clone(), supply.0, supply.1)
}

/// `children ⋈ parts` on `partkey` by nested loops: `row` of each pair that
/// `keeps` accepts.
fn nested_loops<C, R: Ord>(
    children: &[(PartNode, C, i64)],
    parts: &[(PartNode, PartColumns, i64)],
    keeps: fn(&C, &PartColumns) -> bool,
    row: fn(&PartNode, &C, &PartColumns) -> R,
) -> BTreeMap<R, i64> {
    let pairs = children
        .iter()
        .flat_map(|child| parts.iter().map(move |part| (child, part)));
    summed(
        pairs
            .filter(|(child, part)| child.0 == part.0 && keeps(&child.1, &part.1))
            .map(|(child, part)| (row(&child.0, &child.1, &part.1), child.2 * part.2)),
    )
}

/// `lines ⋈ parts` on `partkey`, keeping the pairs that `keeps` accepts.
pub(crate) fn join(
    lines: &[(PartNode, LineRow, i64)],
    parts: &[(PartNode, PartColumns, i64)],
    keeps: fn(&LineRow, &PartColumns) -> bool,
) -> BTreeMap<ViewRow, i64> {
    nested_loops(lines, parts, keeps, view_row)
}

/// V20's join, `supplies ⋈ parts` on `partkey`, which keeps every pair.
pub(crate) fn join_supplies(
    supplies: &[(PartNode, SupplyRow, i64)],
    parts: &[(PartNode, PartColumns, i64)],
) -> BTreeMap<SupplyViewRow, i64> {
    nested_loops(supplies, parts, |_, _| true, supply_view_row)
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

/// The rows of V14 or V19, as `keeps` says, over a state.
pub(crate) fn evaluate(
    state: &State,
    keeps: fn(&LineRow, &PartColumns) -> bool,
) -> BTreeMap<ViewRow, i64> {
    join(&lines_of(state), &parts_of(state), keeps)
}

/// V20's rows over a state.
pub(crate) fn evaluate_v20(state: &State) -> BTreeMap<SupplyViewRow, i64> {
    join_supplies(&supplies_of(state), &parts_of(state))
}

/// A row of V17 in the tests: `(p_partkey, p_brand, p_container, l_orderkey,
/// l_linenumber, l_extendedprice)`.
pub(crate) type SmallLineRow = Tup6<i64, SqlString, SqlString, i64, i32, SqlDecimal<15, 2>>;

pub(crate) fn small_line(part: &PartNode, line: &LineRow, joined: &JoinedPart) -> SmallLineRow {
    Tup6(
        part.0,
        joined.0.clone(),
        joined.1.clone(),
        line.1,
        line.2,
        line.3,
    )
}

/// V17's rows over a state, by integer arithmetic on hundredths (a quantity's
/// mantissa), apart from the library's decimals: the average is cut to hundredths, and a line passes if
/// five times its quantity is below it.
pub(crate) fn evaluate_v17(state: &State) -> BTreeMap<SmallLineRow, i64> {
    let lines = lines_of(state);
    let mut totals: BTreeMap<PartNode, (i128, i128)> = BTreeMap::new();
    for (part, line, weight) in &lines {
        let (sum, count) = totals.entry(*part).or_default();
        *sum += line.6.mantissa() * i128::from(*weight);
        *count += i128::from(*weight);
    }
    let mut rows = Vec::new();
    for (part, columns, part_weight) in parts_of(state) {
        for (_, line, weight) in lines.iter().filter(|(of, ..)| *of == part) {
            let (sum, count) = totals[&part];
            if 5 * line.6.mantissa() < sum / count {
                let row = Tup6(
                    part.0,
                    columns.1.clone(),
                    columns.3.clone(),
                    line.1,
                    line.2,
                    line.3,
                );
                rows.push((row, weight * part_weight));
            }
        }
    }
    summed(rows)
}

/// A row of V9's `W` in the tests: `(p_partkey, l_suppkey, p_name, ps_supplycost,
/// l_orderkey, l_linenumber, l_quantity, l_extendedprice, l_discount)`.
pub(crate) type SoldViewRow = Tup9<
    i64,
    i64,
    SqlString,
    SqlDecimal<15, 2>,
    i64,
    i32,
    SqlDecimal<15, 2>,
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
>;

pub(crate) fn sold_row(supply: &SupplyNode, line: &SoldLine, priced: &PricedPart) -> SoldViewRow {
    Tup9(
        supply.0,
        supply.1,
        priced.0.clone(),
        priced.1,
        line.0,
        line.1,
        line.2,
        line.3,
        line.4,
    )
}

/// The rows of V9's `W = L ⋈ (PS ⋈ P)` over a state, by nested loops over the three
/// tables.
pub(crate) fn evaluate_v9(state: &State) -> BTreeMap<SoldViewRow, i64> {
    let (parts, supplies, lines) = (parts_of(state), supplies_of(state), lines_of(state));
    let mut rows = Vec::new();
    for (part, columns, part_weight) in &parts {
        for (_, supply, supply_weight) in supplies.iter().filter(|(of, ..)| of == part) {
            let of_supply =
                |(of, line, _): &&(PartNode, LineRow, i64)| of == part && line.0 == supply.0;
            for (_, line, weight) in lines.iter().filter(of_supply) {
                let row = Tup9(
                    part.0,
                    supply.0,
                    columns.4.clone(),
                    supply.2,
                    line.1,
                    line.2,
                    line.6,
                    line.3,
                    line.4,
                );
                rows.push((row, weight * supply_weight * part_weight));
            }
        }
    }
    summed(rows)
}
