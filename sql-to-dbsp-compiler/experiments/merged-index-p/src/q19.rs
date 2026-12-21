//! Q19's view over MI_P: `V19 = σ(Lineitem) ⋈ Part` on `partkey`.
//!
//! Q19's `WHERE` is an `OR` of three arms, and each arm names a brand and a
//! range of `l_quantity`, which are substitution parameters. So the whole `OR`
//! moves up to the residual query, each arm's containers and range of `p_size`
//! with it, as the workbook defines the view (`key_trie_merged_index_order`,
//! Section 4.E.15). The tests that all arms share use constants and stay
//! ([`passes_line_predicate`]): `l_shipmode IN ('AIR', 'AIR REG')` and
//! `l_shipinstruct = 'DELIVER IN PERSON'`. The view keeps the columns that the
//! residual query tests: `p_brand`, `p_container`, `p_size`, and `l_quantity`.
//!
//! Both partner reads are the shared readers of [`crate::mip_views`]. The SQL
//! compiler filters Lineitem below the native join, so a line that fails costs
//! native no partner read. The sources here match it: [`PassingLines`]
//! requests the parts of the passing lines of `ΔL`, and every part of `ΔP`
//! requests its lines, as V14's do ([`PartsDriving`](crate::mip_deltas::PartsDriving)).
//! The line partner cannot be gated: its columns sit undecoded in `Old`, and
//! the index serves other views. So `L⁻` keeps every line of a requested part,
//! and the join's row function applies the predicate to it
//! ([`join_lineitems_parts`]).

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{DrivingDelta, RequestSource},
    DBData, OrdZSet, Stream,
};

use crate::{
    mip_deltas::{
        unfold_line, LineRow, LineitemByPartkeyVector, PartByPartkeyVector, PartColumns, PartNode,
    },
    mip_views::MipViews,
    Key, PartPartsuppLineitemDefinition as Definition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER,
};

/// The ship modes of every arm, as the TPC-H specification writes them.
/// dbgen writes `REG AIR`, not `AIR REG`, so only `AIR` occurs in its data.
const SHIP_MODES: [&str; 2] = ["AIR", "AIR REG"];

const SHIP_INSTRUCTION: &str = "DELIVER IN PERSON";

/// Whether a line item satisfies the constant predicate that all arms share.
pub fn passes_line_predicate(line: &LineRow) -> bool {
    let (instruction, mode) = (line.7.str(), line.8.str());
    instruction == SHIP_INSTRUCTION && SHIP_MODES.contains(&mode)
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

/// `V19 = σ(L) ⋈ P` on `partkey`, maintained as `σ(ΔL) ⋈ P⁺ + σ(L⁻) ⋈ ΔP`
/// with both partners read from the collected readers.
///
/// `ΔL` is filtered before the join, as native does, so the contract check sees
/// only the parts that V19's sources requested. The join's row function tests
/// the line, which in the second term is the partner, not yet tested. `join`
/// builds a row of the view from a passing line item and its part.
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
            parts,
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
                passes_line_predicate(line).then(|| (join(partkey, line, part), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
