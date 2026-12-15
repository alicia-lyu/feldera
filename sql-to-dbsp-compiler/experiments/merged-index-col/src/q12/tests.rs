use std::collections::BTreeMap;
use std::sync::Arc;

use crate::narrow::*;
use crate::{
    build_batch,
    col_views::{ColView, ColViews, ViewSet},
    prefix_custkey_orderkey, CustomerByCustkeyKey, CustomerByCustkeyPayload, Key,
    LineitemByCustkeyOrderkeyLinenumberKey, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyKey, OrdersByCustkeyOrderkeyPayload, Payload, StoredPayload,
};
use dbsp::trace::merged_index::{ReaderDefinition, SealedReader};
use dbsp::typed_batch::SpineSnapshot;
use dbsp::utils::{Tup1, Tup2, Tup5};
use dbsp::{
    dynamic::{DowncastTrait, DynData},
    trace::{
        merged_index::{MergedIndexBatch, Pass, SourceSnapshot},
        BatchReader as DynamicBatchReader, BatchReaderFactories, Cursor, OrdIndexedWSetFactories,
        WithSnapshot,
    },
    typed_batch::{BatchReader, TypedBatch},
    DynZWeight,
};
use dbsp::{DBData, OrdIndexedZSet};
use feldera_sqllib::{Date, SqlString};
use proptest::{prelude::*, test_runner::TestCaseError};

type SourceRow = (Key, Payload, i64);

/// `(day numbers of ship, commit, receipt)`: a line passes σ if `ship < commit < receipt`.
const PASSES: (i32, i32, i32) = (10, 20, 30);
/// Received before it was committed: fails σ.
const FAILS: (i32, i32, i32) = (10, 30, 20);

fn customer(custkey: i64, segment: &str, weight: i64) -> SourceRow {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_mktsegment: segment.into(),
            ..crate::placeholder::customer()
        }),
        weight,
    )
}

fn order(custkey: i64, orderkey: i64, priority: &str, weight: i64) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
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
    (ship, commit, receipt): (i32, i32, i32),
    weight: i64,
) -> SourceRow {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey,
            orderkey,
            linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_shipdate: Date::from_days(ship),
            l_commitdate: Date::from_days(commit),
            l_receiptdate: Date::from_days(receipt),
            l_shipmode: "MAIL".into(),
            ..crate::placeholder::lineitem()
        }),
        weight,
    )
}

fn source(batches: Vec<Vec<SourceRow>>) -> SourceSnapshot {
    let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
        Vec<u8>,
        StoredPayload,
        i64,
    >();
    SourceSnapshot::with_batches(
        &factories,
        batches
            .into_iter()
            .map(|rows| Arc::new(build_batch(rows).unwrap()))
            .collect(),
    )
}

fn run(rows: Vec<SourceRow>) -> Arc<MergedIndexBatch> {
    Arc::new(build_batch(rows).unwrap())
}

/// A state of V12 alone, so that the shared readers hold V12's rows only.
fn checked_state() -> ColViews {
    checked_state_of(ViewSet::NONE.with(ColView::V12, true))
}

fn checked_state_of(views: ViewSet) -> ColViews {
    let state = ColViews::new(views);
    state.enable_contract_check();
    state
}

