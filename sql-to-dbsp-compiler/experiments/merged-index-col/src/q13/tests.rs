//! Tests of Q13's sources, readers and view circuit: a worked transaction, each case of the delta
//! rule through the circuit in both passes, the contract check, a brute force over random pairs
//! of index states, and the shared scan against V13's own.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::col_deltas::{CustomerDeltaVector, OrderDeltaVector};
use crate::col_scan::CollectedReaders;
use crate::test_support::{run, snap, source, tuples, SourceRow};
use crate::{
    col_views::{ColView, ColViews, ViewSet},
    prefix_custkey, CustomerByCustkeyKey, CustomerByCustkeyPayload, Key,
    LineitemByCustkeyOrderkeyLinenumberKey, OrdersByCustkeyOrderkeyKey,
    OrdersByCustkeyOrderkeyPayload, Payload,
};
use dbsp::utils::{Tup3, Tup5};
use dbsp::{circuit::CircuitConfig, trace::merged_index::Pass, OutputHandle, Runtime};
use feldera_sqllib::SqlString;
use proptest::{prelude::*, test_runner::TestCaseError};

/// A row of `V13`: `(c_custkey, o_orderkey, o_comment)`, the last two `NULL` for a customer
/// without orders.
type V13Row = Tup3<i64, Option<i64>, Option<SqlString>>;

fn customer(custkey: i64, phone: &str, weight: i64) -> SourceRow {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_phone: phone.into(),
            ..crate::placeholder::customer()
        }),
        weight,
    )
}

fn order(custkey: i64, orderkey: i64, comment: &str, weight: i64) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_comment: comment.into(),
            ..crate::placeholder::orders()
        }),
        weight,
    )
}

fn line(custkey: i64, orderkey: i64, linenumber: i32, weight: i64) -> SourceRow {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey,
            orderkey,
            linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(crate::placeholder::lineitem()),
        weight,
    )
}

/// A state of V13 alone, so that the shared readers hold V13's rows only.
fn checked_state() -> ColViews {
    let state = ColViews::new(ViewSet::NONE.with(ColView::V13, true));
    state.enable_contract_check();
    state
}

fn customers(custkeys: &[i64]) -> Vec<Vec<u8>> {
    custkeys
        .iter()
        .map(|custkey| prefix_custkey(*custkey))
        .collect()
}

/// The row of a customer joined to an order.
fn matched(custkey: i64, orderkey: i64, comment: &str) -> V13Row {
    Tup3(custkey, Some(orderkey), Some(comment.into()))
}

/// The row of a customer without orders.
fn padded(custkey: i64) -> V13Row {
    Tup3(custkey, None, None)
}

/// The row of `O⁻`: an order as the chain holds it, whose date, priority and price are the
/// placeholders'.
fn order_row(orderkey: i64, comment: &str) -> ChainOrderRow {
    let placeholder = crate::placeholder::orders();
    Tup5(
        orderkey,
        placeholder.o_orderdate,
        placeholder.o_shippriority,
        placeholder.o_totalprice,
        comment.into(),
    )
}

/// The requests of V13's source `id` on the shared `O⁻`.
fn orders_before_requests(readers: &CollectedReaders, id: SourceId) -> Vec<Vec<u8>> {
    readers
        .orders_before
        .requests_of(id)
        .iter()
        .map(<[u8]>::to_vec)
        .collect()
}

// ---- The circuit, run over one collected transaction ----

/// Runs `V13`'s circuit over one transaction's driving deltas, and returns its output delta. The
/// circuit keys `ΔO` by customer, with the chain's order row, as the view circuit does. The
/// partner reads check their contract, because `state` does.
fn circuit_delta(
    state: &ColViews,
    customers: CustomerDeltaVector,
    orders: OrderDeltaVector,
) -> BTreeMap<V13Row, i64> {
    let build_state = state.clone();
    #[allow(clippy::type_complexity)]
    let (mut circuit, (customers_input, orders_input, output)): (
        _,
        (
            dbsp::InputHandle<CustomerDeltaVector>,
            dbsp::InputHandle<OrderDeltaVector>,
            OutputHandle<dbsp::OrdZSet<V13Row>>,
        ),
    ) = Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
        let (customers, customers_input) = circuit.add_input_stream::<CustomerDeltaVector>();
        let (orders, orders_input) = circuit.add_input_stream::<OrderDeltaVector>();
        let orders_by_custkey: Stream<_, OrdersByCustkeyVector> =
            orders.map_index(|(key, columns)| {
                (
                    Tup1::new(key.0),
                    Tup5::new(key.1, columns.0, columns.1, columns.3, columns.4.clone()),
                )
            });
        let view = view_v13(
            &customers,
            &orders_by_custkey,
            build_state.clone(),
            |customer, order| -> V13Row {
                Tup3(
                    customer.0,
                    order.map(|order| order.0),
                    order.map(|order| order.4.clone()),
                )
            },
        );
        Ok((customers_input, orders_input, view.output()))
    })
    .unwrap();
    customers_input.set_for_worker(0, customers);
    orders_input.set_for_worker(0, orders);
    circuit.transaction().unwrap();
    let delta = tuples(&output.consolidate())
        .into_iter()
        .map(|(row, (), weight)| (row, weight))
        .collect();
    circuit.kill().unwrap();
    delta
}

