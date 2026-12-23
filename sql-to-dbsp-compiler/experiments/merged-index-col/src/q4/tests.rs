use std::collections::BTreeMap;

use super::*;
use crate::col_scan::{OrderAfter, CHAIN_VIEWS, LINES_BEFORE_VIEWS};
use crate::narrow::*;
use crate::test_support::{requests_of, run, snap, source, tuples, SourceRow};
use crate::{
    col_views::{ColView, ColViews, Collection, NamedReaderCounts, ViewSet},
    prefix_custkey_orderkey, Key, LineitemByCustkeyOrderkeyLinenumberKey,
    LineitemByCustkeyOrderkeyLinenumberPayload, OrdersByCustkeyOrderkeyKey,
    OrdersByCustkeyOrderkeyPayload, Payload,
};
use dbsp::trace::merged_index::{JoinPartner, ReaderDefinition, SealedReader, SourceCounts};
use dbsp::utils::{Tup2, Tup3};
use dbsp::OrdZSet;
use dbsp::{circuit::CircuitConfig, trace::merged_index::Pass, OutputHandle, Runtime};
use feldera_sqllib::{Date, SqlString};
use proptest::{prelude::*, test_runner::TestCaseError};

/// A row of `V4`: `(o_orderkey, o_orderdate, o_orderpriority)`.
type V4Row = Tup3<i64, Date, SqlString>;

/// `(commit day, receipt day)`: late if committed before it was received.
type Days = (i32, i32);
const LATE: Days = (10, 20);
/// Late too, with other dates.
const LATE_ELSEWHEN: Days = (1, 5);
/// Committed on the day it was received, and received before it was committed.
const ON_TIME: Days = (20, 20);
const EARLY: Days = (30, 20);

fn order(custkey: i64, orderkey: i64, day: i32, priority: &str, weight: i64) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_orderdate: Date::from_days(day),
            o_orderpriority: priority.into(),
            ..crate::placeholder::orders()
        }),
        weight,
    )
}

fn line(
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    (commit, receipt): Days,
    weight: i64,
) -> SourceRow {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey,
            orderkey,
            linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_commitdate: Date::from_days(commit),
            l_receiptdate: Date::from_days(receipt),
            ..crate::placeholder::lineitem()
        }),
        weight,
    )
}

/// A state of V4 alone, so that the shared `O⁺` holds V4's rows only.
fn checked_state() -> ColViews {
    let state = ColViews::new(ViewSet::NONE.with(ColView::V4, true));
    state.enable_contract_check();
    state
}

fn line_value(linenumber: i32, (commit, receipt): Days) -> Q4LineValue {
    Tup3(
        linenumber,
        Date::from_days(commit),
        Date::from_days(receipt),
    )
}

fn order_value(day: i32, priority: &str) -> OrderAfter {
    Tup3(
        Date::from_days(day),
        SqlString::from(priority),
        SqlString::default(),
    )
}

fn nodes(nodes: &[(i64, i64)]) -> Vec<Vec<u8>> {
    nodes
        .iter()
        .map(|&(custkey, orderkey)| prefix_custkey_orderkey(custkey, orderkey))
        .collect()
}

fn view_row(orderkey: i64, day: i32, priority: &str) -> V4Row {
    Tup3(orderkey, Date::from_days(day), SqlString::from(priority))
}

// ---- The circuit, run over one collected transaction ----

/// Runs `V4`'s circuit over one transaction's collection, and returns its output delta. The
/// partner reads check their contract, because `state` does.
fn circuit_delta(state: &ColViews, driving: Q4DrivingDeltas) -> BTreeMap<V4Row, i64> {
    let build_state = state.clone();
    #[allow(clippy::type_complexity)]
    let (mut circuit, (lines_input, orders_input, output)): (
        _,
        (
            dbsp::InputHandle<crate::col_scan::LinesByNodeVector>,
            dbsp::InputHandle<OrdersVector>,
            OutputHandle<OrdZSet<V4Row>>,
        ),
    ) = Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
        let (lines, lines_input) = circuit.add_input_stream::<crate::col_scan::LinesByNodeVector>();
        let (orders, orders_input) = circuit.add_input_stream::<OrdersVector>();
        let view = view_v4(&lines, &orders, build_state.clone(), |node, order| {
            Tup3(node.1, order.0, order.1.clone())
        });
        Ok((lines_input, orders_input, view.output()))
    })
    .unwrap();
    lines_input.set_for_worker(0, driving.circuit_lines);
    orders_input.set_for_worker(0, driving.orders);
    circuit.transaction().unwrap();
    let delta = tuples(&output.consolidate())
        .into_iter()
        .map(|(row, (), weight)| (row, weight))
        .collect();
    circuit.kill().unwrap();
    delta
}

