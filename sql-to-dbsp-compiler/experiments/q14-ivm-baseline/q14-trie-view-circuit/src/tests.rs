//! The circuit against a brute-force join, over general-delta transactions:
//! parts inserted, retyped, and deleted; line items moved between parts and
//! suppliers; Partsupp-only, Supplier-only and Orders-only changes; and empty
//! transactions.
//! Both scan passes must give the same views, and so must a circuit of one view.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use dbsp::{
    circuit::CircuitConfig,
    dynamic::{DowncastTrait, DynData},
    trace::{
        merged_index::{MergedIndexBatch, Pass},
        BatchReader as DynamicBatchReader, BatchReaderFactories, Cursor, OrdIndexedWSetFactories,
        SpineSnapshot,
    },
    typed_batch::BatchReader,
    utils::{Tup1, Tup10, Tup2, Tup4, Tup6, Tup7, Tup9},
    DBData, DynZWeight, OrdZSet, OutputHandle, Runtime,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};
use merged_index_p::{
    build_batch,
    mip_views::{MipView, MipViews, ViewSet},
    Key, LineitemByPartkeySuppkeyOrderkeyLinenumberKey,
    LineitemByPartkeySuppkeyOrderkeyLinenumberPayload, PartByPartkeyKey, PartByPartkeyPayload,
    PartsuppByPartkeySuppkeyKey, PartsuppByPartkeySuppkeyPayload, Payload, StoredPayload,
};
use proptest::prelude::*;

use super::{
    off_trie::{NationVector, OffTrieDeltas, OrdersVector, RegionVector, SupplierVector},
    views, TrieInputs, Tup13, V14Tuple, V16Tuple, V17Tuple, V19Tuple, V20Tuple, V2Tuple, V9Tuple,
    STORED_W_REGION, TRIE_PIPELINE_REGION,
};

type Row = (Key, Payload);

/// A state of MI_P's base tables, as the index stores it: each row once.
type State = BTreeMap<Row, i64>;

/// A state of Supplier: each supplier's nation and comment.
type Suppliers = BTreeMap<i64, (i64, &'static str)>;

/// A state of Orders: each order's date, in days.
type Orders = BTreeMap<i64, i32>;

/// Nation and Region, which the first transaction loads and nothing changes:
/// `(n_nationkey, n_name, n_regionkey)` and `(r_regionkey, r_name)`. Nation 3's
/// region does not exist.
const NATIONS: [(i64, &str, i64); 3] = [(1, "FRANCE", 7), (2, "CHINA", 8), (3, "ATLANTIS", 9)];
const REGIONS: [(i64, &str); 2] = [(7, "EUROPE"), (8, "ASIA")];

/// A state of every table.
#[derive(Clone, Debug, Default)]
struct Tables {
    indexed: State,
    suppliers: Suppliers,
    orders: Orders,
}

/// A comment that V16 looks for.
const COMPLAINTS: &str = "Customer Complaints";

/// A part whose size and container are `package`, and whose name follows its
/// type.
fn packed_part(partkey: i64, part_type: &str, (container, size): (&str, i32)) -> Row {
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
    )
}

/// A part that V19 keeps.
fn part(partkey: i64, part_type: &str) -> Row {
    packed_part(partkey, part_type, ("MED BAG", 10))
}

fn partsupp(partkey: i64, suppkey: i64, available: i32) -> Row {
    (
        Key::PartsuppByPartkeySuppkey(PartsuppByPartkeySuppkeyKey { partkey, suppkey }),
        Payload::PartsuppByPartkeySuppkey(PartsuppByPartkeySuppkeyPayload {
            ps_availqty: available,
            ps_supplycost: cost(available),
        }),
    )
}

/// A line item's key: `(l_partkey, l_suppkey, l_orderkey, l_linenumber)`.
type LinePath = (i64, i64, i64, i32);

/// A line item by `mode`, one of the ship modes.
fn shipped_line(path: LinePath, price: i128, mode: &str) -> Row {
    line_item(path, 700, price, mode)
}

/// A line item of `quantity` and `price`, in hundredths, by `mode`.
fn line_item(
    (partkey, suppkey, orderkey, linenumber): LinePath,
    quantity: i128,
    price: i128,
    mode: &str,
) -> Row {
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
                l_shipinstruct: "DELIVER IN PERSON".into(),
                l_shipmode: mode.into(),
            },
        ),
    )
}

/// A line item that V19 keeps.
fn line(partkey: i64, suppkey: i64, orderkey: i64, linenumber: i32, price: i128) -> Row {
    shipped_line((partkey, suppkey, orderkey, linenumber), price, "AIR")
}

