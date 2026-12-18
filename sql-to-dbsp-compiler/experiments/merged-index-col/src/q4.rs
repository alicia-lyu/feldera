//! Query-specific partner reads for Q4's view circuit, the third query of COL's one scan.
//!
//! Q4 counts, per `o_orderpriority`, the orders of a date window that have a late line
//! (`l_commitdate < l_receiptdate`). By the predicate rule of 2026-12-04, the late-line test has no
//! parameter and stays in the view, while the date window and the count go to the residual query:
//!
//! ```sql
//! CREATE MATERIALIZED VIEW V4 AS
//! SELECT o.o_orderkey, o.o_orderdate, o.o_orderpriority
//! FROM Orders AS o
//! WHERE EXISTS (SELECT * FROM Lineitem AS l
//!               WHERE l.l_orderkey = o.o_orderkey AND l.l_commitdate < l.l_receiptdate);
//! ```
//!
//! # The native plan and its reconstruction
//!
//! Calcite decorrelates the `EXISTS` into an aggregate over the late lines, joined to `Orders`:
//!
//! ```text
//! ΔW  = weigh(σ_late(ΔL) → ((c,o), ()))       -- the change of each order's late-line count
//! ΔD  = aggregate(ΔW)                          -- D: the orders with a late line
//! ΔV4 = ΔD ⋈ O⁺ + D⁻ ⋈ ΔO
//! ```
//!
//! The native plan makes four traced reads from three traces: the aggregate reads its input
//! integral (each order's late-line count); the upsert reads its output integral `D`, which the
//! join also reads; and the join reads `O`, the integral of `Orders` by `o_orderkey`, which
//! `V12`'s join shares. So `V4` owns two traces of its own, the input integral and `D` (in the
//! version 28 SF 10 image, 13.75 M rows each, 0.23 and 0.27 GB). The reconstructed circuit keeps
//! the same operators and replaces the four reads by three readers (the upsert's and the join's
//! reads of `D` are one relation in one state, `D` before the transaction, so one reader serves
//! both):
//!
//! | Reader | Replaces | Requested by | State | Built by |
//! | --- | --- | --- | --- | --- |
//! | `N⁺` ([`LateLineCountsAfter`]) | the aggregate's read of its input integral | the orders of `σ_late(ΔL)` | after | the hook |
//! | `D⁻` ([`LateOrdersBefore`]) | the upsert's and the join's reads of `D` | the orders of `σ_late(ΔL)` and of `ΔO` | before | the hook |
//! | `O⁺` (shared, [`crate::col_scan`]) | the join's read of `O` | the orders of `σ_late(ΔL)`, through [`LateLines`] | after | routing |
//!
//! `N⁺` and `D⁻` are Q4's own, since only its hook defines them. They are the generic readers of a
//! per-order aggregate ([`crate::per_order`]) for Q4's counting of late lines. `O⁺` is the same read of the
//! orders after the transaction that Q12 makes, so it is one shared reader with a request source
//! for each of the two views ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md)).
//!
//! `N⁺` has one row `((c,o), ())` per requested order, weighted by the order's late lines after the
//! transaction. `D⁻` has one row `((c,o), ())` of weight 1 if the order had a late line before it.
//! `O⁺` is driven by `ΔD`, which exists only in the circuit, and the scan meets an order before its
//! lines, so Q4's source requests every order of `σ_late(ΔL)`, a superset of `ΔD`'s keys.
//!
//! # The hook
//!
//! The state of the `EXISTS` operator is the late-line counts of an order, which are known only
//! after its last line. The chain's hook acts at a parent, before its children. Q4's acts at both
//! ends of an order ([`Q4Query::steps`]):
//!
//! - At an order position it closes the previous order, and opens this one if `N⁺` requests it or
//!   `Dlt` has an order row there (`ΔO`). It requests the order for `D⁻`.
//! - At each line of an open order it counts the late lines before (`Old`) and after (`Old` plus
//!   `Dlt`).
//! - When the order ends (at the next order, at the next group, or in [`ColQuery::finish`]), it
//!   pushes `N⁺`'s row with the after count, and `D⁻`'s row if the before count is positive.
//!
//! Decided 2026-12-08: such terms over intermediate results stay hand-written in the hook, and the
//! index supplies the state of the `EXISTS` operator, as it supplies a join's partner.
//!
//! The rows of a new, deleted, or moved order, and of an order that arrives for orphan lines, all
//! follow from the same two counts; the tests have a case for each.

