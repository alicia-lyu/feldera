use std::collections::BTreeMap;

use super::*;
use crate::test_support::{requests_of, run, snap, source, tuples, SourceRow};
use crate::{
    col_deltas::{line_row, DrivingDeltas},
    col_views::{ColView, ColViews, ViewSet},
    prefix_custkey_orderkey,
    q3::join_orders_customers,
    CustomerByCustkeyKey, CustomerByCustkeyPayload, Key, LineitemByCustkeyOrderkeyLinenumberKey,
    LineitemByCustkeyOrderkeyLinenumberPayload, OrdersByCustkeyOrderkeyKey,
    OrdersByCustkeyOrderkeyPayload, Payload,
};
use dbsp::trace::merged_index::Pass;
use dbsp::utils::{Tup1, Tup2, Tup5};
use dbsp::{circuit::CircuitConfig, OutputHandle, Runtime};
use proptest::{prelude::*, test_runner::TestCaseError};

/// A quantity in hundredths, which the fixtures and the brute force share.
type Hundredths = i128;

fn quantity(hundredths: Hundredths) -> Quantity {
    SqlDecimal::new(hundredths, 2).unwrap()
}

use quantity as quantity_of;

fn sum_of(hundredths: Hundredths) -> QuantitySum {
    SqlDecimal::new(hundredths, 2).unwrap()
}

fn customer(custkey: i64, name: &str, weight: i64) -> SourceRow {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_name: name.into(),
            ..crate::placeholder::customer()
        }),
        weight,
    )
}

fn order(custkey: i64, orderkey: i64, day: i32, price: Hundredths, weight: i64) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_orderdate: Date::from_days(day),
            o_totalprice: SqlDecimal::new(price, 2).unwrap(),
            ..crate::placeholder::orders()
        }),
        weight,
    )
}

fn line(
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    hundredths: Hundredths,
    weight: i64,
) -> SourceRow {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey,
            orderkey,
            linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_quantity: quantity(hundredths),
            ..crate::placeholder::lineitem()
        }),
        weight,
    )
}

/// A state of V18 alone, so that the shared readers hold V18's and the chain's rows only.
fn checked_state() -> ColViews {
    let state = ColViews::new(ViewSet::NONE.with(ColView::V18, true));
    state.enable_contract_check();
    state
}

fn nodes(nodes: &[(i64, i64)]) -> Vec<Vec<u8>> {
    nodes
        .iter()
        .map(|&(custkey, orderkey)| prefix_custkey_orderkey(custkey, orderkey))
        .collect()
}

fn view_row(
    custkey: i64,
    name: &str,
    orderkey: i64,
    day: i32,
    price: Hundredths,
    sum: Hundredths,
) -> V18Row {
    Tup7(
        custkey,
        SqlString::from(name),
        orderkey,
        Date::from_days(day),
        SqlDecimal::new(price, 2).unwrap(),
        sum_of(sum),
        sum_of(sum),
    )
}

/// `S⁺`'s weight for `n` lines that sum to `sum`.
fn total(sum: Hundredths, lines: i64) -> QuantityTotal {
    Tup3::new(sum_of(sum), lines, lines)
}

// ---- The circuit, run over one collected transaction ----