// ---- A worked transaction ----

/// Old: order (2, 20) has a late line 1 and an on-time line 2; order (3, 30) has an early line;
/// order (4, 40) has two late lines. `Dlt`: (2, 20) gets a second late line, (3, 30) its first
/// late line, and (4, 40) loses one late line.
fn worked_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        order(2, 20, 100, "1-URGENT", 1),
        line(2, 20, 1, LATE, 1),
        line(2, 20, 2, ON_TIME, 1),
        order(3, 30, 101, "2-HIGH", 1),
        line(3, 30, 1, EARLY, 1),
        order(4, 40, 102, "3-MEDIUM", 1),
        line(4, 40, 1, LATE, 1),
        line(4, 40, 2, LATE_ELSEWHEN, 1),
    ];
    let dlt = vec![
        line(2, 20, 3, LATE, 1),
        line(3, 30, 2, LATE, 1),
        line(4, 40, 2, LATE_ELSEWHEN, -1),
    ];
    (old, dlt)
}

#[test]
fn a_worked_transaction_counts_each_requested_orders_late_lines() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        let requested = nodes(&[(2, 20), (3, 30), (4, 40)]);
        // The late lines of `ΔL`, three of them in three orders (the removal of (4, 40)'s line 2
        // is a late row too), request all three orders, for each of the three readers.
        assert_eq!(requests_of(&readers.q4().counts), requested);
        assert_eq!(requests_of(&readers.q4().late_orders), requested);
        assert_eq!(q4_orders_requests(readers), requested);
        // `N⁺`: the late lines after. (2, 20): lines 1 and 3. (3, 30): line 2. (4, 40): line 1.
        assert_eq!(
            tuples(&readers.q4().counts.partner()),
            vec![
                (Tup2(2, 20), (), 2),
                (Tup2(3, 30), (), 1),
                (Tup2(4, 40), (), 1),
            ]
        );
        // `D⁻`: the orders with a late line before: (2, 20) and (4, 40), not (3, 30).
        assert_eq!(
            tuples(&readers.q4().late_orders.partner()),
            vec![(Tup2(2, 20), (), 1), (Tup2(4, 40), (), 1)]
        );
        // `O⁺`: the three orders, unchanged.
        assert_eq!(
            tuples(&readers.orders_after.partner()),
            vec![
                (Tup2(2, 20), order_value(100, "1-URGENT"), 1),
                (Tup2(3, 30), order_value(101, "2-HIGH"), 1),
                (Tup2(4, 40), order_value(102, "3-MEDIUM"), 1),
            ]
        );
    }

    // `ΔO` is empty, and `ΔL` holds the three changed lines, late or not.
    assert!(tuples(&collection.q4().orders).is_empty());
    assert_eq!(
        tuples(&collection.q4().lines),
        vec![
            (Tup2(2, 20), line_value(3, LATE), 1),
            (Tup2(3, 30), line_value(2, LATE), 1),
            (Tup2(4, 40), line_value(2, LATE_ELSEWHEN), -1),
        ]
    );

    // Only (3, 30) gains its first late line. (2, 20) and (4, 40) keep theirs.
    assert_eq!(
        circuit_delta(&state, collection.q4()),
        BTreeMap::from([(view_row(30, 101, "2-HIGH"), 1)])
    );
    state.finish().unwrap();
}

// ---- Each case of the delta rule ----

/// The circuit's delta of one transaction, over `old` and `dlt`, both passes.
fn delta_of(old: Vec<SourceRow>, dlt: Vec<SourceRow>) -> Vec<(V4Row, i64)> {
    let mut results = Vec::new();
    for pass in [Pass::Seek, Pass::Step] {
        let state = checked_state();
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        let collection = state.collect(pass).unwrap();
        results.push(
            circuit_delta(&state, collection.q4())
                .into_iter()
                .collect::<Vec<_>>(),
        );
        state.finish().unwrap();
    }
    assert_eq!(results[0], results[1], "the passes agree");
    results.swap_remove(0)
}

#[test]
fn the_first_late_line_adds_the_order() {
    let old = vec![order(2, 20, 100, "A", 1), line(2, 20, 1, EARLY, 1)];
    let dlt = vec![line(2, 20, 2, LATE, 1)];
    assert_eq!(delta_of(old, dlt), vec![(view_row(20, 100, "A"), 1)]);
}

#[test]
fn removing_the_last_late_line_removes_the_order() {
    let old = vec![
        order(2, 20, 100, "A", 1),
        line(2, 20, 1, LATE, 1),
        line(2, 20, 2, EARLY, 1),
    ];
    let dlt = vec![line(2, 20, 1, LATE, -1)];
    assert_eq!(delta_of(old, dlt), vec![(view_row(20, 100, "A"), -1)]);
}

