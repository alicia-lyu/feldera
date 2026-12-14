//! Query-specific partner reads for Q10's pipeline view, the fourth query of COL's one scan.
//!
//! Q10 joins Customer, Orders, Lineitem and Nation, with the predicate `l_returnflag = 'R'` (it
//! uses no substitution parameter, so it stays in the maintained view). The merged index holds the
//! first three tables. This module is the trie pipeline `W = σ(L) ⋈ (O ⋈ C)`: the chain
//! `C ⋈ O ⋈ L` ([`ColumnChain`]) instantiated with [`Q10Columns`], the line predicate σ, and
//! `V3`'s join shape (`J = O ⋈ C`, then `W = σ(L) ⋈ J`), with Q10's own columns. Nation lies off
//! the trie, so it is not read here: the view circuit joins the pipeline's output `ΔW` to Nation
//! above a sort boundary, in stock DBSP (`pipeline-boundary.md`, user decisions of 2026-12-09 and
//! 2026-12-14; `q3-trie-view-circuit`).
//!
//! The four readers are the chain's, named by relation and state as `V3`'s are, and reported under
//! the view `V10`:
//!
//! | Reader | Requests of | Keeps |
//! | --- | --- | --- |
//! | `C⁺` ([`CustomersAfter`], after) | `ΔO` | the customers of `ΔO`, after: `Old`'s row and `ΔC`'s rows |
//! | `O⁻` ([`OrdersBefore`], before) | `ΔC` | the orders of each customer in `ΔC`, before |
//! | `J⁺` ([`JoinedAfter`]) | `ΔL`, the lines that pass σ | `J`'s rows at the `(custkey, orderkey)` of those lines, after |
//! | `L⁻` ([`LineitemsBefore`], before) | `ΔJ`, as requests only | the line items of each order in `ΔJ`, before |
//!
//! σ gates `J⁺`'s requests exactly as Q12's `requests_row` gates `O⁺`'s
//! ([`ChainColumns::FILTERS_LINES`]): a line that is not returned requests no order. `ΔL` and
//! `L⁻` stay unfiltered, since the circuit applies σ to `ΔL` below its join and to each partner
//! line inside the join's row function ([`join_lineitems_orders`]), as Q12's join does.
//!
//! What differs from `V3` is only the projected columns: Q10's customer carries the columns of the
//! view and `c_nationkey`, which the pipeline's output is re-indexed on, the order carries
//! `o_orderdate`, and the line carries `l_returnflag` besides its number, price and discount. A
//! customer's change to any of them is a row of `ΔC`, and a returnflag flip is a pair of rows of
//! `ΔL` that the circuit's σ keeps or drops.

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{route, DeltaReader, DeltaSink, Position, SealedReader},
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup4, Tup6, Tup7},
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

/// The value of `l_returnflag` that Q10's predicate keeps.
pub const RETURNED: &str = "R";

/// A customer's columns of Q10:
/// `(c_name, c_address, c_nationkey, c_phone, c_acctbal, c_comment)`.
pub type Q10Customer = Tup6<SqlString, SqlString, i64, SqlString, SqlDecimal<15, 2>, SqlString>;

/// A line's columns of Q10: `(l_linenumber, l_extendedprice, l_discount, l_returnflag)`. The line
/// number comes first, so that the rows of one order stay strictly ascending.
pub type Q10Line = Tup4<i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, SqlString>;

/// A row of `J = O ⋈ C`: the customer's columns, then `o_orderdate`.
pub type Q10Joined = Tup7<SqlString, SqlString, i64, SqlString, SqlDecimal<15, 2>, SqlString, Date>;

/// The customers, indexed by `custkey`.
pub type CustomerByCustkeyVector = OrdIndexedZSet<Tup1<i64>, Q10Customer>;
/// The orders, indexed by their customer: `(orderkey, o_orderdate)`.
pub type OrdersByCustkeyVector = OrdIndexedZSet<Tup1<i64>, Tup2<i64, Date>>;
/// The joined orders `J`, indexed by `(custkey, orderkey)`, the node at which `W` reads them.
pub type JoinedByCustkeyOrderkeyVector = OrdIndexedZSet<Tup2<i64, i64>, Q10Joined>;
/// The line items, indexed by `(custkey, orderkey)`.
pub type LineitemByCustkeyOrderkeyVector = OrdIndexedZSet<Tup2<i64, i64>, Q10Line>;