/// The rows of `batch` with nonzero weights.
fn tuples<K: DBData, V: DBData>(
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

fn snap<K: DBData, V: DBData>(batch: OrdIndexedZSet<K, V>) -> SpineSnapshot<OrdIndexedZSet<K, V>> {
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

fn line_value(linenumber: i32, (ship, commit, receipt): (i32, i32, i32)) -> Q12LineValue {
    Tup5(
        linenumber,
        Date::from_days(ship),
        Date::from_days(commit),
        Date::from_days(receipt),
        SqlString::from("MAIL"),
    )
}

fn priority(text: &str) -> Tup1<SqlString> {
    Tup1(SqlString::from(text))
}

fn requests_of<R: ReaderDefinition>(reader: &SealedReader<R>) -> Vec<Vec<u8>> {
    reader.requests().iter().map(<[u8]>::to_vec).collect()
}

fn nodes(nodes: &[(i64, i64)]) -> Vec<Vec<u8>> {
    nodes
        .iter()
        .map(|&(custkey, orderkey)| prefix_custkey_orderkey(custkey, orderkey))
        .collect()
}

/// A row of `V12` without its customer: `(orderkey, line value, priority)`. The customer is not
/// a column, so a moved order's rows cancel.
type V12Row = (i64, Q12LineValue, Tup1<SqlString>);

/// `ΔV12 = ΔO ⋈ σ(L⁻) + O⁺ ⋈ σ(ΔL)`, evaluated over the collected readers and the driving
/// deltas, as the circuit's join does, with zero sums dropped.
fn delta_v12(state: &ColViews, driving: Q12DrivingDeltas) -> Result<BTreeMap<V12Row, i64>, String> {
    let orders_delta = tuples(&driving.orders);
    // The circuit filters `ΔL` before its join, so `O⁺` is read for the passing lines only.
    let lines_delta: Vec<_> = tuples(&driving.lines)
        .into_iter()
        .filter(|(_, line, _)| q12_passes(line))
        .collect();
    let passing_lines = OrdIndexedZSet::from_tuples(
        (),
        lines_delta
            .iter()
            .map(|(node, line, weight)| Tup2(Tup2(*node, line.clone()), *weight))
            .collect(),
    );
    let orders_after = state.q12_orders_after(&snap(passing_lines))?;
    let lines_before = state.q12_lineitems_before(&snap(driving.orders))?;

    let mut result: BTreeMap<V12Row, i64> = BTreeMap::new();
    // ΔO ⋈ σ(L⁻)
    for (node, order, order_weight) in &orders_delta {
        for (line_node, line, line_weight) in tuples(&lines_before) {
            if &line_node == node && q12_passes(&line) {
                *result.entry((node.1, line, order.clone())).or_default() +=
                    order_weight * line_weight;
            }
        }
    }
    // O⁺ ⋈ σ(ΔL)
    for (node, line, line_weight) in &lines_delta {
        for (order_node, order, order_weight) in tuples(&orders_after) {
            if &order_node == node {
                *result.entry((node.1, line.clone(), order)).or_default() +=
                    order_weight * line_weight;
            }
        }
    }
    result.retain(|_, weight| *weight != 0);
    Ok(result)
}

// ---- A worked transaction ----

/// Old: order (2, 20) is 1-URGENT with a passing line 1 and a failing line 2; order (3, 30) is
/// 2-HIGH with a passing line 1. `Dlt` reprioritizes (2, 20), adds a passing line 3 to it, and
/// adds a failing line 2 to (3, 30).
fn worked_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        order(2, 20, "1-URGENT", 1),
        line(2, 20, 1, PASSES, 1),
        line(2, 20, 2, FAILS, 1),
        order(3, 30, "2-HIGH", 1),
        line(3, 30, 1, PASSES, 1),
    ];
    let dlt = vec![
        order(2, 20, "1-URGENT", -1),
        order(2, 20, "2-HIGH", 1),
        line(2, 20, 3, PASSES, 1),
        line(3, 30, 2, FAILS, 1),
    ];
    (old, dlt)
}

#[test]
fn a_worked_transaction_reads_the_after_orders_and_the_before_lines() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        // `O⁺` requests the node of the passing line 3 of (2, 20), and not the failing line 2
        // of (3, 30). `L⁻` requests the node of `ΔO`.
        assert_eq!(q12_orders_requests(readers), nodes(&[(2, 20)]));
        assert_eq!(q12_lines_requests(readers), nodes(&[(2, 20)]));
        // `O⁺`: `Old`'s URGENT and `Dlt`'s pair, consolidated to HIGH.
        assert_eq!(
            tuples(&q12_orders_partner(readers)),
            vec![(Tup2(2, 20), priority("2-HIGH"), 1)]
        );
        // `L⁻`: both lines of (2, 20) before, the failing one included: the index cannot gate
        // them.
        assert_eq!(
            tuples(&q12_lines_partner(readers)),
            vec![
                (Tup2(2, 20), line_value(1, PASSES), 1),
                (Tup2(2, 20), line_value(2, FAILS), 1),
            ]
        );
    }

    // ΔO is the reprioritization; ΔL holds all three new lines of Dlt, σ unapplied.
    assert_eq!(
        tuples(&collection.q12().orders),
        vec![
            (Tup2(2, 20), priority("1-URGENT"), -1),
            (Tup2(2, 20), priority("2-HIGH"), 1),
        ]
    );
    assert_eq!(
        tuples(&collection.q12().lines),
        vec![
            (Tup2(2, 20), line_value(3, PASSES), 1),
            (Tup2(3, 30), line_value(2, FAILS), 1),
        ]
    );

    // ΔV12: line 1 changes priority (-URGENT, +HIGH), and the new line 3 joins HIGH. The failing
    // lines add nothing.
    let delta = delta_v12(&state, collection.q12()).unwrap();
    assert_eq!(
        delta.into_iter().collect::<Vec<_>>(),
        vec![
            ((20, line_value(1, PASSES), priority("1-URGENT")), -1),
            ((20, line_value(1, PASSES), priority("2-HIGH")), 1),
            ((20, line_value(3, PASSES), priority("2-HIGH")), 1),
        ]
    );
    state.finish().unwrap();
}

