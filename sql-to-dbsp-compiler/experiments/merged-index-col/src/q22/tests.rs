//! Tests of Q22's readers, hook and view circuit: a worked transaction, each case of the delta
//! rule through the circuit in both passes, the contract check, a brute force over random pairs of
//! index states, and the shared scan against V22's own.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::col_deltas::{CustomerDeltaVector, OrderDeltaVector};
use crate::narrow::chain_customers_requests;
use crate::test_support::{requests_of, run, snap, source, tuples, SourceRow};
use crate::{
    col_views::{ColView, ColViews, ViewSet},
    prefix_custkey, CustomerByCustkeyKey, CustomerByCustkeyPayload, Key,
    LineitemByCustkeyOrderkeyLinenumberKey, OrdersByCustkeyOrderkeyKey, Payload,
};
use dbsp::utils::{Tup1, Tup2, Tup3, Tup5};
use dbsp::{circuit::CircuitConfig, trace::merged_index::Pass, OutputHandle, Runtime};
use feldera_sqllib::{SqlDecimal, SqlString};
use proptest::{prelude::*, test_runner::TestCaseError};

/// A row of `V22`: `(c_custkey, c_phone, c_acctbal)`.
type V22Row = Tup3<i64, SqlString, SqlDecimal<15, 2>>;

/// A balance in hundredths.
type Hundredths = i128;

fn customer(custkey: i64, phone: &str, balance: Hundredths, weight: i64) -> SourceRow {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_phone: phone.into(),
            c_acctbal: SqlDecimal::new(balance, 2).unwrap(),
            ..crate::placeholder::customer()
        }),
        weight,
    )
}

fn order(custkey: i64, orderkey: i64, weight: i64) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(crate::placeholder::orders()),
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

/// A state of V22 alone, so that the shared `C⁺` holds V22's rows only.
fn checked_state() -> ColViews {
    let state = ColViews::new(ViewSet::NONE.with(ColView::V22, true));
    state.enable_contract_check();
    state
}

fn customers(custkeys: &[i64]) -> Vec<Vec<u8>> {
    custkeys
        .iter()
        .map(|custkey| prefix_custkey(*custkey))
        .collect()
}

fn view_row(custkey: i64, phone: &str, balance: Hundredths) -> V22Row {
    Tup3(custkey, phone.into(), SqlDecimal::new(balance, 2).unwrap())
}

// ---- The circuit, run over one collected transaction ----

/// Runs `V22`'s circuit over one transaction's driving deltas, and returns its output delta. The
/// circuit keys `ΔO` by customer, with the chain's order row, as the view circuit does. The
/// partner reads check their contract, because `state` does.
fn circuit_delta(
    state: &ColViews,
    customers: CustomerDeltaVector,
    orders: OrderDeltaVector,
) -> BTreeMap<V22Row, i64> {
    let build_state = state.clone();
    #[allow(clippy::type_complexity)]
    let (mut circuit, (customers_input, orders_input, output)): (
        _,
        (
            dbsp::InputHandle<CustomerDeltaVector>,
            dbsp::InputHandle<OrderDeltaVector>,
            OutputHandle<dbsp::OrdZSet<V22Row>>,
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
        let view = view_v22(
            &customers,
            &orders_by_custkey,
            build_state.clone(),
            |customer, columns| Tup3(customer.0, columns.4.clone(), columns.5),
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
) -> BTreeMap<V22Row, i64> {
    state.publish(source(old_runs), run(dlt)).unwrap();
    let collection = state.collect(pass).unwrap();
    let driving = collection.driving;
    circuit_delta(state, driving.customers, driving.orders)
}

// ---- A worked transaction ----

/// Old: customer 1 has order 10; customer 2 has none; customer 3 has orders 30 and 31, and order
/// 30 has a line. `Dlt`: customer 1 loses its only order, customer 2 places its first, and
/// customer 3 loses one of its two.
fn worked_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        customer(1, "11-111", 100, 1),
        order(1, 10, 1),
        customer(2, "12-222", 200, 1),
        customer(3, "13-333", 300, 1),
        order(3, 30, 1),
        line(3, 30, 1, 1),
        order(3, 31, 1),
    ];
    let dlt = vec![order(1, 10, -1), order(2, 20, 1), order(3, 31, -1)];
    (old, dlt)
}

#[test]
fn a_worked_transaction_counts_each_requested_customers_orders() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        // `ΔO` touches customers 1, 2 and 3, which request all three readers. `ΔC` is empty.
        let requested = customers(&[1, 2, 3]);
        assert_eq!(requests_of(&readers.q22().counts), requested);
        assert_eq!(requests_of(&readers.q22().ordering), requested);
        assert_eq!(
            readers
                .customers_after
                .requests_of(readers.q22().customers_source)
                .iter()
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>(),
            requested
        );
        // `N⁺`: the order counts after. Customer 1 has none, so no row.
        assert_eq!(
            tuples(&readers.q22().counts.partner()),
            vec![(Tup1(2), (), 1), (Tup1(3), (), 1)]
        );
        // `D⁻`: the customers that had an order before: 1 and 3, not 2.
        assert_eq!(
            tuples(&readers.q22().ordering.partner()),
            vec![(Tup1(1), Some(true), 1), (Tup1(3), Some(true), 1)]
        );
        // `C⁺`: the three customers, unchanged.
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

    // Customer 1 enters the view and customer 2 leaves it; customer 3 keeps an order.
    let driving = collection.driving;
    assert!(tuples(&driving.customers).is_empty());
    assert_eq!(
        circuit_delta(&state, driving.customers, driving.orders),
        BTreeMap::from([
            (view_row(1, "11-111", 100), 1),
            (view_row(2, "12-222", 200), -1)
        ])
    );
    state.finish().unwrap();
}

