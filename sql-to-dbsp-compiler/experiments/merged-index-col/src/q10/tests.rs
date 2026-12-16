use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crate::col_views::{ColView, ViewSet};
use crate::narrow::*;
use crate::{
    build_batch, col_views::ColViews, prefix_custkey_orderkey, CustomerByCustkeyKey,
    CustomerByCustkeyPayload, Key, LineitemByCustkeyOrderkeyLinenumberKey,
    LineitemByCustkeyOrderkeyLinenumberPayload, OrdersByCustkeyOrderkeyKey,
    OrdersByCustkeyOrderkeyPayload, Payload, StoredPayload,
};
use dbsp::{
    dynamic::{DowncastTrait, DynData},
    trace::{
        merged_index::{MergedIndexBatch, Pass, ReaderDefinition, SourceSnapshot},
        BatchReader as DynamicBatchReader, BatchReaderFactories, Cursor, OrdIndexedWSetFactories,
        WithSnapshot,
    },
    typed_batch::{BatchReader, TypedBatch},
    DynZWeight,
};
use dbsp::{
    trace::merged_index::SealedReader,
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup4, Tup6, Tup7},
    DBData, OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

type SourceRow = (Key, Payload, i64);

/// The columns of a customer that these tests vary: `(name, nationkey)`.
type CustomerColumns = (&'static str, i64);

fn customer(custkey: i64, (name, nationkey): CustomerColumns, weight: i64) -> SourceRow {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_name: name.into(),
            c_nationkey: nationkey,
            c_address: format!("address {custkey}").into(),
            ..crate::placeholder::customer()
        }),
        weight,
    )
}

fn order(custkey: i64, orderkey: i64, day: i32, weight: i64) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_orderdate: Date::from_days(day),
            ..crate::placeholder::orders()
        }),
        weight,
    )
}

