//! Query-specific partner reads for Q13's view circuit, the tenth view of COL's one scan.
//!
//! Q13 counts, per number of orders, the customers whose orders pass a comment filter. The filter
//! (`o_comment NOT LIKE '%special%requests%'`, with substitution parameters) goes to the residual
//! count, because a filter above the join would drop customers; the maintained view is the TPC-H
//! workbook's left join:
//!
//! ```sql
//! CREATE MATERIALIZED VIEW V13 AS
//! SELECT c_custkey, o_orderkey, o_comment
//! FROM Customer LEFT JOIN Orders ON c_custkey = o_custkey;
//! ```
//!
//! # The native plan and its reconstruction
//!
//! Calcite plans one `left_join_balanced` of `Customer` (by `c_custkey`) with `Orders` (by
//! `o_custkey`, valued `Some((o_orderkey, o_comment))`), and no aggregate. Native reads the join's
//! expansion `ΔC ⋈ O⁺ + C⁻ ⋈ ΔO`, with `ΔO` saturated against `O⁺`. The reconstructed circuit
//! reads the other expansion (decided 2026-12-22), the one V22 reads:
//!
//! ```text
//! ΔV13 = ΔC ⟕ O⁻ + C⁺ ⟕ sat(ΔO, O⁻)
//! ```
//!
//! The two are equal because `C⁺ = C⁻ + ΔC`. DBSP's left join runs it with its state supplied
//! (`left_join_flatmap_with_snapshot_readers`), and V13 owns no reader: the three reads are the
//! chain's two, each shared with a source of V13's ([`crate::col_scan`]).
//!
//! | Read | Shared reader | V13's source | Requested at |
//! | --- | --- | --- | --- |
//! | `O⁻`, first term | `O⁻` ([`OrdersBefore`](crate::q3::OrdersBefore), before) | [`CustomerDriving`] | the customers of `ΔC` |
//! | `O⁻`, saturation | the same | [`OrderDriving`] | the customers of `ΔO` |
//! | `C⁺`, second term | `C⁺` ([`CustomersAfter`](crate::q3::CustomersAfter), after) | [`OrderDriving`] | the customers of `ΔO` |
//!
//! The chain already requests `O⁻` at the customers of `ΔC` and `C⁺` at those of `ΔO`, so V13's
//! first and third sources add no key to the union; its source on `O⁻` driven by `ΔO` does. The
//! saturation compares values, so `O⁻` must return the customer's full rows, which is what the
//! shared reader keeps. The chain's `ΔO` rows gained `o_comment` for V13 (the union rule of
//! [`crate::col_deltas`]).
//!
//! DBSP's right input is valued `Option<row>`, where `None` is the padding. The shared `O⁻` keeps
//! plain rows for the chain's join, so V13 reads it wrapped in `Some` ([`OrdersPresent`]), built
//! once per transaction from the sealed partner batch.
//!
//! V13 has no hook: every group it touches is a group `Dlt` touches, and its sources add requests
//! only at positions the scan already visits, so [`Q13Query`] takes no step.

use std::sync::OnceLock;

use dbsp::{
    circuit::RootCircuit,
    trace::{
        merged_index::{DeltaReader, Position, SourceId, StoredReader},
        WithSnapshot,
    },
    typed_batch::{IndexedZSetReader, SpineSnapshot, TypedBatch},
    utils::{Tup1, Tup2},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};

use super::{
    col_deltas::{CustomerColumns, CustomersDriving, OrdersDriving},
    col_scan::SharedReaders,
    col_transaction::ColQuery,
    col_views::ColViews,
    q3::{ChainOrderRow, CustomerByCustkeyVector, OrdersByCustkeyVector},
    CustomerOrdersLineitemDefinition as Definition,
};

/// V13's source on `O⁻` driven by `ΔC`: the customers whose orders the first term reads.
pub type CustomerDriving = CustomersDriving;

/// V13's source on `O⁻` and on `C⁺` driven by `ΔO`: the customers whose orders the saturation
/// reads, and whose rows the second term reads.
pub type OrderDriving = OrdersDriving;

/// `O⁻` as DBSP's left join reads its right side: each order wrapped in `Some`, a customer
/// without orders having no row.
pub type OrdersPresent = OrdIndexedZSet<Tup1<i64>, Option<ChainOrderRow>>;

/// Where V13's three sources sit on the shared readers, to read its requests apart from the
/// chain's and V22's, plus `O⁻` as V13 reads it.
pub(crate) struct Q13Readers {
    /// [`CustomerDriving`] on the shared `O⁻`.
    pub(crate) orders_by_customers: SourceId,
    /// [`OrderDriving`] on the shared `O⁻`.
    pub(crate) orders_by_orders: SourceId,
    /// [`OrderDriving`] on the shared `C⁺`.
    pub(crate) customers: SourceId,
    /// The shared `O⁻`'s partner batch with each row in `Some`, built at the first read.
    present: OnceLock<SpineSnapshot<OrdersPresent>>,
}

