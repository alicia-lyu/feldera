//! Shared, deterministic verification of both Q3 builds: the RF1/RF2 transcript, and the
//! general one for changes beyond RF1/RF2.

use super::*;

#[cfg(feature = "merged-index")]
use std::collections::BTreeSet;

#[cfg(feature = "merged-index")]
use dbsp::{
    algebra::MulByRef,
    dynamic::{DowncastTrait, DynWeight},
    trace::{BatchReader as DynamicBatchReader, Cursor, WithSnapshot},
    typed_batch::{BatchReader, SpineSnapshot, TypedBatch},
    utils::{Tup1, Tup2, Tup3, Tup4, Tup5, Tup6, Tup7},
    DBData, DBWeight, OrdIndexedZSet, OrdWSet, OrdZSet, ZWeight,
};
#[cfg(feature = "merged-index")]
use feldera_sqllib::{Date, SqlDecimal, SqlString};
// Each view's own columns of the shared partner reads, which the checks compare to brute force.
#[cfg(feature = "merged-index")]
use merged_index_col::narrow::{NarrowQ10, NarrowQ12, NarrowQ3, NarrowQ4, NarrowQ5};

/// The nations of the fixtures: customer `key` is in nation `key + 13` (customers 2, 3 and 4 are
/// in 15, 16 and 17), which Q10's `V10` and Q5's `V5` join. Nations 15 and 16 are in region 0 and
/// nation 17 in region 1. Nation is loaded in the first fixture, before any order or line, and
/// never changes (`Pipeline::unchanging_tables_open`).
fn nations() -> Vec<(Nation, bool)> {
    [(15, "MOROCCO", 0), (16, "MOZAMBIQUE", 0), (17, "PERU", 1)]
        .into_iter()
        .map(|(key, name, region_key)| {
            (
                Nation {
                    key,
                    name: name.into(),
                    region_key,
                    ..Nation::sample()
                },
                true,
            )
        })
        .collect()
}

/// The regions of the fixtures, which Q5's `V5` joins: loaded with Nation, and never changed.
fn regions() -> Vec<(Region, bool)> {
    [(0, "AFRICA"), (1, "AMERICA")]
        .into_iter()
        .map(|(key, name)| {
            (
                Region {
                    key,
                    name: name.into(),
                    ..Region::sample()
                },
                true,
            )
        })
        .collect()
}

/// A supplier of the fixtures: `Line::sample` is supplied by 7706, in nation 15.
fn supplier(key: i64, nation_key: i64) -> Supplier {
    Supplier {
        key,
        name: format!("Supplier#{key:09}"),
        nation_key,
        ..Supplier::sample()
    }
}

/// The suppliers of the fixtures: 7706 in nation 15, 7707 in nation 16 and 7708 in nation 17.
/// Unlike Nation and Region, Supplier changes after orders and lines are loaded.
fn suppliers() -> Vec<(Supplier, bool)> {
    [(7706, 15), (7707, 16), (7708, 17)]
        .into_iter()
        .map(|(key, nation_key)| (supplier(key, nation_key), true))
        .collect()
}

/// A part of the fixtures: `Line::sample` is of part 155190.
fn part(key: i64, part_type: &str) -> Part {
    Part {
        key,
        part_type: part_type.into(),
        ..Part::sample()
    }
}

/// The parts of the fixtures that Q8's `V8` joins: 155190, which every fixture line is of, and
/// 155191. Like Supplier, Part changes after orders and lines are loaded.
fn parts() -> Vec<(Part, bool)> {
    [(155_190, "STANDARD POLISHED TIN"), (155_191, "SMALL BRASS")]
        .into_iter()
        .map(|(key, part_type)| (part(key, part_type), true))
        .collect()
}

/// A customer of the fixtures. Its name, address and nation are columns of Q10 only: `V3` reads
/// the segment, and `V12` and `V4` read no customer column.
fn customer(key: i64, segment: &str) -> Customer {
    Customer {
        key,
        segment: segment.into(),
        name: format!("Customer#{key:09}"),
        nation_key: key + 13,
        ..Customer::sample()
    }
}

fn order(key: i64, customer_key: i64) -> Order {
    Order {
        key,
        customer_key,
        date: "1996-01-02".into(),
        ship_priority: i32::try_from(key % 7).unwrap(),
        ..Order::sample()
    }
}

/// A line shipped on 1996-03-13. Q12's predicate (ship < commit < receipt) holds for the odd line
/// numbers, which were committed on 03-20 and received on 03-27, and fails for the even ones,
/// which were committed on 03-10. V3 reads neither date, so its transcript does not depend on them.
/// Q10's predicate holds for the line numbers divisible by 3, which were returned (`R`); the
/// others have the return flag `N`. Only `V10` reads the flag.
fn line(order_key: i64, number: i32) -> Line {
    Line {
        order_key,
        number,
        price_cents: 100,
        discount_hundredths: 4,
        ship_date: "1996-03-13".into(),
        commit_date: if number % 2 == 1 {
            "1996-03-20"
        } else {
            "1996-03-10"
        }
        .into(),
        receipt_date: "1996-03-27".into(),
        ship_mode: "MAIL".into(),
        return_flag: if number % 3 == 0 { "R" } else { "N" }.into(),
        ..Line::sample()
    }
}

fn group(order_key: i64, customer_key: i64, line_count: i32, insert: bool) -> Change {
    Change {
        orders: vec![(order(order_key, customer_key), insert)],
        lines: (1..=line_count)
            .map(|n| (line(order_key, n), insert))
            .collect(),
        ..Change::default()
    }
}

fn combine(changes: impl IntoIterator<Item = Change>) -> Change {
    let mut combined = Change::default();
    for change in changes {
        combined.nations.extend(change.nations);
        combined.regions.extend(change.regions);
        combined.suppliers.extend(change.suppliers);
        combined.parts.extend(change.parts);
        combined.customers.extend(change.customers);
        combined.orders.extend(change.orders);
        combined.lines.extend(change.lines);
    }
    combined
}

/// The views of a reference, as the independent full joins evaluate them. A view outside the
/// build's set is empty (`views::evaluate_built`).
struct ViewStates {
    v3: BTreeMap<Q3Row, i64>,
    v12: BTreeMap<Q12Row, i64>,
    v4: BTreeMap<Q4Row, i64>,
    v10: BTreeMap<Q10Row, i64>,
    v5: BTreeMap<Q5Row, i64>,
    v18: BTreeMap<Q18Row, i64>,
    v7: BTreeMap<Q7Row, i64>,
    v8: BTreeMap<Q8Row, i64>,
    v22: BTreeMap<Q22Row, i64>,
    v13: BTreeMap<Q13Row, i64>,
    v21: BTreeMap<Q21Row, i64>,
}

impl ViewStates {
    fn of(reference: &Reference) -> Self {
        Self {
            v3: views::evaluate_built(View::V3, reference, Reference::evaluate),
            v12: views::evaluate_built(View::V12, reference, Reference::evaluate_q12),
            v4: views::evaluate_built(View::V4, reference, Reference::evaluate_q4),
            v10: views::evaluate_built(View::V10, reference, Reference::evaluate_q10),
            v5: views::evaluate_built(View::V5, reference, Reference::evaluate_q5),
            v18: views::evaluate_built(View::V18, reference, Reference::evaluate_q18),
            v7: views::evaluate_built(View::V7, reference, Reference::evaluate_q7),
            v8: views::evaluate_built(View::V8, reference, Reference::evaluate_q8),
            v22: views::evaluate_built(View::V22, reference, Reference::evaluate_q22),
            v13: views::evaluate_built(View::V13, reference, Reference::evaluate_q13),
            v21: views::evaluate_built(View::V21, reference, Reference::evaluate_q21),
        }
    }
}

fn apply_reference(state: &mut Reference, change: &Change) {
    for (row, insert) in &change.nations {
        if *insert {
            state.nations.insert(row.key, row.clone());
        } else {
            state.nations.remove(&row.key);
        }
    }
    for (row, insert) in &change.regions {
        if *insert {
            state.regions.insert(row.key, row.clone());
        } else {
            state.regions.remove(&row.key);
        }
    }
    // A supplier that changes arrives as its old row's deletion and its new row's insertion, so
    // delete first: the insertion then wins whatever the order in the delta.
    for (row, _) in change.suppliers.iter().filter(|(_, insert)| !insert) {
        state.suppliers.remove(&row.key);
    }
    for (row, _) in change.suppliers.iter().filter(|(_, insert)| *insert) {
        state.suppliers.insert(row.key, row.clone());
    }
    for (row, _) in change.parts.iter().filter(|(_, insert)| !insert) {
        state.parts.remove(&row.key);
    }
    for (row, _) in change.parts.iter().filter(|(_, insert)| *insert) {
        state.parts.insert(row.key, row.clone());
    }
    for (row, insert) in &change.customers {
        if *insert {
            state.customers.insert(row.key, row.clone());
        } else {
            state.customers.remove(&row.key);
        }
    }
    for (row, insert) in &change.orders {
        if *insert {
            state.orders.insert(row.key, row.clone());
        } else {
            state.orders.remove(&row.key);
        }
    }
    for (row, insert) in &change.lines {
        let key = (row.order_key, row.number);
        if *insert {
            state.lines.insert(key, row.clone());
        } else {
            state.lines.remove(&key);
        }
    }
}

