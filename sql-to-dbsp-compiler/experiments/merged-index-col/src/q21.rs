//! Query-specific partner reads for Q21's view circuit, the eleventh and last view of COL's one
//! scan.
//!
//! Q21 lists the late lines of fulfilled orders whose supplier is the only late one of the order
//! and not the only one: the TPC-H workbook's view, adopted unchanged (decided 2026-12-22):
//!
//! ```sql
//! CREATE MATERIALIZED VIEW V21 AS
//! SELECT o_custkey, o_orderkey, l1.l_linenumber, s_name, n_name
//! FROM Supplier JOIN Lineitem l1 ON s_suppkey = l1.l_suppkey
//!   JOIN Orders ON o_orderkey = l1.l_orderkey JOIN Nation ON s_nationkey = n_nationkey
//! WHERE o_orderstatus = 'F' AND l1.l_receiptdate > l1.l_commitdate
//!   AND EXISTS (SELECT * FROM Lineitem l2
//!               WHERE l2.l_orderkey = l1.l_orderkey AND l2.l_suppkey <> l1.l_suppkey)
//!   AND NOT EXISTS (SELECT * FROM Lineitem l3
//!                   WHERE l3.l_orderkey = l1.l_orderkey AND l3.l_suppkey <> l1.l_suppkey
//!                     AND l3.l_receiptdate > l3.l_commitdate);
//! ```
//!
//! # The native plan and its reconstruction
//!
//! Calcite decorrelates both subqueries by the pairs `(orderkey, suppkey)` of the main join. The
//! trie pipeline keeps every DBSP operator of that plan below Supplier and Nation (the
//! subqueries correlate only on `l1`'s columns, so they commute with the joins to `NS`), with
//! one run of each operator for both subqueries (decided 2026-12-22):
//!
//! ```text
//! LO   = σ_late(L) ⋈ σ_F(O)                       -- by pair (custkey, orderkey, suppkey)
//! P    = distinct(π_pair(LO))
//! PL   = P ⋈_order L  where l2.suppkey ≠ p.suppkey -- row (pair, (1, l2 is late))
//! EA   = aggregate_linear(PL)                       -- per pair: (n_other, late_other)
//! V21ₚ = σ_{n_other > 0 ∧ late_other = 0}(EA ⋈ LO)  -- the left join becomes an inner join
//! ```
//!
//! The expansions are `ΔLO = ΔL_late ⋈ O_F⁺ + L_late⁻ ⋈ ΔO_F`, `ΔPL = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP` and
//! `ΔV21ₚ = ΔEA ⋈ LO⁺ + EA⁻ ⋈ ΔLO`. Above the sort boundary, in `q3-trie-view-circuit`, the
//! rows re-index by `l_suppkey` into V21's own stored `W`, then join Supplier and Nation.
//!
//! | Reader | Replaces | Requested by | State |
//! | --- | --- | --- | --- |
//! | `O⁺` (shared; source [`LateLines`]) | `LO`'s read of the orders | the late lines of `ΔL` | after |
//! | `L⁻` (shared; sources [`LateLines`], [`OrdersDriving`]) | `LO`'s and `PL`'s reads of the lines | the late lines of `ΔL` and the orders of `ΔO` | before |
//! | `LO⁻` ([`LoWeightsBefore`]) | `distinct`'s read of its input integral | the orders of the hook | before |
//! | `P⁺` ([`PairsAfter`]) | `PL`'s read of `P` | the lines of `ΔL` | after |
//! | `N⁺` ([`ExistsTotalsAfter`]) | the aggregate's read of its input integral | the orders of the hook | after |
//! | `D⁻` ([`ExistsOutputBefore`]) | the upsert's and the join's reads of `EA` | the orders of the hook | before |
//! | `LO⁺` ([`LoLinesAfter`]) | the final join's read of `LO` | the orders of the hook | after |
//!
//! # The hook
//!
//! [`Q21Query`] is the per-node hook ([`crate::per_node::NodeAccumulator`]) at an order, but its
//! readers are keyed by the order and a column of its lines, the supplier. The pair
//! `(custkey, orderkey, suppkey)` is not a trie node, yet it sorts under the order's prefix, so
//! every request is an order node and every read stays inside that node's lines. The hook opens
//! an order if `P⁺` requests it (the order has a line in `ΔL`) or `ΔO` has a row there, adds every
//! line's contribution to its supplier's counts before (`Old`) and after (`Old` plus `Dlt`), and
//! when the order ends emits the five readers' rows for each supplier, in ascending order.
//! Requests of the hook-built readers are the orders it opens, a superset of the keys of the
//! circuit's deltas.