#[test]
fn a_second_late_line_and_the_loss_of_one_of_two_change_nothing() {
    let old = vec![
        order(2, 20, 100, "A", 1),
        line(2, 20, 1, LATE, 1),
        line(2, 20, 2, LATE, 1),
    ];
    assert_eq!(
        delta_of(old.clone(), vec![line(2, 20, 3, LATE, 1)]),
        Vec::new()
    );
    assert_eq!(delta_of(old, vec![line(2, 20, 2, LATE, -1)]), Vec::new());
}

#[test]
fn a_change_to_a_line_that_is_not_late_changes_nothing() {
    let old = vec![
        order(2, 20, 100, "A", 1),
        line(2, 20, 1, LATE, 1),
        line(2, 20, 2, EARLY, 1),
    ];
    // Line 2 stays not late, with other dates, so `ΔW` is empty and no reader requests the order.
    let dlt = vec![line(2, 20, 2, EARLY, -1), line(2, 20, 2, ON_TIME, 1)];
    let state = checked_state();
    state
        .publish(source(vec![old.clone()]), run(dlt.clone()))
        .unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        assert!(readers.q4().counts.requests().is_empty());
        assert!(readers.q4().late_orders.requests().is_empty());
        assert!(tuples(&readers.orders_after.partner()).is_empty());
    }
    assert!(circuit_delta(&state, collection.q4()).is_empty());
    state.finish().unwrap();
}

#[test]
fn a_line_that_flips_between_late_and_not_late_is_one_of_the_two_cases() {
    // The order's only line stops being late, then (another transaction) starts again.
    let late = vec![order(2, 20, 100, "A", 1), line(2, 20, 1, LATE, 1)];
    let flipped = vec![line(2, 20, 1, LATE, -1), line(2, 20, 1, EARLY, 1)];
    assert_eq!(delta_of(late, flipped), vec![(view_row(20, 100, "A"), -1)]);

    let early = vec![order(2, 20, 100, "A", 1), line(2, 20, 1, EARLY, 1)];
    let flipped = vec![line(2, 20, 1, EARLY, -1), line(2, 20, 1, LATE, 1)];
    assert_eq!(delta_of(early, flipped), vec![(view_row(20, 100, "A"), 1)]);
}

#[test]
fn an_order_deleted_with_its_late_lines_leaves_the_view() {
    let old = vec![
        order(2, 20, 100, "A", 1),
        line(2, 20, 1, LATE, 1),
        line(2, 20, 2, LATE, 1),
    ];
    let dlt = vec![
        order(2, 20, 100, "A", -1),
        line(2, 20, 1, LATE, -1),
        line(2, 20, 2, LATE, -1),
    ];
    // `ΔD` removes the order, but `O⁺` is empty there; `D⁻ ⋈ ΔO` removes the row.
    assert_eq!(delta_of(old, dlt), vec![(view_row(20, 100, "A"), -1)]);
}

#[test]
fn an_order_without_late_lines_changes_only_with_its_own_row() {
    // A new order with an on-time line, and an order that is reprioritized with no late line.
    let old = vec![order(2, 20, 100, "A", 1), line(2, 20, 1, ON_TIME, 1)];
    let dlt = vec![
        order(2, 20, 100, "A", -1),
        order(2, 20, 100, "B", 1),
        order(3, 30, 101, "C", 1),
        line(3, 30, 1, EARLY, 1),
    ];
    assert_eq!(delta_of(old, dlt), Vec::new());
}

#[test]
fn reprioritizing_an_order_with_a_late_line_replaces_its_row() {
    let old = vec![order(2, 20, 100, "A", 1), line(2, 20, 1, LATE, 1)];
    let dlt = vec![order(2, 20, 100, "A", -1), order(2, 20, 100, "B", 1)];
    assert_eq!(
        delta_of(old, dlt),
        vec![(view_row(20, 100, "A"), -1), (view_row(20, 100, "B"), 1)]
    );
}

#[test]
fn a_moved_order_cancels_because_the_view_has_no_customer() {
    let old = vec![
        order(2, 20, 100, "A", 1),
        line(2, 20, 1, LATE, 1),
        line(2, 20, 2, LATE, 1),
    ];
    let dlt = vec![
        order(2, 20, 100, "A", -1),
        line(2, 20, 1, LATE, -1),
        line(2, 20, 2, LATE, -1),
        order(3, 20, 100, "A", 1),
        line(3, 20, 1, LATE, 1),
        line(3, 20, 2, LATE, 1),
    ];
    assert_eq!(delta_of(old, dlt), Vec::new());
}

