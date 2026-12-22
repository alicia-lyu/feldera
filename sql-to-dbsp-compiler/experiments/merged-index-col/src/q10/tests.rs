use std::collections::{BTreeMap, BTreeSet};

use crate::col_views::{ColView, ViewSet};
use crate::narrow::*;
use crate::test_support::{run, snap, source, tuples, SourceRow};
use crate::{
    col_views::ColViews, prefix_custkey_orderkey, CustomerByCustkeyKey, CustomerByCustkeyPayload,
    Key, LineitemByCustkeyOrderkeyLinenumberKey, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyKey, OrdersByCustkeyOrderkeyPayload, Payload,
};
use dbsp::{
    trace::{merged_index::Pass, BatchReader as DynamicBatchReader},
    typed_batch::BatchReader,
};
use dbsp::{
    utils::{Tup1, Tup2, Tup4, Tup6, Tup7},
    OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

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
    shipped_line(
        custkey,
        orderkey,
        linenumber,
        returnflag,
        0,
        price_hundredths,
        weight,
    )
}

/// A line with a ship date, given in days since the Unix epoch (`line`'s is day 0, outside Q7's
/// range).
fn shipped_line(
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    returnflag: &str,
    shipdate_days: i32,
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
            l_shipdate: Date::from_days(shipdate_days),
            l_extendedprice: SqlDecimal::new(price_hundredths, 2).unwrap(),
            ..crate::placeholder::lineitem()
        }),
        weight,
    )
}

fn checked_state() -> ColViews {
    checked_state_of(ViewSet::ALL)
}

