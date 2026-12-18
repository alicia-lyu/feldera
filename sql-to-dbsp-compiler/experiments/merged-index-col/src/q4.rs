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
//! `N⁺` and `D⁻` are Q4's own, since only its hook defines them. `O⁺` is the same read of the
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
    dynamic::DynWeight,
    trace::merged_index::{
        AggregateInput, DeltaReader, DrivingDelta, JoinPartner, MergedIndexDefinition,
        PartnerState, Position, Reader, ReaderDefinition, RequestSource, SealedReader, SourceId,
        StoredReader,
    },
    typed_batch::SpineSnapshot,
    utils::Tup2,
    DBData, OrdIndexedZSet, OrdWSet, OrdZSet, Stream, ZWeight,
};
use feldera_sqllib::{Date, SqlString};

use super::{
    col_deltas::{unfold_line_row, LineRow},
    col_scan::{LinesByNodeVector, OrderNode, OrdersByNodeVector, SharedReaders},
    col_transaction::ColQuery,
    col_views::{order_request, ColViews, NamedReaderCounts},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// The rows of a reader that holds only keys: `(node, ())`, weighted by a count.
pub type NodeVector = OrdIndexedZSet<OrderNode, ()>;

/// The aggregate's input integral, as native keeps it: key-only records weighed by the count.
pub type LateLineCounts = OrdWSet<OrderNode, ZWeight, DynWeight>;

/// Whether a line is late: committed before it was received. Q4's predicate with no substitution
/// parameter; the same test the SQL compiler places below the aggregate of `V4` (`q3.sql`).
pub fn is_late(line: &LineRow) -> bool {
    line.4 < line.5
}

// ---- The reader definitions ----

/// `N⁺`: the late-line counts after the transaction, driven by the late lines of `ΔL`. It holds
/// no stored partner: the hook builds its rows when an order ends.
pub struct LateLineCountsAfter;

impl ReaderDefinition for LateLineCountsAfter {
    type Index = Definition;
    type Key = OrderNode;
    type Val = ();
    type Class = AggregateInput<ZWeight>;
    type DeltaKey = OrderNode;
    type DeltaVal = LineRow;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        is_late(line)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line_row(key, payload)
    }
}

/// `D⁻`: the orders that had a late line before the transaction. Its requests are the orders of
/// `σ_late(ΔL)` (the aggregate's groups) and of `ΔO` (the join's driving delta), which the hook
/// finds in key order during the scan.
pub struct LateOrdersBefore;

impl ReaderDefinition for LateOrdersBefore {
    type Index = Definition;
    type Key = OrderNode;
    type Val = ();
    type Class = JoinPartner;
    type DeltaKey = OrderNode;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    // The width of an order node's prefix, which the hook's requests have.
    const REQUEST_PATH_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
}

/// Q4's request source on `O⁺`: the late lines of `ΔL`.
pub struct LateLines;

impl RequestSource for LateLines {
    type Index = Definition;
    type DeltaKey = OrderNode;
    type DeltaVal = LineRow;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        is_late(line)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line_row(key, payload)
    }
}

/// Whether a decoded line payload is late.
fn payload_is_late(payload: &Payload) -> Result<bool, String> {
    match payload {
        Payload::LineitemByCustkeyOrderkeyLinenumber(payload) => {
            Ok(payload.l_commitdate < payload.l_receiptdate)
        }
        other => Err(format!("expected a Lineitem payload, found {other:?}")),
    }
}

// ---- Q4 as one query of COL's scan ----

/// The order whose lines the hook is counting.
struct OpenOrder {
    node: OrderNode,
    /// The order's request prefix: the first `REQUEST_DEPTH` fields of its key and its lines'.
    prefix: Vec<u8>,
    /// Whether `N⁺` requests the order (the aggregate reads its count). An order that only `ΔO`
    /// mentions is open for `D⁻` alone.
    counted: bool,
    /// The weight of the order's late lines before the transaction (`Old`).
    late_before: i64,
    /// The same after it (`Old` plus `Dlt`).
    late_after: i64,
}

/// Q4 as a query of COL's scan: its two readers and the hook that counts each order's late lines.
/// Its third read, `O⁺`, is a shared reader, on which Q4 registers [`LateLines`] when it is built.
pub(crate) struct Q4Query {
    counts: Reader<LateLineCountsAfter>,
    late_orders: Reader<LateOrdersBefore>,
    /// [`LateLines`] on the shared `O⁺`.
    orders_source: SourceId,
    open: Option<OpenOrder>,
}

impl Q4Query {
    /// Registers V4's source on `shared`'s `O⁺`.
    pub(crate) fn new(shared: &mut SharedReaders) -> Result<Self, String> {
        Ok(Self {
            counts: Reader::new()?,
            late_orders: Reader::new()?,
            orders_source: shared.orders_after.add_source::<LateLines>()?,
            open: None,
        })
    }

    /// Seals the readers.
    pub(crate) fn into_collected(self) -> Result<Q4Readers, String> {
        if self.open.is_some() {
            return Err("an order is still open: the scan did not finish the query".into());
        }
        Ok(Q4Readers {
            counts: self.counts.into_sealed()?,
            late_orders: self.late_orders.into_sealed()?,
            orders_source: self.orders_source,
        })
    }

    /// Closes the open order, if any: pushes `N⁺`'s row with the after count and `D⁻`'s row if
    /// the order had a late line before. Orders end in ascending order, so the rows arrive
    /// ascending.
    fn close_order(&mut self) -> Result<(), String> {
        let Some(order) = self.open.take() else {
            return Ok(());
        };
        if order.counted && order.late_after != 0 {
            self.counts
                .push_ordered_row(order.node, (), order.late_after)?;
        }
        if order.late_before > 0 {
            self.late_orders.push_ordered_row(order.node, (), 1)?;
        }
        Ok(())
    }