#[cfg(feature = "merged-index")]
fn snapshot<K: DBData, V: DBData>(rows: Vec<(K, V, i64)>) -> SpineSnapshot<OrdIndexedZSet<K, V>> {
    let batch = OrdIndexedZSet::from_tuples(
        (),
        rows.into_iter()
            .map(|(k, v, w)| Tup2(Tup2(k, v), w))
            .collect(),
    );
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

/// A snapshot of a key-only batch weighed by `A` (an aggregate's input integral), with the given
/// weights.
#[cfg(feature = "merged-index")]
fn weighed_keys<K: DBData, A: DBWeight + MulByRef<ZWeight, Output = A>>(
    rows: Vec<(K, A)>,
) -> SpineSnapshot<OrdWSet<K, A, DynWeight>> {
    let batch = OrdWSet::<K, A, DynWeight>::from_keys(
        (),
        rows.into_iter()
            .map(|(key, weight)| Tup2(key, weight))
            .collect(),
    );
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

/// The keys of a key-only batch with their weights, as `weighed_keys` builds it.
#[cfg(feature = "merged-index")]
fn weighed_key_tuples<K: DBData, A: DBWeight>(
    snapshot: &SpineSnapshot<OrdWSet<K, A, DynWeight>>,
) -> Vec<(K, A)> {
    let mut cursor = snapshot.inner().cursor();
    let mut rows = Vec::new();
    while cursor.key_valid() {
        while cursor.val_valid() {
            rows.push((
                cursor.key().downcast_checked::<K>().clone(),
                cursor.weight().downcast_checked::<A>().clone(),
            ));
            cursor.step_val();
        }
        cursor.step_key();
    }
    rows
}

#[cfg(feature = "merged-index")]
fn tuples<K: DBData, V: DBData>(
    snapshot: &SpineSnapshot<OrdIndexedZSet<K, V>>,
) -> Vec<(K, V, i64)> {
    let mut cursor = snapshot.inner().cursor();
    let mut rows = Vec::new();
    while cursor.key_valid() {
        while cursor.val_valid() {
            rows.push((
                cursor.key().downcast_checked::<K>().clone(),
                cursor.val().downcast_checked::<V>().clone(),
                **cursor.weight(),
            ));
            cursor.step_val();
        }
        cursor.step_key();
    }
    rows
}

#[cfg(feature = "merged-index")]
fn date(value: &str) -> Result<Date> {
    Ok(serde_json::from_value(Value::String(value.into()))?)
}

#[cfg(feature = "merged-index")]
fn decimal(value: i64) -> Result<SqlDecimal<15, 2>> {
    SqlDecimal::new(i128::from(value), 2).context("invalid line price")
}

#[cfg(feature = "merged-index")]
fn discount(value: i64) -> Result<SqlDecimal<4, 2>> {
    SqlDecimal::new(i128::from(value), 2).context("invalid line discount")
}

/// Checks the partner reads of the build's views against brute force over the references: each
/// reader's requested slice, at the requests that the references' own driving deltas make. The check
/// collects the readers in a state of its own, from the published `Old` and `Dlt`, and leaves the
/// pipeline's for the view circuit.
#[cfg(feature = "merged-index")]
fn check_readers(
    q3: &ColViews,
    before: &Reference,
    after: &Reference,
    change: &Change,
) -> Result<()> {
    let readers = ColViews::new(q3.view_set());
    readers.enable_contract_check();
    readers
        .publish(
            q3.old().map_err(anyhow::Error::msg)?,
            q3.dlt().map_err(anyhow::Error::msg)?,
        )
        .map_err(anyhow::Error::msg)?;
    readers.collect(Pass::Seek).map_err(anyhow::Error::msg)?;
    check_collected_readers(&readers, before, after, change)?;
    readers.finish().map_err(anyhow::Error::msg)?;
    Ok(())
}

/// The index state of a reference: what `ManualIndex` holds when it is in step with it. An order
/// is at its customer (whether or not that customer exists), and a line item is at its order's
/// customer, if its order exists; an orphan line item is in the side store, not the index.
#[cfg(feature = "merged-index")]
struct IndexState {
    customers: BTreeMap<i64, Customer>,
    /// `(custkey, orderkey)` to the order.
    orders: BTreeMap<(i64, i64), Order>,
    /// `(custkey, orderkey, linenumber)` to the line item.
    lines: BTreeMap<(i64, i64, i32), Line>,
}

#[cfg(feature = "merged-index")]
impl IndexState {
    fn of(reference: &Reference) -> Self {
        let owner = |order_key: i64| reference.orders.get(&order_key).map(|o| o.customer_key);
        Self {
            customers: reference
                .customers
                .iter()
                .map(|(key, row)| (*key, row.clone()))
                .collect(),
            orders: reference
                .orders
                .values()
                .map(|o| ((o.customer_key, o.key), o.clone()))
                .collect(),
            lines: reference
                .lines
                .values()
                .filter_map(|l| owner(l.order_key).map(|c| ((c, l.order_key, l.number), l.clone())))
                .collect(),
        }
    }

    /// `J = O ⋈ C`: the orders whose customer exists, with the customer's segment.
    fn joined(&self) -> BTreeSet<(i64, i64, String, String, i32)> {
        self.orders
            .iter()
            .filter_map(|((c, o), order)| {
                self.customers.get(c).map(|customer| {
                    (
                        *c,
                        *o,
                        customer.segment.clone(),
                        order.date.clone(),
                        order.ship_priority,
                    )
                })
            })
            .collect()
    }
}

/// The nodes `(custkey, orderkey)` of the rows in which two sets differ.
#[cfg(feature = "merged-index")]
fn differing_nodes<K: Ord + Clone, V: PartialEq>(
    before: &BTreeMap<K, V>,
    after: &BTreeMap<K, V>,
    node: impl Fn(&K) -> (i64, i64),
) -> BTreeSet<(i64, i64)> {
    before
        .keys()
        .chain(after.keys())
        .filter(|key| before.get(*key) != after.get(*key))
        .map(node)
        .collect()
}

#[cfg(feature = "merged-index")]
fn check_collected_readers(
    q3: &ColViews,
    before: &Reference,
    after: &Reference,
    _change: &Change,
) -> Result<()> {
    let (old, new) = (IndexState::of(before), IndexState::of(after));
    if View::V3.is_built() {
        check_q3_readers(q3, &old, &new)?;
    }
    if View::V12.is_built() {
        check_q12_readers(q3, &old, &new)?;
    }
    if View::V4.is_built() {
        check_q4_readers(q3, &old, &new)?;
    }
    if View::V10.is_built() {
        check_q10_readers(q3, &old, &new)?;
    }
    if View::V5.is_built() {
        check_q5_readers(q3, &old, &new)?;
    }
    if View::V18.is_built() {
        check_q18_readers(q3, &old, &new)?;
    }
    if View::V22.is_built() {
        check_q22_readers(q3, &old, &new)?;
    }
    if View::V13.is_built() {
        check_q13_readers(q3, &old, &new)?;
    }
    if View::V21.is_built() {
        check_q21_readers(q3, &old, &new)?;
    }
    Ok(())
}

/// Q3's four readers against brute force over the two index states.
#[cfg(feature = "merged-index")]
fn check_q3_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    // The driving deltas are the differences of the two index states, by brute force from the
    // references, independent of `prepare`: `ΔC` names the customers whose row differs, `ΔO` the
    // owners (before and after) of the orders whose entry differs, and `ΔL` the nodes of the line
    // items whose entry differs.
    let customers_of_delta_customers: BTreeSet<i64> =
        differing_nodes(&old.customers, &new.customers, |c| (*c, 0))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
    let customers_of_delta_orders: BTreeSet<i64> =
        differing_nodes(&old.orders, &new.orders, |(c, o)| (*c, *o))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
    let nodes_of_delta_lines = differing_nodes(&old.lines, &new.lines, |(c, o, _)| (*c, *o));
    // `ΔJ = J(after) - J(before)` has a row at the nodes of the rows in which the two differ.
    let (joined_before, joined_after) = (old.joined(), new.joined());
    let nodes_of_delta_joined: BTreeSet<(i64, i64)> = joined_before
        .symmetric_difference(&joined_after)
        .map(|(c, o, ..)| (*c, *o))
        .collect();

    let orders_delta = snapshot(
        customers_of_delta_orders
            .iter()
            .map(|c| (Tup1(*c), Tup3(0, Date::from_days(0), 0), 1))
            .collect(),
    );
    let customers_delta = snapshot(
        customers_of_delta_customers
            .iter()
            .map(|c| (Tup1(*c), Tup1(SqlString::from("request")), 1))
            .collect(),
    );
    let lines_delta = snapshot(
        nodes_of_delta_lines
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    Tup4(
                        0,
                        decimal(0).unwrap(),
                        discount(0).unwrap(),
                        Date::from_days(0),
                    ),
                    1,
                )
            })
            .collect(),
    );
    let joined_delta = snapshot(
        nodes_of_delta_joined
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    Tup3(SqlString::from("request"), Date::from_days(0), 0),
                    1,
                )
            })
            .collect(),
    );

    // C⁺: the customers of `ΔO`, after the change.
    let mut expected_customers = Vec::new();
    for c in &customers_of_delta_orders {
        if let Some(customer) = new.customers.get(c) {
            expected_customers.push((
                Tup1(*c),
                Tup1(SqlString::from(customer.segment.as_str())),
                1,
            ));
        }
    }
    expected_customers.sort();
    assert_eq!(
        tuples(
            &q3.customers_after(&orders_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_customers
    );

    // O⁻: the orders of the customers of `ΔC`, before the change.
    let mut expected_orders = Vec::new();
    for ((c, o), order) in &old.orders {
        if customers_of_delta_customers.contains(c) {
            expected_orders.push((
                Tup1(*c),
                Tup3(*o, date(&order.date)?, order.ship_priority),
                1,
            ));
        }
    }
    expected_orders.sort();
    assert_eq!(
        tuples(
            &q3.orders_before(&customers_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_orders
    );

    // J⁺: the joined orders after the change, at the nodes of `ΔL`.
    let mut expected_joined = Vec::new();
    for (c, o, segment, day, priority) in &joined_after {
        if nodes_of_delta_lines.contains(&(*c, *o)) {
            expected_joined.push((
                Tup2(*c, *o),
                Tup3(SqlString::from(segment.as_str()), date(day)?, *priority),
                1,
            ));
        }
    }
    expected_joined.sort();
    assert_eq!(
        tuples(
            &q3.joined_orders_after(&lines_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_joined
    );

    // L⁻: the lines before the change at the nodes where `ΔJ` has a row, each at the order's
    // customer then. An orphan line is in no group.
    let mut expected_lines = Vec::new();
    for ((c, o, _), row) in &old.lines {
        if nodes_of_delta_joined.contains(&(*c, *o)) {
            expected_lines.push((
                Tup2(*c, *o),
                Tup4(
                    row.number,
                    decimal(row.price_cents)?,
                    discount(row.discount_hundredths)?,
                    date(&row.ship_date)?,
                ),
                1,
            ));
        }
    }
    expected_lines.sort();
    assert_eq!(
        tuples(
            &q3.lineitems_before(&joined_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_lines
    );
    Ok(())
}

/// Q12's two readers against brute force over the two index states. `O⁺` is read at the nodes
/// of the lines of `ΔL` that pass σ in the entry's old or new row (a line that fails it in both
/// makes no request), and `L⁻` at the nodes of `ΔO`, whatever σ says of the lines.
#[cfg(feature = "merged-index")]
fn check_q12_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    let passes =
        |line: &Line| line.commit_date < line.receipt_date && line.ship_date < line.commit_date;
    let nodes_of_passing_delta_lines: BTreeSet<(i64, i64)> = old
        .lines
        .keys()
        .chain(new.lines.keys())
        .filter(|key| old.lines.get(*key) != new.lines.get(*key))
        .filter(|key| {
            old.lines.get(*key).is_some_and(passes) || new.lines.get(*key).is_some_and(passes)
        })
        .map(|(c, o, _)| (*c, *o))
        .collect();
    let nodes_of_delta_orders = differing_nodes(&old.orders, &new.orders, |(c, o)| (*c, *o));

    let passing_lines_delta = snapshot(
        nodes_of_passing_delta_lines
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    Tup5(
                        0,
                        Date::from_days(0),
                        Date::from_days(0),
                        Date::from_days(0),
                        SqlString::from("request"),
                    ),
                    1,
                )
            })
            .collect(),
    );
    let orders_delta = snapshot(
        nodes_of_delta_orders
            .iter()
            .map(|(c, o)| (Tup2(*c, *o), Tup1(SqlString::from("request")), 1))
            .collect(),
    );

    // O⁺: the orders after the change, at the nodes of the passing lines of `ΔL`.
    let mut expected_orders = Vec::new();
    for ((c, o), order) in &new.orders {
        if nodes_of_passing_delta_lines.contains(&(*c, *o)) {
            expected_orders.push((
                Tup2(*c, *o),
                Tup1(SqlString::from(order.priority.as_str())),
                1,
            ));
        }
    }
    expected_orders.sort();
    assert_eq!(
        tuples(
            &q3.q12_orders_after(&passing_lines_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_orders
    );

    // L⁻: the lines before the change, at the nodes of `ΔO`, each at its order's customer then.
    let mut expected_lines = Vec::new();
    for ((c, o, _), row) in &old.lines {
        if nodes_of_delta_orders.contains(&(*c, *o)) {
            expected_lines.push((
                Tup2(*c, *o),
                Tup5(
                    row.number,
                    date(&row.ship_date)?,
                    date(&row.commit_date)?,
                    date(&row.receipt_date)?,
                    SqlString::from(row.ship_mode.as_str()),
                ),
                1,
            ));
        }
    }
    expected_lines.sort();
    assert_eq!(
        tuples(
            &q3.q12_lineitems_before(&orders_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_lines
    );
    Ok(())
}

/// Q4's readers against brute force over the two index states. `N⁺` and `O⁺` are read at the
/// nodes of the lines of `ΔL` that are late in the entry's old or new row (a line that is late in
/// neither makes no request), and `D⁻` at the nodes of `ΔO`, among the requests of both.
#[cfg(feature = "merged-index")]
fn check_q4_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    let is_late = |line: &Line| line.commit_date < line.receipt_date;
    let late_delta_nodes: BTreeSet<(i64, i64)> = old
        .lines
        .keys()
        .chain(new.lines.keys())
        .filter(|key| old.lines.get(*key) != new.lines.get(*key))
        .filter(|key| {
            old.lines.get(*key).is_some_and(is_late) || new.lines.get(*key).is_some_and(is_late)
        })
        .map(|(c, o, _)| (*c, *o))
        .collect();
    let order_delta_nodes = differing_nodes(&old.orders, &new.orders, |(c, o)| (*c, *o));
    // The late lines of each order node.
    let late_counts = |state: &IndexState| {
        let mut counts: BTreeMap<(i64, i64), i64> = BTreeMap::new();
        for ((c, o, _), line) in &state.lines {
            if is_late(line) {
                *counts.entry((*c, *o)).or_default() += 1;
            }
        }
        counts
    };
    let (late_before, late_after) = (late_counts(old), late_counts(new));

    let late_counts_delta = weighed_keys(
        late_delta_nodes
            .iter()
            .map(|(c, o)| (Tup2(*c, *o), 1))
            .collect(),
    );
    let late_delta = snapshot(
        late_delta_nodes
            .iter()
            .map(|(c, o)| (Tup2(*c, *o), (), 1))
            .collect(),
    );
    let orders_delta = snapshot(
        order_delta_nodes
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    Tup3(
                        Date::from_days(0),
                        SqlString::from("request"),
                        SqlString::default(),
                    ),
                    1,
                )
            })
            .collect(),
    );

    // N⁺: the late lines after the change, at the nodes of the late lines of `ΔL`.
    let expected_counts: Vec<_> = late_delta_nodes
        .iter()
        .filter_map(|node| {
            late_after
                .get(node)
                .map(|count| (Tup2(node.0, node.1), *count))
        })
        .collect();
    assert_eq!(
        weighed_key_tuples(
            &q3.q4_late_line_counts_after(&late_counts_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_counts
    );

    // O⁺: the orders after the change, at the same nodes.
    let mut expected_orders = Vec::new();
    for ((c, o), order) in &new.orders {
        if late_delta_nodes.contains(&(*c, *o)) {
            expected_orders.push((
                Tup2(*c, *o),
                Tup3(
                    date(&order.date)?,
                    SqlString::from(order.priority.as_str()),
                    SqlString::from(order.status.as_str()),
                ),
                1,
            ));
        }
    }
    expected_orders.sort();
    assert_eq!(
        tuples(
            &q3.q4_orders_after(&late_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_orders
    );

    // D⁻: the orders that had a late line before the change, at the nodes of both requests.
    let expected_before: Vec<_> = late_delta_nodes
        .union(&order_delta_nodes)
        .filter(|node| late_before.contains_key(*node))
        .map(|node| (Tup2(node.0, node.1), (), 1))
        .collect();
    assert_eq!(
        tuples(
            &q3.q4_late_orders_before(&orders_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_before
    );
    Ok(())
}

/// Q13's reads against brute force over the two index states. V13 owns no reader: its first term
/// reads the shared `O⁻` at the customers of `ΔC`, its saturation at the customers of `ΔO`, and
/// its second term reads the shared `C⁺` at those of `ΔO`. The batch of `O⁻` is the union of every
/// source's rows, so it holds exactly the orders before of the customers in either delta (with V13
/// built, every other source's customers are among them), each in `Some`.
#[cfg(feature = "merged-index")]
fn check_q13_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    let customers_of_delta_customers: BTreeSet<i64> = old
        .customers
        .keys()
        .chain(new.customers.keys())
        .filter(|key| old.customers.get(*key) != new.customers.get(*key))
        .copied()
        .collect();
    let customers_of_delta_orders: BTreeSet<i64> =
        differing_nodes(&old.orders, &new.orders, |(c, o)| (*c, *o))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
    let requested: BTreeSet<i64> = customers_of_delta_customers
        .union(&customers_of_delta_orders)
        .copied()
        .collect();
    let orders_delta = snapshot(requested.iter().map(|c| (Tup1(*c), (), 1)).collect());

    // O⁻: the orders before the change of the customers of either delta, each in `Some`.
    let mut expected_orders = Vec::new();
    for ((c, o), order) in &old.orders {
        if requested.contains(c) {
            expected_orders.push((
                Tup1(*c),
                Some(Tup5(
                    *o,
                    date(&order.date)?,
                    order.ship_priority,
                    decimal(order.total_price_cents)?,
                    SqlString::from(order.comment.as_str()),
                )),
                1,
            ));
        }
    }
    expected_orders.sort();
    assert_eq!(
        tuples(
            &q3.q13_orders_before(&orders_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_orders
    );

    // C⁺: the customers of `ΔO` after the change, the chain's shared reader with V13's source.
    let mut expected_customers: Vec<_> = customers_of_delta_orders
        .iter()
        .filter(|c| new.customers.contains_key(*c))
        .copied()
        .collect();
    expected_customers.sort_unstable();
    let delta_orders = snapshot(
        customers_of_delta_orders
            .iter()
            .map(|c| (Tup1(*c), (), 1))
            .collect(),
    );
    let customers_read: Vec<i64> = tuples(
        &q3.chain_customers_after(&delta_orders)
            .map_err(anyhow::Error::msg)?,
    )
    .into_iter()
    .map(|(key, ..)| key.0)
    .filter(|c| customers_of_delta_orders.contains(c))
    .collect();
    assert_eq!(customers_read, expected_customers);
    Ok(())
}

/// A snapshot of a key-only Z-set (the reader class `ZSetInput`'s batch), one row of weight 1 for
/// each key.
#[cfg(feature = "merged-index")]
fn zset_snapshot<K: DBData>(keys: Vec<K>) -> SpineSnapshot<OrdZSet<K>> {
    let batch = OrdZSet::from_keys((), keys.into_iter().map(|key| Tup2(key, 1)).collect());
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

/// The keys of a key-only Z-set with their weights, as `zset_snapshot` builds it.
#[cfg(feature = "merged-index")]
fn zset_tuples<K: DBData>(snapshot: &SpineSnapshot<OrdZSet<K>>) -> Vec<(K, i64)> {
    let mut cursor = snapshot.inner().cursor();
    let mut rows = Vec::new();
    while cursor.key_valid() {
        rows.push((
            cursor.key().downcast_checked::<K>().clone(),
            **cursor.weight(),
        ));
        cursor.step_key();
    }
    rows
}

/// Q21's five readers against brute force over the two index states. The hook builds every row, in
/// each order it opens: an order with a line in `ΔL` or a row in `ΔO` (`P⁺`'s own requests are
/// the orders of `ΔL`). An order's rows are built for each supplier of its lines, from the lines
/// before and after the change and from whether the order is fulfilled (`o_orderstatus = 'F'`)
/// before and after: `LO⁻` holds a pair's late lines before, `P⁺` the pairs after (in the orders
/// of `ΔL`), `N⁺` each pair's `(n_other, late_other)` after, `D⁻` the same before for the pairs
/// that had a line of another supplier, and `LO⁺` the pair's late lines after.
#[cfg(feature = "merged-index")]
fn check_q21_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    let is_late = |line: &Line| line.commit_date < line.receipt_date;
    let nodes_of_delta_lines = differing_nodes(&old.lines, &new.lines, |(c, o, _)| (*c, *o));
    let nodes_of_delta_orders = differing_nodes(&old.orders, &new.orders, |(c, o)| (*c, *o));
    let opened: BTreeSet<(i64, i64)> = nodes_of_delta_lines
        .union(&nodes_of_delta_orders)
        .copied()
        .collect();

    // An order's lines by supplier: `(lines, late lines)`, and the late lines' numbers.
    type Counts = BTreeMap<i64, (i64, i64)>;
    let counts_of = |state: &IndexState, node: (i64, i64)| -> (Counts, Vec<(i64, i32)>) {
        let mut counts = Counts::new();
        let mut late_lines = Vec::new();
        for ((_, _, number), line) in state
            .lines
            .range((node.0, node.1, i32::MIN)..=(node.0, node.1, i32::MAX))
        {
            let entry = counts.entry(line.supplier_key).or_default();
            entry.0 += 1;
            if is_late(line) {
                entry.1 += 1;
                late_lines.push((line.supplier_key, *number));
            }
        }
        (counts, late_lines)
    };
    let fulfilled = |state: &IndexState, node: (i64, i64)| {
        state.orders.get(&node).is_some_and(|o| o.status == "F")
    };
    // What the other suppliers of the order have: `(n_other, late_other)`.
    let others = |counts: &Counts, supplier: i64| -> (i64, i64) {
        counts
            .iter()
            .filter(|(other, _)| **other != supplier)
            .fold((0, 0), |sum, (_, (lines, late))| {
                (sum.0 + lines, sum.1 + late)
            })
    };

    let (mut lo_before, mut pairs_after, mut totals_after) = (Vec::new(), Vec::new(), Vec::new());
    let (mut output_before, mut lo_after) = (Vec::new(), Vec::new());
    for &node in &opened {
        let pair = |supplier: i64| Tup3(node.0, node.1, supplier);
        let ((counts_before, _), (counts_after, late_lines_after)) =
            (counts_of(old, node), counts_of(new, node));
        let (fulfilled_before, fulfilled_after) = (fulfilled(old, node), fulfilled(new, node));
        let suppliers: BTreeSet<i64> = counts_before
            .keys()
            .chain(counts_after.keys())
            .copied()
            .collect();
        for &supplier in &suppliers {
            let late_before = counts_before.get(&supplier).map_or(0, |c| c.1);
            let late_after = counts_after.get(&supplier).map_or(0, |c| c.1);
            if fulfilled_before && late_before > 0 {
                lo_before.push((pair(supplier), late_before));
                let other = others(&counts_before, supplier);
                if other.0 > 0 {
                    output_before.push((pair(supplier), Tup2(other.0, other.1), 1));
                }
            }
            if fulfilled_after && late_after > 0 {
                if nodes_of_delta_lines.contains(&node) {
                    pairs_after.push((Tup2(node.0, node.1), supplier, 1));
                }
                let other = others(&counts_after, supplier);
                if other.0 != 0 {
                    totals_after.push((pair(supplier), Tup2(other.0, other.1)));
                }
            }
        }
        if fulfilled_after {
            for (supplier, number) in late_lines_after {
                lo_after.push((pair(supplier), number, 1));
            }
        }
    }
    lo_before.sort();
    pairs_after.sort();
    totals_after.sort();
    output_before.sort();
    lo_after.sort();

    // One request for each opened order (a pair of supplier 0 names its order's prefix).
    let order_pairs: Vec<_> = opened.iter().map(|(c, o)| Tup3(*c, *o, 0)).collect();
    let line_nodes_delta = snapshot(
        nodes_of_delta_lines
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    merged_index_col::col_deltas::LineRow::default(),
                    1,
                )
            })
            .collect(),
    );
    assert_eq!(
        zset_tuples(
            &q3.q21_lo_weights_before(&zset_snapshot(order_pairs.clone()))
                .map_err(anyhow::Error::msg)?
        ),
        lo_before
    );
    assert_eq!(
        tuples(
            &q3.q21_pairs_after(&line_nodes_delta)
                .map_err(anyhow::Error::msg)?
        ),
        pairs_after
    );
    assert_eq!(
        weighed_key_tuples(
            &q3.q21_totals_after(&weighed_keys(
                order_pairs.iter().map(|pair| (*pair, Tup2(0, 0))).collect()
            ))
            .map_err(anyhow::Error::msg)?
        ),
        totals_after
    );
    let pair_delta = snapshot(order_pairs.iter().map(|pair| (*pair, (), 1)).collect());
    assert_eq!(
        tuples(
            &q3.q21_output_before(&pair_delta)
                .map_err(anyhow::Error::msg)?
        ),
        output_before
    );
    assert_eq!(
        tuples(&q3.q21_lo_after(&pair_delta).map_err(anyhow::Error::msg)?),
        lo_after
    );
    Ok(())
}

/// Q22's two readers against brute force over the two index states. `N⁺` is read at the customers
/// of `ΔO`, the customers that an order of the delta names, and `D⁻` at those and at the customers
/// of `ΔC`: the customers whose row differs, which the join's driving delta keys.
#[cfg(feature = "merged-index")]
fn check_q22_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    let customers_of_delta_orders: BTreeSet<i64> =
        differing_nodes(&old.orders, &new.orders, |(c, o)| (*c, *o))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
    let customers_of_delta_customers: BTreeSet<i64> = old
        .customers
        .keys()
        .chain(new.customers.keys())
        .filter(|key| old.customers.get(*key) != new.customers.get(*key))
        .copied()
        .collect();
    let customers_read_before: BTreeSet<i64> = customers_of_delta_orders
        .union(&customers_of_delta_customers)
        .copied()
        .collect();
    // The orders of each customer, whether or not the customer exists.
    let order_counts = |state: &IndexState| {
        let mut counts: BTreeMap<i64, i64> = BTreeMap::new();
        for (c, _) in state.orders.keys() {
            *counts.entry(*c).or_default() += 1;
        }
        counts
    };
    let (counts_before, counts_after) = (order_counts(old), order_counts(new));

    let orders_delta = weighed_keys(
        customers_of_delta_orders
            .iter()
            .map(|c| (Tup1(*c), 1))
            .collect(),
    );
    let read_before_delta = snapshot(
        customers_read_before
            .iter()
            .map(|c| (Tup1(*c), (), 1))
            .collect(),
    );

    // N⁺: each customer's order count after the change, at the customers of `ΔO`.
    let expected_after: Vec<_> = customers_of_delta_orders
        .iter()
        .filter_map(|c| counts_after.get(c).map(|count| (Tup1(*c), *count)))
        .collect();
    assert_eq!(
        weighed_key_tuples(
            &q3.q22_order_counts_after(&orders_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_after
    );

    // D⁻: the customers that had an order before the change, at the customers of both requests.
    let expected_before: Vec<_> = customers_read_before
        .iter()
        .filter(|c| counts_before.contains_key(*c))
        .map(|c| (Tup1(*c), Some(true), 1))
        .collect();
    assert_eq!(
        tuples(
            &q3.q22_ordering_customers_before(&read_before_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_before
    );
    Ok(())
}

/// Q18's two readers against brute force over the two index states. `S⁺` is read at the nodes of
/// the lines of `ΔL` (every line takes part), and `Q⁻` at the nodes of `ΔL` and of `ΔJ`, the
/// orders whose row of `J = O ⋈ C` differs in any column the chain carries.
#[cfg(feature = "merged-index")]
fn check_q18_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    let quantity_sum = |hundredths: i64| -> Result<SqlDecimal<38, 2>> {
        SqlDecimal::new(i128::from(hundredths), 2).context("invalid quantity sum")
    };
    let nodes_of_delta_lines = differing_nodes(&old.lines, &new.lines, |(c, o, _)| (*c, *o));
    // `J`'s row of each order, in every column of the chain's union: the customer's, then the
    // order's.
    let joined_rows = |state: &IndexState| -> BTreeMap<(i64, i64), _> {
        state
            .orders
            .iter()
            .filter_map(|((c, o), order)| {
                state.customers.get(c).map(|customer| {
                    (
                        (*c, *o),
                        (
                            customer.clone(),
                            order.date.clone(),
                            order.ship_priority,
                            order.total_price_cents,
                        ),
                    )
                })
            })
            .collect()
    };
    let nodes_of_delta_joined = differing_nodes(&joined_rows(old), &joined_rows(new), |node| *node);
    let nodes_read_before: BTreeSet<(i64, i64)> = nodes_of_delta_lines
        .union(&nodes_of_delta_joined)
        .copied()
        .collect();
    // The lines of each order: their count and the sum of their quantities.
    let totals = |state: &IndexState| {
        let mut totals: BTreeMap<(i64, i64), (i64, i64)> = BTreeMap::new();
        for ((c, o, _), line) in &state.lines {
            let total = totals.entry((*c, *o)).or_default();
            total.0 += line.quantity_hundredths;
            total.1 += 1;
        }
        totals
    };
    let (totals_before, totals_after) = (totals(old), totals(new));

    let lines_delta = weighed_keys(
        nodes_of_delta_lines
            .iter()
            .map(|(c, o)| (Tup2(*c, *o), Tup3(quantity_sum(0).unwrap(), 1, 1)))
            .collect(),
    );
    let joined_delta = snapshot(
        nodes_read_before
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    Tup2(
                        Tup7(
                            SqlString::from(""),
                            SqlString::from(""),
                            SqlString::from(""),
                            0_i64,
                            SqlString::from(""),
                            decimal(0).unwrap(),
                            SqlString::from(""),
                        ),
                        Tup4(
                            Date::from_days(0),
                            0,
                            decimal(0).unwrap(),
                            SqlString::from(""),
                        ),
                    ),
                    1,
                )
            })
            .collect(),
    );

    // S⁺: each order's total after the change, at the nodes of `ΔL`: its sum and its line count
    // twice, native's weight for a linear sum.
    let mut expected_after = Vec::new();
    for node in &nodes_of_delta_lines {
        if let Some((hundredths, count)) = totals_after.get(node) {
            expected_after.push((
                Tup2(node.0, node.1),
                Tup3(quantity_sum(*hundredths)?, *count, *count),
            ));
        }
    }
    assert_eq!(
        weighed_key_tuples(
            &q3.q18_sums_after(&lines_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_after
    );

    // Q⁻: the sums before the change of the orders that had a line, at the nodes of both
    // requests.
    let mut expected_before = Vec::new();
    for node in &nodes_read_before {
        if let Some((hundredths, _)) = totals_before.get(node) {
            expected_before.push((Tup2(node.0, node.1), quantity_sum(*hundredths)?, 1));
        }
    }
    assert_eq!(
        tuples(
            &q3.q18_sums_before(&joined_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_before
    );
    Ok(())
}

/// Q10's customer columns as `C⁺` and `ΔC` hold them.
#[cfg(feature = "merged-index")]
fn q10_customer(customer: &Customer) -> Result<merged_index_col::narrow::Q10Customer> {
    Ok(Tup6(
        SqlString::from(customer.name.as_str()),
        SqlString::from(customer.address.as_str()),
        customer.nation_key,
        SqlString::from(customer.phone.as_str()),
        decimal(customer.balance_cents)?,
        SqlString::from(customer.comment.as_str()),
    ))
}

/// Q10's line columns as `L⁻` and `ΔL` hold them.
#[cfg(feature = "merged-index")]
fn q10_line(line: &Line) -> Result<merged_index_col::narrow::Q10Line> {
    Ok(Tup4(
        line.number,
        decimal(line.price_cents)?,
        discount(line.discount_hundredths)?,
        SqlString::from(line.return_flag.as_str()),
    ))
}

/// A row of `J = O ⋈ C` as `J⁺` holds it: the customer's columns, then the order's date.
#[cfg(feature = "merged-index")]
fn q10_joined(customer: &Customer, order: &Order) -> Result<merged_index_col::narrow::Q10Joined> {
    let c = q10_customer(customer)?;
    Ok(Tup7(c.0, c.1, c.2, c.3, c.4, c.5, date(&order.date)?))
}

/// Q10's four readers against brute force over the two index states. `C⁺`, `O⁻` and `J⁺` are read
/// at the nodes of the entries of `Dlt` (every changed row, whatever column changed), `J⁺` only
/// at the lines that are returned in the entry's old or new row, and `L⁻` at the nodes where `ΔJ`
/// has a row in Q10's columns, whatever σ says of the lines.
#[cfg(feature = "merged-index")]
fn check_q10_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    // A reader's requests come from the entries of `Dlt`, which exist whenever any column of a row
    // changes (a customer's market segment too, though Q10 does not read it), as in the checks of
    // the other queries. `ΔJ`, which the hook computes from the deltas in Q10's own columns after
    // they consolidate, is the exception: `L⁻` is read only where a row of `J` differs.
    let customer_columns = |customer: &Customer| {
        (
            customer.name.clone(),
            customer.address.clone(),
            customer.nation_key,
            customer.phone.clone(),
            customer.balance_cents,
            customer.comment.clone(),
        )
    };
    let customers_of_delta_customers: BTreeSet<i64> =
        differing_nodes(&old.customers, &new.customers, |c| (*c, 0))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
    let customers_of_delta_orders: BTreeSet<i64> =
        differing_nodes(&old.orders, &new.orders, |(c, o)| (*c, *o))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
    let returned = |line: &Line| line.return_flag == "R";
    let delta_line_keys: BTreeSet<(i64, i64, i32)> = old
        .lines
        .keys()
        .chain(new.lines.keys())
        .filter(|key| old.lines.get(*key) != new.lines.get(*key))
        .copied()
        .collect();
    let nodes_of_returned_delta_lines: BTreeSet<(i64, i64)> = delta_line_keys
        .iter()
        .filter(|key| {
            old.lines.get(*key).is_some_and(returned) || new.lines.get(*key).is_some_and(returned)
        })
        .map(|(c, o, _)| (*c, *o))
        .collect();
    // `ΔJ = J(after) - J(before)`, where `J` holds Q10's customer columns and the order's date.
    let joined_rows = |state: &IndexState| -> BTreeMap<(i64, i64), _> {
        state
            .orders
            .iter()
            .filter_map(|((c, o), order)| {
                state
                    .customers
                    .get(c)
                    .map(|customer| ((*c, *o), (customer_columns(customer), order.date.clone())))
            })
            .collect()
    };
    let (joined_before, joined_after) = (joined_rows(old), joined_rows(new));
    let nodes_of_delta_joined = differing_nodes(&joined_before, &joined_after, |node| *node);

    let orders_delta = snapshot(
        customers_of_delta_orders
            .iter()
            .map(|c| (Tup1(*c), Tup2(0, Date::from_days(0)), 1))
            .collect(),
    );
    let customers_delta = snapshot(
        customers_of_delta_customers
            .iter()
            .map(|c| {
                (
                    Tup1(*c),
                    Tup6(
                        SqlString::from("request"),
                        SqlString::from(""),
                        0,
                        SqlString::from(""),
                        decimal(0).unwrap(),
                        SqlString::from(""),
                    ),
                    1,
                )
            })
            .collect(),
    );
    let returned_lines_delta = snapshot(
        nodes_of_returned_delta_lines
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    Tup4(
                        0,
                        decimal(0).unwrap(),
                        discount(0).unwrap(),
                        SqlString::from("R"),
                    ),
                    1,
                )
            })
            .collect(),
    );
    let joined_delta = snapshot(
        nodes_of_delta_joined
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    Tup7(
                        SqlString::from("request"),
                        SqlString::from(""),
                        0,
                        SqlString::from(""),
                        decimal(0).unwrap(),
                        SqlString::from(""),
                        Date::from_days(0),
                    ),
                    1,
                )
            })
            .collect(),
    );

    // C⁺: the customers of `ΔO`, after the change, in Q10's columns.
    let mut expected_customers = Vec::new();
    for c in &customers_of_delta_orders {
        if let Some(customer) = new.customers.get(c) {
            expected_customers.push((Tup1(*c), q10_customer(customer)?, 1));
        }
    }
    expected_customers.sort();
    assert_eq!(
        tuples(
            &q3.q10_customers_after(&orders_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_customers
    );

    // O⁻: the orders of the customers of `ΔC`, before the change.
    let mut expected_orders = Vec::new();
    for ((c, o), order) in &old.orders {
        if customers_of_delta_customers.contains(c) {
            expected_orders.push((Tup1(*c), Tup2(*o, date(&order.date)?), 1));
        }
    }
    expected_orders.sort();
    assert_eq!(
        tuples(
            &q3.q10_orders_before(&customers_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_orders
    );

    // J⁺: the joined orders after the change, at the nodes of the returned lines of `ΔL`.
    let mut expected_joined = Vec::new();
    for ((c, o), order) in &new.orders {
        if nodes_of_returned_delta_lines.contains(&(*c, *o)) {
            if let Some(customer) = new.customers.get(c) {
                expected_joined.push((Tup2(*c, *o), q10_joined(customer, order)?, 1));
            }
        }
    }
    expected_joined.sort();
    assert_eq!(
        tuples(
            &q3.q10_joined_orders_after(&returned_lines_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_joined
    );

    // L⁻: the lines before the change at the nodes where `ΔJ` has a row, returned or not.
    let mut expected_lines = Vec::new();
    for ((c, o, _), row) in &old.lines {
        if nodes_of_delta_joined.contains(&(*c, *o)) {
            expected_lines.push((Tup2(*c, *o), q10_line(row)?, 1));
        }
    }
    expected_lines.sort();
    assert_eq!(
        tuples(
            &q3.q10_lineitems_before(&joined_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_lines
    );
    Ok(())
}

/// Q5's customer column as `C⁺` holds it.
#[cfg(feature = "merged-index")]
fn q5_customer(customer: &Customer) -> merged_index_col::narrow::Q5Customer {
    Tup1(customer.nation_key)
}

/// Q5's line columns as `L⁻` and `ΔL` hold them.
#[cfg(feature = "merged-index")]
fn q5_line(line: &Line) -> Result<merged_index_col::narrow::Q5Line> {
    Ok(Tup4(
        line.number,
        decimal(line.price_cents)?,
        discount(line.discount_hundredths)?,
        line.supplier_key,
    ))
}

/// A row of `J = O ⋈ C` as `J⁺` holds it for Q5: the customer's nation, then the order's date.
#[cfg(feature = "merged-index")]
fn q5_joined(customer: &Customer, order: &Order) -> Result<merged_index_col::narrow::Q5Joined> {
    Ok(Tup2(customer.nation_key, date(&order.date)?))
}

/// Q5's four readers against brute force over the two index states. `C⁺`, `O⁻` and `J⁺` are read
/// at the nodes of the entries of `Dlt`, `J⁺` at every changed line (V5 asks for the order of
/// every line, as V3 does), and `L⁻` at the nodes where `ΔJ` has a row in Q5's columns, the
/// customer's nation and the order's date.
#[cfg(feature = "merged-index")]
fn check_q5_readers(q3: &ColViews, old: &IndexState, new: &IndexState) -> Result<()> {
    let customers_of_delta_customers: BTreeSet<i64> =
        differing_nodes(&old.customers, &new.customers, |c| (*c, 0))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
    let customers_of_delta_orders: BTreeSet<i64> =
        differing_nodes(&old.orders, &new.orders, |(c, o)| (*c, *o))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
    let nodes_of_delta_lines = differing_nodes(&old.lines, &new.lines, |(c, o, _)| (*c, *o));
    // `ΔJ = J(after) - J(before)`, where `J` holds Q5's columns.
    let joined_rows = |state: &IndexState| -> BTreeMap<(i64, i64), _> {
        state
            .orders
            .iter()
            .filter_map(|((c, o), order)| {
                state
                    .customers
                    .get(c)
                    .map(|customer| ((*c, *o), (customer.nation_key, order.date.clone())))
            })
            .collect()
    };
    let (joined_before, joined_after) = (joined_rows(old), joined_rows(new));
    let nodes_of_delta_joined = differing_nodes(&joined_before, &joined_after, |node| *node);

    let orders_delta = snapshot(
        customers_of_delta_orders
            .iter()
            .map(|c| (Tup1(*c), Tup2(0, Date::from_days(0)), 1))
            .collect(),
    );
    let customers_delta = snapshot(
        customers_of_delta_customers
            .iter()
            .map(|c| (Tup1(*c), Tup1(0_i64), 1))
            .collect(),
    );
    let lines_delta = snapshot(
        nodes_of_delta_lines
            .iter()
            .map(|(c, o)| {
                (
                    Tup2(*c, *o),
                    Tup4(0, decimal(0).unwrap(), discount(0).unwrap(), 0_i64),
                    1,
                )
            })
            .collect(),
    );
    let joined_delta = snapshot(
        nodes_of_delta_joined
            .iter()
            .map(|(c, o)| (Tup2(*c, *o), Tup2(0_i64, Date::from_days(0)), 1))
            .collect(),
    );

    // C⁺: the customers of `ΔO`, after the change, in Q5's column.
    let mut expected_customers = Vec::new();
    for c in &customers_of_delta_orders {
        if let Some(customer) = new.customers.get(c) {
            expected_customers.push((Tup1(*c), q5_customer(customer), 1));
        }
    }
    expected_customers.sort();
    assert_eq!(
        tuples(
            &q3.q5_customers_after(&orders_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_customers
    );

    // O⁻: the orders of the customers of `ΔC`, before the change.
    let mut expected_orders = Vec::new();
    for ((c, o), order) in &old.orders {
        if customers_of_delta_customers.contains(c) {
            expected_orders.push((Tup1(*c), Tup2(*o, date(&order.date)?), 1));
        }
    }
    expected_orders.sort();
    assert_eq!(
        tuples(
            &q3.q5_orders_before(&customers_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_orders
    );

    // J⁺: the joined orders after the change, at the nodes of every changed line.
    let mut expected_joined = Vec::new();
    for ((c, o), order) in &new.orders {
        if nodes_of_delta_lines.contains(&(*c, *o)) {
            if let Some(customer) = new.customers.get(c) {
                expected_joined.push((Tup2(*c, *o), q5_joined(customer, order)?, 1));
            }
        }
    }
    expected_joined.sort();
    assert_eq!(
        tuples(
            &q3.q5_joined_orders_after(&lines_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_joined
    );

    // L⁻: the lines before the change at the nodes where `ΔJ` has a row.
    let mut expected_lines = Vec::new();
    for ((c, o, _), row) in &old.lines {
        if nodes_of_delta_joined.contains(&(*c, *o)) {
            expected_lines.push((Tup2(*c, *o), q5_line(row)?, 1));
        }
    }
    expected_lines.sort();
    assert_eq!(
        tuples(
            &q3.q5_lineitems_before(&joined_delta)
                .map_err(anyhow::Error::msg)?
        ),
        expected_lines
    );
    Ok(())
}

/// Checks one view's emitted delta and materialized state against the independent join, and
/// returns the view's part of a transcript entry: its delta and its state.
fn verify_view<R: ViewRow + serde::Serialize>(
    catalog: &impl CircuitCatalog,
    view: &str,
    before: &BTreeMap<R, i64>,
    after: &BTreeMap<R, i64>,
    name: &str,
) -> Result<Value> {
    let output = catalog
        .output_handles(&SqlIdentifier::from(view))
        .with_context(|| format!("missing {view} output"))?;
    let actual_delta = read_output::<R>(&*output.delta_handle)?;
    let expected_delta = difference(before, after);
    assert_eq!(actual_delta, expected_delta, "{name}: {view} delta");
    let snapshot = output
        .integrate_handle
        .as_ref()
        .with_context(|| format!("{view} has no materialized snapshot"))?;
    let actual_view = read_output::<R>(&**snapshot)?;
    assert_eq!(&actual_view, after, "{name}: materialized {view}");
    Ok(json!({
        "delta": actual_delta.into_iter().collect::<Vec<_>>(),
        "view": actual_view.into_iter().collect::<Vec<_>>(),
    }))
}

/// One transcript entry: the transaction's name and, for each view, its delta and its state. The
/// layout (one object per view, keyed by the view's name) was confirmed by the user on 2026-12-07;
/// a view's object holds exactly what a one-view entry held before `V12`, so the `V3` objects of
/// the old entries are these entries' `V3` fields, and the `V12` objects of the entries of
/// measurement version 27 are these entries' `V12` fields.
fn verify_output(
    catalog: &impl CircuitCatalog,
    before: &ViewStates,
    after: &ViewStates,
    name: &str,
) -> Result<Value> {
    // One object per view of the build's set, so the entry of a subset build is the full set's
    // entry without the other views' objects (`views.py transcripts`).
    let mut entry = serde_json::Map::new();
    entry.insert("transaction".into(), json!(name));
    if View::V3.is_built() {
        entry.insert(
            "V3".into(),
            verify_view(catalog, "V3", &before.v3, &after.v3, name)?,
        );
    }
    if View::V12.is_built() {
        entry.insert(
            "V12".into(),
            verify_view(catalog, "V12", &before.v12, &after.v12, name)?,
        );
    }
    if View::V4.is_built() {
        entry.insert(
            "V4".into(),
            verify_view(catalog, "V4", &before.v4, &after.v4, name)?,
        );
    }
    if View::V10.is_built() {
        entry.insert(
            "V10".into(),
            verify_view(catalog, "V10", &before.v10, &after.v10, name)?,
        );
    }
    if View::V5.is_built() {
        entry.insert(
            "V5".into(),
            verify_view(catalog, "V5", &before.v5, &after.v5, name)?,
        );
    }
    if View::V18.is_built() {
        entry.insert(
            "V18".into(),
            verify_view(catalog, "V18", &before.v18, &after.v18, name)?,
        );
    }
    if View::V7.is_built() {
        entry.insert(
            "V7".into(),
            verify_view(catalog, "V7", &before.v7, &after.v7, name)?,
        );
    }
    if View::V8.is_built() {
        entry.insert(
            "V8".into(),
            verify_view(catalog, "V8", &before.v8, &after.v8, name)?,
        );
    }
    if View::V22.is_built() {
        entry.insert(
            "V22".into(),
            verify_view(catalog, "V22", &before.v22, &after.v22, name)?,
        );
    }
    if View::V13.is_built() {
        entry.insert(
            "V13".into(),
            verify_view(catalog, "V13", &before.v13, &after.v13, name)?,
        );
    }
    if View::V21.is_built() {
        entry.insert(
            "V21".into(),
            verify_view(catalog, "V21", &before.v21, &after.v21, name)?,
        );
    }
    Ok(Value::Object(entry))
}

/// Publishes the net delta to the merged index and checks the readers against the references
/// before and after the change.
#[cfg(feature = "merged-index")]
fn publish(
    pipeline: &mut Pipeline,
    net_delta: &Change,
    before: &Reference,
    after: &Reference,
) -> Result<()> {
    publish_net_delta(pipeline, net_delta, after)?;
    check_readers(&pipeline.q3_state, before, after, net_delta)
}

/// One fixture of a transcript: its name, its change, and whether the circuits run it as one
/// transaction of several steps.
type Fixture = (&'static str, Change, bool);

/// Runs the fixtures in order through a fresh pipeline, checking each against the references
/// and the base relations, and returns the transcript: each fixture's delta and state of each
/// view.
/// `session_pass` is the reconstructed build's scan-session pass; the native build has no
/// session.
fn replay(fixtures: Vec<Fixture>, session_pass: Pass) -> Result<Vec<Value>> {
    replay_with_image(
        fixtures,
        session_pass,
        None,
        false,
        None,
        MemoryModel::Rss,
        (CompactionMemory::Pool, None),
    )
}

/// A scratch storage directory for one test, removed when dropped.
struct ScratchStorage(PathBuf);

impl ScratchStorage {
    fn new(name: &str) -> Result<Self> {
        let path = std::env::temp_dir().join(format!("q3-image-{name}-{}", std::process::id()));
        if path.exists() {
            std::fs::remove_dir_all(&path)?;
        }
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for ScratchStorage {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Like [`replay`]. With `image_after = Some(count)`, the pipeline keeps its state in a scratch
/// storage directory, writes an image (`Pipeline::write_checkpoint`) after the first `count`
/// fixtures, and runs the rest on a pipeline reopened from that image in a new runtime, as a
/// refresh process does (`Pipeline::reopen`, then `republish`).
#[cfg_attr(not(feature = "merged-index"), allow(unused_variables))]
///
/// `index_prefix_filter` gives the merged index's files prefix filters (`--index-prefix-filter`).
/// `memtable_mib` gives the integral spines memtables (`--memtable-mib`); a memtable needs
/// storage, so it keeps the state in a scratch directory even without an image.
/// `memory_model` is DBSP's (`--memory-model`); `Budgets` needs `memtable_mib`.
/// `compaction_memory` is how compaction's memory is bounded (`--compaction-memory`, with
/// `--compaction-jobs` as the pool's limit); `Charge`, and any limit, need `Budgets`.
fn replay_with_image(
    fixtures: Vec<Fixture>,
    session_pass: Pass,
    image_after: Option<usize>,
    index_prefix_filter: bool,
    memtable_mib: Option<usize>,
    memory_model: MemoryModel,
    (compaction_memory, compaction_jobs): (CompactionMemory, Option<usize>),
) -> Result<Vec<Value>> {
    let storage = (image_after.is_some() || memtable_mib.is_some())
        .then(|| {
            // Tests run concurrently in one process: name the directory by every parameter.
            ScratchStorage::new(&format!(
                "{session_pass:?}-prefix-{index_prefix_filter}-image-{image_after:?}-memtable-{memtable_mib:?}-{memory_model:?}-compaction-{compaction_memory:?}-{compaction_jobs:?}"
            ))
        })
        .transpose()?;
    let config = || -> Result<CircuitConfig> {
        let config = CircuitConfig::with_workers(1).with_splitter_chunk_size_records(8);
        Ok(match &storage {
            None => config,
            Some(storage) => config.with_storage(Some(CircuitStorageConfig::for_config(
                StorageConfig {
                    path: storage.0.to_string_lossy().into_owned(),
                    cache: StorageCacheConfig::default(),
                },
                StorageOptions {
                    memtable_mib,
                    memory_model,
                    compaction_memory,
                    compaction_jobs,
                    ..StorageOptions::default()
                },
            )?)),
        })
    };
    let prepare = |pipeline: &mut Pipeline| {
        pipeline.enable_contract_check();
        #[cfg(feature = "merged-index")]
        {
            pipeline.session_pass = session_pass;
        }
    };
    let mut pipeline = Pipeline::new(config()?, index_prefix_filter)?;
    prepare(&mut pipeline);
    let mut state = Reference::default();
    let mut transcript = Vec::new();

    for (position, (name, change, multi_step)) in fixtures.into_iter().enumerate() {
        if image_after == Some(position) {
            let image = pipeline.write_checkpoint()?;
            drop(pipeline);
            pipeline = Pipeline::reopen(config()?, &image, index_prefix_filter)?;
            prepare(&mut pipeline);
            let mut base = workload::BaseState::new(&pipeline.base.catalog)?;
            republish(&mut pipeline, &mut base)?;
            assert!(base.matches(&state)?, "{name}: the reopened base relations");
        }
        let before = state.clone();
        let before_view = ViewStates::of(&before);
        let mut expected_after = before.clone();
        apply_reference(&mut expected_after, &change);
        let after_view = ViewStates::of(&expected_after);

        let net_delta = run_base(&mut pipeline, &mut state, change.clone(), multi_step)?;
        assert_eq!(
            (
                net_delta.nations.len(),
                net_delta.regions.len(),
                net_delta.suppliers.len(),
                net_delta.parts.len(),
                net_delta.customers.len(),
                net_delta.orders.len(),
                net_delta.lines.len()
            ),
            (
                change.nations.len(),
                change.regions.len(),
                change.suppliers.len(),
                change.parts.len(),
                change.customers.len(),
                change.orders.len(),
                change.lines.len()
            ),
            "{name}: the net delta has one entry per changed row"
        );
        assert!(
            workload::BaseState::new(&pipeline.base.catalog)?.matches(&state)?,
            "{name}: base relations"
        );
        #[cfg(feature = "merged-index")]
        publish(&mut pipeline, &net_delta, &before, &expected_after)?;
        run_view(&mut pipeline, net_delta, multi_step)?;

        let reached = ViewStates::of(&state);
        assert_eq!(reached.v3, after_view.v3, "{name}: fixture state of V3");
        assert_eq!(reached.v12, after_view.v12, "{name}: fixture state of V12");
        assert_eq!(reached.v4, after_view.v4, "{name}: fixture state of V4");
        assert_eq!(reached.v10, after_view.v10, "{name}: fixture state of V10");
        assert_eq!(reached.v5, after_view.v5, "{name}: fixture state of V5");
        assert_eq!(reached.v18, after_view.v18, "{name}: fixture state of V18");
        assert_eq!(reached.v7, after_view.v7, "{name}: fixture state of V7");
        assert_eq!(reached.v8, after_view.v8, "{name}: fixture state of V8");
        assert_eq!(reached.v22, after_view.v22, "{name}: fixture state of V22");
        assert_eq!(reached.v13, after_view.v13, "{name}: fixture state of V13");
        assert_eq!(reached.v21, after_view.v21, "{name}: fixture state of V21");
        transcript.push(verify_output(
            &pipeline.view.catalog,
            &before_view,
            &after_view,
            name,
        )?);
    }
    Ok(transcript)
}

/// Writes a transcript to the file that `variable` names, if it is set. The transcript of the
/// native build and the reconstructed build's must be byte-identical.
fn write_transcript(variable: &str, transcript: &[Value]) -> Result<()> {
    if let Some(path) = std::env::var_os(variable) {
        std::fs::write(path, serde_json::to_vec_pretty(transcript)?)?;
    }
    Ok(())
}

/// The V3 transcript of the two-circuit pipeline must stay byte-identical to the transcript
/// that the one-circuit program produced, and to the other mode's transcript. Each fixture is
/// also checked against the base relations, which the base circuit maintains.
#[test]
fn rf1_rf2_transcript() -> Result<()> {
    let transcript = replay(rf1_rf2_fixtures(), Pass::Seek)?;
    assert_eq!(transcript.len(), 13);
    write_transcript("Q3_VERIFICATION_TRANSCRIPT", &transcript)
}

/// A pipeline reopened from an image continues exactly where the pipeline that wrote it
/// stopped: splitting the fixtures at any point by an image and a new runtime leaves the V3
/// transcript byte-identical to the single runtime's. This is the guarantee that a refresh
/// process started from a loaded image depends on.
#[test]
fn an_image_reopens_where_its_writer_stopped() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let whole = serde_json::to_vec(&replay(fixtures(), Pass::Seek)?)?;
        for split in [1, fixtures().len() / 2, fixtures().len() - 1] {
            let reopened = replay_with_image(
                fixtures(),
                Pass::Seek,
                Some(split),
                false,
                None,
                MemoryModel::Rss,
                (CompactionMemory::Pool, None),
            )?;
            assert_eq!(
                serde_json::to_vec(&reopened)?,
                whole,
                "an image after {split} fixtures"
            );
        }
    }
    Ok(())
}

/// The merged index's prefix filter (measurement version 17) leaves every transcript unchanged,
/// whole and across an image. Reopened from an image, every run is a file with a prefix filter,
/// so the group seeks after the split probe the filters and park the runs without the group.
#[cfg(feature = "merged-index")]
#[test]
fn transcripts_do_not_depend_on_the_index_prefix_filter() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let whole = serde_json::to_vec(&replay(fixtures(), Pass::Seek)?)?;
        assert_eq!(
            serde_json::to_vec(&replay_with_image(
                fixtures(),
                Pass::Seek,
                None,
                true,
                None,
                MemoryModel::Rss,
                (CompactionMemory::Pool, None)
            )?)?,
            whole
        );
        for split in [1, fixtures().len() / 2] {
            let reopened = replay_with_image(
                fixtures(),
                Pass::Seek,
                Some(split),
                true,
                None,
                MemoryModel::Rss,
                (CompactionMemory::Pool, None),
            )?;
            assert_eq!(
                serde_json::to_vec(&reopened)?,
                whole,
                "an image after {split} fixtures, with prefix filters"
            );
        }
    }
    Ok(())
}

/// The integral spines' memtables leave every transcript unchanged, whole and across an image:
/// the image saves each memtable as a run, and the reopened pipeline fills new memtables.
#[test]
fn transcripts_do_not_depend_on_the_memtable() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let whole = serde_json::to_vec(&replay(fixtures(), Pass::Seek)?)?;
        assert_eq!(
            serde_json::to_vec(&replay_with_image(
                fixtures(),
                Pass::Seek,
                None,
                false,
                Some(1),
                MemoryModel::Rss,
                (CompactionMemory::Pool, None)
            )?)?,
            whole
        );
        for split in [1, fixtures().len() / 2] {
            let reopened = replay_with_image(
                fixtures(),
                Pass::Seek,
                Some(split),
                false,
                Some(1),
                MemoryModel::Rss,
                (CompactionMemory::Pool, None),
            )?;
            assert_eq!(
                serde_json::to_vec(&reopened)?,
                whole,
                "an image after {split} fixtures, with memtables"
            );
        }
    }
    Ok(())
}

/// The `budgets` memory model leaves every transcript unchanged, whole and across an image: it
/// changes where runs live and what the cache holds, not what the circuits compute.
#[test]
fn transcripts_do_not_depend_on_the_memory_model() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let whole = serde_json::to_vec(&replay(fixtures(), Pass::Seek)?)?;
        assert_eq!(
            serde_json::to_vec(&replay_with_image(
                fixtures(),
                Pass::Seek,
                None,
                false,
                Some(1),
                MemoryModel::Budgets,
                (CompactionMemory::Pool, None)
            )?)?,
            whole
        );
        for split in [1, fixtures().len() / 2] {
            let reopened = replay_with_image(
                fixtures(),
                Pass::Seek,
                Some(split),
                false,
                Some(1),
                MemoryModel::Budgets,
                (CompactionMemory::Pool, None),
            )?;
            assert_eq!(
                serde_json::to_vec(&reopened)?,
                whole,
                "an image after {split} fixtures, under budgets"
            );
        }
    }
    Ok(())
}

/// Compaction memory leaves every transcript unchanged, whole and across an image: the pool
/// (at limits 1 and 2) and the charge change when a merge or a seal starts, not what it
/// computes.
#[test]
fn transcripts_do_not_depend_on_compaction_memory() -> Result<()> {
    let settings = [
        (CompactionMemory::Pool, Some(1)),
        (CompactionMemory::Pool, Some(2)),
        (CompactionMemory::Charge, None),
    ];
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let whole = serde_json::to_vec(&replay(fixtures(), Pass::Seek)?)?;
        for setting in settings {
            assert_eq!(
                serde_json::to_vec(&replay_with_image(
                    fixtures(),
                    Pass::Seek,
                    None,
                    false,
                    Some(1),
                    MemoryModel::Budgets,
                    setting
                )?)?,
                whole,
                "{setting:?}"
            );
            for split in [1, fixtures().len() / 2] {
                let reopened = replay_with_image(
                    fixtures(),
                    Pass::Seek,
                    Some(split),
                    false,
                    Some(1),
                    MemoryModel::Budgets,
                    setting,
                )?;
                assert_eq!(
                    serde_json::to_vec(&reopened)?,
                    whole,
                    "an image after {split} fixtures, under budgets with {setting:?}"
                );
            }
        }
    }
    Ok(())
}

/// The scan session's other pass leaves every transcript unchanged, so it matches the native
/// build's as `Seek`'s does.
#[cfg(feature = "merged-index")]
#[test]
fn transcripts_do_not_depend_on_the_session_pass() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        assert_eq!(
            replay(fixtures(), Pass::Step)?,
            replay(fixtures(), Pass::Seek)?
        );
    }
    Ok(())
}

fn rf1_rf2_fixtures() -> Vec<Fixture> {
    vec![
        (
            "customers",
            Change {
                nations: nations(),
                regions: regions(),
                suppliers: suppliers(),
                parts: parts(),
                customers: vec![
                    (customer(2, "BUILDING"), true),
                    (customer(3, "AUTOMOBILE"), true),
                    (customer(4, "HOUSEHOLD"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        (
            "load-a",
            combine([group(20, 2, 13, true), group(21, 2, 2, true)]),
            false,
        ),
        (
            "load-b",
            combine([group(30, 3, 1, true), group(40, 4, 3, true)]),
            false,
        ),
        ("empty-after-load", Change::default(), false),
        ("empty-multi-step", Change::default(), true),
        (
            "rf1-a",
            combine([group(50, 2, 11, true), group(60, 3, 2, true)]),
            true,
        ),
        (
            "rf2-a",
            combine([group(20, 2, 13, false), group(30, 3, 1, false)]),
            false,
        ),
        ("rf1-b", group(70, 4, 9, true), false),
        (
            "rf2-b",
            combine([group(50, 2, 11, false), group(60, 3, 2, false)]),
            true,
        ),
        ("empty-between-cycles", Change::default(), false),
        (
            "rf1-c",
            combine([group(80, 3, 2, true), group(90, 2, 1, true)]),
            false,
        ),
        (
            "rf2-c",
            combine([group(70, 4, 9, false), group(80, 3, 2, false)]),
            false,
        ),
        ("empty-final", Change::default(), false),
    ]
}

/// A line item with a payload other than `line`'s, for an update.
fn repriced(order_key: i64, number: i32, price_cents: i64) -> Line {
    Line {
        price_cents,
        ..line(order_key, number)
    }
}

/// `line` committed and received on other dates, which only Q12 reads.
fn with_dates(order_key: i64, number: i32, commit_date: &str, receipt_date: &str) -> Line {
    Line {
        commit_date: commit_date.into(),
        receipt_date: receipt_date.into(),
        ..line(order_key, number)
    }
}

/// The same comparison for changes beyond RF1/RF2 (roadmap step 7): orphan line items, an
/// order that arrives for them, line items added to and updated in an existing order, a
/// customer replaced and deleted, an order that moves to another customer with and without
/// line changes, an order deleted while its lines stay, and several of these in one
/// transaction. The reconstructed build's `Dlt` must be complete for every one of them.
#[test]
fn general_transcript() -> Result<()> {
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    assert_eq!(transcript.len(), 133);
    write_transcript("Q3_GENERAL_TRANSCRIPT", &transcript)
}

/// The rows of a view's part of a transcript entry, `delta` or `view`, as `(row, weight)` pairs.
fn transcript_rows<'a>(transcript: &'a [Value], name: &str, view: &str, part: &str) -> &'a [Value] {
    transcript
        .iter()
        .find(|entry| entry["transaction"] == name)
        .unwrap_or_else(|| panic!("no transaction {name}"))[view][part]
        .as_array()
        .unwrap_or_else(|| panic!("{name}: {view}.{part} is not an array"))
}

/// `V12` is not empty, in either set of fixtures, and follows Q12's predicate: a line that fails
/// it (the even line numbers, and a line whose dates are changed to fail) is in `V3` and not in
/// `V12`, a change of a column only Q12 reads leaves `V3`'s delta empty, and an order that only
/// changes customer leaves `V12`'s delta empty (it has no customer column) and not `V3`'s.
#[test]
fn v12_is_populated_follows_its_predicate_and_ignores_the_customer() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V12"]["view"].as_array().unwrap().is_empty()),
            "V12 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;

    // Order 100 arrives with line 1, which passes the predicate, and line 2, which fails it.
    assert_eq!(
        transcript_rows(&transcript, "sigma-order-arrives", "V3", "delta").len(),
        2
    );
    let arrived = transcript_rows(&transcript, "sigma-order-arrives", "V12", "delta");
    assert_eq!(arrived.len(), 1);
    assert_eq!(arrived[0][0]["line_number"], 1);
    assert_eq!(arrived[0][1], 1);

    // The two lines swap places in the predicate: the dates are not columns of V3.
    assert!(transcript_rows(&transcript, "sigma-flips", "V3", "delta").is_empty());
    let flipped = transcript_rows(&transcript, "sigma-flips", "V12", "delta");
    assert_eq!(flipped.len(), 2);
    assert_eq!(
        (flipped[0][0]["line_number"].clone(), flipped[0][1].clone()),
        (json!(1), json!(-1))
    );
    assert_eq!(
        (flipped[1][0]["line_number"].clone(), flipped[1][1].clone()),
        (json!(2), json!(1))
    );

    // A priority and a receipt date that only V12 reads change.
    assert!(transcript_rows(&transcript, "q12-only-columns-change", "V3", "delta").is_empty());
    let replaced = transcript_rows(&transcript, "q12-only-columns-change", "V12", "delta");
    assert_eq!(replaced.len(), 2);
    let added = replaced
        .iter()
        .find(|row| row[1] == 1)
        .expect("the new row");
    let removed = replaced
        .iter()
        .find(|row| row[1] == -1)
        .expect("the old row");
    assert_eq!(added[0]["order_priority"], "1-URGENT");
    assert_eq!(added[0]["receipt_date"], "1996-03-30");
    assert_eq!(removed[0]["order_priority"], "5-LOW");

    // Order 20 moves to another customer with its lines: V3 changes, V12 does not.
    assert!(!transcript_rows(&transcript, "order-moves", "V3", "delta").is_empty());
    assert!(transcript_rows(&transcript, "order-moves", "V12", "delta").is_empty());
    assert!(!transcript_rows(&transcript, "order-moves", "V12", "view").is_empty());
    Ok(())
}

/// `V4` is not empty, in either set of fixtures, and follows its rule: an order is in it with its
/// first late line and leaves it with its last (not with a second late line, nor with a change to
/// a line that is not late), a line that flips between late and not late is one of those two, an
/// order deleted with its late lines leaves it, and an order that only changes customer does not
/// change it (it has no customer column).
#[test]
fn v4_is_populated_and_follows_the_first_and_the_last_late_line() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V4"]["view"].as_array().unwrap().is_empty()),
            "V4 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    let delta = |name| transcript_rows(&transcript, name, "V4", "delta");

    // The order arrives with an on-time line only: not in V4. Its first late line adds it.
    assert!(delta("q4-order-arrives-with-on-time-line").is_empty());
    let added = delta("q4-first-late-line");
    assert_eq!(added.len(), 1);
    assert_eq!(
        (added[0][0]["order_key"].clone(), added[0][1].clone()),
        (json!(200), json!(1))
    );
    // A second late line, a change to an on-time line, and the loss of one of two late lines
    // leave V4 alone.
    assert!(delta("q4-second-late-line").is_empty());
    assert!(delta("q4-on-time-line-changes").is_empty());
    assert!(delta("q4-one-of-two-late-lines-removed").is_empty());
    // The last late line takes the order out; a flip brings it back; deleting the order, whose
    // line is late, takes it out again.
    let removed = delta("q4-last-late-line-removed");
    assert_eq!((removed.len(), removed[0][1].clone()), (1, json!(-1)));
    let flipped = delta("q4-line-flips-to-late");
    assert_eq!((flipped.len(), flipped[0][1].clone()), (1, json!(1)));
    let deleted = delta("q4-order-deleted-with-a-late-line");
    assert_eq!((deleted.len(), deleted[0][1].clone()), (1, json!(-1)));

    // Order 20 moves to another customer with its lines: V4 does not change.
    assert!(delta("order-moves").is_empty());
    assert!(!transcript_rows(&transcript, "order-moves", "V4", "view").is_empty());
    // Order 20 arrives for its orphan lines, which are late: it enters V4.
    assert!(!delta("order-arrives").is_empty());
    Ok(())
}

/// `V10` is not empty, in either set of fixtures, and follows Q10's rule: only the returned lines
/// are rows, a line that flips into or out of `R` adds or removes its row, a change to a column of
/// the customer that only Q10 reads (its name, address, or nation) replaces the rows of its
/// orders and leaves the other views alone, and an order that moves to another customer or leaves
/// its lines changes the rows by the customer's columns or removes them.
#[test]
fn v10_is_populated_and_follows_returned_lines_customers_and_nations() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V10"]["view"].as_array().unwrap().is_empty()),
            "V10 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    let delta = |name| transcript_rows(&transcript, name, "V10", "delta");
    let line_numbers = |rows: &[Value]| -> Vec<(i64, i64)> {
        rows.iter()
            .map(|row| {
                (
                    row[0]["line_number"].as_i64().unwrap(),
                    row[1].as_i64().unwrap(),
                )
            })
            .collect()
    };

    // Line 1 is not returned, and neither is the line 2 that arrives later.
    assert!(delta("q10-order-arrives").is_empty());
    assert_eq!(line_numbers(delta("q10-returned-line-arrives")), [(3, 1)]);
    assert!(delta("q10-other-line-arrives").is_empty());
    assert_eq!(line_numbers(delta("q10-line-flips-into-r")), [(2, 1)]);
    assert_eq!(line_numbers(delta("q10-line-flips-out-of-r")), [(3, -1)]);
    // The flip touches no other view's columns.
    for name in ["q10-line-flips-into-r", "q10-line-flips-out-of-r"] {
        for view in ["V3", "V12", "V4"] {
            assert!(
                transcript_rows(&transcript, name, view, "delta").is_empty(),
                "{name}: {view}"
            );
        }
    }

    // The customer's name and address replace the rows of its returned lines, and a nation change
    // replaces the nation's name: the same rows each time, as `(old, new)` pairs.
    for (name, column, from, to) in [
        (
            "q10-customer-columns-change",
            "name",
            "Customer#000000002",
            "renamed",
        ),
        (
            "q10-customer-nation-changes",
            "nation_name",
            "MOROCCO",
            "MOZAMBIQUE",
        ),
    ] {
        let rows = delta(name);
        assert!(!rows.is_empty() && rows.len() % 2 == 0, "{name}");
        let removed: Vec<_> = rows.iter().filter(|row| row[1] == -1).collect();
        let added: Vec<_> = rows.iter().filter(|row| row[1] == 1).collect();
        assert_eq!(removed.len(), added.len(), "{name}");
        assert!(removed.iter().all(|row| row[0][column] == from), "{name}");
        assert!(added.iter().all(|row| row[0][column] == to), "{name}");
        // Only Q10 reads the customer's name, address and nation.
        for view in ["V3", "V12", "V4"] {
            assert!(
                transcript_rows(&transcript, name, view, "delta").is_empty(),
                "{name}: {view}"
            );
        }
    }

    // The order moves to customer 4, who is in another nation: its rows are replaced.
    let moved = delta("q10-order-moves");
    assert!(!moved.is_empty());
    assert!(transcript_rows(&transcript, "q10-order-moves", "V12", "delta").is_empty());
    // The order is deleted with its lines kept: only deletions. It arrives again: only insertions.
    let deleted = delta("q10-order-deleted-lines-kept");
    assert!(!deleted.is_empty() && deleted.iter().all(|row| row[1] == -1));
    let returned_rows = delta("q10-order-arrives-for-its-lines");
    assert!(!returned_rows.is_empty() && returned_rows.iter().all(|row| row[1] == 1));
    Ok(())
}

/// A customer in `nation_key`, whatever its key.
fn customer_in(key: i64, nation_key: i64) -> Customer {
    Customer {
        nation_key,
        ..customer(key, "BUILDING")
    }
}

/// `line` supplied by `supplier_key`, which only Q5 reads.
fn supplied(order_key: i64, number: i32, supplier_key: i64) -> Line {
    Line {
        supplier_key,
        ..line(order_key, number)
    }
}

/// `line` shipped on `ship_date`, which only Q7 reads.
fn shipped(order_key: i64, number: i32, ship_date: &str) -> Line {
    Line {
        ship_date: ship_date.into(),
        ..line(order_key, number)
    }
}

/// `line` of part `part_key`, which only Q8 reads.
fn parted(order_key: i64, number: i32, part_key: i64) -> Line {
    Line {
        part_key,
        ..line(order_key, number)
    }
}

/// `order` placed on `date`, which only Q8 filters on (and `V5` and `V8` return).
fn order_on(key: i64, customer_key: i64, date: &str) -> Order {
    Order {
        date: date.into(),
        ..order(key, customer_key)
    }
}

/// `V5` is not empty, in either set of fixtures, and follows Q5's rule: a line is a row if its
/// supplier is in its customer's nation, a supplier that arrives, moves, or is deleted adds or
/// removes the rows of its lines (which the stored `W` answers), and a customer that moves or an
/// order that moves or leaves changes the rows of its lines.
#[test]
fn v5_is_populated_and_follows_suppliers_customers_and_orders() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V5"]["view"].as_array().unwrap().is_empty()),
            "V5 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    let delta = |name| transcript_rows(&transcript, name, "V5", "delta");
    let lines = |rows: &[Value]| -> Vec<(i64, i64, i64)> {
        let mut lines: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row[0]["order_key"].as_i64().unwrap(),
                    row[0]["line_number"].as_i64().unwrap(),
                    row[1].as_i64().unwrap(),
                )
            })
            .collect();
        lines.sort_unstable();
        lines
    };

    // Only the line whose supplier is in the customer's nation is a row; the other joins later.
    assert!(delta("q5-customers-arrive").is_empty());
    assert_eq!(lines(delta("q5-order-arrives")), [(400, 1, 1)]);
    assert_eq!(lines(delta("q5-line-supplier-changes")), [(400, 2, 1)]);
    assert!(delta("q5-line-of-an-unknown-supplier").is_empty());
    // The supplier arrives, and is deleted while its line stays.
    assert_eq!(lines(delta("q5-supplier-arrives")), [(400, 3, 1)]);
    assert_eq!(
        lines(delta("q5-supplier-deleted-while-referenced")),
        [(400, 3, -1)]
    );
    // Supplier 7706's move takes its rows out of nation 15 and puts the lines of nation 16's
    // customers in; the move back reverses it exactly.
    let moved = delta("q5-supplier-nation-changes");
    assert!(moved.iter().any(|row| row[1] == -1) && moved.iter().any(|row| row[1] == 1));
    let restored = delta("q5-supplier-nation-restored");
    assert_eq!(restored.len(), moved.len());
    assert!(moved.iter().all(|row| {
        restored
            .iter()
            .any(|other| other[0] == row[0] && other[1] == -row[1].as_i64().unwrap())
    }));
    assert_eq!(
        lines(delta("q5-supplier-and-line-arrive-together")),
        [(401, 1, 1)]
    );
    // The order moves to a customer in another nation, and the customer moves after it.
    assert_eq!(lines(delta("q5-order-moves")), [(400, 1, -1), (400, 2, -1)]);
    assert_eq!(
        lines(delta("q5-customer-nation-changes")),
        [(400, 1, 1), (400, 2, 1), (401, 1, -1)]
    );
    assert_eq!(
        lines(delta("q5-order-deleted-lines-kept")),
        [(400, 1, -1), (400, 2, -1)]
    );
    assert_eq!(
        lines(delta("q5-order-arrives-for-its-lines")),
        [(400, 1, 1), (400, 2, 1)]
    );
    assert!(delta("q5-orphan-line").is_empty());
    assert_eq!(lines(delta("q5-orphan-order-arrives")), [(450, 1, 1)]);
    // A supplier and customer of region 1.
    let other = delta("q5-other-region");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0][0]["region_name"], "AMERICA");
    assert_eq!(other[0][0]["nation_name"], "PERU");
    // Only V5 reads the supplier, so no other view sees a supplier's change.
    for name in [
        "q5-supplier-arrives",
        "q5-supplier-nation-changes",
        "q5-supplier-deleted-while-referenced",
    ] {
        for view in ["V3", "V12", "V4", "V10"] {
            assert!(
                transcript_rows(&transcript, name, view, "delta").is_empty(),
                "{name}: {view}"
            );
        }
    }
    Ok(())
}

/// The lines of a view's delta as `(order key, line number, weight)`, sorted.
fn delta_lines(rows: &[Value]) -> Vec<(i64, i64, i64)> {
    let mut lines: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row[0]["order_key"].as_i64().unwrap(),
                row[0]["line_number"].as_i64().unwrap(),
                row[1].as_i64().unwrap(),
            )
        })
        .collect();
    lines.sort_unstable();
    lines
}

/// `V7` is not empty, in either set of fixtures, and follows Q7's rule: a line is a row if it was
/// shipped from 1995-01-01 to 1996-12-31 (both ends included) and its supplier exists; a supplier
/// that arrives adds the rows of its lines in the range (the stored `W`'s term `W_s⁻ ⋈ ΔS`, which
/// the range filters like the other term), and one that moves changes the supplier's nation of its
/// rows.
#[test]
fn v7_is_populated_and_follows_ship_dates_and_suppliers() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V7"]["view"].as_array().unwrap().is_empty()),
            "V7 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    let delta = |name| transcript_rows(&transcript, name, "V7", "delta");
    assert_eq!(
        delta_lines(delta("q7-lines-on-the-range-edges")),
        [(600, 2, 1), (600, 3, 1)]
    );
    // The line shipped on the first day leaves, the one before the range enters.
    assert_eq!(
        delta_lines(delta("q7-ship-date-moves")),
        [(600, 1, 1), (600, 2, -1)]
    );
    assert!(delta("q7-lines-of-unknown-suppliers").is_empty());
    // Only the line in the range joins when its supplier arrives.
    assert_eq!(delta_lines(delta("q7-suppliers-arrive")), [(600, 5, 1)]);
    let moved = delta("q7-supplier-nation-changes");
    assert_eq!(delta_lines(moved), [(600, 5, -1), (600, 5, 1)]);
    let nations: Vec<_> = moved
        .iter()
        .map(|row| row[0]["supplier_nation"].as_str().unwrap())
        .collect();
    assert!(nations.contains(&"MOZAMBIQUE") && nations.contains(&"PERU"));
    // `V7` reads no order column and no part: Q8's changes of those do not move it.
    for name in [
        "q8-part-arrives",
        "q8-part-type-changes",
        "q8-part-deleted-while-referenced",
        "q8-order-date-moves",
    ] {
        assert!(delta(name).is_empty(), "{name}");
    }
    Ok(())
}

