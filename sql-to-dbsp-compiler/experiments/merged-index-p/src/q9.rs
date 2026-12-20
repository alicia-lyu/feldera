//! Q9's view over MI_P: every line item with its part's name and the cost of the
//! supply that it was sold from. `V9` is `W = L ⋈ J`, where `J = PS ⋈ P`, joined
//! to Orders, Supplier and Nation, which are outside the index.
//!
//! The one predicate of Q9 that uses no join is the colour in `p_name`, a
//! substitution parameter, so the view has none and the residual query tests it
//! (user decision of 2026-12-04). What follows `W` is stock DBSP above a sort
//! boundary, so it is the circuit's, not this library's
//! (`docs/design/merged-index/pipeline-boundary.md`).
//!
//! # The plan
//!
//! The two joins are COL's chain `C ⋈ O ⋈ L` with other tables
//! (`merged_index_col::col_chain`): a part, its supplies, and each supply's lines.
//!
//! ```text
//! ΔJ = ΔPS ⋈ P⁺ + PS⁻ ⋈ ΔP        -- at partkey: the join that V2, V16 and V20 share
//! ΔW = ΔL ⋈ J⁺ + L⁻ ⋈ ΔJ          -- at (partkey, suppkey)
//! ```
//!
//! The first join is [`q20::join_supplies_parts`](crate::q20::join_supplies_parts),
//! whose readers are shared. The second has two of its own, at depth 2, the supply:
//!
//! | Reader | Keeps | Requested by | Built by |
//! | --- | --- | --- | --- |
//! | `J⁺` ([`PricedPartsAfter`]) | the part's name and the supply's cost, after the transaction | `ΔL` | the hook |
//! | `L⁻` ([`SoldLinesBefore`]) | the supply's lines before the transaction | `ΔJ`, which the hook computes | the routing |
//!
//! The shared `L⁻` keeps the lines of a whole part, so this one, which keeps those
//! of one supply, is another reader (`docs/design/merged-index/view-sharing.md`).
//!
//! # The hook
//!
//! A group is a part: its row, then each supply followed by its lines. [`Q9Query`]
//! notes the part's change and its rows after the transaction. At each supply it
//! builds `J⁺`'s rows if `ΔL` has a line of it, and requests its lines if `ΔJ` has a
//! row there. `ΔJ` is a request set only: the circuit computes its own.

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{
        consolidate, multiply_weights, DeltaReader, DrivingDelta, JoinPartner,
        MergedIndexDefinition, PartnerState, Position, Reader, ReaderCounts, ReaderDefinition,
        SealedReader, SourceCounts, StoredReader, Weighted,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup2, Tup3, Tup5},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{SqlDecimal, SqlString};

use crate::{
    mip_deltas::{
        unfold_line, unfold_part, unfold_supply, LineRow, LineitemByPartkeyVector, PartNode,
    },
    mip_views::{MipView, MipViews, NamedReaderCounts},
    prefix_partkey_suppkey,
    q20::SuppliedPart,
    Key, PartPartsuppLineitemDefinition as Definition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER, INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY,
    INDEX_ID_PART_BY_PARTKEY,
};

/// A supply, the trie's node at which the second join matches: `(partkey, suppkey)`.
pub type SupplyNode = Tup2<i64, i64>;

/// The cost of a supply, `ps_supplycost`.
type Cost = SqlDecimal<15, 2>;

/// A row of `J = PS ⋈ P` with V9's columns: `(p_name, ps_supplycost)`.
pub type PricedPart = Tup2<SqlString, Cost>;

/// `J` by supply: `ΔJ`'s batch and `J⁺`'s.
pub type PricedPartVector = OrdIndexedZSet<SupplyNode, PricedPart>;

/// A line item below its supply, with V9's columns: `(l_orderkey, l_linenumber,
/// l_quantity, l_extendedprice, l_discount)`. It starts with the rest of the trie's
/// path, so the lines of a supply arrive in value order.
pub type SoldLine = Tup5<i64, i32, SqlDecimal<15, 2>, SqlDecimal<15, 2>, SqlDecimal<4, 2>>;

/// The line items by supply: `ΔL`'s batch for the second join and `L⁻`'s.
pub type SoldLineVector = OrdIndexedZSet<SupplyNode, SoldLine>;

/// A line item of a part as a row of [`SoldLineVector`].
fn sold_line(part: &PartNode, line: &LineRow) -> (SupplyNode, SoldLine) {
    (
        Tup2(part.0, line.0),
        Tup5::new(line.1, line.2, line.6, line.3, line.4),
    )
}

// ---- The readers ----

/// `J⁺`: the priced parts after the transaction, at the supplies of `ΔL`.
pub struct PricedPartsAfter;