#[test]
fn an_order_that_arrives_for_orphan_lines_enters_the_view() {
    // The orphan lines were not in the index; the order and its lines arrive together.
    let dlt = vec![
        order(5, 20, 100, "A", 1),
        line(5, 20, 1, LATE, 1),
        line(5, 20, 2, EARLY, 1),
    ];
    assert_eq!(delta_of(Vec::new(), dlt), vec![(view_row(20, 100, "A"), 1)]);
}

#[test]
fn a_node_that_nothing_requested_is_a_broken_contract() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    // No late line of `ΔL` is at (9, 90), so `N⁺` never requested it.
    let unrequested = LateLineCounts::from_keys((), vec![Tup2(Tup2(9, 90), 1)]);
    let error = state
        .q4_late_line_counts_after(&snap(unrequested))
        .unwrap_err();
    assert!(error.contains("outside the requests of Q4 N⁺"), "{error}");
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

/// The orders of a state, as `(node, order value, weight)`.
fn orders_of(state: &State) -> Vec<(OrderNode, OrderAfter, i64)> {
    state
        .iter()
        .filter_map(|((key, payload), weight)| match (key, payload) {
            (Key::OrdersByCustkeyOrderkey(k), Payload::OrdersByCustkeyOrderkey(p)) => Some((
                Tup2(k.custkey, k.orderkey),
                Tup3(
                    p.o_orderdate,
                    p.o_orderpriority.clone(),
                    p.o_orderstatus.clone(),
                ),
                *weight,
            )),
            _ => None,
        })
        .collect()
}

/// The late-line weight of each order node of a state.
fn late_counts(state: &State) -> BTreeMap<OrderNode, i64> {
    let mut counts: BTreeMap<OrderNode, i64> = BTreeMap::new();
    for ((key, payload), weight) in state {
        if let (
            Key::LineitemByCustkeyOrderkeyLinenumber(k),
            Payload::LineitemByCustkeyOrderkeyLinenumber(_),
        ) = (key, payload)
        {
            if payload_is_late(key, payload).unwrap() {
                *counts.entry(Tup2(k.custkey, k.orderkey)).or_default() += weight;
            }
        }
    }
    counts.retain(|_, count| *count != 0);
    counts
}

/// `V4` of an index state by brute force: each order with a late line, once.
fn v4(state: &State) -> BTreeMap<V4Row, i64> {
    let counts = late_counts(state);
    let mut view: BTreeMap<V4Row, i64> = BTreeMap::new();
    for (node, order, weight) in orders_of(state) {
        if counts.get(&node).is_some_and(|count| *count > 0) {
            *view.entry(Tup3(node.1, order.0, order.1)).or_default() += weight;
        }
    }
    view.retain(|_, weight| *weight != 0);
    view
}

/// Collects `old_runs` and `dlt_rows` and checks Q4's readers and its delta rule against a brute
/// force over the consolidated states. The states must keep the index's invariant: each line has
/// its order.
fn check_q4(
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

    // The requests, from `Dlt`'s own rows after the run consolidates them (a `-old` and a `+new`
    // that are equal cancel, and leave no entry). `N⁺` and `O⁺`: the nodes of lines with a late
    // row. `D⁻`: those, and the nodes of orders.
    let mut late_nodes = std::collections::BTreeSet::new();
    let mut order_nodes = std::collections::BTreeSet::new();
    for (key, payload) in consolidated(&[&dlt_rows]).keys() {
        match key {
            Key::LineitemByCustkeyOrderkeyLinenumber(k) => {
                if payload_is_late(key, payload).unwrap() {
                    late_nodes.insert((k.custkey, k.orderkey));
                }
            }
            Key::OrdersByCustkeyOrderkey(k) => {
                order_nodes.insert((k.custkey, k.orderkey));
            }
            _ => {}
        }
    }
    let late_nodes_sorted: Vec<_> = late_nodes.iter().copied().collect();
    let d_nodes: Vec<_> = late_nodes.union(&order_nodes).copied().collect::<Vec<_>>();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        prop_assert_eq!(requests_of(&readers.q4().counts), nodes(&late_nodes_sorted));
        prop_assert_eq!(q4_orders_requests(readers), nodes(&late_nodes_sorted));
        prop_assert_eq!(requests_of(&readers.q4().late_orders), nodes(&d_nodes));

        let counts_after = late_counts(&after);
        let wanted_counts: Vec<_> = late_nodes_sorted
            .iter()
            .filter_map(|node| {
                counts_after
                    .get(&Tup2(node.0, node.1))
                    .map(|count| (Tup2(node.0, node.1), (), *count))
            })
            .collect();
        prop_assert_eq!(tuples(&readers.q4().counts.partner()), wanted_counts);

        let counts_before = late_counts(&before);
        let wanted_before: Vec<_> = d_nodes
            .iter()
            .filter(|node| {
                counts_before
                    .get(&Tup2(node.0, node.1))
                    .is_some_and(|count| *count > 0)
            })
            .map(|node| (Tup2(node.0, node.1), (), 1))
            .collect();
        prop_assert_eq!(tuples(&readers.q4().late_orders.partner()), wanted_before);

        let wanted_orders: Vec<_> = orders_of(&after)
            .into_iter()
            .filter(|(node, ..)| late_nodes.contains(&(node.0, node.1)))
            .collect();
        prop_assert_eq!(tuples(&readers.orders_after.partner()), wanted_orders);
    }

    // The delta rule: ΔV4 = V4(after) - V4(before), as the circuit computes it.
    let mut expected: BTreeMap<V4Row, i64> = BTreeMap::new();
    for (row, weight) in v4(&after) {
        *expected.entry(row).or_default() += weight;
    }
    for (row, weight) in v4(&before) {
        *expected.entry(row).or_default() -= weight;
    }
    expected.retain(|_, weight| *weight != 0);
    prop_assert_eq!(circuit_delta(&state, collection.q4()), expected);

    state.finish().unwrap();
    Ok(())
}

