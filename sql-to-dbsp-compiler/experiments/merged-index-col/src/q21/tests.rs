//! Tests of Q21's readers, hook and trie pipeline: a worked transaction, each case of the delta
//! rule through the circuit in both passes, the contract check, a brute force over random pairs
//! of index states, and the shared scan against V21's own.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use crate::col_deltas::{line_row, LineDeltaVector, OrderDeltaVector};
use crate::test_support::{requests_of, run, snap, source, tuples, SourceRow};
use crate::{
    col_views::{ColView, ColViews, ViewSet},
    prefix_custkey_orderkey, CustomerByCustkeyKey, CustomerByCustkeyPayload, Key,
    LineitemByCustkeyOrderkeyLinenumberKey, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyKey, OrdersByCustkeyOrderkeyPayload, Payload,
};
use dbsp::{circuit::CircuitConfig, trace::merged_index::Pass, OutputHandle, Runtime};
use feldera_sqllib::Date;
use proptest::{prelude::*, test_runner::TestCaseError};

/// A row of `V21ₚ`: `(l_suppkey, custkey, orderkey, linenumber)`.
type Row = (i64, i64, i64, i32);

fn order(custkey: i64, orderkey: i64, status: &str, weight: i64) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_orderstatus: status.into(),
            ..crate::placeholder::orders()
        }),
        weight,
    )
}

/// A line of `supplier`, late (received after its commit date) or not.
fn line(
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    supplier: i64,
    late: bool,
    weight: i64,
) -> SourceRow {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey,
            orderkey,
            linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_suppkey: supplier,
            l_commitdate: Date::from_days(10),
            l_receiptdate: Date::from_days(if late { 20 } else { 5 }),
            ..crate::placeholder::lineitem()
        }),
        weight,
    )
}

fn customer(custkey: i64) -> SourceRow {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            ..crate::placeholder::customer()
        }),
        1,
    )
}

/// A state of V21 alone, with the contract check on.
fn checked_state() -> ColViews {
    let state = ColViews::new(ViewSet::NONE.with(ColView::V21, true));
    state.enable_contract_check();
    state
}

// ---- The circuit, run over one collected transaction ----

/// Runs `V21`'s pipeline over one transaction's driving deltas, and returns its output delta. The
/// circuit keys `ΔL` and `ΔO` by order node, with `O⁺`'s columns, as the view circuit does.
fn circuit_delta(
    state: &ColViews,
    orders: OrderDeltaVector,
    lines: LineDeltaVector,
) -> BTreeMap<Row, i64> {
    let build_state = state.clone();
    #[allow(clippy::type_complexity)]
    let (mut circuit, (orders_input, lines_input, output)): (
        _,
        (
            dbsp::InputHandle<OrderDeltaVector>,
            dbsp::InputHandle<LineDeltaVector>,
            OutputHandle<SuppliedLineRows>,
        ),
    ) = Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
        let (orders, orders_input) = circuit.add_input_stream::<OrderDeltaVector>();
        let (lines, lines_input) = circuit.add_input_stream::<LineDeltaVector>();
        let lines_by_node: Stream<_, LinesByNodeVector> =
            lines.map_index(|(key, columns)| (Tup2::new(key.0, key.1), line_row(key.2, columns)));
        let orders_by_node: Stream<_, OrdersByNodeVector> = orders.map_index(|(key, columns)| {
            (
                *key,
                Tup3::new(columns.0, columns.2.clone(), columns.5.clone()),
            )
        });
        let view = view_v21(&lines_by_node, &orders_by_node, build_state.clone());
        Ok((orders_input, lines_input, view.output()))
    })
    .unwrap();
    orders_input.set_for_worker(0, orders);
    lines_input.set_for_worker(0, lines);
    circuit.transaction().unwrap();
    let mut delta = BTreeMap::new();
    for (supplier, rest, weight) in tuples(&output.consolidate()) {
        *delta
            .entry((supplier.0, rest.0, rest.1, rest.2))
            .or_default() += weight;
    }
    delta.retain(|_, weight| *weight != 0);
    circuit.kill().unwrap();
    delta
}