use std::collections::BTreeMap;

use dbsp::{
    circuit::RootCircuit,
    mono::UpsertedKeys,
    trace::merged_index::{
        AggregateInput, DeltaReader, DrivingDelta, JoinPartner, MergedIndexDefinition,
        PartnerState, Position, Reader, ReaderDefinition, SealedReader, SourceId, StoredReader,
        ZSetInput,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup3},
    DBData, OrdIndexedZSet, OrdWSet, OrdZSet, Stream, ZWeight,
};

use dbsp::dynamic::DynWeight;
use feldera_sqllib::SqlString;

use super::{
    col_deltas::{unfold_line_row, LineRow, OrdersDriving},
    col_scan::{LinesByNodeVector, OrderAfter, OrderNode, OrdersByNodeVector, SharedReaders},
    col_transaction::ColQuery,
    col_views::{order_request, ColViews, NamedReaderCounts},
    q4::{is_late, LateLines},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// The order status that the view keeps: `o_orderstatus = 'F'`.
const FULFILLED: &str = "F";

/// A pair of the main join: `(custkey, orderkey, suppkey)`. The custkey is the trie's, so the pair
/// sorts under its order's prefix.
pub type Pair = Tup3<i64, i64, i64>;

/// What a pair's aggregate totals: `(n_other, late_other)`, the number of lines of the order from
/// another supplier, and the number of those that are late. The first is the aggregate's count
/// (a pair has an input row iff it is not zero), so it is the `EXISTS`; the second is native's
/// `NOT EXISTS`, a linear count in place of `MIN` (decided 2026-12-22, as V22).
pub type ExistsTotal = Tup2<i64, i64>;

/// Whether an order is fulfilled (`o_orderstatus = 'F'`), over `O⁺`'s and `ΔO`'s status.
pub fn is_fulfilled(status: &SqlString) -> bool {
    status.str() == FULFILLED
}

/// A pair's line items under `LO`: one row per late line of a fulfilled order, keyed by its pair.
pub type LoByPair = OrdIndexedZSet<Pair, i32>;

/// `P`, the distinct pairs, as a Z-set.
pub type PairSet = OrdZSet<Pair>;

/// The pairs of the order's lines, `P` indexed by its order node.
pub type PairsByNode = OrdIndexedZSet<OrderNode, i64>;

/// The aggregate's input integral: key-only rows weighed by the total.
pub type ExistsTotals = OrdWSet<Pair, ExistsTotal, DynWeight>;

/// `EA`: one row `(pair, total)` for every pair whose total is not zero.
pub type ExistsOutputs = OrdIndexedZSet<Pair, ExistsTotal>;

/// `V21ₚ` as the trie pipeline emits it, indexed by the supplier: `(custkey, orderkey,
/// linenumber)`.
pub type SuppliedLineRows = OrdIndexedZSet<Tup1<i64>, Tup3<i64, i64, i32>>;

// ---- The reader definitions ----

/// The request prefix of a pair's order, and its description for errors.
fn pair_request(pair: &Pair) -> (Vec<u8>, String) {
    order_request(&Tup2(pair.0, pair.1))
}

/// `LO⁻`: the weight of each pair in `LO` before the transaction, the number of the pair's late
/// lines if the order was fulfilled. `distinct` reads it at the pairs of `ΔLO`.
pub struct LoWeightsBefore;

impl ReaderDefinition for LoWeightsBefore {
    type Index = Definition;
    type Key = Pair;
    type Val = ();
    type Class = ZSetInput;
    type DeltaKey = Pair;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    const REQUEST_PATH_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
}

/// `P⁺`: the pairs after the transaction, indexed by their order node: `(order, suppkey)` for each
/// supplier with a late line in the order, if the order is fulfilled. Its requests are the orders
/// of `ΔL`, noted in the capture of `Dlt` (no row of `ΔL` is filtered, so it has no filter); the
/// hook builds its rows.
pub struct PairsAfter;

impl ReaderDefinition for PairsAfter {
    type Index = Definition;
    type Key = OrderNode;
    type Val = i64;
    type Class = JoinPartner;
    type DeltaKey = OrderNode;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
}

/// `N⁺`: the aggregate's input integral after the transaction, at the pairs of `ΔPL`: a key-only
/// row for each pair of `P` whose order has a line of another supplier, weighed by the pair's
/// total.
pub struct ExistsTotalsAfter;

impl ReaderDefinition for ExistsTotalsAfter {
    type Index = Definition;
    type Key = Pair;
    type Val = ();
    type Class = AggregateInput<ExistsTotal>;
    type DeltaKey = Pair;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    const REQUEST_PATH_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
}

/// `D⁻`: the aggregate's output before the transaction, `(pair, total)` for each pair of `P`
/// before with a line of another supplier. The upsert reads it at the aggregate's groups and the
/// final join at the pairs of `ΔLO`; one reader for both.
pub struct ExistsOutputBefore;

impl ReaderDefinition for ExistsOutputBefore {
    type Index = Definition;
    type Key = Pair;
    type Val = ExistsTotal;
    type Class = JoinPartner;
    type DeltaKey = Pair;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    const REQUEST_PATH_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
}

/// `LO⁺`: the late lines of fulfilled orders after the transaction, `(pair, linenumber)`, at the
/// pairs of `ΔEA`.
pub struct LoLinesAfter;

impl ReaderDefinition for LoLinesAfter {
    type Index = Definition;
    type Key = Pair;
    type Val = i32;
    type Class = JoinPartner;
    type DeltaKey = Pair;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    const REQUEST_PATH_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
}

// ---- The hook ----

/// How many lines and how many late lines a supplier has in the open order.
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    lines: i64,
    late: i64,
}

