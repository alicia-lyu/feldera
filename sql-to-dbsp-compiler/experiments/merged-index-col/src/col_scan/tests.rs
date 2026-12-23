//! The shared readers against the separate readers they replaced.
//!
//! Before view sharing, V12, V4 and the chain each had a reader of their own: V12's and V4's `O⁺`,
//! V12's and the chain's `L⁻`. This module keeps those definitions as the oracle. Each shared
//! reader must keep exactly the union of the rows that the separate readers kept, and each
//! source must request what its view's reader requested. The oracle runs as the one query of a
//! scan of its own over the same transaction, with the chain's `L⁻` fed the requests of the
//! shared scan's chain source (the hook's `ΔJ`, which is not a stream).

use std::collections::BTreeSet;

use dbsp::{
    dynamic::DynData,
    trace::{
        merged_index::{
            DeltaReader, DrivingDelta, JoinPartner, PartnerState, Pass, Position, Reader,
            ReaderDefinition, StoredReader,
        },
        BatchReaderFactories, OrdIndexedWSetFactories,
    },
    utils::{Tup1, Tup2, Tup4, Tup5},
    DynZWeight,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use super::*;
use crate::test_support::{requests_of, run, tuples};
use crate::{
    col_chain::unfold_order_by_custkey,
    col_transaction::{ColQuery, ColTransaction},
    col_views::SourceSnapshot,
    narrow::{
        q12_lines_requests, q12_orders_requests, q4_orders_requests, restrict_to_requests, rows,
        Q12LineValue, Q4LineValue,
    },
    narrow_readers::chain_orders_requests,
    prefix_custkey,
    q3::{ChainColumnsCol, ChainOrderRow},
    CustomerByCustkeyKey, CustomerByCustkeyPayload, LineitemByCustkeyOrderkeyLinenumberKey,
    LineitemByCustkeyOrderkeyLinenumberPayload, OrdersByCustkeyOrderkeyKey,
    OrdersByCustkeyOrderkeyPayload, StoredPayload,
};

// ---- The oracle: the readers that the shared ones replace ----

const ORDERS: u8 = INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY;
const LINES: u8 = INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER;

fn unfold_priority(key: &Key, payload: &Payload) -> Result<(OrderNode, Tup1<SqlString>), String> {
    match (key, payload) {
        (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
            Tup2(key.custkey, key.orderkey),
            Tup1(payload.o_orderpriority.clone()),
        )),
        other => Err(format!("expected an Orders entry, found {other:?}")),
    }
}

fn unfold_dated_priority(
    key: &Key,
    payload: &Payload,
) -> Result<(OrderNode, Tup2<Date, SqlString>), String> {
    match (key, payload) {
        (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
            Tup2(key.custkey, key.orderkey),
            Tup2(payload.o_orderdate, payload.o_orderpriority.clone()),
        )),
        other => Err(format!("expected an Orders entry, found {other:?}")),
    }
}

/// The line as Q12's reader held it.
fn unfold_q12_line(key: &Key, payload: &Payload) -> Result<(OrderNode, Q12LineValue), String> {
    match (key, payload) {
        (
            Key::LineitemByCustkeyOrderkeyLinenumber(key),
            Payload::LineitemByCustkeyOrderkeyLinenumber(payload),
        ) => Ok((
            Tup2(key.custkey, key.orderkey),
            Tup5(
                key.linenumber,
                payload.l_shipdate,
                payload.l_commitdate,
                payload.l_receiptdate,
                payload.l_shipmode.clone(),
            ),
        )),
        other => Err(format!("expected a Lineitem entry, found {other:?}")),
    }
}

/// The line as Q4's reader requested it.
fn unfold_q4_line(key: &Key, payload: &Payload) -> Result<(OrderNode, Q4LineValue), String> {
    let (node, line) = unfold_q12_line(key, payload)?;
    Ok((node, dbsp::utils::Tup3(line.0, line.2, line.3)))
}

fn q12_passes(line: &Q12LineValue) -> bool {
    let (shipdate, commitdate, receiptdate) = (line.1, line.2, line.3);
    commitdate < receiptdate && shipdate < commitdate
}

