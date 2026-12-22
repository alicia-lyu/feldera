//! The chain's line gate: `J⁺`'s request sources, one for each consumer of the chain, with a
//! test-defined predicate. Q3's own tests (`crate::q3::tests`) cover the chain with V3.

use dbsp::{
    dynamic::DynData,
    trace::{
        merged_index::{
            DeltaReader, DrivingDelta, Pass, Position, RequestSource, SourceId, StoredReader,
        },
        BatchReaderFactories, OrdIndexedWSetFactories,
    },
    utils::Tup2,
    DynZWeight,
};
use feldera_sqllib::SqlDecimal;

use super::*;
use crate::test_support::run;
use crate::{
    col_deltas::{unfold_line_row, LineRow, LinesDriving},
    col_scan::{ChainJoin, SharedReaders},
    col_transaction::{ColQuery, ColTransaction},
    col_views::SourceSnapshot,
    q3::ChainColumnsCol,
    CustomerByCustkeyKey, LineitemByCustkeyOrderkeyLinenumberKey as LineKey,
    LineitemByCustkeyOrderkeyLinenumberPayload as LinePayload, OrdersByCustkeyOrderkeyKey,
    StoredPayload, INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER,
};

type SourceRow = (Key, Payload, i64);

/// A consumer of the chain with its own line predicate: only lines priced 10.00 or more make
/// `J⁺` request their order.
struct ExpensiveLines;

impl RequestSource for ExpensiveLines {
    type Index = Definition;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = LineRow;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        line.1 >= SqlDecimal::<15, 2>::new(1000, 2).unwrap()
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line_row(key, payload)
    }
}

/// A COL query that is only the chain, with its sources on the shared `C⁺` and on the shared `L⁻`
/// that the chain's steps request.
struct ChainOnly {
    chain: ColumnChain<ChainColumnsCol>,
    customers_source: SourceId,
    lines_source: SourceId,
}

impl ChainOnly {
    fn new(shared: &mut SharedReaders) -> Self {
        // The chain's source on `O⁻`, whose requests the scan routes.
        shared
            .orders_before
            .add_source::<crate::q3::OrdersBefore>()
            .unwrap();
        Self {
            chain: ColumnChain::new().unwrap(),
            customers_source: shared
                .customers_after
                .add_source::<crate::q3::CustomersAfter>()
                .unwrap(),
            lines_source: shared.lines_before.add_source::<ChainJoin>().unwrap(),
        }
    }
}

impl ColQuery for ChainOnly {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        self.chain.capture_readers()
    }

    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        Vec::new()
    }

    fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String> {
        self.chain.enter_group(prefix)
    }

    fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        shared: &mut SharedReaders,
    ) -> Result<(), String> {
        self.chain.steps(
            position,
            shared.customers_after.source(self.customers_source),
            shared.lines_before.source_mut(self.lines_source),
        )
    }
}

fn customer(custkey: i64) -> SourceRow {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_mktsegment: "BUILDING".into(),
            ..crate::placeholder::customer()
        }),
        1,
    )
}

fn order(custkey: i64, orderkey: i64) -> SourceRow {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            ..crate::placeholder::orders()
        }),
        1,
    )
}

fn line(custkey: i64, orderkey: i64, linenumber: i32, price_hundredths: i128) -> SourceRow {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineKey {
            custkey,
            orderkey,
            linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(LinePayload {
            l_extendedprice: SqlDecimal::new(price_hundredths, 2).unwrap(),
            ..crate::placeholder::lineitem()
        }),
        1,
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

/// Which consumers of the chain are built: the one with no predicate (V3's), and the one with a
/// predicate (`ExpensiveLines`, standing for V10's).
#[derive(Clone, Copy)]
struct Consumers {
    unfiltered: bool,
    expensive: bool,
}

/// Scans a transaction whose `Old` holds customer 1 with orders 10 and 20, and whose `Dlt` adds
/// a line of price `cheap` to order 10 and a line of price `dear` to order 20. Returns the
/// custkeys and orderkeys that `J⁺` requested, in order.
fn requested_orders(cheap: i128, dear: i128, consumers: Consumers) -> Vec<Vec<u8>> {
    let transaction = ColTransaction::<()>::new("chain test");
    transaction
        .views()
        .publish(
            source(vec![customer(1), order(1, 10), order(1, 20)]),
            run(vec![line(1, 10, 1, cheap), line(1, 20, 1, dear)]),
        )
        .unwrap();
    let mut shared = SharedReaders::new().unwrap();
    let mut query = ChainOnly::new(&mut shared);
    // A consumer outside the build adds no source.
    let unfiltered = consumers
        .unfiltered
        .then(|| query.chain.add_line_source::<LinesDriving>().unwrap());
    let expensive = consumers
        .expensive
        .then(|| query.chain.add_line_source::<ExpensiveLines>().unwrap());
    transaction
        .scan(Pass::Seek, &mut [&mut query], &mut shared, &mut [])
        .unwrap();
    let readers = query.chain.into_collected().unwrap();
    // Each source's requests are a subset of the reader's: the union is what the scan keeps.
    let of = |id: SourceId| -> Vec<Vec<u8>> {
        readers
            .joined
            .requests_of(id)
            .iter()
            .map(<[u8]>::to_vec)
            .collect()
    };
    let mut union: Vec<Vec<u8>> = [unfiltered, expensive]
        .into_iter()
        .flatten()
        .flat_map(of)
        .collect();
    union.sort();
    union.dedup();
    union
}

const BOTH: Consumers = Consumers {
    unfiltered: true,
    expensive: true,
};
const ONLY_EXPENSIVE: Consumers = Consumers {
    unfiltered: false,
    expensive: true,
};

#[test]
fn a_consumer_with_no_predicate_makes_every_line_request_its_order() {
    let requested = requested_orders(
        500,
        5000,
        Consumers {
            unfiltered: true,
            expensive: false,
        },
    );
    assert_eq!(
        requested,
        [
            prefix_custkey_orderkey(1, 10),
            prefix_custkey_orderkey(1, 20)
        ]
    );
}

#[test]
fn a_line_that_fails_the_only_built_predicate_requests_no_order() {
    let requested = requested_orders(500, 5000, ONLY_EXPENSIVE);
    assert_eq!(requested, [prefix_custkey_orderkey(1, 20)]);
}

#[test]
fn an_order_requests_once_if_any_line_passes_and_never_if_none_does() {
    assert!(requested_orders(500, 900, ONLY_EXPENSIVE).is_empty());
    assert_eq!(
        requested_orders(1000, 1000, ONLY_EXPENSIVE),
        [
            prefix_custkey_orderkey(1, 10),
            prefix_custkey_orderkey(1, 20)
        ]
    );
}

/// The gate is the OR of the built consumers: with the consumer that has no predicate built,
/// the predicate adds nothing, and with no consumer built nothing is requested.
#[test]
fn the_gate_is_the_or_of_the_built_consumers() {
    let both = requested_orders(500, 5000, BOTH);
    assert_eq!(
        both,
        [
            prefix_custkey_orderkey(1, 10),
            prefix_custkey_orderkey(1, 20)
        ]
    );
    let neither = requested_orders(
        500,
        5000,
        Consumers {
            unfiltered: false,
            expensive: false,
        },
    );
    assert!(neither.is_empty());
}
