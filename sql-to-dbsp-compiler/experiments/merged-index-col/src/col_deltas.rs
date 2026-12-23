//! The driving deltas of one COL transaction: one for each relation, shared by every view.
//!
//! The views of COL's one scan used to build a copy of `ΔC`, `ΔO`, and `ΔL` each, projected to
//! the view's own columns. They now share one copy ([view-sharing.md](
//! ../../../docs/design/merged-index/view-sharing.md)): each delta is keyed by the row's full
//! trie path and carries the union of the columns that any view reads, as native mode's one
//! `Orders`-by-orderkey trace does. A view takes its columns out in the circuit, and a join on a
//! key prefix re-keys the delta there (`map_index`, stateless).
//!
//! | Delta | Key | Value: the columns of the views that read them |
//! | --- | --- | --- |
//! | `ΔC` | `(custkey)` | `c_mktsegment` (V3); `c_name`, `c_address`, `c_phone`, `c_acctbal`, `c_comment` (V10); `c_nationkey` (V10, V5, V7, V8) |
//! | `ΔO` | `(custkey, orderkey)` | `o_orderdate` (V3, V4, V10, V8); `o_shippriority` (V3); `o_orderpriority` (V12, V4); `o_totalprice` (V18); `o_comment` (V13) |
//! | `ΔL` | `(custkey, orderkey, linenumber)` | `l_extendedprice`, `l_discount` (V3, V10, V5); `l_shipdate` (V3, V12, V7); `l_commitdate`, `l_receiptdate` (V12, V4); `l_shipmode` (V12); `l_returnflag` (V10); `l_suppkey` (V5, V7, V8); `l_partkey` (V8) |
//!
//! The union is static: it does not narrow for a subset of the views, as native's view tables in
//! `q3.sql` do not.
//!
//! A delta's definition ([`CustomersDriving`] and its siblings) is a
//! [`RequestSource`](dbsp::trace::merged_index::RequestSource): it names the stream that drives
//! it and unfolds an entry into a row. The deltas are not the readers': each reader keeps the
//! requests of its own sources, and the build after the scan fills the three deltas once.

use dbsp::{
    trace::merged_index::{Delta, DeltaSink, DrivingDelta, RequestSource},
    utils::{Tup1, Tup10, Tup2, Tup3, Tup6, Tup7},
    OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use crate::{
    CustomerByCustkeyPayload, CustomerOrdersLineitemDefinition as Definition, Key,
    LineitemByCustkeyOrderkeyLinenumberPayload, Payload, INDEX_ID_CUSTOMER_BY_CUSTKEY,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

// DBSP's tuples stop at ten columns, and a line row, the line number with the columns below,
// has eleven since V8 reads `l_partkey`. Declared here as the hand-written circuit declares its
// `Tup12`; the macro expands to paths in `dbsp` and `rkyv`.
feldera_macros::declare_tuple! {
    Tup11<T0, T1, T2, T3, T4, T5, T6, T7, T8, T9, T10>
}

/// The columns of a customer that some view reads: `(c_mktsegment, c_name, c_address,
/// c_nationkey, c_phone, c_acctbal, c_comment)`.
pub type CustomerColumns =
    Tup7<SqlString, SqlString, SqlString, i64, SqlString, SqlDecimal<15, 2>, SqlString>;

/// The columns of an order below its keys that some view reads: `(o_orderdate, o_shippriority,
/// o_orderpriority, o_totalprice, o_comment, o_orderstatus)`. A column a further view adds goes
/// last, so the positions of the others stay.
pub type OrderColumns = Tup6<Date, i32, SqlString, SqlDecimal<15, 2>, SqlString, SqlString>;

/// The columns of a line item below its keys that some view reads: `(l_extendedprice,
/// l_discount, l_shipdate, l_commitdate, l_receiptdate, l_shipmode, l_returnflag, l_suppkey,
/// l_quantity, l_partkey)`. A column a further view adds goes last, so the positions of the others
/// stay. DBSP's tuples hold ten columns at most, so a further view's column needs a wider type.
pub type LineColumns = Tup10<
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
    Date,
    Date,
    Date,
    SqlString,
    SqlString,
    i64,
    SqlDecimal<15, 2>,
    i64,
>;
/// A line item as the readers of the node `(custkey, orderkey)` hold it: its number first, since
/// the rows of one node must stay strictly ascending, then [`LineColumns`].
pub type LineRow = Tup11<
    i32,
    SqlDecimal<15, 2>,
    SqlDecimal<4, 2>,
    Date,
    Date,
    Date,
    SqlString,
    SqlString,
    i64,
    SqlDecimal<15, 2>,
    i64,
>;

/// `ΔC`, indexed by `custkey`.
pub type CustomerDeltaVector = OrdIndexedZSet<Tup1<i64>, CustomerColumns>;
/// `ΔO`, indexed by `(custkey, orderkey)`.
pub type OrderDeltaVector = OrdIndexedZSet<Tup2<i64, i64>, OrderColumns>;
/// `ΔL`, indexed by `(custkey, orderkey, linenumber)`.
pub type LineDeltaVector = OrdIndexedZSet<Tup3<i64, i64, i32>, LineColumns>;

/// The line item as [`LineRow`] from the key's line number and the columns of `ΔL`.
pub fn line_row(linenumber: i32, columns: &LineColumns) -> LineRow {
    Tup11(
        linenumber,
        columns.0,
        columns.1,
        columns.2,
        columns.3,
        columns.4,
        columns.5.clone(),
        columns.6.clone(),
        columns.7,
        columns.8,
        columns.9,
    )
}

/// The [`CustomerColumns`] of a customer's payload.
pub fn customer_columns(payload: &CustomerByCustkeyPayload) -> CustomerColumns {
    Tup7(
        payload.c_mktsegment.clone(),
        payload.c_name.clone(),
        payload.c_address.clone(),
        payload.c_nationkey,
        payload.c_phone.clone(),
        payload.c_acctbal,
        payload.c_comment.clone(),
    )
}

/// The [`LineColumns`] of a line item's payload.
pub fn line_columns(payload: &LineitemByCustkeyOrderkeyLinenumberPayload) -> LineColumns {
    Tup10(
        payload.l_extendedprice,
        payload.l_discount,
        payload.l_shipdate,
        payload.l_commitdate,
        payload.l_receiptdate,
        payload.l_shipmode.clone(),
        payload.l_returnflag.clone(),
        payload.l_suppkey,
        payload.l_quantity,
        payload.l_partkey,
    )
}

/// The source of `ΔC`: the Customer stream.
pub struct CustomersDriving;

impl RequestSource for CustomersDriving {
    type Index = Definition;
    type DeltaKey = Tup1<i64>;
    type DeltaVal = CustomerColumns;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_CUSTOMER_BY_CUSTKEY);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        match (key, payload) {
            (Key::CustomerByCustkey(key), Payload::CustomerByCustkey(payload)) => {
                Ok((Tup1(key.custkey), customer_columns(payload)))
            }
            other => Err(format!("expected a Customer entry, found {other:?}")),
        }
    }
}

