//! The shared chain `C ⋈ O ⋈ L` of V3 and V10: its columns, its readers, its hook, and its joins.
//!
//! [`ColViews`] is the driver's state of one COL transaction, which serves several views from one
//! scan. V3 (`V3 = Customer ⋈ Orders ⋈ Lineitem`) and V10 (`σ(Lineitem) ⋈ Orders ⋈ Customer` and
//! then Nation) compute the same chain `W = L ⋈ (O ⋈ C)`, so they share one
//! [`ColumnChain`](crate::col_chain::ColumnChain) with the union of their columns
//! ([`ChainColumnsCol`]), as native's one `Orders`-by-orderkey trace serves several views
//! ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md)). Each view takes its own
//! columns out of `ΔW` above the chain; V10's predicate σ and its join with Nation are above it.
//!
//! The caller maintains the secondary index, publishes the transaction's `Old` (the snapshot
//! before it) and `Dlt` (its signed index changes), and [`ColViews::collect`] runs COL's one scan
//! of them ([`ColTransaction::scan`](crate::col_transaction::ColTransaction::scan)):
//!
//! 1. A pass over `Dlt` ([`capture`](dbsp::trace::merged_index::capture)) lists the touched
//!    customers, notes each reader's requests, and decodes each payload of `Dlt` once.
//! 2. One scan session visits the touched customers' groups of `Old` and of those decoded entries
//!    together, in key order. It decides from the folded key alone whether a reader keeps an
//!    entry, and reads, decodes, and unfolds a kept entry of `Old` once. A reader of the *after*
//!    state is handed `Dlt`'s values with `Old`'s; a reader of the *before* state gets `Old`'s
//!    alone.
//! 3. The driving deltas are built from the decoded entries that the scan has finished with
//!    ([`crate::col_deltas`]).
//!
//! The four partner reads of the delta rules are four readers. Each holds the request prefixes of
//! its driving delta and keeps only the rows that it requests:
//!
//! | Reader | Requests of | Keeps |
//! | --- | --- | --- |
//! | `C⁺` ([`CustomersAfter`], after) | `ΔO` | the customers of `ΔO`, after: `Old`'s row and `ΔC`'s rows |
//! | `O⁻` ([`OrdersBefore`], before) | `ΔC` | the orders of each customer in `ΔC`, before |
//! | `J⁺` ([`JoinedAfter`], shared) | `ΔL`, through one source for each consumer | `J`'s rows at the `(custkey, orderkey)` of those lines, after |
//! | `L⁻` ([`LineitemsBefore`], before) | `ΔJ`, as requests only | the line items of each order in `ΔJ`, before |
//!
//! `J⁺`'s sources are the chain's consumers: V3's asks for the order of every line, V10's only for
//! the lines that pass σ, so the gate on `J⁺`'s requests is the OR of the built consumers'
//! predicates ([`line_gate`]).
//!
//! The folded keys put a customer first, then each of its orders followed by its line items, so
//! one forward pass over a group knows both terms of `ΔJ` (`ΔO ⋈ C⁺` and `O⁻ ⋈ ΔC`) and `J⁺`'s
//! rows before an order's line items arrive. `J⁺` and `ΔJ` are therefore computed during the scan:
//! `J⁺`'s rows are pushed into its batch, and `ΔJ`'s keys are `L⁻`'s requests. `ΔJ` is not handed
//! to the circuit, which computes its own through its join. The routing of the three stored
//! readers is [`route`]; `ChainQuery::visit` adds only what `J` needs, the steps of the reusable
//! chain (a hook of the generic reader machinery, which has no notion of a join).
//!
//! When `collect` ends, each reader is sealed: its requests and its finished partner batch are
//! immutable, so the joins on the worker thread read them through `&self` with no lock. A partner
//! read errors on a delta key outside its reader's requests: every delta key lies in a request,
//! and a request outside the touched groups breaks that contract.

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{
        route, DeltaReader, Position, SealedReader, SealedSharedReader, SourceId,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup3},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::Date;

use super::{
    col_chain::{self, ChainColumns, ColumnChain},
    col_deltas::{customer_columns, line_row, CustomerColumns, LineRow, LinesDriving},
    col_transaction::ColQuery,
    col_views::{order_request, ColView, ColViews, NamedReaderCounts, ViewSet},
    prefix_custkey, q10, CustomerByCustkeyPayload, CustomerOrdersLineitemDefinition,
    LineitemByCustkeyOrderkeyLinenumberKey, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyPayload,
};

