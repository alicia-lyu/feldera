//! V7's part of the shared chain: its predicate σ and its consumer of the chain.
//!
//! Q7 joins Supplier, Lineitem, Orders, Customer and Nation (twice), with the predicate
//! `l_shipdate BETWEEN '1995-01-01' AND '1996-12-31'` (it uses no substitution parameter, so it
//! stays in the maintained view). The merged index holds Customer, Orders and Lineitem, and V7's
//! trie pipeline `W = σ(L) ⋈ (O ⋈ C)` is the chain that V3 also runs, so V7 shares the chain
//! ([`crate::q3`]). Above it, in the circuit, the stock joins with Supplier and Nation
//! (`q3-trie-view-circuit`, [pipeline-boundary.md](
//! ../../../docs/design/merged-index/pipeline-boundary.md)).
//!
//! What V7 adds to the chain is one consumer:
//!
//! * [`ShippedLines`] is V7's request source on `J⁺`: the line items that pass σ ask for their
//!   order, as V10's [`ReturnedLines`](crate::q10::ReturnedLines) do for theirs. The chain's gate
//!   on `ΔL` is the OR of the built consumers' predicates ([`crate::q3::line_gate`]).
//! * [`passes_view_predicate`] is σ, which the circuit applies to the shared `ΔW`, and below the
//!   chain's join when the gate holds it.
//!
//! A line whose ship date moves in or out of the range is a pair of rows of `ΔL`, and its old
//! row (in range) makes `J⁺` request the order.

use dbsp::{
    trace::merged_index::{DrivingDelta, RequestSource},
    utils::Tup2,
};
use feldera_sqllib::Date;

use super::{
    col_deltas::{unfold_line_row, LineRow},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER,
};

/// The first day of Q7's range and of Q8's: 1995-01-01, in days since the Unix epoch.
pub const FIRST_DAY: i32 = 9131;

/// The last day of the range: 1996-12-31.
pub const LAST_DAY: i32 = 9861;

/// Whether `date` lies in `[1995-01-01, 1996-12-31]`, the range of Q7's `l_shipdate` and of Q8's
/// `o_orderdate` (both inclusive).
pub fn in_1995_96(date: Date) -> bool {
    (FIRST_DAY..=LAST_DAY).contains(&date.days())
}

/// Q7's predicate σ: a line passes if it shipped in 1995 or 1996. The same test the SQL compiler
/// places below the join of `V7` (`q3.sql`).
pub fn passes_view_predicate(line: &LineRow) -> bool {
    in_1995_96(line.3)
}

/// V7's request source on `J⁺`: the lines of `ΔL` that pass σ.
pub struct ShippedLines;

impl RequestSource for ShippedLines {
    type Index = Definition;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = LineRow;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        passes_view_predicate(line)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line_row(key, payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_range_is_1995_and_1996_inclusive() {
        assert!(!in_1995_96(Date::from_days(FIRST_DAY - 1)));
        assert!(in_1995_96(Date::from_days(FIRST_DAY)));
        assert!(in_1995_96(Date::from_days(LAST_DAY)));
        assert!(!in_1995_96(Date::from_days(LAST_DAY + 1)));
    }
}
