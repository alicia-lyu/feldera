//! The circuit against a brute-force join, over transactions that the generated circuit's
//! RF1/RF2-only readers could not take: a customer replaced, an order moved to another
//! customer with its lines, and lines added to and removed from existing orders. Each
//! transaction checks `V3`, `V12`, `V4`, `V10`, `V5` and `V18`: a line passes Q12's predicate, and is
//! late for Q4, if its line number is odd. `V10` is checked in the tests that give lines a return
//! flag and customers a nation, and `V5` in the tests that also load suppliers and regions (the
//! others leave those at their placeholders, so the two views stay empty there).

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
    utils::{Tup1, Tup2, Tup3, Tup5, Tup7, Tup8, Tup9},
    DynZWeight, OrdZSet, OutputHandle, Runtime,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};
use merged_index_col::{
    build_batch, col_views::ColViews, CustomerByCustkeyKey, CustomerByCustkeyPayload, Key,
    LineitemByCustkeyOrderkeyLinenumberKey, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyKey, OrdersByCustkeyOrderkeyPayload, Payload, StoredPayload,
};

use super::{
    view, NationVector, OffTrieDeltas, RegionVector, SupplierVector, TrieInputs, Tup12, ViewTuple,
    ViewTuple10, ViewTuple12, ViewTuple18, ViewTuple4, ViewTuple5, STORED_W_REGION,
    TRIE_PIPELINE_REGION,
};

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

/// A customer of `V10`: with a name and a nation, besides its market segment.
fn customer_in(custkey: i64, name: &str, nationkey: i64, weight: i64) -> Row {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_name: name.into(),
            c_nationkey: nationkey,
            c_address: format!("{name} street").into(),
            c_acctbal: SqlDecimal::new(12_345, 2).unwrap(),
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

/// A customer of `V18`'s tests: with a name.
fn named_customer(custkey: i64, name: &str, weight: i64) -> Row {
    customer_in(custkey, name, 0, weight)
}

/// A decimal in hundredths. It prints without trailing zeros (`8` or `2.5`).
fn hundredths_of(decimal: &SqlDecimal<15, 2>) -> i128 {
    let text = decimal.to_string();
    let (whole, fraction) = text.split_once('.').unwrap_or((&text, ""));
    let fraction = format!("{fraction:0<2}");
    whole.parse::<i128>().unwrap() * 100 + fraction.parse::<i128>().unwrap()
}

/// An order of `V18`'s tests: `order`, with a total price (in hundredths).
fn priced_order(custkey: i64, orderkey: i64, total_price: i128, weight: i64) -> Row {
    let (key, payload, weight) = order(custkey, orderkey, 5, weight);
    let Payload::OrdersByCustkeyOrderkey(payload) = payload else {
        unreachable!("`order` builds an order")
    };
    (
        key,
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_totalprice: SqlDecimal::new(total_price, 2).unwrap(),
            ..payload
        }),
        weight,
    )
}

/// A line of `V18`'s tests: `line`, with a quantity (in hundredths).
fn quantified(custkey: i64, orderkey: i64, linenumber: i32, quantity: i128, weight: i64) -> Row {
    let (key, payload, weight) = line(custkey, orderkey, linenumber, 100, weight);
    let Payload::LineitemByCustkeyOrderkeyLinenumber(payload) = payload else {
        unreachable!("`line` builds a line")
    };
    (
        key,
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_quantity: SqlDecimal::new(quantity, 2).unwrap(),
            ..payload
        }),
        weight,
    )
}

/// A line of `V10`'s tests: `line`, with a return flag.
fn flagged(
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    price: i128,
    returnflag: &str,
    weight: i64,
) -> Row {
    let (key, payload, weight) = line(custkey, orderkey, linenumber, price, weight);
    let Payload::LineitemByCustkeyOrderkeyLinenumber(payload) = payload else {
        unreachable!("`line` builds a line")
    };
    (
        key,
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_returnflag: returnflag.into(),
            ..payload
        }),
        weight,
    )
}

/// A line of `V5`'s tests: `line`, with a supplier.
fn supplied(
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    price: i128,
    suppkey: i64,
    weight: i64,
) -> Row {
    let (key, payload, weight) = line(custkey, orderkey, linenumber, price, weight);
    let Payload::LineitemByCustkeyOrderkeyLinenumber(payload) = payload else {
        unreachable!("`line` builds a line")
    };
    (
        key,
        Payload::LineitemByCustkeyOrderkeyLinenumber(LineitemByCustkeyOrderkeyLinenumberPayload {
            l_suppkey: suppkey,
            ..payload
        }),
        weight,
    )
}