/// A supplier's counts in the open order, before the transaction and after it.
#[derive(Clone, Copy, Debug, Default)]
struct SupplierCounts {
    before: Counts,
    after: Counts,
}

/// The order whose lines the hook is accumulating.
struct OpenOrder {
    node: OrderNode,
    /// The order's request prefix.
    prefix: Vec<u8>,
    /// Whether `P⁺` requests the order (a line of `ΔL`), so that the hook builds its rows.
    counted: bool,
    /// Whether the order is fulfilled before the transaction and after it.
    fulfilled_before: bool,
    fulfilled_after: bool,
    /// Each supplier's counts, ascending by supplier.
    suppliers: BTreeMap<i64, SupplierCounts>,
    /// The late lines after the transaction, `(supplier, linenumber)` with their weights.
    late_after: BTreeMap<(i64, i32), ZWeight>,
}

impl OpenOrder {
    fn new(node: OrderNode, prefix: Vec<u8>, counted: bool) -> Self {
        Self {
            node,
            prefix,
            counted,
            fulfilled_before: false,
            fulfilled_after: false,
            suppliers: BTreeMap::new(),
            late_after: BTreeMap::new(),
        }
    }

    /// Adds `weight` copies of a line, before the transaction if `in_old`, and after it always.
    fn add_line(&mut self, line: &LineRow, weight: ZWeight, in_old: bool) {
        let supplier = line.8;
        let late = i64::from(is_late(line));
        let counts = self.suppliers.entry(supplier).or_default();
        if in_old {
            counts.before.lines += weight;
            counts.before.late += late * weight;
        }
        counts.after.lines += weight;
        counts.after.late += late * weight;
        if late == 1 {
            *self.late_after.entry((supplier, line.0)).or_default() += weight;
        }
    }
}

/// Whether the status of the order payloads at a position, weighed, is fulfilled.
fn fulfilled_weight<'a>(payloads: impl Iterator<Item = (&'a Payload, &'a ZWeight)>) -> ZWeight {
    payloads
        .filter_map(|(payload, weight)| match payload {
            Payload::OrdersByCustkeyOrderkey(order) if is_fulfilled(&order.o_orderstatus) => {
                Some(*weight)
            }
            _ => None,
        })
        .sum()
}

/// Q21 as a query of COL's scan: its five hook-built readers and its sources on the shared `O⁺`
/// and `L⁻`, registered when it is built.
pub(crate) struct Q21Query {
    lo_before: Reader<LoWeightsBefore>,
    pairs_after: Reader<PairsAfter>,
    totals_after: Reader<ExistsTotalsAfter>,
    output_before: Reader<ExistsOutputBefore>,
    lo_after: Reader<LoLinesAfter>,
    open: Option<OpenOrder>,
    /// The request prefix of the last order the scan has reached, at its own entry or at its
    /// first line, so that an order is visited once.
    reached: Option<Vec<u8>>,
    /// [`LateLines`] on the shared `O⁺`.
    orders_source: SourceId,
    /// [`LateLines`] and [`OrdersDriving`] on the shared `L⁻`.
    late_lines_source: SourceId,
    orders_driving_source: SourceId,
}