fn line(
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    returnflag: &str,
    price_hundredths: i128,
    weight: i64,
) -> SourceRow {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey,
            orderkey,
            linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_returnflag: returnflag.into(),
            l_extendedprice: SqlDecimal::new(price_hundredths, 2).unwrap(),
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

fn checked_state() -> ColViews {
    checked_state_of(ViewSet::ALL)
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

fn requests_of<R: ReaderDefinition>(reader: &SealedReader<R>) -> Vec<Vec<u8>> {
    reader.requests().iter().map(<[u8]>::to_vec).collect()
}

fn nodes(nodes: &[(i64, i64)]) -> Vec<Vec<u8>> {
    nodes
        .iter()
        .map(|&(custkey, orderkey)| prefix_custkey_orderkey(custkey, orderkey))
        .collect()
}

/// A line's value as `ΔL` and `L⁻` hold it.
fn line_value(linenumber: i32, returnflag: &str, price_hundredths: i128) -> Q10Line {
    Tup4(
        linenumber,
        SqlDecimal::new(price_hundredths, 2).unwrap(),
        SqlDecimal::new(0, 2).unwrap(),
        SqlString::from(returnflag),
    )
}

/// A customer's value as `C⁺` and `ΔC` hold it.
fn customer_value(custkey: i64, (name, nationkey): CustomerColumns) -> Q10Customer {
    Tup6(
        SqlString::from(name),
        SqlString::from(format!("address {custkey}")),
        nationkey,
        SqlString::from(""),
        SqlDecimal::new(0, 2).unwrap(),
        SqlString::from(""),
    )
}

/// A row of `J`: the customer's columns, then the order's date.
fn joined_value(custkey: i64, customer: CustomerColumns, day: i32) -> Q10Joined {
    let c = customer_value(custkey, customer);
    Tup7(c.0, c.1, c.2, c.3, c.4, c.5, Date::from_days(day))
}

/// A row of `W` at a node: the line's and the joined order's values.
type WRow = (Tup2<i64, i64>, Q10Line, Q10Joined);

/// `ΔW = σ(ΔL) ⋈ J⁺ + σ(L⁻) ⋈ ΔJ` with `ΔJ = ΔO ⋈ C⁺ + O⁻ ⋈ ΔC`, evaluated over the collected
/// readers and the driving deltas as the circuit's two joins do, with zero sums dropped. Every
/// partner read goes through the contract check, so a key outside the readers' requests errors.
fn delta_w(state: &ColViews, driving: Q10DrivingDeltas) -> Result<BTreeMap<WRow, i64>, String> {
    // J = O ⋈ C on custkey.
    let customers_after = state.q10_customers_after(&snap(driving.orders.clone()))?;
    let orders_before = state.q10_orders_before(&snap(driving.customers.clone()))?;
    let mut delta_joined: BTreeMap<(Tup2<i64, i64>, Q10Joined), i64> = BTreeMap::new();
    for (custkey, order, order_weight) in tuples(&driving.orders) {
        for (partner_key, customer, customer_weight) in tuples(&customers_after) {
            if partner_key == custkey {
                let row = (
                    Tup2(custkey.0, order.0),
                    Tup7(
                        customer.0.clone(),
                        customer.1.clone(),
                        customer.2,
                        customer.3.clone(),
                        customer.4,
                        customer.5.clone(),
                        order.1,
                    ),
                );
                *delta_joined.entry(row).or_default() += order_weight * customer_weight;
            }
        }
    }
    for (custkey, customer, customer_weight) in tuples(&driving.customers) {
        for (partner_key, order, order_weight) in tuples(&orders_before) {
            if partner_key == custkey {
                let row = (
                    Tup2(custkey.0, order.0),
                    Tup7(
                        customer.0.clone(),
                        customer.1.clone(),
                        customer.2,
                        customer.3.clone(),
                        customer.4,
                        customer.5.clone(),
                        order.1,
                    ),
                );
                *delta_joined.entry(row).or_default() += order_weight * customer_weight;
            }
        }
    }
    delta_joined.retain(|_, weight| *weight != 0);

    // The circuit filters `ΔL` before its join, so `J⁺` is read for the returned lines only.
    let returned_lines: Vec<_> = tuples(&driving.lines)
        .into_iter()
        .filter(|(_, line, _)| q10_passes(line))
        .collect();
    let returned = OrdIndexedZSet::from_tuples(
        (),
        returned_lines
            .iter()
            .map(|(node, line, weight)| Tup2(Tup2(*node, line.clone()), *weight))
            .collect(),
    );
    let joined_after = state.q10_joined_orders_after(&snap(returned))?;
    let delta_joined_batch = OrdIndexedZSet::from_tuples(
        (),
        delta_joined
            .iter()
            .map(|((node, joined), weight)| Tup2(Tup2(*node, joined.clone()), *weight))
            .collect(),
    );
    let lines_before = state.q10_lineitems_before(&snap(delta_joined_batch))?;

    let mut result: BTreeMap<WRow, i64> = BTreeMap::new();
    // σ(ΔL) ⋈ J⁺
    for (node, line, line_weight) in &returned_lines {
        for (joined_node, joined, joined_weight) in tuples(&joined_after) {
            if &joined_node == node {
                *result.entry((*node, line.clone(), joined)).or_default() +=
                    line_weight * joined_weight;
            }
        }
    }
    // σ(L⁻) ⋈ ΔJ
    for ((node, joined), joined_weight) in &delta_joined {
        for (line_node, line, line_weight) in tuples(&lines_before) {
            if &line_node == node && q10_passes(&line) {
                *result.entry((*node, line, joined.clone())).or_default() +=
                    line_weight * joined_weight;
            }
        }
    }
    result.retain(|_, weight| *weight != 0);
    Ok(result)
}

// ---- A worked transaction ----

/// Old: customer 1 (ann, nation 5) has order 10 with a returned line 1 and a line 2 that is not
/// returned; customer 2 (bob, nation 6) has order 20 with a returned line 1. `Dlt` adds a returned
/// line 3 and a line 4 that is not returned to order 10, adds a line 2 that is not returned to
/// order 20, flips line 1 of order 20 from returned to not returned, and renames customer 2.
fn worked_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        customer(1, ("ann", 5), 1),
        order(1, 10, 100, 1),
        line(1, 10, 1, "R", 1000, 1),
        line(1, 10, 2, "N", 2000, 1),
        customer(2, ("bob", 6), 1),
        order(2, 20, 200, 1),
        line(2, 20, 1, "R", 3000, 1),
    ];
    let dlt = vec![
        line(1, 10, 3, "R", 4000, 1),
        line(1, 10, 4, "N", 5000, 1),
        customer(2, ("bob", 6), -1),
        customer(2, ("rob", 6), 1),
        line(2, 20, 1, "R", 3000, -1),
        line(2, 20, 1, "N", 3000, 1),
        line(2, 20, 2, "N", 6000, 1),
    ];
    (old, dlt)
}

