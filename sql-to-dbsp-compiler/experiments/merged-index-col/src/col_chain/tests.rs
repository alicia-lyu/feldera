//! The chain's line predicate, on a second instance of [`ChainColumns`]. Q3's own tests
//! (`crate::q3::tests`) cover the chain with no predicate.

use std::sync::Arc;

use dbsp::{
    dynamic::DynData,
    trace::{
        merged_index::{DeltaReader, DeltaSink, MergedIndexBatch, Pass, Position},
        BatchReader as DynamicBatchReader, BatchReaderFactories, OrdIndexedWSetFactories,
    },
    typed_batch::BatchReader,
    DynZWeight,
};
use feldera_sqllib::SqlDecimal;

use super::*;
use crate::{
    build_batch,
    col_transaction::{ColQuery, ColTransaction},
    col_views::SourceSnapshot,
    q3::Q3Columns,
    CustomerByCustkeyKey, LineitemByCustkeyOrderkeyLinenumberKey as LineKey,
    LineitemByCustkeyOrderkeyLinenumberPayload as LinePayload, OrdersByCustkeyOrderkeyKey,
    StoredPayload,
};

type SourceRow = (Key, Payload, i64);

/// Q3's columns, with a line predicate: only lines priced 10.00 or more make `J⁺` request their
/// order.
struct ExpensiveLines;

impl ChainColumns for ExpensiveLines {
    type Customer = <Q3Columns as ChainColumns>::Customer;
    type Order = <Q3Columns as ChainColumns>::Order;
    type OrderRow = <Q3Columns as ChainColumns>::OrderRow;
    type Line = <Q3Columns as ChainColumns>::Line;
    type Joined = <Q3Columns as ChainColumns>::Joined;

    const FILTERS_LINES: bool = true;

    fn customer(payload: &CustomerByCustkeyPayload) -> Self::Customer {
        Q3Columns::customer(payload)
    }

    fn order(payload: &OrdersByCustkeyOrderkeyPayload) -> Self::Order {
        Q3Columns::order(payload)
    }

    fn order_row(orderkey: i64, order: &Self::Order) -> Self::OrderRow {
        Q3Columns::order_row(orderkey, order)
    }

    fn line(key: &LineKey, payload: &LinePayload) -> Self::Line {
        Q3Columns::line(key, payload)
    }

    fn joined(customer: &Self::Customer, order: &Self::Order) -> Self::Joined {
        Q3Columns::joined(customer, order)
    }

    fn line_passes(line: &Self::Line) -> bool {
        line.1 >= SqlDecimal::<15, 2>::new(1000, 2).unwrap()
    }
}

/// A COL query that is only the chain, as `Q3Query` is.
struct ChainQuery<S: ChainColumns> {
    chain: ColumnChain<S>,
}

impl<S: ChainColumns> ColQuery for ChainQuery<S> {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        self.chain.capture_readers()
    }

    fn deltas(&mut self) -> Vec<&mut dyn DeltaSink<Definition>> {
        self.chain.delta_sinks()
    }

    fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String> {
        self.chain.enter_group(prefix)
    }

    fn visit(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        self.chain.steps(position)?;
        dbsp::trace::merged_index::route(position, &mut self.chain.stored_readers())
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

fn run(rows: Vec<SourceRow>) -> Arc<MergedIndexBatch> {
    Arc::new(build_batch(rows).unwrap())
}

fn source(rows: Vec<SourceRow>) -> SourceSnapshot {
    let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
        Vec<u8>,
        StoredPayload,
        i64,
    >();
    SourceSnapshot::with_batches(&factories, vec![run(rows)])
}

/// Scans a transaction whose `Old` holds customer 1 with orders 10 and 20, and whose `Dlt` adds
/// a line of price `cheap` to order 10 and a line of price `dear` to order 20. Returns the
/// custkeys and orderkeys that `J⁺` requested, in order.
fn requested_orders<S: ChainColumns>(cheap: i128, dear: i128) -> Vec<Vec<u8>> {
    let transaction = ColTransaction::<()>::new("chain test");
    transaction
        .views()
        .publish(
            source(vec![customer(1), order(1, 10), order(1, 20)]),
            run(vec![line(1, 10, 1, cheap), line(1, 20, 1, dear)]),
        )
        .unwrap();
    let mut query = ChainQuery::<S> {
        chain: ColumnChain::new().unwrap(),
    };
    transaction.scan(Pass::Seek, &mut [&mut query]).unwrap();
    let (readers, deltas) = query.chain.into_collected().unwrap();
    assert_eq!(
        deltas.lines.inner().key_count(),
        2,
        "the predicate never filters `ΔL` itself"
    );
    readers
        .joined
        .requests()
        .iter()
        .map(<[u8]>::to_vec)
        .collect()
}

#[test]
fn with_no_predicate_every_line_makes_its_order_requested() {
    let requested = requested_orders::<Q3Columns>(500, 5000);
    assert_eq!(
        requested,
        [
            prefix_custkey_orderkey(1, 10),
            prefix_custkey_orderkey(1, 20)
        ]
    );
}

#[test]
fn a_line_that_fails_the_predicate_requests_no_order() {
    let requested = requested_orders::<ExpensiveLines>(500, 5000);
    assert_eq!(requested, [prefix_custkey_orderkey(1, 20)]);
}

#[test]
fn an_order_requests_once_if_any_line_passes_and_never_if_none_does() {
    assert!(requested_orders::<ExpensiveLines>(500, 900).is_empty());
    assert_eq!(
        requested_orders::<ExpensiveLines>(1000, 1000),
        [
            prefix_custkey_orderkey(1, 10),
            prefix_custkey_orderkey(1, 20)
        ]
    );
}
