//! Q17's view over MI_P: the line items whose quantity is below a fifth of
//! their part's average.
//!
//! ```sql
//! SELECT p_partkey, p_brand, p_container, l_orderkey, l_linenumber, l_extendedprice
//! FROM Part JOIN Lineitem ON p_partkey = l_partkey
//! WHERE l_quantity < (SELECT 0.2 * AVG(i.l_quantity) FROM Lineitem AS i
//!                     WHERE i.l_partkey = p_partkey)
//! ```
//!
//! The comparison uses no substitution parameter, so it stays in the maintained
//! view as a residual condition of the join with the average (user decision of
//! 2026-12-04). The brand and the container are parameters and go to the
//! residual query, with the final sum.
//!
//! # The plan
//!
//! The plan is the workbook's (`key_trie_merged_index_order`, Section 4.E.13,
//! Table 4.19), which is native's too: line items join their part, then the
//! average per part (decided 2026-12-21).
//!
//! ```text
//! ΔJ₁  = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP              -- J₁ = L ⋈ P, V14's join
//! ΔA   = aggregate(weigh(ΔL))           -- A = γ_avg(L) per partkey
//! ΔV17 = σ(ΔJ₁ ⋈ A⁺ + J₁⁻ ⋈ ΔA)          -- σ: l_quantity < 0.2 * average
//! ```
//!
//! The aggregate is DBSP's own, with its two integrals read from the index, as
//! in COL's Q18 (user decisions of 2026-12-08 and 2026-12-18). The readers, all
//! at depth 1, the part:
//!
//! | Reader | Replaces | Requested by | State | Built by |
//! | --- | --- | --- | --- | --- |
//! | `P⁺` (shared) | the first join's read of `P` | `ΔL` | after | the routing |
//! | `L⁻` (shared) | the first join's read of `L` | `ΔP` | before | the routing |
//! | `S⁺` ([`QuantityTotalsAfter`]) | the aggregate's read of its input integral | `ΔL` | after | the hook |
//! | `A⁻` ([`AveragesBefore`]) | the upsert's read of `A` | `ΔL` | before | the hook |
//! | `A⁺` ([`AveragesAfter`]) | the second join's read of `A` | `ΔL` and `ΔP`, which cover `ΔJ₁` | after | the hook |
//! | `J₁⁻` ([`JoinedLinesBefore`]) | the second join's read of `J₁` | `ΔL`, which covers `ΔA` | before | the hook |
//!
//! `J₁⁻` cannot ask for exactly the parts of `ΔA`: whether an average changed is
//! known only after the part's last line. So it asks for every part with a
//! changed line, a superset.
//!
//! # The hook
//!
//! A group is a part, its row first and its lines after it. [`Q17Query`] opens
//! a part that `A⁺` requests, notes the part's rows before the transaction,
//! adds each line's quantity to the part's totals before and after, and builds
//! `J₁⁻`'s rows of each line as it passes, `Old`'s line with `Old`'s part. It
//! builds the rows of `S⁺`, `A⁻` and `A⁺` when the next group or the end of the
//! scan closes the part. The scan reads every entry of a part that the hook
//! opens.

use dbsp::{
    algebra::{AddAssignByRef, HasZero, MulByRef},
    circuit::RootCircuit,
    dynamic::DynWeight,
    mono::UpsertedKeys,
    trace::merged_index::{
        consolidate, multiply_weights, AggregateInput, DeltaReader, DrivingDelta, JoinPartner,
        MergedIndexDefinition, PartnerDefinition, PartnerState, Position, Reader, ReaderCounts,
        ReaderDefinition, SealedReader, SealedSharedReader, SharedReader, SourceCounts, SourceId,
        Weighted,
    },
    typed_batch::SpineSnapshot,
    utils::Tup3,
    DBData, OrdIndexedZSet, OrdWSet, OrdZSet, Stream, ZWeight,
};
use feldera_sqllib::{
    cast_to_SqlDecimal_SqlDecimal, cast_to_SqlDecimal_i64, div_SqlDecimal_SqlDecimal,
    times_SqlDecimal_SqlDecimal, SqlDecimal, SqlString,
};