#[test]
fn a_worked_transaction_gates_j_plus_by_the_returnflag_and_reads_l_minus_at_delta_j() {
    let (old, dlt) = worked_old_and_dlt();
    // V10 alone, so that the gate on `J⁺` is σ.
    let state = checked_state_of(ViewSet::NONE.with(ColView::V10, true));
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();

    {
        let views = state.views().unwrap();
        let readers = views.collected().unwrap();
        // `J⁺` requests the nodes of the returned lines of `ΔL`: line 3 of (1, 10), and line 1 of
        // (2, 20), whose old row was returned. The entries that are not returned (line 4 of
        // (1, 10) and line 2 of (2, 20)) make no request, and are counted as filtered.
        assert_eq!(
            readers.chain().joined_requests(),
            nodes(&[(1, 10), (2, 20)])
        );
        let counts = readers.chain().joined.counts();
        assert_eq!(counts.requests, 2);
        assert_eq!(counts.entries_filtered, 2);
        // `ΔC` is customer 2's rename, so `O⁻` reads customer 2's orders, and `ΔJ` is at (2, 20),
        // so `L⁻` reads its lines. No `ΔO` exists, so `C⁺` requests nothing.
        assert!(requests_of(&readers.chain().customers).is_empty());
        assert_eq!(
            requests_of(&readers.chain().orders),
            vec![crate::prefix_custkey(2)]
        );
        assert_eq!(chain_lines_requests(readers), nodes(&[(2, 20)]));
        assert_eq!(
            tuples(&narrow_snapshot(
                &readers.chain().orders.partner(),
                |key, value| (*key, Tup2(value.0, value.1))
            )),
            vec![(Tup1(2), Tup2(20, Date::from_days(200)), 1)]
        );
        // `L⁻` keeps every line of the requested order before the transaction, σ unapplied.
        assert_eq!(
            tuples(&narrow_snapshot(
                &readers.lines_before.partner(),
                |key, value| (*key, q10_line(value))
            )),
            vec![(Tup2(2, 20), line_value(1, "R", 3000), 1)]
        );
        // `J⁺`: the joined order after the transaction, built during the scan: customer 1's
        // unchanged row, and customer 2 renamed.
        assert_eq!(
            tuples(&narrow_snapshot(
                &readers.chain().joined.partner(),
                |key, value| (*key, q10_joined(value))
            )),
            vec![
                (Tup2(1, 10), joined_value(1, ("ann", 5), 100), 1),
                (Tup2(2, 20), joined_value(2, ("rob", 6), 200), 1),
            ]
        );
    }

    // ΔW: line 3 joins ann's order; line 1 of order 20 is replaced by its renamed version
    // `(rob)`, and, no longer returned, drops out; the lines that are not returned add nothing.
    let delta = delta_w(&state, collection.q10()).unwrap();
    assert_eq!(
        delta.into_iter().collect::<Vec<_>>(),
        vec![
            (
                (
                    Tup2(1, 10),
                    line_value(3, "R", 4000),
                    joined_value(1, ("ann", 5), 100)
                ),
                1
            ),
            (
                (
                    Tup2(2, 20),
                    line_value(1, "R", 3000),
                    joined_value(2, ("bob", 6), 200)
                ),
                -1
            ),
        ]
    );
    state.finish().unwrap();
}

