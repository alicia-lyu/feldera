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
//! | `O⁺` ([`OrdersAfter`]) | the join's read of `O` | the orders of `σ_late(ΔL)` | after | routing |
//!
//! `N⁺` has one row `((c,o), ())` per requested order, weighted by the order's late lines after the
//! transaction. `D⁻` has one row `((c,o), ())` of weight 1 if the order had a late line before it.
//! `O⁺` is driven by `ΔD`, which exists only in the circuit, and the scan meets an order before its
//! lines, so it requests every order of `σ_late(ΔL)`, a superset of `ΔD`'s keys, as Q12's `O⁺` does.
//!
//! # The hook
//!
//! The state of the `EXISTS` operator is the late-line counts of an order, which are known only
//! after its last line. Q3's hook acts at a parent, before its children. Q4's acts at both ends of
//! an order ([`Q4Query::visit`]):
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
    trace::merged_index::{
        route, Delta, DeltaReader, DeltaSink, DrivingDelta, MergedIndexDefinition, PartnerState,
        Position, Reader, ReaderDefinition, SealedReader, StoredReader,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup2, Tup3},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{Date, SqlString};

use super::{
    col_transaction::ColQuery,
    col_views::{order_request, ColViews, NamedReaderCounts},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// A node of the trie at which Q4 matches: `(custkey, orderkey)`.
pub type OrderNode = Tup2<i64, i64>;

/// The orders of Q4, indexed by their node: `(o_orderdate, o_orderpriority)`.
pub type OrdersVector = OrdIndexedZSet<OrderNode, Tup2<Date, SqlString>>;

/// A line item of Q4, with the columns that the late test reads:
/// `(l_linenumber, l_commitdate, l_receiptdate)`. The line number comes first because a reader's
/// rows must be strictly ascending, and two lines of an order may share their dates.
pub type Q4LineValue = Tup3<i32, Date, Date>;

/// The line items, indexed by their node.
pub type Q4LineitemVector = OrdIndexedZSet<OrderNode, Q4LineValue>;

/// The rows of a reader that holds only keys: `(node, ())`, weighted by a count.
pub type NodeVector = OrdIndexedZSet<OrderNode, ()>;

/// Whether a line is late: committed before it was received. Q4's predicate with no substitution
/// parameter; the same test the SQL compiler places below the aggregate of `V4` (`q3.sql`).
pub fn is_late(line: &Q4LineValue) -> bool {
    line.1 < line.2
}

/// The driving deltas of Q4, `ΔO` and `ΔL`, which the build after the scan makes from `Dlt`'s
/// decoded entries. Every row carries its trie keys. `ΔL` holds every line, late or not: the
/// circuit applies the late test.
pub struct Q4DrivingDeltas {
    pub orders: OrdersVector,
    pub lines: Q4LineitemVector,
}

// ---- The reader definitions ----

/// `N⁺`: the late-line counts after the transaction, driven by the late lines of `ΔL`. It holds
/// no stored partner: the hook builds its rows when an order ends.
pub struct LateLineCountsAfter;

impl ReaderDefinition for LateLineCountsAfter {
    type Index = Definition;
    type Key = OrderNode;
    type Val = ();
    type DeltaKey = OrderNode;
    type DeltaVal = Q4LineValue;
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
        unfold_line(key, payload)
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
    type DeltaKey = OrderNode;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    // The width of an order node's prefix, which the hook's requests have.
    const REQUEST_PATH_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
}

/// `O⁺`: the orders after the transaction, driven by the late lines of `ΔL`.
pub struct OrdersAfter;

impl ReaderDefinition for OrdersAfter {
    type Index = Definition;
    type Key = OrderNode;
    type Val = Tup2<Date, SqlString>;
    type DeltaKey = OrderNode;
    type DeltaVal = Q4LineValue;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        is_late(line)
    }

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        let (node, order) = unfold_order(key, payload)?;
        Ok((node, order))
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// The driving delta `ΔO` and nothing else: no reader of Q4 is driven by `Orders`, since `D⁻`'s
/// requests come from the hook, so this definition only gives the build the delta's row types.
/// It is never made into a [`Reader`].
pub struct OrdersDelta;

impl ReaderDefinition for OrdersDelta {
    type Index = Definition;
    type Key = OrderNode;
    type Val = ();
    type DeltaKey = OrderNode;
    type DeltaVal = Tup2<Date, SqlString>;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_order(key, payload)
    }
}

fn unfold_order(
    key: &Key,
    payload: &Payload,
) -> Result<(OrderNode, Tup2<Date, SqlString>), String> {
    match (key, payload) {
        (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
            Tup2(key.custkey, key.orderkey),
            Tup2(payload.o_orderdate, payload.o_orderpriority.clone()),
        )),
        other => Err(format!("expected an Orders entry, found {other:?}")),
    }
}

