//! The shared chain `C ⋈ O ⋈ L` of V3, V10, V5, V18, V7, and V8: its columns, its readers, its
//! hook, and its joins.
//!
//! [`ColViews`] is the driver's state of one COL transaction, which serves several views from one
//! scan. V3 (`V3 = Customer ⋈ Orders ⋈ Lineitem`), V10 (`σ(Lineitem) ⋈ Orders ⋈ Customer` and
//! then Nation), V5 (`Customer ⋈ Orders ⋈ Lineitem` and then Supplier, Nation, and Region), V7
//! (`σ(Lineitem)`, then Supplier and Nation twice), and V8 (then Supplier, Part, Nation twice, and
//! Region) compute the same chain `W = L ⋈ (O ⋈ C)`, so they share one
//! [`ColumnChain`](crate::col_chain::ColumnChain) with the union of their columns
//! ([`ChainColumnsCol`]), as native's one `Orders`-by-orderkey trace serves several views
//! ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md)). Each view takes its own
//! columns out of `ΔW` above the chain; the predicates of V10, V7 and V8 on `ΔW`, and the joins of
//! V10, V5, V7 and V8 with the tables outside the index, are above it.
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
//! The four partner reads of the delta rules are four readers, two of them shared with other views
//! ([`crate::col_scan`]). Each holds the request prefixes of its driving delta and keeps only the
//! rows that it requests:
//!
//! | Reader | Requests of | Keeps |
//! | --- | --- | --- |
//! | `C⁺` ([`CustomersAfter`], after, shared with V22 and V13) | `ΔO` | the customers of `ΔO`, after: `Old`'s row and `ΔC`'s rows |
//! | `O⁻` ([`OrdersBefore`], before, shared with V13) | `ΔC` | the orders of each customer in `ΔC`, before |
//! | `J⁺` ([`JoinedAfter`], shared) | `ΔL`, through one source for each distinct request (consumers that ask alike share one) | `J`'s rows at the `(custkey, orderkey)` of those lines, after |
//! | `L⁻` ([`LinesBeforePartner`](crate::col_scan::LinesBeforePartner), shared with V12, before) | `ΔJ`, as requests only | the line items of each order in `ΔJ`, before |
//!
//! `J⁺`'s sources come from the chain's consumers: V3, V5, V18 and V8 ask for the order of every
//! line, V10 and V7 only for the lines that pass their σ. The consumers that ask alike share one
//! source (user decision of 2026-12-16). The gate on `J⁺`'s requests is the OR of the built
//! consumers' predicates ([`line_gate`]). [`ChainQuery`] adds a source for each distinct request of the built consumers
//! and the circuit takes its gate from the same list of consumers, so the two cannot differ.
//!
//! The folded keys put a customer first, then each of its orders followed by its line items, so
//! one forward pass over a group knows both terms of `ΔJ` (`ΔO ⋈ C⁺` and `O⁻ ⋈ ΔC`) and `J⁺`'s
//! rows before an order's line items arrive. `J⁺` and `ΔJ` are therefore computed during the scan:
//! `J⁺`'s rows are pushed into its batch, and `ΔJ`'s keys are `L⁻`'s requests. `ΔJ` is not handed
//! to the circuit, which computes its own through its join. The routing of the three stored
//! readers is [`route`]; [`ChainQuery`]'s steps add only what `J` needs, the steps of the reusable
//! chain (a hook of the generic reader machinery, which has no notion of a join).
//!
//! When `collect` ends, each reader is sealed: its requests and its finished partner batch are
//! immutable, so the joins on the worker thread read them through `&self` with no lock. A partner
//! read errors on a delta key outside its reader's requests: every delta key lies in a request,
//! and a request outside the touched groups breaks that contract.

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{DeltaReader, Position, SealedSharedReader, SourceId, StoredReader},
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2, Tup3, Tup4, Tup5},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use super::{
    col_chain::{self, ChainColumns, ColumnChain},
    col_deltas::{customer_columns, CustomerColumns, LineRow, LinesDriving},
    col_scan::{consumers, ChainJoin, LinesByNodeVector, SharedReaders},
    col_transaction::ColQuery,
    col_views::{order_request, ColView, ColViews, NamedReaderCounts, ViewSet},
    prefix_custkey, q10, q7, CustomerByCustkeyPayload,
    CustomerOrdersLineitemDefinition as Definition, OrdersByCustkeyOrderkeyPayload,
};