#[test]
fn a_node_that_nothing_requested_is_a_broken_contract() {
    let (old, dlt) = worked_old_and_dlt();
    let state = checked_state();
    state.publish(source(vec![old]), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    // `J⁺` was not asked for order (1, 11).
    let unrequested = OrdIndexedZSet::from_tuples(
        (),
        vec![Tup2(Tup2(Tup2(1, 11), line_value(1, "R", 100)), 1)],
    );
    let error = state
        .q10_joined_orders_after(&snap(unrequested))
        .unwrap_err();
    assert!(error.contains("J⁺"), "{error}");
    state.finish().unwrap();
}

/// The worked transaction of the gate tests. Old: orders (1, 10) and (2, 20). Dlt: a returned line
/// at the first and a line that is not returned at the second.
fn gate_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        customer(1, ("ann", 5), 1),
        order(1, 10, 100, 1),
        customer(2, ("bob", 6), 1),
        order(2, 20, 200, 1),
    ];
    let dlt = vec![line(1, 10, 1, "R", 1000, 1), line(2, 20, 1, "N", 1000, 1)];
    (old, dlt)
}

/// The view set of every subset of the chain's three consumers, with V12 built as well, since a
/// transaction maintains at least one view.
fn chain_consumer_subsets() -> impl Iterator<Item = (bool, bool, bool, ViewSet)> {
    (0..8u8).map(|mask| {
        let (v3, v10, v5) = (mask & 1 != 0, mask & 2 != 0, mask & 4 != 0);
        let views = ViewSet::NONE
            .with(ColView::V12, true)
            .with(ColView::V3, v3)
            .with(ColView::V10, v10)
            .with(ColView::V5, v5);
        (v3, v10, v5, views)
    })
}

/// The gate on `J⁺` is the OR of the built consumers' predicates, under every subset of the chain's
/// three consumers: V3 and V5 ask for every line's order, V10 only for the returned lines'. V10
/// alone is gated by σ; with V3 or V5 built there is no gate, whether V10 is built or not.
#[test]
fn the_gate_on_j_plus_is_the_or_of_the_built_consumers_under_each_view_set() {
    let (old, dlt) = gate_old_and_dlt();
    for (v3, v10, v5, views) in chain_consumer_subsets() {
        let label = format!("V3: {v3}, V10: {v10}, V5: {v5}");
        let state = checked_state_of(views);
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        state.collect(Pass::Seek).unwrap();
        let requested = {
            let collected = state.views().unwrap();
            // A view set with no chain consumer does not scan the chain: its readers are empty.
            collected
                .collected()
                .unwrap()
                .chain_readers()
                .map_or_else(Vec::new, |chain| chain.joined_requests())
        };
        let expected = if v3 || v5 {
            nodes(&[(1, 10), (2, 20)])
        } else if v10 {
            nodes(&[(1, 10)])
        } else {
            nodes(&[])
        };
        assert_eq!(requested, expected, "{label}");
        // The circuit's gate on the lines is the same OR: none while V3 or V5 is built.
        let gate = crate::q3::line_gate(views);
        assert_eq!(gate.is_some(), v10 && !v3 && !v5, "{label}");
        if let Some(gate) = gate {
            assert!(gate(&crate::narrow::q10_line_to_row("R")));
            assert!(!gate(&crate::narrow::q10_line_to_row("N")));
        }
        // The chain's sources and the circuit's gate come from one list of built consumers: a
        // chain built for the set gates as the circuit does, and no chain is built without a
        // consumer.
        assert_eq!(crate::q3::ChainQuery::serves(views), v3 || v10 || v5);
        if v3 || v10 || v5 {
            let mut shared = crate::col_scan::SharedReaders::new().unwrap();
            let chain = crate::q3::ChainQuery::new(views, &mut shared).unwrap();
            assert_eq!(chain.line_gate().is_some(), gate.is_some(), "{label}");
            for flag in ["R", "N"] {
                let line = crate::narrow::q10_line_to_row(flag);
                assert_eq!(
                    chain.line_gate().is_none_or(|chain_gate| chain_gate(&line)),
                    gate.is_none_or(|gate| gate(&line)),
                    "{label}, flag {flag}"
                );
            }
        }
        state.finish().unwrap();
    }
}

