//! The circuit against a brute-force join, over transactions that the generated circuit's
//! RF1/RF2-only readers could not take: a customer replaced, an order moved to another
//! customer with its lines, and lines added to and removed from existing orders. Each
//! transaction checks `V3`, `V12`, and `V4`: a line passes Q12's predicate, and is late for Q4, if
//! its line number is odd.

use std::{collections::BTreeMap, sync::Arc};

use dbsp::{
    circuit::CircuitConfig,
    dynamic::{DowncastTrait, DynData},
    trace::{
        merged_index::{MergedIndexBatch, Pass},
        BatchReader as DynamicBatchReader, BatchReaderFactories, Cursor, OrdIndexedWSetFactories,
        SpineSnapshot,
    },
    typed_batch::BatchReader,
    utils::{Tup3, Tup5, Tup9},
    DynZWeight, OrdZSet, OutputHandle, Runtime,
};
use feldera_sqllib::{Date, SqlDecimal};
use merged_index_col::{
    build_batch, col_views::ColViews, CustomerByCustkeyKey, CustomerByCustkeyPayload, Key,
    LineitemByCustkeyOrderkeyLinenumberKey, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyKey, OrdersByCustkeyOrderkeyPayload, Payload, StoredPayload,
};

use super::{view, TrieInputs, ViewTuple, ViewTuple12, ViewTuple4};

type Row = (Key, Payload, i64);

fn customer(custkey: i64, segment: &str, weight: i64) -> Row {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_mktsegment: segment.into(),
            ..merged_index_col::placeholder::customer()
        }),
        weight,
    )
}

fn order(custkey: i64, orderkey: i64, day: i32, weight: i64) -> Row {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_orderdate: Date::from_days(day),
            o_orderpriority: format!("{day}-P").into(),
            o_shippriority: 7,
            ..merged_index_col::placeholder::orders()
        }),
        weight,
    )
}

fn line(custkey: i64, orderkey: i64, linenumber: i32, price: i128, weight: i64) -> Row {
    (
        Key::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberKey {
            custkey,
            orderkey,
            linenumber,
        }),
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_shipdate: Date::from_days(30),
            // Odd lines were committed before they were received, even ones after.
            l_commitdate: Date::from_days(40),
            l_receiptdate: Date::from_days(if linenumber % 2 == 1 { 50 } else { 35 }),
            l_shipmode: "MAIL".into(),
            l_extendedprice: SqlDecimal::new(price, 2).unwrap(),
            l_discount: SqlDecimal::new(4, 2).unwrap(),
            ..merged_index_col::placeholder::lineitem()
        }),
        weight,
    )
}

/// The index state after some transactions: the sum of their rows. This is the reference's
/// source of truth for `V3`.
#[derive(Default)]
struct Model(BTreeMap<(Key, Payload), i64>);

impl Model {
    fn apply(&mut self, rows: &[Row]) {
        for (key, payload, weight) in rows {
            *self.0.entry((key.clone(), payload.clone())).or_default() += weight;
        }
        self.0.retain(|_, weight| *weight != 0);
    }

    /// `V3 = C ⋈ O ⋈ L` over the entries of the model, with their weights multiplied.
    fn view(&self) -> BTreeMap<ViewTuple, i64> {
        let mut result = BTreeMap::new();
        for ((line_key, line_payload), line_weight) in &self.0 {
            let (
                Key::LineitemByCustkeyOrderkeyLinenumber(l),
                Payload::LineitemByCustkeyOrderkeyLinenumber(lp),
            ) = (line_key, line_payload)
            else {
                continue;
            };
            for ((order_key, order_payload), order_weight) in &self.0 {
                let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(op)) =
                    (order_key, order_payload)
                else {
                    continue;
                };
                if (o.custkey, o.orderkey) != (l.custkey, l.orderkey) {
                    continue;
                }
                for ((customer_key, customer_payload), customer_weight) in &self.0 {
                    let (Key::CustomerByCustkey(c), Payload::CustomerByCustkey(cp)) =
                        (customer_key, customer_payload)
                    else {
                        continue;
                    };
                    if c.custkey != o.custkey {
                        continue;
                    }
                    *result
                        .entry(Tup9::new(
                            c.custkey,
                            cp.c_mktsegment.clone(),
                            o.orderkey,
                            op.o_orderdate,
                            op.o_shippriority,
                            l.linenumber,
                            lp.l_extendedprice,
                            lp.l_discount,
                            lp.l_shipdate,
                        ))
                        .or_default() += line_weight * order_weight * customer_weight;
                }
            }
        }
        result.retain(|_, weight| *weight != 0);
        result
    }
}