/// Q10's predicate σ: a line passes if it was returned (`l_returnflag = 'R'`). The same test the
/// SQL compiler places below the join of `V10` (`q3.sql`).
pub fn passes_view_predicate(line: &Q10Line) -> bool {
    line.3.str() == RETURNED
}

/// The driving deltas of Q10, `ΔC`, `ΔO`, and `ΔL`, which the build after the scan makes from
/// `Dlt`'s decoded entries. Every row carries its trie keys. `ΔL` holds every line, returned or
/// not: the circuit applies σ.
pub struct Q10DrivingDeltas {
    pub customers: CustomerByCustkeyVector,
    pub orders: OrdersByCustkeyVector,
    pub lines: LineitemByCustkeyOrderkeyVector,
}

// ---- Q10's columns of the chain, and its four reader definitions ----

/// Q10's instance of the chain `C ⋈ O ⋈ L` ([`crate::col_chain`]), with the line predicate σ.
pub struct Q10Columns;

impl ChainColumns for Q10Columns {
    type Customer = Q10Customer;
    type Order = Tup1<Date>;
    type OrderRow = Tup2<i64, Date>;
    type Line = Q10Line;
    type Joined = Q10Joined;

    const FILTERS_LINES: bool = true;

    fn customer(payload: &CustomerByCustkeyPayload) -> Self::Customer {
        Tup6(
            payload.c_name.clone(),
            payload.c_address.clone(),
            payload.c_nationkey,
            payload.c_phone.clone(),
            payload.c_acctbal,
            payload.c_comment.clone(),
        )
    }

    fn order(payload: &OrdersByCustkeyOrderkeyPayload) -> Self::Order {
        Tup1(payload.o_orderdate)
    }

    fn order_row(orderkey: i64, order: &Self::Order) -> Self::OrderRow {
        Tup2(orderkey, order.0)
    }

    fn line(
        key: &LineitemByCustkeyOrderkeyLinenumberKey,
        payload: &LineitemByCustkeyOrderkeyLinenumberPayload,
    ) -> Self::Line {
        Tup4(
            key.linenumber,
            payload.l_extendedprice,
            payload.l_discount,
            payload.l_returnflag.clone(),
        )
    }

    fn joined(customer: &Self::Customer, order: &Self::Order) -> Self::Joined {
        Tup7(
            customer.0.clone(),
            customer.1.clone(),
            customer.2,
            customer.3.clone(),
            customer.4,
            customer.5.clone(),
            order.0,
        )
    }

    fn line_passes(line: &Self::Line) -> bool {
        passes_view_predicate(line)
    }
}

/// `C⁺`: the customers after the transaction, driven by `ΔO`.
pub type CustomersAfter = col_chain::CustomersAfter<Q10Columns>;

/// `O⁻`: the orders before the transaction, driven by `ΔC`.
pub type OrdersBefore = col_chain::OrdersBefore<Q10Columns>;

/// `J⁺`: the joined orders after the transaction, driven by the returned lines of `ΔL`.
pub type JoinedAfter = col_chain::JoinedAfter<Q10Columns>;

/// `L⁻`: the line items before the transaction, driven by `ΔJ`.
pub type LineitemsBefore = col_chain::LinesBefore<Q10Columns>;

// ---- The query: the chain, as one query of COL's scan ----

/// Q10 as one query of COL's scan: the chain with Q10's columns, as `Q3Query` is the chain with
/// Q3's. The deltas are built after the scan.
pub(crate) struct Q10Query {
    chain: ColumnChain<Q10Columns>,
}

impl Q10Query {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            chain: ColumnChain::new()?,
        })
    }

    /// Seals the readers, so that the worker thread can share them, and moves the driving
    /// deltas out, not cloned.
    pub(crate) fn into_collected(self) -> Result<(Q10Readers, Q10DrivingDeltas), String> {
        let (readers, deltas) = self.chain.into_collected()?;
        let readers = Q10Readers {
            customers: readers.customers,
            orders: readers.orders,
            joined: readers.joined,
            lines: readers.lines,
        };
        let driving = Q10DrivingDeltas {
            customers: deltas.customers,
            orders: deltas.orders,
            lines: deltas.lines,
        };
        Ok((readers, driving))
    }
}