/// V3 and V5 ask for every line's order alike, so they share one source on `J⁺`, labelled by the
/// built ones (user decision of 2026-12-16); V10's gated source stays apart. The chain's other
/// readers are one consumer, labelled by every built view of the chain.
#[test]
fn j_plus_holds_one_every_line_source_for_v3_and_v5_labelled_by_the_built_ones() {
    use crate::col_views::NamedReaderCounts;
    let (old, dlt) = gate_old_and_dlt();
    for (v3, v10, v5, views) in chain_consumer_subsets().filter(|(v3, v10, v5, _)| v3 | v10 | v5) {
        let label = format!("V3: {v3}, V10: {v10}, V5: {v5}");
        let state = checked_state_of(views);
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        state.collect(Pass::Seek).unwrap();
        let counts = state.reader_counts().unwrap();
        state.finish().unwrap();
        let find = |reader: &str| -> &NamedReaderCounts {
            counts.iter().find(|row| row.reader == reader).unwrap()
        };
        let joined = find("J+");
        let every_line_label = match (v3, v5) {
            (true, true) => Some("V3+V5"),
            (true, false) => Some("V3"),
            (false, true) => Some("V5"),
            (false, false) => None,
        };
        let expected_labels: BTreeSet<&str> = every_line_label
            .into_iter()
            .chain(v10.then_some("V10"))
            .collect();
        let labels: Vec<&str> = joined
            .requests_by_view
            .iter()
            .map(|(label, _)| *label)
            .collect();
        // One entry for each source, in the order of its first consumer.
        assert_eq!(labels.len(), expected_labels.len(), "{label}: {labels:?}");
        assert_eq!(
            labels.iter().copied().collect::<BTreeSet<_>>(),
            expected_labels,
            "{label}"
        );
        // The every-line source asked for both orders, the returned-lines' source for one.
        for (source_label, requests) in &joined.requests_by_view {
            let expected = if *source_label == "V10" { 1 } else { 2 };
            assert_eq!(*requests, expected, "{label}: {source_label}");
        }
        let chain_label = match (v3, v10, v5) {
            (true, true, true) => "V3+V10+V5",
            (true, true, false) => "V3+V10",
            (true, false, true) => "V3+V5",
            (false, true, true) => "V10+V5",
            (true, false, false) => "V3",
            (false, true, false) => "V10",
            (false, false, true) => "V5",
            (false, false, false) => unreachable!(),
        };
        for reader in ["C+", "O-", "J+"] {
            assert_eq!(find(reader).consumers, chain_label, "{label}: {reader}");
        }
    }
}

/// V5 alone asks for every line's order: the order of a line that V10's σ would drop is requested.
#[test]
fn v5_alone_requests_every_lines_order() {
    let (old, dlt) = gate_old_and_dlt();
    let state = checked_state_of(ViewSet::NONE.with(ColView::V5, true));
    state.publish(source(vec![old]), run(dlt)).unwrap();
    state.collect(Pass::Seek).unwrap();
    let requested = {
        let collected = state.views().unwrap();
        collected
            .collected()
            .unwrap()
            .chain_readers()
            .expect("V5 builds the chain")
            .joined_requests()
    };
    assert_eq!(requested, nodes(&[(1, 10), (2, 20)]));
    assert!(crate::q3::line_gate(ViewSet::NONE.with(ColView::V5, true)).is_none());
    state.finish().unwrap();
}