#[test]
fn a_line_that_fails_the_predicate_makes_no_request_and_a_mixed_order_requests_once() {
    // Order (2, 20) gets one failing and one passing new line; (3, 30) gets two failing; (4, 40)
    // has a line that changes from failing to passing (`-old`, `+new` of one folded key).
    let state = checked_state();
    state
        .publish(
            source(vec![vec![
                order(2, 20, "A", 1),
                order(3, 30, "B", 1),
                order(4, 40, "C", 1),
                line(4, 40, 1, FAILS, 1),
            ]]),
            run(vec![
                line(2, 20, 1, FAILS, 1),
                line(2, 20, 2, PASSES, 1),
                line(3, 30, 1, FAILS, 1),
                line(3, 30, 2, FAILS, 1),
                line(4, 40, 1, FAILS, -1),
                line(4, 40, 1, PASSES, 1),
            ]),
        )
        .unwrap();
    state.collect(Pass::Seek).unwrap();

    let views = state.views().unwrap();
    let readers = views.collected().unwrap();
    assert_eq!(q12_orders_requests(readers), nodes(&[(2, 20), (4, 40)]));
    let counts = readers.orders_after.counts();
    assert_eq!(counts.requests, 2);
    // The entries whose rows all fail: the two lines of (3, 30) and line 1 of (2, 20).
    assert_eq!(counts.entries_filtered, 3);
    // The orders of the two requested nodes, one value each.
    assert_eq!((counts.keys_kept, counts.values_taken), (2, 2));
    assert_eq!(
        tuples(&q12_orders_partner(readers)),
        vec![
            (Tup2(2, 20), priority("A"), 1),
            (Tup2(4, 40), priority("C"), 1),
        ]
    );
    drop(views);
    state.finish().unwrap();
}

#[test]
fn a_node_that_nothing_requested_is_a_broken_contract() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    // The failing line of (3, 30) is in `ΔL`, but `O⁺` never requested its node: a join that
    // forgot to apply σ to `ΔL` is refused by the check.
    let error = state
        .q12_orders_after(&snap(collection.q12().lines))
        .unwrap_err();
    assert!(error.contains("outside the requests of O⁺"), "{error}");
    state.finish().unwrap();
}

// ---- A moved order, and an order that leaves or arrives ----

#[test]
fn a_moved_order_has_an_empty_delta_when_only_its_customer_changes() {
    // Order 20 moves from customer 2 to customer 3 with its two lines.
    let old = vec![
        order(2, 20, "1-URGENT", 1),
        line(2, 20, 1, PASSES, 1),
        line(2, 20, 2, PASSES, 1),
    ];
    let dlt = vec![
        order(2, 20, "1-URGENT", -1),
        line(2, 20, 1, PASSES, -1),
        line(2, 20, 2, PASSES, -1),
        order(3, 20, "1-URGENT", 1),
        line(3, 20, 1, PASSES, 1),
        line(3, 20, 2, PASSES, 1),
    ];
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    // The reconstructed `ΔL` carries the relocated lines, which native's does not; the join
    // cancels them because `V12` has no customer column.
    assert_eq!(tuples(&collection.q12().lines).len(), 4);
    assert_eq!(
        delta_v12(&state, collection.q12()).unwrap(),
        BTreeMap::new()
    );
    state.finish().unwrap();
}