impl Q21Query {
    /// Registers V21's sources on `shared`'s `O⁺` and `L⁻`.
    pub(crate) fn new(shared: &mut SharedReaders) -> Result<Self, String> {
        Ok(Self {
            lo_before: Reader::new()?,
            pairs_after: Reader::new()?,
            totals_after: Reader::new()?,
            output_before: Reader::new()?,
            lo_after: Reader::new()?,
            open: None,
            reached: None,
            orders_source: shared.orders_after.add_source::<LateLines>()?,
            late_lines_source: shared.lines_before.add_source::<LateLines>()?,
            orders_driving_source: shared.lines_before.add_source::<OrdersDriving>()?,
        })
    }

    /// Seals the readers.
    pub(crate) fn into_collected(self) -> Result<Q21Readers, String> {
        if self.open.is_some() {
            return Err("an order is still open: the scan did not finish the query".into());
        }
        Ok(Q21Readers {
            lo_before: self.lo_before.into_sealed()?,
            pairs_after: self.pairs_after.into_sealed()?,
            totals_after: self.totals_after.into_sealed()?,
            output_before: self.output_before.into_sealed()?,
            lo_after: self.lo_after.into_sealed()?,
            orders_source: self.orders_source,
            late_lines_source: self.late_lines_source,
            orders_driving_source: self.orders_driving_source,
        })
    }