/// `V8` is not empty, in either set of fixtures, and follows Q8's rule: a line is a row if its
/// order was placed from 1995-01-01 to 1996-12-31 (both ends included) and its supplier and part
/// exist; a part or supplier that arrives, changes or goes (`W_p⁻ ⋈ ΔP`, `W_s⁻ ⋈ ΔS`) changes the
/// rows of its lines, and an order whose date crosses the range adds or removes its rows.
#[test]
fn v8_is_populated_and_follows_order_dates_parts_and_suppliers() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V8"]["view"].as_array().unwrap().is_empty()),
            "V8 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    let delta = |name| transcript_rows(&transcript, name, "V8", "delta");
    // Order 600 is placed on 1996-01-02: every line of it is a row, whatever its ship date.
    assert_eq!(delta_lines(delta("q7-lines-on-the-range-edges")).len(), 4);
    assert!(delta("q7-ship-date-moves").is_empty());
    // Lines of suppliers that arrive later: both join then (`W_s⁻ ⋈ ΔS`).
    assert!(delta("q7-lines-of-unknown-suppliers").is_empty());
    assert_eq!(
        delta_lines(delta("q7-suppliers-arrive")),
        [(600, 5, 1), (600, 6, 1)]
    );
    // The part of order 610's line does not exist: no row, until it arrives.
    assert!(delta("q8-line-of-an-unknown-part").is_empty());
    assert_eq!(delta_lines(delta("q8-part-arrives")), [(610, 1, 1)]);
    let retyped = delta("q8-part-type-changes");
    assert_eq!(delta_lines(retyped), [(610, 1, -1), (610, 1, 1)]);
    let types: Vec<_> = retyped
        .iter()
        .map(|row| row[0]["part_type"].as_str().unwrap())
        .collect();
    assert!(types.contains(&"ECONOMY TIN") && types.contains(&"LARGE COPPER"));
    assert_eq!(
        delta_lines(delta("q8-part-deleted-while-referenced")),
        [(610, 1, -1)]
    );
    assert_eq!(
        delta_lines(delta("q8-part-and-line-arrive-together")),
        [(610, 2, 1)]
    );
    // Orders on the days around the range: those of the first and last day are rows.
    assert_eq!(
        delta_lines(delta("q8-order-dates-on-the-range-edges")),
        [(612, 1, 1), (613, 1, 1)]
    );
    assert_eq!(
        delta_lines(delta("q8-order-date-moves")),
        [(611, 1, 1), (612, 1, -1)]
    );
    let other = delta("q8-other-region");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0][0]["region_name"], "AMERICA");
    assert_eq!(other[0][0]["nation_name"], "PERU");
    // A part's change reaches no view but V8.
    for name in ["q8-part-arrives", "q8-part-type-changes"] {
        for view in [
            "V3", "V12", "V4", "V10", "V5", "V18", "V7", "V22", "V13", "V21",
        ] {
            assert!(
                transcript_rows(&transcript, name, view, "delta").is_empty(),
                "{name}: {view}"
            );
        }
    }
    Ok(())
}

