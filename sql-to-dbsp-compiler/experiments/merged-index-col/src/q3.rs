//! Query-specific partner reads for the Q3 view circuit.
//!
//! [`ColViews`] is the driver's state of one COL transaction, which serves several views from
//! one scan: Q3's `V3` (this module), Q12's `V12` ([`crate::q12`], with two more readers and no
//! hook), and Q4's `V4` ([`crate::q4`]). This module holds Q3's part: its readers, its hook, its
//! driving deltas, and its partner reads.
//!
//! The view is `V = L ⋈ (O ⋈ C)`. The caller maintains the secondary index,
//! publishes the transaction's `Old` (the snapshot before it) and `Dlt` (its
//! signed index changes), and [`ColViews::collect`] runs COL's one scan of them
//! ([`ColTransaction::scan`](crate::col_transaction::ColTransaction::scan)),
//! with Q3 among its queries:
//!
//! 1. A pass over `Dlt` ([`capture`](dbsp::trace::merged_index::capture)) lists
//!    the touched customers, notes each reader's requests, and decodes each
//!    payload of `Dlt` once.
//! 2. One scan session visits the touched customers' groups of `Old` and of
//!    those decoded entries together, in key order, so a key that only `Dlt`
//!    holds is a position like any other. It decides from the folded key alone
//!    whether a reader keeps an entry, and reads, decodes, and unfolds a kept
//!    entry of `Old` once. A reader of the *after* state is handed `Dlt`'s
//!    values with `Old`'s; a reader of the *before* state gets `Old`'s alone.
//! 3. The driving deltas `ΔC`, `ΔO`, and `ΔL` are built from the decoded
//!    entries that the scan has finished with, into the hand-off structure
//!    [`DrivingDeltas`].
//!
//! The four partner reads of the delta rules are four [`Reader`]s. Each holds
//! the request prefixes of its driving delta and keeps only the rows that it
//! requests; the deltas are not the readers': the routing borrows `ΔC` and
//! `ΔO` for the rows it needs (a requested customer's `ΔC` rows are copied
//! into `C⁺`'s slice), and the driver moves all three to the circuit:
//!
//! | Reader | Requests of | Keeps |
//! | --- | --- | --- |
//! | `C⁺` ([`CustomersAfter`], after) | `ΔO` | the customers of `ΔO`, after: `Old`'s row and `ΔC`'s rows |
//! | `O⁻` ([`OrdersBefore`], before) | `ΔC` | the orders of each customer in `ΔC`, before |
//! | `J⁺` ([`JoinedAfter`]) | `ΔL` | `J`'s rows at the `(custkey, orderkey)` of `ΔL`, after |
//! | `L⁻` ([`LineitemsBefore`], before) | `ΔJ`, as requests only | the line items of each order in `ΔJ`, before |
//!
//! The folded keys put a customer first, then each of its orders followed by
//! its line items, so one forward pass over a group knows both terms of `ΔJ`
//! (`ΔO ⋈ C⁺` and `O⁻ ⋈ ΔC`) and `J⁺`'s rows before an order's line items
//! arrive. `J⁺` and `ΔJ` are therefore computed during the scan: `J⁺`'s rows are
//! pushed into its batch, and `ΔJ`'s keys are `L⁻`'s requests. `ΔJ` is not
//! handed to the circuit, which computes its own through its join. The routing
//! of the three stored readers is [`route`], which gives each reader the values
//! of its state; `Q3Query::visit` adds only what `J` needs, the steps of the reusable
//! chain `C ⋈ O ⋈ L` ([`ColumnChain`], instantiated here with [`Q3Columns`]; a hook
//! of the generic reader machinery, which has no notion of a join). The hook fires at the
//! customer, once, and at the orders where `J⁺` requests the order, `Dlt`
//! holds it, or `ΔC` makes `O⁻` request its customer; never at a line item.
//!
//! The circuit's driving deltas are the batches that `build_deltas` made, moved
//! out to the caller of [`ColViews::collect`] ([`Collection`]); no after read
//! shares them. When `collect` ends, each reader is sealed ([`SealedReader`]): its
//! requests and its finished partner batch are immutable, so the joins on the
//! worker thread read them through `&self` with no lock. A partner read errors
//! on a delta key outside its reader's requests: every delta key lies in a
//! request, and a request outside the touched groups breaks that contract.

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{route, DeltaReader, DeltaSink, Position, SealedReader},
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup3, Tup4},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use super::{
    col_chain::{self, ChainColumns, ColumnChain},
    col_transaction::ColQuery,
    col_views::{order_request, ColViews, NamedReaderCounts},
    prefix_custkey, CustomerByCustkeyPayload, CustomerOrdersLineitemDefinition,
    LineitemByCustkeyOrderkeyLinenumberKey, LineitemByCustkeyOrderkeyLinenumberPayload,
    OrdersByCustkeyOrderkeyPayload,
};