use crate::{
    mip_deltas::{
        unfold_line, unfold_part, LineRow, LineitemByPartkeyVector, LinesDriving,
        PartByPartkeyVector, PartColumns, PartNode, PartsDriving,
    },
    mip_views::{by_lines, part_request, MipView, MipViews, NamedReaderCounts},
    Key, PartPartsuppLineitemDefinition as Definition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER, INDEX_ID_PART_BY_PARTKEY,
};

// ---- The aggregate and the predicate ----

/// A quantity, the type of `l_quantity` and of its SQL average.
pub type Quantity = SqlDecimal<15, 2>;

/// The type in which native's `AVG(l_quantity)` sums and divides.
type WideQuantity = SqlDecimal<38, 5>;

/// What the lines of one part total: `(sum, count, count)`, native's weight for
/// an average.
pub type QuantityTotal = Tup3<WideQuantity, i64, WideQuantity>;

/// What one line weighs: `(l_quantity, 1, 1)`.
fn weigh_quantity(line: &LineRow) -> QuantityTotal {
    let quantity = cast_to_SqlDecimal_SqlDecimal::<38, 5, 15, 2>(line.6)
        .expect("a DECIMAL(15, 2) value fits a DECIMAL(38, 5)");
    Tup3::new(quantity, 1, WideQuantity::ONE)
}

/// The average of a total of at least one line, computed as native does: the
/// quotient in `DECIMAL(38, 5)`, then cast to the type of `l_quantity`. Both
/// steps round toward zero.
fn average(total: &QuantityTotal) -> Quantity {
    let count = cast_to_SqlDecimal_i64::<38, 5>(total.1).expect("a line count fits its type");
    let quotient = div_SqlDecimal_SqlDecimal::<38, 5, 38, 5, 38, 5>(total.0, count);
    cast_to_SqlDecimal_SqlDecimal::<15, 2, 38, 5>(quotient)
        .expect("an average of DECIMAL(15, 2) values is one")
}

/// V17's predicate: `quantity < 0.2 * average`, in native's types.
pub fn is_small(quantity: Quantity, average: Quantity) -> bool {
    let fifth = SqlDecimal::<2, 1>::new(2, 1).expect("0.2 is a DECIMAL(2, 1)");
    let quantity = cast_to_SqlDecimal_SqlDecimal::<17, 3, 15, 2>(quantity)
        .expect("a DECIMAL(15, 2) value fits a DECIMAL(17, 3)");
    quantity < times_SqlDecimal_SqlDecimal::<2, 1, 15, 2, 17, 3>(fifth, average)
}

// ---- The batches and the readers ----

/// The aggregate's input integral as native keeps it: key-only rows weighed by
/// the total.
pub type QuantityTotals = OrdWSet<PartNode, QuantityTotal, DynWeight>;

/// `A`: the parts that have a line, with their average quantity.
pub type AverageByPartkeyVector = OrdIndexedZSet<PartNode, Quantity>;

/// A row of `J₁ = L ⋈ P` below its part: the line item, then its part's
/// `(p_brand, p_container)`. It starts with the line, whose value starts with
/// the rest of the trie's path, so the rows of a part arrive in value order.
pub type JoinedLine = Tup3<LineRow, SqlString, SqlString>;

/// `J₁` by part: `ΔJ₁`'s batch and `J₁⁻`.
pub type JoinedLineVector = OrdIndexedZSet<PartNode, JoinedLine>;

/// A line's part as `join` receives it: `(p_brand, p_container, average)`.
pub type JoinedPart = Tup3<SqlString, SqlString, Quantity>;

fn joined_line(line: &LineRow, part: &PartColumns) -> JoinedLine {
    Tup3::new(line.clone(), part.1.clone(), part.3.clone())
}

/// `S⁺`: the quantity totals after the transaction, at the parts of `ΔL`.
pub struct QuantityTotalsAfter;