    /// Closes the open order: emits, for each supplier of the order in ascending order, the rows
    /// of the five readers.
    fn close_order(&mut self) -> Result<(), String> {
        let Some(order) = self.open.take() else {
            return Ok(());
        };
        let Tup2(custkey, orderkey) = order.node;
        let total_before = order
            .suppliers
            .values()
            .fold(Counts::default(), |sum, s| Counts {
                lines: sum.lines + s.before.lines,
                late: sum.late + s.before.late,
            });
        let total_after = order
            .suppliers
            .values()
            .fold(Counts::default(), |sum, s| Counts {
                lines: sum.lines + s.after.lines,
                late: sum.late + s.after.late,
            });
        for (&supplier, counts) in &order.suppliers {
            let pair = Tup3(custkey, orderkey, supplier);
            // `LO`'s weight at the pair: the supplier's late lines of a fulfilled order.
            let weight_before = if order.fulfilled_before {
                counts.before.late
            } else {
                0
            };
            let weight_after = if order.fulfilled_after {
                counts.after.late
            } else {
                0
            };
            if weight_before > 0 {
                self.lo_before.push_ordered_row(pair, (), weight_before)?;
            }
            if order.counted && weight_after > 0 {
                self.pairs_after.push_ordered_row(order.node, supplier, 1)?;
            }
            if weight_after > 0 {
                let other = Tup2(
                    total_after.lines - counts.after.lines,
                    total_after.late - counts.after.late,
                );
                if other.0 != 0 {
                    self.totals_after.push_ordered_row(pair, (), other)?;
                }
            }
            if weight_before > 0 {
                let other = Tup2(
                    total_before.lines - counts.before.lines,
                    total_before.late - counts.before.late,
                );
                if other.0 > 0 {
                    self.output_before.push_ordered_row(pair, other, 1)?;
                }
            }
        }
        if order.fulfilled_after {
            for (&(supplier, linenumber), &weight) in &order.late_after {
                if weight != 0 {
                    self.lo_after.push_ordered_row(
                        Tup3(custkey, orderkey, supplier),
                        linenumber,
                        weight,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// The request prefix of the order at or above `folded`.
    fn order_prefix(&self, folded: &[u8]) -> Result<Vec<u8>, String> {
        Ok(folded
            .get(..self.pairs_after.request_width())
            .ok_or_else(|| format!("key {folded:?} is shorter than its order's request prefix"))?
            .to_vec())
    }

    /// Closes the order before this one and opens this one if `P⁺` requests it or `ΔO` has a row
    /// at the position (`order_here`). An open order is requested for the other four readers.
    fn open_order(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        order_here: bool,
    ) -> Result<(), String> {
        self.close_order()?;
        let folded = position.key().ok_or("a routed position has a key")?;
        let prefix = self.order_prefix(folded)?;
        self.reached = Some(prefix.clone());
        let counted = self.pairs_after.requests_mut().has(&prefix);
        if !counted && !order_here {
            return Ok(());
        }
        let node = match Definition::unfold(folded)? {
            Key::OrdersByCustkeyOrderkey(key) => Tup2(key.custkey, key.orderkey),
            Key::LineitemByCustkeyOrderkeyLinenumber(key) => Tup2(key.custkey, key.orderkey),
            other => {
                return Err(format!(
                    "expected an Orders or Lineitem key, found {other:?}"
                ))
            }
        };
        self.lo_before.request(&prefix)?;
        self.totals_after.request(&prefix)?;
        self.output_before.request(&prefix)?;
        self.lo_after.request(&prefix)?;
        let mut order = OpenOrder::new(node, prefix, counted);
        // The order's own entry, if the position is one, gives its status.
        if matches!(Definition::unfold(folded)?, Key::OrdersByCustkeyOrderkey(_)) {
            let dlt = fulfilled_weight(position.dlt().iter().map(|(p, w)| (p, w)));
            let old = if position.in_old() {
                fulfilled_weight(position.decoded()?.old.iter().map(|(p, w)| (p, w)))
            } else {
                0
            };
            order.fulfilled_before = old > 0;
            order.fulfilled_after = old + dlt > 0;
        }
        self.open = Some(order);
        Ok(())
    }

    /// The line step: adds the line at this position, before and after the transaction, to the
    /// open order, if it belongs to it. An order with no entry of its own (its lines arrived
    /// first) is reached at its first line and opened then.
    fn line_position(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        let folded = position.key().ok_or("a routed position has a key")?;
        let prefix = self.order_prefix(folded)?;
        if self.reached.as_ref() != Some(&prefix) {
            self.open_order(position, false)?;
        }
        let Some(order) = &self.open else {
            return Ok(());
        };
        let folded = position.key().ok_or("a routed position has a key")?;
        if !folded.starts_with(&order.prefix) {
            return Ok(());
        }
        let key = Definition::unfold(folded)?;
        let mut lines = Vec::new();
        for (payload, weight) in position.dlt() {
            let (_, line) = unfold_line_row(&key, payload)?;
            lines.push((line, *weight, false));
        }
        if position.in_old() {
            for (payload, weight) in &position.decoded()?.old {
                let (_, line) = unfold_line_row(&key, payload)?;
                lines.push((line, *weight, true));
            }
        }
        let order = self.open.as_mut().expect("the order was open above");
        for (line, weight, in_old) in lines {
            order.add_line(&line, weight, in_old);
        }
        Ok(())
    }
}

impl ColQuery for Q21Query {
    /// `P⁺` notes its requests in the capture of `Dlt`; the other readers' requests come from the
    /// hook.
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        vec![&mut self.pairs_after]
    }

    /// Every reader's rows are built by the hook, so the routing has none to fill.
    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        Vec::new()
    }

    /// A new group ends the last order of the previous one.
    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        self.close_order()
    }

    /// The hook's step at a position, before the routing. An order closes the one before it and
    /// opens if `P⁺` requests it or `ΔO` has a row there; a line of an open order is counted; a
    /// customer needs no step.
    fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        _shared: &mut SharedReaders,
    ) -> Result<(), String> {
        let stream = *position
            .key()
            .and_then(|key| key.last())
            .ok_or("a routed position has a key")?;
        match stream {
            INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY => {
                let order_here = !position.dlt().is_empty();
                self.open_order(position, order_here)
            }
            INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER => self.line_position(position),
            _ => Ok(()),
        }
    }

    /// The last order of the scan ends here.
    fn finish(&mut self) -> Result<(), String> {
        self.close_order()
    }
}

/// Q21's readers of one transaction, sealed.
pub(crate) struct Q21Readers {
    pub(crate) lo_before: SealedReader<LoWeightsBefore>,
    pub(crate) pairs_after: SealedReader<PairsAfter>,
    pub(crate) totals_after: SealedReader<ExistsTotalsAfter>,
    pub(crate) output_before: SealedReader<ExistsOutputBefore>,
    pub(crate) lo_after: SealedReader<LoLinesAfter>,
    /// V21's source on the shared `O⁺`, and its two on `L⁻`, to read their requests apart.
    pub(crate) orders_source: SourceId,
    pub(crate) late_lines_source: SourceId,
    pub(crate) orders_driving_source: SourceId,
}

impl Q21Readers {
    /// What each reader did, for the view `V21`.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::single("V21", "LO-", self.lo_before.counts()),
            NamedReaderCounts::single("V21", "P+", self.pairs_after.counts()),
            NamedReaderCounts::single("V21", "N+", self.totals_after.counts()),
            NamedReaderCounts::single("V21", "D-", self.output_before.counts()),
            NamedReaderCounts::single("V21", "LO+", self.lo_after.counts()),
        ]
    }
}

