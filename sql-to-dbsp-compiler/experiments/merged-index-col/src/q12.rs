//! Query-specific partner reads for Q12's view circuit, the second query of COL's one scan.
//!
//! The view is `V12 = Orders ⋈ σ(Lineitem)`, where σ is the predicate that uses no TPC-H
//! substitution parameter, `l_commitdate < l_receiptdate AND l_shipdate < l_commitdate` (user
//! decision of 2026-12-04, [`passes_view_predicate`]). It reads no customer, so `ΔC` drives
//! nothing of it, and its delta rule has two terms:
//!
//! `ΔV12 = ΔO ⋈ σ(L⁻) + O⁺ ⋈ σ(ΔL)`.
//!
//! Each term needs one partner read, so Q12 has two readers and no hook. Both sit at depth 2,
//! the `(custkey, orderkey)` node at which the join matches:
//!
//! | Reader | Requests of | Keeps |
//! | --- | --- | --- |
//! | `O⁺` ([`OrdersAfter`], after) | `ΔL`, the lines that pass σ | the orders of those lines, after: `Old`'s row and `Dlt`'s |
//! | `L⁻` ([`LineitemsBefore`], before) | `ΔO` | the lines of each order in `ΔO`, before, each value starting with `l_linenumber` |
//!
//! `O⁺` requests only the `ΔL` rows that pass σ ([`ReaderDefinition::requests_row`]): the native
//! circuit filters `ΔL` below its join, so a failing line costs it no partner read, and the
//! reconstructed circuit must not read for it either. `L⁻` cannot be gated: σ tests the partner
//! line's own columns, which sit undecoded in `Old`, and the index serves eleven queries with
//! different predicates, so it keeps every line of a changed order and the circuit applies σ
//! below its join ([`join_lineitems_orders`]).
//!
//! Q12 is a [`ColQuery`] of the one scan ([`ColTransaction`]): its steps are the generic
//! routing of the two readers, which every position goes through. It adds no seeks, since every
//! group it touches is a group `Dlt` touches, and it adds keepers only at positions the scan
//! already visits.

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{
        route, Delta, DeltaReader, DeltaSink, DrivingDelta, PartnerState, Position, Reader,
        ReaderDefinition, SealedReader, StoredReader,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup5},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{Date, SqlString};

use super::{
    col_transaction::ColQuery,
    col_views::{order_request, ColViews, NamedReaderCounts},
    CustomerOrdersLineitemDefinition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// The order of each `(custkey, orderkey)` node: `(o_orderpriority)`.
pub type OrderPriorityByNodeVector = OrdIndexedZSet<Tup2<i64, i64>, Tup1<SqlString>>;

/// A line item of Q12, with the columns that σ and `V12` read:
/// `(l_linenumber, l_shipdate, l_commitdate, l_receiptdate, l_shipmode)`.
pub type Q12LineValue = Tup5<i32, Date, Date, Date, SqlString>;

/// The line items, indexed by their `(custkey, orderkey)` node.
pub type Q12LineitemVector = OrdIndexedZSet<Tup2<i64, i64>, Q12LineValue>;

/// Q12's predicate that uses no substitution parameter: a line passes if it was committed
/// before it was received and shipped before it was committed. The same test the SQL compiler
/// places below the join of `V12` (`q3.sql`).
pub fn passes_view_predicate(line: &Q12LineValue) -> bool {
    let (shipdate, commitdate, receiptdate) = (line.1, line.2, line.3);
    commitdate < receiptdate && shipdate < commitdate
}

/// The driving deltas of Q12, `ΔO` and `ΔL`, which the build after the scan makes from `Dlt`'s
/// decoded entries. Every row carries its trie keys. `ΔL` holds every line, passing σ or not: the
/// circuit applies σ.
pub struct Q12DrivingDeltas {
    pub orders: OrderPriorityByNodeVector,
    pub lines: Q12LineitemVector,
}

// ---- The two reader definitions ----

/// `O⁺`: the orders after the transaction, driven by the lines of `ΔL` that pass σ.
pub struct OrdersAfter;

impl ReaderDefinition for OrdersAfter {
    type Index = CustomerOrdersLineitemDefinition;
    type Key = Tup2<i64, i64>;
    type Val = Tup1<SqlString>;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = Q12LineValue;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = true;

    fn requests_row(_node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        passes_view_predicate(line)
    }

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_order_priority(key, payload)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// `L⁻`: the line items before the transaction, driven by `ΔO`.
pub struct LineitemsBefore;

impl ReaderDefinition for LineitemsBefore {
    type Index = CustomerOrdersLineitemDefinition;
    type Key = Tup2<i64, i64>;
    type Val = Q12LineValue;
    type DeltaKey = Tup2<i64, i64>;
    type DeltaVal = Tup1<SqlString>;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_line(key, payload)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_order_priority(key, payload)
    }
}

fn unfold_order_priority(
    key: &Key,
    payload: &Payload,
) -> Result<(Tup2<i64, i64>, Tup1<SqlString>), String> {
    match (key, payload) {
        (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
            Tup2(key.custkey, key.orderkey),
            Tup1(payload.o_orderpriority.clone()),
        )),
        other => Err(format!("expected an Orders entry, found {other:?}")),
    }
}