fn state(rows: impl IntoIterator<Item = Row>) -> State {
    rows.into_iter().map(|row| (row, 1)).collect()
}

/// The rows of every view.
#[derive(Debug, Default, PartialEq)]
struct Views {
    v2: BTreeMap<V2Tuple, i64>,
    v9: BTreeMap<V9Tuple, i64>,
    v14: BTreeMap<V14Tuple, i64>,
    v16: BTreeMap<V16Tuple, i64>,
    v17: BTreeMap<V17Tuple, i64>,
    v19: BTreeMap<V19Tuple, i64>,
    v20: BTreeMap<V20Tuple, i64>,
}

/// The average quantity of each part's line items, in hundredths, cut to a whole
/// number.
fn average_quantities(state: &State) -> BTreeMap<i64, i128> {
    let mut totals: BTreeMap<i64, (i128, i128)> = BTreeMap::new();
    for ((key, payload), weight) in state {
        if let (
            Key::LineitemByPartkeySuppkeyOrderkeyLinenumber(l),
            Payload::LineitemByPartkeySuppkeyOrderkeyLinenumber(lp),
        ) = (key, payload)
        {
            let (sum, count) = totals.entry(l.partkey).or_default();
            *sum += lp.l_quantity.mantissa() * i128::from(*weight);
            *count += i128::from(*weight);
        }
    }
    let averages = totals.into_iter();
    averages
        .map(|(partkey, (sum, count))| (partkey, sum / count))
        .collect()
}

/// The supply cost of the tests' supplies: it follows `ps_availqty`.
fn cost(available: i32) -> SqlDecimal<15, 2> {
    SqlDecimal::new(i128::from(available), 2).unwrap()
}

/// A supplier's name, address, phone and balance in the tests: they follow its
/// nation, so that a supplier that moves changes them all.
fn supplier_details(nationkey: i64) -> (SqlString, SqlString, SqlString, SqlDecimal<15, 2>) {
    let text = |column: &str| SqlString::from(format!("{column} in {nationkey}").as_str());
    let balance = SqlDecimal::new(-i128::from(nationkey), 2).unwrap();
    (text("name"), text("address"), text("phone"), balance)
}

/// `V2` by nested loops over the supplies, the parts, and the tables outside the
/// index.
fn brute_force_v2(tables: &Tables) -> BTreeMap<V2Tuple, i64> {
    let mut v2 = BTreeMap::new();
    for (supply_key, supply_payload) in tables.indexed.keys() {
        let (Key::PartsuppByPartkeySuppkey(ps), Payload::PartsuppByPartkeySuppkey(psp)) =
            (supply_key, supply_payload)
        else {
            continue;
        };
        for (part_key, part_payload) in tables.indexed.keys() {
            let (Key::PartByPartkey(p), Payload::PartByPartkey(pp)) = (part_key, part_payload)
            else {
                continue;
            };
            for (suppkey, (nationkey, comment)) in &tables.suppliers {
                for (n_nationkey, n_name, n_regionkey) in NATIONS {
                    for (r_regionkey, r_name) in REGIONS {
                        if p.partkey == ps.partkey
                            && *suppkey == ps.suppkey
                            && *nationkey == n_nationkey
                            && n_regionkey == r_regionkey
                        {
                            let (name, address, phone, balance) = supplier_details(*nationkey);
                            let row = Tup13::new(
                                p.partkey,
                                pp.p_mfgr.clone(),
                                pp.p_type.clone(),
                                pp.p_size,
                                *suppkey,
                                psp.ps_supplycost,
                                name,
                                address,
                                phone,
                                balance,
                                (*comment).into(),
                                n_name.into(),
                                r_name.into(),
                            );
                            *v2.entry(row).or_default() += 1;
                        }
                    }
                }
            }
        }
    }
    v2
}

/// `V9` by nested loops over the line items, the supplies and the parts, with a lookup
/// of each table outside the index.
fn brute_force_v9(tables: &Tables) -> BTreeMap<V9Tuple, i64> {
    let mut v9 = BTreeMap::new();
    for (line_key, line_payload) in tables.indexed.keys() {
        let (
            Key::LineitemByPartkeySuppkeyOrderkeyLinenumber(l),
            Payload::LineitemByPartkeySuppkeyOrderkeyLinenumber(lp),
        ) = (line_key, line_payload)
        else {
            continue;
        };
        let Some(days) = tables.orders.get(&l.orderkey) else {
            continue;
        };
        let Some((nationkey, _)) = tables.suppliers.get(&l.suppkey) else {
            continue;
        };
        let Some((_, n_name, _)) = NATIONS.iter().find(|nation| nation.0 == *nationkey) else {
            continue;
        };
        for (supply_key, supply_payload) in tables.indexed.keys() {
            let (Key::PartsuppByPartkeySuppkey(ps), Payload::PartsuppByPartkeySuppkey(psp)) =
                (supply_key, supply_payload)
            else {
                continue;
            };
            for (part_key, part_payload) in tables.indexed.keys() {
                let (Key::PartByPartkey(p), Payload::PartByPartkey(pp)) = (part_key, part_payload)
                else {
                    continue;
                };
                if p.partkey == l.partkey && (ps.partkey, ps.suppkey) == (l.partkey, l.suppkey) {
                    let row = Tup10::new(
                        p.partkey,
                        pp.p_name.clone(),
                        l.orderkey,
                        l.linenumber,
                        lp.l_quantity,
                        lp.l_extendedprice,
                        lp.l_discount,
                        psp.ps_supplycost,
                        Date::from_days(*days),
                        (*n_name).into(),
                    );
                    *v9.entry(row).or_default() += 1;
                }
            }
        }
    }
    v9
}