fn unfold_line(key: &Key, payload: &Payload) -> Result<(OrderNode, Q4LineValue), String> {
    match (key, payload) {
        (
            Key::LineitemByCustkeyOrderkeyLinenumber(key),
            Payload::LineitemByCustkeyOrderkeyLinenumber(payload),
        ) => Ok((
            Tup2(key.custkey, key.orderkey),
            Tup3(key.linenumber, payload.l_commitdate, payload.l_receiptdate),
        )),
        other => Err(format!("expected a Lineitem entry, found {other:?}")),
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

/// Q4 as one query of COL's scan: its three readers, its two driving deltas, and the hook that
/// counts each order's late lines.
pub(crate) struct Q4Query {
    counts: Reader<LateLineCountsAfter>,
    late_orders: Reader<LateOrdersBefore>,
    orders: Reader<OrdersAfter>,
    /// `ΔL`, driven through `N⁺`'s definition, and `ΔO`. The readers keep the requests, not the
    /// deltas.
    delta_lines: Delta<LateLineCountsAfter>,
    delta_orders: Delta<OrdersDelta>,
    open: Option<OpenOrder>,
}

impl Q4Query {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            counts: Reader::new()?,
            late_orders: Reader::new()?,
            orders: Reader::new()?,
            delta_lines: Delta::new()?,
            delta_orders: Delta::new()?,
            open: None,
        })
    }

    /// Seals the readers and moves the driving deltas out, not cloned.
    pub(crate) fn into_collected(self) -> Result<(Q4Readers, Q4DrivingDeltas), String> {
        if self.open.is_some() {
            return Err("an order is still open: the scan did not finish the query".into());
        }
        let readers = Q4Readers {
            counts: self.counts.into_sealed()?,
            late_orders: self.late_orders.into_sealed()?,
            orders: self.orders.into_sealed()?,
        };
        let driving = Q4DrivingDeltas {
            orders: self.delta_orders.into_batch()?,
            lines: self.delta_lines.into_batch()?,
        };
        Ok((readers, driving))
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
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        vec![&mut self.counts, &mut self.orders]
    }

    fn deltas(&mut self) -> Vec<&mut dyn DeltaSink<Definition>> {
        vec![&mut self.delta_lines, &mut self.delta_orders]
    }

    /// A new group ends the last order of the previous one.
    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        self.close_order()
    }

    /// The hook, then the routing of `O⁺`. An order closes the one before it and may open; a line
    /// of an open order is counted; a customer needs no step.
    fn visit(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        let stream = *position
            .key()
            .and_then(|key| key.last())
            .ok_or("a routed position has a key")?;
        match stream {
            INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY => {
                self.close_order()?;
                self.open_order(position)?;
            }
            INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER => self.count_line(position)?,
            _ => {}
        }
        let readers: &mut [&mut dyn StoredReader<Definition>] = &mut [&mut self.orders];
        route(position, readers)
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
    pub(crate) orders: SealedReader<OrdersAfter>,
}

impl Q4Readers {
    /// What each reader did, for the view `V4`.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::new("V4", "N+", self.counts.counts()),
            NamedReaderCounts::new("V4", "D-", self.late_orders.counts()),
            NamedReaderCounts::new("V4", "O+", self.orders.counts()),
        ]
    }
}

// ---- The state's partner reads and the view ----

impl ColViews {
    /// Q4's `N⁺`: the late-line counts after the transaction at the orders of the aggregate's
    /// delta `ΔW`, which are the orders of `σ_late(ΔL)`.
    pub fn q4_late_line_counts_after(
        &self,
        delta: &SpineSnapshot<NodeVector>,
    ) -> Result<SpineSnapshot<NodeVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q4.counts,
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
            |readers| &readers.q4.late_orders,
            || keys.iter().cloned().collect(),
            order_request,
            "Q4 D⁻ at the aggregate's groups",
        )
    }

    /// Q4's `D⁻` for the join: the same reader at the orders of `ΔO`.
    pub fn q4_late_orders_before(
        &self,
        delta: &SpineSnapshot<OrdersVector>,
    ) -> Result<SpineSnapshot<NodeVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q4.late_orders,
            delta,
            order_request,
            "Q4 D⁻",
        )
    }

    /// Q4's `O⁺`: the orders after the transaction at the nodes of `ΔD`, each with `Old`'s row
    /// and `Dlt`'s, consolidated.
    pub fn q4_orders_after(
        &self,
        delta: &SpineSnapshot<NodeVector>,
    ) -> Result<SpineSnapshot<OrdersVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q4.orders,
            delta,
            order_request,
            "Q4 O⁺",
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
    lines: &Stream<RootCircuit, Q4LineitemVector>,
    orders: &Stream<RootCircuit, OrdersVector>,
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
                    .q4_orders_after(delta)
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