// A *vector* is DBSP's unit of pipelining: a weighted, key-sorted set of rows
// that flows between operators. It is the counterpart of an X100 vector, not
// of a Volcano row.

/// The order's columns after its keys that the chain reads: `(o_orderdate, o_shippriority,
/// o_totalprice, o_comment)`.
pub type ChainOrder = Tup4<Date, i32, SqlDecimal<15, 2>, SqlString>;
/// An order as a row of `O⁻` and of the chain's `ΔO`: `(orderkey, o_orderdate, o_shippriority,
/// o_totalprice, o_comment)`.
pub type ChainOrderRow = Tup5<i64, Date, i32, SqlDecimal<15, 2>, SqlString>;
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
pub type LineitemByCustkeyOrderkeyVector = LinesByNodeVector;

// ---- The chain's columns, and its four reader definitions ----

/// The chain of V3, V10, V5, V18, V7, and V8 ([`crate::col_chain`]): the union of their columns.
/// V3 reads the
/// customer's `c_mktsegment`, the order's `o_orderdate` and `o_shippriority`, and the line's
/// `l_extendedprice`, `l_discount` and `l_shipdate`. V10 reads the customer's name, address,
/// nation, phone, balance and comment, the order's `o_orderdate`, and the line's
/// `l_extendedprice`, `l_discount` and `l_returnflag`. V5 reads the customer's nation, the
/// order's `o_orderdate`, and the line's `l_extendedprice`, `l_discount` and `l_suppkey`. V7 reads the
/// customer's nation and the line's `l_shipdate`, `l_extendedprice`, `l_discount` and `l_suppkey`;
/// V8 the customer's nation, the order's `o_orderdate`, and the line's `l_extendedprice`,
/// `l_discount`, `l_suppkey` and `l_partkey`.
pub struct ChainColumnsCol;

impl ChainColumns for ChainColumnsCol {
    type Customer = CustomerColumns;
    type Order = ChainOrder;
    type OrderRow = ChainOrderRow;
    type Joined = ChainJoined;

    fn customer(payload: &CustomerByCustkeyPayload) -> Self::Customer {
        customer_columns(payload)
    }

    fn order(payload: &OrdersByCustkeyOrderkeyPayload) -> Self::Order {
        Tup4(
            payload.o_orderdate,
            payload.o_shippriority,
            payload.o_totalprice,
            payload.o_comment.clone(),
        )
    }

    fn order_row(orderkey: i64, order: &Self::Order) -> Self::OrderRow {
        Tup5(orderkey, order.0, order.1, order.2, order.3.clone())
    }