/// The hook counts orders from their weights: of the group's entries of `Old`, it decodes no
/// payload, since V22 alone reads no column of an order (`C⁺` decodes the customer).
#[test]
fn the_hook_counts_orders_without_a_payload_decode() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    let report = state.finish().unwrap();
    // The three customers, for `C⁺`, and nothing else.
    assert_eq!(report.counts.payload_decodes_old, 3);
}

// ---- Each case of the delta rule ----

/// The circuit's delta of one transaction, over `old` and `dlt`, both passes.
fn delta_of(old: Vec<SourceRow>, dlt: Vec<SourceRow>) -> Vec<(V22Row, i64)> {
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
fn a_customers_first_order_removes_it() {
    let old = vec![customer(1, "p", 10, 1)];
    let dlt = vec![order(1, 10, 1)];
    assert_eq!(delta_of(old, dlt), vec![(view_row(1, "p", 10), -1)]);
}

#[test]
fn deleting_a_customers_last_order_adds_it() {
    let old = vec![customer(1, "p", 10, 1), order(1, 10, 1), line(1, 10, 1, 1)];
    let dlt = vec![order(1, 10, -1), line(1, 10, 1, -1)];
    assert_eq!(delta_of(old, dlt), vec![(view_row(1, "p", 10), 1)]);
}

#[test]
fn a_second_order_changes_nothing() {
    let old = vec![customer(1, "p", 10, 1), order(1, 10, 1)];
    let dlt = vec![order(1, 11, 1)];
    assert_eq!(delta_of(old, dlt), vec![]);
}

#[test]
fn a_new_customer_without_orders_enters() {
    let dlt = vec![customer(1, "p", 10, 1)];
    assert_eq!(delta_of(Vec::new(), dlt), vec![(view_row(1, "p", 10), 1)]);
}

#[test]
fn deleting_a_customer_without_orders_removes_it() {
    let old = vec![customer(1, "p", 10, 1)];
    let dlt = vec![customer(1, "p", 10, -1)];
    assert_eq!(delta_of(old, dlt), vec![(view_row(1, "p", 10), -1)]);
}

#[test]
fn a_changed_phone_or_balance_replaces_the_row_of_a_customer_without_orders() {
    let old = vec![customer(1, "p", 10, 1)];
    let dlt = vec![customer(1, "p", 10, -1), customer(1, "q", 20, 1)];
    assert_eq!(
        delta_of(old, dlt),
        vec![(view_row(1, "p", 10), -1), (view_row(1, "q", 20), 1)]
    );
}

#[test]
fn a_changed_customer_with_orders_changes_nothing() {
    let old = vec![customer(1, "p", 10, 1), order(1, 10, 1)];
    let dlt = vec![customer(1, "p", 10, -1), customer(1, "q", 20, 1)];
    assert_eq!(delta_of(old, dlt), vec![]);
}

#[test]
fn a_customer_deleted_with_all_its_orders_changes_nothing() {
    let old = vec![
        customer(1, "p", 10, 1),
        order(1, 10, 1),
        line(1, 10, 1, 1),
        order(1, 11, 1),
    ];
    let dlt = vec![
        customer(1, "p", 10, -1),
        order(1, 10, -1),
        line(1, 10, 1, -1),
        order(1, 11, -1),
    ];
    assert_eq!(delta_of(old, dlt), vec![]);
}

/// An order whose `o_custkey` changes leaves one customer's group for another's: customer 1 loses
/// its only order and enters, customer 2 gains its first and leaves.
#[test]
fn an_order_moved_between_customers_flips_both() {
    let old = vec![
        customer(1, "p", 10, 1),
        order(1, 10, 1),
        customer(2, "q", 20, 1),
    ];
    let dlt = vec![order(1, 10, -1), order(2, 10, 1)];
    assert_eq!(
        delta_of(old, dlt),
        vec![(view_row(1, "p", 10), 1), (view_row(2, "q", 20), -1)]
    );
}

/// Orders whose customer has not arrived sit in the index under its key with no customer entry.
/// The hook reaches the customer's node at its first order, so the counts are right when the
/// customer arrives later: it does not enter the view. Before that, the view has no row.
#[test]
fn orders_that_arrive_before_their_customer_keep_it_out_of_the_view() {
    assert_eq!(delta_of(Vec::new(), vec![order(1, 10, 1)]), vec![]);
    let old = vec![order(1, 10, 1)];
    let dlt = vec![customer(1, "p", 10, 1)];
    assert_eq!(delta_of(old, dlt), vec![]);
    // The last such order leaves before the customer arrives: nothing changes either.
    let old = vec![order(1, 10, 1), order(1, 11, 1)];
    assert_eq!(delta_of(old, vec![order(1, 10, -1)]), vec![]);
}

#[test]
fn a_customer_that_arrives_with_its_orders_stays_out() {
    let dlt = vec![customer(1, "p", 10, 1), order(1, 10, 1), line(1, 10, 1, 1)];
    assert_eq!(delta_of(Vec::new(), dlt), vec![]);
}

#[test]
fn a_node_that_nothing_requested_is_a_broken_contract() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    // `ΔO` has no row of customer 9, so `N⁺` never requested it.
    let unrequested = OrderCounts::from_keys((), vec![Tup2(Tup1(9), 1)]);
    let error = state
        .q22_order_counts_after(&snap(unrequested))
        .unwrap_err();
    assert!(error.contains("outside the requests of Q22 N⁺"), "{error}");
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

/// The order weight of each customer of a state.
fn order_counts(state: &State) -> BTreeMap<i64, i64> {
    let mut counts: BTreeMap<i64, i64> = BTreeMap::new();
    for ((key, _), weight) in state {
        if let Key::OrdersByCustkeyOrderkey(k) = key {
            *counts.entry(k.custkey).or_default() += weight;
        }
    }
    counts.retain(|_, count| *count != 0);
    counts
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

/// `V22` of an index state by brute force: each customer with no order.
fn v22(state: &State) -> BTreeMap<V22Row, i64> {
    let counts = order_counts(state);
    let mut view: BTreeMap<V22Row, i64> = BTreeMap::new();
    for ((key, payload), weight) in state {
        if let (Key::CustomerByCustkey(k), Payload::CustomerByCustkey(p)) = (key, payload) {
            if !counts.contains_key(&k.custkey) {
                *view
                    .entry(Tup3(k.custkey, p.c_phone.clone(), p.c_acctbal))
                    .or_default() += weight;
            }
        }
    }
    view.retain(|_, weight| *weight != 0);
    view
}

/// Collects `old_runs` and `dlt_rows` in `state` and checks Q22's readers and its delta rule
/// against a brute force over the consolidated states.
fn check_q22(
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

    // The requests, from `Dlt`'s own rows after the run consolidates them. `N⁺` and `C⁺`: the
    // customers of orders. `D⁻`: those, and the customers of customer rows.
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
    let order_customers_sorted: Vec<i64> = order_customers.iter().copied().collect();
    let d_customers: Vec<i64> = order_customers.union(&customer_rows).copied().collect();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        prop_assert_eq!(
            requests_of(&readers.q22().counts),
            customers(&order_customers_sorted)
        );
        prop_assert_eq!(
            requests_of(&readers.q22().ordering),
            customers(&d_customers)
        );

        let counts_after = order_counts(&after);
        let wanted_counts: Vec<_> = order_customers_sorted
            .iter()
            .filter_map(|c| counts_after.get(c).map(|count| (Tup1(*c), (), *count)))
            .collect();
        prop_assert_eq!(tuples(&readers.q22().counts.partner()), wanted_counts);

        let counts_before = order_counts(&before);
        let wanted_before: Vec<_> = d_customers
            .iter()
            .filter(|c| counts_before.get(c).is_some_and(|count| *count > 0))
            .map(|c| (Tup1(*c), Some(true), 1))
            .collect();
        prop_assert_eq!(tuples(&readers.q22().ordering.partner()), wanted_before);

        let wanted_customers: Vec<_> = customers_of(&after)
            .into_iter()
            .filter(|(c, ..)| order_customers.contains(c))
            .collect();
        prop_assert_eq!(
            tuples(&readers.customers_after.partner())
                .into_iter()
                .map(|(key, columns, weight)| (key.0, columns.4, weight))
                .collect::<Vec<_>>(),
            wanted_customers
        );
    }

    // The delta rule: ΔV22 = V22(after) - V22(before), as the circuit computes it.
    let mut expected: BTreeMap<V22Row, i64> = BTreeMap::new();
    for (row, weight) in v22(&after) {
        *expected.entry(row).or_default() += weight;
    }
    for (row, weight) in v22(&before) {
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
        SmallKey::Customer(c) => customer(
            c,
            ["10-1", "20-2", "30-3"][usize::from(variant)],
            100 * Hundredths::from(variant),
            1,
        ),
        SmallKey::Order(c, o) => order(c, o, 1),
        SmallKey::Line(c, o, l) => line(c, o, l, 1),
    }
}

/// A state of the small trie that keeps the index's invariant: a line exists only under its
/// order. Orders need no customer (they may arrive first).
fn small_state() -> impl Strategy<Value = BTreeMap<SmallKey, u8>> {
    let customers = proptest::collection::btree_map(1_i64..=3, 0_u8..3, 0..4);
    let orders = proptest::collection::btree_set((1_i64..=3, 1_i64..=2), 0..5);
    let lines = proptest::collection::btree_set((1_i64..=3, 1_i64..=2, 1_i32..=2), 0..4);
    (customers, orders, lines).prop_map(|(customers, orders, lines)| {
        let mut state = BTreeMap::new();
        for (&c, &variant) in &customers {
            state.insert(SmallKey::Customer(c), variant);
        }
        for &(c, o) in &orders {
            state.insert(SmallKey::Order(c, o), 0);
        }
        for &(c, o, l) in &lines {
            if orders.contains(&(c, o)) {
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

    /// Q22's readers' requests and partner batches, and `ΔV22` by the circuit, equal a brute
    /// force over the consolidated `Old` and `Old + Dlt`, whatever the split of `Old` into runs
    /// and the pass. A random pair of states reaches new and deleted customers and orders,
    /// changed customers, moved orders, and orders without their customer.
    #[test]
    fn q22_readers_and_delta_rule_match_a_brute_force(
        (old_runs, dlt_rows) in old_runs_and_dlt(),
        step_pass in any::<bool>(),
    ) {
        check_q22(
            old_runs,
            dlt_rows,
            if step_pass { Pass::Step } else { Pass::Seek },
        )?;
    }
}

// ---- One scan for every query ----

/// With every view built, V22's readers and its source on the shared `C⁺` hold what V22 alone
/// collects, and the chain's source on `C⁺` requests the same customers (both are driven by
/// `ΔO`).
#[test]
fn the_shared_scans_readers_equal_q22s_separate_collection() {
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
        collect(ViewSet::NONE.with(ColView::V22, true)),
        collect(ViewSet::ALL),
    );
    {
        let (alone_views, every_views) = (alone.views().unwrap(), every.views().unwrap());
        let (alone, every) = (
            alone_views.collected().unwrap(),
            every_views.collected().unwrap(),
        );
        assert_eq!(
            (
                requests_of(&every.q22().counts),
                tuples(&every.q22().counts.partner())
            ),
            (
                requests_of(&alone.q22().counts),
                tuples(&alone.q22().counts.partner())
            )
        );
        assert_eq!(
            (
                requests_of(&every.q22().ordering),
                tuples(&every.q22().ordering.partner())
            ),
            (
                requests_of(&alone.q22().ordering),
                tuples(&alone.q22().ordering.partner())
            )
        );
        let v22_source = |readers: &crate::col_scan::CollectedReaders| -> Vec<Vec<u8>> {
            readers
                .customers_after
                .requests_of(readers.q22().customers_source)
                .iter()
                .map(<[u8]>::to_vec)
                .collect()
        };
        assert_eq!(v22_source(every), v22_source(alone));
        assert_eq!(chain_customers_requests(every), v22_source(alone));
        assert_eq!(
            tuples(&every.customers_after.partner()),
            tuples(&alone.customers_after.partner())
        );
    }
    alone.finish().unwrap();
    every.finish().unwrap();
}