#[test]
fn a_view_set_without_v10_reads_nothing_for_it() {
    use crate::col_views::{ColView, ViewSet};
    let (old, dlt) = worked_old_and_dlt();
    let state = ColViews::new(ViewSet::NONE.with(ColView::V3, true));
    state.publish(source(vec![old]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    // The deltas are shared: `V3` reads customers and lines too, so they are not empty.
    assert_eq!(collection.driving.customers.inner().key_count(), 1);
    assert!(state
        .reader_counts()
        .unwrap()
        .iter()
        .all(|row| row.consumers == "V3"
            && row.requests_by_view.iter().all(|(label, _)| *label == "V3")));
    state.finish().unwrap();
}

// ---- Against a brute force ----

/// A small deterministic generator, so that a failing seed reproduces.
struct Generator(u64);

impl Generator {
    /// A number below `bound`.
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % bound
    }
}

/// The index state of the three tables: customers, orders at their customers (whether or not that
/// customer exists), and lines at their order's customer.
#[derive(Clone, Default)]
struct IndexState {
    customers: BTreeMap<i64, CustomerColumns>,
    /// `(custkey, orderkey)` to `o_orderdate` as a day number.
    orders: BTreeMap<(i64, i64), i32>,
    /// `(custkey, orderkey, linenumber)` to `(l_returnflag, l_extendedprice)`.
    lines: BTreeMap<(i64, i64, i32), (&'static str, i128)>,
}

impl IndexState {
    fn random(generator: &mut Generator) -> Self {
        const NAMES: [&str; 2] = ["ann", "bob"];
        const FLAGS: [&str; 3] = ["R", "N", "A"];
        let mut state = Self::default();
        for custkey in 1..=3 {
            if generator.below(4) != 0 {
                state.customers.insert(
                    custkey,
                    (
                        NAMES[generator.below(2) as usize],
                        generator.below(3) as i64,
                    ),
                );
            }
            for orderkey in 1..=3 {
                // An order key belongs to one customer in a state, as in a base table.
                let orderkey = custkey * 10 + orderkey;
                if generator.below(3) == 0 {
                    continue;
                }
                state
                    .orders
                    .insert((custkey, orderkey), 100 + generator.below(2) as i32);
                for linenumber in 1..=3 {
                    if generator.below(2) == 0 {
                        state.lines.insert(
                            (custkey, orderkey, linenumber),
                            (
                                FLAGS[generator.below(3) as usize],
                                1000 + 1000 * generator.below(2) as i128,
                            ),
                        );
                    }
                }
            }
        }
        state
    }

    fn rows(&self, weight: i64) -> Vec<SourceRow> {
        let customers = self
            .customers
            .iter()
            .map(|(custkey, columns)| customer(*custkey, *columns, weight));
        let orders = self
            .orders
            .iter()
            .map(|((custkey, orderkey), day)| order(*custkey, *orderkey, *day, weight));
        let lines = self
            .lines
            .iter()
            .map(|((custkey, orderkey, linenumber), (flag, price))| {
                line(*custkey, *orderkey, *linenumber, flag, *price, weight)
            });
        customers.chain(orders).chain(lines).collect()
    }

    /// `Dlt`: the entries that differ, each as `-old`, `+new`.
    fn delta_to(&self, new: &Self) -> Vec<SourceRow> {
        let mut dlt = Vec::new();
        for custkey in 1..=3 {
            let (old, new) = (self.customers.get(&custkey), new.customers.get(&custkey));
            if old != new {
                dlt.extend(old.map(|columns| customer(custkey, *columns, -1)));
                dlt.extend(new.map(|columns| customer(custkey, *columns, 1)));
            }
        }
        let order_keys: BTreeSet<_> = self.orders.keys().chain(new.orders.keys()).collect();
        for key in order_keys {
            let (old, new) = (self.orders.get(key), new.orders.get(key));
            if old != new {
                dlt.extend(old.map(|day| order(key.0, key.1, *day, -1)));
                dlt.extend(new.map(|day| order(key.0, key.1, *day, 1)));
            }
        }
        let line_keys: BTreeSet<_> = self.lines.keys().chain(new.lines.keys()).collect();
        for key in line_keys {
            let (old, new) = (self.lines.get(key), new.lines.get(key));
            if old != new {
                dlt.extend(old.map(|(flag, price)| line(key.0, key.1, key.2, flag, *price, -1)));
                dlt.extend(new.map(|(flag, price)| line(key.0, key.1, key.2, flag, *price, 1)));
            }
        }
        dlt
    }

    /// `W = σ(L) ⋈ (O ⋈ C)`: a returned line, at its order, whose customer exists.
    fn w(&self) -> BTreeMap<WRow, i64> {
        let mut result = BTreeMap::new();
        for ((custkey, orderkey, linenumber), (flag, price)) in &self.lines {
            let (Some(columns), Some(day)) = (
                self.customers.get(custkey),
                self.orders.get(&(*custkey, *orderkey)),
            ) else {
                continue;
            };
            let value = line_value(*linenumber, flag, *price);
            if q10_passes(&value) {
                *result
                    .entry((
                        Tup2(*custkey, *orderkey),
                        value,
                        joined_value(*custkey, *columns, *day),
                    ))
                    .or_default() += 1;
            }
        }
        result
    }
}

/// `W(after) - W(before)`.
fn expected_delta_w(old: &IndexState, new: &IndexState) -> BTreeMap<WRow, i64> {
    let mut delta = BTreeMap::new();
    for (row, weight) in old.w() {
        *delta.entry(row).or_default() -= weight;
    }
    for (row, weight) in new.w() {
        *delta.entry(row).or_default() += weight;
    }
    delta.retain(|_, weight| *weight != 0);
    delta
}

/// For random pairs of index states, the pipeline's `ΔW` computed from the readers and the driving
/// deltas equals the difference of the two states' `W`, with both passes of the scan and with the
/// contract check on: every key the joins read is one that a reader requested.
#[test]
fn the_pipeline_delta_matches_a_brute_force_over_random_states() {
    let mut nonempty = 0;
    for seed in 0..200 {
        let mut generator = Generator(seed);
        let (old, new) = (
            IndexState::random(&mut generator),
            IndexState::random(&mut generator),
        );
        let expected = expected_delta_w(&old, &new);
        nonempty += usize::from(!expected.is_empty());
        for pass in [Pass::Seek, Pass::Step] {
            let state = checked_state();
            state
                .publish(source(vec![old.rows(1)]), run(old.delta_to(&new)))
                .unwrap();
            let collection = state.collect(pass).unwrap();
            let actual = delta_w(&state, collection.q10())
                .unwrap_or_else(|error| panic!("seed {seed}, {pass:?}: {error}"));
            assert_eq!(actual, expected, "seed {seed}, {pass:?}");
            state.finish().unwrap();
        }
    }
    assert!(nonempty > 50, "the random states rarely change W");
}

/// V5's narrow columns out of the shared deltas: the customer's nation, the order's date, and the
/// line's price, discount, and supplier.
#[test]
fn v5s_narrow_driving_deltas_hold_its_columns() {
    let supplied_line = (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey: 1,
            orderkey: 10,
            linenumber: 3,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_suppkey: 7,
            l_extendedprice: SqlDecimal::new(1000, 2).unwrap(),
            l_discount: SqlDecimal::new(5, 2).unwrap(),
            ..crate::placeholder::lineitem()
        }),
        1,
    );
    let dlt = vec![
        customer(1, ("ann", 5), 1),
        order(1, 10, 100, 1),
        supplied_line,
    ];
    let state = checked_state_of(ViewSet::NONE.with(ColView::V5, true));
    state.publish(source(vec![vec![]]), run(dlt)).unwrap();
    let collection = state.collect(Pass::Seek).unwrap();
    let narrow = collection.q5();
    assert_eq!(
        rows(&narrow.customers),
        vec![(Tup1(1), Tup1(5), 1)],
        "ΔC holds c_nationkey"
    );
    assert_eq!(
        rows(&narrow.orders),
        vec![(Tup1(1), Tup2(10, Date::from_days(100)), 1)],
        "ΔO holds the order and its date"
    );
    assert_eq!(
        rows(&narrow.lines),
        vec![(
            Tup2(1, 10),
            Tup4(
                3,
                SqlDecimal::new(1000, 2).unwrap(),
                SqlDecimal::new(5, 2).unwrap(),
                7
            ),
            1
        )],
        "ΔL holds the price, the discount, and the supplier"
    );
    state.finish().unwrap();
}
