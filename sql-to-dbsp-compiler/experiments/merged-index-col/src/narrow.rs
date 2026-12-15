//! Test support: each view's own narrow columns, taken out of the transaction's shared driving
//! deltas.
//!
//! The transaction builds one `ΔC`, `ΔO`, and `ΔL` with the union of the views' columns
//! ([`crate::col_deltas`]). The reader and join tests are about one view at a time, so they ask
//! for that view's projection here, with the row types of the view's own joins. The circuit takes
//! the same columns out with `map_index`; a projection that makes two rows equal sums their
//! weights, as `from_tuples` does here.

use dbsp::{
    dynamic::DowncastTrait,
    trace::{BatchReader as DynamicBatchReader, Cursor},
    typed_batch::BatchReader,
    utils::{Tup1, Tup2, Tup3, Tup4, Tup5, Tup6},
    DBData, DynZWeight, OrdIndexedZSet,
};

use crate::{
    col_views::Collection,
    q10::{self, Q10Customer, Q10Line},
    q12::{OrderPriorityByNodeVector, Q12LineValue, Q12LineitemVector},
    q3,
    q4::{OrdersVector, Q4LineValue, Q4LineitemVector},
};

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
    pub customers: q3::CustomerByCustkeyVector,
    pub orders: q3::OrdersByCustkeyVector,
    pub lines: q3::LineitemByCustkeyOrderkeyVector,
}

/// Q10's driving deltas.
pub struct Q10DrivingDeltas {
    pub customers: q10::CustomerByCustkeyVector,
    pub orders: q10::OrdersByCustkeyVector,
    pub lines: q10::LineitemByCustkeyOrderkeyVector,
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
}

/// The views' projections of a collection's shared driving deltas.
pub trait NarrowDeltas {
    fn q3(&self) -> DrivingDeltas;
    fn q10(&self) -> Q10DrivingDeltas;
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
                (Tup2(key.0, key.1), Tup2(value.0, value.2.clone()))
            }),
            lines: project(&driving.lines, |key, value| {
                (
                    Tup2(key.0, key.1),
                    Tup3(key.2, value.3, value.4) as Q4LineValue,
                )
            }),
        }
    }
}