/// Runs `V18`'s circuit over one transaction's collection, as the driver's circuit builds it: `ΔJ`
/// from `ΔO` and `ΔC` through the chain's join, and `ΔL` at its order's node. Returns its output
/// delta. The partner reads check their contract, because `state` does.
fn circuit_delta(state: &ColViews, driving: DrivingDeltas) -> BTreeMap<V18Row, i64> {
    let build_state = state.clone();
    #[allow(clippy::type_complexity)]
    let (mut circuit, (customers_input, orders_input, lines_input, output)): (
        _,
        (
            dbsp::InputHandle<crate::col_deltas::CustomerDeltaVector>,
            dbsp::InputHandle<crate::col_deltas::OrderDeltaVector>,
            dbsp::InputHandle<crate::col_deltas::LineDeltaVector>,
            OutputHandle<OrdZSet<V18Row>>,
        ),
    ) = Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
        let (customers, customers_input) =
            circuit.add_input_stream::<crate::col_deltas::CustomerDeltaVector>();
        let (orders, orders_input) =
            circuit.add_input_stream::<crate::col_deltas::OrderDeltaVector>();
        let (lines, lines_input) = circuit.add_input_stream::<crate::col_deltas::LineDeltaVector>();
        let lines_by_node: Stream<_, LinesByNodeVector> =
            lines.map_index(|(key, columns)| (Tup2::new(key.0, key.1), line_row(key.2, columns)));
        let orders_by_custkey: Stream<_, crate::q3::OrdersByCustkeyVector> =
            orders.map_index(|(key, columns)| {
                (
                    Tup1::new(key.0),
                    Tup5::new(key.1, columns.0, columns.1, columns.3, columns.4.clone()),
                )
            });
        let joined = join_orders_customers(&orders_by_custkey, &customers, build_state.clone());
        let view = view_v18(
            &lines_by_node,
            &joined,
            build_state.clone(),
            |node, joined, sum| {
                Tup7::new(
                    node.0,
                    joined.0 .1.clone(),
                    node.1,
                    joined.1 .0,
                    joined.1 .2,
                    *sum,
                    *sum,
                )
            },
        );
        Ok((customers_input, orders_input, lines_input, view.output()))
    })
    .unwrap();
    customers_input.set_for_worker(0, driving.customers);
    orders_input.set_for_worker(0, driving.orders);
    lines_input.set_for_worker(0, driving.lines);
    circuit.transaction().unwrap();
    let delta = tuples(&output.consolidate())
        .into_iter()
        .map(|(row, (), weight)| (row, weight))
        .collect();
    circuit.kill().unwrap();
    delta
}

// ---- A worked transaction ----

/// Old: customer 1 "ann" has order (1, 10) with lines of 5 and 12.5, and order (1, 11) with no
/// line; customer 2 "bob" has order (2, 20) with a line of 30. `Dlt`: (1, 10) gets a third line
/// of 1 and loses its first, (2, 20) gains a line of 4, and (1, 11) gains its first line of 7.
fn worked_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        customer(1, "ann", 1),
        order(1, 10, 100, 5000, 1),
        line(1, 10, 1, 500, 1),
        line(1, 10, 2, 1250, 1),
        order(1, 11, 101, 600, 1),
        customer(2, "bob", 1),
        order(2, 20, 102, 7000, 1),
        line(2, 20, 1, 3000, 1),
    ];
    let dlt = vec![
        line(1, 10, 1, 500, -1),
        line(1, 10, 3, 100, 1),
        line(1, 11, 1, 700, 1),
        line(2, 20, 2, 400, 1),
    ];
    (old, dlt)
}

#[test]
fn a_worked_transaction_sums_each_requested_orders_quantities() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        let requested = nodes(&[(1, 10), (1, 11), (2, 20)]);
        // Every line of `ΔL` takes part: three orders, for both readers.
        assert_eq!(requests_of(&readers.q18().sums_after), requested);
        assert_eq!(requests_of(&readers.q18().sums_before), requested);
        // `S⁺`: the sums after, as native's weight `(sum, count, count)`. (1, 10): lines 2 and 3,
        // 12.5 + 1. (1, 11): line 1, 7. (2, 20): lines 1 and 2, 30 + 4.
        assert_eq!(
            tuples(&readers.q18().sums_after.partner()),
            vec![
                (Tup2(1, 10), (), total(1350, 2)),
                (Tup2(1, 11), (), total(700, 1)),
                (Tup2(2, 20), (), total(3400, 2)),
            ]
        );
        // `Q⁻`: the sums before, of the orders that had a line: (1, 10) and (2, 20), not (1, 11).
        assert_eq!(
            tuples(&readers.q18().sums_before.partner()),
            vec![
                (Tup2(1, 10), sum_of(1750), 1),
                (Tup2(2, 20), sum_of(3000), 1),
            ]
        );
    }

    // `ΔO` and `ΔC` are empty, and `ΔL` holds the four changed lines.
    assert!(tuples(&collection.driving.orders).is_empty());
    assert!(tuples(&collection.driving.customers).is_empty());
    assert_eq!(tuples(&collection.driving.lines).len(), 4);

    // Each order of `ΔL` replaces its row with its new sum.
    assert_eq!(
        circuit_delta(&state, collection.driving),
        BTreeMap::from([
            (view_row(1, "ann", 10, 100, 5000, 1750), -1),
            (view_row(1, "ann", 10, 100, 5000, 1350), 1),
            (view_row(1, "ann", 11, 101, 600, 700), 1),
            (view_row(2, "bob", 20, 102, 7000, 3000), -1),
            (view_row(2, "bob", 20, 102, 7000, 3400), 1),
        ])
    );
    state.finish().unwrap();
}