impl ColQuery for Q10Query {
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

// ---- Q10's readers of one transaction, and its partner reads ----

/// Q10's readers of one transaction, sealed by [`ColViews::collect`].
pub(crate) struct Q10Readers {
    pub(crate) customers: SealedReader<CustomersAfter>,
    pub(crate) orders: SealedReader<OrdersBefore>,
    pub(crate) joined: SealedReader<JoinedAfter>,
    pub(crate) lines: SealedReader<LineitemsBefore>,
}

impl Q10Readers {
    /// What each reader did, for the view `V10`.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::new("V10", "C+", self.customers.counts()),
            NamedReaderCounts::new("V10", "O-", self.orders.counts()),
            NamedReaderCounts::new("V10", "J+", self.joined.counts()),
            NamedReaderCounts::new("V10", "L-", self.lines.counts()),
        ]
    }
}

impl ColViews {
    /// Q10's `C⁺`: the customers after the transaction, driven by `ΔO`.
    pub fn q10_customers_after(
        &self,
        delta: &SpineSnapshot<OrdersByCustkeyVector>,
    ) -> Result<SpineSnapshot<CustomerByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q10.customers,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "Q10 C⁺",
        )
    }

    /// Q10's `O⁻`: the orders before the transaction, driven by `ΔC`.
    pub fn q10_orders_before(
        &self,
        delta: &SpineSnapshot<CustomerByCustkeyVector>,
    ) -> Result<SpineSnapshot<OrdersByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q10.orders,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "Q10 O⁻",
        )
    }

    /// Q10's `J⁺`: the joined orders at the nodes of the returned lines of `ΔL`, after the
    /// transaction. `J` is not stored: the hook built the rows during the scan.
    pub fn q10_joined_orders_after(
        &self,
        delta: &SpineSnapshot<LineitemByCustkeyOrderkeyVector>,
    ) -> Result<SpineSnapshot<JoinedByCustkeyOrderkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q10.joined,
            delta,
            order_request,
            "Q10 J⁺",
        )
    }

    /// Q10's `L⁻`: the line items before the transaction at the nodes of `ΔJ`.
    pub fn q10_lineitems_before(
        &self,
        delta: &SpineSnapshot<JoinedByCustkeyOrderkeyVector>,
    ) -> Result<SpineSnapshot<LineitemByCustkeyOrderkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.q10.lines,
            delta,
            order_request,
            "Q10 L⁻",
        )
    }
}

/// `J = O ⋈ C` on `custkey`, with both historical operands read from the collected readers. `J`'s
/// rows are indexed by `(custkey, orderkey)`, the node at which `W` reads them, and hold the
/// customer's columns and `o_orderdate` ([`Q10Joined`]).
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
                .q10_customers_after(delta)
                .expect("Q10 C+ reconstruction failed")
        },
        move |delta| {
            before
                .q10_orders_before(delta)
                .expect("Q10 O- reconstruction failed")
        },
        |custkey, order, customer| {
            Some((
                Tup2::new(custkey.0, order.0),
                Q10Columns::joined(customer, &Tup1(order.1)),
            ))
        },
    )
}

/// `W = σ(L) ⋈ J` on `(custkey, orderkey)`, maintained as `σ(ΔL) ⋈ J⁺ + σ(L⁻) ⋈ ΔJ` with both
/// partners read from the collected readers: the trie pipeline's output.
///
/// σ ([`passes_view_predicate`]) is applied below the join, as the SQL compiler places it for the
/// native circuit and as Q12's join does: to `ΔL` before the join (so the contract check sees only
/// the lines whose orders `J⁺` requested), and to each line of the `L⁻` partner inside the join's
/// row function, which emits no row for a failing line. `join` builds a row of `W` from a
/// returned line and its joined order.
pub fn join_lineitems_orders<F, OV>(
    lines: &Stream<RootCircuit, LineitemByCustkeyOrderkeyVector>,
    joined: &Stream<RootCircuit, JoinedByCustkeyOrderkeyVector>,
    state: ColViews,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&Tup2<i64, i64>, &Q10Line, &Q10Joined) -> OV + Clone + 'static,
{
    let before = state.clone();
    lines
        .filter(|(_, line)| passes_view_predicate(line))
        .join_index_with_snapshot_readers(
            joined,
            move |delta| {
                state
                    .q10_joined_orders_after(delta)
                    .expect("Q10 J+ reconstruction failed")
            },
            move |delta| {
                before
                    .q10_lineitems_before(delta)
                    .expect("Q10 L- reconstruction failed")
            },
            move |node, line, joined| {
                passes_view_predicate(line).then(|| (join(node, line, joined), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