impl Model {
    /// `V4`: each order that has a late line, by `(orderkey, orderdate, priority)`. A line is
    /// late if it was committed before it was received: the odd lines.
    fn view4(&self) -> BTreeMap<ViewTuple4, i64> {
        let mut late: BTreeMap<(i64, i64), i64> = BTreeMap::new();
        for ((key, payload), weight) in &self.0 {
            if let (
                Key::LineitemByCustkeyOrderkeyLinenumber(l),
                Payload::LineitemByCustkeyOrderkeyLinenumber(lp),
            ) = (key, payload)
            {
                if lp.l_commitdate < lp.l_receiptdate {
                    *late.entry((l.custkey, l.orderkey)).or_default() += weight;
                }
            }
        }
        let mut result = BTreeMap::new();
        for ((key, payload), weight) in &self.0 {
            if let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(op)) =
                (key, payload)
            {
                if late.get(&(o.custkey, o.orderkey)).is_some_and(|n| *n > 0) {
                    *result
                        .entry(Tup3::new(
                            o.orderkey,
                            op.o_orderdate,
                            op.o_orderpriority.clone(),
                        ))
                        .or_default() += weight;
                }
            }
        }
        result.retain(|_, weight| *weight != 0);
        result
    }

    /// `V12 = O ⋈ σ(L)` over the entries of the model, on `(custkey, orderkey)`.
    fn view12(&self) -> BTreeMap<ViewTuple12, i64> {
        let mut result = BTreeMap::new();
        for ((line_key, line_payload), line_weight) in &self.0 {
            let (
                Key::LineitemByCustkeyOrderkeyLinenumber(l),
                Payload::LineitemByCustkeyOrderkeyLinenumber(lp),
            ) = (line_key, line_payload)
            else {
                continue;
            };
            if !(lp.l_commitdate < lp.l_receiptdate && lp.l_shipdate < lp.l_commitdate) {
                continue;
            }
            for ((order_key, order_payload), order_weight) in &self.0 {
                let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(op)) =
                    (order_key, order_payload)
                else {
                    continue;
                };
                if (o.custkey, o.orderkey) != (l.custkey, l.orderkey) {
                    continue;
                }
                *result
                    .entry(Tup5::new(
                        o.orderkey,
                        l.linenumber,
                        op.o_orderpriority.clone(),
                        lp.l_shipmode.clone(),
                        lp.l_receiptdate,
                    ))
                    .or_default() += line_weight * order_weight;
            }
        }
        result.retain(|_, weight| *weight != 0);
        result
    }
}

fn difference<R: Ord + Clone>(
    before: &BTreeMap<R, i64>,
    after: &BTreeMap<R, i64>,
) -> BTreeMap<R, i64> {
    let mut delta = BTreeMap::new();
    for (row, weight) in before {
        *delta.entry(row.clone()).or_default() -= weight;
    }
    for (row, weight) in after {
        *delta.entry(row.clone()).or_default() += weight;
    }
    delta.retain(|_, weight| *weight != 0);
    delta
}

fn rows_of<R: dbsp::DBData>(zset: &OrdZSet<R>) -> BTreeMap<R, i64> {
    let mut cursor = zset.inner().cursor();
    let mut rows = BTreeMap::new();
    while cursor.key_valid() {
        *rows
            .entry(cursor.key().downcast_checked::<R>().clone())
            .or_default() += **cursor.weight();
        cursor.step_key();
    }
    rows
}

/// Runs the transactions in order. Each is the rows of that transaction's `Dlt`; after each,
/// the circuit's output deltas must be the brute-force changes of `V3` and `V12`.
fn check(transactions: Vec<Vec<Row>>) {
    let state = ColViews::default();
    state.enable_contract_check();
    let build_state = state.clone();
    #[allow(clippy::type_complexity)]
    let (mut circuit, (inputs, output, output12, output4)): (
        _,
        (
            TrieInputs,
            OutputHandle<OrdZSet<ViewTuple>>,
            OutputHandle<OrdZSet<ViewTuple12>>,
            OutputHandle<OrdZSet<ViewTuple4>>,
        ),
    ) = Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
        let (inputs, views) = view(circuit, build_state.clone());
        Ok((
            inputs,
            views.v3.expect("the tests build every view").output(),
            views.v12.expect("the tests build every view").output(),
            views.v4.expect("the tests build every view").output(),
        ))
    })
    .unwrap();

    let factories = OrdIndexedWSetFactories::<DynData, DynData, DynZWeight>::new::<
        Vec<u8>,
        StoredPayload,
        i64,
    >();
    let mut runs: Vec<Arc<MergedIndexBatch>> = Vec::new();
    let mut model = Model::default();
    for (number, rows) in transactions.into_iter().enumerate() {
        let (before, before12, before4) = (model.view(), model.view12(), model.view4());
        model.apply(&rows);
        let (after, after12, after4) = (model.view(), model.view12(), model.view4());

        let old = SpineSnapshot::with_batches(&factories, runs.clone());
        let dlt = Arc::new(build_batch(rows).unwrap());
        runs.push(dlt.clone());
        state.publish(old, dlt).unwrap();
        let collection = state.collect(Pass::Seek).unwrap();
        inputs.set(collection.q3, collection.q12, collection.q4);
        circuit.transaction().unwrap();
        state.finish().unwrap();

        assert_eq!(
            rows_of(&output.consolidate()),
            difference(&before, &after),
            "transaction {number}: V3"
        );
        assert_eq!(
            rows_of(&output12.consolidate()),
            difference(&before12, &after12),
            "transaction {number}: V12"
        );
        assert_eq!(
            rows_of(&output4.consolidate()),
            difference(&before4, &after4),
            "transaction {number}: V4"
        );
    }
}