/// `V18` is not empty, in either set of fixtures, and follows Q18's rule: an order is one row with
/// the sum of its lines' quantities, which a line that arrives, goes, or changes quantity replaces
/// (and a sum-preserving change leaves alone), and a changed customer name, total price or owner
/// replaces too.
#[test]
fn v18_is_populated_and_follows_the_sum_of_each_orders_quantities() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V18"]["view"].as_array().unwrap().is_empty()),
            "V18 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    let delta = |name| transcript_rows(&transcript, name, "V18", "delta");
    // The delta's rows of order 500 or 501 as `(customer, order, sum, weight)`.
    let rows = |name| -> Vec<(i64, i64, i64, i64)> {
        let mut rows: Vec<_> = delta(name)
            .iter()
            .map(|row| {
                (
                    row[0]["customer_key"].as_i64().unwrap(),
                    row[0]["order_key"].as_i64().unwrap(),
                    row[0]["sum_quantity_hundredths"].as_i64().unwrap(),
                    row[1].as_i64().unwrap(),
                )
            })
            .collect();
        rows.sort_unstable();
        rows
    };

    assert!(delta("q18-customers-arrive").is_empty());
    assert_eq!(rows("q18-order-arrives"), [(7, 500, 800, 1)]);
    assert_eq!(
        rows("q18-line-arrives"),
        [(7, 500, 800, -1), (7, 500, 1_050, 1)]
    );
    assert_eq!(
        rows("q18-line-quantity-changes"),
        [(7, 500, 1_050, -1), (7, 500, 1_450, 1)]
    );
    assert!(delta("q18-sum-preserving-change").is_empty());
    assert_eq!(
        rows("q18-line-deleted"),
        [(7, 500, 1_200, 1), (7, 500, 1_450, -1)]
    );
    assert_eq!(
        rows("q18-total-price-changes"),
        [(7, 500, 1_200, -1), (7, 500, 1_200, 1)]
    );
    // The same sum in a new row: the customer's name and the order's price are columns of V18.
    for name in ["q18-total-price-changes", "q18-customer-renamed"] {
        let delta = delta(name);
        assert_eq!(delta.len(), 2, "{name}");
        assert_ne!(delta[0][0], delta[1][0], "{name}");
    }
    assert_eq!(
        rows("q18-order-moves"),
        [(7, 500, 1_200, -1), (8, 500, 1_200, 1)]
    );
    // An order with no line is no row: it appears with its first line and leaves with its last.
    assert_eq!(rows("q18-single-line-order-arrives"), [(8, 501, 700, 1)]);
    assert_eq!(rows("q18-last-line-removed"), [(8, 501, 700, -1)]);
    assert_eq!(
        rows("q18-order-deleted-with-its-lines"),
        [(8, 500, 1_200, -1)]
    );
    Ok(())
}