/// `V16` and `V20` by nested loops over the supplies and the parts of `tables`.
/// The only comment with complaints in the tests is [`COMPLAINTS`].
fn brute_force_supply_views(tables: &Tables) -> (BTreeMap<V16Tuple, i64>, BTreeMap<V20Tuple, i64>) {
    let state = &tables.indexed;
    let mut suppliers_of_groups = BTreeMap::<_, BTreeSet<i64>>::new();
    let mut v20 = BTreeMap::new();
    for ((supply_key, supply_payload), supply_weight) in state {
        let (Key::PartsuppByPartkeySuppkey(ps), Payload::PartsuppByPartkeySuppkey(psp)) =
            (supply_key, supply_payload)
        else {
            continue;
        };
        for ((part_key, part_payload), part_weight) in state {
            let (Key::PartByPartkey(p), Payload::PartByPartkey(pp)) = (part_key, part_payload)
            else {
                continue;
            };
            if p.partkey == ps.partkey {
                let row = Tup4::new(p.partkey, pp.p_name.clone(), ps.suppkey, psp.ps_availqty);
                *v20.entry(row).or_default() += supply_weight * part_weight;
                let supplier = tables.suppliers.get(&ps.suppkey);
                if supplier.is_none_or(|(_, comment)| *comment != COMPLAINTS) {
                    suppliers_of_groups
                        .entry((pp.p_brand.clone(), pp.p_type.clone(), pp.p_size))
                        .or_default()
                        .insert(ps.suppkey);
                }
            }
        }
    }
    v20.retain(|_, weight| *weight != 0);
    let v16 = suppliers_of_groups
        .into_iter()
        .map(|((brand, part_type, size), suppliers)| {
            let count = suppliers.len() as i64;
            (Tup4::new(brand, part_type, size, count), 1)
        })
        .collect();
    (v16, v20)
}

/// Every view of `tables` by nested loops. The tests' rows fail V19's predicate
/// only by their ship mode; a part's size and container are columns of V19.
fn brute_force_views(tables: &Tables) -> Views {
    let state = &tables.indexed;
    let averages = average_quantities(state);
    let (v16, v20) = brute_force_supply_views(tables);
    let mut views = Views {
        v2: brute_force_v2(tables),
        v9: brute_force_v9(tables),
        v16,
        v20,
        ..Views::default()
    };
    for ((line_key, line_payload), line_weight) in state {
        let (
            Key::LineitemByPartkeySuppkeyOrderkeyLinenumber(l),
            Payload::LineitemByPartkeySuppkeyOrderkeyLinenumber(lp),
        ) = (line_key, line_payload)
        else {
            continue;
        };
        for ((part_key, part_payload), part_weight) in state {
            let (Key::PartByPartkey(p), Payload::PartByPartkey(pp)) = (part_key, part_payload)
            else {
                continue;
            };
            if p.partkey != l.partkey {
                continue;
            }
            let weight = line_weight * part_weight;
            let row = Tup7::new(
                p.partkey,
                pp.p_type.clone(),
                l.orderkey,
                l.linenumber,
                lp.l_extendedprice,
                lp.l_discount,
                lp.l_shipdate,
            );
            *views.v14.entry(row).or_default() += weight;
            if 5 * lp.l_quantity.mantissa() < averages[&p.partkey] {
                let row = Tup6::new(
                    p.partkey,
                    pp.p_brand.clone(),
                    pp.p_container.clone(),
                    l.orderkey,
                    l.linenumber,
                    lp.l_extendedprice,
                );
                *views.v17.entry(row).or_default() += weight;
            }
            if lp.l_shipinstruct.str() == "DELIVER IN PERSON" && lp.l_shipmode.str() == "AIR" {
                let row = Tup9::new(
                    p.partkey,
                    pp.p_brand.clone(),
                    pp.p_container.clone(),
                    pp.p_size,
                    l.orderkey,
                    l.linenumber,
                    lp.l_quantity,
                    lp.l_extendedprice,
                    lp.l_discount,
                );
                *views.v19.entry(row).or_default() += weight;
            }
        }
    }
    views.v14.retain(|_, weight| *weight != 0);
    views.v17.retain(|_, weight| *weight != 0);
    views.v19.retain(|_, weight| *weight != 0);
    views
}