/// Publishes and collects one transaction in `state`, and runs the circuit over it.
fn collect_and_run(
    state: &ColViews,
    old_runs: Vec<Vec<SourceRow>>,
    dlt: Vec<SourceRow>,
    pass: Pass,
) -> BTreeMap<Row, i64> {
    state.publish(source(old_runs), run(dlt)).unwrap();
    let collection = state.collect(pass).unwrap();
    let driving = collection.driving;
    circuit_delta(state, driving.orders, driving.lines)
}

/// The circuit's delta of one transaction, over `old` and `dlt`, both passes.
fn delta_of(old: Vec<SourceRow>, dlt: Vec<SourceRow>) -> Vec<(Row, i64)> {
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

// ---- A worked transaction ----

/// Old: fulfilled order 10 of customer 1 has a late line of supplier 1 and a line of supplier 2,
/// so supplier 1's line is in the view. Order 20 is open. `Dlt`: order 10 gets a late line of
/// supplier 3, which removes supplier 1's row (another supplier is late), and order 20 becomes
/// fulfilled.
fn worked_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        customer(1),
        order(1, 10, "F", 1),
        line(1, 10, 1, 1, true, 1),
        line(1, 10, 2, 2, false, 1),
        order(1, 20, "O", 1),
        line(1, 20, 1, 1, true, 1),
        line(1, 20, 2, 2, false, 1),
    ];
    let dlt = vec![
        line(1, 10, 3, 3, true, 1),
        order(1, 20, "O", -1),
        order(1, 20, "F", 1),
    ];
    (old, dlt)
}

#[test]
fn a_worked_transaction_builds_the_readers_rows_of_each_touched_order() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        let q21 = readers.q21();
        // Both orders are touched: order 10 by a line of `ΔL`, order 20 by `ΔO`.
        let requested = vec![
            prefix_custkey_orderkey(1, 10),
            prefix_custkey_orderkey(1, 20),
        ];
        assert_eq!(requests_of(&q21.lo_before), requested);
        assert_eq!(requests_of(&q21.totals_after), requested);
        assert_eq!(requests_of(&q21.output_before), requested);
        assert_eq!(requests_of(&q21.lo_after), requested);
        // `P⁺` is requested by `ΔL` only.
        assert_eq!(requests_of(&q21.pairs_after), vec![requested[0].clone()]);

        // `LO⁻`: before, only order 10 is fulfilled, and supplier 1's one late line is its row.
        assert_eq!(
            tuples(&q21.lo_before.partner()),
            vec![(Tup3(1, 10, 1), (), 1)]
        );
        // `P⁺`: after, order 10's late suppliers.
        assert_eq!(
            tuples(&q21.pairs_after.partner()),
            vec![(Tup2(1, 10), 1, 1), (Tup2(1, 10), 3, 1)]
        );
        // `N⁺`: after, each pair of `P` with the totals of the order's other lines. Order 10
        // after: supplier 1 has 1 line (late), 2 has 1, 3 has 1 (late).
        assert_eq!(
            tuples(&q21.totals_after.partner()),
            vec![
                (Tup3(1, 10, 1), (), Tup2(2, 1)),
                (Tup3(1, 10, 3), (), Tup2(2, 1)),
                (Tup3(1, 20, 1), (), Tup2(1, 0)),
            ]
        );
        // `D⁻`: before, order 10's pair of supplier 1.
        assert_eq!(
            tuples(&q21.output_before.partner()),
            vec![(Tup3(1, 10, 1), Tup2(1, 0), 1)]
        );
        // `LO⁺`: after, the late lines of fulfilled orders.
        assert_eq!(
            tuples(&q21.lo_after.partner()),
            vec![
                (Tup3(1, 10, 1), 1, 1),
                (Tup3(1, 10, 3), 3, 1),
                (Tup3(1, 20, 1), 1, 1),
            ]
        );
    }
    // Supplier 1's row of order 10 leaves; order 20 becomes fulfilled and supplier 1's late line
    // enters (supplier 2's line is not late).
    let driving = collection.driving;
    assert_eq!(
        circuit_delta(&state, driving.orders, driving.lines),
        BTreeMap::from([((1, 1, 10, 1), -1), ((1, 1, 20, 1), 1)])
    );
    state.finish().unwrap();
}

// ---- Each case of the delta rule ----

/// The base order of the cases: fulfilled, a late line of supplier 1, an on-time line of
/// supplier 2. Supplier 1's line is in the view.
fn base() -> Vec<SourceRow> {
    vec![
        order(1, 10, "F", 1),
        line(1, 10, 1, 1, true, 1),
        line(1, 10, 2, 2, false, 1),
    ]
}