/// `V22` is not empty, in either set of fixtures, and follows Q22's rule: a customer is a row
/// while no order names it, so its first order removes it and its last order's deletion restores
/// it, a second order and the deletion of one of two change nothing, a change of its phone or
/// balance replaces the row only while it has no order, and an order that moves, or arrives
/// before its customer, counts for the customer it names.
#[test]
fn v22_is_populated_and_follows_the_antijoin_with_orders() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V22"]["view"].as_array().unwrap().is_empty()),
            "V22 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    let delta = |name| transcript_rows(&transcript, name, "V22", "delta");
    // The delta's rows as `(customer, weight)`.
    let rows = |name| -> Vec<(i64, i64)> {
        let mut rows: Vec<_> = delta(name)
            .iter()
            .map(|row| {
                (
                    row[0]["customer_key"].as_i64().unwrap(),
                    row[1].as_i64().unwrap(),
                )
            })
            .collect();
        rows.sort_unstable();
        rows
    };

    assert_eq!(rows("q22-customers-arrive"), [(31, 1), (32, 1), (33, 1)]);
    assert_eq!(rows("q22-first-order-arrives"), [(31, -1)]);
    assert!(delta("q22-second-order-arrives").is_empty());
    assert!(delta("q22-one-of-two-orders-deleted").is_empty());
    assert_eq!(rows("q22-last-order-deleted"), [(31, 1)]);
    // The phone of customer 32 replaces its row, and the new row carries the new phone.
    let replaced = delta("q22-phone-changes");
    assert_eq!(rows("q22-phone-changes"), [(32, -1), (32, 1)]);
    let phones: Vec<_> = replaced
        .iter()
        .map(|row| row[0]["phone"].as_str().unwrap())
        .collect();
    assert!(phones.contains(&"14-555-0032") && phones.contains(&"27-555-0032"));
    assert_eq!(rows("q22-order-for-33"), [(33, -1)]);
    assert!(delta("q22-balance-changes-with-an-order").is_empty());
    assert_eq!(rows("q22-customer-deleted"), [(32, -1)]);
    assert!(delta("q22-customer-and-its-orders-deleted-together").is_empty());
    assert_eq!(rows("q22-customer-arrives-with-its-orders"), [(35, 1)]);
    assert_eq!(rows("q22-order-moves"), [(34, 1), (35, -1)]);
    assert!(delta("q22-order-before-its-customer").is_empty());
    assert!(delta("q22-customer-arrives-for-its-orders").is_empty());
    assert_eq!(rows("q22-last-order-of-36-deleted"), [(36, 1)]);
    assert_eq!(rows("q22-mixed"), [(34, -1), (35, 1), (37, 1)]);
    Ok(())
}