/// A key of a small trie: customers 1 and 2, orders 1 and 2, line numbers 1 to 3.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SmallKey {
    Order(i64, i64),
    Line(i64, i64, i32),
}

fn small_row(key: &SmallKey, variant: u8) -> SourceRow {
    match *key {
        SmallKey::Order(c, o) => order(
            c,
            o,
            100 + i32::from(variant),
            ["AAA", "BB", "C"][usize::from(variant)],
            1,
        ),
        SmallKey::Line(c, o, l) => line(
            c,
            o,
            l,
            [LATE, EARLY, LATE_ELSEWHEN][usize::from(variant)],
            1,
        ),
    }
}

/// A state of the small trie that keeps the invariant: a line exists only under its order.
fn small_state() -> impl Strategy<Value = BTreeMap<SmallKey, u8>> {
    let orders = proptest::collection::btree_map((1_i64..=2, 1_i64..=2), 0_u8..3, 0..4);
    let lines = proptest::collection::btree_map((1_i64..=2, 1_i64..=2, 1_i32..=3), 0_u8..3, 0..8);
    (orders, lines).prop_map(|(orders, lines)| {
        let mut state = BTreeMap::new();
        for (&(c, o), &variant) in &orders {
            state.insert(SmallKey::Order(c, o), variant);
        }
        for (&(c, o, l), &variant) in &lines {
            if orders.contains_key(&(c, o)) {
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

    /// Q4's readers' requests and partner batches, and `ΔV4` by the circuit, equal a brute force
    /// over the consolidated `Old` and `Old + Dlt`, whatever the split of `Old` into runs and the
    /// pass. A random pair of states reaches deleted, new, and moved orders, and flipped lines.
    #[test]
    fn q4_readers_and_delta_rule_match_a_brute_force(
        (old_runs, dlt_rows) in old_runs_and_dlt(),
        step_pass in any::<bool>(),
    ) {
        check_q4(
            old_runs,
            dlt_rows,
            if step_pass { Pass::Step } else { Pass::Seek },
        )?;
    }
}

// ---- One scan for every query ----

type ReaderState<R> = (
    Vec<Vec<u8>>,
    Vec<(
        <R as ReaderDefinition>::Key,
        <R as ReaderDefinition>::Val,
        i64,
    )>,
);

fn reader_state<R: ReaderDefinition<Class = JoinPartner>>(
    reader: &SealedReader<R>,
) -> ReaderState<R> {
    (requests_of(reader), tuples(&reader.partner()))
}

/// The shared scan's V4 readers equal V4's own scan's, and the shared scan decodes each payload of
/// `Old` once for the views.
#[test]
fn the_shared_scans_readers_equal_q4s_separate_collection() {
    let (old, dlt) = worked_old_and_dlt();
    let mut dlt = dlt;
    // An order that only `ΔO` mentions, with a late line before: `D⁻` holds it, `N⁺` does not.
    let mut old = old;
    old.extend([order(5, 50, 103, "4-NOT", 1), line(5, 50, 1, LATE, 1)]);
    dlt.extend([
        order(5, 50, 103, "4-NOT", -1),
        order(5, 50, 104, "5-LOW", 1),
    ]);
    let collect = |views: ViewSet, pass: Pass| {
        let state = ColViews::new(views);
        state.enable_contract_check();
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        state.collect(pass).unwrap();
        state
    };
    let v4 = ViewSet::NONE.with(ColView::V4, true);
    let others = ViewSet::NONE
        .with(ColView::V3, true)
        .with(ColView::V12, true);

    for pass in [Pass::Seek, Pass::Step] {
        let together = collect(ViewSet::ALL, pass);
        let alone = collect(v4, pass);
        let apart_others = collect(others, pass);
        {
            let (together_views, alone_views) = (together.views().unwrap(), alone.views().unwrap());
            let (readers, alone) = (
                together_views.collected().unwrap(),
                alone_views.collected().unwrap(),
            );
            assert_eq!(
                (
                    requests_of(&readers.q4().counts),
                    tuples(&readers.q4().counts.partner())
                ),
                (
                    requests_of(&alone.q4().counts),
                    tuples(&alone.q4().counts.partner())
                ),
                "{pass:?}: N+"
            );
            assert_eq!(
                reader_state(&readers.q4().late_orders),
                reader_state(&alone.q4().late_orders),
                "{pass:?}: D-"
            );
            // `O⁺`: V4's source asks what it asks alone, and the rows of those requests are
            // what V4 alone keeps.
            assert_eq!(
                q4_orders_requests(readers),
                q4_orders_requests(alone),
                "{pass:?}: O+ requests"
            );
            assert_eq!(
                restrict_to_requests(
                    tuples(&readers.orders_after.partner()),
                    &q4_orders_requests(readers)
                ),
                tuples(&alone.orders_after.partner()),
                "{pass:?}: O+ rows"
            );
            // The order only `ΔO` mentions is in `D⁻` and not in `N⁺`.
            assert!(requests_of(&readers.q4().late_orders).contains(&nodes(&[(5, 50)])[0]));
            assert!(!requests_of(&readers.q4().counts).contains(&nodes(&[(5, 50)])[0]));
            assert!(tuples(&readers.q4().late_orders.partner())
                .iter()
                .any(|(node, ..)| *node == Tup2(5, 50)));
        }
        let (together_reads, alone_reads, others_reads) = (
            together.finish().unwrap(),
            alone.finish().unwrap(),
            apart_others.finish().unwrap(),
        );

        // The shared scan decodes fewer payloads of `Old` than the scans apart, and captures
        // `Dlt` once.
        let separate =
            alone_reads.counts.payload_decodes_old + others_reads.counts.payload_decodes_old;
        assert!(
            together_reads.counts.payload_decodes_old < separate,
            "{pass:?}: {} shared against {} + {} apart",
            together_reads.counts.payload_decodes_old,
            alone_reads.counts.payload_decodes_old,
            others_reads.counts.payload_decodes_old
        );
        assert_eq!(
            together_reads.counts.payload_decodes_dlt,
            alone_reads.counts.payload_decodes_dlt
        );
    }
}

/// `Collection` carries one delta per relation, whatever the views.
#[test]
fn the_collection_has_one_delta_per_relation() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let Collection { driving, .. } = state.collect(Pass::Seek).unwrap();
    assert_eq!(tuples(&driving.lines).len(), 3);
    // Each view's own columns are a projection of the one delta.
    let collection = Collection {
        driving,
        delta_preparation: Default::default(),
    };
    for lines in [
        tuples(&collection.q3().lines).len(),
        tuples(&collection.q12().lines).len(),
        tuples(&collection.q4().lines).len(),
        tuples(&collection.q10().lines).len(),
    ] {
        assert_eq!(lines, 3);
    }
    state.finish().unwrap();
}

/// The three driving deltas of a collection as printed rows, with the relation's name.
fn driving_rows(collection: &Collection) -> Vec<(&'static str, String)> {
    let driving = &collection.driving;
    vec![
        ("C", format!("{:?}", tuples(&driving.customers))),
        ("O", format!("{:?}", tuples(&driving.orders))),
        ("L", format!("{:?}", tuples(&driving.lines))),
    ]
}

/// Collects the worked transaction in a state of `views`. Returns the driving deltas and the
/// reader counts of that state.
fn collect_worked(views: ViewSet) -> (Vec<(&'static str, String)>, Vec<NamedReaderCounts>) {
    let (old, dlt) = worked_old_and_dlt();
    collect_transaction(views, old, dlt)
}

/// Collects the transaction `old` and `dlt` in a state of `views`.
fn collect_transaction(
    views: ViewSet,
    old: Vec<SourceRow>,
    dlt: Vec<SourceRow>,
) -> (Vec<(&'static str, String)>, Vec<NamedReaderCounts>) {
    let state = ColViews::new(views);
    assert_eq!(state.view_set(), views);
    state.enable_contract_check();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    let counts = state.reader_counts().unwrap();
    state.finish().unwrap();
    (driving_rows(&collection), counts)
}

/// A state of some of the views scans only their queries (user decision of 2026-12-14): a
/// relation that no view of the set reads has an empty delta (`ΔC` without `V3` and `V10`), the
/// other deltas and the reader counts are those of a state of every view, and the reader counts
/// name only the views of the set.
#[test]
fn a_subset_of_the_views_collects_only_its_own_parts() {
    let (whole, _) = collect_worked(ViewSet::ALL);
    // The worked transaction changes lines only, so `ΔL` is the one delta with rows.
    for (relation, rows) in whole.iter().filter(|(relation, _)| *relation == "L") {
        assert_ne!(
            rows, "[]",
            "Δ{relation} has no rows in the worked transaction"
        );
    }
    for mask in 1u16..1 << ColView::ALL.len() {
        let views = ColView::ALL
            .iter()
            .enumerate()
            .fold(ViewSet::NONE, |set, (position, view)| {
                set.with(*view, mask >> position & 1 == 1)
            });
        let (rows, counts) = collect_worked(views);
        for ((relation, rows), (_, whole_rows)) in rows.iter().zip(&whole) {
            // Only the chain's views, V22 and V13 read customers, and every view but V22 and V13
            // reads lines.
            let read = match *relation {
                "C" => CHAIN_VIEWS
                    .into_iter()
                    .chain([ColView::V22, ColView::V13])
                    .any(|view| views.contains(view)),
                "L" => views
                    .iter()
                    .any(|view| view != ColView::V22 && view != ColView::V13),
                _ => true,
            };
            if read {
                assert_eq!(rows, whole_rows, "{views:?}: Δ{relation}");
            } else {
                assert_eq!(rows, "[]", "{views:?}: no view reads Δ{relation}");
            }
        }
        // Each reader is reported once, under the built views that use it.
        use crate::col_scan::{consumers, CUSTOMERS_AFTER_VIEWS, ORDERS_BEFORE_VIEWS};
        let chain = CHAIN_VIEWS;
        let mut expected: Vec<(&str, &str)> = Vec::new();
        let chain_built = chain.into_iter().any(|view| views.contains(view));
        if chain_built || views.contains(ColView::V22) || views.contains(ColView::V13) {
            expected.push((consumers(views, &CUSTOMERS_AFTER_VIEWS), "C+"));
        }
        if chain_built || views.contains(ColView::V13) {
            expected.push((consumers(views, &ORDERS_BEFORE_VIEWS), "O-"));
        }
        if chain_built {
            expected.push((consumers(views, &chain), "J+"));
        }
        if views.contains(ColView::V12)
            || views.contains(ColView::V4)
            || views.contains(ColView::V21)
        {
            expected.push((
                consumers(views, &[ColView::V12, ColView::V4, ColView::V21]),
                "O+",
            ));
        }
        if views.contains(ColView::V12)
            || views.contains(ColView::V21)
            || chain.into_iter().any(|view| views.contains(view))
        {
            let label = consumers(views, &LINES_BEFORE_VIEWS);
            expected.push((label, "L-"));
        }
        if views.contains(ColView::V4) {
            expected.extend([("V4", "N+"), ("V4", "D-")]);
        }
        if views.contains(ColView::V18) {
            expected.extend([("V18", "S+"), ("V18", "Q-")]);
        }
        if views.contains(ColView::V22) {
            expected.extend([("V22", "N+"), ("V22", "D-")]);
        }
        if views.contains(ColView::V21) {
            expected.extend([
                ("V21", "LO-"),
                ("V21", "P+"),
                ("V21", "N+"),
                ("V21", "D-"),
                ("V21", "LO+"),
            ]);
        }
        let actual: Vec<(&str, &str)> = counts
            .iter()
            .map(|named| (named.consumers, named.reader))
            .collect();
        assert_eq!(actual, expected, "{views:?}: reader counts");
    }
}

/// A reader's row names the counts of each built consumer's source apart, before the union (user
/// decisions of 2026-12-15 and 2026-12-19): a source's own requests and filtered entries do not
/// depend on which other views are built, a single-consumer reader's one entry is the reader's
/// counts, and the union lies between the largest source and the sum of the sources.
#[test]
fn a_shared_reader_reports_each_sources_counts_apart() {
    use std::collections::HashMap;
    // `(reader, consumer label)` to the counts of that source, from the first state to report it.
    let mut own: HashMap<(&str, &str), SourceCounts> = HashMap::new();
    let mut some_source_asked = false;
    for mask in 1u16..1 << ColView::ALL.len() {
        let views = ColView::ALL
            .iter()
            .enumerate()
            .fold(ViewSet::NONE, |set, (position, view)| {
                set.with(*view, mask >> position & 1 == 1)
            });
        for row in collect_worked(views).1 {
            let sources = &row.sources;
            let total: u64 = sources.iter().map(|(_, source)| source.requests).sum();
            let largest = sources
                .iter()
                .map(|(_, source)| source.requests)
                .max()
                .unwrap();
            assert!(
                largest <= row.counts.requests && row.counts.requests <= total,
                "{views:?} {}: the union {} of sources {sources:?}",
                row.reader,
                row.counts.requests
            );
            // The reader's filtered entries are the sources' together.
            assert_eq!(
                sources
                    .iter()
                    .map(|(_, source)| source.entries_filtered)
                    .sum::<u64>(),
                row.counts.entries_filtered,
                "{views:?} {}: filtered entries of {sources:?}",
                row.reader
            );
            // A source of a view outside the set is left out, and each label is a built view
            // (or the chain, which is one consumer).
            for (label, _) in sources {
                assert!(
                    label.split('+').all(|name| views.contains_name(name)),
                    "{views:?} {}: {label} is not built",
                    row.reader
                );
            }
            if matches!(row.reader, "N+" | "D-" | "S+" | "Q-") {
                let own_counts = SourceCounts {
                    requests: row.counts.requests,
                    entries_filtered: row.counts.entries_filtered,
                };
                assert_eq!(sources, &vec![(row.consumers, own_counts)]);
            }
            for (label, counts) in sources {
                some_source_asked |= counts.requests > 0;
                let first = own.entry((row.reader, label)).or_insert(*counts);
                assert_eq!(
                    first, counts,
                    "{views:?} {}: {label}'s own counts change with the other views",
                    row.reader
                );
            }
        }
    }
    assert!(some_source_asked, "the worked transaction makes requests");
}

/// Each source of `O⁺` counts its own filtered entries: with `V12` and `V4` built together, the
/// per-source counts equal those of each view built alone, so neither filter hides the other.
///
/// `ΔL` has a late line that passes both filters, an on-time line that fails both, and a late line
/// shipped after its commit date, which `V12`'s σ drops and `V4`'s `EXISTS` keeps.
#[test]
fn o_plus_counts_each_sources_filtered_entries_apart() {
    let shipped_on = |mut row: SourceRow, day: i32| {
        let Payload::LineitemByCustkeyOrderkeyLinenumber(payload) = &mut row.1 else {
            unreachable!("`line` makes a Lineitem row");
        };
        payload.l_shipdate = Date::from_days(day);
        row
    };
    let old = vec![
        order(2, 20, 100, "1-URGENT", 1),
        order(3, 30, 101, "2-HIGH", 1),
    ];
    let dlt = vec![
        shipped_on(line(2, 20, 1, LATE, 1), 1),
        shipped_on(line(2, 20, 2, ON_TIME, 1), 1),
        shipped_on(line(3, 30, 1, LATE, 1), 15),
    ];
    let source_of = |views: ViewSet, label: &str| -> SourceCounts {
        let (_, counts) = collect_transaction(views, old.clone(), dlt.clone());
        let orders = counts.iter().find(|row| row.reader == "O+").unwrap();
        orders
            .sources
            .iter()
            .find(|(source_label, _)| *source_label == label)
            .map(|(_, source)| *source)
            .unwrap()
    };
    let both = ViewSet::NONE
        .with(ColView::V12, true)
        .with(ColView::V4, true);
    for (view, requests, filtered) in [(ColView::V12, 1, 2), (ColView::V4, 2, 1)] {
        let alone = source_of(ViewSet::NONE.with(view, true), view.name());
        let shared = source_of(both, view.name());
        let expected = SourceCounts {
            requests,
            entries_filtered: filtered,
        };
        assert_eq!(alone, expected, "{} alone", view.name());
        assert_eq!(shared, expected, "{} beside the other", view.name());
    }
}

#[test]
fn view_sets_name_their_views() {
    let set = ViewSet::NONE
        .with(ColView::V12, true)
        .with(ColView::V4, false);
    assert!(set.contains(ColView::V12) && !set.contains(ColView::V4));
    assert!(set.contains_name("V12"));
    for absent in ["V3", "V4", "V10", "V5", "V18", "v12", ""] {
        assert!(!set.contains_name(absent), "{absent:?}");
    }
    assert_eq!(set.iter().collect::<Vec<_>>(), vec![ColView::V12]);
    assert!(ViewSet::NONE.is_empty() && !set.is_empty());
    assert_eq!(ViewSet::ALL.iter().collect::<Vec<_>>(), ColView::ALL);
    assert!(ColView::ALL
        .iter()
        .all(|view| ViewSet::ALL.contains_name(view.name())));
}

#[test]
#[should_panic(expected = "at least one view")]
fn a_state_of_no_views_is_refused() {
    let _ = ColViews::new(ViewSet::NONE);
}