fn row(supplier: i64, linenumber: i32) -> Row {
    (supplier, 1, 10, linenumber)
}

#[test]
fn a_second_supplier_arriving_adds_the_row_and_leaving_removes_it() {
    let alone = vec![order(1, 10, "F", 1), line(1, 10, 1, 1, true, 1)];
    let arriving = vec![line(1, 10, 2, 2, false, 1)];
    assert_eq!(
        delta_of(alone.clone(), arriving.clone()),
        vec![(row(1, 1), 1)]
    );
    let leaving = vec![line(1, 10, 2, 2, false, -1)];
    assert_eq!(delta_of(base(), leaving), vec![(row(1, 1), -1)]);
}

#[test]
fn a_second_late_supplier_makes_the_order_fail_and_leaving_restores_it() {
    let arriving = vec![line(1, 10, 3, 3, true, 1)];
    assert_eq!(delta_of(base(), arriving.clone()), vec![(row(1, 1), -1)]);
    let mut failing = base();
    failing.extend(arriving.clone());
    let leaving: Vec<SourceRow> = arriving
        .into_iter()
        .map(|(key, payload, weight)| (key, payload, -weight))
        .collect();
    assert_eq!(delta_of(failing, leaving), vec![(row(1, 1), 1)]);
}

#[test]
fn a_line_that_flips_late_and_back_removes_and_restores_the_row() {
    let flip_late = vec![line(1, 10, 2, 2, false, -1), line(1, 10, 2, 2, true, 1)];
    assert_eq!(delta_of(base(), flip_late.clone()), vec![(row(1, 1), -1)]);
    let mut flipped = base();
    flipped.retain(|(key, ..)| !matches!(key, Key::LineitemByCustkeyOrderkeyLinenumber(k) if k.linenumber == 2));
    flipped.push(line(1, 10, 2, 2, true, 1));
    let flip_back = vec![line(1, 10, 2, 2, true, -1), line(1, 10, 2, 2, false, 1)];
    assert_eq!(delta_of(flipped, flip_back), vec![(row(1, 1), 1)]);
}

#[test]
fn a_late_line_of_the_main_supplier_enters_and_leaves() {
    // Supplier 1's second late line is a second row of its pair.
    let second = vec![line(1, 10, 3, 1, true, 1)];
    assert_eq!(delta_of(base(), second.clone()), vec![(row(1, 3), 1)]);
    let mut with_second = base();
    with_second.extend(second.clone());
    let removed: Vec<SourceRow> = second
        .into_iter()
        .map(|(key, payload, weight)| (key, payload, -weight))
        .collect();
    assert_eq!(delta_of(with_second, removed), vec![(row(1, 3), -1)]);
    // The pair's only late line leaves: the row leaves with it.
    let only = vec![line(1, 10, 1, 1, true, -1)];
    assert_eq!(delta_of(base(), only), vec![(row(1, 1), -1)]);
}

#[test]
fn an_order_status_changing_to_and_from_f_adds_and_removes_the_rows() {
    let open: Vec<SourceRow> = base()
        .into_iter()
        .map(|(key, payload, weight)| match payload {
            Payload::OrdersByCustkeyOrderkey(_) => (key, order(1, 10, "O", 1).1, weight),
            other => (key, other, weight),
        })
        .collect();
    let to_f = vec![order(1, 10, "O", -1), order(1, 10, "F", 1)];
    assert_eq!(delta_of(open.clone(), to_f), vec![(row(1, 1), 1)]);
    let from_f = vec![order(1, 10, "F", -1), order(1, 10, "O", 1)];
    assert_eq!(delta_of(base(), from_f), vec![(row(1, 1), -1)]);
}

#[test]
fn an_order_deleted_with_its_lines_or_moved_to_another_customer() {
    let delete: Vec<SourceRow> = base()
        .into_iter()
        .map(|(key, payload, weight)| (key, payload, -weight))
        .collect();
    assert_eq!(delta_of(base(), delete.clone()), vec![(row(1, 1), -1)]);
    // Moved: the same order and lines under customer 2.
    let mut moved = delete;
    moved.extend(vec![
        order(2, 10, "F", 1),
        line(2, 10, 1, 1, true, 1),
        line(2, 10, 2, 2, false, 1),
    ]);
    assert_eq!(
        delta_of(base(), moved),
        vec![((1, 1, 10, 1), -1), ((1, 2, 10, 1), 1)]
    );
}