impl ReaderDefinition for PricedPartsAfter {
    type Index = Definition;
    type Key = SupplyNode;
    type Val = PricedPart;
    type Class = JoinPartner;
    type DeltaKey = PartNode;
    type DeltaVal = LineRow;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// `L⁻`: the line items before the transaction, at the supplies of `ΔJ`.
pub struct SoldLinesBefore;

impl ReaderDefinition for SoldLinesBefore {
    type Index = Definition;
    type Key = SupplyNode;
    type Val = SoldLine;
    type Class = JoinPartner;
    type DeltaKey = SupplyNode;
    type DeltaVal = PricedPart;
    const PARTNER_STREAM: Option<u8> =
        Some(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        let (part, line) = unfold_line(key, payload)?;
        Ok(sold_line(&part, &line))
    }
}

// ---- The hook ----

/// The part whose supplies the scan is passing.
#[derive(Default)]
struct OpenPart {
    /// Whether `ΔPS` or `ΔL` may have a row of the part, so that a supply needs
    /// the part after the transaction.
    needs_after: bool,
    /// `ΔP`'s change of the part's name. Empty if `ΔP` has no row of the part, or if
    /// its rows cancel in this column.
    delta: Weighted<SqlString>,
    /// The part's name after the transaction, if [`Self::needs_after`].
    after: Weighted<SqlString>,
}

/// V9's part of the scan: its two readers, and the part that it is passing.
pub(crate) struct Q9Query {
    priced: Reader<PricedPartsAfter>,
    lines: Reader<SoldLinesBefore>,
    part: OpenPart,
}

impl Q9Query {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            priced: Reader::new()?,
            lines: Reader::new()?,
            part: OpenPart::default(),
        })
    }

    /// The readers that note their requests in the capture of `Dlt`.
    pub(crate) fn capture_readers(&mut self) -> [&mut dyn DeltaReader<Definition>; 2] {
        [&mut self.priced, &mut self.lines]
    }

    /// The reader of stored rows, which the routing fills: `L⁻`.
    pub(crate) fn stored_reader(&mut self) -> &mut dyn StoredReader<Definition> {
        &mut self.lines
    }

    /// A touched part begins. `supplies_changed` says whether `ΔPS` may have a row of
    /// it.
    pub(crate) fn enter_group(&mut self, group: &[u8], supplies_changed: bool) {
        self.part = OpenPart {
            needs_after: supplies_changed || self.priced.requests_mut().has_below(group),
            ..OpenPart::default()
        };
    }

    /// The hook's step at an entry, before the entry is routed: at the part, then at
    /// each supply. `J⁺` and `ΔJ` are complete at a supply, before its lines.
    pub(crate) fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let folded = position.key().ok_or("a routed position has a key")?;
        match folded.last().copied() {
            Some(INDEX_ID_PART_BY_PARTKEY) => {
                let key = Definition::unfold(folded)?;
                self.part_step(&key, position)
            }
            Some(INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY) => {
                let key = Definition::unfold(folded)?;
                self.supply_step(&key, position)
            }
            _ => Ok(()),
        }
    }

    fn part_step(
        &mut self,
        key: &Key,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let name_of = |(payload, weight): &(Payload, i64)| -> Result<_, String> {
            Ok((unfold_part(key, payload)?.1 .4, *weight))
        };
        let delta = position.dlt().iter().map(name_of);
        self.part.delta = consolidate(delta.collect::<Result<_, _>>()?)?;
        if self.part.needs_after {
            let old = position.decoded()?.old.iter().map(name_of);
            let mut rows = old.collect::<Result<Weighted<_>, _>>()?;
            rows.extend(self.part.delta.iter().cloned());
            self.part.after = consolidate(rows)?;
        }
        Ok(())
    }

    /// Supplies arrive in ascending order, each once. The step does nothing at one
    /// that none of `ΔL`, `ΔPS` and `ΔP` touches.
    fn supply_step(
        &mut self,
        key: &Key,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let Key::PartsuppByPartkeySuppkey(path) = key else {
            return Err(format!("expected a Partsupp key, found {key:?}"));
        };
        let node = Tup2(path.partkey, path.suppkey);
        let prefix = prefix_partkey_suppkey(path.partkey, path.suppkey);
        let cost_of = |(payload, weight): &(Payload, i64)| -> Result<_, String> {
            Ok((unfold_supply(key, payload)?.1 .2, *weight))
        };
        let delta = position.dlt().iter().map(cost_of);
        let delta = consolidate(delta.collect::<Result<_, _>>()?)?;
        let has_changed_lines = self.priced.requests_mut().has(&prefix);
        if !has_changed_lines && delta.is_empty() && self.part.delta.is_empty() {
            return Ok(());
        }

        let mut before: Weighted<Cost> = Vec::new();
        if has_changed_lines || !self.part.delta.is_empty() {
            let old = position.decoded()?.old.iter().map(cost_of);
            before = old.collect::<Result<_, _>>()?;
        }
        if has_changed_lines {
            // `J⁺`: the part after, times the supply after. Both are consolidated, so
            // the pairs ascend.
            let costs = consolidate(before.iter().chain(&delta).cloned().collect())?;
            for (priced, weight) in pairs(&self.part.after, &costs)? {
                self.priced.push_ordered_row(node, priced, weight)?;
            }
        }

        // `ΔJ` at the supply: `ΔPS ⋈ P⁺ + PS⁻ ⋈ ΔP`. The two terms may cancel.
        let mut changed = pairs(&self.part.after, &delta)?;
        changed.extend(pairs(&self.part.delta, &before)?);
        if !consolidate(changed)?.is_empty() {
            self.lines.request(&prefix)?;
        }
        Ok(())
    }

    /// Seals the readers, so that the worker thread can share them.
    pub(crate) fn into_collected(self) -> Result<Q9Readers, String> {
        Ok(Q9Readers {
            priced_after: self.priced.into_sealed()?,
            lines_before: self.lines.into_sealed()?,
        })
    }
}

