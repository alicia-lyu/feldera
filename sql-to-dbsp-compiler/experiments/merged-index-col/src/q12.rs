//! Query-specific parts of Q12's view circuit, the second query of COL's one scan.
//!
//! The view is `V12 = Orders ⋈ σ(Lineitem)`, where σ is the predicate that uses no TPC-H
//! substitution parameter, `l_commitdate < l_receiptdate AND l_shipdate < l_commitdate` (user
//! decision of 2026-12-04, [`passes_view_predicate`]). It reads no customer, so `ΔC` drives
//! nothing of it, and its delta rule has two terms:
//!
//! `ΔV12 = ΔO ⋈ σ(L⁻) + O⁺ ⋈ σ(ΔL)`.
//!
//! Each term needs one partner read, but Q12 owns no reader. The two reads are shared with the
//! other views that read the same relation in the same state ([`crate::col_scan`], the sharing
//! rule of [view-sharing.md](../../../docs/design/merged-index/view-sharing.md)), and Q12 is a
//! consumer of each, a request source:
//!
//! | Shared reader | Q12's source | Requests of | Q12 needs |
//! | --- | --- | --- | --- |
//! | `O⁺` ([`OrdersAfterPartner`](crate::col_scan::OrdersAfterPartner), after) | [`PassingLines`] | `ΔL`, the lines that pass σ | the orders of those lines, after: `Old`'s row and `Dlt`'s |
//! | `L⁻` ([`LinesBeforePartner`](crate::col_scan::LinesBeforePartner), before) | [`OrdersDriving`](crate::col_deltas::OrdersDriving) | `ΔO` | the lines of each order in `ΔO`, before |
//!
//! `O⁺` requests only the `ΔL` rows that pass σ ([`RequestSource::requests_row`]): the native
//! circuit filters `ΔL` below its join, so a failing line costs it no partner read, and the
//! reconstructed circuit must not read for it either. `L⁻` cannot be gated: σ tests the partner
//! line's own columns, which sit undecoded in `Old`, and the index serves eleven queries with
//! different predicates, so it keeps every line of a changed order and the circuit applies σ
//! below its join ([`join_lineitems_orders`]).
//!
//! Q12 adds no seeks: every group it touches is a group `Dlt` touches, and its sources add
//! requests only at positions the scan already visits.

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{DrivingDelta, RequestSource},
    utils::Tup2,
    DBData, OrdZSet, Stream,
};

use feldera_sqllib::{Date, SqlString};

use super::{
    col_deltas::{unfold_line_row, LineRow},
    col_scan::{LinesByNodeVector, OrderNode, OrdersByNodeVector},
    col_views::ColViews,
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER,
};

/// Q12's predicate that uses no substitution parameter: a line passes if it was committed
/// before it was received and shipped before it was committed. The same test the SQL compiler
/// places below the join of `V12` (`q3.sql`).
pub fn passes_view_predicate(line: &LineRow) -> bool {
    let (shipdate, commitdate, receiptdate) = (line.3, line.4, line.5);
    commitdate < receiptdate && shipdate < commitdate
}

/// Q12's request source on `O⁺`: the lines of `ΔL` that pass σ.
pub struct PassingLines;

impl RequestSource for PassingLines {
    type Index = Definition;
    type DeltaKey = OrderNode;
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

/// `V12 = Orders ⋈ σ(Lineitem)` on `(custkey, orderkey)`, maintained as
/// `ΔO ⋈ σ(L⁻) + O⁺ ⋈ σ(ΔL)` with both partners read from the collected shared readers.
///
/// σ ([`passes_view_predicate`]) is applied below the join, as the SQL compiler places it for
/// the native circuit: to `ΔL` before the join (so the contract check sees only the lines whose
/// orders `O⁺` requested for Q12), and to each line of the `L⁻` partner inside the join's row
/// function, which emits no row for a failing line. `join` builds the row of `V12` from a passing
/// line and its order.
pub fn join_lineitems_orders<F, OV>(
    lines: &Stream<RootCircuit, LinesByNodeVector>,
    orders: &Stream<RootCircuit, OrdersByNodeVector>,
    state: ColViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&OrderNode, &LineRow, &Tup2<Date, SqlString>) -> OV + Clone + 'static,
{
    let before = state.clone();
    lines
        .filter(|(_, line)| passes_view_predicate(line))
        .join_index_with_snapshot_readers(
            orders,
            move |delta| {
                state
                    .orders_after(delta)
                    .expect("Q12 O+ reconstruction failed")
            },
            move |delta| {
                before
                    .lines_before(delta)
                    .expect("Q12 L- reconstruction failed")
            },
            move |node, line, order| {
                passes_view_predicate(line).then(|| (join(node, line, order), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
