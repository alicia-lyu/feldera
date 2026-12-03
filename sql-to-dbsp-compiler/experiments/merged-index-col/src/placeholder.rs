//! Placeholder payloads, for a query whose base tables do not carry every column of COL's
//! payloads (user decision of 2026-12-03: COL's schema is the union of its eleven queries'
//! columns, and placeholder values are acceptable).
//!
//! A query's experiment sets the columns it has and leaves the rest to `..placeholder()`:
//!
//! ```text
//! OrdersByCustkeyOrderkeyPayload { o_orderdate, o_shippriority, ..placeholder() }
//! ```
//!
//! Every placeholder is the column type's zero: an empty string, `0`, the epoch date. A placeholder
//! is constant, so a deletion carrying it cancels the insertion that carried it. Strings are the
//! shortest value (one length byte), so an index of placeholders is narrower than one of real
//! TPC-H strings; a size measured on placeholders is a lower bound.

use feldera_sqllib::{Date, SqlDecimal, SqlString};

use crate::{
    CustomerByCustkeyPayload, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyPayload,
};

fn string() -> SqlString {
    SqlString::from("")
}

fn money<const P: usize>() -> SqlDecimal<P, 2> {
    SqlDecimal::new(0, 2).expect("zero fits every precision")
}

fn date() -> Date {
    Date::from_days(0)
}

/// A `Customer` payload of placeholders.
pub fn customer() -> CustomerByCustkeyPayload {
    CustomerByCustkeyPayload {
        c_name: string(),
        c_address: string(),
        c_nationkey: 0,
        c_phone: string(),
        c_acctbal: money(),
        c_mktsegment: string(),
        c_comment: string(),
    }
}

/// An `Orders` payload of placeholders.
pub fn orders() -> OrdersByCustkeyOrderkeyPayload {
    OrdersByCustkeyOrderkeyPayload {
        o_orderstatus: string(),
        o_totalprice: money(),
        o_orderdate: date(),
        o_orderpriority: string(),
        o_shippriority: 0,
        o_comment: string(),
    }
}

/// A `Lineitem` payload of placeholders.
pub fn lineitem() -> LineitemByCustkeyOrderkeyLinenumberPayload {
    LineitemByCustkeyOrderkeyLinenumberPayload {
        l_partkey: 0,
        l_suppkey: 0,
        l_quantity: money(),
        l_extendedprice: money(),
        l_discount: money(),
        l_returnflag: string(),
        l_shipdate: date(),
        l_commitdate: date(),
        l_receiptdate: date(),
        l_shipmode: string(),
    }
}