// ---- Each case of the delta rule ----

/// The circuit's delta of one transaction, over `old` and `dlt`, both passes.
fn delta_of(old: Vec<SourceRow>, dlt: Vec<SourceRow>) -> Vec<(V18Row, i64)> {
    let mut results = Vec::new();
    for pass in [Pass::Seek, Pass::Step] {
        let state = checked_state();
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        let collection = state.collect(pass).unwrap();
        results.push(
            circuit_delta(&state, collection.driving)
                .into_iter()
                .collect::<Vec<_>>(),
        );
        state.finish().unwrap();
    }
    assert_eq!(results[0], results[1], "the passes agree");
    results.swap_remove(0)
}

/// Customer 1 "ann" with order (1, 10) and two lines of 5 and 7.
fn one_order() -> Vec<SourceRow> {
    vec![
        customer(1, "ann", 1),
        order(1, 10, 100, 5000, 1),
        line(1, 10, 1, 500, 1),
        line(1, 10, 2, 700, 1),
    ]
}

fn ann(sum: Hundredths) -> V18Row {
    view_row(1, "ann", 10, 100, 5000, sum)
}

#[test]
fn an_inserted_line_replaces_the_orders_row() {
    assert_eq!(
        delta_of(one_order(), vec![line(1, 10, 3, 300, 1)]),
        vec![(ann(1200), -1), (ann(1500), 1)]
    );
}

#[test]
fn a_deleted_line_replaces_the_orders_row() {
    assert_eq!(
        delta_of(one_order(), vec![line(1, 10, 2, 700, -1)]),
        vec![(ann(500), 1), (ann(1200), -1)]
    );
}

#[test]
fn a_changed_quantity_replaces_the_orders_row() {
    assert_eq!(
        delta_of(
            one_order(),
            vec![line(1, 10, 2, 700, -1), line(1, 10, 2, 900, 1)]
        ),
        vec![(ann(1200), -1), (ann(1400), 1)]
    );
}

#[test]
fn a_change_that_keeps_the_sum_changes_nothing() {
    // Line 1 loses 2 and line 2 gains 2.
    let dlt = vec![
        line(1, 10, 1, 500, -1),
        line(1, 10, 1, 300, 1),
        line(1, 10, 2, 700, -1),
        line(1, 10, 2, 900, 1),
    ];
    assert_eq!(delta_of(one_order(), dlt), Vec::new());
}

#[test]
fn removing_the_last_line_removes_the_orders_row() {
    let old = vec![
        customer(1, "ann", 1),
        order(1, 10, 100, 5000, 1),
        line(1, 10, 1, 500, 1),
    ];
    assert_eq!(
        delta_of(old, vec![line(1, 10, 1, 500, -1)]),
        vec![(ann(500), -1)]
    );
}

#[test]
fn a_changed_customer_name_replaces_every_order_of_the_customer() {
    let mut old = one_order();
    old.extend([
        order(1, 11, 101, 600, 1),
        line(1, 11, 1, 100, 1),
        // An order with no line has no row in either mode.
        order(1, 12, 102, 800, 1),
    ]);
    let dlt = vec![customer(1, "ann", -1), customer(1, "anna", 1)];
    assert_eq!(
        delta_of(old, dlt),
        vec![
            (ann(1200), -1),
            (view_row(1, "ann", 11, 101, 600, 100), -1),
            (view_row(1, "anna", 10, 100, 5000, 1200), 1),
            (view_row(1, "anna", 11, 101, 600, 100), 1),
        ]
    );
}

#[test]
fn a_changed_total_price_replaces_the_orders_row() {
    let dlt = vec![order(1, 10, 100, 5000, -1), order(1, 10, 100, 5500, 1)];
    assert_eq!(
        delta_of(one_order(), dlt),
        vec![
            (ann(1200), -1),
            (view_row(1, "ann", 10, 100, 5500, 1200), 1)
        ]
    );
}