#[test]
fn an_order_arriving_with_its_lines_enters() {
    assert_eq!(delta_of(Vec::new(), base()), vec![(row(1, 1), 1)]);
}

#[test]
fn a_mixed_transaction_changes_several_orders_at_once() {
    let old = vec![
        order(1, 10, "F", 1),
        line(1, 10, 1, 1, true, 1),
        line(1, 10, 2, 2, false, 1),
        order(1, 11, "F", 1),
        line(1, 11, 1, 1, true, 1),
        line(1, 11, 2, 3, true, 1),
        order(2, 12, "F", 1),
        line(2, 12, 1, 4, true, 1),
    ];
    let dlt = vec![
        // Order 10: a late supplier arrives, so supplier 1's row leaves.
        line(1, 10, 3, 5, true, 1),
        // Order 11: supplier 3's late line is deleted, so supplier 1 has no other supplier.
        line(1, 11, 2, 3, true, -1),
        // Order 12: a second supplier arrives, so supplier 4 enters.
        line(2, 12, 2, 6, false, 1),
        // A new fulfilled order.
        order(3, 13, "F", 1),
        line(3, 13, 1, 7, true, 1),
        line(3, 13, 2, 8, false, 1),
    ];
    assert_eq!(
        delta_of(old, dlt),
        vec![((1, 1, 10, 1), -1), ((4, 2, 12, 1), 1), ((7, 3, 13, 1), 1),]
    );
}

#[test]
fn a_node_that_nothing_requested_is_a_broken_contract() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    // Order 30 has no row in `ΔL` or `ΔO`, so no reader requested it.
    let unrequested = ExistsTotals::from_keys((), vec![Tup2(Tup3(1, 30, 1), Tup2(1, 0))]);
    let error = state.q21_totals_after(&snap(unrequested)).unwrap_err();
    assert!(error.contains("outside the requests of Q21 N⁺"), "{error}");
    state.finish().unwrap();
}

// ---- The delta rule against a brute force ----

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

/// `V21ₚ` of an index state by brute force: each late line of a fulfilled order whose order has
/// a line of another supplier and none of them late.
#[allow(clippy::type_complexity)]
fn v21(state: &State) -> BTreeMap<Row, i64> {
    let mut fulfilled: BTreeMap<(i64, i64), i64> = BTreeMap::new();
    let mut lines: BTreeMap<(i64, i64), Vec<(i32, i64, bool, i64)>> = BTreeMap::new();
    for ((key, payload), weight) in state {
        match (key, payload) {
            (Key::OrdersByCustkeyOrderkey(k), Payload::OrdersByCustkeyOrderkey(p))
                if is_fulfilled(&p.o_orderstatus) =>
            {
                *fulfilled.entry((k.custkey, k.orderkey)).or_default() += weight;
            }
            (
                Key::LineitemByCustkeyOrderkeyLinenumber(k),
                Payload::LineitemByCustkeyOrderkeyLinenumber(p),
            ) => lines.entry((k.custkey, k.orderkey)).or_default().push((
                k.linenumber,
                p.l_suppkey,
                p.l_commitdate < p.l_receiptdate,
                *weight,
            )),
            _ => {}
        }
    }
    let mut view: BTreeMap<Row, i64> = BTreeMap::new();
    for (&(custkey, orderkey), &order_weight) in &fulfilled {
        let order_lines = lines.get(&(custkey, orderkey)).cloned().unwrap_or_default();
        for &(linenumber, supplier, late, weight) in &order_lines {
            if !late {
                continue;
            }
            let others = order_lines
                .iter()
                .filter(|(_, other, ..)| *other != supplier);
            let (n_other, late_other) = others.fold((0, 0), |(n, late_count), (_, _, l, w)| {
                (n + w, late_count + i64::from(*l) * w)
            });
            if n_other > 0 && late_other == 0 {
                *view
                    .entry((supplier, custkey, orderkey, linenumber))
                    .or_default() += weight * order_weight;
            }
        }
    }
    view.retain(|_, weight| *weight != 0);
    view
}