/// `V21` is not empty, in either set of fixtures (the RF1/RF2 orders are never fulfilled, so only
/// the general set populates it), and follows Q21's rule: a late line of a fulfilled order is a row
/// if the order has a line of another supplier and none of those lines is late. A second supplier's
/// on-time line adds the first supplier's rows and its leaving removes them; a second late supplier
/// removes them; the order's status leaving `F` removes them; a supplier's nation and name replace
/// them; a line of an unknown supplier counts for the others and has no row; an order moves with its
/// lines; and lines that arrive before their order enter with it.
#[test]
fn v21_is_populated_and_follows_the_exists_and_the_not_exists() -> Result<()> {
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    assert!(
        transcript
            .iter()
            .any(|entry| !entry["V21"]["view"].as_array().unwrap().is_empty()),
        "V21 is empty after every transaction"
    );
    // The delta's rows as `(customer, order, line, weight)`, sorted.
    let rows = |name| -> Vec<(i64, i64, i64, i64)> {
        let mut rows: Vec<_> = transcript_rows(&transcript, name, "V21", "delta")
            .iter()
            .map(|row| {
                (
                    row[0]["customer_key"].as_i64().unwrap(),
                    row[0]["order_key"].as_i64().unwrap(),
                    row[0]["line_number"].as_i64().unwrap(),
                    row[1].as_i64().unwrap(),
                )
            })
            .collect();
        rows.sort_unstable();
        rows
    };
    let both_lines = |weight| vec![(2, 901, 1, weight), (2, 901, 2, weight)];

    assert!(rows("q21-order-of-one-supplier").is_empty());
    assert_eq!(rows("q21-second-supplier-arrives"), both_lines(1));
    assert_eq!(rows("q21-second-supplier-leaves"), both_lines(-1));
    assert_eq!(rows("q21-second-supplier-returns"), both_lines(1));
    assert_eq!(rows("q21-second-supplier-line-turns-late"), both_lines(-1));
    assert_eq!(
        rows("q21-second-supplier-line-turns-on-time"),
        both_lines(1)
    );
    assert_eq!(rows("q21-third-supplier-late-line-arrives"), both_lines(-1));
    assert_eq!(rows("q21-third-supplier-late-line-leaves"), both_lines(1));
    assert_eq!(rows("q21-status-leaves-fulfilled"), both_lines(-1));
    assert_eq!(rows("q21-status-returns-to-fulfilled"), both_lines(1));
    // A supplier's nation and then its name replace its rows, and the new rows carry them.
    let replaced = vec![
        (2, 901, 1, -1),
        (2, 901, 1, 1),
        (2, 901, 2, -1),
        (2, 901, 2, 1),
    ];
    assert_eq!(rows("q21-supplier-changes-nation"), replaced);
    assert_eq!(rows("q21-supplier-is-renamed"), replaced);
    let inserted = |name| -> Vec<(String, String)> {
        transcript_rows(&transcript, name, "V21", "delta")
            .iter()
            .filter(|row| row[1].as_i64() == Some(1))
            .map(|row| {
                (
                    row[0]["supplier_name"].as_str().unwrap().to_owned(),
                    row[0]["nation_name"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    };
    assert!(inserted("q21-supplier-changes-nation")
        .iter()
        .all(|(name, nation)| name == "Supplier#000007706" && nation == "MOZAMBIQUE"));
    assert!(inserted("q21-supplier-is-renamed")
        .iter()
        .all(|(name, nation)| name == "Supplier#renamed" && nation == "MOZAMBIQUE"));
    // A line of an unknown supplier makes the order's other line a row, and has none of its own.
    assert_eq!(
        rows("q21-line-of-an-unknown-supplier-counts"),
        [(3, 902, 1, 1)]
    );
    assert!(rows("q21-late-line-of-an-unknown-supplier").is_empty());
    assert_eq!(rows("q21-unknown-supplier-arrives"), [(3, 903, 1, 1)]);
    assert_eq!(rows("q21-order-moves"), [(2, 902, 1, 1), (3, 902, 1, -1)]);
    assert_eq!(rows("q21-order-deleted-its-lines-stay"), [(2, 902, 1, -1)]);
    assert_eq!(rows("q21-order-arrives-for-its-lines"), [(2, 902, 1, 1)]);
    assert!(rows("q21-lines-before-their-order").is_empty());
    assert_eq!(rows("q21-order-arrives-after-its-lines"), [(3, 904, 1, 1)]);
    assert_eq!(
        rows("q21-order-and-its-lines-deleted-together"),
        [(3, 904, 1, -1)]
    );
    assert_eq!(
        rows("q21-mixed"),
        [(2, 901, 1, -1), (2, 901, 2, -1), (4, 905, 1, 1)]
    );
    Ok(())
}

/// `V13` is not empty, in either set of fixtures, and follows Q13's left join: a customer with no
/// order is a padded row, its first order replaces that row and its last order's deletion restores
/// it, a second order adds a row, a changed comment replaces a row, a change of a customer column
/// V13 does not read changes nothing, an order moves between customers' rows, and an order that
/// arrives before its customer, or stays after its customer is deleted, counts for the customer it
/// names.
#[test]
fn v13_is_populated_and_follows_the_left_join_with_orders() -> Result<()> {
    for fixtures in [rf1_rf2_fixtures, general_fixtures] {
        let transcript = replay(fixtures(), Pass::Seek)?;
        assert!(
            transcript
                .iter()
                .any(|entry| !entry["V13"]["view"].as_array().unwrap().is_empty()),
            "V13 is empty after every transaction"
        );
    }
    let transcript = replay(general_fixtures(), Pass::Seek)?;
    // The delta's rows as `(customer, order key or None, weight)`, sorted.
    let rows = |name| -> Vec<(i64, Option<i64>, i64)> {
        let mut rows: Vec<_> = transcript_rows(&transcript, name, "V13", "delta")
            .iter()
            .map(|row| {
                (
                    row[0]["customer_key"].as_i64().unwrap(),
                    row[0]["order_key"].as_i64(),
                    row[1].as_i64().unwrap(),
                )
            })
            .collect();
        rows.sort_unstable();
        rows
    };

    assert_eq!(
        rows("q13-customers-arrive"),
        [(41, None, 1), (42, None, 1), (43, None, 1)]
    );
    assert_eq!(
        rows("q13-first-order-arrives"),
        [(41, None, -1), (41, Some(801), 1)]
    );
    assert_eq!(rows("q13-second-order-arrives"), [(41, Some(802), 1)]);
    assert_eq!(rows("q13-one-of-two-orders-deleted"), [(41, Some(801), -1)]);
    assert_eq!(
        rows("q13-last-order-deleted"),
        [(41, None, 1), (41, Some(802), -1)]
    );
    assert_eq!(
        rows("q13-order-for-42"),
        [(42, None, -1), (42, Some(803), 1)]
    );
    // The comment replaces the row, and the new row carries the new comment.
    assert_eq!(
        rows("q13-comment-changes"),
        [(42, Some(803), -1), (42, Some(803), 1)]
    );
    let comments: Vec<_> = transcript_rows(&transcript, "q13-comment-changes", "V13", "delta")
        .iter()
        .map(|row| row[0]["comment"].as_str().unwrap())
        .collect();
    assert!(comments.contains(&"special requests") && comments.contains(&"furiously quiet"));
    assert!(transcript_rows(&transcript, "q13-customer-column-changes", "V13", "delta").is_empty());
    assert_eq!(
        rows("q13-customer-without-orders-deleted"),
        [(43, None, -1)]
    );
    assert_eq!(
        rows("q13-order-moves"),
        [
            (41, None, -1),
            (41, Some(803), 1),
            (42, None, 1),
            (42, Some(803), -1)
        ]
    );
    assert!(
        transcript_rows(&transcript, "q13-order-before-its-customer", "V13", "delta").is_empty()
    );
    assert_eq!(
        rows("q13-customer-arrives-for-its-orders"),
        [(44, Some(804), 1)]
    );
    assert_eq!(
        rows("q13-last-order-of-44-deleted"),
        [(44, None, 1), (44, Some(804), -1)]
    );
    assert_eq!(
        rows("q13-customer-arrives-with-its-orders"),
        [(45, Some(805), 1), (45, Some(806), 1)]
    );
    assert_eq!(
        rows("q13-customer-and-its-orders-deleted-together"),
        [(45, Some(805), -1), (45, Some(806), -1)]
    );
    assert_eq!(
        rows("q13-customer-deleted-its-order-stays"),
        [(41, Some(803), -1)]
    );
    assert_eq!(
        rows("q13-mixed"),
        [(44, None, -1), (44, Some(807), 1), (46, None, 1)]
    );
    Ok(())
}

/// `line` with the return flag `R`, which Q10's predicate keeps.
fn returned(order_key: i64, number: i32) -> Line {
    Line {
        return_flag: "R".into(),
        ..line(order_key, number)
    }
}

/// `line` with the return flag `N`.
fn not_returned(order_key: i64, number: i32) -> Line {
    Line {
        return_flag: "N".into(),
        ..line(order_key, number)
    }
}

/// `customer` with another name and address, which only Q10 reads.
fn renamed_customer(key: i64, segment: &str) -> Customer {
    Customer {
        name: "renamed".into(),
        address: "elsewhere".into(),
        ..customer(key, segment)
    }
}

/// A customer of Q22's fixtures, in nation 15, with a phone and a balance of its own: both are
/// columns of `V22`. Customers 31 to 37 have no order until a fixture gives them one.
fn newcomer(key: i64) -> Customer {
    let phone = match key {
        32 => "14-555-0032".to_owned(),
        _ => format!("{}-555-{key:04}", 10 + key),
    };
    Customer {
        phone,
        balance_cents: 100 * key,
        nation_key: 15,
        ..customer(key, "BUILDING")
    }
}

/// An order of Q13's fixtures: with a comment of its own, a column of `V13`.
fn commented(order_key: i64, customer_key: i64, comment: &str) -> Order {
    Order {
        comment: comment.to_owned(),
        ..order(order_key, customer_key)
    }
}

/// `line` of another quantity (in hundredths), which only Q18 reads.
fn with_quantity(order_key: i64, number: i32, quantity_hundredths: i64) -> Line {
    Line {
        quantity_hundredths,
        ..line(order_key, number)
    }
}

/// `line` received before it was committed: it is not late.
fn on_time(order_key: i64, number: i32) -> Line {
    with_dates(order_key, number, "1996-03-30", "1996-03-27")
}

/// An order of Q21's fixtures: fulfilled (`o_orderstatus = 'F'`), the only status V21 keeps. The
/// other fixtures' orders have the sample's status, `O`.
fn fulfilled(order_key: i64, customer_key: i64) -> Order {
    with_status(order_key, customer_key, "F")
}

/// `order` with another status, which only Q21 reads.
fn with_status(order_key: i64, customer_key: i64, status: &str) -> Order {
    Order {
        status: status.to_owned(),
        ..order(order_key, customer_key)
    }
}

/// A line of Q21's fixtures: of the given supplier, late (the sample's dates: received after it
/// was committed) or `on_time`.
fn supplied_line(order_key: i64, number: i32, supplier_key: i64, late: bool) -> Line {
    Line {
        supplier_key,
        ..if late {
            line(order_key, number)
        } else {
            on_time(order_key, number)
        }
    }
}

/// The three suppliers of Q21's fixtures: the fixtures' suppliers, in nations 15, 16 and 17.
const SUPPLIER_A: i64 = 7706;
const SUPPLIER_B: i64 = 7707;
const SUPPLIER_C: i64 = 7708;

fn general_fixtures() -> Vec<Fixture> {
    vec![
        (
            "customers",
            Change {
                nations: nations(),
                regions: regions(),
                suppliers: suppliers(),
                parts: parts(),
                customers: vec![
                    (customer(2, "BUILDING"), true),
                    (customer(3, "AUTOMOBILE"), true),
                    (customer(4, "HOUSEHOLD"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // Lines with no order: they join nothing, and the index folds them nowhere.
        (
            "orphan-lines",
            Change {
                lines: vec![
                    (line(20, 1), true),
                    (line(20, 2), true),
                    (line(99, 1), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The order arrives for its orphan lines, with one more line item.
        (
            "order-arrives",
            Change {
                orders: vec![(order(20, 2), true)],
                lines: vec![(line(20, 3), true)],
                ..Change::default()
            },
            false,
        ),
        // A line item added to an existing order, and one updated in place.
        (
            "line-added-and-updated",
            Change {
                lines: vec![
                    (line(20, 4), true),
                    (line(20, 1), false),
                    (repriced(20, 1, 250), true),
                ],
                ..Change::default()
            },
            true,
        ),
        (
            "customer-replaced",
            Change {
                customers: vec![
                    (customer(2, "BUILDING"), false),
                    (customer(2, "MACHINERY"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The order changes customer with no change to its line items: all of them move.
        (
            "order-moves",
            Change {
                orders: vec![(order(20, 2), false), (order(20, 3), true)],
                ..Change::default()
            },
            false,
        ),
        // It moves again while one line is deleted and another added.
        (
            "order-moves-with-line-changes",
            Change {
                orders: vec![(order(20, 3), false), (order(20, 4), true)],
                lines: vec![(line(20, 2), false), (line(20, 5), true)],
                ..Change::default()
            },
            true,
        ),
        // The order is deleted and its lines stay as orphans.
        (
            "order-deleted-lines-kept",
            Change {
                orders: vec![(order(20, 4), false)],
                ..Change::default()
            },
            false,
        ),
        // A line item of an orphan order changes while it is still an orphan.
        (
            "orphan-line-updated",
            Change {
                lines: vec![(line(99, 1), false), (repriced(99, 1, 300), true)],
                ..Change::default()
            },
            false,
        ),
        // The order returns, at another customer, and takes its orphan lines with it.
        (
            "order-returns",
            Change {
                orders: vec![(order(20, 3), true)],
                ..Change::default()
            },
            false,
        ),
        // A customer is deleted while its orders stay.
        (
            "customer-deleted",
            Change {
                customers: vec![(customer(3, "AUTOMOBILE"), false)],
                ..Change::default()
            },
            false,
        ),
        // Several kinds in one transaction: a customer replaced, two new orders with lines, and
        // an order deleted while one of its lines is deleted and the rest stay as orphans.
        (
            "mixed",
            Change {
                customers: vec![
                    (customer(4, "HOUSEHOLD"), false),
                    (customer(4, "FURNITURE"), true),
                ],
                orders: vec![
                    (order(20, 3), false),
                    (order(30, 4), true),
                    (order(31, 2), true),
                ],
                lines: vec![
                    (repriced(20, 1, 250), false),
                    (line(30, 1), true),
                    (line(31, 1), true),
                ],
                ..Change::default()
            },
            true,
        ),
        ("empty", Change::default(), false),
        // Q12's predicate (ship < commit < receipt): order 100 arrives with line 1, which passes
        // it, and line 2, which fails it.
        (
            "sigma-order-arrives",
            Change {
                orders: vec![(order(100, 2), true)],
                lines: vec![(line(100, 1), true), (line(100, 2), true)],
                ..Change::default()
            },
            false,
        ),
        // The dates change so that line 1 fails the predicate and line 2 passes it.
        (
            "sigma-flips",
            Change {
                lines: vec![
                    (line(100, 1), false),
                    (with_dates(100, 1, "1996-03-10", "1996-03-27"), true),
                    (line(100, 2), false),
                    (with_dates(100, 2, "1996-03-20", "1996-03-27"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // Columns that only Q12 reads change: the order's priority, the receipt date of line 2
        // (which passes the predicate), and the ship mode of line 1 (which fails it). V3 does not
        // change.
        (
            "q12-only-columns-change",
            Change {
                orders: vec![
                    (order(100, 2), false),
                    (
                        Order {
                            priority: "1-URGENT".into(),
                            ..order(100, 2)
                        },
                        true,
                    ),
                ],
                lines: vec![
                    (with_dates(100, 2, "1996-03-20", "1996-03-27"), false),
                    (with_dates(100, 2, "1996-03-20", "1996-03-30"), true),
                    (with_dates(100, 1, "1996-03-10", "1996-03-27"), false),
                    (
                        Line {
                            ship_mode: "AIR".into(),
                            ..with_dates(100, 1, "1996-03-10", "1996-03-27")
                        },
                        true,
                    ),
                ],
                ..Change::default()
            },
            false,
        ),
        // Q4's rule, on a new order 200: it arrives with a line that is not late, so it is not
        // in V4.
        (
            "q4-order-arrives-with-on-time-line",
            Change {
                orders: vec![(order(200, 2), true)],
                lines: vec![(on_time(200, 1), true)],
                ..Change::default()
            },
            false,
        ),
        // Its first late line adds it to V4.
        (
            "q4-first-late-line",
            Change {
                lines: vec![(line(200, 2), true)],
                ..Change::default()
            },
            false,
        ),
        // A second late line changes nothing.
        (
            "q4-second-late-line",
            Change {
                lines: vec![(line(200, 3), true)],
                ..Change::default()
            },
            false,
        ),
        // The line that is not late changes its dates and stays so: V4 does not change.
        (
            "q4-on-time-line-changes",
            Change {
                lines: vec![
                    (on_time(200, 1), false),
                    (with_dates(200, 1, "1996-03-31", "1996-03-27"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // One of two late lines goes: nothing changes.
        (
            "q4-one-of-two-late-lines-removed",
            Change {
                lines: vec![(line(200, 2), false)],
                ..Change::default()
            },
            false,
        ),
        // The last late line goes: the order leaves V4.
        (
            "q4-last-late-line-removed",
            Change {
                lines: vec![(line(200, 3), false)],
                ..Change::default()
            },
            false,
        ),
        // The line that is not late becomes late: the order returns.
        (
            "q4-line-flips-to-late",
            Change {
                lines: vec![
                    (with_dates(200, 1, "1996-03-31", "1996-03-27"), false),
                    (line(200, 1), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The order is deleted with its late line: it leaves V4.
        (
            "q4-order-deleted-with-a-late-line",
            Change {
                orders: vec![(order(200, 2), false)],
                lines: vec![(line(200, 1), false)],
                ..Change::default()
            },
            false,
        ),
        // Q10's rule, on a new order 300 of customer 2 (in nation 15): a line is in `V10` if it
        // was returned (the line numbers divisible by 3). The order arrives with a line that is
        // not returned.
        (
            "q10-order-arrives",
            Change {
                orders: vec![(order(300, 2), true)],
                lines: vec![(line(300, 1), true)],
                ..Change::default()
            },
            false,
        ),
        // A returned line arrives on the existing order.
        (
            "q10-returned-line-arrives",
            Change {
                lines: vec![(line(300, 3), true)],
                ..Change::default()
            },
            false,
        ),
        // A line that is not returned arrives on it: `V10` does not change.
        (
            "q10-other-line-arrives",
            Change {
                lines: vec![(line(300, 2), true)],
                ..Change::default()
            },
            false,
        ),
        // Line 2 is returned after all: it flips into `V10`.
        (
            "q10-line-flips-into-r",
            Change {
                lines: vec![(line(300, 2), false), (returned(300, 2), true)],
                ..Change::default()
            },
            false,
        ),
        // Line 3 was not returned after all: it flips out.
        (
            "q10-line-flips-out-of-r",
            Change {
                lines: vec![(line(300, 3), false), (not_returned(300, 3), true)],
                ..Change::default()
            },
            false,
        ),
        // The customer's own columns change (its name and address, which only Q10 reads): the
        // rows of all its orders' returned lines are replaced, and `V3` does not change.
        (
            "q10-customer-columns-change",
            Change {
                customers: vec![
                    (customer(2, "MACHINERY"), false),
                    (renamed_customer(2, "MACHINERY"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The customer's nation changes from 15 to 16: its rows move to another nation's name,
        // which only the join with Nation sees.
        (
            "q10-customer-nation-changes",
            Change {
                customers: vec![
                    (renamed_customer(2, "MACHINERY"), false),
                    (
                        Customer {
                            nation_key: 16,
                            ..renamed_customer(2, "MACHINERY")
                        },
                        true,
                    ),
                ],
                ..Change::default()
            },
            false,
        ),
        // The order moves to customer 4, with no change to its lines: their rows carry another
        // customer's columns and nation.
        (
            "q10-order-moves",
            Change {
                orders: vec![(order(300, 2), false), (order(300, 4), true)],
                ..Change::default()
            },
            false,
        ),
        // The order is deleted and its lines stay as orphans: its rows leave `V10`.
        (
            "q10-order-deleted-lines-kept",
            Change {
                orders: vec![(order(300, 4), false)],
                ..Change::default()
            },
            false,
        ),
        // The order arrives again, at customer 2, for its orphan lines: its rows return.
        (
            "q10-order-arrives-for-its-lines",
            Change {
                orders: vec![(order(300, 2), true)],
                ..Change::default()
            },
            false,
        ),
        // Q5's rule: a line is in `V5` if its supplier is in its customer's nation. The fixtures
        // load suppliers 7706 (nation 15), 7707 (nation 16) and 7708 (nation 17); regions 0
        // (nations 15 and 16) and 1 (nation 17). New customers 5 and 6 are in nation 15 and 16.
        (
            "q5-customers-arrive",
            Change {
                customers: vec![(customer_in(5, 15), true), (customer_in(6, 16), true)],
                ..Change::default()
            },
            false,
        ),
        // Order 400 of customer 5 arrives with a line of supplier 7706, in the customer's nation,
        // and one of 7707, in another: only the first is a row of `V5`.
        (
            "q5-order-arrives",
            Change {
                orders: vec![(order(400, 5), true)],
                lines: vec![
                    (supplied(400, 1, 7706), true),
                    (supplied(400, 2, 7707), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The second line changes supplier to 7706: it enters.
        (
            "q5-line-supplier-changes",
            Change {
                lines: vec![
                    (supplied(400, 2, 7707), false),
                    (supplied(400, 2, 7706), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // A line of a supplier that does not exist yet joins nothing.
        (
            "q5-line-of-an-unknown-supplier",
            Change {
                lines: vec![(supplied(400, 3, 7709), true)],
                ..Change::default()
            },
            false,
        ),
        // The supplier arrives, in the customer's nation: the line enters. Only the stored `W`
        // knows the line.
        (
            "q5-supplier-arrives",
            Change {
                suppliers: vec![(supplier(7709, 15), true)],
                ..Change::default()
            },
            false,
        ),
        // Supplier 7706 moves to nation 16: the lines of nation 15's customers leave, and those of
        // nation 16's enter.
        (
            "q5-supplier-nation-changes",
            Change {
                suppliers: vec![(supplier(7706, 15), false), (supplier(7706, 16), true)],
                ..Change::default()
            },
            false,
        ),
        // And back.
        (
            "q5-supplier-nation-restored",
            Change {
                suppliers: vec![(supplier(7706, 16), false), (supplier(7706, 15), true)],
                ..Change::default()
            },
            false,
        ),
        // Supplier 7709 is deleted while a line still references it: its row leaves, the line
        // stays.
        (
            "q5-supplier-deleted-while-referenced",
            Change {
                suppliers: vec![(supplier(7709, 15), false)],
                ..Change::default()
            },
            false,
        ),
        // A supplier and the first line that references it arrive in one transaction.
        (
            "q5-supplier-and-line-arrive-together",
            Change {
                suppliers: vec![(supplier(7710, 16), true)],
                orders: vec![(order(401, 6), true)],
                lines: vec![(supplied(401, 1, 7710), true)],
                ..Change::default()
            },
            false,
        ),
        // Order 400 moves to customer 6, in another nation: its rows leave.
        (
            "q5-order-moves",
            Change {
                orders: vec![(order(400, 5), false), (order(400, 6), true)],
                ..Change::default()
            },
            false,
        ),
        // Customer 6 moves to nation 15: the rows of order 400 return, and order 401's leave.
        (
            "q5-customer-nation-changes",
            Change {
                customers: vec![(customer_in(6, 16), false), (customer_in(6, 15), true)],
                ..Change::default()
            },
            false,
        ),
        // The order is deleted and its lines stay: its rows leave. It arrives again at customer 5,
        // for its lines: they return.
        (
            "q5-order-deleted-lines-kept",
            Change {
                orders: vec![(order(400, 6), false)],
                ..Change::default()
            },
            false,
        ),
        (
            "q5-order-arrives-for-its-lines",
            Change {
                orders: vec![(order(400, 5), true)],
                ..Change::default()
            },
            false,
        ),
        // A line with no order joins nothing, until the order arrives.
        (
            "q5-orphan-line",
            Change {
                lines: vec![(supplied(450, 1, 7706), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q5-orphan-order-arrives",
            Change {
                orders: vec![(order(450, 6), true)],
                ..Change::default()
            },
            false,
        ),
        // A customer, supplier and nation of region 1.
        (
            "q5-other-region",
            Change {
                orders: vec![(order(460, 4), true)],
                lines: vec![(supplied(460, 1, 7708), true)],
                ..Change::default()
            },
            false,
        ),
        // A supplier moves into its customer's nation while a line is added and a customer is
        // replaced, in one transaction of several steps.
        (
            "q5-mixed",
            Change {
                suppliers: vec![(supplier(7710, 16), false), (supplier(7710, 15), true)],
                customers: vec![
                    (customer_in(6, 15), false),
                    (
                        Customer {
                            name: "renamed".into(),
                            ..customer_in(6, 15)
                        },
                        true,
                    ),
                ],
                lines: vec![(supplied(401, 2, 7706), true)],
                ..Change::default()
            },
            true,
        ),
        // Q18's rule, on a new order 500 of customer 7: a row for each order that has a line,
        // with the sum of its quantities. Customers 7 and 8 arrive.
        (
            "q18-customers-arrive",
            Change {
                customers: vec![
                    (customer(7, "BUILDING"), true),
                    (customer(8, "BUILDING"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The order arrives with two lines: one row, with their sum (800).
        (
            "q18-order-arrives",
            Change {
                orders: vec![(order(500, 7), true)],
                lines: vec![
                    (with_quantity(500, 1, 300), true),
                    (with_quantity(500, 2, 500), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // A line arrives: the row's sum changes (1050).
        (
            "q18-line-arrives",
            Change {
                lines: vec![(with_quantity(500, 3, 250), true)],
                ..Change::default()
            },
            false,
        ),
        // A line changes its quantity: the sum changes (1450).
        (
            "q18-line-quantity-changes",
            Change {
                lines: vec![
                    (with_quantity(500, 2, 500), false),
                    (with_quantity(500, 2, 900), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // Two lines change quantity and the sum stays (1450): the view does not change.
        (
            "q18-sum-preserving-change",
            Change {
                lines: vec![
                    (with_quantity(500, 1, 300), false),
                    (with_quantity(500, 1, 400), true),
                    (with_quantity(500, 2, 900), false),
                    (with_quantity(500, 2, 800), true),
                ],
                ..Change::default()
            },
            true,
        ),
        // A line goes: the sum changes (1200).
        (
            "q18-line-deleted",
            Change {
                lines: vec![(with_quantity(500, 3, 250), false)],
                ..Change::default()
            },
            false,
        ),
        // The order's total price changes, with its lines unchanged.
        (
            "q18-total-price-changes",
            Change {
                orders: vec![
                    (order(500, 7), false),
                    (
                        Order {
                            total_price_cents: 99_900,
                            ..order(500, 7)
                        },
                        true,
                    ),
                ],
                ..Change::default()
            },
            false,
        ),
        // The customer's name changes: the order's row is replaced.
        (
            "q18-customer-renamed",
            Change {
                customers: vec![
                    (customer(7, "BUILDING"), false),
                    (renamed_customer(7, "BUILDING"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The order moves to customer 8, with its lines in place.
        (
            "q18-order-moves",
            Change {
                orders: vec![
                    (
                        Order {
                            total_price_cents: 99_900,
                            ..order(500, 7)
                        },
                        false,
                    ),
                    (
                        Order {
                            total_price_cents: 99_900,
                            ..order(500, 8)
                        },
                        true,
                    ),
                ],
                ..Change::default()
            },
            false,
        ),
        // An order of one line, then its last line goes: the row leaves with it.
        (
            "q18-single-line-order-arrives",
            Change {
                orders: vec![(order(501, 8), true)],
                lines: vec![(with_quantity(501, 1, 700), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q18-last-line-removed",
            Change {
                lines: vec![(with_quantity(501, 1, 700), false)],
                ..Change::default()
            },
            false,
        ),
        // The order is deleted with its lines.
        (
            "q18-order-deleted-with-its-lines",
            Change {
                orders: vec![(
                    Order {
                        total_price_cents: 99_900,
                        ..order(500, 8)
                    },
                    false,
                )],
                lines: vec![
                    (with_quantity(500, 1, 400), false),
                    (with_quantity(500, 2, 800), false),
                ],
                ..Change::default()
            },
            false,
        ),
        // Several changes in one transaction of several steps: a line arrives for the order of
        // one line, and its customer is renamed and its price changes.
        (
            "q18-mixed",
            Change {
                orders: vec![
                    (order(501, 8), false),
                    (
                        Order {
                            total_price_cents: 5_500,
                            ..order(501, 8)
                        },
                        true,
                    ),
                ],
                customers: vec![
                    (customer(8, "BUILDING"), false),
                    (renamed_customer(8, "BUILDING"), true),
                ],
                lines: vec![
                    (with_quantity(501, 1, 100), true),
                    (with_quantity(501, 2, 200), true),
                ],
                ..Change::default()
            },
            true,
        ),
        // Q7's rule: a line shipped from 1995-01-01 to 1996-12-31 whose supplier exists, with the
        // supplier's nation and the customer's. Order 600 of customer 2 (nation 15) arrives with
        // four lines of supplier 7706 (nation 15), shipped the day before the range, on its first
        // and last day, and the day after it: only the middle two are rows of `V7`. Q8's order date
        // (1996-01-02) is in its range, so all four are rows of `V8`.
        (
            "q7-lines-on-the-range-edges",
            Change {
                orders: vec![(order(600, 2), true)],
                lines: vec![
                    (shipped(600, 1, "1994-12-31"), true),
                    (shipped(600, 2, "1995-01-01"), true),
                    (shipped(600, 3, "1996-12-31"), true),
                    (shipped(600, 4, "1997-01-01"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // A line's ship date moves out of the range, and another's into it.
        (
            "q7-ship-date-moves",
            Change {
                lines: vec![
                    (shipped(600, 2, "1995-01-01"), false),
                    (shipped(600, 2, "1997-02-02"), true),
                    (shipped(600, 1, "1994-12-31"), false),
                    (shipped(600, 1, "1995-06-15"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // Two lines of suppliers that do not exist yet: one in the range, one outside it.
        (
            "q7-lines-of-unknown-suppliers",
            Change {
                lines: vec![
                    (
                        Line {
                            ship_date: "1995-07-01".into(),
                            ..supplied(600, 5, 7720)
                        },
                        true,
                    ),
                    (
                        Line {
                            ship_date: "1997-07-01".into(),
                            ..supplied(600, 6, 7721)
                        },
                        true,
                    ),
                ],
                ..Change::default()
            },
            false,
        ),
        // The suppliers arrive: only the line in the range becomes a row of `V7` (`W_s⁻ ⋈ ΔS`
        // filtered by σ), and both become rows of `V8`.
        (
            "q7-suppliers-arrive",
            Change {
                suppliers: vec![(supplier(7720, 16), true), (supplier(7721, 16), true)],
                ..Change::default()
            },
            false,
        ),
        // A supplier changes nation: its row of `V7` and of `V8` change the supplier's nation.
        (
            "q7-supplier-nation-changes",
            Change {
                suppliers: vec![(supplier(7720, 16), false), (supplier(7720, 17), true)],
                ..Change::default()
            },
            false,
        ),
        // Q8's rule: a line of an order placed in the range whose part exists, with the part's
        // type. Order 610 (customer 2, dated the last day of 1995) has a line of part 155199,
        // which does not exist yet: a row of `V7` and not of `V8`.
        (
            "q8-line-of-an-unknown-part",
            Change {
                orders: vec![(order_on(610, 2, "1995-12-31"), true)],
                lines: vec![(parted(610, 1, 155_199), true)],
                ..Change::default()
            },
            false,
        ),
        // The part arrives (`W_p⁻ ⋈ ΔP`), changes type, and is deleted while its line stays.
        (
            "q8-part-arrives",
            Change {
                parts: vec![(part(155_199, "ECONOMY TIN"), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q8-part-type-changes",
            Change {
                parts: vec![
                    (part(155_199, "ECONOMY TIN"), false),
                    (part(155_199, "LARGE COPPER"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        (
            "q8-part-deleted-while-referenced",
            Change {
                parts: vec![(part(155_199, "LARGE COPPER"), false)],
                ..Change::default()
            },
            false,
        ),
        // A part arrives in the transaction of the line that needs it.
        (
            "q8-part-and-line-arrive-together",
            Change {
                parts: vec![(part(155_198, "PROMO STEEL"), true)],
                lines: vec![(parted(610, 2, 155_198), true)],
                ..Change::default()
            },
            false,
        ),
        // Orders on the days around the range: only those of its first and last day are rows.
        (
            "q8-order-dates-on-the-range-edges",
            Change {
                orders: vec![
                    (order_on(611, 2, "1994-12-31"), true),
                    (order_on(612, 2, "1995-01-01"), true),
                    (order_on(613, 2, "1996-12-31"), true),
                    (order_on(614, 2, "1997-01-01"), true),
                ],
                lines: vec![
                    (line(611, 1), true),
                    (line(612, 1), true),
                    (line(613, 1), true),
                    (line(614, 1), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // An order's date moves into the range, and another's out of it: `V8` follows, and `V7`,
        // which reads no order column, does not.
        (
            "q8-order-date-moves",
            Change {
                orders: vec![
                    (order_on(611, 2, "1994-12-31"), false),
                    (order_on(611, 2, "1995-06-01"), true),
                    (order_on(612, 2, "1995-01-01"), false),
                    (order_on(612, 2, "1997-06-01"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // A customer of region 1 (nation 17) and a supplier of nation 17.
        (
            "q8-other-region",
            Change {
                orders: vec![(order(620, 4), true)],
                lines: vec![(supplied(620, 1, 7708), true)],
                ..Change::default()
            },
            false,
        ),
        // A part changes type, a supplier changes nation, a line arrives and an order's date
        // moves, in one transaction of several steps.
        (
            "q8-mixed",
            Change {
                parts: vec![
                    (part(155_191, "SMALL BRASS"), false),
                    (part(155_191, "SMALL NICKEL"), true),
                ],
                suppliers: vec![(supplier(7707, 16), false), (supplier(7707, 15), true)],
                orders: vec![
                    (order_on(613, 2, "1996-12-31"), false),
                    (order_on(613, 2, "1996-12-30"), true),
                ],
                lines: vec![(parted(613, 2, 155_191), true)],
                ..Change::default()
            },
            true,
        ),
        // Q22's rule: a customer with no order. Customers 31, 32 and 33 arrive with no order, and
        // each is a row of `V22`.
        (
            "q22-customers-arrive",
            Change {
                customers: vec![
                    (newcomer(31), true),
                    (newcomer(32), true),
                    (newcomer(33), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The first order of customer 31 arrives: the customer leaves `V22`.
        (
            "q22-first-order-arrives",
            Change {
                orders: vec![(order(701, 31), true)],
                ..Change::default()
            },
            false,
        ),
        // A second order arrives: the customer stays out, and `V22` does not change.
        (
            "q22-second-order-arrives",
            Change {
                orders: vec![(order(702, 31), true)],
                ..Change::default()
            },
            false,
        ),
        // One of two orders is deleted: the customer stays out.
        (
            "q22-one-of-two-orders-deleted",
            Change {
                orders: vec![(order(701, 31), false)],
                ..Change::default()
            },
            false,
        ),
        // The last order is deleted: the customer enters `V22`.
        (
            "q22-last-order-deleted",
            Change {
                orders: vec![(order(702, 31), false)],
                ..Change::default()
            },
            false,
        ),
        // The phone of a customer with no order changes: its row is replaced.
        (
            "q22-phone-changes",
            Change {
                customers: vec![
                    (newcomer(32), false),
                    (
                        Customer {
                            phone: "27-555-0032".into(),
                            ..newcomer(32)
                        },
                        true,
                    ),
                ],
                ..Change::default()
            },
            false,
        ),
        // Customer 33 places an order and leaves `V22`; then its balance changes, which `V22` does
        // not see, since the customer has an order.
        (
            "q22-order-for-33",
            Change {
                orders: vec![(order(703, 33), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q22-balance-changes-with-an-order",
            Change {
                customers: vec![
                    (newcomer(33), false),
                    (
                        Customer {
                            balance_cents: 9_999,
                            ..newcomer(33)
                        },
                        true,
                    ),
                ],
                ..Change::default()
            },
            false,
        ),
        // A customer with no order is deleted.
        (
            "q22-customer-deleted",
            Change {
                customers: vec![(
                    Customer {
                        phone: "27-555-0032".into(),
                        ..newcomer(32)
                    },
                    false,
                )],
                ..Change::default()
            },
            false,
        ),
        // A customer and its only order are deleted together: it was not in `V22`, and it is not.
        (
            "q22-customer-and-its-orders-deleted-together",
            Change {
                customers: vec![(
                    Customer {
                        balance_cents: 9_999,
                        ..newcomer(33)
                    },
                    false,
                )],
                orders: vec![(order(703, 33), false)],
                ..Change::default()
            },
            false,
        ),
        // Customer 34 arrives with its order and stays out; customer 35 arrives with none.
        (
            "q22-customer-arrives-with-its-orders",
            Change {
                customers: vec![(newcomer(34), true), (newcomer(35), true)],
                orders: vec![(order(704, 34), true)],
                ..Change::default()
            },
            false,
        ),
        // The order moves between customers: 34 enters `V22` and 35 leaves it.
        (
            "q22-order-moves",
            Change {
                orders: vec![(order(704, 34), false), (order(704, 35), true)],
                ..Change::default()
            },
            false,
        ),
        // An order arrives before its customer: nothing is a row, and when the customer arrives
        // it stays out. Deleting the order then puts it in `V22`.
        (
            "q22-order-before-its-customer",
            Change {
                orders: vec![(order(705, 36), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q22-customer-arrives-for-its-orders",
            Change {
                customers: vec![(newcomer(36), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q22-last-order-of-36-deleted",
            Change {
                orders: vec![(order(705, 36), false)],
                ..Change::default()
            },
            false,
        ),
        // Several changes in one transaction of several steps: customer 37 arrives, 34 places an
        // order, and the order of 35 is deleted.
        (
            "q22-mixed",
            Change {
                customers: vec![(newcomer(37), true)],
                orders: vec![(order(706, 34), true), (order(704, 35), false)],
                ..Change::default()
            },
            true,
        ),
        // Q13's rule: a left join. Customers 41, 42 and 43 arrive with no order, each a padded row.
        (
            "q13-customers-arrive",
            Change {
                customers: vec![
                    (customer(41, "BUILDING"), true),
                    (customer(42, "BUILDING"), true),
                    (customer(43, "BUILDING"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // The first order of customer 41 replaces its padded row; a second adds a row.
        (
            "q13-first-order-arrives",
            Change {
                orders: vec![(commented(801, 41, "first"), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q13-second-order-arrives",
            Change {
                orders: vec![(commented(802, 41, "second"), true)],
                ..Change::default()
            },
            false,
        ),
        // One of the two orders is deleted: the customer keeps a row. The last restores the padded
        // row.
        (
            "q13-one-of-two-orders-deleted",
            Change {
                orders: vec![(commented(801, 41, "first"), false)],
                ..Change::default()
            },
            false,
        ),
        (
            "q13-last-order-deleted",
            Change {
                orders: vec![(commented(802, 41, "second"), false)],
                ..Change::default()
            },
            false,
        ),
        // The comment of an order changes: its row is replaced.
        (
            "q13-order-for-42",
            Change {
                orders: vec![(commented(803, 42, "special requests"), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q13-comment-changes",
            Change {
                orders: vec![
                    (commented(803, 42, "special requests"), false),
                    (commented(803, 42, "furiously quiet"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // A customer column that V13 does not read changes: V13 does not.
        (
            "q13-customer-column-changes",
            Change {
                customers: vec![
                    (customer(42, "BUILDING"), false),
                    (customer(42, "MACHINERY"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // A customer with no order is deleted.
        (
            "q13-customer-without-orders-deleted",
            Change {
                customers: vec![(customer(43, "BUILDING"), false)],
                ..Change::default()
            },
            false,
        ),
        // The order of 42 moves to 41: 41 loses its padded row and 42 gains one.
        (
            "q13-order-moves",
            Change {
                orders: vec![
                    (commented(803, 42, "furiously quiet"), false),
                    (commented(803, 41, "furiously quiet"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // An order arrives before its customer: nothing is a row. When the customer arrives it
        // enters with the order, and deleting the order restores its padded row.
        (
            "q13-order-before-its-customer",
            Change {
                orders: vec![(commented(804, 44, "early"), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q13-customer-arrives-for-its-orders",
            Change {
                customers: vec![(customer(44, "BUILDING"), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q13-last-order-of-44-deleted",
            Change {
                orders: vec![(commented(804, 44, "early"), false)],
                ..Change::default()
            },
            false,
        ),
        // A customer arrives with its orders, and goes with them.
        (
            "q13-customer-arrives-with-its-orders",
            Change {
                customers: vec![(customer(45, "BUILDING"), true)],
                orders: vec![
                    (commented(805, 45, "one"), true),
                    (commented(806, 45, "two"), true),
                ],
                ..Change::default()
            },
            false,
        ),
        (
            "q13-customer-and-its-orders-deleted-together",
            Change {
                customers: vec![(customer(45, "BUILDING"), false)],
                orders: vec![
                    (commented(805, 45, "one"), false),
                    (commented(806, 45, "two"), false),
                ],
                ..Change::default()
            },
            false,
        ),
        // A customer is deleted and its order stays: the order names nobody.
        (
            "q13-customer-deleted-its-order-stays",
            Change {
                customers: vec![(customer(41, "BUILDING"), false)],
                ..Change::default()
            },
            false,
        ),
        // Several changes in one transaction of several steps: customer 46 arrives, 44 places an
        // order, and the orphan order 803 is deleted.
        (
            "q13-mixed",
            Change {
                customers: vec![(customer(46, "BUILDING"), true)],
                orders: vec![
                    (commented(807, 44, "mixed"), true),
                    (commented(803, 41, "furiously quiet"), false),
                ],
                ..Change::default()
            },
            true,
        ),
        // Q21's rule: a late line of a fulfilled order whose supplier is the only late one, with a
        // line of another supplier in the order. Order 901 has two late lines of one supplier:
        // the order has no other supplier, so no row.
        (
            "q21-order-of-one-supplier",
            Change {
                orders: vec![(fulfilled(901, 2), true)],
                lines: vec![
                    (supplied_line(901, 1, SUPPLIER_A, true), true),
                    (supplied_line(901, 2, SUPPLIER_A, true), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // A second supplier's on-time line: both late lines of the first supplier enter.
        (
            "q21-second-supplier-arrives",
            Change {
                lines: vec![(supplied_line(901, 3, SUPPLIER_B, false), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-second-supplier-leaves",
            Change {
                lines: vec![(supplied_line(901, 3, SUPPLIER_B, false), false)],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-second-supplier-returns",
            Change {
                lines: vec![(supplied_line(901, 3, SUPPLIER_B, false), true)],
                ..Change::default()
            },
            false,
        ),
        // The second supplier's line turns late: the order fails for both suppliers.
        (
            "q21-second-supplier-line-turns-late",
            Change {
                lines: vec![
                    (supplied_line(901, 3, SUPPLIER_B, false), false),
                    (supplied_line(901, 3, SUPPLIER_B, true), true),
                ],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-second-supplier-line-turns-on-time",
            Change {
                lines: vec![
                    (supplied_line(901, 3, SUPPLIER_B, true), false),
                    (supplied_line(901, 3, SUPPLIER_B, false), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // A third supplier's late line makes the order fail, and its leaving restores the rows.
        (
            "q21-third-supplier-late-line-arrives",
            Change {
                lines: vec![(supplied_line(901, 4, SUPPLIER_C, true), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-third-supplier-late-line-leaves",
            Change {
                lines: vec![(supplied_line(901, 4, SUPPLIER_C, true), false)],
                ..Change::default()
            },
            false,
        ),
        // The order's status leaves `F` and returns.
        (
            "q21-status-leaves-fulfilled",
            Change {
                orders: vec![(fulfilled(901, 2), false), (with_status(901, 2, "O"), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-status-returns-to-fulfilled",
            Change {
                orders: vec![(with_status(901, 2, "O"), false), (fulfilled(901, 2), true)],
                ..Change::default()
            },
            false,
        ),
        // The first supplier moves to another nation, then changes its name: each replaces its
        // rows.
        (
            "q21-supplier-changes-nation",
            Change {
                suppliers: vec![
                    (supplier(SUPPLIER_A, 15), false),
                    (supplier(SUPPLIER_A, 16), true),
                ],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-supplier-is-renamed",
            Change {
                suppliers: vec![
                    (supplier(SUPPLIER_A, 16), false),
                    (
                        Supplier {
                            name: "Supplier#renamed".to_owned(),
                            ..supplier(SUPPLIER_A, 16)
                        },
                        true,
                    ),
                ],
                ..Change::default()
            },
            false,
        ),
        // A line of an unknown supplier counts as the order's other supplier, and has no row of
        // its own. Order 902 has a late line of supplier B and an on-time line of supplier 7999,
        // which is not in Supplier.
        (
            "q21-line-of-an-unknown-supplier-counts",
            Change {
                orders: vec![(fulfilled(902, 3), true)],
                lines: vec![
                    (supplied_line(902, 1, SUPPLIER_B, true), true),
                    (supplied_line(902, 2, 7999, false), true),
                ],
                ..Change::default()
            },
            false,
        ),
        // Order 903's late line is of the unknown supplier: no row until the supplier arrives.
        (
            "q21-late-line-of-an-unknown-supplier",
            Change {
                orders: vec![(fulfilled(903, 3), true)],
                lines: vec![
                    (supplied_line(903, 1, 7999, true), true),
                    (supplied_line(903, 2, SUPPLIER_A, false), true),
                ],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-unknown-supplier-arrives",
            Change {
                suppliers: vec![(supplier(7999, 17), true)],
                ..Change::default()
            },
            false,
        ),
        // Order 902 moves to customer 2: its lines name only the order, so they are not in the
        // change, and the index folds them under the new owner.
        (
            "q21-order-moves",
            Change {
                orders: vec![(fulfilled(902, 3), false), (fulfilled(902, 2), true)],
                ..Change::default()
            },
            false,
        ),
        // The order is deleted and its lines stay, then it arrives for them again.
        (
            "q21-order-deleted-its-lines-stay",
            Change {
                orders: vec![(fulfilled(902, 2), false)],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-order-arrives-for-its-lines",
            Change {
                orders: vec![(fulfilled(902, 2), true)],
                ..Change::default()
            },
            false,
        ),
        // Lines arrive before their order, and the order arrives; then both go together.
        (
            "q21-lines-before-their-order",
            Change {
                lines: vec![
                    (supplied_line(904, 1, SUPPLIER_A, true), true),
                    (supplied_line(904, 2, SUPPLIER_B, false), true),
                ],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-order-arrives-after-its-lines",
            Change {
                orders: vec![(fulfilled(904, 3), true)],
                ..Change::default()
            },
            false,
        ),
        (
            "q21-order-and-its-lines-deleted-together",
            Change {
                orders: vec![(fulfilled(904, 3), false)],
                lines: vec![
                    (supplied_line(904, 1, SUPPLIER_A, true), false),
                    (supplied_line(904, 2, SUPPLIER_B, false), false),
                ],
                ..Change::default()
            },
            false,
        ),
        // Several changes in one transaction of several steps: order 905 arrives with its lines,
        // order 901's second supplier leaves, and supplier B changes nation.
        (
            "q21-mixed",
            Change {
                orders: vec![(fulfilled(905, 4), true)],
                lines: vec![
                    (supplied_line(905, 1, SUPPLIER_C, true), true),
                    (supplied_line(905, 2, SUPPLIER_A, false), true),
                    (supplied_line(901, 3, SUPPLIER_B, false), false),
                ],
                suppliers: vec![
                    (supplier(SUPPLIER_C, 17), false),
                    (supplier(SUPPLIER_C, 15), true),
                ],
                ..Change::default()
            },
            true,
        ),
    ]
}