// A *vector* is DBSP's unit of pipelining: a weighted, key-sorted set of rows
// that flows between operators. It is the counterpart of an X100 vector, not
// of a Volcano row.

/// The customers, indexed by `custkey`.
pub type CustomerByCustkeyVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;
/// The orders, indexed by their customer: `(orderkey, orderdate, shippriority)`.
pub type OrdersByCustkeyVector = OrdIndexedZSet<Tup1<i64>, Tup3<i64, Date, i32>>;
/// The joined orders `J`, indexed by `(custkey, orderkey)`, the node at which
/// `V` reads them: `(mktsegment, orderdate, shippriority)`.
pub type JoinedByCustkeyOrderkeyVector = OrdIndexedZSet<Tup2<i64, i64>, Tup3<SqlString, Date, i32>>;
/// The line items, indexed by `(custkey, orderkey)`.
pub type LineitemByCustkeyOrderkeyVector =
    OrdIndexedZSet<Tup2<i64, i64>, Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>>;

type LineValue = Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>;

/// The driving deltas of one transaction, `ΔC`, `ΔO`, and `ΔL`: the batches
/// that `build_deltas` made from `Dlt`'s decoded entries, indexed by the joins'
/// keys. Every row carries its trie keys.
pub struct DrivingDeltas {
    pub customers: CustomerByCustkeyVector,
    pub orders: OrdersByCustkeyVector,
    pub lines: LineitemByCustkeyOrderkeyVector,
}

// ---- Q3's columns of the chain, and its four reader definitions ----

/// Q3's instance of the chain `C ⋈ O ⋈ L` ([`crate::col_chain`]): the customer's `c_mktsegment`,
/// the order's `o_orderdate` and `o_shippriority`, the line's `l_extendedprice`, `l_discount`
/// and `l_shipdate`, and no line predicate.
pub struct Q3Columns;

impl ChainColumns for Q3Columns {
    type Customer = Tup1<SqlString>;
    type Order = Tup2<Date, i32>;
    type OrderRow = Tup3<i64, Date, i32>;
    type Line = LineValue;
    type Joined = Tup3<SqlString, Date, i32>;

    fn customer(payload: &CustomerByCustkeyPayload) -> Self::Customer {
        Tup1(payload.c_mktsegment.clone())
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
        Tup4(
            key.linenumber,
            payload.l_extendedprice,
            payload.l_discount,
            payload.l_shipdate,
        )
    }

    fn joined(customer: &Self::Customer, order: &Self::Order) -> Self::Joined {
        Tup3(customer.0.clone(), order.0, order.1)
    }
}

/// `C⁺`: the customers after the transaction, driven by `ΔO`. A path read of
/// the Customer stream at `custkey`.
pub type CustomersAfter = col_chain::CustomersAfter<Q3Columns>;

/// `O⁻`: the orders before the transaction, driven by `ΔC`. A range read of
/// the Orders stream below the customer.
pub type OrdersBefore = col_chain::OrdersBefore<Q3Columns>;

/// `J⁺`: the joined orders after the transaction, driven by `ΔL`. `J` is not
/// stored: `ColumnChain::steps` builds its rows during the scan, from the customer
/// and the order of each requested `(custkey, orderkey)` after the transaction.
pub type JoinedAfter = col_chain::JoinedAfter<Q3Columns>;

/// `L⁻`: the line items before the transaction, driven by `ΔJ`. A range read
/// of the Lineitem stream below the order. Its driving delta is a join: only
/// the requests exist, and `ColumnChain::steps` computes them.
pub type LineitemsBefore = col_chain::LinesBefore<Q3Columns>;

// ---- The query: the chain, as one query of COL's scan ----

/// Q3 as one query of COL's scan: the chain `C ⋈ O ⋈ L` ([`ColumnChain`]) with Q3's columns.
/// The deltas are built after the scan.
pub(crate) struct Q3Query {
    chain: ColumnChain<Q3Columns>,
}

impl Q3Query {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            chain: ColumnChain::new()?,
        })
    }

    /// Seals the readers, so that the worker thread can share them, and moves the
    /// driving deltas out, not cloned: no after read shares them.
    pub(crate) fn into_collected(self) -> Result<(Q3Readers, DrivingDeltas), String> {
        let (readers, deltas) = self.chain.into_collected()?;
        let readers = Q3Readers {
            customers: readers.customers,
            orders: readers.orders,
            joined: readers.joined,
            lines: readers.lines,
        };
        let driving = DrivingDeltas {
            customers: deltas.customers,
            orders: deltas.orders,
            lines: deltas.lines,
        };
        Ok((readers, driving))
    }
}

impl ColQuery for Q3Query {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<CustomerOrdersLineitemDefinition>> {
        self.chain.capture_readers()
    }

