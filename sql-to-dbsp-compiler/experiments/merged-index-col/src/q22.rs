//! Query-specific partner reads for Q22's view circuit, the ninth view of COL's one scan.
//!
//! Q22 counts, per country code of `c_phone`, the customers with an above-average balance that
//! have never ordered. The country-code filter and the average balance (a scalar aggregate with
//! substitution parameters) go to the residual query; the maintained view is the TPC-H
//! workbook's antijoin `C ▷ O`:
//!
//! ```sql
//! CREATE MATERIALIZED VIEW V22 AS
//! SELECT c_custkey, c_phone, c_acctbal
//! FROM Customer
//! WHERE NOT EXISTS (SELECT * FROM Orders WHERE o_custkey = c_custkey);
//! ```
//!
//! # The native plan and its reconstruction
//!
//! Calcite decorrelates the `NOT EXISTS` into an aggregate over `Orders` by `o_custkey` (a `MIN`
//! of the constant `true`), left-joined from `Customer`, and keeps the customers the join pads
//! with `NULL`. The reconstructed circuit follows the same structure (decided 2026-12-21: an
//! aggregate, then a left join, not the workbook's `C ▷ O`), with a linear count in place of
//! `MIN` (decided 2026-12-21, for reuse of the per-node aggregate; the reads are the same, since
//! every input value is the constant `true`):
//!
//! ```text
//! ΔD   = aggregate(weigh(ΔO → (c, 1)))          -- D: the customers with an order, Some(true)
//! ΔV22 = σ_{D is NULL}(ΔC ⟕ D⁻ + C⁺ ⟕ ΔD)       -- the left join's other expansion
//! ```
//!
//! The aggregate is the per-node aggregate of V4 and V18 at the customer level
//! ([`crate::per_node`]). The left join is DBSP's, with its state supplied
//! (`left_join_flatmap_with_snapshot_readers`): it reads `D` only before the transaction and `C`
//! only after it, so three readers serve the four reads:
//!
//! | Reader | Replaces | Requested by | State | Built by |
//! | --- | --- | --- | --- | --- |
//! | `N⁺` ([`OrderCountsAfter`]) | the aggregate's read of its input integral | the customers of `ΔO` | after | the hook |
//! | `D⁻` ([`OrderingCustomersBefore`]) | the upsert's, the saturation's and the join's reads of `D` | the customers of `ΔO` and of `ΔC` | before | the hook |
//! | `C⁺` (shared, [`crate::col_scan`]) | the join's read of `C` | the customers of `ΔO`, a superset of `ΔD`'s keys | after | routing |
//!
//! `N⁺` has one key-only row per requested customer, weighed by its order count after the
//! transaction. `D⁻` has one row `(c, Some(true))` if the customer had an order before it. `C⁺` is
//! the chain's read of the customers after the transaction, so V22 adds a source to that shared
//! reader ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md)); its columns
//! already hold `c_phone` and `c_acctbal`.
//!
//! # The hook
//!
//! [`Q22Query`] is Q4's hook one level up ([`crate::per_node::NodeAccumulator`]): at a customer it
//! closes the previous customer and opens this one if `N⁺` requests it or `ΔC` has a row there,
//! and requests it for `D⁻`. At each order of an open customer it counts the orders before
//! (`Old`) and after (`Old` plus `Dlt`) from the weights alone, decoding no payload. Lines are
//! stepped past by key. A customer closes at the next customer, at the next group, or in
//! [`ColQuery::finish`].

use dbsp::{
    circuit::RootCircuit,
    mono::UpsertedKeys,
    trace::merged_index::{DeltaReader, Position, SealedReader, SourceId, StoredReader},
    typed_batch::SpineSnapshot,
    DBData, OrdIndexedZSet, OrdZSet, Stream, ZWeight,
};