/// `after - before`, without zeros.
fn difference<T: Ord + Clone>(
    before: &BTreeMap<T, i64>,
    after: &BTreeMap<T, i64>,
) -> BTreeMap<T, i64> {
    let mut delta = after.clone();
    for (row, weight) in before {
        *delta.entry(row.clone()).or_default() -= weight;
    }
    delta.retain(|_, weight| *weight != 0);
    delta
}

/// The last transaction's change of a view; none for a view outside the set.
fn rows_of<T: DBData>(output: &Option<OutputHandle<OrdZSet<T>>>) -> BTreeMap<T, i64> {
    let Some(output) = output else {
        return BTreeMap::new();
    };
    let zset = output.consolidate();
    let mut cursor = zset.inner().cursor();
    let mut rows = BTreeMap::new();
    while cursor.key_valid() {
        *rows
            .entry(cursor.key().downcast_checked::<T>().clone())
            .or_default() += **cursor.weight();
        cursor.step_key();
    }
    rows
}

/// The change of the tables outside the index from `before` to `after`, with Nation
/// and Region if this is the `first` transaction.
fn off_trie_deltas(before: &Tables, after: &Tables, first: bool) -> OffTrieDeltas {
    let rows = |tables: &Tables| -> BTreeMap<_, i64> {
        let suppliers = tables.suppliers.iter();
        suppliers.map(|(key, row)| ((*key, *row), 1)).collect()
    };
    let suppliers = difference(&rows(before), &rows(after))
        .into_iter()
        .map(|((key, (nationkey, comment)), weight)| {
            let (name, address, phone, balance) = supplier_details(nationkey);
            let columns = Tup6::new(comment.into(), name, address, nationkey, phone, balance);
            Tup2(Tup2(Tup1::new(key), columns), weight)
        })
        .collect();
    let nations = NATIONS
        .map(|(key, name, regionkey)| Tup2(Tup2(Tup1::new(key), Tup2(name.into(), regionkey)), 1));
    let regions = REGIONS.map(|(key, name)| Tup2(Tup2(Tup1::new(key), Tup1::new(name.into())), 1));
    let dates = |tables: &Tables| -> BTreeMap<_, i64> {
        let orders = tables.orders.iter();
        orders.map(|(key, days)| ((*key, *days), 1)).collect()
    };
    let orders = difference(&dates(before), &dates(after))
        .into_iter()
        .map(|((key, days), weight)| {
            let date = Tup1::new(Date::from_days(days));
            Tup2(Tup2(Tup1::new(key), date), weight)
        })
        .collect();
    let unchanging = if first {
        (nations.into(), regions.into())
    } else {
        Default::default()
    };
    OffTrieDeltas {
        suppliers: SupplierVector::from_tuples((), suppliers),
        nations: NationVector::from_tuples((), unchanging.0),
        regions: RegionVector::from_tuples((), unchanging.1),
        orders: OrdersVector::from_tuples((), orders),
    }
}