use dbsp::{
    circuit::RootCircuit,
    mono::UpsertedKeys,
    trace::merged_index::{DeltaReader, Position, SealedReader, SourceId, StoredReader},
    typed_batch::SpineSnapshot,
    utils::Tup2,
    DBData, OrdZSet, Stream, ZWeight,
};
use feldera_sqllib::{Date, SqlString};

use super::{
    col_deltas::LineRow,
    col_scan::{LinesByNodeVector, OrderNode, OrdersByNodeVector, SharedReaders},
    col_transaction::ColQuery,
    col_views::{ColViews, NamedReaderCounts},
    per_order::{
        aggregate_then_join, OrderAccumulator, OrderLines, OrderOutputBefore, OrderOutputs,
        OrderTotalAfter, OrderTotals, PerOrderAggregate, PerOrderReaders,
    },
    CustomerOrdersLineitemDefinition as Definition, LineitemByCustkeyOrderkeyLinenumberPayload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// The aggregate's input integral, as native keeps it: key-only records weighed by the count.
pub type LateLineCounts = OrderTotals<Q4Aggregate>;

/// The orders that had a late line, as `D⁻` holds them: `(node, ())`.
pub type LateOrders = OrderOutputs<Q4Aggregate>;

/// Whether a line is late: committed before it was received. Q4's predicate with no substitution
/// parameter; the same test the SQL compiler places below the aggregate of `V4` (`q3.sql`).
pub fn is_late(line: &LineRow) -> bool {
    line.4 < line.5
}

/// Q4's per-order aggregate: a count of the late lines, whose output row has no value.
pub struct Q4Aggregate;

impl PerOrderAggregate for Q4Aggregate {
    type Total = ZWeight;
    type Output = ();
    const TOTALS: &'static str = "Q4 N⁺";
    const OUTPUTS: &'static str = "Q4 D⁻";

    fn takes_part(line: &LineRow) -> bool {
        is_late(line)
    }

    fn contribution(line: &LineitemByCustkeyOrderkeyLinenumberPayload) -> ZWeight {
        ZWeight::from(line.l_commitdate < line.l_receiptdate)
    }

    fn count(total: &ZWeight) -> i64 {
        *total
    }

    fn output(_total: &ZWeight) {}
}

/// `N⁺`: the late-line counts after the transaction, driven by the late lines of `ΔL`. It holds
/// no stored partner: the hook builds its rows when an order ends.
pub type LateLineCountsAfter = OrderTotalAfter<Q4Aggregate>;

/// `D⁻`: the orders that had a late line before the transaction. Its requests are the orders of
/// `σ_late(ΔL)` (the aggregate's groups) and of `ΔO` (the join's driving delta), which the hook
/// finds in key order during the scan.
pub type LateOrdersBefore = OrderOutputBefore<Q4Aggregate>;

/// Q4's request source on `O⁺`: the late lines of `ΔL`, the same request side as `N⁺`'s.
pub type LateLines = OrderLines<Q4Aggregate>;

/// Whether a decoded line payload is late (the tests' brute force).
#[cfg(test)]
pub(crate) fn payload_is_late(payload: &crate::Payload) -> Result<bool, String> {
    Ok(Q4Aggregate::contribution(crate::per_order::line_payload(payload)?) != 0)
}

// ---- Q4 as one query of COL's scan ----

/// Q4 as a query of COL's scan: its per-order aggregate's hook. Its third read, `O⁺`, is a shared
/// reader, on which Q4 registers [`LateLines`] when it is built.
pub(crate) struct Q4Query {
    orders: OrderAccumulator<Q4Aggregate>,
    /// [`LateLines`] on the shared `O⁺`.
    orders_source: SourceId,
}

impl Q4Query {
    /// Registers V4's source on `shared`'s `O⁺`.
    pub(crate) fn new(shared: &mut SharedReaders) -> Result<Self, String> {
        Ok(Self {
            orders: OrderAccumulator::new()?,
            orders_source: shared.orders_after.add_source::<LateLines>()?,
        })
    }

    /// Seals the readers.
    pub(crate) fn into_collected(self) -> Result<Q4Readers, String> {
        let (counts, late_orders) = self.orders.into_sealed()?;
        Ok(Q4Readers {
            counts,
            late_orders,
            orders_source: self.orders_source,
        })
    }
}

impl ColQuery for Q4Query {
    /// `N⁺` notes requests in the capture of `Dlt`; `D⁻`'s requests come from the hook.
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        self.orders.capture_readers()
    }

    /// Both readers' rows are built by the hook, so the routing has none to fill.
    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        self.orders.stored_readers()
    }

    /// A new group ends the last order of the previous one.
    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        self.orders.enter_group()
    }

    /// The hook's step at a position, before the routing. An order closes the one before it and
    /// opens if `N⁺` requests it or `ΔO` has a row there; a line of an open order is counted; a
    /// customer needs no step. The hook reads and requests only its own readers, so the shared
    /// ones are untouched.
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
                let delta_here = !position.dlt().is_empty();
                self.orders.order_position(position, |_| delta_here)
            }
            INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER => self.orders.line_position(position),
            _ => Ok(()),
        }
    }

    /// The last order of the scan ends here.
    fn finish(&mut self) -> Result<(), String> {
        self.orders.finish()
    }
}

