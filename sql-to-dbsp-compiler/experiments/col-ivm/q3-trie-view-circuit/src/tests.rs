//! The circuit against a brute-force join, over transactions that the generated circuit's
//! RF1/RF2-only readers could not take: a customer replaced, an order moved to another
//! customer with its lines, and lines added to and removed from existing orders. Each
//! transaction checks `V3`, `V12`, `V4`, `V10`, `V5`, `V18`, `V7`, `V8`, `V22` and `V13`: a line passes Q12's predicate, and is
//! late for Q4, if its line number is odd. `V10` is checked in the tests that give lines a return
//! flag and customers a nation, `V5` in the tests that also load suppliers and regions, and `V7`
//! and `V8` in the tests that give lines ship dates, orders dates, and load suppliers and parts
//! (the others leave those at their placeholders, so those views stay empty there).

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
    view, NationVector, OffTrieDeltas, PartVector, RegionVector, SupplierVector, TrieInputs, Tup12,
    ViewTuple, ViewTuple10, ViewTuple12, ViewTuple13, ViewTuple18, ViewTuple21, ViewTuple22,
    ViewTuple4, ViewTuple5, ViewTuple7, ViewTuple8, STORED_W_REGION, TRIE_PIPELINE_REGION,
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

/// An order of `V13`'s tests: with a comment.
fn commented_order(custkey: i64, orderkey: i64, comment: &str, weight: i64) -> Row {
    (
        Key::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyKey { custkey, orderkey }),
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_comment: comment.into(),
            ..merged_index_col::placeholder::orders()
        }),
        weight,
    )
}