/// The line as V3's chain held it in `L⁻`: `(l_linenumber, l_extendedprice, l_discount,
/// l_shipdate)`.
type ChainLine = Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>;

/// V12's `O⁺`, as it was.
struct OldQ12OrdersAfter;

impl ReaderDefinition for OldQ12OrdersAfter {
    type Index = Definition;
    type Key = OrderNode;
    type Val = Tup1<SqlString>;
    type Class = JoinPartner;
    type DeltaKey = OrderNode;
    type DeltaVal = Q12LineValue;
    const PARTNER_STREAM: Option<u8> = Some(ORDERS);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(LINES);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_node: &OrderNode, line: &Q12LineValue) -> bool {
        q12_passes(line)
    }

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_priority(key, payload)
    }

    fn unfold_delta(key: &Key, payload: &Payload) -> Result<(OrderNode, Q12LineValue), String> {
        unfold_q12_line(key, payload)
    }
}

/// V4's `O⁺`, as it was.
struct OldQ4OrdersAfter;

impl ReaderDefinition for OldQ4OrdersAfter {
    type Index = Definition;
    type Key = OrderNode;
    type Val = Tup2<Date, SqlString>;
    type Class = JoinPartner;
    type DeltaKey = OrderNode;
    type DeltaVal = Q4LineValue;
    const PARTNER_STREAM: Option<u8> = Some(ORDERS);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(LINES);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_node: &OrderNode, line: &Q4LineValue) -> bool {
        line.1 < line.2
    }

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_dated_priority(key, payload)
    }

    fn unfold_delta(key: &Key, payload: &Payload) -> Result<(OrderNode, Q4LineValue), String> {
        unfold_q4_line(key, payload)
    }
}

/// V12's `L⁻`, as it was: driven by `ΔO`.
struct OldQ12LinesBefore;

impl ReaderDefinition for OldQ12LinesBefore {
    type Index = Definition;
    type Key = OrderNode;
    type Val = Q12LineValue;
    type Class = JoinPartner;
    type DeltaKey = OrderNode;
    type DeltaVal = Tup1<SqlString>;
    const PARTNER_STREAM: Option<u8> = Some(LINES);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(ORDERS);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_q12_line(key, payload)
    }

    fn unfold_delta(key: &Key, payload: &Payload) -> Result<(OrderNode, Tup1<SqlString>), String> {
        unfold_priority(key, payload)
    }
}

/// The chain's `L⁻`, as it was: requested by the hook's `ΔJ`.
struct OldChainLinesBefore;

impl ReaderDefinition for OldChainLinesBefore {
    type Index = Definition;
    type Key = OrderNode;
    type Val = ChainLine;
    type Class = JoinPartner;
    type DeltaKey = OrderNode;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = Some(LINES);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        match (key, payload) {
            (
                Key::LineitemByCustkeyOrderkeyLinenumber(key),
                Payload::LineitemByCustkeyOrderkeyLinenumber(payload),
            ) => Ok((
                Tup2(key.custkey, key.orderkey),
                Tup4(
                    key.linenumber,
                    payload.l_extendedprice,
                    payload.l_discount,
                    payload.l_shipdate,
                ),
            )),
            other => Err(format!("expected a Lineitem entry, found {other:?}")),
        }
    }
}

/// V13's `O⁻` for the saturation, as a reader of its own: the orders before at the customers of
/// `ΔO`. The chain's `O⁻` (driven by `ΔC`) is the first term's.
struct OldQ13OrdersBefore;

impl ReaderDefinition for OldQ13OrdersBefore {
    type Index = Definition;
    type Key = Tup1<i64>;
    type Val = ChainOrderRow;
    type Class = JoinPartner;
    type DeltaKey = Tup1<i64>;
    type DeltaVal = ChainOrderRow;
    const PARTNER_STREAM: Option<u8> = Some(ORDERS);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(ORDERS);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_order_by_custkey::<ChainColumnsCol>(key, payload)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_order_by_custkey::<ChainColumnsCol>(key, payload)
    }
}

