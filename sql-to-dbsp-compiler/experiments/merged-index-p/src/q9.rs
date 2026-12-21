//! Q9's view over MI_P: every line item with the cost of the supply that it was
//! sold from and its part's name. `V9` is `W = (L ⋈ PS) ⋈ P`, joined to Orders,
//! Supplier and Nation, which are outside the index.
//!
//! The one predicate of Q9 that uses no join is the colour in `p_name`, a
//! substitution parameter, so the view has none and the residual query tests it
//! (user decision of 2026-12-04). What follows `W` is stock DBSP above a sort
//! boundary, so it is the circuit's, not this library's
//! (`docs/design/merged-index/pipeline-boundary.md`).
//!
//! # The plan
//!
//! The join order is the workbook's (`key_trie_merged_index_order`, Section 4.E.7,
//! Table 4.13), which follows Q9's served pipeline: line items join their supply
//! at `(partkey, suppkey)`, then their part at `partkey`.
//!
//! ```text
//! ΔJ₁ = ΔL ⋈ PS⁺ + L⁻ ⋈ ΔPS       -- at (partkey, suppkey)
//! ΔW  = ΔJ₁ ⋈ P⁺ + J₁⁻ ⋈ ΔP        -- at partkey
//! ```
//!
//! `P⁺` is the shared reader of [`crate::mip_views`], with a source on `ΔL` and one
//! on `ΔPS`: `ΔJ₁` has rows only at the parts of those two. The other three readers
//! are V9's own:
//!
//! | Reader | Keeps | Requested by | Built by |
//! | --- | --- | --- | --- |
//! | `PS⁺` ([`SuppliesAfter`]) | the supply's cost after the transaction, depth 2 | `ΔL` | the routing |
//! | `L⁻` ([`SoldLinesBefore`]) | the supply's lines before the transaction, depth 2 | `ΔPS`'s supplies whose cost changes, which the hook finds | the routing |
//! | `J₁⁻` ([`CostedLinesBefore`]) | the part's lines before the transaction, each with its supply's cost, depth 1 | `ΔP` | the hook |
//!
//! The shared `L⁻` keeps the lines of a whole part, so this one, which keeps those
//! of one supply, is another reader (`docs/design/merged-index/view-sharing.md`).
//! The circuit projects `ΔPS` to the cost, the one column of Partsupp that V9
//! reads, as the SQL compiler projects native's: a supply change that keeps its
//! cost drives no read of `L⁻`.
//!
//! # The hook
//!
//! A group is a part: its row, then each supply followed by its lines. At a supply,
//! [`Q9Query`] requests the supply's lines of `L⁻` if `ΔPS` changes its cost. If
//! `ΔP` has a row of the part, it also notes the supply's cost before the
//! transaction, and at each line of the supply builds that line's rows of `J₁⁻`,
//! as Q17's hook builds its aggregate's input while it passes a part
//! ([`crate::q17`]).

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{
        consolidate, multiply_weights, DeltaReader, DrivingDelta, JoinPartner,
        MergedIndexDefinition, PartnerState, Position, Reader, ReaderCounts, ReaderDefinition,
        SealedReader, SourceCounts, StoredReader, Weighted,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup5, Tup7},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{SqlDecimal, SqlString};

use crate::{
    mip_deltas::{
        unfold_line, unfold_part, unfold_supply, LineRow, LineitemByPartkeyVector,
        PartByPartkeyVector, PartColumns, PartNode, PartsuppByPartkeyVector,
    },
    mip_views::{part_request, MipView, MipViews, NamedReaderCounts},
    prefix_partkey_suppkey, Key, PartPartsuppLineitemDefinition as Definition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER, INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY,
    INDEX_ID_PART_BY_PARTKEY,
};

/// A supply, the trie's node at which the first join matches: `(partkey, suppkey)`.
pub type SupplyNode = Tup2<i64, i64>;

/// The cost of a supply, `ps_supplycost`.
pub type Cost = SqlDecimal<15, 2>;

/// The supplies' costs by supply: the circuit's `ΔPS` for the first join, and
/// `PS⁺`.
pub type CostVector = OrdIndexedZSet<SupplyNode, Cost>;