#[test]
fn an_order_deleted_with_its_lines_leaves_the_view() {
    let dlt = vec![
        order(1, 10, 100, 5000, -1),
        line(1, 10, 1, 500, -1),
        line(1, 10, 2, 700, -1),
    ];
    assert_eq!(delta_of(one_order(), dlt), vec![(ann(1200), -1)]);
}

#[test]
fn an_order_moved_to_another_customer_changes_its_customer_columns() {
    let mut old = one_order();
    old.push(customer(2, "bob", 1));
    let dlt = vec![
        order(1, 10, 100, 5000, -1),
        line(1, 10, 1, 500, -1),
        line(1, 10, 2, 700, -1),
        order(2, 10, 100, 5000, 1),
        line(2, 10, 1, 500, 1),
        line(2, 10, 2, 700, 1),
    ];
    assert_eq!(
        delta_of(old, dlt),
        vec![
            (ann(1200), -1),
            (view_row(2, "bob", 10, 100, 5000, 1200), 1)
        ]
    );
}

#[test]
fn an_order_that_arrives_for_orphan_lines_enters_the_view() {
    // The orphan lines were not in the index; the order and its lines arrive together.
    let old = vec![customer(1, "ann", 1)];
    let dlt = vec![
        order(1, 10, 100, 5000, 1),
        line(1, 10, 1, 500, 1),
        line(1, 10, 2, 700, 1),
    ];
    assert_eq!(delta_of(old, dlt), vec![(ann(1200), 1)]);
}

#[test]
fn an_order_with_no_lines_has_no_row() {
    // The order arrives, changes price, and has no line at any time.
    let old = vec![customer(1, "ann", 1), order(1, 10, 100, 5000, 1)];
    let dlt = vec![
        order(1, 10, 100, 5000, -1),
        order(1, 10, 100, 5500, 1),
        order(1, 11, 101, 600, 1),
    ];
    assert_eq!(delta_of(old, dlt), Vec::new());
}

#[test]
fn an_order_that_only_the_customer_change_touches_is_requested_for_q_minus() {
    // `ΔJ` has the order's node, so the hook requests it for `Q⁻` though `ΔL` is empty.
    let state = checked_state();
    state
        .publish(
            source(vec![one_order()]),
            run(vec![customer(1, "ann", -1), customer(1, "anna", 1)]),
        )
        .unwrap();
    state.collect(Pass::Seek).unwrap();
    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        assert!(readers.q18().sums_after.requests().is_empty());
        assert_eq!(requests_of(&readers.q18().sums_before), nodes(&[(1, 10)]));
        assert_eq!(
            tuples(&readers.q18().sums_before.partner()),
            vec![(Tup2(1, 10), sum_of(1200), 1)]
        );
    }
    state.finish().unwrap();
}

#[test]
fn a_node_that_nothing_requested_is_a_broken_contract() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    // No line of `ΔL` is at (9, 90), so `S⁺` never requested it.
    let unrequested = QuantityTotals::from_keys((), vec![Tup2(Tup2(9, 90), total(100, 1))]);
    let error = state.q18_sums_after(&snap(unrequested)).unwrap_err();
    assert!(error.contains("outside the requests of Q18 S⁺"), "{error}");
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

/// The quantity of a payload in hundredths: the fixtures draw from [`QUANTITIES`].
fn hundredths_of(quantity: &Quantity) -> Hundredths {
    QUANTITIES
        .iter()
        .copied()
        .find(|hundredths| quantity_of(*hundredths) == *quantity)
        .expect("a fixture quantity")
}

/// The `(count, sum)` of each order node's lines of a state.
fn line_totals(state: &State) -> BTreeMap<OrderNode, (i64, Hundredths)> {
    let mut totals: BTreeMap<OrderNode, (i64, Hundredths)> = BTreeMap::new();
    for ((key, payload), weight) in state {
        if let (
            Key::LineitemByCustkeyOrderkeyLinenumber(k),
            Payload::LineitemByCustkeyOrderkeyLinenumber(p),
        ) = (key, payload)
        {
            let entry = totals.entry(Tup2(k.custkey, k.orderkey)).or_default();
            entry.0 += weight;
            entry.1 += hundredths_of(&p.l_quantity) * Hundredths::from(*weight);
        }
    }
    totals.retain(|_, (count, _)| *count != 0);
    totals
}

