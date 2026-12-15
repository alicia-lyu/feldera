//! V10's part of the shared chain: its predicate σ and its consumer of the chain.
//!
//! Q10 joins Customer, Orders, Lineitem and Nation, with the predicate `l_returnflag = 'R'` (it
//! uses no substitution parameter, so it stays in the maintained view). The merged index holds
//! the first three tables, and V10's trie pipeline `W = σ(L) ⋈ (O ⋈ C)` is the chain `C ⋈ O ⋈ L`
//! that V3 also runs, so V10 shares V3's chain instead of running its own
//! ([`crate::q3`], [view-sharing.md](../../../docs/design/merged-index/view-sharing.md)). V10 is
//! then σ over the shared `ΔW`, and above it, in the circuit, the stock join with Nation
//! (`q3-trie-view-circuit`, [pipeline-boundary.md](
//! ../../../docs/design/merged-index/pipeline-boundary.md)).
//!
//! What V10 adds to the chain is one consumer:
//!
//! * [`ReturnedLines`] is V10's request source on `J⁺`: the line items that pass σ ask for their
//!   order, as Q12's request filter gates `O⁺`'s. With V3 also built, V3's source asks for every
//!   line, so the union is every line ([`crate::q3::line_gate`]).
//! * [`passes_view_predicate`] is σ, which the circuit applies to the shared `ΔW` (and, when V10
//!   is the chain's only consumer, below the chain's join: [`crate::q3::line_gate`]).
//!
//! A line that flips between `R` and another flag is a pair of rows of `ΔL`, and its old row
//! (returned) makes `J⁺` request the order.

use dbsp::{
    trace::merged_index::{DrivingDelta, RequestSource},
    utils::Tup2,
};

use super::{
    col_deltas::{unfold_line_row, LineRow},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER,
};

/// The value of `l_returnflag` that Q10's predicate keeps.
pub const RETURNED: &str = "R";

/// Q10's predicate σ: a line passes if it was returned (`l_returnflag = 'R'`). The same test the
/// SQL compiler places below the join of `V10` (`q3.sql`).
pub fn passes_view_predicate(line: &LineRow) -> bool {
    line.7.str() == RETURNED
}

/// V10's request source on `J⁺`: the lines of `ΔL` that pass σ.
pub struct ReturnedLines;

impl RequestSource for ReturnedLines {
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
mod tests;