/// A line item below its supply, with V9's columns: `(l_orderkey, l_linenumber,
/// l_quantity, l_extendedprice, l_discount)`. It starts with the rest of the trie's
/// path, so the lines of a supply arrive in value order.
pub type SoldLine = Tup5<i64, i32, SqlDecimal<15, 2>, SqlDecimal<15, 2>, SqlDecimal<4, 2>>;

/// The line items by supply: `ΔL`'s batch for the first join, and `L⁻`.
pub type SoldLineVector = OrdIndexedZSet<SupplyNode, SoldLine>;

/// A row of `J₁ = L ⋈ PS` below its part: `(l_suppkey, l_orderkey, l_linenumber,
/// l_quantity, l_extendedprice, l_discount, ps_supplycost)`. It starts with the rest
/// of the trie's path, so the rows of a part arrive in value order.
pub type CostedLine =
    Tup7<i64, i64, i32, SqlDecimal<15, 2>, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Cost>;

/// `J₁` by part: `ΔJ₁`'s batch and `J₁⁻`.
pub type CostedLineVector = OrdIndexedZSet<PartNode, CostedLine>;

/// A line item's part name and its supply's cost, as the circuit's `join`
/// receives them: `(p_name, ps_supplycost)`.
pub type PricedPart = Tup2<SqlString, Cost>;

/// A line item of a part as a row of [`SoldLineVector`].
fn sold_line(part: &PartNode, line: &LineRow) -> (SupplyNode, SoldLine) {
    (
        Tup2(part.0, line.0),
        Tup5::new(line.1, line.2, line.6, line.3, line.4),
    )
}

/// A line item and its supply's cost as a row of [`CostedLineVector`].
fn costed_line(supply: &SupplyNode, line: &SoldLine, cost: Cost) -> (PartNode, CostedLine) {
    let Tup5(orderkey, linenumber, quantity, price, discount) = line.clone();
    (
        Tup1(supply.0),
        Tup7::new(
            supply.1, orderkey, linenumber, quantity, price, discount, cost,
        ),
    )
}

// ---- The readers ----

/// `PS⁺`: the supplies' costs after the transaction, at the supplies of `ΔL`.
pub struct SuppliesAfter;

impl ReaderDefinition for SuppliesAfter {
    type Index = Definition;
    type Key = SupplyNode;
    type Val = Cost;
    type Class = JoinPartner;
    type DeltaKey = PartNode;
    type DeltaVal = LineRow;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        let (part, supply) = unfold_supply(key, payload)?;
        Ok((Tup2(part.0, supply.0), supply.2))
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// `L⁻`: the line items before the transaction, at the supplies whose cost `ΔPS`
/// changes.
pub struct SoldLinesBefore;

impl ReaderDefinition for SoldLinesBefore {
    type Index = Definition;
    type Key = SupplyNode;
    type Val = SoldLine;
    type Class = JoinPartner;
    type DeltaKey = SupplyNode;
    type DeltaVal = Cost;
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

/// `J₁⁻`: the line items before the transaction, each with its supply's cost, at
/// the parts of `ΔP`.
pub struct CostedLinesBefore;

impl ReaderDefinition for CostedLinesBefore {
    type Index = Definition;
    type Key = PartNode;
    type Val = CostedLine;
    type Class = JoinPartner;
    type DeltaKey = PartNode;
    type DeltaVal = PartColumns;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_PART_BY_PARTKEY);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_part(key, payload)
    }
}

// ---- The hook ----

/// The part whose supplies the scan is passing.
#[derive(Default)]
struct OpenPart {
    /// Whether `ΔP` has a row of the part, so that `J₁⁻` needs its lines.
    costs_lines: bool,
    /// The last supply passed, if the part [`costs_lines`](Self::costs_lines): its
    /// `suppkey` and its cost before the transaction. A line of another supply, one
    /// that `Old` and `Dlt` lack, joins no supply.
    supply: Option<(i64, Weighted<Cost>)>,
}

/// V9's part of the scan: its three readers, and the part that it is passing.
pub(crate) struct Q9Query {
    supplies: Reader<SuppliesAfter>,
    lines: Reader<SoldLinesBefore>,
    costed: Reader<CostedLinesBefore>,
    part: OpenPart,
}