/// `V18` of an index state by brute force: each order that has a line, once per customer row.
fn v18(state: &State) -> BTreeMap<V18Row, i64> {
    let totals = line_totals(state);
    let mut view: BTreeMap<V18Row, i64> = BTreeMap::new();
    for ((key, payload), order_weight) in state {
        let (Key::OrdersByCustkeyOrderkey(k), Payload::OrdersByCustkeyOrderkey(order)) =
            (key, payload)
        else {
            continue;
        };
        let Some((count, sum)) = totals.get(&Tup2(k.custkey, k.orderkey)) else {
            continue;
        };
        if *count <= 0 {
            continue;
        }
        for ((customer_key, customer_payload), customer_weight) in state {
            if let (Key::CustomerByCustkey(c), Payload::CustomerByCustkey(customer)) =
                (customer_key, customer_payload)
            {
                if c.custkey == k.custkey {
                    let row = Tup7(
                        k.custkey,
                        customer.c_name.clone(),
                        k.orderkey,
                        order.o_orderdate,
                        order.o_totalprice,
                        sum_of(*sum),
                        sum_of(*sum),
                    );
                    *view.entry(row).or_default() += order_weight * customer_weight;
                }
            }
        }
    }
    view.retain(|_, weight| *weight != 0);
    view
}

/// Collects `old_runs` and `dlt_rows` and checks Q18's readers and its delta rule against a brute
/// force over the consolidated states. The states must keep the index's invariant: each line has
/// its order.
fn check_q18(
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

    // The requests of `S⁺`: the nodes of lines in `Dlt`, after the run consolidates its rows.
    let mut line_nodes = std::collections::BTreeSet::new();
    for (key, _) in consolidated(&[&dlt_rows]).keys() {
        if let Key::LineitemByCustkeyOrderkeyLinenumber(k) = key {
            line_nodes.insert((k.custkey, k.orderkey));
        }
    }
    let line_nodes_sorted: Vec<_> = line_nodes.iter().copied().collect();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        prop_assert_eq!(
            requests_of(&readers.q18().sums_after),
            nodes(&line_nodes_sorted)
        );

        // `S⁺` holds the after totals of the requested orders that have a line after.
        let totals_after = line_totals(&after);
        let wanted_after: Vec<_> = line_nodes_sorted
            .iter()
            .filter_map(|node| {
                totals_after
                    .get(&Tup2(node.0, node.1))
                    .map(|(count, sum)| (Tup2(node.0, node.1), (), total(*sum, *count)))
            })
            .collect();
        prop_assert_eq!(tuples(&readers.q18().sums_after.partner()), wanted_after);

        // `Q⁻` holds the before sums of the requested orders that had a line before. Its
        // requests are the line nodes and the nodes of `ΔJ`, which the chain decides; whatever
        // they are, they include the line nodes, and every row it holds is the order's sum.
        let totals_before = line_totals(&before);
        let requested: Vec<Vec<u8>> = requests_of(&readers.q18().sums_before);
        for node in nodes(&line_nodes_sorted) {
            prop_assert!(requested.contains(&node), "Q- lacks the line node {node:?}");
        }
        let wanted_before: Vec<_> = totals_before
            .iter()
            .filter(|(node, (count, _))| {
                *count > 0 && requested.contains(&prefix_custkey_orderkey(node.0, node.1))
            })
            .map(|(node, (_, sum))| (*node, sum_of(*sum), 1))
            .collect();
        prop_assert_eq!(tuples(&readers.q18().sums_before.partner()), wanted_before);
    }

    // The delta rule: ΔV18 = V18(after) - V18(before), as the circuit computes it.
    let mut expected: BTreeMap<V18Row, i64> = BTreeMap::new();
    for (row, weight) in v18(&after) {
        *expected.entry(row).or_default() += weight;
    }
    for (row, weight) in v18(&before) {
        *expected.entry(row).or_default() -= weight;
    }
    expected.retain(|_, weight| *weight != 0);
    prop_assert_eq!(circuit_delta(&state, collection.driving), expected);

    state.finish().unwrap();
    Ok(())
}

/// The quantities that the generated states draw from, in hundredths.
const QUANTITIES: [Hundredths; 3] = [500, 1250, 3000];

