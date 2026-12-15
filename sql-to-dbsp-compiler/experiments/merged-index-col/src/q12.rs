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
//! consumer of each, a request source that [`Q12Query`] registers when V12 is built:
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
//! requests only at positions the scan already visits. It has no hook either, so [`Q12Query`]
//! takes no step.

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{
        DeltaReader, DrivingDelta, Position, RequestSource, SourceId, StoredReader,
    },
    utils::Tup2,
    DBData, OrdZSet, Stream,
};

use feldera_sqllib::{Date, SqlString};

use super::{
    col_deltas::{unfold_line_row, LineRow, OrdersDriving},
    col_scan::{LinesByNodeVector, OrderNode, OrdersByNodeVector, SharedReaders},
    col_transaction::ColQuery,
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

/// Where Q12's two sources sit on the shared readers, to read its requests apart from the other
/// consumers'.
#[derive(Clone, Copy)]
pub(crate) struct Q12Sources {
    /// [`PassingLines`] on `O⁺`.
    pub(crate) orders: SourceId,
    /// [`OrdersDriving`] on `L⁻`.
    pub(crate) lines: SourceId,
}

/// Q12 as a query of COL's scan: two sources on the shared readers, and no reader or hook of its
/// own.
pub(crate) struct Q12Query {
    sources: Q12Sources,
}

impl Q12Query {
    /// Registers V12's sources on `shared`.
    pub(crate) fn new(shared: &mut SharedReaders) -> Result<Self, String> {
        Ok(Self {
            sources: Q12Sources {
                orders: shared.orders_after.add_source::<PassingLines>()?,
                lines: shared.lines_before.add_source::<OrdersDriving>()?,
            },
        })
    }

    pub(crate) fn into_collected(self) -> Q12Sources {
        self.sources
    }
}

impl ColQuery for Q12Query {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        Vec::new()
    }

    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        Vec::new()
    }

    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        Ok(())
    }

    fn steps(
        &mut self,
        _position: &mut Position<'_, '_, Definition>,
        _shared: &mut SharedReaders,
    ) -> Result<(), String> {
        Ok(())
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