impl Q9Query {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            supplies: Reader::new()?,
            lines: Reader::new()?,
            costed: Reader::new()?,
            part: OpenPart::default(),
        })
    }

    /// The readers that note their requests in the capture of `Dlt`.
    pub(crate) fn capture_readers(&mut self) -> [&mut dyn DeltaReader<Definition>; 3] {
        [&mut self.supplies, &mut self.lines, &mut self.costed]
    }

    /// The readers of stored rows, which the routing fills: `PS⁺` and `L⁻`.
    pub(crate) fn stored_readers(&mut self) -> [&mut dyn StoredReader<Definition>; 2] {
        [&mut self.supplies, &mut self.lines]
    }

    /// A touched part begins.
    pub(crate) fn enter_group(&mut self, group: &[u8]) {
        self.part = OpenPart {
            costs_lines: self.costed.requests_mut().has(group),
            supply: None,
        };
    }

    /// The hook's step at an entry, before the entry is routed: at each supply, and
    /// at each line of a part that `ΔP` changes. `L⁻`'s request for a supply comes
    /// before its lines.
    pub(crate) fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let folded = position.key().ok_or("a routed position has a key")?;
        match folded.last().copied() {
            Some(INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY) => {
                let key = Definition::unfold(folded)?;
                self.supply_step(&key, position)
            }
            Some(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER)
                if self.part.costs_lines =>
            {
                let key = Definition::unfold(folded)?;
                self.line_step(&key, position)
            }
            _ => Ok(()),
        }
    }

    /// Supplies arrive in ascending order, each once.
    fn supply_step(
        &mut self,
        key: &Key,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let Key::PartsuppByPartkeySuppkey(path) = key else {
            return Err(format!("expected a Partsupp key, found {key:?}"));
        };
        let cost_of = |(payload, weight): &(Payload, i64)| -> Result<_, String> {
            Ok((unfold_supply(key, payload)?.1 .2, *weight))
        };
        let delta = position.dlt().iter().map(cost_of);
        if !consolidate(delta.collect::<Result<_, _>>()?)?.is_empty() {
            self.lines
                .request(&prefix_partkey_suppkey(path.partkey, path.suppkey))?;
        }
        if self.part.costs_lines {
            let old = position.decoded()?.old.iter().map(cost_of);
            let before = consolidate(old.collect::<Result<_, _>>()?)?;
            self.part.supply = Some((path.suppkey, before));
        }
        Ok(())
    }

    /// A line item of a part that `ΔP` changes: its rows of `J₁⁻`, `Old`'s line with
    /// `Old`'s cost of its supply. Lines arrive in ascending order, each once, after
    /// their supply.
    fn line_step(
        &mut self,
        key: &Key,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let Key::LineitemByPartkeySuppkeyOrderkeyLinenumber(path) = key else {
            return Err(format!("expected a Lineitem key, found {key:?}"));
        };
        let Some((suppkey, costs)) = &self.part.supply else {
            return Ok(());
        };
        if *suppkey != path.suppkey || costs.is_empty() {
            return Ok(());
        }
        let supply = Tup2(path.partkey, path.suppkey);
        let mut rows = Vec::new();
        for (payload, line_weight) in &position.decoded()?.old {
            let (part, line) = unfold_line(key, payload)?;
            let (_, sold) = sold_line(&part, &line);
            for (cost, cost_weight) in costs {
                let (_, costed) = costed_line(&supply, &sold, *cost);
                rows.push((costed, multiply_weights(*line_weight, *cost_weight)?));
            }
        }
        for (costed, weight) in consolidate(rows)? {
            self.costed
                .push_ordered_row(Tup1(path.partkey), costed, weight)?;
        }
        Ok(())
    }

    /// Seals the readers, so that the worker thread can share them.
    pub(crate) fn into_collected(self) -> Result<Q9Readers, String> {
        Ok(Q9Readers {
            supplies_after: self.supplies.into_sealed()?,
            lines_before: self.lines.into_sealed()?,
            costed_before: self.costed.into_sealed()?,
        })
    }
}