    fn joined(customer: &Self::Customer, order: &Self::Order) -> Self::Joined {
        Tup2(customer.clone(), order.clone())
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

/// A predicate on the chain's line items.
pub type LinePredicate = fn(&LineRow) -> bool;

/// One request source of the chain's `J⁺`: which lines of `ΔL` make it request their order.
/// Consumers that ask alike name the same static source and share the one source on `J⁺`.
struct LineSource {
    /// The predicate that decides which lines request their order, which the circuit applies to
    /// the lines as well. `None`: the source asks for every line's order.
    predicate: Option<LinePredicate>,
    /// Adds the source to the chain's `J⁺`.
    add_source: fn(&mut ColumnChain<ChainColumnsCol>) -> Result<SourceId, String>,
}

/// Every line's order (V3, V5, V18 and V8).
static EVERY_LINE: LineSource = LineSource {
    predicate: None,
    add_source: |chain| chain.add_line_source::<LinesDriving>(),
};

/// The returned lines' orders (V10).
static RETURNED_LINES: LineSource = LineSource {
    predicate: Some(q10::passes_view_predicate),
    add_source: |chain| chain.add_line_source::<q10::ReturnedLines>(),
};

/// The shipped lines' orders (V7).
static SHIPPED_1995_96: LineSource = LineSource {
    predicate: Some(q7::passes_view_predicate),
    add_source: |chain| chain.add_line_source::<q7::ShippedLines>(),
};

/// One consumer of the chain's `J⁺`: a view that reads the chain, and the source it requests
/// through.
struct LineConsumer {
    view: ColView,
    source: &'static LineSource,
}

/// The chain's consumers, in [`ColView::ALL`]'s order: V3, V5, V18 and V8 ask for the order of
/// every line, V10 only for the returned lines' and V7 only for the shipped lines'. (V8's σ tests
/// the order's date, which no line source sees, so the circuit applies it above the chain.)
static LINE_CONSUMERS: [LineConsumer; 6] = [
    LineConsumer {
        view: ColView::V3,
        source: &EVERY_LINE,
    },
    LineConsumer {
        view: ColView::V10,
        source: &RETURNED_LINES,
    },
    LineConsumer {
        view: ColView::V5,
        source: &EVERY_LINE,
    },
    LineConsumer {
        view: ColView::V18,
        source: &EVERY_LINE,
    },
    LineConsumer {
        view: ColView::V7,
        source: &SHIPPED_1995_96,
    },
    LineConsumer {
        view: ColView::V8,
        source: &EVERY_LINE,
    },
];

/// The chain's consumers among the built views. This one decision gives both the sources that
/// [`ChainQuery`] adds to `J⁺` and the circuit's gate ([`line_gate`]), so the two cannot drift.
fn built_line_consumers(views: ViewSet) -> impl Iterator<Item = &'static LineConsumer> {
    LINE_CONSUMERS
        .iter()
        .filter(move |consumer| views.contains(consumer.view))
}

/// The distinct sources of the built consumers, each with the built views that share it, in the
/// order of the first consumer that names it.
fn built_line_sources(views: ViewSet) -> Vec<(&'static LineSource, Vec<ColView>)> {
    let mut sources: Vec<(&'static LineSource, Vec<ColView>)> = Vec::new();
    for consumer in built_line_consumers(views) {
        match sources
            .iter_mut()
            .find(|(source, _)| std::ptr::eq(*source, consumer.source))
        {
            Some((_, sharing)) => sharing.push(consumer.view),
            None => sources.push((consumer.source, vec![consumer.view])),
        }
    }
    sources
}

/// The gate on the chain's line items: a line passes if any predicate of the list accepts it. A
/// gate is the OR of the built consumers' predicates, which is also the union of the requests of
/// `J⁺`'s sources.
#[derive(Clone)]
pub struct LineGate {
    predicates: Vec<LinePredicate>,
}

impl LineGate {
    /// Whether `line` passes at least one of the predicates.
    pub fn passes(&self, line: &LineRow) -> bool {
        self.predicates.iter().any(|predicate| predicate(line))
    }
}

/// The OR of the sources' predicates: `None` if some source has none (it asks for every line's
/// order) or there is no source, otherwise a gate over the predicates, each once.
fn or_of_predicates<'a>(sources: impl Iterator<Item = &'a LineSource>) -> Option<LineGate> {
    let mut predicates: Vec<LinePredicate> = Vec::new();
    for source in sources {
        let predicate = source.predicate?;
        if !predicates
            .iter()
            .any(|known| std::ptr::fn_addr_eq(*known, predicate))
        {
            predicates.push(predicate);
        }
    }
    (!predicates.is_empty()).then_some(LineGate { predicates })
}

/// The gate on the chain's line items: the OR of the built consumers' predicates. `None` means no
/// gate: V3, V5, V18 or V8 is built, and it asks for every line's order. With V10 alone the gate is
/// V10's σ, and with V10 and V7 it is either. The circuit applies it to `ΔL` below the chain's join
/// and to each partner line, so that its delta keys are requested.
pub fn line_gate(views: ViewSet) -> Option<LineGate> {
    or_of_predicates(built_line_consumers(views).map(|consumer| consumer.source))
}

/// The views whose lines the circuit stores above the sort boundary (`W_s`, `shared_pipeline_output`
/// in `q3-trie-view-circuit`): the chain consumers that join Supplier.
const STORED_W_VIEWS: [ColView; 3] = [ColView::V5, ColView::V7, ColView::V8];

/// The gate on the lines that the circuit stores in `W_s`, when it is narrower than the chain's
/// own gate: `None` if the chain's `ΔW` already holds only what the stored views need. That is so
/// if every built consumer of the chain is a stored view, or a stored view asks for every line
/// (V5, V8). Otherwise (V7 stored beside V10, whose returned lines the chain also emits) it is the
/// OR of the stored views' predicates.
pub fn stored_w_gate(views: ViewSet) -> Option<LineGate> {
    let chain_has_other_consumer =
        built_line_consumers(views).any(|consumer| !STORED_W_VIEWS.contains(&consumer.view));
    if !chain_has_other_consumer {
        return None;
    }
    or_of_predicates(
        built_line_consumers(views)
            .filter(|consumer| STORED_W_VIEWS.contains(&consumer.view))
            .map(|consumer| consumer.source),
    )
}

// ---- The chain in COL's scan ----

/// One source on `J⁺`, as [`ChainQuery`] registered it.
struct BuiltLineSource {
    /// The request that the source makes, to check the circuit's gate against.
    #[cfg(test)]
    source: &'static LineSource,
    /// The built views that share the source, joined with `+` (`"V3+V5"`): its label in the
    /// counters.
    label: &'static str,
    id: SourceId,
}

/// The chain of its consumers (V3, V10, V5, V18, V7, V8) as a query of COL's scan: the chain's readers and steps with one
/// source on `J⁺` for each distinct request of the built consumers, and `ΔJ`'s source on the
/// shared `L⁻`.
pub(crate) struct ChainQuery {
    chain: ColumnChain<ChainColumnsCol>,
    /// `J⁺`'s sources, in the order of the first consumer in [`LINE_CONSUMERS`] that names each.
    line_sources: Vec<BuiltLineSource>,
    /// [`ChainJoin`] on the shared `L⁻`, which the chain's steps fill with `ΔJ`'s requests.
    lines_source: SourceId,
    /// [`CustomersAfter`] on the shared `C⁺`, driven by `ΔO`.
    customers_source: SourceId,
    /// [`OrdersBefore`] on the shared `O⁻`, driven by `ΔC`.
    orders_source: SourceId,
}

impl ChainQuery {
    /// Whether the chain runs for `views`: one of the chain's consumers is built.
    pub(crate) fn serves(views: ViewSet) -> bool {
        built_line_consumers(views).next().is_some()
    }