fn checked_state_of(views: ViewSet) -> ColViews {
    let state = ColViews::new(views);
    state.enable_contract_check();
    state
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
        assert!(crate::narrow_readers::chain_customers_requests(readers).is_empty());
        assert_eq!(
            crate::narrow_readers::chain_orders_requests(readers),
            vec![crate::prefix_custkey(2)]
        );
        assert_eq!(chain_lines_requests(readers), nodes(&[(2, 20)]));
        assert_eq!(
            tuples(&narrow_snapshot(
                &readers.orders_before.partner(),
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

/// The worked transaction of the gate tests. Old: orders (1, 10), (2, 20) and (3, 30). Dlt: a
/// returned line shipped outside 1995 and 1996 at the first, a line that is not returned but
/// shipped in 1995 at the second, and a line that is neither at the third. V10's σ keeps the
/// first, V7's the second.
fn gate_old_and_dlt() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        customer(1, ("ann", 5), 1),
        order(1, 10, 100, 1),
        customer(2, ("bob", 6), 1),
        order(2, 20, 200, 1),
        customer(3, ("cy", 7), 1),
        order(3, 30, 300, 1),
    ];
    let dlt = vec![
        shipped_line(1, 10, 1, "R", 0, 1000, 1),
        shipped_line(2, 20, 1, "N", crate::q7::FIRST_DAY + 30, 1000, 1),
        shipped_line(3, 30, 1, "N", crate::q7::LAST_DAY + 1, 1000, 1),
    ];
    (old, dlt)
}

/// The views of the chain that gate their requests apart from the ones that ask for every line's
/// order: V10 and V7 carry σ on a line, and V3, V5, V18 and V8 have none.
const EVERY_LINE_VIEWS: [ColView; 4] = [ColView::V3, ColView::V5, ColView::V18, ColView::V8];

/// Every subset of the chain's consumers that carry a σ (V10, V7) with every subset of two of the
/// every-line views (V3 and V5), with V12 built as well, since a transaction maintains at least
/// one view. V18 and V8 ask like V3 and V5 and have their own test below.
fn chain_consumer_subsets() -> impl Iterator<Item = (ViewSet, String)> {
    (0..16u8).map(|mask| {
        let built = [ColView::V3, ColView::V10, ColView::V5, ColView::V7]
            .into_iter()
            .enumerate()
            .filter(|(position, _)| mask >> position & 1 == 1)
            .map(|(_, view)| view);
        let mut views = ViewSet::NONE.with(ColView::V12, true);
        let mut label = Vec::new();
        for view in built {
            views = views.with(view, true);
            label.push(view.name());
        }
        (views, format!("built: {}", label.join("+")))
    })
}

/// The gate on `J⁺` is the OR of the built consumers' predicates, under every subset of the chain's
/// consumers: V3 and V5 ask for every line's order, V10 only for the returned lines' and V7 only
/// for the lines shipped in 1995 and 1996. A gate holds the predicates of the σ consumers alone;
/// with V3 or V5 built there is none, whether V10 and V7 are built or not.
#[test]
fn the_gate_on_j_plus_is_the_or_of_the_built_consumers_under_each_view_set() {
    let (old, dlt) = gate_old_and_dlt();
    for (views, label) in chain_consumer_subsets() {
        let every_line = views.contains(ColView::V3) || views.contains(ColView::V5);
        let (v10, v7) = (views.contains(ColView::V10), views.contains(ColView::V7));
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
        let expected = if every_line {
            nodes(&[(1, 10), (2, 20), (3, 30)])
        } else {
            let mut asked = Vec::new();
            if v10 {
                asked.push((1, 10));
            }
            if v7 {
                asked.push((2, 20));
            }
            nodes(&asked)
        };
        assert_eq!(requested, expected, "{label}");
        // The circuit's gate on the lines is the same OR: none while an every-line view is built.
        let gate = crate::q3::line_gate(views);
        assert_eq!(gate.is_some(), (v10 || v7) && !every_line, "{label}");
        // The gate passes what the requests are: a line passes if a built σ accepts it.
        let probes = [
            (crate::narrow::gate_line("R", 0), v10),
            (crate::narrow::gate_line("N", crate::q7::FIRST_DAY), v7),
            (crate::narrow::gate_line("N", crate::q7::LAST_DAY), v7),
            (
                crate::narrow::gate_line("N", crate::q7::LAST_DAY + 1),
                false,
            ),
            (
                crate::narrow::gate_line("R", crate::q7::FIRST_DAY),
                v10 || v7,
            ),
        ];
        if let Some(gate) = &gate {
            for (line, expected) in &probes {
                assert_eq!(gate.passes(line), *expected, "{label}");
            }
        }
        // The chain's sources and the circuit's gate come from one list of built consumers: a
        // chain built for the set gates as the circuit does, and no chain is built without a
        // consumer.
        let chain_built = views.contains(ColView::V3) || v10 || views.contains(ColView::V5) || v7;
        assert_eq!(crate::q3::ChainQuery::serves(views), chain_built, "{label}");
        if chain_built {
            let mut shared = crate::col_scan::SharedReaders::new().unwrap();
            let chain = crate::q3::ChainQuery::new(views, &mut shared).unwrap();
            assert_eq!(chain.line_gate().is_some(), gate.is_some(), "{label}");
            for (line, _) in &probes {
                assert_eq!(
                    chain
                        .line_gate()
                        .as_ref()
                        .is_none_or(|chain_gate| chain_gate.passes(line)),
                    gate.as_ref().is_none_or(|gate| gate.passes(line)),
                    "{label}"
                );
            }
        }
        state.finish().unwrap();
    }
}

/// V3, V5, V18 and V8 ask for every line's order alike, so they share one source on `J⁺`,
/// labelled by the built ones (user decision of 2026-12-16); the gated sources of V10 and V7 stay
/// apart, one for each predicate. The chain's other readers are one consumer, labelled by every
/// built view of the chain.
#[test]
fn j_plus_holds_one_every_line_source_labelled_by_the_built_ones() {
    use crate::col_views::NamedReaderCounts;
    let (old, dlt) = gate_old_and_dlt();
    for (views, label) in chain_consumer_subsets().filter(|(views, _)| {
        [ColView::V3, ColView::V10, ColView::V5, ColView::V7]
            .into_iter()
            .any(|view| views.contains(view))
    }) {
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
        let named = |among: &[ColView]| -> String {
            ColView::ALL
                .into_iter()
                .filter(|view| views.contains(*view) && among.contains(view))
                .map(|view| view.name())
                .collect::<Vec<_>>()
                .join("+")
        };
        let every_line_label = named(&EVERY_LINE_VIEWS);
        let expected_labels: BTreeSet<String> = [
            every_line_label,
            named(&[ColView::V10]),
            named(&[ColView::V7]),
        ]
        .into_iter()
        .filter(|label| !label.is_empty())
        .collect();
        let labels: Vec<&str> = joined.sources.iter().map(|(label, _)| *label).collect();
        // One entry for each source, in the order of its first consumer.
        assert_eq!(labels.len(), expected_labels.len(), "{label}: {labels:?}");
        assert_eq!(
            labels
                .iter()
                .map(|label| label.to_string())
                .collect::<BTreeSet<_>>(),
            expected_labels,
            "{label}"
        );
        // The every-line source asked for the three orders and filtered nothing; each gated
        // source asked for one order and filtered the two other lines, whichever other views are
        // built.
        for (source_label, counts) in &joined.sources {
            let (requests, filtered) = if matches!(*source_label, "V10" | "V7") {
                (1, 2)
            } else {
                (3, 0)
            };
            assert_eq!(counts.requests, requests, "{label}: {source_label}");
            assert_eq!(counts.entries_filtered, filtered, "{label}: {source_label}");
        }
        let chain_label = named(&[
            ColView::V3,
            ColView::V10,
            ColView::V5,
            ColView::V18,
            ColView::V7,
            ColView::V8,
        ]);
        for reader in ["C+", "O-", "J+"] {
            assert_eq!(find(reader).consumers, chain_label, "{label}: {reader}");
        }
    }
}

/// V3, V5, V18 and V8 each ask for every line's order alone: the order of a line that V10's σ and
/// V7's would drop is requested, and the circuit has no gate.
#[test]
fn an_every_line_view_alone_requests_every_lines_order() {
    let (old, dlt) = gate_old_and_dlt();
    for view in EVERY_LINE_VIEWS {
        let views = ViewSet::NONE.with(view, true);
        let state = checked_state_of(views);
        state
            .publish(source(vec![old.clone()]), run(dlt.clone()))
            .unwrap();
        state.collect(Pass::Seek).unwrap();
        let requested = {
            let collected = state.views().unwrap();
            collected
                .collected()
                .unwrap()
                .chain_readers()
                .unwrap_or_else(|| panic!("{} builds the chain", view.name()))
                .joined_requests()
        };
        assert_eq!(
            requested,
            nodes(&[(1, 10), (2, 20), (3, 30)]),
            "{}",
            view.name()
        );
        assert!(crate::q3::line_gate(views).is_none(), "{}", view.name());
        state.finish().unwrap();
    }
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
        .all(|row| row.consumers == "V3" && row.sources.iter().all(|(label, _)| *label == "V3")));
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

/// The lines that `W_s`, the stored `W` above the boundary, keeps: all of the chain's `ΔW` when
/// only stored views (V5, V7, V8) consume the chain, and otherwise the OR of the stored views'
/// own predicates, so a line that only V10 asked for is not stored.
#[test]
fn the_stored_w_holds_the_lines_of_the_stored_views_only() {
    use crate::col_views::{ColView, ViewSet};
    let built = |views: &[ColView]| {
        views
            .iter()
            .fold(ViewSet::NONE, |set, view| set.with(*view, true))
    };
    let returned_in_range = gate_line("R", 9500);
    let returned_out_of_range = gate_line("R", 30);
    let kept_in_range = gate_line("N", 9500);

    // Only stored views: the chain's lines are exactly W_s's.
    for views in [
        built(&[ColView::V7]),
        built(&[ColView::V5, ColView::V7]),
        built(&[ColView::V8, ColView::V7]),
    ] {
        assert!(crate::q3::stored_w_gate(views).is_none());
    }
    // V10 widens the chain: V7 stores the lines shipped in 1995 and 1996, whatever their flag.
    let gate = crate::q3::stored_w_gate(built(&[ColView::V10, ColView::V7]))
        .expect("V7 stores a subset of what V10 and V7 request together");
    assert!(gate.passes(&returned_in_range));
    assert!(gate.passes(&kept_in_range));
    assert!(!gate.passes(&returned_out_of_range));
    // V3 asks for every line but is not stored; V5 stores every line.
    let gate = crate::q3::stored_w_gate(built(&[ColView::V3, ColView::V7]))
        .expect("V3 widens the chain, V7 stores less");
    assert!(!gate.passes(&returned_out_of_range));
    assert!(crate::q3::stored_w_gate(built(&[ColView::V3, ColView::V5])).is_none());
    // No stored view at all: nothing stores, and the gate says nothing.
    assert!(crate::q3::stored_w_gate(built(&[ColView::V10])).is_none());
}