/// Publishes and collects one transaction in `state`, and runs the circuit over it.
fn collect_and_run(
    state: &ColViews,
    old_runs: Vec<Vec<SourceRow>>,
    dlt: Vec<SourceRow>,
    pass: Pass,
) -> BTreeMap<V13Row, i64> {
    state.publish(source(old_runs), run(dlt)).unwrap();
    let collection = state.collect(pass).unwrap();
    let driving = collection.driving;
    circuit_delta(state, driving.customers, driving.orders)
}

// ---- A worked transaction ----

/// Old: customer 1 has orders 10 ("a") and 11 ("b"); customer 2 has none; customer 3 has order 30
/// ("c") with a line. `Dlt`: customer 1 loses order 10, customer 2 places order 20 ("d"), customer
/// 3 loses its only order, and customer 4 arrives.
fn worked_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        customer(1, "11-111", 1),
        order(1, 10, "a", 1),
        order(1, 11, "b", 1),
        customer(2, "12-222", 1),
        customer(3, "13-333", 1),
        order(3, 30, "c", 1),
        line(3, 30, 1, 1),
    ];
    let dlt = vec![
        order(1, 10, "a", -1),
        order(2, 20, "d", 1),
        order(3, 30, "c", -1),
        line(3, 30, 1, -1),
        customer(4, "14-444", 1),
    ];
    (old, dlt)
}

#[test]
fn a_worked_transaction_reads_the_orders_of_each_requested_customer() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        let q13 = readers.q13();
        // `ΔO` touches customers 1, 2 and 3 and `ΔC` customer 4: `O⁻` is requested at all four,
        // `C⁺` at the three of `ΔO`.
        assert_eq!(
            orders_before_requests(readers, q13.orders_by_orders),
            customers(&[1, 2, 3])
        );
        assert_eq!(
            orders_before_requests(readers, q13.orders_by_customers),
            customers(&[4])
        );
        assert_eq!(
            readers
                .customers_after
                .requests_of(q13.customers)
                .iter()
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>(),
            customers(&[1, 2, 3])
        );
        // `O⁻`: the orders before, in full, at those customers.
        assert_eq!(
            tuples(&readers.orders_before.partner()),
            vec![
                (Tup1(1), order_row(10, "a"), 1),
                (Tup1(1), order_row(11, "b"), 1),
                (Tup1(3), order_row(30, "c"), 1),
            ]
        );
        // `C⁺`: the three customers of `ΔO`, unchanged.
        assert_eq!(
            tuples(&readers.customers_after.partner())
                .into_iter()
                .map(|(key, columns, weight)| (key.0, columns.4, weight))
                .collect::<Vec<_>>(),
            vec![
                (1, SqlString::from("11-111"), 1),
                (2, SqlString::from("12-222"), 1),
                (3, SqlString::from("13-333"), 1),
            ]
        );
    }

    let driving = collection.driving;
    assert_eq!(
        circuit_delta(&state, driving.customers, driving.orders),
        BTreeMap::from([
            (matched(1, 10, "a"), -1),
            (padded(2), -1),
            (matched(2, 20, "d"), 1),
            (matched(3, 30, "c"), -1),
            (padded(3), 1),
            (padded(4), 1),
        ])
    );
    state.finish().unwrap();
}

/// V13 reads an order's comment, so `O⁻` decodes the old orders of each customer of `ΔO`, where
/// V22's count does not: a customer (for `C⁺`) and its two orders.
#[test]
fn an_order_under_an_unchanged_customer_decodes_the_customers_old_orders() {
    let old = vec![
        customer(1, "p", 1),
        order(1, 10, "a", 1),
        order(1, 11, "b", 1),
    ];
    let state = checked_state();
    state
        .publish(source(vec![old]), run(vec![order(1, 12, "c", 1)]))
        .unwrap();
    state.collect(Pass::Seek).unwrap();
    assert_eq!(state.finish().unwrap().counts.payload_decodes_old, 3);
}