impl ReaderDefinition for QuantityTotalsAfter {
    type Index = Definition;
    type Key = PartNode;
    type Val = ();
    type Class = AggregateInput<QuantityTotal>;
    type DeltaKey = PartNode;
    type DeltaVal = LineRow;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// `A⁻`: the averages before the transaction, at the parts of `ΔL`, for the
/// aggregate's upsert.
pub struct AveragesBefore;

impl ReaderDefinition for AveragesBefore {
    type Index = Definition;
    type Key = PartNode;
    type Val = Quantity;
    type Class = JoinPartner;
    type DeltaKey = PartNode;
    type DeltaVal = LineRow;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = QuantityTotalsAfter::DRIVING_DELTA;

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// `A⁺`: the averages after the transaction, at the parts of `ΔJ₁`. `ΔJ₁` has
/// rows at the parts of `ΔL` and of `ΔP`: one relation in one state, so one
/// reader with two sources.
pub struct AveragesAfter;

impl PartnerDefinition for AveragesAfter {
    type Index = Definition;
    type Key = PartNode;
    type Val = Quantity;
    type Class = JoinPartner;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 1;
}

/// `J₁⁻`: the line items before the transaction, each with its part before it,
/// at the parts of `ΔL`.
pub struct JoinedLinesBefore;

impl ReaderDefinition for JoinedLinesBefore {
    type Index = Definition;
    type Key = PartNode;
    type Val = JoinedLine;
    type Class = JoinPartner;
    type DeltaKey = PartNode;
    type DeltaVal = LineRow;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = QuantityTotalsAfter::DRIVING_DELTA;

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

// ---- The hook ----

/// The part whose lines the hook is totalling.
struct OpenPart {
    /// Whether `ΔL` has a line of the part, so that `S⁺`, `A⁻` and `J₁⁻` request
    /// it. A part that is open for its row alone is open for `A⁺`.
    has_changed_lines: bool,
    /// The part, once an entry of the group has named it.
    node: Option<PartNode>,
    /// The part's rows before the transaction, which `J₁⁻` joins with its lines.
    parts_before: Weighted<PartColumns>,
    /// The totals of the part's lines before the transaction (`Old`), and after
    /// it (`Old` plus `Dlt`).
    before: QuantityTotal,
    after: QuantityTotal,
}

/// V17's part of the scan: its four readers, and the part it is totalling.
pub(crate) struct Q17Query {
    totals: Reader<QuantityTotalsAfter>,
    averages_before: Reader<AveragesBefore>,
    averages_after: SharedReader<AveragesAfter>,
    /// `A⁺`'s sources: the one that `ΔL` drives, then the one that `ΔP` does.
    after_sources: [SourceId; 2],
    joined_before: Reader<JoinedLinesBefore>,
    open: Option<OpenPart>,
}

impl Q17Query {
    pub(crate) fn new() -> Result<Self, String> {
        let mut averages_after = SharedReader::<AveragesAfter>::new()?;
        let after_sources = [
            averages_after.add_source::<LinesDriving>()?,
            averages_after.add_source::<PartsDriving>()?,
        ];
        Ok(Self {
            totals: Reader::new()?,
            averages_before: Reader::new()?,
            averages_after,
            after_sources,
            joined_before: Reader::new()?,
            open: None,
        })
    }

    /// The readers that note their requests in the capture of `Dlt`.
    pub(crate) fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        let mut readers: Vec<&mut dyn DeltaReader<Definition>> = vec![
            &mut self.totals,
            &mut self.averages_before,
            &mut self.joined_before,
        ];
        let sources = self.averages_after.sources_mut().iter_mut();
        readers.extend(sources.map(|source| source as &mut dyn DeltaReader<Definition>));
        readers
    }

    /// Whether the hook opens `group`, and so needs every entry of it.
    pub(crate) fn opens(&self, group: &[u8]) -> bool {
        self.averages_after.contains(group)
    }

    /// Closes the part before this group, and opens this one if its lines or its
    /// row changed.
    pub(crate) fn enter_group(&mut self, group: &[u8]) -> Result<(), String> {
        self.close_part()?;
        self.open = self.opens(group).then(|| OpenPart {
            has_changed_lines: self.totals.requests().contains(group),
            node: None,
            parts_before: Vec::new(),
            before: QuantityTotal::zero(),
            after: QuantityTotal::zero(),
        });
        Ok(())
    }