#[test]
fn a_deleted_order_takes_its_view_rows_and_an_arriving_order_restores_them() {
    // Order 20 is deleted while its lines stay (they are orphans, so `Dlt` removes them under the
    // old customer); then, in another transaction, the order arrives for the orphan lines.
    let old = vec![order(2, 20, "A", 1), line(2, 20, 1, PASSES, 1)];
    let deleted = vec![order(2, 20, "A", -1), line(2, 20, 1, PASSES, -1)];
    let state = checked_state();
    state
        .publish(source(vec![old.clone()]), run(deleted.clone()))
        .unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    assert_eq!(
        delta_v12(&state, collection.q12())
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        vec![((20, line_value(1, PASSES), priority("A")), -1)]
    );
    state.finish().unwrap();

    // The order arrives for orphan lines: `Dlt` inserts both under the new customer, and `Old`
    // holds neither.
    let arriving = vec![order(5, 20, "B", 1), line(5, 20, 1, PASSES, 1)];
    state.publish(source(vec![]), run(arriving)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    assert_eq!(
        delta_v12(&state, collection.q12())
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        vec![((20, line_value(1, PASSES), priority("B")), 1)]
    );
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

fn wanted<K: Ord, V: Ord>(rows: Vec<(K, V, i64)>) -> Vec<(K, V, i64)> {
    let mut sums = BTreeMap::new();
    for (key, value, weight) in rows {
        *sums.entry((key, value)).or_insert(0) += weight;
    }
    sums.into_iter()
        .filter(|(_, weight)| *weight != 0)
        .map(|((key, value), weight)| (key, value, weight))
        .collect()
}

/// The orders of a state, as `(node, priority, weight)`.
fn orders_of(state: &State) -> Vec<(Tup2<i64, i64>, Tup1<SqlString>, i64)> {
    state
        .iter()
        .filter_map(|((key, payload), weight)| match (key, payload) {
            (Key::OrdersByCustkeyOrderkey(k), Payload::OrdersByCustkeyOrderkey(p)) => Some((
                Tup2(k.custkey, k.orderkey),
                Tup1(p.o_orderpriority.clone()),
                *weight,
            )),
            _ => None,
        })
        .collect()
}

/// The lines of a state, as `(node, line value, weight)`.
fn lines_of(state: &State) -> Vec<(Tup2<i64, i64>, Q12LineValue, i64)> {
    state
        .iter()
        .filter_map(|((key, payload), weight)| match (key, payload) {
            (
                Key::LineitemByCustkeyOrderkeyLinenumber(k),
                Payload::LineitemByCustkeyOrderkeyLinenumber(p),
            ) => Some((
                Tup2(k.custkey, k.orderkey),
                Tup5(
                    k.linenumber,
                    p.l_shipdate,
                    p.l_commitdate,
                    p.l_receiptdate,
                    p.l_shipmode.clone(),
                ),
                *weight,
            )),
            _ => None,
        })
        .collect()
}

/// `V12` of an index state by brute force: every order and passing line at one node.
fn v12(state: &State) -> BTreeMap<V12Row, i64> {
    let mut view: BTreeMap<V12Row, i64> = BTreeMap::new();
    for (order_node, order, order_weight) in orders_of(state) {
        for (line_node, line, line_weight) in lines_of(state) {
            if order_node == line_node && q12_passes(&line) {
                *view.entry((order_node.1, line, order.clone())).or_default() +=
                    order_weight * line_weight;
            }
        }
    }
    view.retain(|_, weight| *weight != 0);
    view
}

/// Collects `old_runs` and `dlt_rows` and checks Q12's readers and its delta rule against a brute
/// force over the consolidated states.
fn check_q12(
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
    // that are equal cancel, and leave no entry). `O⁺`: the nodes of lines that have a row
    // passing σ. `L⁻`: the nodes of orders.
    let mut passing_line_nodes = std::collections::BTreeSet::new();
    let mut order_nodes = std::collections::BTreeSet::new();
    for (key, payload) in consolidated(&[&dlt_rows]).keys() {
        match (key, payload) {
            (
                Key::LineitemByCustkeyOrderkeyLinenumber(k),
                Payload::LineitemByCustkeyOrderkeyLinenumber(p),
            ) => {
                let value = Tup5(
                    k.linenumber,
                    p.l_shipdate,
                    p.l_commitdate,
                    p.l_receiptdate,
                    p.l_shipmode.clone(),
                );
                if q12_passes(&value) {
                    passing_line_nodes.insert((k.custkey, k.orderkey));
                }
            }
            (Key::OrdersByCustkeyOrderkey(k), _) => {
                order_nodes.insert((k.custkey, k.orderkey));
            }
            _ => {}
        }
    }
    let passing_line_nodes: Vec<_> = passing_line_nodes.into_iter().collect();
    let order_nodes: Vec<_> = order_nodes.into_iter().collect();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        prop_assert_eq!(q12_orders_requests(readers), nodes(&passing_line_nodes));
        prop_assert_eq!(q12_lines_requests(readers), nodes(&order_nodes));

        let requested_orders: Vec<_> = orders_of(&after)
            .into_iter()
            .filter(|(node, ..)| passing_line_nodes.contains(&(node.0, node.1)))
            .collect();
        prop_assert_eq!(
            tuples(&q12_orders_partner(readers)),
            wanted(requested_orders)
        );
        let requested_lines: Vec<_> = lines_of(&before)
            .into_iter()
            .filter(|(node, ..)| order_nodes.contains(&(node.0, node.1)))
            .collect();
        prop_assert_eq!(tuples(&q12_lines_partner(readers)), wanted(requested_lines));
    }

    // The delta rule: ΔV12 = V12(after) - V12(before).
    let mut expected: BTreeMap<V12Row, i64> = BTreeMap::new();
    for (row, weight) in v12(&after) {
        *expected.entry(row).or_default() += weight;
    }
    for (row, weight) in v12(&before) {
        *expected.entry(row).or_default() -= weight;
    }
    expected.retain(|_, weight| *weight != 0);
    prop_assert_eq!(delta_v12(&state, collection.q12()).unwrap(), expected);

    state.finish().unwrap();
    Ok(())
}

/// A key of a small trie: customers 1 and 2, orders 1 and 2, line numbers 1 and 2.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum SmallKey {
    Order(i64, i64),
    Line(i64, i64, i32),
}