// A *vector* is DBSP's unit of pipelining: a weighted, key-sorted set of rows
// that flows between operators. It is the counterpart of an X100 vector, not
// of a Volcano row.

/// The order's columns after its keys that the chain reads: `(o_orderdate, o_shippriority)`.
pub type ChainOrder = Tup2<Date, i32>;
/// An order as a row of `O⁻` and of the chain's `ΔO`: `(orderkey, o_orderdate, o_shippriority)`.
pub type ChainOrderRow = Tup3<i64, Date, i32>;
/// A row of `J = O ⋈ C`: the customer's columns, then the order's.
pub type ChainJoined = Tup2<CustomerColumns, ChainOrder>;
/// A row of `W = L ⋈ J`: the node `(custkey, orderkey)`, `J`'s row, and the line.
pub type ChainRow = Tup3<Tup2<i64, i64>, ChainJoined, LineRow>;

/// The customers, indexed by `custkey`.
pub type CustomerByCustkeyVector = OrdIndexedZSet<Tup1<i64>, CustomerColumns>;
/// The orders, indexed by their customer: `(orderkey, orderdate, shippriority)`.
pub type OrdersByCustkeyVector = OrdIndexedZSet<Tup1<i64>, ChainOrderRow>;
/// The joined orders `J`, indexed by `(custkey, orderkey)`, the node at which `W` reads them.
pub type JoinedByCustkeyOrderkeyVector = OrdIndexedZSet<Tup2<i64, i64>, ChainJoined>;
/// The line items, indexed by `(custkey, orderkey)`.
pub type LineitemByCustkeyOrderkeyVector = OrdIndexedZSet<Tup2<i64, i64>, LineRow>;

// ---- The chain's columns, and its four reader definitions ----

/// The chain of V3 and V10 ([`crate::col_chain`]): the union of their columns. V3 reads the
/// customer's `c_mktsegment`, the order's `o_orderdate` and `o_shippriority`, and the line's
/// `l_extendedprice`, `l_discount` and `l_shipdate`. V10 reads the customer's name, address,
/// nation, phone, balance and comment, the order's `o_orderdate`, and the line's
/// `l_extendedprice`, `l_discount` and `l_returnflag`.
pub struct ChainColumnsCol;

impl ChainColumns for ChainColumnsCol {
    type Customer = CustomerColumns;
    type Order = ChainOrder;
    type OrderRow = ChainOrderRow;
    type Line = LineRow;
    type Joined = ChainJoined;

    fn customer(payload: &CustomerByCustkeyPayload) -> Self::Customer {
        customer_columns(payload)
    }

    fn order(payload: &OrdersByCustkeyOrderkeyPayload) -> Self::Order {
        Tup2(payload.o_orderdate, payload.o_shippriority)
    }

    fn order_row(orderkey: i64, order: &Self::Order) -> Self::OrderRow {
        Tup3(orderkey, order.0, order.1)
    }

    fn line(
        key: &LineitemByCustkeyOrderkeyLinenumberKey,
        payload: &LineitemByCustkeyOrderkeyLinenumberPayload,
    ) -> Self::Line {
        line_row(key.linenumber, &super::col_deltas::line_columns(payload))
    }

    fn joined(customer: &Self::Customer, order: &Self::Order) -> Self::Joined {
        Tup2(customer.clone(), *order)
    }
}

/// `C⁺`: the customers after the transaction, driven by `ΔO`. A path read of the Customer
/// stream at `custkey`.
pub type CustomersAfter = col_chain::CustomersAfter<ChainColumnsCol>;

/// `O⁻`: the orders before the transaction, driven by `ΔC`. A range read of the Orders stream
/// below the customer.
pub type OrdersBefore = col_chain::OrdersBefore<ChainColumnsCol>;

/// `J⁺`: the joined orders after the transaction, driven by `ΔL`. `J` is not stored:
/// `ColumnChain::steps` builds its rows during the scan, from the customer and the order of each
/// requested `(custkey, orderkey)` after the transaction.
pub type JoinedAfter = col_chain::JoinedAfter<ChainColumnsCol>;