/// Runs the base tables through `states` in order, starting empty, in a
/// circuit of `set`'s views. Each transaction's change is the difference between
/// consecutive states; after each, every view's output must be its brute-force
/// change.
fn check(states: &[Tables], set: ViewSet, pass: Pass) -> Result<(), String> {
    let state = MipViews::new(set);
    state.enable_contract_check();
    let build_state = state.clone();
    let (mut circuit, (inputs, v2, v9, v14, v16, v17, v19, v20)) =
        Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
            let (inputs, views): (TrieInputs, _) = views(circuit, build_state.clone());
            let v2 = views.v2.map(|view| view.output());
            let v9 = views.v9.map(|view| view.output());
            let v14 = views.v14.map(|view| view.output());
            let v16 = views.v16.map(|view| view.output());
            let v17 = views.v17.map(|view| view.output());
            let v19 = views.v19.map(|view| view.output());
            let v20 = views.v20.map(|view| view.output());
            Ok((inputs, v2, v9, v14, v16, v17, v19, v20))
        })
        .map_err(|error| error.to_string())?;

    let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
        Vec<u8>,
        StoredPayload,
        i64,
    >();
    let mut runs: Vec<Arc<MergedIndexBatch>> = Vec::new();
    let mut before = Tables::default();
    for (number, after) in states.iter().enumerate() {
        let rows = difference(&before.indexed, &after.indexed)
            .into_iter()
            .map(|((key, payload), weight)| (key, payload, weight));
        let old = SpineSnapshot::with_batches(&factories, runs.clone());
        let dlt = Arc::new(build_batch(rows)?);
        runs.push(dlt.clone());
        state.publish(old, dlt)?;
        inputs.set(
            state.collect(pass)?.driving,
            off_trie_deltas(&before, after, number == 0),
        );
        circuit.transaction().map_err(|error| error.to_string())?;
        state.finish()?;

        let observed = Views {
            v2: rows_of(&v2),
            v9: rows_of(&v9),
            v14: rows_of(&v14),
            v16: rows_of(&v16),
            v17: rows_of(&v17),
            v19: rows_of(&v19),
            v20: rows_of(&v20),
        };
        let (old, new) = (brute_force_views(&before), brute_force_views(after));
        let mut wanted = Views::default();
        if set.contains(MipView::V2) {
            wanted.v2 = difference(&old.v2, &new.v2);
        }
        if set.contains(MipView::V9) {
            wanted.v9 = difference(&old.v9, &new.v9);
        }
        if set.contains(MipView::V14) {
            wanted.v14 = difference(&old.v14, &new.v14);
        }
        if set.contains(MipView::V16) {
            wanted.v16 = difference(&old.v16, &new.v16);
        }
        if set.contains(MipView::V17) {
            wanted.v17 = difference(&old.v17, &new.v17);
        }
        if set.contains(MipView::V19) {
            wanted.v19 = difference(&old.v19, &new.v19);
        }
        if set.contains(MipView::V20) {
            wanted.v20 = difference(&old.v20, &new.v20);
        }
        if observed != wanted {
            return Err(format!(
                "transaction {number}: observed {observed:?}, wanted {wanted:?}"
            ));
        }
        before = after.clone();
    }
    Ok(())
}

const VIEW_SETS: [ViewSet; 8] = [
    ViewSet::ALL,
    ViewSet::NONE.with(MipView::V2, true),
    ViewSet::NONE.with(MipView::V9, true),
    ViewSet::NONE.with(MipView::V14, true),
    ViewSet::NONE.with(MipView::V16, true),
    ViewSet::NONE.with(MipView::V17, true),
    ViewSet::NONE.with(MipView::V19, true),
    ViewSet::NONE.with(MipView::V20, true),
];

fn check_every_set_and_pass(states: &[Tables]) {
    for set in VIEW_SETS {
        for pass in [Pass::Seek, Pass::Step] {
            check(states, set, pass).unwrap_or_else(|error| panic!("{set:?}, {pass:?}: {error}"));
        }
    }
}

/// The load, then one transaction with every kind of change: part 1 is
/// retyped and gains a line; part 2 is deleted with its line; a line moves
/// from part 3 to part 4 and another to a different supplier; part 5 arrives
/// with its line; part 6 changes only in Partsupp. Part 1's suppliers carry
/// orderkeys out of order. Then an empty transaction, a part deleted while its
/// line stays, and its return with a new type. Then a transaction that only
/// V19 sees: part 1 changes its size, a column of V19 alone, and a line of part
/// 3 changes its ship mode. Then one for V20: part 1 is renamed while one of its
/// supplies goes and the other changes, and part 3 gets its first supply. Then one
/// for V17: part 1 gains a line heavy enough that its others enter.
#[test]
fn general_deltas_match_the_brute_force_join() {
    let load = state([
        part(1, "A"),
        partsupp(1, 10, 5),
        partsupp(1, 20, 5),
        line(1, 10, 100, 1, 100),
        line(1, 20, 99, 1, 110),
        part(2, "B"),
        line(2, 10, 101, 1, 200),
        part(3, "C"),
        line(3, 10, 103, 1, 300),
        line(3, 10, 104, 1, 310),
        part(4, "D"),
        part(6, "F"),
        partsupp(6, 10, 1),
        line(6, 10, 106, 1, 600),
    ]);
    let general = state([
        part(1, "AA"),
        partsupp(1, 10, 5),
        partsupp(1, 20, 5),
        line(1, 10, 100, 1, 100),
        line(1, 20, 99, 1, 110),
        line(1, 10, 100, 2, 120),
        part(3, "C"),
        line(3, 20, 104, 1, 310),
        part(4, "D"),
        line(4, 10, 103, 1, 300),
        part(5, "E"),
        line(5, 10, 105, 1, 500),
        part(6, "F"),
        partsupp(6, 10, 2),
        line(6, 10, 106, 1, 600),
    ]);
    let mut part_1_deleted = general.clone();
    part_1_deleted.remove(&part(1, "AA"));
    let mut part_1_returns = part_1_deleted.clone();
    part_1_returns.insert(part(1, "AB"), 1);

    let mut leaving_v19 = part_1_returns.clone();
    leaving_v19.remove(&part(1, "AB"));
    leaving_v19.insert(packed_part(1, "AB", ("MED BAG", 11)), 1);
    leaving_v19.remove(&line(3, 20, 104, 1, 310));
    leaving_v19.insert(shipped_line((3, 20, 104, 1), 310, "TRUCK"), 1);

    let mut supplies_change = leaving_v19.clone();
    supplies_change.remove(&packed_part(1, "AB", ("MED BAG", 11)));
    supplies_change.insert(packed_part(1, "AC", ("MED BAG", 11)), 1);
    supplies_change.remove(&partsupp(1, 10, 5));
    supplies_change.remove(&partsupp(1, 20, 5));
    supplies_change.insert(partsupp(1, 20, 6), 1);
    supplies_change.insert(partsupp(3, 10, 1), 1);

    let mut a_heavy_line = supplies_change.clone();
    a_heavy_line.insert(line_item((1, 20, 98, 1), 50_000, 130, "AIR"), 1);

    let states = [
        load,
        general.clone(),
        general,
        part_1_deleted,
        part_1_returns,
        leaving_v19,
        supplies_change,
        a_heavy_line,
    ];
    check_every_set_and_pass(&states.map(|indexed| Tables {
        indexed,
        suppliers: Suppliers::from([(10, (1, "quiet")), (20, (2, COMPLAINTS))]),
        orders: (98..=106).map(|orderkey| (orderkey, 30)).collect(),
    }));
}