// ---- Each case of the delta rule ----

/// The circuit's delta of one transaction, over `old` and `dlt`, both passes.
fn delta_of(old: Vec<SourceRow>, dlt: Vec<SourceRow>) -> Vec<(V13Row, i64)> {
    let mut results = Vec::new();
    for pass in [Pass::Seek, Pass::Step] {
        let state = checked_state();
        results.push(
            collect_and_run(&state, vec![old.clone()], dlt.clone(), pass)
                .into_iter()
                .collect::<Vec<_>>(),
        );
        state.finish().unwrap();
    }
    assert_eq!(results[0], results[1], "the passes agree");
    results.swap_remove(0)
}

#[test]
fn a_customers_first_order_replaces_its_padded_row() {
    let old = vec![customer(1, "p", 1)];
    let dlt = vec![order(1, 10, "a", 1)];
    assert_eq!(
        delta_of(old, dlt),
        vec![(padded(1), -1), (matched(1, 10, "a"), 1)]
    );
}

#[test]
fn deleting_a_customers_last_order_restores_its_padded_row() {
    let old = vec![customer(1, "p", 1), order(1, 10, "a", 1), line(1, 10, 1, 1)];
    let dlt = vec![order(1, 10, "a", -1), line(1, 10, 1, -1)];
    assert_eq!(
        delta_of(old, dlt),
        vec![(padded(1), 1), (matched(1, 10, "a"), -1)]
    );
}

#[test]
fn a_second_order_adds_only_its_own_row() {
    let old = vec![customer(1, "p", 1), order(1, 10, "a", 1)];
    let dlt = vec![order(1, 11, "b", 1)];
    assert_eq!(delta_of(old, dlt), vec![(matched(1, 11, "b"), 1)]);
}

#[test]
fn deleting_one_of_two_orders_removes_only_its_row() {
    let old = vec![
        customer(1, "p", 1),
        order(1, 10, "a", 1),
        order(1, 11, "b", 1),
    ];
    let dlt = vec![order(1, 10, "a", -1)];
    assert_eq!(delta_of(old, dlt), vec![(matched(1, 10, "a"), -1)]);
}

#[test]
fn a_new_customer_without_orders_enters_padded() {
    let dlt = vec![customer(1, "p", 1)];
    assert_eq!(delta_of(Vec::new(), dlt), vec![(padded(1), 1)]);
}

#[test]
fn deleting_a_customer_without_orders_removes_its_padded_row() {
    let old = vec![customer(1, "p", 1)];
    let dlt = vec![customer(1, "p", -1)];
    assert_eq!(delta_of(old, dlt), vec![(padded(1), -1)]);
}

/// The view holds the customer's key only, so a changed customer column changes no row.
#[test]
fn a_changed_customer_column_changes_nothing() {
    for old in [
        vec![customer(1, "p", 1)],
        vec![customer(1, "p", 1), order(1, 10, "a", 1)],
    ] {
        let dlt = vec![customer(1, "p", -1), customer(1, "q", 1)];
        assert_eq!(delta_of(old, dlt), vec![]);
    }
}

#[test]
fn a_customer_deleted_with_its_orders_removes_every_row() {
    let old = vec![
        customer(1, "p", 1),
        order(1, 10, "a", 1),
        line(1, 10, 1, 1),
        order(1, 11, "b", 1),
    ];
    let dlt = vec![
        customer(1, "p", -1),
        order(1, 10, "a", -1),
        line(1, 10, 1, -1),
        order(1, 11, "b", -1),
    ];
    assert_eq!(
        delta_of(old, dlt),
        vec![(matched(1, 10, "a"), -1), (matched(1, 11, "b"), -1)]
    );
}

#[test]
fn a_changed_comment_replaces_the_row() {
    let old = vec![customer(1, "p", 1), order(1, 10, "a", 1)];
    let dlt = vec![order(1, 10, "a", -1), order(1, 10, "b", 1)];
    assert_eq!(
        delta_of(old, dlt),
        vec![(matched(1, 10, "a"), -1), (matched(1, 10, "b"), 1)]
    );
}