    /// The chain with a source on `J⁺` for each distinct request of the consumers in `views`, and
    /// its sources on `shared`'s `C⁺`, `O⁻` and `L⁻`.
    pub(crate) fn new(views: ViewSet, shared: &mut SharedReaders) -> Result<Self, String> {
        let mut chain = ColumnChain::new()?;
        let line_sources = built_line_sources(views)
            .into_iter()
            .map(|(source, sharing)| {
                Ok(BuiltLineSource {
                    #[cfg(test)]
                    source,
                    label: consumers(views, &sharing),
                    id: (source.add_source)(&mut chain)?,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            chain,
            line_sources,
            lines_source: shared.lines_before.add_source::<ChainJoin>()?,
            customers_source: shared.customers_after.add_source::<CustomersAfter>()?,
            orders_source: shared.orders_before.add_source::<OrdersBefore>()?,
        })
    }

    /// The chain's source on the shared `L⁻`: its requests are the nodes of `ΔJ`, which a view
    /// that follows the chain in the scan (V18) reads.
    pub(crate) fn lines_source(&self) -> SourceId {
        self.lines_source
    }

    /// The circuit's gate, from the sources this chain holds.
    #[cfg(test)]
    pub(crate) fn line_gate(&self) -> Option<LineGate> {
        or_of_predicates(self.line_sources.iter().map(|built| built.source))
    }

    /// Seals the chain's readers, so that the worker thread can share them.
    pub(crate) fn into_collected(self) -> Result<ChainReaders, String> {
        let readers = self.chain.into_collected()?;
        Ok(ChainReaders {
            joined: readers.joined,
            line_sources: self
                .line_sources
                .into_iter()
                .map(|built| (built.label, built.id))
                .collect(),
            lines_source: self.lines_source,
            customers_source: self.customers_source,
            orders_source: self.orders_source,
        })
    }
}

impl ColQuery for ChainQuery {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        self.chain.capture_readers()
    }

    /// `J⁺` has no stored rows; the chain's sources on the shared readers are routed with them.
    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        Vec::new()
    }

    fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String> {
        self.chain.enter_group(prefix)
    }

    /// The customer and order steps, which read whether `ΔO` is in the group from the chain's
    /// source on `C⁺` and request `ΔJ`'s orders in `L⁻` through its source there.
    fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        shared: &mut SharedReaders,
    ) -> Result<(), String> {
        let customers = shared.customers_after.source(self.customers_source);
        let lines = shared.lines_before.source_mut(self.lines_source);
        self.chain.steps(position, customers, lines)
    }
}

// ---- The chain's readers of one transaction, and its partner reads ----

/// The chain's readers of one transaction, sealed by [`ColViews::collect`].
pub(crate) struct ChainReaders {
    pub(crate) joined: SealedSharedReader<JoinedAfter>,
    /// `J⁺`'s sources with their labels (the views that share each), to read each source's
    /// requests apart.
    line_sources: Vec<(&'static str, SourceId)>,
    /// The chain's source on the shared `L⁻`.
    pub(crate) lines_source: SourceId,
    /// The chain's source on the shared `C⁺`.
    pub(crate) customers_source: SourceId,
    /// The chain's source on the shared `O⁻`.
    pub(crate) orders_source: SourceId,
}

impl ChainReaders {
    /// The orders that `J⁺` requested, over its sources (the union, sorted).
    #[cfg(test)]
    pub(crate) fn joined_requests(&self) -> Vec<Vec<u8>> {
        let mut union: Vec<Vec<u8>> = self
            .line_sources
            .iter()
            .flat_map(|(_, id)| self.joined.requests_of(*id).iter().map(<[u8]>::to_vec))
            .collect();
        union.sort();
        union.dedup();
        union
    }

    /// What each reader did, reported under the views that share the chain (`label`): the work of
    /// a shared reader is shared, so it is not split by view. The shared `C⁺`, `O⁻` and `L⁻` are
    /// reported with the shared readers; `J⁺` also reports what each of its sources did, before
    /// the union, under the views that share the source (`V3+V5`, `V10`).
    pub(crate) fn counts(&self, label: &'static str) -> Vec<NamedReaderCounts> {
        let joined_sources = self
            .line_sources
            .iter()
            .map(|(label, source)| (*label, self.joined.source_counts(*source)))
            .collect();
        vec![NamedReaderCounts::new(
            label,
            "J+",
            self.joined.counts(),
            joined_sources,
        )]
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
            |readers| &readers.customers_after,
            delta,
            |Tup1(customer)| (prefix_custkey(*customer), format!("customer {customer}")),
            "C⁺",
        )
    }

    /// `O⁻`: the orders before the transaction, driven by `ΔC`: every order of each customer of
    /// `ΔC`. The shared reader also keeps the orders of V13's sources, so the batch may hold more
    /// customers than `delta`'s.
    pub fn chain_orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<OrdersByCustkeyVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.orders_before,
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
            |readers| &readers.chain().joined,
            delta,
            order_request,
            "J⁺",
        )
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
                ChainColumnsCol::joined(
                    customer,
                    &Tup4(order.1, order.2, order.3, order.4.clone()),
                ),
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
    gate: Option<LineGate>,
) -> Stream<RootCircuit, OrdZSet<ChainRow>> {
    let before = state.clone();
    let passes = move |line: &LineRow| gate.as_ref().is_none_or(|gate| gate.passes(line));
    let passes_in_join = passes.clone();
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
                    .lines_before(delta)
                    .expect("chain L- reconstruction failed")
            },
            move |node, line, joined| {
                passes_in_join(line).then(|| (Tup3::new(*node, joined.clone(), line.clone()), ()))
            },
        )
        .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