/// A customer of `V22`'s tests: with a phone and a balance (in hundredths).
fn phoned_customer(custkey: i64, phone: &str, balance: i128, weight: i64) -> Row {
    (
        Key::CustomerByCustkey(CustomerByCustkeyKey { custkey }),
        Payload::CustomerByCustkey(CustomerByCustkeyPayload {
            c_phone: phone.into(),
            c_acctbal: SqlDecimal::new(balance, 2).unwrap(),
            ..merged_index_col::placeholder::customer()
        }),
        weight,
    )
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

/// A supplier's name in the tests: it follows its key and its nation, so a change of nation is
/// also a change of name.
fn supplier_name(suppkey: i64, nationkey: i64) -> SqlString {
    SqlString::from(format!("S{suppkey}-N{nationkey}"))
}

/// An order with a status of `V21`'s tests: `order`, with `o_orderstatus`.
fn statused(custkey: i64, orderkey: i64, status: &str, weight: i64) -> Row {
    let (key, payload, weight) = order(custkey, orderkey, 5, weight);
    let Payload::OrdersByCustkeyOrderkey(payload) = payload else {
        unreachable!("`order` builds an order")
    };
    (
        key,
        Payload::OrdersByCustkeyOrderkey(OrdersByCustkeyOrderkeyPayload {
            o_orderstatus: status.into(),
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

/// A change to Part: `(p_partkey, p_type, weight)`.
type PartChange = (i64, &'static str, i64);

/// A transaction's changes to the tables outside the index, which never reach it.
#[derive(Clone, Default)]
struct OffTrie {
    nations: Vec<NationChange>,
    suppliers: Vec<SupplierChange>,
    regions: Vec<RegionChange>,
    parts: Vec<PartChange>,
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

/// One joined `(customer, order, line)` of the model: the entries' payloads and the product of
/// their weights.
struct ChainEntry<'a> {
    custkey: i64,
    orderkey: i64,
    linenumber: i32,
    order: &'a OrdersByCustkeyOrderkeyPayload,
    customer: &'a CustomerByCustkeyPayload,
    line: &'a LineitemByCustkeyOrderkeyLinenumberPayload,
    weight: i64,
}

/// The index state after some transactions: the sum of their rows. This is the reference's
/// source of truth for `V3`.
#[derive(Default)]
struct Model {
    index: BTreeMap<(Key, Payload), i64>,
    nations: BTreeMap<(i64, &'static str, i64), i64>,
    suppliers: BTreeMap<(i64, i64), i64>,
    regions: BTreeMap<(i64, &'static str), i64>,
    parts: BTreeMap<(i64, &'static str), i64>,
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
        for (partkey, p_type, weight) in &changes.parts {
            *self.parts.entry((*partkey, *p_type)).or_default() += weight;
        }
        self.parts.retain(|_, weight| *weight != 0);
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

    /// Every `(customer, order, line)` of the model that joins, with the product of their weights.
    fn chain(&self) -> Vec<ChainEntry<'_>> {
        let mut chain = Vec::new();
        for ((line_key, line_payload), line_weight) in &self.index {
            let (
                Key::LineitemByCustkeyOrderkeyLinenumber(l),
                Payload::LineitemByCustkeyOrderkeyLinenumber(line),
            ) = (line_key, line_payload)
            else {
                continue;
            };
            for ((order_key, order_payload), order_weight) in &self.index {
                let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(order)) =
                    (order_key, order_payload)
                else {
                    continue;
                };
                if (o.custkey, o.orderkey) != (l.custkey, l.orderkey) {
                    continue;
                }
                for ((customer_key, customer_payload), customer_weight) in &self.index {
                    let (Key::CustomerByCustkey(c), Payload::CustomerByCustkey(customer)) =
                        (customer_key, customer_payload)
                    else {
                        continue;
                    };
                    if c.custkey == o.custkey {
                        chain.push(ChainEntry {
                            custkey: o.custkey,
                            orderkey: o.orderkey,
                            linenumber: l.linenumber,
                            order,
                            customer,
                            line,
                            weight: line_weight * order_weight * customer_weight,
                        });
                    }
                }
            }
        }
        chain
    }

    /// `V7 = σ(L) ⋈ O ⋈ C ⋈ S ⋈ N ⋈ N`: the lines shipped from 1995-01-01 (day 9131) to
    /// 1996-12-31 (day 9861), inclusive, with the supplier's and the customer's nations.
    fn view7(&self) -> BTreeMap<ViewTuple7, i64> {
        let mut result = BTreeMap::new();
        for entry in self.chain() {
            if !(9131..=9861).contains(&entry.line.l_shipdate.days()) {
                continue;
            }
            for ((suppkey, supplier_nation), supplier_weight) in &self.suppliers {
                if *suppkey != entry.line.l_suppkey {
                    continue;
                }
                for ((nation1, name1, _), weight1) in &self.nations {
                    for ((nation2, name2, _), weight2) in &self.nations {
                        if nation1 != supplier_nation || *nation2 != entry.customer.c_nationkey {
                            continue;
                        }
                        *result
                            .entry(Tup8::new(
                                entry.custkey,
                                entry.orderkey,
                                entry.linenumber,
                                SqlString::from(*name1),
                                SqlString::from(*name2),
                                entry.line.l_shipdate,
                                entry.line.l_extendedprice,
                                entry.line.l_discount,
                            ))
                            .or_default() += entry.weight * supplier_weight * weight1 * weight2;
                    }
                }
            }
        }
        result.retain(|_, weight| *weight != 0);
        result
    }

    /// `V8 = P ⋈ L ⋈ S ⋈ σ(O) ⋈ C ⋈ N ⋈ R ⋈ N`: the lines of orders placed from 1995-01-01 (day
    /// 9131) to 1996-12-31 (day 9861), inclusive, with the part's type, the customer's region and
    /// the supplier's nation.
    fn view8(&self) -> BTreeMap<ViewTuple8, i64> {
        let mut result = BTreeMap::new();
        for entry in self.chain() {
            if !(9131..=9861).contains(&entry.order.o_orderdate.days()) {
                continue;
            }
            for ((suppkey, supplier_nation), supplier_weight) in &self.suppliers {
                if *suppkey != entry.line.l_suppkey {
                    continue;
                }
                for ((partkey, p_type), part_weight) in &self.parts {
                    if *partkey != entry.line.l_partkey {
                        continue;
                    }
                    for ((customer_nation, _, regionkey), customer_nation_weight) in &self.nations {
                        if *customer_nation != entry.customer.c_nationkey {
                            continue;
                        }
                        for ((region_key, region_name), region_weight) in &self.regions {
                            if region_key != regionkey {
                                continue;
                            }
                            for ((nation, nation_name, _), nation_weight) in &self.nations {
                                if nation != supplier_nation {
                                    continue;
                                }
                                *result
                                    .entry(Tup9::new(
                                        entry.custkey,
                                        entry.orderkey,
                                        entry.linenumber,
                                        entry.order.o_orderdate,
                                        entry.line.l_extendedprice,
                                        entry.line.l_discount,
                                        SqlString::from(*p_type),
                                        SqlString::from(*region_name),
                                        SqlString::from(*nation_name),
                                    ))
                                    .or_default() += entry.weight
                                    * supplier_weight
                                    * part_weight
                                    * customer_nation_weight
                                    * region_weight
                                    * nation_weight;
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

    /// `V22 = C ▷ O`: each customer entry that no order entry names, as `(custkey, phone,
    /// balance)`, with the customer's weight. An order whose customer is missing names nobody.
    fn view22(&self) -> BTreeMap<ViewTuple22, i64> {
        let mut orders: BTreeMap<i64, i64> = BTreeMap::new();
        for ((key, _), weight) in &self.index {
            if let Key::OrdersByCustkeyOrderkey(o) = key {
                *orders.entry(o.custkey).or_default() += weight;
            }
        }
        let mut result = BTreeMap::new();
        for ((key, payload), weight) in &self.index {
            if let (Key::CustomerByCustkey(c), Payload::CustomerByCustkey(cp)) = (key, payload) {
                if orders.get(&c.custkey).copied().unwrap_or(0) == 0 {
                    *result
                        .entry(Tup3::new(c.custkey, cp.c_phone.clone(), cp.c_acctbal))
                        .or_default() += weight;
                }
            }
        }
        result.retain(|_, weight| *weight != 0);
        result
    }

    /// `V21`: each late line of a fulfilled order, with its supplier's name and nation, if its
    /// order has a line of another supplier and none of them is late. A late line is an odd line
    /// number (see `line`). A line whose supplier or whose supplier's nation is unknown has no row.
    fn view21(&self) -> BTreeMap<ViewTuple21, i64> {
        let mut result: BTreeMap<ViewTuple21, i64> = BTreeMap::new();
        for ((key, payload), order_weight) in &self.index {
            let (
                Key::OrdersByCustkeyOrderkey(order),
                Payload::OrdersByCustkeyOrderkey(order_payload),
            ) = (key, payload)
            else {
                continue;
            };
            if order_payload.o_orderstatus.str() != "F" {
                continue;
            }
            // The order's lines: `(linenumber, suppkey, late, weight)`.
            let lines: Vec<(i32, i64, bool, i64)> = self
                .index
                .iter()
                .filter_map(|((key, payload), weight)| match (key, payload) {
                    (
                        Key::LineitemByCustkeyOrderkeyLinenumber(k),
                        Payload::LineitemByCustkeyOrderkeyLinenumber(p),
                    ) if (k.custkey, k.orderkey) == (order.custkey, order.orderkey) => Some((
                        k.linenumber,
                        p.l_suppkey,
                        p.l_commitdate < p.l_receiptdate,
                        *weight,
                    )),
                    _ => None,
                })
                .collect();
            for &(linenumber, suppkey, late, line_weight) in &lines {
                let others = lines.iter().filter(|(_, other, ..)| *other != suppkey);
                let (n_other, late_other) = others.fold((0, 0), |(n, late_count), (_, _, l, w)| {
                    (n + w, late_count + i64::from(*l) * w)
                });
                if !late || n_other <= 0 || late_other != 0 {
                    continue;
                }
                for ((supplier, nationkey), supplier_weight) in &self.suppliers {
                    if *supplier != suppkey {
                        continue;
                    }
                    for ((nation, name, _), nation_weight) in &self.nations {
                        if nation == nationkey {
                            *result
                                .entry(Tup5::new(
                                    order.custkey,
                                    order.orderkey,
                                    linenumber,
                                    supplier_name(suppkey, *nationkey),
                                    SqlString::from(*name),
                                ))
                                .or_default() +=
                                order_weight * line_weight * supplier_weight * nation_weight;
                        }
                    }
                }
            }
        }
        result.retain(|_, weight| *weight != 0);
        result
    }

    /// `V13 = C ⟕ O`: each customer entry with each order entry that names it, as `(custkey,
    /// orderkey, comment)`, or with `NULL`s if no order does. An order whose customer is missing
    /// names nobody.
    fn view13(&self) -> BTreeMap<ViewTuple13, i64> {
        let mut orders: BTreeMap<i64, Vec<(i64, String, i64)>> = BTreeMap::new();
        for ((key, payload), weight) in &self.index {
            if let (Key::OrdersByCustkeyOrderkey(o), Payload::OrdersByCustkeyOrderkey(op)) =
                (key, payload)
            {
                orders.entry(o.custkey).or_default().push((
                    o.orderkey,
                    op.o_comment.str().to_string(),
                    *weight,
                ));
            }
        }
        let mut result = BTreeMap::new();
        for ((key, _), weight) in &self.index {
            if let Key::CustomerByCustkey(c) = key {
                let own: Vec<_> = orders
                    .get(&c.custkey)
                    .into_iter()
                    .flatten()
                    .filter(|(.., order_weight)| *order_weight != 0)
                    .collect();
                if own.is_empty() {
                    *result.entry(Tup3::new(c.custkey, None, None)).or_default() += weight;
                }
                for (orderkey, comment, order_weight) in own {
                    *result
                        .entry(Tup3::new(
                            c.custkey,
                            Some(*orderkey),
                            Some(comment.as_str().into()),
                        ))
                        .or_default() += weight * order_weight;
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
                    Tup2(
                        Tup2(
                            Tup1(*suppkey),
                            Tup2(*nationkey, supplier_name(*suppkey, *nationkey)),
                        ),
                        *weight,
                    )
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
        part: PartVector::from_tuples(
            (),
            changes
                .parts
                .iter()
                .map(|(partkey, p_type, weight)| {
                    Tup2(
                        Tup2(Tup1(*partkey), Tup1(SqlString::from(*p_type))),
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
    let (
        mut circuit,
        (
            inputs,
            output,
            output12,
            output4,
            output10,
            output5,
            output18,
            output7,
            output8,
            output22,
            output13,
            output21,
        ),
    ): (
        _,
        (
            TrieInputs,
            OutputHandle<OrdZSet<ViewTuple>>,
            OutputHandle<OrdZSet<ViewTuple12>>,
            OutputHandle<OrdZSet<ViewTuple4>>,
            OutputHandle<OrdZSet<ViewTuple10>>,
            OutputHandle<OrdZSet<ViewTuple5>>,
            OutputHandle<OrdZSet<ViewTuple18>>,
            OutputHandle<OrdZSet<ViewTuple7>>,
            OutputHandle<OrdZSet<ViewTuple8>>,
            OutputHandle<OrdZSet<ViewTuple22>>,
            OutputHandle<OrdZSet<ViewTuple13>>,
            OutputHandle<OrdZSet<ViewTuple21>>,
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
            views.v7.expect("the tests build every view").output(),
            views.v8.expect("the tests build every view").output(),
            views.v22.expect("the tests build every view").output(),
            views.v13.expect("the tests build every view").output(),
            views.v21.expect("the tests build every view").output(),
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
        let (
            before,
            before12,
            before4,
            before10,
            before5,
            before18,
            before7,
            before8,
            before22,
            before13,
            before21,
        ) = (
            model.view(),
            model.view12(),
            model.view4(),
            model.view10(),
            model.view5(),
            model.view18(),
            model.view7(),
            model.view8(),
            model.view22(),
            model.view13(),
            model.view21(),
        );
        model.apply(&rows);
        model.apply_off_trie(&off_trie);
        let (
            after,
            after12,
            after4,
            after10,
            after5,
            after18,
            after7,
            after8,
            after22,
            after13,
            after21,
        ) = (
            model.view(),
            model.view12(),
            model.view4(),
            model.view10(),
            model.view5(),
            model.view18(),
            model.view7(),
            model.view8(),
            model.view22(),
            model.view13(),
            model.view21(),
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
        assert_eq!(
            rows_of(&output7.consolidate()),
            difference(&before7, &after7),
            "transaction {number}: V7"
        );
        assert_eq!(
            rows_of(&output8.consolidate()),
            difference(&before8, &after8),
            "transaction {number}: V8"
        );
        assert_eq!(
            rows_of(&output22.consolidate()),
            difference(&before22, &after22),
            "transaction {number}: V22"
        );
        assert_eq!(
            rows_of(&output13.consolidate()),
            difference(&before13, &after13),
            "transaction {number}: V13"
        );
        assert_eq!(
            rows_of(&output21.consolidate()),
            difference(&before21, &after21),
            "transaction {number}: V21"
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

/// `V22` has a row for each customer that no order names, so a customer's first order removes
/// its row and its last order's deletion restores it; a second order, or the deletion of one of
/// two, changes nothing; a change of phone or balance replaces the row only while the customer has
/// no order; an order moves its owner's row; and an order that arrives before its customer keeps
/// the customer out when it arrives.
#[test]
fn v22_follows_first_and_last_orders_phones_balances_and_moves() {
    let transactions = vec![
        // Two customers with no order are two rows.
        vec![
            phoned_customer(1, "13-100", 1_000, 1),
            phoned_customer(2, "14-200", 2_000, 1),
        ],
        // The first order of customer 1: its row goes. A second changes nothing.
        vec![order(1, 10, 5, 1)],
        vec![order(1, 11, 5, 1)],
        // One of the two goes: the customer stays out. The last goes: it is back.
        vec![order(1, 10, 5, -1)],
        vec![order(1, 11, 5, -1)],
        // The phone of customer 2 changes (a row replaced), and, once it has an order, its balance
        // (nothing).
        vec![
            phoned_customer(2, "14-200", 2_000, -1),
            phoned_customer(2, "27-200", 2_000, 1),
        ],
        vec![order(2, 20, 5, 1), line(2, 20, 1, 100, 1)],
        vec![
            phoned_customer(2, "27-200", 2_000, -1),
            phoned_customer(2, "27-200", 2_500, 1),
        ],
        // The order moves to customer 1: customer 1 leaves and customer 2 returns.
        vec![
            order(2, 20, 5, -1),
            order(1, 20, 5, 1),
            line(2, 20, 1, 100, -1),
            line(1, 20, 1, 100, 1),
        ],
        // An order arrives before its customer, and the customer arrives: it stays out.
        vec![order(3, 30, 5, 1)],
        vec![phoned_customer(3, "15-300", 3_000, 1)],
        vec![order(3, 30, 5, -1)],
        // A customer and its only order go together.
        vec![order(1, 20, 5, -1), line(1, 20, 1, 100, -1)],
        vec![
            phoned_customer(1, "13-100", 1_000, -1),
            phoned_customer(2, "27-200", 2_500, -1),
        ],
    ];
    check(transactions.clone());
    let mut model = Model::default();
    let mut sizes = Vec::new();
    for transaction in &transactions {
        model.apply(transaction);
        sizes.push(model.view22().len());
    }
    assert_eq!(sizes, [2, 1, 1, 1, 2, 2, 1, 1, 1, 1, 1, 2, 3, 1]);
}

/// `V13` has a row for each order of a customer, and a padded row for a customer with none: a
/// customer's first order replaces the padded row and its last order's deletion restores it; a
/// second order adds a row; a changed comment replaces a row; a changed customer column changes
/// nothing; an order moves from one customer's rows to another's; and an order that arrives before
/// its customer enters with it.
#[test]
fn v13_follows_first_and_last_orders_comments_and_moves() {
    let transactions = vec![
        // Two customers with no order are two padded rows.
        vec![customer(1, "A", 1), customer(2, "B", 1)],
        // The first order of customer 1 replaces its padded row; a second adds a row.
        vec![commented_order(1, 10, "first", 1)],
        vec![commented_order(1, 11, "second", 1)],
        // One of the two goes, then the last, which restores the padded row.
        vec![commented_order(1, 10, "first", -1)],
        vec![commented_order(1, 11, "second", -1)],
        // A comment changes while the order stays.
        vec![commented_order(2, 20, "old", 1), line(2, 20, 1, 100, 1)],
        vec![
            commented_order(2, 20, "old", -1),
            commented_order(2, 20, "new", 1),
        ],
        // A customer column changes: no row of V13 does.
        vec![customer(2, "B", -1), customer(2, "C", 1)],
        // The order moves to customer 1: customer 1 gains a row and customer 2 is padded again.
        vec![
            commented_order(2, 20, "new", -1),
            commented_order(1, 20, "new", 1),
            line(2, 20, 1, 100, -1),
            line(1, 20, 1, 100, 1),
        ],
        // An order arrives before its customer and enters with it, and leaves before it does.
        vec![commented_order(3, 30, "early", 1)],
        vec![customer(3, "D", 1)],
        vec![commented_order(3, 30, "early", -1)],
        // A customer and its only order go together.
        vec![
            commented_order(1, 20, "new", -1),
            line(1, 20, 1, 100, -1),
            customer(1, "A", -1),
        ],
        vec![customer(2, "C", -1), customer(3, "D", -1)],
    ];
    check(transactions.clone());
    let mut model = Model::default();
    let mut sizes = Vec::new();
    for transaction in &transactions {
        model.apply(transaction);
        sizes.push(model.view13().len());
    }
    assert_eq!(sizes, [2, 2, 3, 2, 2, 2, 2, 2, 2, 2, 3, 3, 2, 0]);
}

/// The transactions of the `V10` tests. Nation 5 is BRAZIL and nation 6 is PERU. Order 10 is
/// customer 1's, with a returned line 1, a line 2 that is not returned, and a returned line 3.
/// The transactions of the `V21` tests. Order 10 of customer 1 starts alone with one late line of
/// supplier 100 (odd line numbers are late). Suppliers 100 and 101 and the nations 5 to 7 load
/// first; supplier 102 arrives later.
fn v21_transactions() -> Vec<Transaction> {
    vec![
        (Vec::new(), loaded_off_trie()),
        // One supplier alone: the order has no line of another supplier.
        (
            vec![statused(1, 10, "F", 1), supplied(1, 10, 1, 100, 100, 1)],
            OffTrie::default(),
        ),
        // A second supplier's on-time line: supplier 100's line enters.
        (vec![supplied(1, 10, 2, 100, 101, 1)], OffTrie::default()),
        // A late line of unknown supplier 102 makes the order fail, and 102 has no row.
        (vec![supplied(1, 10, 3, 100, 102, 1)], OffTrie::default()),
        // Supplier 102 arrives: still no row (supplier 100 is late for it and it for 100).
        (
            Vec::new(),
            OffTrie {
                suppliers: vec![(102, 7, 1)],
                ..OffTrie::default()
            },
        ),
        // The late line leaves: supplier 100's line is back.
        (vec![supplied(1, 10, 3, 100, 102, -1)], OffTrie::default()),
        // Supplier 100 moves to another nation, which changes its name and nation.
        (
            Vec::new(),
            OffTrie {
                suppliers: vec![(100, 5, -1), (100, 6, 1)],
                ..OffTrie::default()
            },
        ),
        // The order is no longer fulfilled, and then is again.
        (
            vec![statused(1, 10, "F", -1), statused(1, 10, "O", 1)],
            OffTrie::default(),
        ),
        (
            vec![statused(1, 10, "O", -1), statused(1, 10, "F", 1)],
            OffTrie::default(),
        ),
        // The order moves to customer 2 with its lines.
        (
            vec![
                statused(1, 10, "F", -1),
                supplied(1, 10, 1, 100, 100, -1),
                supplied(1, 10, 2, 100, 101, -1),
                statused(2, 10, "F", 1),
                supplied(2, 10, 1, 100, 100, 1),
                supplied(2, 10, 2, 100, 101, 1),
            ],
            OffTrie::default(),
        ),
        // Supplier 101 goes: no supplier known for the other line, but the other line's
        // existence is the index's, so supplier 100's line stays.
        (
            Vec::new(),
            OffTrie {
                suppliers: vec![(101, 6, -1)],
                ..OffTrie::default()
            },
        ),
        // Supplier 100's late line is deleted, and then the order.
        (vec![supplied(2, 10, 1, 100, 100, -1)], OffTrie::default()),
        (
            vec![statused(2, 10, "F", -1), supplied(2, 10, 2, 100, 101, -1)],
            OffTrie::default(),
        ),
    ]
}

/// `V21` follows the second supplier, a second late supplier, an unknown supplier that arrives, a
/// supplier's nation, the order's status, a moved order, and deletions.
#[test]
fn v21_follows_suppliers_late_lines_statuses_and_moves() {
    let transactions = v21_transactions();
    check_with_off_trie(transactions.clone());
    let mut model = Model::default();
    let (mut populated, mut changed) = (0, 0);
    for (rows, off_trie) in &transactions {
        let before = model.view21();
        model.apply(rows);
        model.apply_off_trie(off_trie);
        populated += usize::from(!model.view21().is_empty());
        changed += usize::from(model.view21() != before);
    }
    assert!(populated >= 6, "V21 is empty in too many transactions");
    assert!(changed >= 8, "V21 changes in too few transactions");
}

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
        ..OffTrie::default()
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
        ..OffTrie::default()
    });
    assert!(model.view5().is_empty());
    model.apply_off_trie(&OffTrie {
        suppliers: vec![(100, 6, -1), (100, 5, 1)],
        ..OffTrie::default()
    });
    assert_eq!(model.view5().len(), 1);
}

/// A line of `V7`'s and `V8`'s tests: `line`, with a supplier, a part and a ship date (in days
/// since the Unix epoch). Day 9131 is 1995-01-01 and day 9861 is 1996-12-31.
fn shipped(
    (custkey, orderkey, linenumber): (i64, i64, i32),
    price: i128,
    (suppkey, partkey): (i64, i64),
    shipdate_days: i32,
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
            l_partkey: partkey,
            l_shipdate: Date::from_days(shipdate_days),
            ..payload
        }),
        weight,
    )
}

/// The first and last day of Q7's and Q8's range, and the days just outside it.
const BEFORE_RANGE: i32 = 9130;
const FIRST_DAY: i32 = 9131;
const MID_RANGE: i32 = 9500;
const LAST_DAY: i32 = 9861;
const AFTER_RANGE: i32 = 9862;

/// The tables outside the index, loaded before any order: nations 5 (BRAZIL) and 6 (PERU) in
/// region 1 (AMERICA), 7 (CHILE) in region 2 (ASIA); suppliers 100 in nation 5 and 101 in nation
/// 6; parts 1 and 2.
fn loaded_off_trie() -> OffTrie {
    OffTrie {
        nations: vec![(5, "BRAZIL", 1, 1), (6, "PERU", 1, 1), (7, "CHILE", 2, 1)],
        suppliers: vec![(100, 5, 1), (101, 6, 1)],
        regions: vec![(1, "AMERICA", 1), (2, "ASIA", 1)],
        parts: vec![(1, "STEEL", 1), (2, "BRASS", 1)],
    }
}

/// The transactions of the `V7` tests. Customer `k` is in nation `k + 4` (ann 5, bob 6, cat 7).
/// Order 10 is customer 1's, 20 customer 2's, 30 customer 3's. Every line passes a view's join
/// unless its ship date, its supplier or its order says otherwise.
fn v7_transactions() -> Vec<Transaction> {
    let supplier = |changes: Vec<SupplierChange>| OffTrie {
        suppliers: changes,
        ..OffTrie::default()
    };
    vec![
        (
            vec![
                customer_in(1, "ann", 5, 1),
                customer_in(2, "bob", 6, 1),
                customer_in(3, "cat", 7, 1),
            ],
            loaded_off_trie(),
        ),
        // Lines on the edges of the range: 10.1 and 10.2 are in it (first and last day), 10.3 and
        // 10.4 just outside, 20.1 is in the middle, and 30.1's supplier has no row.
        (
            vec![
                order(1, 10, 5, 1),
                shipped((1, 10, 1), 100, (100, 1), FIRST_DAY, 1),
                shipped((1, 10, 2), 200, (101, 1), LAST_DAY, 1),
                shipped((1, 10, 3), 300, (100, 1), BEFORE_RANGE, 1),
                shipped((1, 10, 4), 400, (100, 1), AFTER_RANGE, 1),
                order(2, 20, 6, 1),
                shipped((2, 20, 1), 500, (101, 2), MID_RANGE, 1),
                order(3, 30, 7, 1),
                shipped((3, 30, 1), 600, (102, 1), MID_RANGE, 1),
            ],
            OffTrie::default(),
        ),
        // A supplier arrives: `W_s⁻ ⋈ ΔS` joins the stored line 30.1.
        (vec![], supplier(vec![(102, 7, 1)])),
        // A supplier changes nation: its lines' supplier nation changes.
        (vec![], supplier(vec![(100, 5, -1), (100, 7, 1)])),
        // A line's ship date moves out of the range and another's into it.
        (
            vec![
                shipped((1, 10, 1), 100, (100, 1), FIRST_DAY, -1),
                shipped((1, 10, 1), 100, (100, 1), BEFORE_RANGE, 1),
                shipped((1, 10, 3), 300, (100, 1), BEFORE_RANGE, -1),
                shipped((1, 10, 3), 300, (100, 1), LAST_DAY, 1),
            ],
            OffTrie::default(),
        ),
        // A line arrives in the same transaction as the supplier it needs.
        (
            vec![shipped((2, 20, 2), 700, (103, 1), MID_RANGE, 1)],
            supplier(vec![(103, 6, 1)]),
        ),
        // A customer changes nation.
        (
            vec![customer_in(2, "bob", 6, -1), customer_in(2, "bob", 5, 1)],
            OffTrie::default(),
        ),
        // A supplier is deleted while lines reference it.
        (vec![], supplier(vec![(101, 6, -1)])),
        // An order moves to another customer with its lines.
        (
            vec![
                order(2, 20, 6, -1),
                order(1, 20, 6, 1),
                shipped((2, 20, 1), 500, (101, 2), MID_RANGE, -1),
                shipped((2, 20, 2), 700, (103, 1), MID_RANGE, -1),
                shipped((1, 20, 1), 500, (101, 2), MID_RANGE, 1),
                shipped((1, 20, 2), 700, (103, 1), MID_RANGE, 1),
            ],
            OffTrie::default(),
        ),
        // The supplier arrives again, and an order is deleted with its lines.
        (
            vec![
                order(1, 10, 5, -1),
                shipped((1, 10, 2), 200, (101, 1), LAST_DAY, -1),
            ],
            supplier(vec![(101, 6, 1)]),
        ),
        (vec![], OffTrie::default()),
    ]
}

/// `V7` follows ship dates on the edges of the range, suppliers (their arrival, nation and
/// deletion), customers' nations and moved or deleted orders.
#[test]
fn v7_follows_ship_dates_suppliers_and_nations() {
    let transactions = v7_transactions();
    check_with_off_trie(transactions.clone());
    let mut model = Model::default();
    let (mut populated, mut changed) = (0, 0);
    for (rows, off_trie) in &transactions {
        let before = model.view7();
        model.apply(rows);
        model.apply_off_trie(off_trie);
        populated += usize::from(!model.view7().is_empty());
        changed += usize::from(model.view7() != before);
    }
    assert!(populated >= 8, "V7 is empty in too many transactions");
    assert!(changed >= 8, "V7 changes in too few transactions");
}

/// The range of `V7` is inclusive on both ends, and a line outside it is not a row.
#[test]
fn v7_keeps_the_first_and_last_day_and_drops_the_days_beside_them() {
    let mut model = Model::default();
    model.apply(&[customer_in(1, "ann", 5, 1), order(1, 10, 5, 1)]);
    model.apply_off_trie(&loaded_off_trie());
    for (linenumber, day) in [
        (1, BEFORE_RANGE),
        (2, FIRST_DAY),
        (3, LAST_DAY),
        (4, AFTER_RANGE),
    ] {
        model.apply(&[shipped((1, 10, linenumber), 100, (100, 1), day, 1)]);
    }
    let linenumbers: Vec<i32> = model.view7().keys().map(|row| row.2).collect();
    assert_eq!(linenumbers, [2, 3]);
}

/// The transactions of the `V8` tests, over the tables of [`loaded_off_trie`]. Customer `k` is in
/// nation `k + 4`. Orders carry the dates that `V8` filters on.
fn v8_transactions() -> Vec<Transaction> {
    let off_trie = |supplier: Vec<SupplierChange>, parts: Vec<PartChange>| OffTrie {
        suppliers: supplier,
        parts,
        ..OffTrie::default()
    };
    vec![
        (
            vec![
                customer_in(1, "ann", 5, 1),
                customer_in(2, "bob", 6, 1),
                customer_in(3, "cat", 7, 1),
            ],
            loaded_off_trie(),
        ),
        // Order 10 (customer 1) is in the range's first day, 20 in its last, 30 on the days
        // outside it, 40 before it. Lines have a supplier and a part, or one that has no row.
        (
            vec![
                order(1, 10, FIRST_DAY, 1),
                shipped((1, 10, 1), 100, (100, 1), 30, 1),
                shipped((1, 10, 2), 150, (101, 2), 30, 1),
                shipped((1, 10, 3), 170, (100, 9), 30, 1),
                order(2, 20, LAST_DAY, 1),
                shipped((2, 20, 1), 200, (101, 2), 30, 1),
                order(3, 30, AFTER_RANGE, 1),
                shipped((3, 30, 1), 300, (100, 1), 30, 1),
                order(3, 40, BEFORE_RANGE, 1),
                shipped((3, 40, 1), 400, (100, 1), 30, 1),
            ],
            OffTrie::default(),
        ),
        // A part arrives: `W_p⁻ ⋈ ΔP` joins the stored line 10.3.
        (vec![], off_trie(vec![], vec![(9, "TIN", 1)])),
        // A part changes its type.
        (
            vec![],
            off_trie(vec![], vec![(1, "STEEL", -1), (1, "COPPER", 1)]),
        ),
        // A supplier changes nation: `W_s⁻ ⋈ ΔS` changes `W_p`'s stored rows, then the view.
        (vec![], off_trie(vec![(100, 5, -1), (100, 7, 1)], vec![])),
        // A part is deleted while lines reference it, then arrives with the supplier of a new line.
        (vec![], off_trie(vec![], vec![(2, "BRASS", -1)])),
        (
            vec![shipped((2, 20, 2), 250, (104, 2), 30, 1)],
            off_trie(vec![(104, 6, 1)], vec![(2, "BRASS", 1)]),
        ),
        // An order's date moves into the range and another's out of it.
        (
            vec![
                order(3, 30, AFTER_RANGE, -1),
                order(3, 30, MID_RANGE, 1),
                order(1, 10, FIRST_DAY, -1),
                order(1, 10, BEFORE_RANGE, 1),
            ],
            OffTrie::default(),
        ),
        // A customer changes nation, and so region.
        (
            vec![customer_in(3, "cat", 7, -1), customer_in(3, "cat", 5, 1)],
            OffTrie::default(),
        ),
        // A line changes part and supplier in place.
        (
            vec![
                shipped((2, 20, 1), 200, (101, 2), 30, -1),
                shipped((2, 20, 1), 200, (100, 1), 30, 1),
            ],
            OffTrie::default(),
        ),
        // An order and its lines are deleted.
        (
            vec![
                order(2, 20, LAST_DAY, -1),
                shipped((2, 20, 1), 200, (100, 1), 30, -1),
                shipped((2, 20, 2), 250, (104, 2), 30, -1),
            ],
            OffTrie::default(),
        ),
        (vec![], OffTrie::default()),
    ]
}

/// `V8` follows order dates on the edges of the range, parts and suppliers (their arrival,
/// change and deletion), customers' nations and deleted orders.
#[test]
fn v8_follows_order_dates_parts_suppliers_and_nations() {
    let transactions = v8_transactions();
    check_with_off_trie(transactions.clone());
    let mut model = Model::default();
    let (mut populated, mut changed) = (0, 0);
    for (rows, off_trie) in &transactions {
        let before = model.view8();
        model.apply(rows);
        model.apply_off_trie(off_trie);
        populated += usize::from(!model.view8().is_empty());
        changed += usize::from(model.view8() != before);
    }
    assert!(populated >= 8, "V8 is empty in too many transactions");
    assert!(changed >= 8, "V8 changes in too few transactions");
}

/// The range of `V8` is inclusive on both ends, on the order's date.
#[test]
fn v8_keeps_the_first_and_last_day_and_drops_the_days_beside_them() {
    let mut model = Model::default();
    model.apply(&[customer_in(1, "ann", 5, 1)]);
    model.apply_off_trie(&loaded_off_trie());
    for (orderkey, day) in [
        (1, BEFORE_RANGE),
        (2, FIRST_DAY),
        (3, LAST_DAY),
        (4, AFTER_RANGE),
    ] {
        model.apply(&[
            order(1, orderkey, day, 1),
            shipped((1, orderkey, 1), 100, (100, 1), 30, 1),
        ]);
    }
    let orderkeys: Vec<i64> = model.view8().keys().map(|row| row.1).collect();
    assert_eq!(orderkeys, [2, 3]);
}

/// All three stored `W`s hold one trace each in `stored_w`. `W_s` serves V5, V7 and V8 and `W_p` is V8's:
/// each is an integral built once and reused by the joins that read it, so the graph holds two
/// integrals, two partner traces (Supplier's and Part's), and nothing stateful inside the trie
/// pipeline.
fn assert_stored_w_traces(graph_json: &str, integrals: usize, partner_traces: usize) {
    let clusters = clusters_with_enclosing_regions(graph_json);
    let named = |name: &str| -> Vec<&Vec<String>> {
        clusters
            .iter()
            .filter(|(cluster, _)| cluster == name)
            .map(|(_, enclosing)| enclosing)
            .collect()
    };
    // The integrals of streams, all in `stored_w`: nothing else integrates into a trace.
    let found = named("shard_accumulate_integrate_trace");
    assert_eq!(found.len(), integrals, "{found:?}");
    for enclosing in found {
        assert!(enclosing.contains(&STORED_W_REGION.to_owned()));
        assert!(!enclosing.contains(&TRIE_PIPELINE_REGION.to_owned()));
    }
    assert!(named("accumulate_integrate_trace").is_empty());
    // A join has one trace of its own for each partner (Supplier's, Part's); a stored `W`'s is
    // the integral above, not a second `shard_accumulate_trace`.
    assert_eq!(named("shard_accumulate_trace").len(), partner_traces);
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

/// The graph of the circuit built with every view.
fn full_graph() -> String {
    let state = ColViews::default();
    let (mut circuit, _inputs) =
        Runtime::init_circuit(CircuitConfig::with_workers(1), move |circuit| {
            Ok(view(circuit, state.clone()).0)
        })
        .unwrap();
    let graph = circuit.graph_profile().unwrap().worker_graphs[0].to_json();
    circuit.kill().unwrap();
    graph
}

/// The reconstructed graph holds exactly one trace of `w_s`, the integral inside `stored_w`, though
/// V5, V7 and V8 all join Supplier through it: `shared_pipeline_output` hands each view the one
/// stored `W`, and its partner-change join reads that trace; no view builds a second integral or a
/// second trace of Supplier. The circuit has two integrals (`w_s` and `w_p`, see
/// [`the_graph_holds_one_trace_of_w_p`]), and Supplier's and Part's own traces.
#[test]
fn the_graph_holds_one_trace_of_w_s() {
    let graph = full_graph();
    // Three views joined to Supplier, and one `W_s`: two integrals in all, not four.
    assert_stored_w_traces(&graph, 3, 2);
    // Each stored `W` is read once, as the delayed trace of the join of a partner's changes with
    // it (`W_s⁻ ⋈ ΔS` for V5, V7 and V8 together, `W_p⁻ ⋈ ΔP` for V8, V21's own `W⁻ ⋈ ΔS`), not
    // once for each view. V21's join reuses Supplier's trace.
    assert_eq!(graph.matches("AccumulateDelayTrace").count(), 3);
    // Nation's and Region's integrals are stock `integrate`s above the boundary, and Nation's is
    // shared by `V10`, `V5`, `V7` and `V8`.
    let clusters = clusters_with_enclosing_regions(&graph);
    assert_eq!(
        clusters
            .iter()
            .filter(|(name, _)| name == "integrate")
            .count(),
        2
    );
    // Ten snapshot-reader joins are the pipeline's: the chain's two, `V12`'s, `V4`'s, `V18`'s,
    // the left joins of `V22` and `V13`, and `V21`'s three (`LO`, `PL` and the final `EA ⋈ LO`).
    assert_eq!(graph.matches("join_with_snapshot_readers").count(), 10);
}

/// V8's second stored `W`, `w_p` (its Supplier join's output by `l_partkey`), is one integral in a
/// `stored_w` region of its own, which Part's join reuses, and Part has one trace of its own.
#[test]
fn the_graph_holds_one_trace_of_w_p() {
    let graph = full_graph();
    let clusters = clusters_with_enclosing_regions(&graph);
    let stored_regions = clusters
        .iter()
        .filter(|(name, _)| name == STORED_W_REGION)
        .count();
    // `w_s`'s region, `w_p`'s and V21's.
    assert_eq!(stored_regions, 3);
    // Each region holds one integral; the partner traces (Supplier's and Part's) lie outside.
    assert_stored_w_traces(&graph, stored_regions, 2);
    for (name, enclosing) in &clusters {
        if name == "shard_accumulate_trace" {
            assert!(!enclosing.contains(&STORED_W_REGION.to_owned()));
        }
    }
}
