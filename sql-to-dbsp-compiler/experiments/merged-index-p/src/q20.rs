//! Q20's view over MI_P: `V20 = Partsupp ⋈ Part` on `partkey`.
//!
//! Every predicate of Q20 uses a substitution parameter (the prefix of
//! `p_name`, the year of `l_shipdate` in the subquery that sums quantities, and
//! the nation), so all of them go to the residual query with the tables that
//! only they need, and the view has none. It keeps `p_name` and `ps_availqty`,
//! which the residual query tests.
//!
//! V20 is V14 with Partsupp in the place of Lineitem. It reads the shared `P⁺`
//! for the rows of `ΔPS` ([`SuppliesDriving`](crate::mip_deltas::SuppliesDriving))
//! and `PS⁻` for those of `ΔP` ([`PartsDriving`](crate::mip_deltas::PartsDriving)).

use dbsp::{circuit::RootCircuit, DBData, OrdZSet, Stream};

use crate::{
    mip_deltas::{PartByPartkeyVector, PartColumns, PartNode, PartsuppByPartkeyVector, SupplyRow},
    mip_views::MipViews,
};

/// `V20 = PS ⋈ P` on `partkey`, with both historical operands read from the
/// collected readers: `ΔV20 = ΔPS ⋈ P⁺ + PS⁻ ⋈ ΔP`. `join` builds a row of the
/// view from a supply and its part.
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
                .expect("Q20 P+ reconstruction failed")
        },
        move |delta| {
            before
                .supplies_before(delta)
                .expect("Q20 PS- reconstruction failed")
        },
        join,
    )
}