/// Every row of a part's name with every row of one of its supplies' cost.
fn pairs(
    names: &Weighted<SqlString>,
    costs: &Weighted<Cost>,
) -> Result<Weighted<PricedPart>, String> {
    let mut rows = Vec::with_capacity(names.len() * costs.len());
    for (name, name_weight) in names {
        for (cost, cost_weight) in costs {
            let weight = multiply_weights(*name_weight, *cost_weight)?;
            rows.push((Tup2(name.clone(), *cost), weight));
        }
    }
    Ok(rows)
}

/// V9's own readers of one transaction, sealed.
pub(crate) struct Q9Readers {
    pub(crate) priced_after: SealedReader<PricedPartsAfter>,
    pub(crate) lines_before: SealedReader<SoldLinesBefore>,
}

impl Q9Readers {
    /// What each reader did. The names say the view, since V17 has a `J⁺` and the
    /// shared readers an `L⁻`.
    pub(crate) fn counts(&self) -> [NamedReaderCounts; 2] {
        let one_source = |reader, counts: ReaderCounts| NamedReaderCounts {
            reader,
            counts,
            sources: vec![(
                MipView::V9.name().to_owned(),
                SourceCounts {
                    requests: counts.requests,
                    entries_filtered: counts.entries_filtered,
                },
            )],
        };
        [
            one_source("V9 J+", self.priced_after.counts()),
            one_source("V9 L-", self.lines_before.counts()),
        ]
    }
}

// ---- The partner reads and the circuit ----

/// The request prefix of a supply, and its description for errors.
fn supply_request(supply: &SupplyNode) -> (Vec<u8>, String) {
    (
        prefix_partkey_suppkey(supply.0, supply.1),
        format!("supply ({}, {})", supply.0, supply.1),
    )
}

impl MipViews {
    /// V9's `J⁺`: the priced parts after the transaction, at the supplies of `ΔL`.
    pub fn priced_parts_after(
        &self,
        delta: &SpineSnapshot<SoldLineVector>,
    ) -> Result<SpineSnapshot<PricedPartVector>, String> {
        self.transaction.partner(
            |readers| &readers.q9().priced_after,
            delta,
            supply_request,
            "J⁺",
        )
    }

    /// V9's `L⁻`: the line items before the transaction, at the supplies of `ΔJ`.
    pub fn sold_lines_before(
        &self,
        delta: &SpineSnapshot<PricedPartVector>,
    ) -> Result<SpineSnapshot<SoldLineVector>, String> {
        self.transaction.partner(
            |readers| &readers.q9().lines_before,
            delta,
            supply_request,
            "L⁻ at a supply",
        )
    }
}

/// `W = L ⋈ J` at `(partkey, suppkey)`, maintained as the [module docs](self) say,
/// from the lines and the change of `J` that
/// [`q20::join_supplies_parts`](crate::q20::join_supplies_parts) emits. `join` builds
/// a row from a line item and its priced part.
pub fn join_lineitems_supplies<F, OV>(
    lines: &Stream<RootCircuit, LineitemByPartkeyVector>,
    supplied_parts: &Stream<RootCircuit, OrdZSet<SuppliedPart>>,
    state: MipViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&SupplyNode, &SoldLine, &PricedPart) -> OV + Clone + 'static,
{
    let priced_parts = supplied_parts.map_index(|Tup3(part, supply, columns)| {
        let priced = Tup2::new(columns.4.clone(), supply.2);
        (Tup2(part.0, supply.0), priced)
    });
    let priced_after = state.clone();
    let lines_before = state;
    lines
        .map_index(|(part, line)| sold_line(part, line))
        .join_index_with_snapshot_readers(
            &priced_parts,
            move |delta| {
                priced_after
                    .priced_parts_after(delta)
                    .expect("Q9 J+ reconstruction failed")
            },
            move |delta| {
                lines_before
                    .sold_lines_before(delta)
                    .expect("Q9 L- reconstruction failed")
            },
            move |supply, line, priced| Some((join(supply, line, priced), ())),
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