/// A key of a small trie: customers 1 and 2, orders 1 and 2, line numbers 1 to 3.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SmallKey {
    Customer(i64),
    Order(i64, i64),
    Line(i64, i64, i32),
}

fn small_row(key: &SmallKey, variant: u8) -> SourceRow {
    let variant_index = usize::from(variant);
    match *key {
        SmallKey::Customer(c) => customer(c, ["ann", "anna", "bob"][variant_index], 1),
        SmallKey::Order(c, o) => order(
            c,
            o,
            100 + i32::from(variant),
            [5000, 5500, 600][variant_index],
            1,
        ),
        SmallKey::Line(c, o, l) => line(c, o, l, QUANTITIES[variant_index], 1),
    }
}

/// A state of the small trie that keeps the invariant: a line exists only under its order, and an
/// order under its customer.
fn small_state() -> impl Strategy<Value = BTreeMap<SmallKey, u8>> {
    let customers = proptest::collection::btree_map(1_i64..=2, 0_u8..3, 0..3);
    let orders = proptest::collection::btree_map((1_i64..=2, 1_i64..=2), 0_u8..3, 0..4);
    let lines = proptest::collection::btree_map((1_i64..=2, 1_i64..=2, 1_i32..=3), 0_u8..3, 0..8);
    (customers, orders, lines).prop_map(|(customers, orders, lines)| {
        let mut state = BTreeMap::new();
        for (&c, &variant) in &customers {
            state.insert(SmallKey::Customer(c), variant);
        }
        let mut live_orders = std::collections::BTreeSet::new();
        for (&(c, o), &variant) in &orders {
            if customers.contains_key(&c) {
                state.insert(SmallKey::Order(c, o), variant);
                live_orders.insert((c, o));
            }
        }
        for (&(c, o, l), &variant) in &lines {
            if live_orders.contains(&(c, o)) {
                state.insert(SmallKey::Line(c, o, l), variant);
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
            let keys: std::collections::BTreeSet<_> = old.keys().chain(new.keys()).collect();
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

    /// Q18's readers' requests and partner batches, and `ΔV18` by the circuit, equal a brute force
    /// over the consolidated `Old` and `Old + Dlt`, whatever the split of `Old` into runs and the
    /// pass. A random pair of states reaches changed names and prices, deleted, new, and moved
    /// orders, and orders with no lines.
    #[test]
    fn q18_readers_and_delta_rule_match_a_brute_force(
        (old_runs, dlt_rows) in old_runs_and_dlt(),
        step_pass in any::<bool>(),
    ) {
        check_q18(
            old_runs,
            dlt_rows,
            if step_pass { Pass::Step } else { Pass::Seek },
        )?;
    }
}

// ---- One scan for every query ----

/// The shared scan's V18 readers equal V18's own scan's, and the chain's rows with V3 and V5
/// built too are a superset of the rows V18 alone holds.
#[test]
fn the_shared_scans_readers_equal_q18s_separate_collection() {
    let (old, dlt) = worked_old_and_dlt();
    let collect = |views: ViewSet, pass: Pass| {
        let state = ColViews::new(views);
        state.enable_contract_check();
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        state.collect(pass).unwrap();
        state
    };
    let v18 = ViewSet::NONE.with(ColView::V18, true);
    for pass in [Pass::Seek, Pass::Step] {
        let together = collect(ViewSet::ALL, pass);
        let alone = collect(v18, pass);
        {
            let (together_views, alone_views) = (together.views().unwrap(), alone.views().unwrap());
            let (readers, alone) = (
                together_views.collected().unwrap(),
                alone_views.collected().unwrap(),
            );
            assert_eq!(
                (
                    requests_of(&readers.q18().sums_after),
                    tuples(&readers.q18().sums_after.partner())
                ),
                (
                    requests_of(&alone.q18().sums_after),
                    tuples(&alone.q18().sums_after.partner())
                ),
                "{pass:?}: S+"
            );
            assert_eq!(
                (
                    requests_of(&readers.q18().sums_before),
                    tuples(&readers.q18().sums_before.partner())
                ),
                (
                    requests_of(&alone.q18().sums_before),
                    tuples(&alone.q18().sums_before.partner())
                ),
                "{pass:?}: Q-"
            );
        }
        together.finish().unwrap();
        alone.finish().unwrap();
    }
}