/// V9's own readers of one transaction, sealed.
pub(crate) struct Q9Readers {
    pub(crate) supplies_after: SealedReader<SuppliesAfter>,
    pub(crate) lines_before: SealedReader<SoldLinesBefore>,
    pub(crate) costed_before: SealedReader<CostedLinesBefore>,
}

impl Q9Readers {
    /// What each reader did. The names say the view, since the shared readers have
    /// an `L⁻`.
    pub(crate) fn counts(&self) -> [NamedReaderCounts; 3] {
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
            one_source("V9 PS+", self.supplies_after.counts()),
            one_source("V9 L-", self.lines_before.counts()),
            one_source("V9 J1-", self.costed_before.counts()),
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
    /// V9's `PS⁺`: the supplies' costs after the transaction, at the supplies of
    /// `ΔL`.
    pub fn supplies_after(
        &self,
        delta: &SpineSnapshot<SoldLineVector>,
    ) -> Result<SpineSnapshot<CostVector>, String> {
        self.transaction.partner(
            |readers| &readers.q9().supplies_after,
            delta,
            supply_request,
            "PS⁺",
        )
    }

    /// V9's `L⁻`: the line items before the transaction, at the supplies whose cost
    /// `ΔPS` changes.
    pub fn sold_lines_before(
        &self,
        delta: &SpineSnapshot<CostVector>,
    ) -> Result<SpineSnapshot<SoldLineVector>, String> {
        self.transaction.partner(
            |readers| &readers.q9().lines_before,
            delta,
            supply_request,
            "L⁻ at a supply",
        )
    }

    /// V9's `J₁⁻`: the line items before the transaction, each with its supply's
    /// cost, at the parts of `ΔP`.
    pub fn costed_lines_before(
        &self,
        delta: &SpineSnapshot<PartByPartkeyVector>,
    ) -> Result<SpineSnapshot<CostedLineVector>, String> {
        self.transaction.partner(
            |readers| &readers.q9().costed_before,
            delta,
            part_request,
            "J₁⁻",
        )
    }
}

/// `W = (L ⋈ PS) ⋈ P`, maintained as the [module docs](self) say, from the
/// transaction's driving deltas. `join` builds a row from a line item's supply, the
/// line item, and its part's name with the supply's cost.
pub fn join_lines_supplies_parts<F, OV>(
    lines: &Stream<RootCircuit, LineitemByPartkeyVector>,
    supplies: &Stream<RootCircuit, PartsuppByPartkeyVector>,
    parts: &Stream<RootCircuit, PartByPartkeyVector>,
    state: MipViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&SupplyNode, &SoldLine, &PricedPart) -> OV + Clone + 'static,
{
    let costs = supplies.map_index(|(part, supply)| (Tup2(part.0, supply.0), supply.2));
    let (supplies_after, lines_before) = (state.clone(), state.clone());
    let costed_lines = lines
        .map_index(|(part, line)| sold_line(part, line))
        .join_index_with_snapshot_readers(
            &costs,
            move |delta| {
                supplies_after
                    .supplies_after(delta)
                    .expect("Q9 PS+ reconstruction failed")
            },
            move |delta| {
                lines_before
                    .sold_lines_before(delta)
                    .expect("Q9 L- reconstruction failed")
            },
            |supply, line, cost| Some(costed_line(supply, line, *cost)),
        );
    let (parts_after, costed_before) = (state.clone(), state);
    costed_lines
        .join_index_with_snapshot_readers(
            parts,
            move |delta| {
                parts_after
                    .parts_after(delta)
                    .expect("Q9 P+ reconstruction failed")
            },
            move |delta| {
                costed_before
                    .costed_lines_before(delta)
                    .expect("Q9 J1- reconstruction failed")
            },
            move |part, costed, columns| {
                let Tup7(suppkey, orderkey, linenumber, quantity, price, discount, cost) =
                    costed.clone();
                let supply = Tup2(part.0, suppkey);
                let line = Tup5::new(orderkey, linenumber, quantity, price, discount);
                let priced = Tup2(columns.4.clone(), cost);
                Some((join(&supply, &line, &priced), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