/// Collects `old_runs` and `dlt_rows` and checks the delta rule against a brute force over the
/// consolidated states, in `pass`.
fn check_q21(
    old_runs: Vec<Vec<SourceRow>>,
    dlt_rows: Vec<SourceRow>,
    pass: Pass,
) -> Result<(), TestCaseError> {
    let state = checked_state();
    let before = consolidated(&old_runs.iter().collect::<Vec<_>>());
    let mut every_run = old_runs.clone();
    every_run.push(dlt_rows.clone());
    let after = consolidated(&every_run.iter().collect::<Vec<_>>());
    let got = collect_and_run(&state, old_runs, dlt_rows, pass);
    let mut expected: BTreeMap<Row, i64> = BTreeMap::new();
    for (row, weight) in v21(&after) {
        *expected.entry(row).or_default() += weight;
    }
    for (row, weight) in v21(&before) {
        *expected.entry(row).or_default() -= weight;
    }
    expected.retain(|_, weight| *weight != 0);
    prop_assert_eq!(got, expected);
    state.finish().unwrap();
    Ok(())
}

/// A key of a small trie: customers 1 and 2, orders 1 and 2 of each, line numbers 1 to 3.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SmallKey {
    Order(i64, i64),
    Line(i64, i64, i32),
}

/// A variant of an order is its status, and of a line its supplier (1 to 3) and lateness.
fn small_row(key: &SmallKey, variant: u8) -> SourceRow {
    match *key {
        SmallKey::Order(c, o) => order(c, o, ["F", "O"][usize::from(variant % 2)], 1),
        SmallKey::Line(c, o, l) => line(c, o, l, i64::from(variant % 3) + 1, variant >= 3, 1),
    }
}

/// A state of the small trie that keeps the index's invariant: a line exists only under its
/// order.
fn small_state() -> impl Strategy<Value = BTreeMap<SmallKey, u8>> {
    let orders = proptest::collection::btree_map((1_i64..=2, 1_i64..=2), 0_u8..2, 0..4);
    let lines = proptest::collection::btree_map((1_i64..=2, 1_i64..=2, 1_i32..=3), 0_u8..6, 0..7);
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
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// `ΔV21ₚ` by the circuit equals a brute force over the consolidated `Old` and `Old + Dlt`,
    /// whatever the split of `Old` into runs and the pass. A random pair of states reaches new
    /// and deleted orders and lines, statuses that change, lines that flip late, suppliers that
    /// arrive and leave, and orders that appear under another customer.
    #[test]
    fn q21_delta_rule_matches_a_brute_force(
        (old_runs, dlt_rows) in old_runs_and_dlt(),
        step_pass in any::<bool>(),
    ) {
        check_q21(
            old_runs,
            dlt_rows,
            if step_pass { Pass::Step } else { Pass::Seek },
        )?;
    }
}

// ---- One scan for every query ----

/// With every view built, V21's readers equal what V21 alone collects, and its sources on the
/// shared `O⁺` and `L⁻` request what V21 alone requests.
#[test]
fn the_shared_scans_readers_equal_q21s_separate_collection() {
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
        collect(ViewSet::NONE.with(ColView::V21, true)),
        collect(ViewSet::ALL),
    );
    {
        let (alone_views, every_views) = (alone.views().unwrap(), every.views().unwrap());
        let (alone, every) = (
            alone_views.collected().unwrap(),
            every_views.collected().unwrap(),
        );
        macro_rules! same {
            ($reader:ident) => {
                assert_eq!(
                    (
                        requests_of(&every.q21().$reader),
                        tuples(&every.q21().$reader.partner())
                    ),
                    (
                        requests_of(&alone.q21().$reader),
                        tuples(&alone.q21().$reader.partner())
                    ),
                    stringify!($reader)
                );
            };
        }
        same!(lo_before);
        same!(pairs_after);
        same!(totals_after);
        same!(output_before);
        same!(lo_after);
        let sources =
            |readers: &crate::col_scan::CollectedReaders| -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
                let q21 = readers.q21();
                (
                    readers
                        .orders_after
                        .requests_of(q21.orders_source)
                        .iter()
                        .map(<[u8]>::to_vec)
                        .collect(),
                    readers
                        .lines_before
                        .requests_of(q21.late_lines_source)
                        .iter()
                        .map(<[u8]>::to_vec)
                        .collect(),
                )
            };
        assert_eq!(sources(every), sources(alone));
    }
    alone.finish().unwrap();
    every.finish().unwrap();
}