/// The five separate readers as one query. `chain_requests` are the orders at which the chain's
/// `ΔJ` has a row, which the old hook requested one by one in key order.
struct Oracle {
    chain_orders: Reader<OrdersBefore>,
    q13_orders: Reader<OldQ13OrdersBefore>,
    q12_orders: Reader<OldQ12OrdersAfter>,
    q4_orders: Reader<OldQ4OrdersAfter>,
    q12_lines: Reader<OldQ12LinesBefore>,
    chain_lines: Reader<OldChainLinesBefore>,
    chain_requests: BTreeSet<Vec<u8>>,
}

impl Oracle {
    fn new(chain_requests: BTreeSet<Vec<u8>>) -> Self {
        Self {
            chain_orders: Reader::new().unwrap(),
            q13_orders: Reader::new().unwrap(),
            q12_orders: Reader::new().unwrap(),
            q4_orders: Reader::new().unwrap(),
            q12_lines: Reader::new().unwrap(),
            chain_lines: Reader::new().unwrap(),
            chain_requests,
        }
    }
}

impl ColQuery for Oracle {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        vec![
            &mut self.chain_orders,
            &mut self.q13_orders,
            &mut self.q12_orders,
            &mut self.q4_orders,
            &mut self.q12_lines,
        ]
    }

    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        vec![
            &mut self.chain_orders,
            &mut self.q13_orders,
            &mut self.q12_orders,
            &mut self.q4_orders,
            &mut self.q12_lines,
            &mut self.chain_lines,
        ]
    }

    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        Ok(())
    }

    fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        _shared: &mut SharedReaders,
    ) -> Result<(), String> {
        let folded = position
            .key()
            .ok_or("a routed position has a key")?
            .to_vec();
        if folded.last() == Some(&ORDERS) {
            let width = self.chain_lines.request_width();
            if let Some(prefix) = folded.get(..width) {
                if self.chain_requests.contains(prefix) {
                    self.chain_lines.request(prefix)?;
                }
            }
        }
        Ok(())
    }
}

// ---- Fixtures ----

type SourceRow = (Key, Payload, i64);

/// `(ship, commit, receipt)` day numbers. σ12 needs `ship < commit < receipt`.
type Days = (i32, i32, i32);
const PASSES_SIGMA: Days = (10, 20, 30);
/// Late (`commit < receipt`) but not shipped before it was committed: V4 requests it, V12 does not.
const LATE_ONLY: Days = (25, 20, 30);
const ON_TIME: Days = (10, 30, 20);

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
            o_orderdate: Date::from_days(7),
            ..crate::placeholder::orders()
        }),
        weight,
    )
}

fn line(
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    (ship, commit, receipt): Days,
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
            l_extendedprice: SqlDecimal::new(1000, 2).unwrap(),
            ..crate::placeholder::lineitem()
        }),
        weight,
    )
}

fn source(rows: Vec<SourceRow>) -> SourceSnapshot {
    let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
        Vec<u8>,
        StoredPayload,
        i64,
    >();
    SourceSnapshot::with_batches(&factories, vec![run(rows)])
}

/// Old: customer 1 has orders 10, 20, 30, 40 with lines; customer 2 has order 50. `Dlt`:
///
/// * order 10 gains a line that passes σ (V12 and V4 request it);
/// * order 20 gains a late line that fails σ (only V4 requests it);
/// * order 30 is reprioritized (`ΔO`: V12's `L⁻` reads its lines);
/// * customer 1 changes segment (`ΔC`: the chain's `ΔJ` is at every order of the customer,
///   so its `L⁻` reads their lines);
/// * order 50 gains an on-time line (no `O⁺` request, and no `ΔJ`, since customer 2 is unchanged).
fn transaction() -> (Vec<SourceRow>, Vec<SourceRow>) {
    let old = vec![
        customer(1, "BUILDING", 1),
        order(1, 10, "1-URGENT", 1),
        line(1, 10, 1, PASSES_SIGMA, 1),
        order(1, 20, "2-HIGH", 1),
        line(1, 20, 1, ON_TIME, 1),
        order(1, 30, "3-MEDIUM", 1),
        line(1, 30, 1, PASSES_SIGMA, 1),
        line(1, 30, 2, ON_TIME, 1),
        order(1, 40, "4-NOT", 1),
        line(1, 40, 1, LATE_ONLY, 1),
        customer(2, "BUILDING", 1),
        order(2, 50, "5-LOW", 1),
        line(2, 50, 1, PASSES_SIGMA, 1),
    ];
    let dlt = vec![
        customer(1, "BUILDING", -1),
        customer(1, "AUTOMOBILE", 1),
        line(1, 10, 2, PASSES_SIGMA, 1),
        line(1, 20, 2, LATE_ONLY, 1),
        order(1, 30, "3-MEDIUM", -1),
        order(1, 30, "1-URGENT", 1),
        line(2, 50, 2, ON_TIME, 1),
    ];
    (old, dlt)
}