fn unfold_line(key: &Key, payload: &Payload) -> Result<(Tup2<i64, i64>, Q12LineValue), String> {
    match (key, payload) {
        (
            Key::LineitemByCustkeyOrderkeyLinenumber(key),
            Payload::LineitemByCustkeyOrderkeyLinenumber(payload),
        ) => Ok((
            Tup2(key.custkey, key.orderkey),
            Tup5(
                key.linenumber,
                payload.l_shipdate,
                payload.l_commitdate,
                payload.l_receiptdate,
                payload.l_shipmode.clone(),
            ),
        )),
        other => Err(format!("expected a Lineitem entry, found {other:?}")),
    }
}

// ---- Q12 as one query of COL's scan ----

/// Q12 as one query of COL's scan: its two readers and its two driving deltas. It takes no
/// steps of its own: every position is routed to the readers.
pub(crate) struct Q12Query {
    orders: Reader<OrdersAfter>,
    lines: Reader<LineitemsBefore>,
    /// `ΔL`, the driving delta of `O⁺`, and `ΔO`, that of `L⁻`. The readers keep the requests,
    /// not the deltas.
    delta_lines: Delta<OrdersAfter>,
    delta_orders: Delta<LineitemsBefore>,
}

impl Q12Query {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            orders: Reader::new()?,
            lines: Reader::new()?,
            delta_lines: Delta::new()?,
            delta_orders: Delta::new()?,
        })
    }

    /// Seals the readers and moves the driving deltas out, not cloned.
    pub(crate) fn into_collected(self) -> Result<(Q12Readers, Q12DrivingDeltas), String> {
        let readers = Q12Readers {
            orders: self.orders.into_sealed()?,
            lines: self.lines.into_sealed()?,
        };
        let driving = Q12DrivingDeltas {
            orders: self.delta_orders.into_batch()?,
            lines: self.delta_lines.into_batch()?,
        };
        Ok((readers, driving))
    }
}

impl ColQuery for Q12Query {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<CustomerOrdersLineitemDefinition>> {
        vec![&mut self.orders, &mut self.lines]
    }

    fn deltas(&mut self) -> Vec<&mut dyn DeltaSink<CustomerOrdersLineitemDefinition>> {
        vec![&mut self.delta_lines, &mut self.delta_orders]
    }

    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        Ok(())
    }

    fn visit(
        &mut self,
        position: &mut Position<'_, '_, CustomerOrdersLineitemDefinition>,
    ) -> Result<(), String> {
        let readers: &mut [&mut dyn StoredReader<CustomerOrdersLineitemDefinition>] =
            &mut [&mut self.orders, &mut self.lines];
        route(position, readers)
    }
}

/// Q12's readers of one transaction, sealed.
pub(crate) struct Q12Readers {
    pub(crate) orders: SealedReader<OrdersAfter>,
    pub(crate) lines: SealedReader<LineitemsBefore>,
}

impl Q12Readers {
    /// What each reader did, for the view `V12`.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::new("V12", "O+", self.orders.counts()),
            NamedReaderCounts::new("V12", "L-", self.lines.counts()),
        ]
    }
}

// ---- The state's partner reads and the join ----

impl ColViews {
    /// Q12's `O⁺`: the orders after the transaction at the nodes of the lines of `ΔL` that
    /// passed σ, each with `Old`'s row and `Dlt`'s, consolidated.
    pub fn q12_orders_after(
        &self,
        delta: &SpineSnapshot<Q12LineitemVector>,
    ) -> Result<SpineSnapshot<OrderPriorityByNodeVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q12.orders,
            delta,
            order_request,
            "Q12 O⁺",
        )
    }

    /// Q12's `L⁻`: the line items before the transaction at the nodes of `ΔO`.
    pub fn q12_lineitems_before(
        &self,
        delta: &SpineSnapshot<OrderPriorityByNodeVector>,
    ) -> Result<SpineSnapshot<Q12LineitemVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q12.lines,
            delta,
            order_request,
            "Q12 L⁻",
        )
    }
}

/// `V12 = Orders ⋈ σ(Lineitem)` on `(custkey, orderkey)`, maintained as
/// `ΔO ⋈ σ(L⁻) + O⁺ ⋈ σ(ΔL)` with both partners read from the collected readers.
///
/// σ ([`passes_view_predicate`]) is applied below the join, as the SQL compiler places it for
/// the native circuit: to `ΔL` before the join (so the contract check sees only the lines whose
/// orders `O⁺` requested), and to each line of the `L⁻` partner inside the join's row function,
/// which emits no row for a failing line. `join` builds the row of `V12` from a passing line and
/// its order.
pub fn join_lineitems_orders<F, OV>(
    lines: &Stream<RootCircuit, Q12LineitemVector>,
    orders: &Stream<RootCircuit, OrderPriorityByNodeVector>,
    state: ColViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&Tup2<i64, i64>, &Q12LineValue, &Tup1<SqlString>) -> OV + Clone + 'static,
{
    let before = state.clone();
    lines
        .filter(|(_, line)| passes_view_predicate(line))
        .join_index_with_snapshot_readers(
            orders,
            move |delta| {
                state
                    .q12_orders_after(delta)
                    .expect("Q12 O+ reconstruction failed")
            },
            move |delta| {
                before
                    .q12_lineitems_before(delta)
                    .expect("Q12 L- reconstruction failed")
            },
            move |node, line, order| {
                passes_view_predicate(line).then(|| (join(node, line, order), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