/// The source of `ΔO`: the Orders stream.
pub struct OrdersDriving;

impl RequestSource for OrdersDriving {
    type Index = Definition;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = OrderColumns;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        match (key, payload) {
            (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
                Tup2(key.custkey, key.orderkey),
                Tup6(
                    payload.o_orderdate,
                    payload.o_shippriority,
                    payload.o_orderpriority.clone(),
                    payload.o_totalprice,
                    payload.o_comment.clone(),
                    payload.o_orderstatus.clone(),
                ),
            )),
            other => Err(format!("expected an Orders entry, found {other:?}")),
        }
    }
}

/// The source of `ΔL`: the Lineitem stream.
pub struct LinesDriving;

impl RequestSource for LinesDriving {
    type Index = Definition;
    type DeltaKey = Tup3<i64, i64, i32>;
    type DeltaVal = LineColumns;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        match (key, payload) {
            (
                Key::LineitemByCustkeyOrderkeyLinenumber(key),
                Payload::LineitemByCustkeyOrderkeyLinenumber(payload),
            ) => Ok((
                Tup3(key.custkey, key.orderkey, key.linenumber),
                line_columns(payload),
            )),
            other => Err(format!("expected a Lineitem entry, found {other:?}")),
        }
    }
}

/// A line item entry as a row of a node's line items, [`LineRow`], which is what the filtered
/// sources of `ΔL` and the line readers hold. Shared by the request filters of the views.
pub fn unfold_line_row(key: &Key, payload: &Payload) -> Result<(Tup2<i64, i64>, LineRow), String> {
    let (full_key, columns) = LinesDriving::unfold_delta(key, payload)?;
    Ok((Tup2(full_key.0, full_key.1), line_row(full_key.2, &columns)))
}

/// The three driving deltas of a transaction while the build after the scan fills them.
pub struct ColDeltas {
    customers: Delta<CustomersDriving>,
    orders: Delta<OrdersDriving>,
    lines: Delta<LinesDriving>,
}

/// The driving deltas that the build made from `Dlt`, moved out to the caller of
/// [`ColViews::collect`](crate::col_views::ColViews::collect), who hands them to the circuit's
/// input handles. Every row carries its trie keys.
pub struct DrivingDeltas {
    pub customers: CustomerDeltaVector,
    pub orders: OrderDeltaVector,
    pub lines: LineDeltaVector,
}

impl ColDeltas {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            customers: Delta::new()?,
            orders: Delta::new()?,
            lines: Delta::new()?,
        })
    }

    /// The deltas as the sinks that [`build_deltas`](dbsp::trace::merged_index::build_deltas)
    /// fills.
    pub fn sinks(&mut self) -> [&mut dyn DeltaSink<Definition>; 3] {
        [&mut self.customers, &mut self.orders, &mut self.lines]
    }

    /// Moves the sealed deltas out, not cloned.
    pub fn into_driving(self) -> Result<DrivingDeltas, String> {
        Ok(DrivingDeltas {
            customers: self.customers.into_batch()?,
            orders: self.orders.into_batch()?,
            lines: self.lines.into_batch()?,
        })
    }
}