/// An order whose `o_custkey` changes leaves one customer's group for another's: customer 1 loses
/// its only order and is padded, customer 2 gains its first and loses its padded row.
#[test]
fn an_order_moved_between_customers_flips_both() {
    let old = vec![
        customer(1, "p", 1),
        order(1, 10, "a", 1),
        customer(2, "q", 1),
    ];
    let dlt = vec![order(1, 10, "a", -1), order(2, 10, "a", 1)];
    assert_eq!(
        delta_of(old, dlt),
        vec![
            (padded(1), 1),
            (matched(1, 10, "a"), -1),
            (padded(2), -1),
            (matched(2, 10, "a"), 1),
        ]
    );
}

/// Orders whose customer has not arrived have no row, since the join keeps the customers. When the
/// customer arrives, its rows enter.
#[test]
fn orders_that_arrive_before_their_customer_enter_with_it() {
    assert_eq!(delta_of(Vec::new(), vec![order(1, 10, "a", 1)]), vec![]);
    let old = vec![order(1, 10, "a", 1)];
    let dlt = vec![customer(1, "p", 1)];
    assert_eq!(delta_of(old, dlt), vec![(matched(1, 10, "a"), 1)]);
}

#[test]
fn a_customer_that_arrives_with_its_orders_enters_matched() {
    let dlt = vec![customer(1, "p", 1), order(1, 10, "a", 1), line(1, 10, 1, 1)];
    assert_eq!(delta_of(Vec::new(), dlt), vec![(matched(1, 10, "a"), 1)]);
}

#[test]
fn a_node_that_nothing_requested_is_a_broken_contract() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    // Neither `ΔC` nor `ΔO` has a row of customer 9, so no source requested it.
    let unrequested =
        OrdersByCustkeyVector::from_tuples((), vec![Tup2(Tup2(Tup1(9), order_row(90, "z")), 1)]);
    let error = state.q13_orders_before(&snap(unrequested)).unwrap_err();
    assert!(error.contains("outside the requests of O⁻"), "{error}");
    state.finish().unwrap();
}

// ---- The readers and the delta rule against a brute force ----

type State = BTreeMap<(Key, Payload), i64>;

fn consolidated(runs: &[&Vec<SourceRow>]) -> State {
    let mut sums = BTreeMap::new();
    for rows in runs {
        for (key, payload, weight) in rows.iter() {
            *sums.entry((key.clone(), payload.clone())).or_insert(0) += weight;
        }
    }
    sums.retain(|_, weight| *weight != 0);
    sums
}

/// The orders of a state, as `(custkey, order row, weight)`.
fn orders_of(state: &State) -> Vec<(i64, ChainOrderRow, i64)> {
    state
        .iter()
        .filter_map(|((key, payload), weight)| match (key, payload) {
            (Key::OrdersByCustkeyOrderkey(k), Payload::OrdersByCustkeyOrderkey(p)) => Some((
                k.custkey,
                Tup5(
                    k.orderkey,
                    p.o_orderdate,
                    p.o_shippriority,
                    p.o_totalprice,
                    p.o_comment.clone(),
                ),
                *weight,
            )),
            _ => None,
        })
        .collect()
}

/// The customers of a state, as `(custkey, phone, weight)`.
fn customers_of(state: &State) -> Vec<(i64, SqlString, i64)> {
    state
        .iter()
        .filter_map(|((key, payload), weight)| match (key, payload) {
            (Key::CustomerByCustkey(k), Payload::CustomerByCustkey(p)) => {
                Some((k.custkey, p.c_phone.clone(), *weight))
            }
            _ => None,
        })
        .collect()
}

/// `V13` of an index state by brute force: each customer with each of its orders, or padded.
fn v13(state: &State) -> BTreeMap<V13Row, i64> {
    let orders = orders_of(state);
    let mut view: BTreeMap<V13Row, i64> = BTreeMap::new();
    for (custkey, _, customer_weight) in customers_of(state) {
        let own: Vec<_> = orders
            .iter()
            .filter(|(order_customer, ..)| *order_customer == custkey)
            .collect();
        if own.is_empty() {
            *view.entry(padded(custkey)).or_default() += customer_weight;
        }
        for (_, order, order_weight) in own {
            *view
                .entry(Tup3(custkey, Some(order.0), Some(order.4.clone())))
                .or_default() += customer_weight * order_weight;
        }
    }
    view.retain(|_, weight| *weight != 0);
    view
}