    /// The hook's step at an entry of the open part, before the entry is routed.
    pub(crate) fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let Some(open) = &mut self.open else {
            return Ok(());
        };
        let folded = position.key().ok_or("a routed position has a key")?;
        match folded.last().copied() {
            Some(INDEX_ID_PART_BY_PARTKEY) => {
                let key = Definition::unfold(folded)?;
                let mut rows = Vec::new();
                for (payload, weight) in &position.decoded()?.old {
                    rows.push((unfold_part(&key, payload)?, *weight));
                }
                // A part that only `Dlt` inserts is named by its new row.
                open.node = rows.first().map(|((node, _), _)| *node);
                for (payload, _) in position.dlt() {
                    let (node, _) = unfold_part(&key, payload)?;
                    open.node.get_or_insert(node);
                }
                let columns = rows.into_iter().map(|((_, part), weight)| (part, weight));
                open.parts_before = consolidate(columns.collect())?;
            }
            Some(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER) => {
                let key = Definition::unfold(folded)?;
                let mut joined = Vec::new();
                for (payload, weight) in &position.decoded()?.old {
                    let (node, line) = unfold_line(&key, payload)?;
                    let quantity = weigh_quantity(&line).mul_by_ref(weight);
                    open.node = Some(node);
                    open.before.add_assign_by_ref(&quantity);
                    open.after.add_assign_by_ref(&quantity);
                    if open.has_changed_lines {
                        for (part, part_weight) in &open.parts_before {
                            let row = joined_line(&line, part);
                            joined.push((row, multiply_weights(*weight, *part_weight)?));
                        }
                    }
                }
                for (payload, weight) in position.dlt() {
                    let (node, quantity) = weighed_line(&key, payload, weight)?;
                    open.node = Some(node);
                    open.after.add_assign_by_ref(&quantity);
                }
                if let Some(node) = open.node {
                    // Two rows of a part that differ in columns V17 does not
                    // read join into equal rows, so their weights are summed.
                    for (row, weight) in consolidate(joined)? {
                        self.joined_before.push_ordered_row(node, row, weight)?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The last part of the scan ends here.
    pub(crate) fn finish(&mut self) -> Result<(), String> {
        self.close_part()
    }

    /// Closes the open part, if any, and builds its rows: the average after, if
    /// it has a line; and if `ΔL` has a line of it, the total after and the
    /// average before, each if there is a line to total. Parts end in ascending
    /// order, so the rows do too.
    fn close_part(&mut self) -> Result<(), String> {
        let Some(part) = self.open.take() else {
            return Ok(());
        };
        let Some(node) = part.node else {
            return Ok(());
        };
        if part.after.1 > 0 {
            self.averages_after
                .push_row(node, average(&part.after), 1)?;
            self.averages_after.end_entry()?;
        }
        if part.has_changed_lines {
            if part.before.1 > 0 {
                self.averages_before
                    .push_ordered_row(node, average(&part.before), 1)?;
            }
            if part.after.1 > 0 {
                self.totals.push_ordered_row(node, (), part.after)?;
            }
        }
        Ok(())
    }

    /// Seals the readers, so that the worker thread can share them.
    pub(crate) fn into_collected(self) -> Result<Q17Readers, String> {
        if self.open.is_some() {
            return Err("a part is still open: the scan did not finish V17".into());
        }
        Ok(Q17Readers {
            totals_after: self.totals.into_sealed()?,
            averages_before: self.averages_before.into_sealed()?,
            averages_after: self.averages_after.into_sealed()?,
            after_sources: self.after_sources,
            joined_before: self.joined_before.into_sealed()?,
        })
    }
}

/// The part of a line, and what the line adds to its total for its weight in a
/// run: what the circuit's `weigh` sums over `ΔL`.
fn weighed_line(
    key: &Key,
    payload: &Payload,
    weight: &ZWeight,
) -> Result<(PartNode, QuantityTotal), String> {
    let (node, line) = unfold_line(key, payload)?;
    Ok((node, weigh_quantity(&line).mul_by_ref(weight)))
}

/// V17's own readers of one transaction, sealed.
pub(crate) struct Q17Readers {
    pub(crate) totals_after: SealedReader<QuantityTotalsAfter>,
    pub(crate) averages_before: SealedReader<AveragesBefore>,
    pub(crate) averages_after: SealedSharedReader<AveragesAfter>,
    after_sources: [SourceId; 2],
    pub(crate) joined_before: SealedReader<JoinedLinesBefore>,
}

impl Q17Readers {
    /// What each reader did. `J₁⁻` names the view, since V9 has one too.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        let view = || MipView::V17.name().to_owned();
        let one_source = |reader, counts: ReaderCounts| NamedReaderCounts {
            reader,
            counts,
            sources: vec![(
                view(),
                SourceCounts {
                    requests: counts.requests,
                    entries_filtered: counts.entries_filtered,
                },
            )],
        };
        let [by_line, by_part] = self
            .after_sources
            .map(|source| self.averages_after.source_counts(source));
        vec![
            one_source("S+", self.totals_after.counts()),
            one_source("A-", self.averages_before.counts()),
            NamedReaderCounts {
                reader: "A+",
                counts: self.averages_after.counts(),
                sources: vec![(by_lines(view()), by_line), (view(), by_part)],
            },
            one_source("V17 J1-", self.joined_before.counts()),
        ]
    }
}

// ---- The partner reads and the circuit ----

impl MipViews {
    /// V17's `S⁺`: the quantity totals after the transaction, at the parts of
    /// the aggregate's delta.
    pub fn quantity_totals_after(
        &self,
        delta: &SpineSnapshot<QuantityTotals>,
    ) -> Result<SpineSnapshot<QuantityTotals>, String> {
        self.transaction.partner(
            |readers| &readers.q17().totals_after,
            delta,
            part_request,
            "S⁺",
        )
    }

    /// V17's `A⁻` for the aggregate's upsert: the averages before the
    /// transaction, at the keys of the upserts.
    pub fn averages_before_at_groups(
        &self,
        keys: &UpsertedKeys<'_, PartNode>,
    ) -> Result<SpineSnapshot<AverageByPartkeyVector>, String> {
        self.transaction.partner_for_keys(
            |readers| &readers.q17().averages_before,
            || keys.iter().cloned().collect(),
            part_request,
            "A⁻ at the aggregate's groups",
        )
    }

    /// V17's `A⁺`: the averages after the transaction, at the parts of `ΔJ₁`.
    pub fn averages_after(
        &self,
        delta: &SpineSnapshot<JoinedLineVector>,
    ) -> Result<SpineSnapshot<AverageByPartkeyVector>, String> {
        self.transaction.partner(
            |readers| &readers.q17().averages_after,
            delta,
            part_request,
            "A⁺",
        )
    }

    /// V17's `J₁⁻`: the line items before the transaction, each with its part
    /// before it, at the parts of `ΔA`.
    pub fn joined_lines_before(
        &self,
        delta: &SpineSnapshot<AverageByPartkeyVector>,
    ) -> Result<SpineSnapshot<JoinedLineVector>, String> {
        self.transaction.partner(
            |readers| &readers.q17().joined_before,
            delta,
            part_request,
            "J₁⁻",
        )
    }
}

/// `V17`, maintained as the [module docs](self) say. `join` builds a row of the
/// view from a line item that passes and its part with the part's average.
pub fn view_v17<F, OV>(
    lines: &Stream<RootCircuit, LineitemByPartkeyVector>,
    parts: &Stream<RootCircuit, PartByPartkeyVector>,
    state: MipViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&PartNode, &LineRow, &JoinedPart) -> OV + Clone + 'static,
{
    let [parts_after, lines_before, totals, groups, averages_after, joined_before] =
        std::array::from_fn(|_| state.clone());
    let joined_lines = lines.join_index_with_snapshot_readers(
        parts,
        move |delta| {
            parts_after
                .parts_after(delta)
                .expect("Q17 P+ reconstruction failed")
        },
        move |delta| {
            lines_before
                .lines_before(delta)
                .expect("Q17 L- reconstruction failed")
        },
        |node, line, part| Some((*node, joined_line(line, part))),
    );
    let averages_delta = lines
        .map_index(|(part, line)| (*part, weigh_quantity(line)))
        .aggregate_linear_postprocess_with_snapshot_readers(
            |quantity: &QuantityTotal| *quantity,
            |total| average(&total),
            move |delta| {
                totals
                    .quantity_totals_after(delta)
                    .expect("Q17 S+ reconstruction failed")
            },
            move |keys| {
                groups
                    .averages_before_at_groups(keys)
                    .expect("Q17 A- reconstruction failed")
            },
        );
    joined_lines
        .join_index_with_snapshot_readers(
            &averages_delta,
            move |delta| {
                averages_after
                    .averages_after(delta)
                    .expect("Q17 A+ reconstruction failed")
            },
            move |delta| {
                joined_before
                    .joined_lines_before(delta)
                    .expect("Q17 J1- reconstruction failed")
            },
            move |node, joined, average| {
                let Tup3(line, brand, container) = joined;
                let part = Tup3::new(brand.clone(), container.clone(), *average);
                is_small(line.6, *average).then(|| (join(node, line, &part), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