// ---- The state's partner reads and the view ----

impl ColViews {
    /// `LO⁻` for `distinct`: the weights before the transaction at the pairs of `ΔP`'s input.
    pub fn q21_lo_weights_before(
        &self,
        delta: &SpineSnapshot<PairSet>,
    ) -> Result<SpineSnapshot<PairSet>, String> {
        self.transaction.views().partner(
            |readers| &readers.q21().lo_before,
            delta,
            pair_request,
            "Q21 LO⁻",
        )
    }

    /// `P⁺`: the pairs after the transaction at the orders of `ΔL`.
    pub fn q21_pairs_after(
        &self,
        delta: &SpineSnapshot<LinesByNodeVector>,
    ) -> Result<SpineSnapshot<PairsByNode>, String> {
        self.transaction.views().partner(
            |readers| &readers.q21().pairs_after,
            delta,
            order_request,
            "Q21 P⁺",
        )
    }

    /// `N⁺`: the aggregate's input integral after the transaction at the pairs of its delta.
    pub fn q21_totals_after(
        &self,
        delta: &SpineSnapshot<ExistsTotals>,
    ) -> Result<SpineSnapshot<ExistsTotals>, String> {
        self.transaction.views().partner(
            |readers| &readers.q21().totals_after,
            delta,
            pair_request,
            "Q21 N⁺",
        )
    }

    /// `D⁻` for the aggregate's upsert: at the keys of the upserts.
    pub fn q21_output_before_at_groups(
        &self,
        keys: &UpsertedKeys<'_, Pair>,
    ) -> Result<SpineSnapshot<ExistsOutputs>, String> {
        self.transaction.views().partner_for_keys(
            |readers| &readers.q21().output_before,
            || keys.iter().cloned().collect(),
            pair_request,
            "Q21 D⁻ at the aggregate's groups",
        )
    }

    /// `D⁻` for the final join: at the pairs of `ΔLO`.
    pub fn q21_output_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Pair, V>>,
    ) -> Result<SpineSnapshot<ExistsOutputs>, String> {
        self.transaction.views().partner(
            |readers| &readers.q21().output_before,
            delta,
            pair_request,
            "Q21 D⁻",
        )
    }

    /// `LO⁺`: the late lines of fulfilled orders after the transaction at the pairs of `ΔEA`.
    pub fn q21_lo_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Pair, V>>,
    ) -> Result<SpineSnapshot<LoByPair>, String> {
        self.transaction.views().partner(
            |readers| &readers.q21().lo_after,
            delta,
            pair_request,
            "Q21 LO⁺",
        )
    }
}