use super::{
    col_deltas::CustomerColumns,
    col_scan::SharedReaders,
    col_transaction::ColQuery,
    col_views::{ColViews, NamedReaderCounts},
    per_node::{
        aggregate, CustomerLevel, CustomerNode, NodeAccumulator, NodeOutputBefore, NodeOutputs,
        NodeTotalAfter, NodeTotals, PerNodeAggregate, PerNodeReaders,
    },
    q3::{ChainOrderRow, CustomerByCustkeyVector, CustomersAfter, OrdersByCustkeyVector},
    CustomerOrdersLineitemDefinition as Definition, INDEX_ID_CUSTOMER_BY_CUSTKEY,
    INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// The value of a customer's row of `D`: `Some(true)`, native's `MIN` over the constant `true`.
/// A customer without an order has no row; the left join reads it as `None`.
pub type Ordering = Option<bool>;

/// The aggregate's input integral, as native keeps it: key-only records weighed by the count.
pub type OrderCounts = NodeTotals<Q22Aggregate>;

/// The customers that had an order, as `D⁻` holds them: `(c, Some(true))`.
pub type OrderingCustomers = NodeOutputs<Q22Aggregate>;

/// Q22's per-customer aggregate: a count of the customer's orders, whose output is
/// `Some(true)`.
pub struct Q22Aggregate;

impl PerNodeAggregate for Q22Aggregate {
    type Level = CustomerLevel;
    type Total = ZWeight;
    type Output = Ordering;
    const TOTALS: &'static str = "Q22 N⁺";
    const OUTPUTS: &'static str = "Q22 D⁻";

    /// An order counts once.
    fn contribution(_order: &ChainOrderRow) -> ZWeight {
        1
    }

    /// Every order counts once, so the hook counts them by weight.
    fn constant_contribution() -> Option<ZWeight> {
        Some(1)
    }

    fn count(total: &ZWeight) -> i64 {
        *total
    }

    fn output(_total: &ZWeight) -> Ordering {
        Some(true)
    }
}

/// `N⁺`: each customer's order count after the transaction, driven by `ΔO`. It holds no stored
/// partner: the hook builds its rows when a customer ends.
pub type OrderCountsAfter = NodeTotalAfter<Q22Aggregate>;

/// `D⁻`: the customers that had an order before the transaction. Its requests are the
/// customers of `ΔO` (the aggregate's groups, and the keys of `ΔD`) and of `ΔC` (the join's
/// driving delta), which the hook finds in key order during the scan.
pub type OrderingCustomersBefore = NodeOutputBefore<Q22Aggregate>;

// ---- Q22 as one query of COL's scan ----

/// Q22 as a query of COL's scan: its per-customer aggregate's hook, and its source on the shared
/// `C⁺`, registered when it is built.
pub(crate) struct Q22Query {
    customers: NodeAccumulator<Q22Aggregate>,
    /// [`CustomersAfter`] on the shared `C⁺`, driven by `ΔO`.
    customers_source: SourceId,
}

impl Q22Query {
    /// Registers V22's source on `shared`'s `C⁺`.
    pub(crate) fn new(shared: &mut SharedReaders) -> Result<Self, String> {
        Ok(Self {
            customers: NodeAccumulator::new()?,
            customers_source: shared.customers_after.add_source::<CustomersAfter>()?,
        })
    }

    /// Seals the readers.
    pub(crate) fn into_collected(self) -> Result<Q22Readers, String> {
        let (counts, ordering) = self.customers.into_sealed()?;
        Ok(Q22Readers {
            counts,
            ordering,
            customers_source: self.customers_source,
        })
    }
}

impl ColQuery for Q22Query {
    /// `N⁺` notes requests in the capture of `Dlt`; `D⁻`'s requests come from the hook.
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        self.customers.capture_readers()
    }

    /// Both readers' rows are built by the hook, so the routing has none to fill.
    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        self.customers.stored_readers()
    }

    /// A new group ends the last customer of the previous one.
    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        self.customers.enter_group()
    }

    /// The hook's step at a position, before the routing. A customer closes the one before it
    /// and opens if `N⁺` requests it or `ΔC` has a row there; an order of an open customer is
    /// counted; a line needs no step. The shared readers are untouched: V22's source on `C⁺` is
    /// driven by `ΔO` and fills in the capture.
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
            INDEX_ID_CUSTOMER_BY_CUSTKEY => {
                let delta_here = !position.dlt().is_empty();
                self.customers.node_position(position, |_| delta_here)
            }
            INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY => self.customers.child_position(position),
            _ => Ok(()),
        }
    }

    /// The last customer of the scan ends here.
    fn finish(&mut self) -> Result<(), String> {
        self.customers.finish()
    }
}