/// The load, then a transaction that replaces a customer, moves an order to another customer
/// with its lines (they are deleted at one customer and inserted at the other), changes the
/// lines of another order, and inserts an order with line items.
#[test]
fn deltas_beyond_rf1_rf2_match_the_brute_force_join() {
    check(vec![
        vec![
            customer(1, "A", 1),
            customer(2, "B", 1),
            order(1, 10, 5, 1),
            line(1, 10, 1, 100, 1),
            line(1, 10, 2, 100, 1),
            order(2, 20, 6, 1),
            line(2, 20, 1, 300, 1),
        ],
        vec![
            customer(1, "A", -1),
            customer(1, "A2", 1),
            order(1, 10, 5, -1),
            order(2, 10, 5, 1),
            line(1, 10, 1, 100, -1),
            line(1, 10, 2, 100, -1),
            line(2, 10, 1, 100, 1),
            line(2, 10, 2, 100, 1),
            line(2, 20, 2, 400, 1),
            line(2, 20, 1, 300, -1),
            order(1, 30, 7, 1),
            line(1, 30, 1, 500, 1),
        ],
    ]);
}

/// Orders and customers that arrive, change, and leave in turn, with a transaction that
/// changes nothing.
#[test]
fn single_stream_transactions_and_empty_ones_match() {
    check(vec![
        vec![order(1, 10, 5, 1), line(1, 10, 1, 100, 1)],
        vec![customer(1, "A", 1)],
        vec![],
        vec![line(1, 10, 2, 200, 1)],
        vec![customer(1, "A", -1), customer(1, "B", 1)],
        vec![
            order(1, 10, 5, -1),
            line(1, 10, 1, 100, -1),
            line(1, 10, 2, 200, -1),
        ],
    ]);
}

/// Order 10 moves from customer 1 to customer 2 with its lines and keeps its priority: `V12`,
/// which has no customer column, does not change, though `ΔL` carries the relocated lines.
#[test]
fn a_moved_order_changes_v3_but_not_v12() {
    let moved = vec![
        order(1, 10, 5, -1),
        order(2, 10, 5, 1),
        line(1, 10, 1, 100, -1),
        line(1, 10, 2, 100, -1),
        line(2, 10, 1, 100, 1),
        line(2, 10, 2, 100, 1),
    ];
    check(vec![
        vec![
            customer(1, "A", 1),
            customer(2, "B", 1),
            order(1, 10, 5, 1),
            line(1, 10, 1, 100, 1),
            line(1, 10, 2, 100, 1),
        ],
        moved.clone(),
    ]);
    let mut model = Model::default();
    model.apply(&[
        order(1, 10, 5, 1),
        line(1, 10, 1, 100, 1),
        line(1, 10, 2, 100, 1),
    ]);
    let before = model.view12();
    assert!(!before.is_empty(), "V12 holds the odd line of order 10");
    model.apply(&moved);
    assert_eq!(model.view12(), before);
}

/// `V4` gains an order with its first late line (odd line numbers are late), keeps it through a
/// second, and loses it with the last; an order with no late line never appears.
#[test]
fn v4_follows_the_first_and_the_last_late_line() {
    let transactions = vec![
        vec![order(1, 10, 5, 1), line(1, 10, 2, 100, 1)],
        vec![line(1, 10, 1, 100, 1)],
        vec![line(1, 10, 3, 100, 1)],
        vec![line(1, 10, 1, 100, -1)],
        vec![line(1, 10, 3, 100, -1)],
        vec![order(1, 10, 5, -1), line(1, 10, 2, 100, -1)],
    ];
    check(transactions.clone());
    let mut model = Model::default();
    model.apply(&transactions[0]);
    assert!(model.view4().is_empty(), "no late line yet");
    model.apply(&transactions[1]);
    assert_eq!(model.view4().len(), 1, "the first late line adds the order");
    model.apply(&transactions[2]);
    model.apply(&transactions[3]);
    assert_eq!(model.view4().len(), 1, "one late line is left");
    model.apply(&transactions[4]);
    assert!(model.view4().is_empty(), "the last late line is gone");
}