/// Q4's readers of one transaction, sealed.
pub(crate) struct Q4Readers {
    pub(crate) counts: SealedReader<LateLineCountsAfter>,
    pub(crate) late_orders: SealedReader<LateOrdersBefore>,
    /// V4's source on the shared `O⁺`, to read its requests apart.
    pub(crate) orders_source: SourceId,
}

impl Q4Readers {
    /// What each reader did, for the view `V4`.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::single("V4", "N+", self.counts.counts()),
            NamedReaderCounts::single("V4", "D-", self.late_orders.counts()),
        ]
    }
}

// ---- The state's partner reads and the view ----

/// Where Q4's two sealed readers sit in a collected transaction.
const Q4_READERS: PerOrderReaders<Q4Aggregate> = PerOrderReaders {
    totals: |readers| &readers.q4().counts,
    outputs: |readers| &readers.q4().late_orders,
};

impl ColViews {
    /// Q4's `N⁺`: the late-line counts after the transaction at the orders of the aggregate's
    /// delta `ΔW`, which are the orders of `σ_late(ΔL)`.
    pub fn q4_late_line_counts_after(
        &self,
        delta: &SpineSnapshot<LateLineCounts>,
    ) -> Result<SpineSnapshot<LateLineCounts>, String> {
        self.order_totals_after(Q4_READERS, delta)
    }

    /// Q4's `D⁻` for the aggregate's upsert: the orders that had a late line before the
    /// transaction, at the keys of the upserts.
    pub fn q4_late_orders_before_at_groups(
        &self,
        keys: &UpsertedKeys<'_, OrderNode>,
    ) -> Result<SpineSnapshot<LateOrders>, String> {
        self.order_outputs_before_at_groups(Q4_READERS, keys)
    }

    /// Q4's `D⁻` for the join: the same reader at the orders of `ΔO`.
    pub fn q4_late_orders_before(
        &self,
        delta: &SpineSnapshot<OrdersByNodeVector>,
    ) -> Result<SpineSnapshot<LateOrders>, String> {
        self.order_outputs_before(Q4_READERS, delta)
    }
}

/// `V4`: the orders that have a late line, maintained as the native plan does: `ΔW` is the change
/// of each order's late-line count, `ΔD` the aggregate's change (the orders that gain or lose
/// their first or last late line), and `ΔV4 = ΔD ⋈ O⁺ + D⁻ ⋈ ΔO`
/// ([`aggregate_then_join`]). The aggregate's input and output integrals and the join's two
/// partners are read from the collected readers.
///
/// The late test ([`is_late`]) is applied below the aggregate, as the SQL compiler places it for
/// the native circuit, to `ΔL` before it is weighed, so the contract check sees only the orders
/// that `N⁺` and `O⁺` requested. `row` builds the row of `V4` from an order's node and its row.
pub fn view_v4<F, OV>(
    lines: &Stream<RootCircuit, LinesByNodeVector>,
    orders: &Stream<RootCircuit, OrdersByNodeVector>,
    state: ColViews,
    row: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&OrderNode, &Tup2<Date, SqlString>) -> OV + Clone + 'static,
{
    // The late lines, one row per line, keyed by order: `s3` of the native plan.
    let late_lines = lines.flat_map_index(|(node, line)| is_late(line).then_some((*node, ())));
    aggregate_then_join::<Q4Aggregate, _, _, _, _, _, _>(
        &late_lines,
        |_| 1,
        orders,
        state,
        Q4_READERS,
        |state, delta| state.orders_after(delta),
        move |node, (), order| Some((row(node, order), ())),
    )
    .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