/// Supplier changes alone, and with the supplies. Parts 1 and 2 are one group of
/// V16, and supplier 10 supplies both. Supplier 20 gets a complaint and loses it;
/// supplier 10 goes with one, and its supplies count again; then every supplier of
/// the group has one, and the group's row goes.
#[test]
fn supplier_changes_match_the_brute_force_antijoin() {
    let indexed = state([
        part(1, "A"),
        part(2, "A"),
        partsupp(1, 10, 5),
        partsupp(1, 20, 5),
        partsupp(2, 10, 5),
    ]);
    let mut one_supply_less = indexed.clone();
    one_supply_less.remove(&partsupp(2, 10, 5));
    let tables = |indexed: &State, comments: &[(i64, &'static str)]| Tables {
        indexed: indexed.clone(),
        suppliers: comments
            .iter()
            .map(|(key, comment)| (*key, (1, *comment)))
            .collect(),
        orders: Orders::new(),
    };
    let states = [
        tables(&indexed, &[]),
        tables(&indexed, &[(10, "quiet"), (20, "quiet")]),
        tables(&indexed, &[(10, "quiet"), (20, COMPLAINTS)]),
        tables(&one_supply_less, &[(10, COMPLAINTS), (20, "quiet")]),
        tables(&indexed, &[(20, "quiet")]),
        tables(&indexed, &[(10, COMPLAINTS), (20, COMPLAINTS)]),
    ];
    let counts: Vec<_> = states
        .iter()
        .map(|tables| brute_force_views(tables).v16.into_keys().map(|row| row.3))
        .map(Vec::from_iter)
        .collect();
    let wanted: [&[i64]; 6] = [&[2], &[2], &[1], &[1], &[2], &[]];
    assert_eq!(counts, wanted);
    check_every_set_and_pass(&states);
}

/// What only V2 sees: a supplier moves to another nation, to one whose region does
/// not exist, to one that does not exist, and back, while its supply changes its
/// cost and then its part changes.
#[test]
fn v2_follows_the_supplier_to_its_nation_and_region() {
    let supplied = |part_type: &str, available| {
        state([
            part(1, part_type),
            partsupp(1, 10, available),
            partsupp(1, 20, 5),
        ])
    };
    let tables = |indexed: State, nationkey| Tables {
        indexed,
        suppliers: Suppliers::from([(10, (nationkey, "quiet")), (20, (1, "quiet"))]),
        orders: Orders::new(),
    };
    let states = [
        tables(supplied("A", 5), 1),
        tables(supplied("A", 5), 2),
        tables(supplied("A", 6), 3),
        tables(supplied("A", 6), 4),
        tables(supplied("B", 7), 2),
    ];
    let regions: Vec<Vec<_>> = states
        .iter()
        .map(|tables| {
            let rows = brute_force_v2(tables).into_keys();
            rows.map(|row| row.12.str().to_owned()).collect()
        })
        .collect();
    let wanted: [&[&str]; 5] = [
        &["EUROPE", "EUROPE"],
        &["ASIA", "EUROPE"],
        &["EUROPE"],
        &["EUROPE"],
        &["ASIA", "EUROPE"],
    ];
    assert_eq!(regions, wanted);
    check_every_set_and_pass(&states);
}

/// What only V9 sees, of the tables outside the index: a line waits for its order,
/// which then arrives; the order changes its date while its line moves to another supply;
/// it goes while the line's supplier moves to another nation; then it returns, while the
/// supply changes its cost and the supplier goes to a nation that does not exist; and
/// the supplier returns alone.
#[test]
fn v9_follows_the_order_and_the_suppliers_nation() {
    let sold = |suppkey, available| {
        state([
            part(1, "A"),
            partsupp(1, 10, available),
            partsupp(1, 20, 5),
            line(1, suppkey, 100, 1, 100),
            line(1, 20, 101, 1, 110),
        ])
    };
    let tables = |indexed: State, nationkey, orders: &[(i64, i32)]| Tables {
        indexed,
        suppliers: Suppliers::from([(10, (nationkey, "quiet")), (20, (1, "quiet"))]),
        orders: orders.iter().copied().collect(),
    };
    let states = [
        tables(sold(10, 5), 1, &[(101, 30)]),
        tables(sold(10, 5), 1, &[(100, 30), (101, 30)]),
        tables(sold(20, 5), 1, &[(100, 40), (101, 30)]),
        tables(sold(10, 5), 2, &[(101, 30)]),
        tables(sold(10, 6), 4, &[(100, 50), (101, 30)]),
        tables(sold(10, 6), 3, &[(100, 50), (101, 30)]),
    ];
    let nations: Vec<Vec<_>> = states
        .iter()
        .map(|tables| {
            let rows = brute_force_v9(tables).into_keys();
            rows.map(|row| (row.2, row.9.str().to_owned())).collect()
        })
        .collect();
    let sold_in = |rows: &[(i64, &str)]| -> Vec<(i64, String)> {
        rows.iter()
            .map(|(order, name)| (*order, (*name).to_owned()))
            .collect()
    };
    let wanted = [
        sold_in(&[(101, "FRANCE")]),
        sold_in(&[(100, "FRANCE"), (101, "FRANCE")]),
        sold_in(&[(100, "FRANCE"), (101, "FRANCE")]),
        sold_in(&[(101, "FRANCE")]),
        sold_in(&[(101, "FRANCE")]),
        sold_in(&[(100, "ATLANTIS"), (101, "FRANCE")]),
    ];
    assert_eq!(nations, wanted);
    check_every_set_and_pass(&states);
}

/// The names of the clusters in a graph profile, each with the names of the
/// clusters that enclose it.
fn clusters_with_enclosing_regions(graph_json: &str) -> Vec<(String, Vec<String>)> {
    fn visit(
        cluster: &serde_json::Value,
        enclosing: &mut Vec<String>,
        found: &mut Vec<(String, Vec<String>)>,
    ) {
        let label = cluster["label"].as_str().expect("a cluster has a label");
        let name = label.split("\\l").next().unwrap_or(label);
        let name = name.split(" @ ").next().unwrap_or(name).to_owned();
        found.push((name.clone(), enclosing.clone()));
        enclosing.push(name);
        for node in cluster["nodes"].as_array().expect("a cluster has nodes") {
            if let Some(child) = node.get("Cluster") {
                visit(child, enclosing, found);
            }
        }
        enclosing.pop();
    }
    let graph: serde_json::Value = serde_json::from_str(graph_json).expect("graph JSON");
    let mut found = Vec::new();
    visit(&graph["nodes"], &mut Vec::new(), &mut found);
    found
}

/// Each stored `W` is the only integral of its stream: `shared_pipeline_output` builds it.
/// V16's and V2's joins read the first, and V9's joins one each: the pipeline's output by
/// order, and that joined with Orders, by supplier. The trie pipeline keeps no trace.
#[test]
fn the_graph_holds_one_trace_of_each_w_and_none_in_the_trie_pipeline() {
    let state = MipViews::new(ViewSet::ALL);
    let (mut circuit, _inputs) =
        Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
            let (inputs, views) = views(circuit, state.clone());
            views.v16.expect("the test builds every view").output();
            views.v2.expect("the test builds every view").output();
            views.v9.expect("the test builds every view").output();
            Ok(inputs)
        })
        .unwrap();
    let graph = circuit.graph_profile().unwrap().worker_graphs[0].to_json();
    let traces: Vec<_> = clusters_with_enclosing_regions(&graph)
        .into_iter()
        .filter(|(name, _)| name.contains("trace") || name.contains("integrate"))
        .collect();
    let within = |region: &str| {
        traces
            .iter()
            .filter(|(_, enclosing)| enclosing.iter().any(|name| name == region))
            .count()
    };
    assert_eq!(within(TRIE_PIPELINE_REGION), 0, "{traces:#?}");
    assert_eq!(within(STORED_W_REGION), 3, "{traces:#?}");
    let within_root = |wanted: &str| {
        traces
            .iter()
            .filter(|(name, enclosing)| name == wanted && *enclosing == ["root"])
            .count()
    };
    // The partners' own traces: the complaining suppliers' keys for V16; Supplier, which V2
    // and V9 share; and Orders for V9. Nation and Region are plain integrals, since a
    // change of theirs never comes, and V2 and V9 share Nation's.
    assert_eq!(within_root("accumulate_trace"), 1, "{traces:#?}");
    assert_eq!(within_root("shard_accumulate_trace"), 2, "{traces:#?}");
    assert_eq!(within_root("integrate"), 2, "{traces:#?}");
    // One delayed trace of each stored `W` serves its partners' changes; the other two
    // belong to V16's distincts, of the suppliers' keys and of the counted pairs.
    assert_eq!(graph.matches("AccumulateDelayTrace").count(), 5);
}