/// A change to Nation: `(n_nationkey, n_name, n_regionkey, weight)`.
type NationChange = (i64, &'static str, i64, i64);

/// A change to Supplier: `(s_suppkey, s_nationkey, weight)`.
type SupplierChange = (i64, i64, i64);

/// A change to Region: `(r_regionkey, r_name, weight)`.
type RegionChange = (i64, &'static str, i64);

/// A transaction's changes to the tables outside the index, which never reach it.
#[derive(Clone, Default)]
struct OffTrie {
    nations: Vec<NationChange>,
    suppliers: Vec<SupplierChange>,
    regions: Vec<RegionChange>,
}

/// Nation's changes alone, for `V10`'s tests: `(n_nationkey, n_name, weight)`, all in region 0.
fn nations_only(changes: Vec<(i64, &'static str, i64)>) -> OffTrie {
    OffTrie {
        nations: changes
            .into_iter()
            .map(|(nationkey, name, weight)| (nationkey, name, 0, weight))
            .collect(),
        ..OffTrie::default()
    }
}

/// One transaction: the rows of `Dlt`, and the changes outside the index.
type Transaction = (Vec<Row>, OffTrie);

/// The index state after some transactions: the sum of their rows. This is the reference's
/// source of truth for `V3`.
#[derive(Default)]
struct Model {
    index: BTreeMap<(Key, Payload), i64>,
    nations: BTreeMap<(i64, &'static str, i64), i64>,
    suppliers: BTreeMap<(i64, i64), i64>,
    regions: BTreeMap<(i64, &'static str), i64>,
}

impl Model {
    fn apply_off_trie(&mut self, changes: &OffTrie) {
        for (nationkey, name, regionkey, weight) in &changes.nations {
            *self
                .nations
                .entry((*nationkey, *name, *regionkey))
                .or_default() += weight;
        }
        self.nations.retain(|_, weight| *weight != 0);
        for (suppkey, nationkey, weight) in &changes.suppliers {
            *self.suppliers.entry((*suppkey, *nationkey)).or_default() += weight;
        }
        self.suppliers.retain(|_, weight| *weight != 0);
        for (regionkey, name, weight) in &changes.regions {
            *self.regions.entry((*regionkey, *name)).or_default() += weight;
        }
        self.regions.retain(|_, weight| *weight != 0);
    }

    /// `V5 = C ⋈ O ⋈ L ⋈ S ⋈ N ⋈ R` with `l_suppkey = s_suppkey AND c_nationkey = s_nationkey`,
    /// over the entries of the model, with their weights multiplied.
    fn view5(&self) -> BTreeMap<ViewTuple5, i64> {
        let mut result = BTreeMap::new();
        for ((line_key, line_payload), line_weight) in &self.index {
            let (
                Key::LineitemByCustkeyOrderkeyLinenumber(l),
                Payload::LineitemByCustkeyOrderkeyLinenumber(lp),
            ) = (line_key, line_payload)
            else {
                continue;
            };
            for ((order_key, order_payload), order_weight) in &self.index {
                let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(op)) =
                    (order_key, order_payload)
                else {
                    continue;
                };
                if (o.custkey, o.orderkey) != (l.custkey, l.orderkey) {
                    continue;
                }
                for ((customer_key, customer_payload), customer_weight) in &self.index {
                    let (Key::CustomerByCustkey(c), Payload::CustomerByCustkey(cp)) =
                        (customer_key, customer_payload)
                    else {
                        continue;
                    };
                    if c.custkey != o.custkey {
                        continue;
                    }
                    for ((suppkey, supplier_nationkey), supplier_weight) in &self.suppliers {
                        if *suppkey != lp.l_suppkey || *supplier_nationkey != cp.c_nationkey {
                            continue;
                        }
                        for ((nationkey, nation_name, regionkey), nation_weight) in &self.nations {
                            if nationkey != supplier_nationkey {
                                continue;
                            }
                            for ((region_key, region_name), region_weight) in &self.regions {
                                if region_key != regionkey {
                                    continue;
                                }
                                *result
                                    .entry(Tup8::new(
                                        c.custkey,
                                        o.orderkey,
                                        op.o_orderdate,
                                        l.linenumber,
                                        lp.l_extendedprice,
                                        lp.l_discount,
                                        SqlString::from(*nation_name),
                                        SqlString::from(*region_name),
                                    ))
                                    .or_default() += line_weight
                                    * order_weight
                                    * customer_weight
                                    * supplier_weight
                                    * nation_weight
                                    * region_weight;
                            }
                        }
                    }
                }
            }
        }
        result.retain(|_, weight| *weight != 0);
        result
    }

    /// `V10 = σ(L) ⋈ O ⋈ C ⋈ N` over the entries of the model, with their weights multiplied:
    /// the lines that were returned.
    fn view10(&self) -> BTreeMap<ViewTuple10, i64> {
        let mut result = BTreeMap::new();
        for ((line_key, line_payload), line_weight) in &self.index {
            let (
                Key::LineitemByCustkeyOrderkeyLinenumber(l),
                Payload::LineitemByCustkeyOrderkeyLinenumber(lp),
            ) = (line_key, line_payload)
            else {
                continue;
            };
            if lp.l_returnflag.str() != "R" {
                continue;
            }
            for ((order_key, order_payload), order_weight) in &self.index {
                let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(op)) =
                    (order_key, order_payload)
                else {
                    continue;
                };
                if (o.custkey, o.orderkey) != (l.custkey, l.orderkey) {
                    continue;
                }
                for ((customer_key, customer_payload), customer_weight) in &self.index {
                    let (Key::CustomerByCustkey(c), Payload::CustomerByCustkey(cp)) =
                        (customer_key, customer_payload)
                    else {
                        continue;
                    };
                    if c.custkey != o.custkey {
                        continue;
                    }
                    for ((nationkey, name, _), nation_weight) in &self.nations {
                        if *nationkey != cp.c_nationkey {
                            continue;
                        }
                        *result
                            .entry(Tup12::new(
                                c.custkey,
                                cp.c_name.clone(),
                                cp.c_acctbal,
                                cp.c_address.clone(),
                                cp.c_phone.clone(),
                                cp.c_comment.clone(),
                                SqlString::from(*name),
                                o.orderkey,
                                op.o_orderdate,
                                l.linenumber,
                                lp.l_extendedprice,
                                lp.l_discount,
                            ))
                            .or_default() +=
                            line_weight * order_weight * customer_weight * nation_weight;
                    }
                }
            }
        }
        result.retain(|_, weight| *weight != 0);
        result
    }
}

impl Model {
    fn apply(&mut self, rows: &[Row]) {
        for (key, payload, weight) in rows {
            *self
                .index
                .entry((key.clone(), payload.clone()))
                .or_default() += weight;
        }
        self.index.retain(|_, weight| *weight != 0);
    }

    /// `V3 = C ⋈ O ⋈ L` over the entries of the model, with their weights multiplied.
    fn view(&self) -> BTreeMap<ViewTuple, i64> {
        let mut result = BTreeMap::new();
        for ((line_key, line_payload), line_weight) in &self.index {
            let (
                Key::LineitemByCustkeyOrderkeyLinenumber(l),
                Payload::LineitemByCustkeyOrderkeyLinenumber(lp),
            ) = (line_key, line_payload)
            else {
                continue;
            };
            for ((order_key, order_payload), order_weight) in &self.index {
                let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(op)) =
                    (order_key, order_payload)
                else {
                    continue;
                };
                if (o.custkey, o.orderkey) != (l.custkey, l.orderkey) {
                    continue;
                }
                for ((customer_key, customer_payload), customer_weight) in &self.index {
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
    /// `V18`: each order that has a customer and a line, by `(custkey, name, orderkey, orderdate,
    /// totalprice, sum, sum)`, where the sum is the order's quantity. Weights multiply, as the
    /// native plan's join does: each line adds its quantity to the order's sum.
    fn view18(&self) -> BTreeMap<ViewTuple18, i64> {
        let mut sums: BTreeMap<(i64, i64), (i128, i64)> = BTreeMap::new();
        for ((key, payload), weight) in &self.index {
            if let (
                Key::LineitemByCustkeyOrderkeyLinenumber(l),
                Payload::LineitemByCustkeyOrderkeyLinenumber(lp),
            ) = (key, payload)
            {
                let sum = sums.entry((l.custkey, l.orderkey)).or_default();
                let hundredths = hundredths_of(&lp.l_quantity);
                sum.0 += i128::from(*weight) * hundredths;
                sum.1 += weight;
            }
        }
        let mut customers = BTreeMap::new();
        for ((key, payload), weight) in &self.index {
            if let (Key::CustomerByCustkey(c), Payload::CustomerByCustkey(cp)) = (key, payload) {
                customers.insert(c.custkey, (cp.c_name.clone(), *weight));
            }
        }
        let mut result = BTreeMap::new();
        for ((key, payload), weight) in &self.index {
            let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(op)) =
                (key, payload)
            else {
                continue;
            };
            let (Some((name, customer_weight)), Some((sum, count))) = (
                customers.get(&o.custkey),
                sums.get(&(o.custkey, o.orderkey)),
            ) else {
                continue;
            };
            if *count == 0 {
                continue;
            }
            let sum = SqlDecimal::new(*sum, 2).unwrap();
            *result
                .entry(Tup7::new(
                    o.custkey,
                    name.clone(),
                    o.orderkey,
                    op.o_orderdate,
                    op.o_totalprice,
                    sum,
                    sum,
                ))
                .or_default() += weight * customer_weight;
        }
        result.retain(|_, weight| *weight != 0);
        result
    }

    /// `V4`: each order that has a late line, by `(orderkey, orderdate, priority)`. A line is
    /// late if it was committed before it was received: the odd lines.
    fn view4(&self) -> BTreeMap<ViewTuple4, i64> {
        let mut late: BTreeMap<(i64, i64), i64> = BTreeMap::new();
        for ((key, payload), weight) in &self.index {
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
        for ((key, payload), weight) in &self.index {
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
        for ((line_key, line_payload), line_weight) in &self.index {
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
            for ((order_key, order_payload), order_weight) in &self.index {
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

/// The changes outside the index as the input handles take them.
fn off_trie_deltas(changes: &OffTrie) -> OffTrieDeltas {
    OffTrieDeltas {
        nation: NationVector::from_tuples(
            (),
            changes
                .nations
                .iter()
                .map(|(nationkey, name, regionkey, weight)| {
                    Tup2(
                        Tup2(Tup1(*nationkey), Tup2(SqlString::from(*name), *regionkey)),
                        *weight,
                    )
                })
                .collect(),
        ),
        supplier: SupplierVector::from_tuples(
            (),
            changes
                .suppliers
                .iter()
                .map(|(suppkey, nationkey, weight)| {
                    Tup2(Tup2(Tup1(*suppkey), Tup1(*nationkey)), *weight)
                })
                .collect(),
        ),
        region: RegionVector::from_tuples(
            (),
            changes
                .regions
                .iter()
                .map(|(regionkey, name, weight)| {
                    Tup2(
                        Tup2(Tup1(*regionkey), Tup1(SqlString::from(*name))),
                        *weight,
                    )
                })
                .collect(),
        ),
    }
}

/// Runs the transactions in order. Each is the rows of that transaction's `Dlt`; after each,
/// the circuit's output deltas must be the brute-force changes of every view.
fn check(transactions: Vec<Vec<Row>>) {
    check_with_off_trie(
        transactions
            .into_iter()
            .map(|rows| (rows, OffTrie::default()))
            .collect(),
    );
}

/// Like [`check`], with the changes outside the index in each transaction too.
fn check_with_off_trie(transactions: Vec<Transaction>) {
    let state = ColViews::default();
    state.enable_contract_check();
    let build_state = state.clone();
    #[allow(clippy::type_complexity)]
    let (mut circuit, (inputs, output, output12, output4, output10, output5, output18)): (
        _,
        (
            TrieInputs,
            OutputHandle<OrdZSet<ViewTuple>>,
            OutputHandle<OrdZSet<ViewTuple12>>,
            OutputHandle<OrdZSet<ViewTuple4>>,
            OutputHandle<OrdZSet<ViewTuple10>>,
            OutputHandle<OrdZSet<ViewTuple5>>,
            OutputHandle<OrdZSet<ViewTuple18>>,
        ),
    ) = Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
        let (inputs, views) = view(circuit, build_state.clone());
        Ok((
            inputs,
            views.v3.expect("the tests build every view").output(),
            views.v12.expect("the tests build every view").output(),
            views.v4.expect("the tests build every view").output(),
            views.v10.expect("the tests build every view").output(),
            views.v5.expect("the tests build every view").output(),
            views.v18.expect("the tests build every view").output(),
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
    for (number, (rows, off_trie)) in transactions.into_iter().enumerate() {
        let (before, before12, before4, before10, before5, before18) = (
            model.view(),
            model.view12(),
            model.view4(),
            model.view10(),
            model.view5(),
            model.view18(),
        );
        model.apply(&rows);
        model.apply_off_trie(&off_trie);
        let (after, after12, after4, after10, after5, after18) = (
            model.view(),
            model.view12(),
            model.view4(),
            model.view10(),
            model.view5(),
            model.view18(),
        );

        let old = SpineSnapshot::with_batches(&factories, runs.clone());
        let dlt = Arc::new(build_batch(rows).unwrap());
        runs.push(dlt.clone());
        state.publish(old, dlt).unwrap();
        let collection = state.collect(Pass::Seek).unwrap();
        inputs.set(collection, off_trie_deltas(&off_trie));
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
        assert_eq!(
            rows_of(&output10.consolidate()),
            difference(&before10, &after10),
            "transaction {number}: V10"
        );
        assert_eq!(
            rows_of(&output5.consolidate()),
            difference(&before5, &after5),
            "transaction {number}: V5"
        );
        assert_eq!(
            rows_of(&output18.consolidate()),
            difference(&before18, &after18),
            "transaction {number}: V18"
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

/// `V18` has a row for each order with a line, whose sum follows the lines' quantities, and whose
/// other columns follow the customer's name and the order's total price; a sum-preserving change
/// leaves the view alone.
#[test]
fn v18_follows_quantities_prices_names_and_owners() {
    let transactions = vec![
        // An order with no line is no row.
        vec![
            named_customer(1, "ann", 1),
            named_customer(2, "bob", 1),
            priced_order(1, 10, 5_000, 1),
        ],
        vec![quantified(1, 10, 1, 300, 1), quantified(1, 10, 2, 500, 1)],
        // A line arrives, and one changes quantity.
        vec![
            quantified(1, 10, 3, 250, 1),
            quantified(1, 10, 2, 500, -1),
            quantified(1, 10, 2, 900, 1),
        ],
        // Two lines change and the sum stays.
        vec![
            quantified(1, 10, 1, 300, -1),
            quantified(1, 10, 1, 400, 1),
            quantified(1, 10, 2, 900, -1),
            quantified(1, 10, 2, 800, 1),
        ],
        // The price changes, and the customer is renamed.
        vec![
            priced_order(1, 10, 5_000, -1),
            priced_order(1, 10, 7_000, 1),
        ],
        vec![named_customer(1, "ann", -1), named_customer(1, "anne", 1)],
        // The order moves to customer 2 with its lines.
        vec![
            priced_order(1, 10, 7_000, -1),
            priced_order(2, 10, 7_000, 1),
            quantified(1, 10, 1, 400, -1),
            quantified(2, 10, 1, 400, 1),
            quantified(1, 10, 2, 800, -1),
            quantified(2, 10, 2, 800, 1),
            quantified(1, 10, 3, 250, -1),
            quantified(2, 10, 3, 250, 1),
        ],
        // The last line goes, then the order.
        vec![
            quantified(2, 10, 1, 400, -1),
            quantified(2, 10, 2, 800, -1),
            quantified(2, 10, 3, 250, -1),
        ],
        vec![priced_order(2, 10, 7_000, -1)],
    ];
    check(transactions.clone());
    let mut model = Model::default();
    model.apply(&transactions[0]);
    assert!(model.view18().is_empty(), "an order with no line is no row");
    model.apply(&transactions[1]);
    assert_eq!(model.view18().len(), 1);
    model.apply(&transactions[2]);
    model.apply(&transactions[3]);
    let sums: Vec<_> = model.view18().keys().map(|row| (row.5, row.6)).collect();
    assert_eq!(
        sums,
        [(
            SqlDecimal::new(1_450, 2).unwrap(),
            SqlDecimal::new(1_450, 2).unwrap()
        )]
    );
    for transaction in &transactions[4..7] {
        model.apply(transaction);
        assert_eq!(model.view18().len(), 1);
    }
    model.apply(&transactions[7]);
    assert!(model.view18().is_empty(), "the last line is gone");
}

/// The transactions of the `V10` tests. Nation 5 is BRAZIL and nation 6 is PERU. Order 10 is
/// customer 1's, with a returned line 1, a line 2 that is not returned, and a returned line 3.
fn v10_transactions() -> Vec<Transaction> {
    vec![
        // Nation arrives first, with the customers (customer 3's nation 7 has no row), before any
        // order or line.
        (
            vec![
                customer_in(1, "ann", 5, 1),
                customer_in(2, "bob", 6, 1),
                customer_in(3, "cat", 7, 1),
            ],
            nations_only(vec![(5, "BRAZIL", 1), (6, "PERU", 1)]),
        ),
        // Orders and lines arrive: only the returned lines of customers with a nation make rows.
        (
            vec![
                order(1, 10, 5, 1),
                flagged(1, 10, 1, 100, "R", 1),
                flagged(1, 10, 2, 200, "N", 1),
                flagged(1, 10, 3, 300, "R", 1),
                order(2, 20, 6, 1),
                flagged(2, 20, 1, 400, "R", 1),
                order(3, 30, 7, 1),
                flagged(3, 30, 1, 500, "R", 1),
            ],
            OffTrie::default(),
        ),
        // A line flips into R and another out of it: the circuit's σ keeps or drops each row.
        (
            vec![
                flagged(1, 10, 2, 200, "N", -1),
                flagged(1, 10, 2, 200, "R", 1),
                flagged(1, 10, 3, 300, "R", -1),
                flagged(1, 10, 3, 300, "N", 1),
            ],
            OffTrie::default(),
        ),
        // A returned line arrives on an existing order, and one that is not returned.
        (
            vec![
                flagged(2, 20, 2, 450, "R", 1),
                flagged(2, 20, 3, 460, "A", 1),
            ],
            OffTrie::default(),
        ),
        // A customer's own columns change (its name and address): every row of its orders is
        // replaced.
        (
            vec![customer_in(1, "ann", 5, -1), customer_in(1, "anna", 5, 1)],
            OffTrie::default(),
        ),
        // A customer's nation changes, which moves its rows from one nation to another.
        (
            vec![customer_in(2, "bob", 6, -1), customer_in(2, "bob", 5, 1)],
            OffTrie::default(),
        ),
        // A customer's nation changes to one that has no row, and back.
        (
            vec![customer_in(1, "anna", 5, -1), customer_in(1, "anna", 9, 1)],
            OffTrie::default(),
        ),
        (
            vec![customer_in(1, "anna", 9, -1), customer_in(1, "anna", 6, 1)],
            OffTrie::default(),
        ),
        // An order moves to another customer with its lines.
        (
            vec![
                order(2, 20, 6, -1),
                order(1, 20, 6, 1),
                flagged(2, 20, 1, 400, "R", -1),
                flagged(2, 20, 2, 450, "R", -1),
                flagged(2, 20, 3, 460, "A", -1),
                flagged(1, 20, 1, 400, "R", 1),
                flagged(1, 20, 2, 450, "R", 1),
                flagged(1, 20, 3, 460, "A", 1),
            ],
            OffTrie::default(),
        ),
        // An order is deleted with its lines kept, then arrives again.
        (vec![order(1, 20, 6, -1)], OffTrie::default()),
        (vec![order(1, 20, 6, 1)], OffTrie::default()),
        // An order and its lines are deleted.
        (
            vec![
                order(1, 10, 5, -1),
                flagged(1, 10, 1, 100, "R", -1),
                flagged(1, 10, 2, 200, "R", -1),
                flagged(1, 10, 3, 300, "N", -1),
            ],
            OffTrie::default(),
        ),
        (vec![], OffTrie::default()),
    ]
}

/// `V10` follows the returned lines, the customers' columns and nations, with Nation loaded
/// first. A fresh model of the same transactions is non-empty at some point and changes.
#[test]
fn v10_follows_returned_lines_customers_and_nations() {
    let transactions = v10_transactions();
    check_with_off_trie(transactions.clone());
    let mut model = Model::default();
    let mut populated = 0;
    for (rows, off_trie) in &transactions {
        model.apply(rows);
        model.apply_off_trie(off_trie);
        populated += usize::from(!model.view10().is_empty());
    }
    assert!(populated >= 8, "V10 is empty in too many transactions");
}

/// Nation and the first orders and lines arrive in one transaction: `ΔW ⋈ N⁺` reads the Nation
/// rows of the same transaction, because the integral includes the step's own delta.
#[test]
fn nation_arriving_with_the_first_lines_is_joined() {
    check_with_off_trie(vec![
        (
            vec![
                customer_in(1, "ann", 5, 1),
                order(1, 10, 5, 1),
                flagged(1, 10, 1, 100, "R", 1),
            ],
            nations_only(vec![(5, "BRAZIL", 1)]),
        ),
        (vec![flagged(1, 10, 2, 100, "R", 1)], OffTrie::default()),
    ]);
}

/// The transactions of the `V5` tests. Nations 5 (BRAZIL) and 6 (PERU) are in region 1 (AMERICA),
/// and nation 7 (CHILE) in region 2 (ASIA). Customer `k` is in nation `k + 4`. Order 10 is
/// customer 1's, order 20 customer 2's, and order 30 customer 3's.
fn v5_transactions() -> Vec<Transaction> {
    let loaded = OffTrie {
        nations: vec![(5, "BRAZIL", 1, 1), (6, "PERU", 1, 1), (7, "CHILE", 2, 1)],
        suppliers: vec![(100, 5, 1), (101, 6, 1)],
        regions: vec![(1, "AMERICA", 1), (2, "ASIA", 1)],
    };
    let supplier = |changes: Vec<SupplierChange>| OffTrie {
        suppliers: changes,
        ..OffTrie::default()
    };
    vec![
        // Nations, regions and suppliers arrive with the customers, before any order or line.
        (
            vec![
                customer_in(1, "ann", 5, 1),
                customer_in(2, "bob", 6, 1),
                customer_in(3, "cat", 7, 1),
            ],
            loaded,
        ),
        // Orders and lines. Line 10.1's supplier is in its customer's nation, so it is a row;
        // 10.2's supplier is in another nation, and 10.3's has no row. 20.1 is a row; 30.1's
        // supplier is in nation 5 but its customer is in nation 7.
        (
            vec![
                order(1, 10, 5, 1),
                supplied(1, 10, 1, 100, 100, 1),
                supplied(1, 10, 2, 200, 101, 1),
                supplied(1, 10, 3, 300, 102, 1),
                order(2, 20, 6, 1),
                supplied(2, 20, 1, 400, 101, 1),
                order(3, 30, 7, 1),
                supplied(3, 30, 1, 500, 100, 1),
            ],
            OffTrie::default(),
        ),
        // A supplier is inserted: `W⁻ ⋈ ΔS` joins the stored `W` of line 10.3.
        (vec![], supplier(vec![(102, 5, 1)])),
        // A supplier changes nation, so its lines leave and join other customers' rows: 100 moves
        // to PERU, which is customer 2's nation.
        (vec![], supplier(vec![(100, 5, -1), (100, 6, 1)])),
        // A supplier is deleted while lines still reference it.
        (vec![], supplier(vec![(101, 6, -1)])),
        // The supplier arrives again, in the same transaction as a line that it supplies.
        (
            vec![supplied(2, 20, 2, 450, 101, 1)],
            supplier(vec![(101, 6, 1)]),
        ),
        // A customer's nation changes: its lines' suppliers no longer match, or now do.
        (
            vec![customer_in(1, "ann", 5, -1), customer_in(1, "ann", 6, 1)],
            OffTrie::default(),
        ),
        // A customer's own columns change, which `V5` does not read: no rows change.
        (
            vec![customer_in(1, "ann", 6, -1), customer_in(1, "anna", 6, 1)],
            OffTrie::default(),
        ),
        // A line's supplier changes in place.
        (
            vec![
                supplied(2, 20, 2, 450, 101, -1),
                supplied(2, 20, 2, 450, 100, 1),
            ],
            OffTrie::default(),
        ),
        // An order moves to another customer with its lines.
        (
            vec![
                order(2, 20, 6, -1),
                order(1, 20, 6, 1),
                supplied(2, 20, 1, 400, 101, -1),
                supplied(2, 20, 2, 450, 100, -1),
                supplied(1, 20, 1, 400, 101, 1),
                supplied(1, 20, 2, 450, 100, 1),
            ],
            OffTrie::default(),
        ),
        // An order is deleted with its lines kept, then arrives again.
        (vec![order(1, 20, 6, -1)], OffTrie::default()),
        (vec![order(1, 20, 6, 1)], OffTrie::default()),
        // A supplier changes nation back, with the lines of several orders waiting in `W`.
        (vec![], supplier(vec![(100, 6, -1), (100, 5, 1)])),
        // An order and its lines are deleted.
        (
            vec![
                order(1, 10, 5, -1),
                supplied(1, 10, 1, 100, 100, -1),
                supplied(1, 10, 2, 200, 101, -1),
                supplied(1, 10, 3, 300, 102, -1),
            ],
            OffTrie::default(),
        ),
        (vec![], OffTrie::default()),
    ]
}

/// `V5` follows lines, suppliers, customers' nations, and moved and deleted orders, with Nation
/// and Region loaded first. The model's `V5` is non-empty in most transactions.
#[test]
fn v5_follows_suppliers_customers_and_nations() {
    let transactions = v5_transactions();
    check_with_off_trie(transactions.clone());
    let mut model = Model::default();
    let (mut populated, mut changed) = (0, 0);
    for (rows, off_trie) in &transactions {
        let before = model.view5();
        model.apply(rows);
        model.apply_off_trie(off_trie);
        populated += usize::from(!model.view5().is_empty());
        changed += usize::from(model.view5() != before);
    }
    assert!(populated >= 10, "V5 is empty in too many transactions");
    assert!(changed >= 10, "V5 changes in too few transactions");
}

/// A line whose supplier is in another nation than its customer is not a row, though the supplier
/// exists and the supplier's nation has a region.
#[test]
fn a_supplier_in_another_nation_is_filtered_out() {
    let mut model = Model::default();
    model.apply(&[
        customer_in(1, "ann", 5, 1),
        order(1, 10, 5, 1),
        supplied(1, 10, 1, 100, 100, 1),
    ]);
    model.apply_off_trie(&OffTrie {
        nations: vec![(5, "BRAZIL", 1, 1), (6, "PERU", 1, 1)],
        suppliers: vec![(100, 6, 1)],
        regions: vec![(1, "AMERICA", 1)],
    });
    assert!(model.view5().is_empty());
    model.apply_off_trie(&OffTrie {
        suppliers: vec![(100, 6, -1), (100, 5, 1)],
        ..OffTrie::default()
    });
    assert_eq!(model.view5().len(), 1);
}

/// The names of the clusters in a graph profile, with how many regions of each name enclose them:
/// `(name, regions that enclose it)`.
fn clusters_with_enclosing_regions(graph_json: &str) -> Vec<(String, Vec<String>)> {
    fn visit(
        cluster: &serde_json::Value,
        enclosing: &mut Vec<String>,
        found: &mut Vec<(String, Vec<String>)>,
    ) {
        let label = cluster["label"].as_str().expect("a cluster has a label");
        let name = label.split("\\l").next().unwrap_or(label);
        let name = name.split(" @ ").next().unwrap_or(name).to_owned();
        found.push((name.clone(), enclosing.clone()));
        enclosing.push(name);
        for node in cluster["nodes"].as_array().expect("a cluster has nodes") {
            if let Some(child) = node.get("Cluster") {
                visit(child, enclosing, found);
            }
        }
        enclosing.pop();
    }
    let graph: serde_json::Value = serde_json::from_str(graph_json).expect("graph JSON");
    let mut found = Vec::new();
    visit(&graph["nodes"], &mut Vec::new(), &mut found);
    found
}

/// The reconstructed graph holds exactly one trace of `w_s`, the integral inside `stored_w`: the
/// join with Supplier reuses it through DBSP's trace cache instead of building a second one. Its
/// other trace is Supplier's own (`shard_accumulate_trace`), and nothing stateful lies inside the
/// trie pipeline.
#[test]
fn the_graph_holds_one_trace_of_w_s() {
    let state = ColViews::default();
    let (mut circuit, _inputs) =
        Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
            let (inputs, views) = view(circuit, state.clone());
            views.v5.expect("the test builds every view").output();
            Ok(inputs)
        })
        .unwrap();
    let graph = circuit.graph_profile().unwrap().worker_graphs[0].to_json();
    let clusters = clusters_with_enclosing_regions(&graph);
    let named = |name: &str| -> Vec<&Vec<String>> {
        clusters
            .iter()
            .filter(|(cluster, _)| cluster == name)
            .map(|(_, enclosing)| enclosing)
            .collect()
    };

    // One integral of a stream, in `stored_w`: nothing else integrates into a trace.
    let integrals = named("shard_accumulate_integrate_trace");
    assert_eq!(integrals.len(), 1, "{integrals:?}");
    assert!(integrals[0].contains(&STORED_W_REGION.to_owned()));
    assert!(!integrals[0].contains(&TRIE_PIPELINE_REGION.to_owned()));
    assert!(named("accumulate_integrate_trace").is_empty());
    // The join with Supplier has one trace of its own, Supplier's; `w_s`'s is the integral above,
    // not a second `shard_accumulate_trace`.
    assert_eq!(named("shard_accumulate_trace").len(), 1);
    assert!(named("accumulate_trace").is_empty());
    for trace_name in [
        "shard_accumulate_integrate_trace",
        "shard_accumulate_trace",
        "accumulate_trace",
        "accumulate_integrate_trace",
        "integrate",
    ] {
        for enclosing in named(trace_name) {
            assert!(
                !enclosing.contains(&TRIE_PIPELINE_REGION.to_owned()),
                "{trace_name} inside the trie pipeline"
            );
        }
    }
    // Nation's and Region's integrals are stock `integrate`s above the boundary, and Nation's is
    // shared by `V10` and `V5`.
    assert_eq!(named("integrate").len(), 2);
    // Five snapshot-reader joins are the pipeline's: the chain's two, `V12`'s, `V4`'s and `V18`'s.
    assert_eq!(graph.matches("join_with_snapshot_readers").count(), 5);
}