fn small_key() -> impl Strategy<Value = SmallKey> {
    prop_oneof![
        (1_i64..=2, 1_i64..=2).prop_map(|(c, o)| SmallKey::Order(c, o)),
        (1_i64..=2, 1_i64..=2, 1_i32..=2).prop_map(|(c, o, l)| SmallKey::Line(c, o, l)),
    ]
}

/// The row of `key` with one of three payloads (`variant`) and `weight`. An order's priorities
/// are ordered against their packed form; a line's variants are passing, failing, and passing
/// with other dates.
fn small_row(key: &SmallKey, variant: u8, weight: i64) -> SourceRow {
    match *key {
        SmallKey::Order(c, o) => order(c, o, ["AAA", "BB", "C"][usize::from(variant)], weight),
        SmallKey::Line(c, o, l) => line(
            c,
            o,
            l,
            [PASSES, FAILS, (1, 5, 9)][usize::from(variant)],
            weight,
        ),
    }
}

fn old_runs_and_dlt() -> impl Strategy<Value = (Vec<Vec<SourceRow>>, Vec<SourceRow>)> {
    let old =
        proptest::collection::btree_map(small_key(), (0_u8..3, 1_i64..=2, any::<bool>()), 0..10);
    let changes = proptest::collection::btree_map(small_key(), proptest::option::of(0_u8..3), 0..8);
    (old, changes).prop_map(|(old, changes)| {
        let mut runs = vec![Vec::new(), Vec::new()];
        for (key, (variant, weight, second)) in &old {
            runs[usize::from(*second)].push(small_row(key, *variant, *weight));
        }
        let mut dlt = Vec::new();
        for (key, new) in changes {
            if let Some((variant, weight, _)) = old.get(&key) {
                dlt.push(small_row(&key, *variant, -*weight));
            }
            if let Some(variant) = new {
                dlt.push(small_row(&key, variant, 1));
            }
        }
        (runs, dlt)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Q12's readers' requests and partner batches, and `ΔV12` by the delta rule, equal a brute
    /// force over the consolidated `Old` and `Old + Dlt`, whatever the split of `Old` into runs
    /// and the pass.
    #[test]
    fn q12_readers_and_delta_rule_match_a_brute_force(
        (old_runs, dlt_rows) in old_runs_and_dlt(),
        step_pass in any::<bool>(),
    ) {
        check_q12(
            old_runs,
            dlt_rows,
            if step_pass { Pass::Step } else { Pass::Seek },
        )?;
    }
}

// ---- One scan for several views ----

/// The nodes and values a reader ended with: its requests and its partner rows.
type ReaderState<R> = (
    Vec<Vec<u8>>,
    Vec<(
        <R as ReaderDefinition>::Key,
        <R as ReaderDefinition>::Val,
        i64,
    )>,
);

fn reader_state<R: ReaderDefinition>(reader: &SealedReader<R>) -> ReaderState<R> {
    (requests_of(reader), tuples(&reader.partner()))
}

/// The shared scan's readers equal each view's separate collection, and the shared scan decodes
/// each payload of `Old` once for both views.
#[test]
fn the_shared_scans_readers_equal_each_views_separate_collection() {
    // Customer 5's order 5 has lines that both views keep: the chain's `L⁻` (through a `ΔJ` row,
    // the new customer segment) and V12's `L⁻` (through `ΔO`).
    let old = vec![
        customer(5, "BUILDING", 1),
        order(5, 5, "1-URGENT", 1),
        line(5, 5, 1, PASSES, 1),
        line(5, 5, 2, FAILS, 1),
        order(5, 6, "2-HIGH", 1),
    ];
    let dlt = vec![
        customer(5, "BUILDING", -1),
        customer(5, "AUTOMOBILE", 1),
        order(5, 5, "1-URGENT", -1),
        order(5, 5, "3-MEDIUM", 1),
        line(5, 6, 1, PASSES, 1),
    ];
    let collect = |views: ViewSet, pass: Pass| {
        let state = checked_state_of(views);
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        state.collect(pass).unwrap();
        state
    };
    let v3 = ViewSet::NONE.with(ColView::V3, true);
    let v12 = ViewSet::NONE.with(ColView::V12, true);

    for pass in [Pass::Seek, Pass::Step] {
        let together = collect(v3.with(ColView::V12, true), pass);
        let apart_v3 = collect(v3, pass);
        let apart_v12 = collect(v12, pass);
        {
            let views = (
                together.views().unwrap(),
                apart_v3.views().unwrap(),
                apart_v12.views().unwrap(),
            );
            let (shared, chain_alone, v12_alone) = (
                views.0.collected().unwrap(),
                views.1.collected().unwrap(),
                views.2.collected().unwrap(),
            );
            // V12's source asks for what it asks alone, and the reader keeps its rows.
            assert_eq!(
                q12_orders_requests(shared),
                q12_orders_requests(v12_alone),
                "{pass:?}: O+ requests"
            );
            assert_eq!(
                tuples(&q12_orders_partner(shared)),
                tuples(&q12_orders_partner(v12_alone)),
                "{pass:?}: O+ rows"
            );
            assert_eq!(
                q12_lines_requests(shared),
                q12_lines_requests(v12_alone),
                "{pass:?}: L- requests of V12"
            );
            assert_eq!(
                restrict_to_requests(
                    tuples(&q12_lines_partner(shared)),
                    &q12_lines_requests(shared)
                ),
                tuples(&q12_lines_partner(v12_alone)),
                "{pass:?}: L- rows of V12"
            );
            // The chain's readers are the chain's alone, and its source of `L⁻` asks the same.
            assert_eq!(
                reader_state(&shared.chain().customers),
                reader_state(&chain_alone.chain().customers)
            );
            assert_eq!(
                reader_state(&shared.chain().orders),
                reader_state(&chain_alone.chain().orders)
            );
            assert_eq!(
                (
                    shared.chain().joined_requests(),
                    tuples(&shared.chain().joined.partner())
                ),
                (
                    chain_alone.chain().joined_requests(),
                    tuples(&chain_alone.chain().joined.partner())
                )
            );
            let chain_requests = |readers: &crate::col_scan::CollectedReaders| -> Vec<Vec<u8>> {
                readers
                    .lines_before
                    .requests_of(readers.chain().lines_source)
                    .iter()
                    .map(<[u8]>::to_vec)
                    .collect()
            };
            assert_eq!(chain_requests(shared), chain_requests(chain_alone));
            assert_eq!(
                restrict_to_requests(
                    tuples(&shared.lines_before.partner()),
                    &chain_requests(shared)
                ),
                tuples(&chain_alone.lines_before.partner())
            );
        }
        let (together_reads, v3_reads, v12_reads) = (
            together.finish().unwrap(),
            apart_v3.finish().unwrap(),
            apart_v12.finish().unwrap(),
        );

        // The scan reads and decodes each entry of `Old` once for the views that keep it, so it
        // decodes fewer payloads than the two separate scans together.
        let separate = v3_reads.counts.payload_decodes_old + v12_reads.counts.payload_decodes_old;
        assert!(
            together_reads.counts.payload_decodes_old < separate,
            "{pass:?}: {} shared against {} + {} apart",
            together_reads.counts.payload_decodes_old,
            v3_reads.counts.payload_decodes_old,
            v12_reads.counts.payload_decodes_old
        );
        // `Dlt` is captured once, however many views read it.
        assert_eq!(
            together_reads.counts.payload_decodes_dlt,
            v3_reads.counts.payload_decodes_dlt
        );
    }
}
