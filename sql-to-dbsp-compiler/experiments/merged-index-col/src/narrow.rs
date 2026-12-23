//! Each view's own narrow columns, taken out of the transaction's shared driving deltas and
//! shared partner reads. The tests and the driver's verification (which checks each reader against
//! a brute force over the references) use it; no measured path does.
//!
//! The transaction builds one `ΔC`, `ΔO`, and `ΔL` with the union of the views' columns
//! ([`crate::col_deltas`]). The reader and join tests are about one view at a time, so they ask
//! for that view's projection here, with the row types of the view's own joins. The circuit takes
//! the same columns out with `map_index`; a projection that makes two rows equal sums their
//! weights, as `from_tuples` does here.

use dbsp::{
    dynamic::DowncastTrait,
    trace::{BatchReader as DynamicBatchReader, Cursor, WithSnapshot},
    typed_batch::SpineSnapshot,
    typed_batch::{BatchReader, TypedBatch},
    utils::{Tup1, Tup2, Tup3, Tup4, Tup5, Tup6, Tup7},
    DBData, DynZWeight, OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use crate::{
    col_scan::{OrderNode, OrdersByNodeVector},
    col_views::{ColViews, Collection},
};

/// The order of each `(custkey, orderkey)` node as V12 reads it: `(o_orderpriority)`.
pub type OrderPriorityByNodeVector = OrdIndexedZSet<Tup2<i64, i64>, Tup1<SqlString>>;
/// A line item as V12 reads it:
/// `(l_linenumber, l_shipdate, l_commitdate, l_receiptdate, l_shipmode)`.
pub type Q12LineValue = Tup5<i32, Date, Date, Date, SqlString>;
pub type Q12LineitemVector = OrdIndexedZSet<Tup2<i64, i64>, Q12LineValue>;
/// The orders as V4 reads them: `(o_orderdate, o_orderpriority)`, which are `O⁺`'s own columns.
pub type OrdersVector = OrdersByNodeVector;
/// A line item as V4 reads it: `(l_linenumber, l_commitdate, l_receiptdate)`.
pub type Q4LineValue = Tup3<i32, Date, Date>;
pub type Q4LineitemVector = OrdIndexedZSet<Tup2<i64, i64>, Q4LineValue>;

/// V3's own columns: the customer's `c_mktsegment`.
pub type CustomerByCustkeyVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;
/// The orders as V3 reads them: `(orderkey, o_orderdate, o_shippriority)`.
pub type OrdersByCustkeyVector = OrdIndexedZSet<Tup1<i64>, Tup3<i64, Date, i32>>;
/// `J` as V3 reads it: `(c_mktsegment, o_orderdate, o_shippriority)`.
pub type JoinedByCustkeyOrderkeyVector = OrdIndexedZSet<Tup2<i64, i64>, Tup3<SqlString, Date, i32>>;
/// The lines as V3 reads them: `(l_linenumber, l_extendedprice, l_discount, l_shipdate)`.
pub type LineitemByCustkeyOrderkeyVector =
    OrdIndexedZSet<Tup2<i64, i64>, Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>>;

/// A customer's columns of Q10:
/// `(c_name, c_address, c_nationkey, c_phone, c_acctbal, c_comment)`.
pub type Q10Customer = Tup6<SqlString, SqlString, i64, SqlString, SqlDecimal<15, 2>, SqlString>;
/// A line's columns of Q10: `(l_linenumber, l_extendedprice, l_discount, l_returnflag)`.
pub type Q10Line = Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, SqlString>;
/// A row of `J = O ⋈ C` as Q10 reads it: the customer's columns, then `o_orderdate`.
pub type Q10Joined = Tup7<SqlString, SqlString, i64, SqlString, SqlDecimal<15, 2>, SqlString, Date>;
pub type Q10CustomerVector = OrdIndexedZSet<Tup1<i64>, Q10Customer>;
pub type Q10OrdersVector = OrdIndexedZSet<Tup1<i64>, Tup2<i64, Date>>;
pub type Q10JoinedVector = OrdIndexedZSet<Tup2<i64, i64>, Q10Joined>;
pub type Q10LineVector = OrdIndexedZSet<Tup2<i64, i64>, Q10Line>;

/// A customer's column of Q5: `(c_nationkey)`.
pub type Q5Customer = Tup1<i64>;
/// A line's columns of Q5: `(l_linenumber, l_extendedprice, l_discount, l_suppkey)`.
pub type Q5Line = Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, i64>;
pub type Q5CustomerVector = OrdIndexedZSet<Tup1<i64>, Q5Customer>;
pub type Q5OrdersVector = OrdIndexedZSet<Tup1<i64>, Tup2<i64, Date>>;
pub type Q5LineVector = OrdIndexedZSet<Tup2<i64, i64>, Q5Line>;
/// A row of `J = O ⋈ C` as Q5 reads it: `(c_nationkey, o_orderdate)`.
pub type Q5Joined = Tup2<i64, Date>;
pub type Q5JoinedVector = OrdIndexedZSet<Tup2<i64, i64>, Q5Joined>;

/// The rows of `batch` with nonzero weights.
pub fn rows<K: DBData, V: DBData>(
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

fn project<K: DBData, V: DBData, K2: DBData, V2: DBData>(
    batch: &impl BatchReader<Key = K, Val = V, DynR = DynZWeight, Time = ()>,
    row: impl Fn(&K, &V) -> (K2, V2),
) -> OrdIndexedZSet<K2, V2> {
    OrdIndexedZSet::from_tuples(
        (),
        rows(batch)
            .into_iter()
            .map(|(key, value, weight)| {
                let (key, value) = row(&key, &value);
                Tup2(Tup2(key, value), weight)
            })
            .collect(),
    )
}

/// Q3's driving deltas: the customer's `c_mktsegment`, the order's `(orderkey, o_orderdate,
/// o_shippriority)`, and the line's `(l_linenumber, l_extendedprice, l_discount, l_shipdate)`.
pub struct DrivingDeltas {
    pub customers: CustomerByCustkeyVector,
    pub orders: OrdersByCustkeyVector,
    pub lines: LineitemByCustkeyOrderkeyVector,
}

/// Q10's driving deltas.
pub struct Q10DrivingDeltas {
    pub customers: Q10CustomerVector,
    pub orders: Q10OrdersVector,
    pub lines: Q10LineVector,
}

/// Q5's driving deltas.
pub struct Q5DrivingDeltas {
    pub customers: Q5CustomerVector,
    pub orders: Q5OrdersVector,
    pub lines: Q5LineVector,
}

/// Q12's driving deltas: the order's `o_orderpriority` and the line's `Q12LineValue`.
pub struct Q12DrivingDeltas {
    pub orders: OrderPriorityByNodeVector,
    pub lines: Q12LineitemVector,
}

/// Q4's driving deltas: the order's `(o_orderdate, o_orderpriority)` and the line's
/// `Q4LineValue`.
pub struct Q4DrivingDeltas {
    pub orders: OrdersVector,
    pub lines: Q4LineitemVector,
    /// `ΔL` re-keyed by node with every column, which is what the circuit's join takes.
    pub circuit_lines: crate::col_scan::LinesByNodeVector,
}

/// The views' projections of a collection's shared driving deltas.
pub trait NarrowDeltas {
    fn q3(&self) -> DrivingDeltas;
    fn q10(&self) -> Q10DrivingDeltas;
    fn q5(&self) -> Q5DrivingDeltas;
    fn q12(&self) -> Q12DrivingDeltas;
    fn q4(&self) -> Q4DrivingDeltas;
}

impl NarrowDeltas for Collection {
    fn q3(&self) -> DrivingDeltas {
        let driving = &self.driving;
        DrivingDeltas {
            customers: project(&driving.customers, |key, value| {
                (*key, Tup1(value.0.clone()))
            }),
            orders: project(&driving.orders, |key, value| {
                (Tup1(key.0), Tup3(key.1, value.0, value.1))
            }),
            lines: project(&driving.lines, |key, value| {
                (Tup2(key.0, key.1), Tup4(key.2, value.0, value.1, value.2))
            }),
        }
    }

    fn q10(&self) -> Q10DrivingDeltas {
        let driving = &self.driving;
        Q10DrivingDeltas {
            customers: project(&driving.customers, |key, value| {
                (
                    *key,
                    Tup6(
                        value.1.clone(),
                        value.2.clone(),
                        value.3,
                        value.4.clone(),
                        value.5,
                        value.6.clone(),
                    ) as Q10Customer,
                )
            }),
            orders: project(&driving.orders, |key, value| {
                (Tup1(key.0), Tup2(key.1, value.0))
            }),
            lines: project(&driving.lines, |key, value| {
                (
                    Tup2(key.0, key.1),
                    Tup4(key.2, value.0, value.1, value.6.clone()) as Q10Line,
                )
            }),
        }
    }

    fn q5(&self) -> Q5DrivingDeltas {
        let driving = &self.driving;
        Q5DrivingDeltas {
            customers: project(&driving.customers, |key, value| (*key, Tup1(value.3))),
            orders: project(&driving.orders, |key, value| {
                (Tup1(key.0), Tup2(key.1, value.0))
            }),
            lines: project(&driving.lines, |key, value| {
                (
                    Tup2(key.0, key.1),
                    Tup4(key.2, value.0, value.1, value.7) as Q5Line,
                )
            }),
        }
    }

    fn q12(&self) -> Q12DrivingDeltas {
        let driving = &self.driving;
        Q12DrivingDeltas {
            orders: project(&driving.orders, |key, value| {
                (Tup2(key.0, key.1), Tup1(value.2.clone()))
            }),
            lines: project(&driving.lines, |key, value| {
                (
                    Tup2(key.0, key.1),
                    Tup5(key.2, value.2, value.3, value.4, value.5.clone()) as Q12LineValue,
                )
            }),
        }
    }

    fn q4(&self) -> Q4DrivingDeltas {
        let driving = &self.driving;
        Q4DrivingDeltas {
            orders: project(&driving.orders, |key, value| {
                (
                    Tup2(key.0, key.1),
                    Tup3(value.0, value.2.clone(), value.5.clone()),
                )
            }),
            lines: project(&driving.lines, |key, value| {
                (
                    Tup2(key.0, key.1),
                    Tup3(key.2, value.3, value.4) as Q4LineValue,
                )
            }),
            circuit_lines: project(&driving.lines, |key, value| {
                (
                    Tup2(key.0, key.1),
                    crate::col_deltas::line_row(key.2, value),
                )
            }),
        }
    }
}

/// A partner snapshot at the keys of `delta`, with each row taken to a view's own columns. A
/// shared reader's partner batch holds the rows that every consumer requested, and the join of one
/// view reads it at its own delta's keys only; this is that read, so a check or a test sees what
/// the view's join sees.
pub fn narrow_at<K: DBData, V: DBData, DV: DBData, K2: DBData, V2: DBData>(
    snapshot: &SpineSnapshot<OrdIndexedZSet<K, V>>,
    delta: &SpineSnapshot<OrdIndexedZSet<K, DV>>,
    row: impl Fn(&K, &V) -> (K2, V2),
) -> SpineSnapshot<OrdIndexedZSet<K2, V2>> {
    let keys: std::collections::BTreeSet<K> =
        rows(delta).into_iter().map(|(key, ..)| key).collect();
    let batch = OrdIndexedZSet::from_tuples(
        (),
        rows(snapshot)
            .into_iter()
            .filter(|(key, ..)| keys.contains(key))
            .map(|(key, value, weight)| {
                let (key, value) = row(&key, &value);
                Tup2(Tup2(key, value), weight)
            })
            .collect(),
    );
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

/// A partner snapshot with each row taken to a view's own columns.
pub fn narrow_snapshot<K: DBData, V: DBData, K2: DBData, V2: DBData>(
    snapshot: &SpineSnapshot<OrdIndexedZSet<K, V>>,
    row: impl Fn(&K, &V) -> (K2, V2),
) -> SpineSnapshot<OrdIndexedZSet<K2, V2>> {
    let batch = project(snapshot, row);
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

pub fn q3_customer(customer: &crate::col_deltas::CustomerColumns) -> Tup1<SqlString> {
    Tup1(customer.0.clone())
}

pub fn q3_joined(joined: &crate::q3::ChainJoined) -> Tup3<SqlString, Date, i32> {
    Tup3(joined.0 .0.clone(), joined.1 .0, joined.1 .1)
}

pub fn q3_line(
    line: &crate::col_deltas::LineRow,
) -> Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date> {
    Tup4(line.0, line.1, line.2, line.3)
}

pub fn q10_customer(customer: &crate::col_deltas::CustomerColumns) -> Q10Customer {
    Tup6(
        customer.1.clone(),
        customer.2.clone(),
        customer.3,
        customer.4.clone(),
        customer.5,
        customer.6.clone(),
    )
}

pub fn q10_joined(joined: &crate::q3::ChainJoined) -> Q10Joined {
    let customer = q10_customer(&joined.0);
    Tup7(
        customer.0,
        customer.1,
        customer.2,
        customer.3,
        customer.4,
        customer.5,
        joined.1 .0,
    )
}

pub fn q10_line(line: &crate::col_deltas::LineRow) -> Q10Line {
    Tup4(line.0, line.1, line.2, line.7.clone())
}

pub fn q5_customer(customer: &crate::col_deltas::CustomerColumns) -> Q5Customer {
    Tup1(customer.3)
}

pub fn q5_joined(joined: &crate::q3::ChainJoined) -> Q5Joined {
    Tup2(joined.0 .3, joined.1 .0)
}

pub fn q5_line(line: &crate::col_deltas::LineRow) -> Q5Line {
    Tup4(line.0, line.1, line.2, line.8)
}

/// The chain's partner reads as V3 reads them, with V3's own columns.
pub trait NarrowQ3 {
    fn customers_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<CustomerByCustkeyVector>, String>;
    fn orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<OrdersByCustkeyVector>, String>;
    fn joined_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<JoinedByCustkeyOrderkeyVector>, String>;
    fn lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<LineitemByCustkeyOrderkeyVector>, String>;
}

impl NarrowQ3 for ColViews {
    fn customers_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<CustomerByCustkeyVector>, String> {
        let after = self.chain_customers_after(delta)?;
        Ok(narrow_at(&after, delta, |key, value| {
            (*key, q3_customer(value))
        }))
    }

    fn orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<OrdersByCustkeyVector>, String> {
        let orders = self.chain_orders_before(delta)?;
        Ok(narrow_at(&orders, delta, |key, value| {
            (*key, Tup3(value.0, value.1, value.2))
        }))
    }

    fn joined_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<JoinedByCustkeyOrderkeyVector>, String> {
        let joined = self.chain_joined_orders_after(delta)?;
        Ok(narrow_at(&joined, delta, |key, value| {
            (*key, q3_joined(value))
        }))
    }

    fn lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<LineitemByCustkeyOrderkeyVector>, String> {
        let lines = self.lines_before(delta)?;
        Ok(narrow_at(&lines, delta, |key, value| {
            (*key, q3_line(value))
        }))
    }
}

/// The chain's partner reads as V10 reads them, with V10's own columns.
pub trait NarrowQ10 {
    fn q10_customers_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<Q10CustomerVector>, String>;
    fn q10_orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<Q10OrdersVector>, String>;
    fn q10_joined_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<Q10JoinedVector>, String>;
    fn q10_lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<Q10LineVector>, String>;
}

impl NarrowQ10 for ColViews {
    fn q10_customers_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<Q10CustomerVector>, String> {
        let after = self.chain_customers_after(delta)?;
        Ok(narrow_at(&after, delta, |key, value| {
            (*key, q10_customer(value))
        }))
    }

    fn q10_orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<Q10OrdersVector>, String> {
        let orders = self.chain_orders_before(delta)?;
        Ok(narrow_at(&orders, delta, |key, value| {
            (*key, Tup2(value.0, value.1))
        }))
    }

    fn q10_joined_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<Q10JoinedVector>, String> {
        let joined = self.chain_joined_orders_after(delta)?;
        Ok(narrow_at(&joined, delta, |key, value| {
            (*key, q10_joined(value))
        }))
    }

    fn q10_lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<Q10LineVector>, String> {
        let lines = self.lines_before(delta)?;
        Ok(narrow_at(&lines, delta, |key, value| {
            (*key, q10_line(value))
        }))
    }
}

/// The chain's partner reads as V5 reads them, with V5's own columns.
pub trait NarrowQ5 {
    fn q5_customers_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<Q5CustomerVector>, String>;
    fn q5_orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<Q5OrdersVector>, String>;
    fn q5_joined_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<Q5JoinedVector>, String>;
    fn q5_lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<Q5LineVector>, String>;
}

impl NarrowQ5 for ColViews {
    fn q5_customers_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<Q5CustomerVector>, String> {
        let after = self.chain_customers_after(delta)?;
        Ok(narrow_at(&after, delta, |key, value| {
            (*key, q5_customer(value))
        }))
    }

    fn q5_orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<Q5OrdersVector>, String> {
        let orders = self.chain_orders_before(delta)?;
        Ok(narrow_at(&orders, delta, |key, value| {
            (*key, Tup2(value.0, value.1))
        }))
    }

    fn q5_joined_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<Q5JoinedVector>, String> {
        let joined = self.chain_joined_orders_after(delta)?;
        Ok(narrow_at(&joined, delta, |key, value| {
            (*key, q5_joined(value))
        }))
    }

    fn q5_lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<Q5LineVector>, String> {
        let lines = self.lines_before(delta)?;
        Ok(narrow_at(&lines, delta, |key, value| {
            (*key, q5_line(value))
        }))
    }
}

/// Q10's predicate σ on a line as Q10 reads it (`l_returnflag = 'R'`).
pub fn q10_passes(line: &Q10Line) -> bool {
    line.3.str() == crate::q10::RETURNED
}

/// A line of the chain's union columns with only its return flag set, for testing a gate.
pub fn q10_line_to_row(returnflag: &str) -> crate::col_deltas::LineRow {
    crate::col_deltas::line_row(
        1,
        &crate::col_deltas::line_columns(&crate::LineitemByCustkeyOrderkeyLinenumberPayload {
            l_returnflag: returnflag.into(),
            ..crate::placeholder::lineitem()
        }),
    )
}

/// A line of the chain's union columns with its return flag and ship date (days since the Unix
/// epoch) set, for testing a gate of several predicates.
pub fn gate_line(returnflag: &str, shipdate_days: i32) -> crate::col_deltas::LineRow {
    crate::col_deltas::line_row(
        1,
        &crate::col_deltas::line_columns(&crate::LineitemByCustkeyOrderkeyLinenumberPayload {
            l_returnflag: returnflag.into(),
            l_shipdate: feldera_sqllib::Date::from_days(shipdate_days),
            ..crate::placeholder::lineitem()
        }),
    )
}

// ---- V12's and V4's reads of the shared readers `O⁺` and `L⁻` ----

pub fn q12_line(line: &crate::col_deltas::LineRow) -> Q12LineValue {
    Tup5(line.0, line.3, line.4, line.5, line.6.clone())
}

/// V12's partner reads, with V12's own columns, over the shared `O⁺` and `L⁻`.
pub trait NarrowQ12 {
    fn q12_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<OrderPriorityByNodeVector>, String>;
    fn q12_lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<Q12LineitemVector>, String>;
}

impl NarrowQ12 for ColViews {
    fn q12_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<OrderPriorityByNodeVector>, String> {
        let orders = self.orders_after(delta)?;
        Ok(narrow_at(&orders, delta, |key, value| {
            (*key, Tup1(value.1.clone()))
        }))
    }

    fn q12_lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<Q12LineitemVector>, String> {
        let lines = self.lines_before(delta)?;
        Ok(narrow_at(&lines, delta, |key, value| {
            (*key, q12_line(value))
        }))
    }
}

/// The rows of a reader's partner batch at the nodes that `requests` name: what one consumer of
/// a shared reader would have kept alone.
pub fn restrict_to_requests<V>(
    rows: Vec<(Tup2<i64, i64>, V, i64)>,
    requests: &[Vec<u8>],
) -> Vec<(Tup2<i64, i64>, V, i64)> {
    rows.into_iter()
        .filter(|(node, ..)| requests.contains(&crate::prefix_custkey_orderkey(node.0, node.1)))
        .collect()
}

/// Q12's predicate σ on a line as V12 reads it.
pub fn q12_passes(line: &Q12LineValue) -> bool {
    let (shipdate, commitdate, receiptdate) = (line.1, line.2, line.3);
    commitdate < receiptdate && shipdate < commitdate
}

/// V4's read of `O⁺` (its own columns are `O⁺`'s).
pub trait NarrowQ4 {
    fn q4_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<OrdersVector>, String>;
}

impl NarrowQ4 for ColViews {
    fn q4_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<OrdersVector>, String> {
        let orders = self.orders_after(delta)?;
        Ok(narrow_at(&orders, delta, |key, value| {
            (*key, value.clone())
        }))
    }
}

#[cfg(test)]
pub(crate) use crate::narrow_readers::*;