    fn deltas(&mut self) -> Vec<&mut dyn DeltaSink<CustomerOrdersLineitemDefinition>> {
        self.chain.delta_sinks()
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

// ---- Q3's readers of one transaction, and its partner reads ----

/// Q3's readers of one transaction, sealed by [`ColViews::collect`].
pub(crate) struct Q3Readers {
    pub(crate) customers: SealedReader<CustomersAfter>,
    pub(crate) orders: SealedReader<OrdersBefore>,
    pub(crate) joined: SealedReader<JoinedAfter>,
    pub(crate) lines: SealedReader<LineitemsBefore>,
}

impl Q3Readers {
    /// What each reader did, for the view `V3`.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::new("V3", "C+", self.customers.counts()),
            NamedReaderCounts::new("V3", "O-", self.orders.counts()),
            NamedReaderCounts::new("V3", "J+", self.joined.counts()),
            NamedReaderCounts::new("V3", "L-", self.lines.counts()),
        ]
    }
}

impl ColViews {
    /// `C⁺`: the customers after the transaction, driven by `ΔO`: for each
    /// customer of `ΔO`, `Old`'s row and `ΔC`'s rows, consolidated.
    pub fn customers_after(
        &self,
        delta: &SpineSnapshot<OrdersByCustkeyVector>,
    ) -> Result<SpineSnapshot<CustomerByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q3.customers,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "C⁺",
        )
    }

    /// `O⁻`: the orders before the transaction, driven by `ΔC`: every order
    /// of each customer of `ΔC`.
    pub fn orders_before(
        &self,
        delta: &SpineSnapshot<CustomerByCustkeyVector>,
    ) -> Result<SpineSnapshot<OrdersByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q3.orders,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "O⁻",
        )
    }

    /// `J⁺`: the joined orders at the requested `(custkey, orderkey)` nodes
    /// after the transaction, driven by `ΔL`. `J` is not stored: the hook built
    /// the rows during the scan, from the customer after times the order after.
    pub fn joined_orders_after(
        &self,
        delta: &SpineSnapshot<LineitemByCustkeyOrderkeyVector>,
    ) -> Result<SpineSnapshot<JoinedByCustkeyOrderkeyVector>, String> {
        self.transaction
            .views()
            .partner(|readers| &readers.q3.joined, delta, order_request, "J⁺")
    }

    /// `L⁻`: the line items before the transaction, driven by `ΔJ`: every
    /// line item of each order that `ΔJ` has a row at.
    pub fn lineitems_before(
        &self,
        delta: &SpineSnapshot<JoinedByCustkeyOrderkeyVector>,
    ) -> Result<SpineSnapshot<LineitemByCustkeyOrderkeyVector>, String> {
        self.transaction
            .views()
            .partner(|readers| &readers.q3.lines, delta, order_request, "L⁻")
    }
}

/// `J = O ⋈ C` on `custkey`, with both historical operands read from the
/// collected readers. `J`'s rows are indexed by `(custkey, orderkey)`, the node
/// at which `V` reads them.
pub fn join_orders_customers<F, It>(
    orders: &Stream<RootCircuit, OrdersByCustkeyVector>,
    customers: &Stream<RootCircuit, CustomerByCustkeyVector>,
    state: ColViews,
    join: F,
) -> Stream<RootCircuit, JoinedByCustkeyOrderkeyVector>
where
    F: Fn(&Tup1<i64>, &Tup3<i64, Date, i32>, &Tup1<SqlString>) -> It + Clone + 'static,
    It: IntoIterator<Item = (Tup2<i64, i64>, Tup3<SqlString, Date, i32>)> + 'static,
{
    let before = state.clone();
    orders.join_index_with_snapshot_readers(
        customers,
        move |delta| {
            state
                .customers_after(delta)
                .expect("Q3 C+ reconstruction failed")
        },
        move |delta| {
            before
                .orders_before(delta)
                .expect("Q3 O- reconstruction failed")
        },
        join,
    )
}

/// `V = L ⋈ J` on `(custkey, orderkey)`, preserving the native delta formula.
pub fn join_lineitems_orders<F, OV>(
    lines: &Stream<RootCircuit, LineitemByCustkeyOrderkeyVector>,
    orders: &Stream<RootCircuit, JoinedByCustkeyOrderkeyVector>,
    state: ColViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(
            &Tup2<i64, i64>,
            &Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>,
            &Tup3<SqlString, Date, i32>,
        ) -> OV
        + Clone
        + 'static,
{
    let before = state.clone();
    lines.join_with_snapshot_readers(
        orders,
        move |delta| {
            state
                .joined_orders_after(delta)
                .expect("Q3 J+ reconstruction failed")
        },
        move |delta| {
            before
                .lineitems_before(delta)
                .expect("Q3 L- reconstruction failed")
        },
        join,
    )
}

#[cfg(test)]
mod tests;