    /// The order step: opens the order at this position if `N⁺` requests it or `ΔO` has a row
    /// there, and requests it for `D⁻`.
    fn open_order(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        let folded = position.key().ok_or("a routed position has a key")?;
        let prefix = folded
            .get(..self.counts.request_width())
            .ok_or_else(|| format!("order key {folded:?} is shorter than its request prefix"))?
            .to_vec();
        let counted = self.counts.requests_mut().has(&prefix);
        let delta_here = !position.dlt().is_empty();
        if !counted && !delta_here {
            return Ok(());
        }
        let node = match Definition::unfold(folded)? {
            Key::OrdersByCustkeyOrderkey(key) => Tup2(key.custkey, key.orderkey),
            other => return Err(format!("expected an Orders key, found {other:?}")),
        };
        self.late_orders.request(&prefix)?;
        self.open = Some(OpenOrder {
            node,
            prefix,
            counted,
            late_before: 0,
            late_after: 0,
        });
        Ok(())
    }

    /// The line step: adds the late lines at this position, before (`Old`) and after (`Old` plus
    /// `Dlt`), to the open order, if the line belongs to it.
    fn count_line(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        let Some(order) = &self.open else {
            return Ok(());
        };
        let folded = position.key().ok_or("a routed position has a key")?;
        if !folded.starts_with(&order.prefix) {
            return Ok(());
        }
        let mut late_dlt = 0;
        for (payload, weight) in position.dlt() {
            if payload_is_late(payload)? {
                late_dlt += weight;
            }
        }
        let mut late_old = 0;
        if position.in_old() {
            for (payload, weight) in &position.decoded()?.old {
                if payload_is_late(payload)? {
                    late_old += weight;
                }
            }
        }
        let order = self.open.as_mut().expect("the order was open above");
        order.late_before += late_old;
        order.late_after += late_old + late_dlt;
        Ok(())
    }
}

impl ColQuery for Q4Query {
    /// `N⁺` notes requests in the capture of `Dlt`; `D⁻`'s requests come from the hook.
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        vec![&mut self.counts]
    }

    /// Both readers' rows are built by the hook, so the routing has none to fill.
    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        Vec::new()
    }

    /// A new group ends the last order of the previous one.
    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        self.close_order()
    }

    /// The hook's step at a position, before the routing. An order closes the one before it and
    /// may open; a line of an open order is counted; a customer needs no step. The hook reads and
    /// requests only its own readers, so the shared ones are untouched.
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
                self.close_order()?;
                self.open_order(position)
            }
            INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER => self.count_line(position),
            _ => Ok(()),
        }
    }

    /// The last order of the scan ends here.
    fn finish(&mut self) -> Result<(), String> {
        self.close_order()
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

impl ColViews {
    /// Q4's `N⁺`: the late-line counts after the transaction at the orders of the aggregate's
    /// delta `ΔW`, which are the orders of `σ_late(ΔL)`.
    pub fn q4_late_line_counts_after(
        &self,
        delta: &SpineSnapshot<LateLineCounts>,
    ) -> Result<SpineSnapshot<LateLineCounts>, String> {
        self.transaction.views().partner(
            |readers| &readers.q4().counts,
            delta,
            order_request,
            "Q4 N⁺",
        )
    }

    /// Q4's `D⁻` for the aggregate's upsert: the orders that had a late line before the
    /// transaction, at the keys of the upserts.
    pub fn q4_late_orders_before_at_groups(
        &self,
        keys: &dbsp::mono::UpsertedKeys<'_, OrderNode>,
    ) -> Result<SpineSnapshot<NodeVector>, String> {
        self.transaction.views().partner_for_keys(
            |readers| &readers.q4().late_orders,
            || keys.iter().cloned().collect(),
            order_request,
            "Q4 D⁻ at the aggregate's groups",
        )
    }

    /// Q4's `D⁻` for the join: the same reader at the orders of `ΔO`.
    pub fn q4_late_orders_before(
        &self,
        delta: &SpineSnapshot<OrdersByNodeVector>,
    ) -> Result<SpineSnapshot<NodeVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q4().late_orders,
            delta,
            order_request,
            "Q4 D⁻",
        )
    }
}

/// `V4`: the orders that have a late line, maintained as the native plan does: `ΔW` is the change
/// of each order's late-line count, `ΔD` the aggregate's change (the orders that gain or lose
/// their first or last late line), and `ΔV4 = ΔD ⋈ O⁺ + D⁻ ⋈ ΔO`. The aggregate's input and
/// output integrals and the join's two partners are read from the collected readers.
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
    let (counts_state, groups_state, orders_state, before_state) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    drop(state);
    // The late lines, one row per line, keyed by order: `s3` of the native plan.
    let late_lines = lines.flat_map_index(|(node, line)| is_late(line).then_some((*node, ())));
    // `ΔD`: the orders whose late-line count crosses zero.
    let changed = late_lines.aggregate_linear_postprocess_with_snapshot_readers(
        |_| 1,
        |_| (),
        move |delta| {
            counts_state
                .q4_late_line_counts_after(delta)
                .expect("Q4 N+ reconstruction failed")
        },
        move |keys| {
            groups_state
                .q4_late_orders_before_at_groups(keys)
                .expect("Q4 D- reconstruction failed for the aggregate")
        },
    );
    changed
        .join_index_with_snapshot_readers(
            orders,
            move |delta| {
                orders_state
                    .orders_after(delta)
                    .expect("Q4 O+ reconstruction failed")
            },
            move |delta| {
                before_state
                    .q4_late_orders_before(delta)
                    .expect("Q4 D- reconstruction failed for the join")
            },
            move |node, (), order| Some((row(node, order), ())),
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