/// Q13 as a query of COL's scan: three sources on the shared readers, and no reader or hook of
/// its own.
pub(crate) struct Q13Query {
    sources: Q13Sources,
}

/// The sources' ids, before the readers are sealed.
#[derive(Clone, Copy)]
struct Q13Sources {
    orders_by_customers: SourceId,
    orders_by_orders: SourceId,
    customers: SourceId,
}

impl Q13Query {
    /// Registers V13's sources on `shared`.
    pub(crate) fn new(shared: &mut SharedReaders) -> Result<Self, String> {
        Ok(Self {
            sources: Q13Sources {
                orders_by_customers: shared.orders_before.add_source::<CustomerDriving>()?,
                orders_by_orders: shared.orders_before.add_source::<OrderDriving>()?,
                customers: shared.customers_after.add_source::<OrderDriving>()?,
            },
        })
    }

    pub(crate) fn into_collected(self) -> Q13Readers {
        Q13Readers {
            orders_by_customers: self.sources.orders_by_customers,
            orders_by_orders: self.sources.orders_by_orders,
            customers: self.sources.customers,
            present: OnceLock::new(),
        }
    }
}

impl ColQuery for Q13Query {
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        Vec::new()
    }

    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        Vec::new()
    }

    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        Ok(())
    }

    fn steps(
        &mut self,
        _position: &mut Position<'_, '_, Definition>,
        _shared: &mut SharedReaders,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// The rows of `before`, each valued `Some(row)`.
fn present(before: &SpineSnapshot<OrdersByCustkeyVector>) -> SpineSnapshot<OrdersPresent> {
    let rows = IndexedZSetReader::iter(before)
        .map(|(customer, order, weight)| Tup2(Tup2(customer, Some(order)), weight))
        .collect();
    let batch = OrdersPresent::from_tuples((), rows);
    TypedBatch::new(batch.into_inner().into_ro_snapshot())
}

impl ColViews {
    /// `O⁻` as V13's left join reads it: the orders before the transaction, each in `Some`, at
    /// least at the customers of `delta`. The first term reads it at `ΔC`'s customers and the
    /// saturation at `ΔO`'s. The shared reader's batch also holds the chain's rows, a superset
    /// of the requests.
    pub fn q13_orders_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<Tup1<i64>, V>>,
    ) -> Result<SpineSnapshot<OrdersPresent>, String> {
        let before = self.chain_orders_before(delta)?;
        let published = self.views()?;
        let readers = published.collected()?.q13();
        Ok(readers.present.get_or_init(|| present(&before)).clone())
    }
}

/// `V13`: the customers with their orders, `NULL`-padded for a customer with none, maintained
/// as the native plan's structure does and read as `ΔC ⟕ O⁻ + C⁺ ⟕ sat(ΔO, O⁻)`. `O⁻` and `C⁺`
/// are read from the collected shared readers.
///
/// `orders` is `ΔO` keyed by customer and `customers` is `ΔC`, the chain's driving deltas. `row`
/// builds the row of `V13` from a customer's key and the order that joins it, `None` for the
/// padded row.
pub fn view_v13<F, OV>(
    customers: &Stream<RootCircuit, CustomerByCustkeyVector>,
    orders: &Stream<RootCircuit, OrdersByCustkeyVector>,
    state: ColViews,
    row: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&Tup1<i64>, Option<&ChainOrderRow>) -> OV + Clone + 'static,
{
    let (at_customers, at_orders, customers_after) = (state.clone(), state.clone(), state);
    let orders_present = orders.map_index(|(customer, order)| (*customer, Some(order.clone())));
    customers.left_join_flatmap_with_snapshot_readers(
        &orders_present,
        move |delta| {
            at_customers
                .q13_orders_before(delta)
                .unwrap_or_else(|error| panic!("O⁻ reconstruction failed for V13's join: {error}"))
        },
        move |delta| {
            at_orders.q13_orders_before(delta).unwrap_or_else(|error| {
                panic!("O⁻ reconstruction failed for V13's saturation: {error}")
            })
        },
        move |delta| {
            customers_after
                .chain_customers_after(delta)
                .unwrap_or_else(|error| panic!("C⁺ reconstruction failed for V13: {error}"))
        },
        move |customer, _columns: &CustomerColumns, order: &Option<ChainOrderRow>| {
            Some(row(customer, order.as_ref()))
        },
    )
}

#[cfg(test)]
mod tests;