/// Collects `old_runs` and `dlt_rows` in `state` and checks Q13's readers and its delta rule
/// against a brute force over the consolidated states.
fn check_q13(
    old_runs: Vec<Vec<SourceRow>>,
    dlt_rows: Vec<SourceRow>,
    pass: Pass,
) -> Result<(), TestCaseError> {
    let state = checked_state();
    state
        .publish(source(old_runs.clone()), run(dlt_rows.clone()))
        .unwrap();
    let collection = state.collect(pass).unwrap();

    let before = consolidated(&old_runs.iter().collect::<Vec<_>>());
    let mut every_run = old_runs.clone();
    every_run.push(dlt_rows.clone());
    let after = consolidated(&every_run.iter().collect::<Vec<_>>());

    // The requests, from `Dlt`'s own rows after the run consolidates them: `ΔO`'s customers
    // (`O⁻` for the saturation, `C⁺`) and `ΔC`'s (`O⁻` for the first term).
    let mut order_customers = BTreeSet::new();
    let mut customer_rows = BTreeSet::new();
    for (key, _) in consolidated(&[&dlt_rows]).keys() {
        match key {
            Key::OrdersByCustkeyOrderkey(k) => {
                order_customers.insert(k.custkey);
            }
            Key::CustomerByCustkey(k) => {
                customer_rows.insert(k.custkey);
            }
            _ => {}
        }
    }
    let by_orders: Vec<i64> = order_customers.iter().copied().collect();
    let by_customers: Vec<i64> = customer_rows.iter().copied().collect();
    let requested: BTreeSet<i64> = order_customers.union(&customer_rows).copied().collect();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        let q13 = readers.q13();
        prop_assert_eq!(
            orders_before_requests(readers, q13.orders_by_orders),
            customers(&by_orders)
        );
        prop_assert_eq!(
            orders_before_requests(readers, q13.orders_by_customers),
            customers(&by_customers)
        );
        let customers_requests: Vec<Vec<u8>> = readers
            .customers_after
            .requests_of(q13.customers)
            .iter()
            .map(<[u8]>::to_vec)
            .collect();
        prop_assert_eq!(customers_requests, customers(&by_orders));

        // `O⁻`: every order before of a requested customer, in full.
        let wanted_orders: Vec<_> = orders_of(&before)
            .into_iter()
            .filter(|(custkey, ..)| requested.contains(custkey))
            .map(|(custkey, order, weight)| (Tup1(custkey), order, weight))
            .collect();
        prop_assert_eq!(tuples(&readers.orders_before.partner()), wanted_orders);

        let wanted_customers: Vec<_> = customers_of(&after)
            .into_iter()
            .filter(|(custkey, ..)| order_customers.contains(custkey))
            .collect();
        prop_assert_eq!(
            tuples(&readers.customers_after.partner())
                .into_iter()
                .map(|(key, columns, weight)| (key.0, columns.4, weight))
                .collect::<Vec<_>>(),
            wanted_customers
        );
    }

    // The delta rule: ΔV13 = V13(after) - V13(before), as the circuit computes it.
    let mut expected: BTreeMap<V13Row, i64> = BTreeMap::new();
    for (row, weight) in v13(&after) {
        *expected.entry(row).or_default() += weight;
    }
    for (row, weight) in v13(&before) {
        *expected.entry(row).or_default() -= weight;
    }
    expected.retain(|_, weight| *weight != 0);
    let driving = collection.driving;
    prop_assert_eq!(
        circuit_delta(&state, driving.customers, driving.orders),
        expected
    );

    state.finish().unwrap();
    Ok(())
}

/// A key of a small trie: customers 1 to 3, orders 1 and 2 of each, line numbers 1 and 2.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SmallKey {
    Customer(i64),
    Order(i64, i64),
    Line(i64, i64, i32),
}

fn small_row(key: &SmallKey, variant: u8) -> SourceRow {
    match *key {
        SmallKey::Customer(c) => customer(c, ["10-1", "20-2", "30-3"][usize::from(variant)], 1),
        SmallKey::Order(c, o) => order(c, o, ["x", "y", "z"][usize::from(variant)], 1),
        SmallKey::Line(c, o, l) => line(c, o, l, 1),
    }
}

