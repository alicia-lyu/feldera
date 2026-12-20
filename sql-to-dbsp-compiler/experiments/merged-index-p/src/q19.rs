//! Q19's view over MI_P: `V19 = σ(Lineitem) ⋈ σ(Part)` on `partkey`.
//!
//! Q19's `WHERE` is an `OR` of three arms. Each arm tests a brand and a range
//! of `l_quantity`, which use substitution parameters, and constants: four
//! containers, a range of `p_size`, two ship modes, and one ship instruction.
//! A predicate without a substitution parameter stays in the maintained view
//! (user decision of 2026-12-04), so the view keeps what the arms imply once
//! their parameters are dropped:
//!
//! * [`passes_line_predicate`]: `l_shipmode IN ('AIR', 'AIR REG')` and
//!   `l_shipinstruct = 'DELIVER IN PERSON'`, the same in all three arms.
//! * [`passes_part_predicate`]: the part's container and size satisfy some arm.
//!
//! The brand and the quantity range go to the residual query, with
//! `p_container`, which tells the arms apart since no two arms share a
//! container. `p_size` is settled by the view.
//!
//! Both partner reads are the shared readers of [`crate::mip_views`]. The SQL
//! compiler filters both inputs below the native join, so a row that fails
//! costs native no partner read. The sources here match it: [`PassingLines`]
//! requests the parts of the passing lines of `ΔL`, and [`PassingParts`] those
//! of the passing rows of `ΔP`. The partner sides cannot be gated: a partner
//! row's columns sit undecoded in `Old`, and the index serves other views. So
//! the readers keep every row of a requested part, and the join's row function
//! applies the predicate to it ([`join_lineitems_parts`]).

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{DrivingDelta, RequestSource},
    DBData, OrdZSet, Stream,
};

use crate::{
    mip_deltas::{
        unfold_line, unfold_part, LineRow, LineitemByPartkeyVector, PartByPartkeyVector,
        PartColumns, PartNode,
    },
    mip_views::MipViews,
    Key, PartPartsuppLineitemDefinition as Definition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER, INDEX_ID_PART_BY_PARTKEY,
};

/// The constant part of Q19's three arms: the containers of the arm, and its
/// largest `p_size`. The smallest is 1 in every arm.
const ARMS: [([&str; 4], i32); 3] = [
    (["SM CASE", "SM BOX", "SM PACK", "SM PKG"], 5),
    (["MED BAG", "MED BOX", "MED PKG", "MED PACK"], 10),
    (["LG CASE", "LG BOX", "LG PACK", "LG PKG"], 15),
];

/// The ship modes of every arm, as the TPC-H specification writes them.
/// dbgen writes `REG AIR`, not `AIR REG`, so only `AIR` occurs in its data.
const SHIP_MODES: [&str; 2] = ["AIR", "AIR REG"];

const SHIP_INSTRUCTION: &str = "DELIVER IN PERSON";

/// Whether a line item satisfies the constant predicate that all arms share.
pub fn passes_line_predicate(line: &LineRow) -> bool {
    let (instruction, mode) = (line.7.str(), line.8.str());
    instruction == SHIP_INSTRUCTION && SHIP_MODES.contains(&mode)
}

/// Whether a part's container and size satisfy the constants of some arm.
pub fn passes_part_predicate(part: &PartColumns) -> bool {
    let (size, container) = (part.2, part.3.str());
    ARMS.iter().any(|(containers, largest_size)| {
        containers.contains(&container) && (1..=*largest_size).contains(&size)
    })
}

/// V19's request source on `P⁺`: the lines of `ΔL` that pass.
pub struct PassingLines;

impl RequestSource for PassingLines {
    type Index = Definition;
    type DeltaKey = PartNode;
    type DeltaVal = LineRow;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_part: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        passes_line_predicate(line)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// V19's request source on `L⁻`: the rows of `ΔP` that pass. A part whose old
/// or new row passes is requested, so a part that enters or leaves the view has
/// its line items read.
pub struct PassingParts;

impl RequestSource for PassingParts {
    type Index = Definition;
    type DeltaKey = PartNode;
    type DeltaVal = PartColumns;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_PART_BY_PARTKEY);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_part: &Self::DeltaKey, part: &Self::DeltaVal) -> bool {
        passes_part_predicate(part)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_part(key, payload)
    }
}

/// `V19 = σ(L) ⋈ σ(P)` on `partkey`, maintained as
/// `σ(ΔL) ⋈ σ(P⁺) + σ(L⁻) ⋈ σ(ΔP)` with both partners read from the collected
/// readers.
///
/// Each driving delta is filtered before the join, as native does, so the
/// contract check sees only the parts that V19's sources requested. The join's
/// row function tests both rows: the partner's is the one not yet tested.
/// `join` builds a row of the view from a passing line item and its passing
/// part.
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
    lines
        .filter(|(_, line)| passes_line_predicate(line))
        .join_index_with_snapshot_readers(
            &parts.filter(|(_, part)| passes_part_predicate(part)),
            move |delta| {
                state
                    .parts_after(delta)
                    .expect("Q19 P+ reconstruction failed")
            },
            move |delta| {
                before
                    .lines_before(delta)
                    .expect("Q19 L- reconstruction failed")
            },
            move |partkey, line, part| {
                (passes_line_predicate(line) && passes_part_predicate(part))
                    .then(|| (join(partkey, line, part), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