/// Q22's readers of one transaction, sealed.
pub(crate) struct Q22Readers {
    pub(crate) counts: SealedReader<OrderCountsAfter>,
    pub(crate) ordering: SealedReader<OrderingCustomersBefore>,
    /// V22's source on the shared `C⁺`, to read its requests apart.
    pub(crate) customers_source: SourceId,
}

impl Q22Readers {
    /// What each reader did, for the view `V22`.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::single("V22", "N+", self.counts.counts()),
            NamedReaderCounts::single("V22", "D-", self.ordering.counts()),
        ]
    }
}

// ---- The state's partner reads and the view ----

/// Where Q22's two sealed readers sit in a collected transaction.
const Q22_READERS: PerNodeReaders<Q22Aggregate> = PerNodeReaders {
    totals: |readers| &readers.q22().counts,
    outputs: |readers| &readers.q22().ordering,
};

impl ColViews {
    /// Q22's `N⁺`: the order counts after the transaction at the customers of the aggregate's
    /// delta, which are the customers of `ΔO`.
    pub fn q22_order_counts_after(
        &self,
        delta: &SpineSnapshot<OrderCounts>,
    ) -> Result<SpineSnapshot<OrderCounts>, String> {
        self.node_totals_after(Q22_READERS, delta)
    }

    /// Q22's `D⁻` for the aggregate's upsert: the customers that had an order before the
    /// transaction, at the keys of the upserts.
    pub fn q22_ordering_customers_before_at_groups(
        &self,
        keys: &UpsertedKeys<'_, CustomerNode>,
    ) -> Result<SpineSnapshot<OrderingCustomers>, String> {
        self.node_outputs_before_at_groups(Q22_READERS, keys)
    }

    /// Q22's `D⁻` for the left join: the same reader at the keys of a delta, `ΔC` for the
    /// saturating term and `ΔD` for the saturation.
    pub fn q22_ordering_customers_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<CustomerNode, V>>,
    ) -> Result<SpineSnapshot<OrderingCustomers>, String> {
        self.node_outputs_before(Q22_READERS, delta)
    }
}

/// `V22`: the customers with no order, maintained as the native plan's structure does: `ΔD` is
/// the aggregate's change (the customers that gain their first order or lose their last), and
/// `ΔV22` the left join `C ⟕ D` read as `ΔC ⟕ D⁻ + C⁺ ⟕ ΔD`, kept where `D` is `NULL`. The
/// aggregate's integrals, `D⁻` and `C⁺` are read from the collected readers.
///
/// `orders` is `ΔO` keyed by customer and `customers` is `ΔC`, the chain's driving deltas. `row`
/// builds the row of `V22` from a customer's key and columns.
pub fn view_v22<F, OV>(
    customers: &Stream<RootCircuit, CustomerByCustkeyVector>,
    orders: &Stream<RootCircuit, OrdersByCustkeyVector>,
    state: ColViews,
    row: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&CustomerNode, &CustomerColumns) -> OV + Clone + 'static,
{
    let (at_customers, at_ordering, customers_after) =
        (state.clone(), state.clone(), state.clone());
    let ordering = aggregate::<Q22Aggregate>(orders, state, Q22_READERS);
    customers.left_join_flatmap_with_snapshot_readers(
        &ordering,
        move |delta| {
            at_customers
                .q22_ordering_customers_before(delta)
                .unwrap_or_else(|error| {
                    panic!("Q22 D⁻ reconstruction failed for the join: {error}")
                })
        },
        move |delta| {
            at_ordering
                .q22_ordering_customers_before(delta)
                .unwrap_or_else(|error| {
                    panic!("Q22 D⁻ reconstruction failed for the saturation: {error}")
                })
        },
        move |delta| {
            customers_after
                .chain_customers_after(delta)
                .unwrap_or_else(|error| panic!("C⁺ reconstruction failed for V22: {error}"))
        },
        move |customer, columns, ordering: &Option<bool>| {
            ordering.is_none().then(|| row(customer, columns))
        },
    )
}

#[cfg(test)]
mod tests;