fn nodes_of<V>(rows: &[(OrderNode, V, i64)]) -> BTreeSet<OrderNode> {
    rows.iter().map(|(node, ..)| *node).collect()
}

/// The shared readers keep the union of the separate readers' rows, source by source.
#[test]
fn each_shared_reader_keeps_the_union_of_the_separate_readers_rows() {
    let (old, mut dlt) = transaction();
    // A new order of customer 2, who has no `ΔC` row: V13's saturation reads customer 2's orders
    // before, which the chain does not request.
    dlt.push(order(2, 60, "6-CLERK", 1));
    for pass in [Pass::Seek, Pass::Step] {
        // The shared scan, every view built.
        let state = ColViews::default();
        state.enable_contract_check();
        state
            .publish(source(old.clone()), run(dlt.clone()))
            .unwrap();
        state.collect(pass).unwrap();
        let views = state.views().unwrap();
        let shared = views.collected().unwrap();
        let chain_requests: Vec<Vec<u8>> = crate::narrow::chain_lines_requests(shared);
        assert!(
            !chain_requests.is_empty(),
            "the fixture must make the chain request lines"
        );

        // The separate readers over the same transaction.
        let transaction = ColTransaction::<()>::new("oracle");
        transaction
            .views()
            .publish(source(old.clone()), run(dlt.clone()))
            .unwrap();
        let mut oracle = Oracle::new(chain_requests.iter().cloned().collect());
        let mut no_shared_readers = SharedReaders::new().unwrap();
        transaction
            .scan(pass, &mut [&mut oracle], &mut no_shared_readers, &mut [])
            .unwrap();
        let (chain_orders, q13_orders, q12_orders, q4_orders, q12_lines, chain_lines) = (
            oracle.chain_orders.into_sealed().unwrap(),
            oracle.q13_orders.into_sealed().unwrap(),
            oracle.q12_orders.into_sealed().unwrap(),
            oracle.q4_orders.into_sealed().unwrap(),
            oracle.q12_lines.into_sealed().unwrap(),
            oracle.chain_lines.into_sealed().unwrap(),
        );

        // `O⁺`: each source requests what its view's reader did, and the rows at those requests
        // are that reader's rows.
        let shared_orders = rows(&shared.orders_after.partner());
        assert_eq!(q12_orders_requests(shared), requests_of(&q12_orders));
        assert_eq!(q4_orders_requests(shared), requests_of(&q4_orders));
        assert_eq!(
            restrict_to_requests(shared_orders.clone(), &q12_orders_requests(shared))
                .into_iter()
                .map(|(node, order, weight)| (node, Tup1(order.1), weight))
                .collect::<Vec<_>>(),
            rows(&q12_orders.partner()),
            "{pass:?}: V12's O+ rows"
        );
        assert_eq!(
            restrict_to_requests(shared_orders.clone(), &q4_orders_requests(shared))
                .into_iter()
                .map(|(node, order, weight)| (node, Tup2(order.0, order.1), weight))
                .collect::<Vec<_>>(),
            rows(&q4_orders.partner()),
            "{pass:?}: V4's O+ rows"
        );
        // And nothing else: the shared reader keeps no node that neither view requested.
        let union: BTreeSet<_> = nodes_of(&rows(&q12_orders.partner()))
            .into_iter()
            .chain(nodes_of(&rows(&q4_orders.partner())))
            .collect();
        assert_eq!(nodes_of(&shared_orders), union, "{pass:?}: O+ nodes");
        assert!(!union.is_empty());

        // `O⁻`: the chain's source (driven by `ΔC`) and V13's two (`ΔC` and `ΔO`).
        let shared_orders_before = tuples(&shared.orders_before.partner());
        let at = |requests: &[Vec<u8>]| -> Vec<_> {
            shared_orders_before
                .iter()
                .filter(|(customer, ..)| requests.contains(&prefix_custkey(customer.0)))
                .cloned()
                .collect()
        };
        let chain_orders_requests = chain_orders_requests(shared);
        assert_eq!(chain_orders_requests, requests_of(&chain_orders));
        assert_eq!(
            at(&chain_orders_requests),
            tuples(&chain_orders.partner()),
            "{pass:?}: the chain's O- rows"
        );
        let q13 = shared.q13();
        let q13_by_orders = shared
            .orders_before
            .requests_of(q13.orders_by_orders)
            .iter()
            .map(<[u8]>::to_vec)
            .collect::<Vec<_>>();
        assert_eq!(q13_by_orders, requests_of(&q13_orders));
        assert_eq!(
            at(&q13_by_orders),
            tuples(&q13_orders.partner()),
            "{pass:?}: V13's saturation O- rows"
        );
        assert_eq!(
            shared
                .orders_before
                .requests_of(q13.orders_by_customers)
                .iter()
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>(),
            chain_orders_requests,
            "V13's first term asks as the chain does"
        );
        // And nothing else: the rows are those of the two readers' customers.
        let customers_of = |rows: &[(Tup1<i64>, ChainOrderRow, i64)]| -> BTreeSet<i64> {
            rows.iter().map(|(customer, ..)| customer.0).collect()
        };
        let union: BTreeSet<i64> = customers_of(&tuples(&chain_orders.partner()))
            .into_iter()
            .chain(customers_of(&tuples(&q13_orders.partner())))
            .collect();
        assert_eq!(
            customers_of(&shared_orders_before),
            union,
            "{pass:?}: O- customers"
        );
        assert!(!q13_by_orders.is_empty() && !union.is_empty());

        // `L⁻`: V12's source and the chain's.
        let shared_lines = rows(&shared.lines_before.partner());
        assert_eq!(q12_lines_requests(shared), requests_of(&q12_lines));
        assert_eq!(chain_requests, requests_of(&chain_lines));
        assert_eq!(
            restrict_to_requests(shared_lines.clone(), &q12_lines_requests(shared))
                .into_iter()
                .map(|(node, line, weight)| {
                    (node, Tup5(line.0, line.3, line.4, line.5, line.6), weight)
                })
                .collect::<Vec<_>>(),
            rows(&q12_lines.partner()),
            "{pass:?}: V12's L- rows"
        );
        assert_eq!(
            restrict_to_requests(shared_lines.clone(), &chain_requests)
                .into_iter()
                .map(|(node, line, weight)| (node, Tup4(line.0, line.1, line.2, line.3), weight))
                .collect::<Vec<_>>(),
            rows(&chain_lines.partner()),
            "{pass:?}: the chain's L- rows"
        );
        let union: BTreeSet<_> = nodes_of(&rows(&q12_lines.partner()))
            .into_iter()
            .chain(nodes_of(&rows(&chain_lines.partner())))
            .collect();
        assert_eq!(nodes_of(&shared_lines), union, "{pass:?}: L- nodes");
        assert!(!union.is_empty());

        drop(views);
        state.finish().unwrap();
    }
}

/// The label of every subset of views is its built views' names in `ColView::ALL`'s order, joined
/// with `+`.
#[test]
fn a_consumer_label_names_the_built_views_in_order() {
    for mask in 0..1u16 << ColView::ALL.len() {
        let built: Vec<ColView> = ColView::ALL
            .into_iter()
            .enumerate()
            .filter(|(position, _)| mask >> position & 1 == 1)
            .map(|(_, view)| view)
            .collect();
        let views = built
            .iter()
            .fold(ViewSet::NONE, |set, view| set.with(*view, true));
        let expected: Vec<&str> = built.iter().map(|view| view.name()).collect();
        assert_eq!(consumers(views, &ColView::ALL), expected.join("+"));
        // A view that is built but not among the consumers is left out.
        let without_first: Vec<&str> = expected.iter().skip(1).copied().collect();
        assert_eq!(
            consumers(views, &built.iter().skip(1).copied().collect::<Vec<_>>()),
            without_first.join("+")
        );
    }
}