/// `L⁻`: the line items before the transaction, driven by `ΔJ`. A range read of the Lineitem
/// stream below the order. Its driving delta is a join: only the requests exist, and
/// `ColumnChain::steps` computes them.
pub type LineitemsBefore = col_chain::LinesBefore<ChainColumnsCol>;

/// The gate on the chain's line items: the OR of the built consumers' predicates, which is also
/// the union of the requests of `J⁺`'s sources. `None` means no gate: V3 is built, and it asks for
/// every line's order. With V10 alone the gate is V10's σ. The circuit applies it to `ΔL` below
/// the chain's join and to each partner line, so that its delta keys are requested.
pub fn line_gate(views: ViewSet) -> Option<fn(&LineRow) -> bool> {
    if views.contains(ColView::V3) {
        None
    } else if views.contains(ColView::V10) {
        Some(q10::passes_view_predicate)
    } else {
        None
    }
}

// ---- The query: the chain, as one query of COL's scan ----

/// The chain as one query of COL's scan, run when V3 or V10 is in the view set. Its consumers are
/// the sources of `J⁺`: V3's (every line) and V10's (the returned lines), each enabled by its view.
pub(crate) struct ChainQuery {
    chain: ColumnChain<ChainColumnsCol>,
    /// `J⁺`'s sources: V3's and V10's.
    line_sources: [SourceId; 2],
}

impl ChainQuery {
    pub(crate) fn new(views: ViewSet) -> Result<Self, String> {
        let mut chain = ColumnChain::new()?;
        let line_sources = [
            chain.add_line_source::<LinesDriving>(views.contains(ColView::V3))?,
            chain.add_line_source::<q10::ReturnedLines>(views.contains(ColView::V10))?,
        ];
        Ok(Self {
            chain,
            line_sources,
        })
    }

    /// Seals the readers, so that the worker thread can share them.
    pub(crate) fn into_collected(self) -> Result<ChainReaders, String> {
        let readers = self.chain.into_collected()?;
        Ok(ChainReaders {
            customers: readers.customers,
            orders: readers.orders,
            joined: readers.joined,
            lines: readers.lines,
            line_sources: self.line_sources,
        })
    }
}

impl ColQuery for ChainQuery {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<CustomerOrdersLineitemDefinition>> {
        self.chain.capture_readers()
    }

    fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String> {
        self.chain.enter_group(prefix)
    }

    /// The chain's steps (the hook: `J⁺` and `ΔJ`), then the routing of the three stored
    /// readers.
    fn visit(
        &mut self,
        position: &mut Position<'_, '_, CustomerOrdersLineitemDefinition>,
    ) -> Result<(), String> {
        self.chain.steps(position)?;
        route(position, &mut self.chain.stored_readers())
    }
}

// ---- The chain's readers of one transaction, and its partner reads ----

/// The chain's readers of one transaction, sealed by [`ColViews::collect`].
pub(crate) struct ChainReaders {
    pub(crate) customers: SealedReader<CustomersAfter>,
    pub(crate) orders: SealedReader<OrdersBefore>,
    pub(crate) joined: SealedSharedReader<JoinedAfter>,
    pub(crate) lines: SealedReader<LineitemsBefore>,
    /// `J⁺`'s sources, to read each consumer's requests apart (the tests do).
    #[cfg_attr(not(test), allow(dead_code))]
    line_sources: [SourceId; 2],
}

impl ChainReaders {
    /// The orders that `J⁺` requested, over its sources (the union, sorted).
    #[cfg(test)]
    pub(crate) fn joined_requests(&self) -> Vec<Vec<u8>> {
        let mut union: Vec<Vec<u8>> = self
            .line_sources
            .iter()
            .flat_map(|id| self.joined.requests_of(*id).iter().map(<[u8]>::to_vec))
            .collect();
        union.sort();
        union.dedup();
        union
    }

    /// What each reader did, reported under the views that share the chain (`label`): the work of
    /// a shared reader is shared, so it is not split by view.
    pub(crate) fn counts(&self, label: &'static str) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::new(label, "C+", self.customers.counts()),
            NamedReaderCounts::new(label, "O-", self.orders.counts()),
            NamedReaderCounts::new(label, "J+", self.joined.counts()),
            NamedReaderCounts::new(label, "L-", self.lines.counts()),
        ]
    }
}

