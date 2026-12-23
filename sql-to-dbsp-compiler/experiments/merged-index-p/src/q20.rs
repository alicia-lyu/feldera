//! Q20's view over MI_P: `V20 = Partsupp ⋈ Part` on `partkey`.
//!
//! Three predicates of Q20 use a substitution parameter: the prefix of `p_name`,
//! the year of `l_shipdate` in the subquery that sums quantities, and the nation.
//! The correlated `ps_availqty > 0.5 * SUM(...)` uses none, but it is a term over
//! an intermediate result, the sum of the lines of that year. All of them go to
//! the residual query with the tables that only they need, so the view has no
//! predicate. It keeps `p_name` and `ps_availqty`, which the residual query tests.
//!
//! V20 is V14 with Partsupp in the place of Lineitem. It reads the shared `P⁺`
//! for the rows of `ΔPS` ([`SuppliesDriving`](crate::mip_deltas::SuppliesDriving))
//! and `PS⁻` for those of `ΔP` ([`PartsDriving`](crate::mip_deltas::PartsDriving)).
//!
//! Q16's and Q2's views start with the same join, so the three views share it,
//! with the union of their columns ([`SuppliedPart`]), as V3 and V10 share COL's
//! chain (`docs/design/merged-index/view-sharing.md`). Each takes its own columns out
//! of the join's change. What V16 and V2 do with Supplier, Nation and Region is stock
//! DBSP above a sort boundary, so it is the circuit's, not this library's. Q9's view
//! joins Partsupp with Lineitem first, and Part last ([`crate::q9`]).

use dbsp::{circuit::RootCircuit, utils::Tup3, DBData, OrdZSet, Stream};

use crate::{
    mip_deltas::{PartByPartkeyVector, PartColumns, PartNode, PartsuppByPartkeyVector, SupplyRow},
    mip_views::MipViews,
};

/// A row of `W = PS ⋈ P`, the pipeline of V20, V16 and V2:
/// the part, its supply, and the part's columns.
pub type SuppliedPart = Tup3<PartNode, SupplyRow, PartColumns>;

/// `W = PS ⋈ P` on `partkey`, with both historical operands read from the
/// collected readers: `ΔW = ΔPS ⋈ P⁺ + PS⁻ ⋈ ΔP`. `join` builds a row from a
/// supply and its part.
pub fn join_supplies_parts<F, OV>(
    supplies: &Stream<RootCircuit, PartsuppByPartkeyVector>,
    parts: &Stream<RootCircuit, PartByPartkeyVector>,
    state: MipViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&PartNode, &SupplyRow, &PartColumns) -> OV + Clone + 'static,
{
    let before = state.clone();
    supplies.join_with_snapshot_readers(
        parts,
        move |delta| {
            state
                .parts_after(delta)
                .expect("P+ reconstruction failed for the supplies")
        },
        move |delta| {
            before
                .supplies_before(delta)
                .expect("PS- reconstruction failed")
        },
        join,
    )
}