/// One random state of small tables: 3 orders, each absent or of one of 2 dates; 2
/// suppliers, each absent or in some nation and with a comment that V16 looks for or
/// not; 4 parts, each absent or of 2 types and 2 sizes, a column of V19;
/// their Partsupp rows over the 2 suppliers; and 6 line items over them, by air or by
/// truck and light or heavy. A line's primary key is not its index key, so moving it
/// to another part or supplier deletes it at one key and inserts it at another.
fn arbitrary_state() -> impl Strategy<Value = Tables> {
    // Nation 3 has no region, and nation 4 does not exist.
    let comment = prop::sample::select(vec!["quiet", COMPLAINTS]);
    let suppliers = prop::collection::vec(prop::option::of((1..=4i64, comment)), 2);
    let parts = prop::collection::vec(prop::option::of((0..2usize, 10..=11i32)), 4);
    let partsupps = prop::collection::vec(prop::option::of(0..2i32), 8);
    // A line item per primary key `(orderkey, linenumber)`: its part,
    // supplier, price, whether it ships by air, and its quantity, or absent.
    let quantity = prop::sample::select(vec![100, 900, 5_000i128]);
    let line_slot = (0..4i64, 0..2i64, 1..3i128, any::<bool>(), quantity);
    let lines = prop::collection::vec(prop::option::of(line_slot), 6);
    // The orderkeys of `lines`, below.
    let orders = prop::collection::vec(prop::option::of(30..=31i32), 3);
    let tables = (suppliers, parts, partsupps, lines, orders);
    tables.prop_map(|(suppliers, parts, partsupps, lines, orders)| {
        let mut rows = Vec::new();
        for (partkey, part_type) in parts.into_iter().enumerate() {
            if let Some((part_type, size)) = part_type {
                let part_type = ["A", "B"][part_type];
                rows.push(packed_part(partkey as i64, part_type, ("MED BAG", size)));
            }
        }
        for (slot, available) in partsupps.into_iter().enumerate() {
            if let Some(available) = available {
                rows.push(partsupp(slot as i64 / 2, slot as i64 % 2, available));
            }
        }
        for (slot, line_slot) in lines.into_iter().enumerate() {
            if let Some((partkey, suppkey, price, by_air, quantity)) = line_slot {
                // Orderkeys fall as `slot` rises, so a later supplier's line can
                // carry a smaller orderkey.
                let orderkey = 10 - slot as i64 / 2;
                let path = (partkey, suppkey, orderkey, slot as i32 % 2);
                let mode = if by_air { "AIR" } else { "TRUCK" };
                rows.push(line_item(path, quantity, price, mode));
            }
        }
        let suppliers = (0..).zip(suppliers);
        let orders = (8..).zip(orders);
        Tables {
            indexed: state(rows),
            suppliers: suppliers
                .filter_map(|(key, supplier)| Some((key, supplier?)))
                .collect(),
            orders: orders
                .filter_map(|(key, days)| Some((key, days?)))
                .collect(),
        }
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// Random sequences of states: every transaction is the general delta
    /// between two of them.
    #[test]
    fn random_transactions_match_the_brute_force_join(
        states in prop::collection::vec(arbitrary_state(), 1..5),
        set in prop::sample::select(VIEW_SETS.to_vec()),
        step in any::<bool>(),
    ) {
        let pass = if step { Pass::Step } else { Pass::Seek };
        check(&states, set, pass).map_err(TestCaseError::fail)?;
    }
}