/// A state of the small trie that keeps the index's invariant: a line exists only under its
/// order. Orders need no customer (they may arrive first), and each has a comment, so that a
/// changed comment is a change.
fn small_state() -> impl Strategy<Value = BTreeMap<SmallKey, u8>> {
    let customers = proptest::collection::btree_map(1_i64..=3, 0_u8..3, 0..4);
    let orders = proptest::collection::btree_map((1_i64..=3, 1_i64..=2), 0_u8..3, 0..5);
    let lines = proptest::collection::btree_set((1_i64..=3, 1_i64..=2, 1_i32..=2), 0..4);
    (customers, orders, lines).prop_map(|(customers, orders, lines)| {
        let mut state = BTreeMap::new();
        for (&c, &variant) in &customers {
            state.insert(SmallKey::Customer(c), variant);
        }
        for (&(c, o), &variant) in &orders {
            state.insert(SmallKey::Order(c, o), variant);
        }
        for &(c, o, l) in &lines {
            if orders.contains_key(&(c, o)) {
                state.insert(SmallKey::Line(c, o, l), 0);
            }
        }
        state
    })
}

fn old_runs_and_dlt() -> impl Strategy<Value = (Vec<Vec<SourceRow>>, Vec<SourceRow>)> {
    (
        small_state(),
        small_state(),
        proptest::collection::vec(any::<bool>(), 12),
    )
        .prop_map(|(old, new, in_second_run)| {
            let mut runs = vec![Vec::new(), Vec::new()];
            for (index, (key, variant)) in old.iter().enumerate() {
                runs[usize::from(in_second_run[index % in_second_run.len()])]
                    .push(small_row(key, *variant));
            }
            // `Dlt` takes `Old` to `New`: a changed payload is a `-old` and a `+new`.
            let mut dlt = Vec::new();
            let keys: BTreeSet<_> = old.keys().chain(new.keys()).collect();
            for key in keys {
                let (before, after) = (old.get(key), new.get(key));
                if before == after {
                    continue;
                }
                if let Some(variant) = before {
                    let (key, payload, _) = small_row(key, *variant);
                    dlt.push((key, payload, -1));
                }
                if let Some(variant) = after {
                    dlt.push(small_row(key, *variant));
                }
            }
            (runs, dlt)
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Q13's sources' requests and partner batches, and `ΔV13` by the circuit, equal a brute
    /// force over the consolidated `Old` and `Old + Dlt`, whatever the split of `Old` into runs
    /// and the pass. A random pair of states reaches new and deleted customers and orders,
    /// changed customers and comments, moved orders, and orders without their customer.
    #[test]
    fn q13_readers_and_delta_rule_match_a_brute_force(
        (old_runs, dlt_rows) in old_runs_and_dlt(),
        step_pass in any::<bool>(),
    ) {
        check_q13(
            old_runs,
            dlt_rows,
            if step_pass { Pass::Step } else { Pass::Seek },
        )?;
    }
}

// ---- One scan for every query ----

/// With every view built, V13's sources on the shared `O⁻` and `C⁺` request what V13 alone
/// requests, and the shared `O⁻` and `C⁺` keep V13's rows (and the chain's, a superset: the
/// chain also requests `O⁻` at the customers of `ΔC`, where V13's `ΔC` source is the same).
#[test]
fn the_shared_scans_readers_serve_q13_as_its_own_does() {
    let (old, dlt) = worked_old_and_dlt();
    let collect = |views: ViewSet| {
        let state = ColViews::new(views);
        state.enable_contract_check();
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        state.collect(Pass::Seek).unwrap();
        state
    };
    let (alone, every) = (
        collect(ViewSet::NONE.with(ColView::V13, true)),
        collect(ViewSet::ALL),
    );
    {
        let (alone_views, every_views) = (alone.views().unwrap(), every.views().unwrap());
        let (alone, every) = (
            alone_views.collected().unwrap(),
            every_views.collected().unwrap(),
        );
        let (alone_q13, every_q13) = (alone.q13(), every.q13());
        for (alone_source, every_source) in [
            (alone_q13.orders_by_customers, every_q13.orders_by_customers),
            (alone_q13.orders_by_orders, every_q13.orders_by_orders),
        ] {
            assert_eq!(
                orders_before_requests(every, every_source),
                orders_before_requests(alone, alone_source)
            );
        }
        // The chain asks for `O⁻` at `ΔC`'s customers, as V13's first source does.
        assert_eq!(
            orders_before_requests(every, every.chain().orders_source),
            orders_before_requests(alone, alone_q13.orders_by_customers)
        );
        // V13's rows are among the shared reader's.
        let every_orders = tuples(&every.orders_before.partner());
        for row in tuples(&alone.orders_before.partner()) {
            assert!(every_orders.contains(&row), "{row:?}");
        }
        assert_eq!(
            tuples(&every.customers_after.partner()),
            tuples(&alone.customers_after.partner())
        );
    }
    alone.finish().unwrap();
    every.finish().unwrap();
}