/// `V21`'s trie pipeline: the late lines of fulfilled orders whose supplier has a line of another
/// supplier in the order and none of them late, `(l_suppkey; custkey, orderkey, linenumber)`,
/// maintained as the native plan does ([module docs](self)).
///
/// `lines` is `ΔL` and `orders` is `ΔO`, both at their order node. σ_late is applied to `ΔL`
/// below the first join and σ_F to `ΔO` and, for `O⁺`'s row, in the join's row function, so the
/// contract check sees only the requested keys.
pub fn view_v21(
    lines: &Stream<RootCircuit, LinesByNodeVector>,
    orders: &Stream<RootCircuit, OrdersByNodeVector>,
    state: ColViews,
) -> Stream<RootCircuit, SuppliedLineRows> {
    let (orders_after, lines_before_for_lo, lo_before) =
        (state.clone(), state.clone(), state.clone());
    let (pairs_after, lines_before_for_pairs) = (state.clone(), state.clone());
    let (totals_after, output_at_groups, output_for_join, lo_after) =
        (state.clone(), state.clone(), state.clone(), state.clone());

    // LO = σ_late(L) ⋈ σ_F(O), by pair: ΔLO = ΔL_late ⋈ O_F⁺ + L_late⁻ ⋈ ΔO_F.
    let lo: Stream<RootCircuit, LoByPair> = lines
        .filter(|(_, line)| is_late(line))
        .join_index_with_snapshot_readers(
            &orders.filter(|(_, order)| is_fulfilled(&order.2)),
            move |delta| {
                orders_after
                    .orders_after(delta)
                    .unwrap_or_else(|error| panic!("Q21 O⁺ reconstruction failed: {error}"))
            },
            move |delta| {
                lines_before_for_lo
                    .lines_before(delta)
                    .unwrap_or_else(|error| panic!("Q21 L⁻ reconstruction failed: {error}"))
            },
            |node: &OrderNode, line: &LineRow, order: &OrderAfter| {
                (is_late(line) && is_fulfilled(&order.2))
                    .then_some((Tup3(node.0, node.1, line.8), line.0))
            },
        );

    // P = distinct(π_pair(LO)), reading LO's weights before the transaction.
    let pairs: Stream<RootCircuit, PairSet> = lo
        .map(|(pair, _)| *pair)
        .distinct_with_snapshot_reader(move |delta| {
            lo_before
                .q21_lo_weights_before(delta)
                .unwrap_or_else(|error| panic!("Q21 LO⁻ reconstruction failed: {error}"))
        });
    let pairs_by_node: Stream<RootCircuit, PairsByNode> =
        pairs.map_index(|pair| (Tup2(pair.0, pair.1), pair.2));

    // PL = P ⋈_order L with l2.suppkey ≠ p.suppkey: ΔPL = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP, each row weighed
    // by (1, l2 is late) and keyed by its pair.
    let other_lines: Stream<RootCircuit, OrdIndexedZSet<Pair, ExistsTotal>> = lines
        .join_index_with_snapshot_readers(
            &pairs_by_node,
            move |delta| {
                pairs_after
                    .q21_pairs_after(delta)
                    .unwrap_or_else(|error| panic!("Q21 P⁺ reconstruction failed: {error}"))
            },
            move |delta| {
                lines_before_for_pairs
                    .lines_before(delta)
                    .unwrap_or_else(|error| panic!("Q21 L⁻ reconstruction failed: {error}"))
            },
            |node: &OrderNode, line: &LineRow, supplier: &i64| {
                (line.8 != *supplier).then(|| {
                    (
                        Tup3(node.0, node.1, *supplier),
                        Tup2(1, i64::from(is_late(line))),
                    )
                })
            },
        );

    // EA = aggregate_linear(PL): each pair's (n_other, late_other).
    let exists: Stream<RootCircuit, ExistsOutputs> = other_lines
        .aggregate_linear_postprocess_with_snapshot_readers(
            |total: &ExistsTotal| *total,
            |total| total,
            move |delta| {
                totals_after
                    .q21_totals_after(delta)
                    .unwrap_or_else(|error| panic!("Q21 N⁺ reconstruction failed: {error}"))
            },
            move |keys| {
                output_at_groups
                    .q21_output_before_at_groups(keys)
                    .unwrap_or_else(|error| {
                        panic!("Q21 D⁻ reconstruction failed for the aggregate: {error}")
                    })
            },
        );

    // V21ₚ = σ(EA ⋈ LO): ΔEA ⋈ LO⁺ + EA⁻ ⋈ ΔLO, kept where the order has a line of another
    // supplier (n_other > 0) and none of them is late (late_other = 0), re-keyed by supplier.
    exists.join_index_with_snapshot_readers(
        &lo,
        move |delta| {
            lo_after
                .q21_lo_after(delta)
                .unwrap_or_else(|error| panic!("Q21 LO⁺ reconstruction failed: {error}"))
        },
        move |delta| {
            output_for_join
                .q21_output_before(delta)
                .unwrap_or_else(|error| {
                    panic!("Q21 D⁻ reconstruction failed for the join: {error}")
                })
        },
        |pair: &Pair, total: &ExistsTotal, linenumber: &i32| {
            (total.0 > 0 && total.1 == 0)
                .then_some((Tup1(pair.2), Tup3(pair.0, pair.1, *linenumber)))
        },
    )
}

#[cfg(test)]
mod tests;
