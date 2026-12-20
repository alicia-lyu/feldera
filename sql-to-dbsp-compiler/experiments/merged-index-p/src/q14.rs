//! Q14's view over MI_P: `V14 = Lineitem ⋈ Part` on `partkey`.
//!
//! Q14's only predicate, the month of `l_shipdate`, uses a substitution
//! parameter and goes to the residual query, so the view has none. Its two
//! partner reads, `P⁺` and `L⁻`, are the shared readers of
//! [`crate::mip_views`]. V14 requests the part of every line of `ΔL`
//! ([`LinesDriving`](crate::mip_deltas::LinesDriving)) and of every row of `ΔP`
//! ([`PartsDriving`](crate::mip_deltas::PartsDriving)), and V17 names the same
//! two sources.

use dbsp::{circuit::RootCircuit, DBData, OrdZSet, Stream};

use crate::{
    mip_deltas::{LineRow, LineitemByPartkeyVector, PartByPartkeyVector, PartColumns, PartNode},
    mip_views::MipViews,
};

/// `V14 = L ⋈ P` on `partkey`, with both historical operands read from the
/// collected readers: `ΔV14 = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP`. `join` builds a row of the
/// view from a line item and its part.
pub fn join_lineitems_parts<F, OV>(
    lines: &Stream<RootCircuit, LineitemByPartkeyVector>,
    parts: &Stream<RootCircuit, PartByPartkeyVector>,
    state: MipViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&PartNode, &LineRow, &PartColumns) -> OV + Clone + 'static,
{
    let before = state.clone();
    lines.join_with_snapshot_readers(
        parts,
        move |delta| {
            state
                .parts_after(delta)
                .expect("Q14 P+ reconstruction failed")
        },
        move |delta| {
            before
                .lines_before(delta)
                .expect("Q14 L- reconstruction failed")
        },
        join,
    )
}