impl ColViews {
    /// `C⁺`: the customers after the transaction, driven by `ΔO`: for each customer of `ΔO`,
    /// `Old`'s row and `ΔC`'s rows, consolidated. `delta` is the circuit's `ΔO`; only its keys
    /// matter, for the contract check.
    pub fn chain_customers_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<CustomerByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.chain.customers,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "C⁺",
        )
    }

    /// `O⁻`: the orders before the transaction, driven by `ΔC`: every order of each customer of
    /// `ΔC`.
    pub fn chain_orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<OrdersByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.chain.orders,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "O⁻",
        )
    }

    /// `J⁺`: the joined orders at the requested `(custkey, orderkey)` nodes after the
    /// transaction, driven by `ΔL`. `J` is not stored: the hook built the rows during the scan,
    /// from the customer after times the order after.
    pub fn chain_joined_orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<JoinedByCustkeyOrderkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.chain.joined,
            delta,
            order_request,
            "J⁺",
        )
    }

    /// `L⁻`: the line items before the transaction, driven by `ΔJ`: every line item of each
    /// order that `ΔJ` has a row at.
    pub fn chain_lineitems_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup2<i64, i64>, V>>,
    ) -> Result<SpineSnapshot<LineitemByCustkeyOrderkeyVector>, String> {
        self.transaction
            .views()
            .partner(|readers| &readers.chain.lines, delta, order_request, "L⁻")
    }
}

/// `J = O ⋈ C` on `custkey`, with both historical operands read from the collected readers. `J`'s
/// rows are indexed by `(custkey, orderkey)`, the node at which `W` reads them. `orders` is the
/// chain's `ΔO` and `customers` its `ΔC`, each re-keyed by `custkey` with the chain's columns.
pub fn join_orders_customers(
    orders: &Stream<RootCircuit, OrdersByCustkeyVector>,
    customers: &Stream<RootCircuit, CustomerByCustkeyVector>,
    state: ColViews,
) -> Stream<RootCircuit, JoinedByCustkeyOrderkeyVector> {
    let before = state.clone();
    orders.join_index_with_snapshot_readers(
        customers,
        move |delta| {
            state
                .chain_customers_after(delta)
                .expect("chain C+ reconstruction failed")
        },
        move |delta| {
            before
                .chain_orders_before(delta)
                .expect("chain O- reconstruction failed")
        },
        |custkey, order, customer| {
            Some((
                Tup2::new(custkey.0, order.0),
                ChainColumnsCol::joined(customer, &Tup2(order.1, order.2)),
            ))
        },
    )
}

/// `W = L ⋈ J` on `(custkey, orderkey)`, maintained as `ΔL ⋈ J⁺ + L⁻ ⋈ ΔJ` with both partners
/// read from the collected readers: the chain's output, with every column of the union. `gate` is
/// [`line_gate`] of the state's view set. It is applied below the join, as the SQL compiler
/// places a predicate for the native circuit: to `ΔL` before the join (so the contract check
/// sees only the lines whose orders `J⁺` requested), and to each line of the `L⁻` partner inside
/// the join's row function, which emits no row for a failing line.
pub fn join_lineitems_orders(
    lines: &Stream<RootCircuit, LineitemByCustkeyOrderkeyVector>,
    joined: &Stream<RootCircuit, JoinedByCustkeyOrderkeyVector>,
    state: ColViews,
    gate: Option<fn(&LineRow) -> bool>,
) -> Stream<RootCircuit, OrdZSet<ChainRow>> {
    let before = state.clone();
    let passes = move |line: &LineRow| gate.is_none_or(|gate| gate(line));
    lines
        .filter(move |(_, line)| passes(line))
        .join_index_with_snapshot_readers(
            joined,
            move |delta| {
                state
                    .chain_joined_orders_after(delta)
                    .expect("chain J+ reconstruction failed")
            },
            move |delta| {
                before
                    .chain_lineitems_before(delta)
                    .expect("chain L- reconstruction failed")
            },
            move |node, line, joined| {
                passes(line).then(|| (Tup3::new(*node, joined.clone(), line.clone()), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
