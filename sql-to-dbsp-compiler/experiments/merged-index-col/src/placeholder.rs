//! Placeholder payloads, for tests that set only the columns they care about and leave the rest
//! to `..placeholder::orders()` and its siblings:
//!
//! ```text
//! OrdersByCustkeyOrderkeyPayload { o_orderdate, o_shippriority, ..placeholder::orders() }
//! ```
//!
//! Every placeholder is the column type's zero: an empty string, `0`, the epoch date. No
//! experiment stores placeholders in an index: Q3's base tables carry all of COL's columns, so
//! its rows have real values (user decision of 2026-12-03, Q3 measurement version 25), and a
//! size measured on placeholders would be a lower bound, since a placeholder string is one
//! length byte.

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
