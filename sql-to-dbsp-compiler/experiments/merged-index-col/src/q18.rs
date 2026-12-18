//! Query-specific partner reads for Q18's view circuit, the sixth query of COL's one scan.
//!
//! Q18 lists the large-volume orders: the orders whose lines' quantities sum to more than 300,
//! with the customer and the order's columns. By the predicate rule of 2026-12-04 the `> 300`
//! filter has a substitution parameter and goes to the residual query, as does the top 100. The
//! maintained view is the TPC-H workbook's, one row per order:
//!
//! ```sql
//! CREATE MATERIALIZED VIEW V18 AS
//! SELECT c.c_custkey, c.c_name, o.o_orderkey, o.o_orderdate, o.o_totalprice,
//!        SUM(l.l_quantity) AS sum_quantity, SUM(l.l_quantity) AS order_quantity
//! FROM Customer AS c, Orders AS o, Lineitem AS l
//! WHERE c.c_custkey = o.o_custkey AND o.o_orderkey = l.l_orderkey
//! GROUP BY c.c_custkey, c.c_name, o.o_orderkey, o.o_orderdate, o.o_totalprice;
//! ```
//!
//! # The native plan and its reconstruction
//!
//! Calcite keeps two aggregates, one that Q18's `IN` subquery decorrelates into and one for the
//! `GROUP BY`, and joins in the order `L`, `O`, `C`, `Q`: native holds three line-sized traces
//! and two for each aggregate. The reconstructed plan computes one sum per order, as the
//! workbook's note says (the two sums are equal), so `V18 = J ⋈ Q`, where `J = C ⋈ O` is the
//! chain's join and `Q = γ_sum(L)` by order. The output projects the one sum twice.
//!
//! ```text
//! ΔQ   = aggregate(weigh(ΔL))                -- weigh gives each line (l_quantity, 1, 1)
//! ΔV18 = ΔQ ⋈ J⁺ + Q⁻ ⋈ ΔJ
//! ```
//!
//! The aggregate is the per-order aggregate that V4 also uses ([`crate::per_order`]), with a
//! decimal sum as its total. Its readers:
//!
//! | Reader | Replaces | Requested by | State | Built by |
//! | --- | --- | --- | --- | --- |
//! | `S⁺` ([`QuantitySumsAfter`]) | the aggregate's read of its input integral | the orders of `ΔL` | after | the hook |
//! | `Q⁻` ([`QuantitySumsBefore`]) | the upsert's and the join's reads of `Q` | the orders of `ΔL` and the nodes of `ΔJ` | before | the hook |
//! | `J⁺` (the chain's, shared) | the join's read of `J` | every line of `ΔL`, through the chain's every-line source | after | the chain's hook |
//!
//! `S⁺` has one key-only row per requested order, weighed by `(sum, count, count)` after the
//! transaction, which is native's own weight for a linear sum. `Q⁻` has one row `((c,o), sum)`
//! if the order had a line before it. V18 adds no source to `J⁺`: it names the chain's every-line
//! source in [`crate::q3`]'s list of consumers, as V5 does, and the chain's columns carry
//! `c_name` and `o_totalprice`.
//!
//! # The hook
//!
//! [`Q18Query`] runs after the chain's query at each position. At an order it opens the order if
//! `S⁺` requests it or if the chain put the order in `ΔJ` (the chain asks `L⁻` for exactly the
//! orders of `ΔJ`, and [`Q18Query::steps`] reads that decision from the chain's source), and
//! requests it for `Q⁻`. At each line it adds `l_quantity` to the order's sum before and after.
//! When the order ends, it pushes `S⁺`'s row with the after total and `Q⁻`'s row with the before
//! sum, in the way of V4's hook ([`crate::per_order::OrderAccumulator`]).

use dbsp::{
    circuit::RootCircuit,
    mono::UpsertedKeys,
    trace::merged_index::{DeltaReader, Position, SealedReader, SourceId, StoredReader},
    typed_batch::SpineSnapshot,
    utils::{Tup3, Tup7},
    DBData, OrdZSet, Stream,
};
use feldera_sqllib::{cast_to_SqlDecimal_SqlDecimal, Date, SqlDecimal, SqlString};

use super::{
    col_deltas::LineRow,
    col_scan::{LinesByNodeVector, OrderNode, SharedReaders},
    col_transaction::ColQuery,
    col_views::{ColViews, NamedReaderCounts},
    per_order::{
        aggregate_then_join, OrderAccumulator, OrderOutputBefore, OrderOutputs, OrderTotalAfter,
        OrderTotals, PerOrderAggregate, PerOrderReaders,
    },
    q3::{ChainJoined, JoinedByCustkeyOrderkeyVector},
    CustomerOrdersLineitemDefinition as Definition, LineitemByCustkeyOrderkeyLinenumberPayload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// A quantity as the sum that native's `SUM(l_quantity)` accumulates: `DECIMAL(38, 2)`.
pub type Quantity = SqlDecimal<15, 2>;
pub type QuantitySum = SqlDecimal<38, 2>;

/// What one order's lines total: `(sum, count, count)`, native's weight for a linear sum (the
/// first count is the aggregate's own, and the second is the count of the output function's `IF`).
pub type QuantityTotal = Tup3<QuantitySum, i64, i64>;

/// The aggregate's input integral, as native keeps it: key-only records weighed by the total.
pub type QuantityTotals = OrderTotals<Q18Aggregate>;

/// The orders that had a line before, with their sum, as `Q⁻` holds them.
pub type QuantitySums = OrderOutputs<Q18Aggregate>;

/// A row of `V18`: `(c_custkey, c_name, o_orderkey, o_orderdate, o_totalprice, sum_quantity,
/// order_quantity)`.
pub type V18Row = Tup7<i64, SqlString, i64, Date, SqlDecimal<15, 2>, QuantitySum, QuantitySum>;

/// Widens a quantity to the sum's type. Every quantity of 15 digits fits 38, so it cannot fail.
pub fn widen_quantity(quantity: Quantity) -> QuantitySum {
    cast_to_SqlDecimal_SqlDecimal::<38, 2, 15, 2>(quantity)
        .expect("a DECIMAL(15, 2) value fits a DECIMAL(38, 2)")
}

/// What one line weighs: `(l_quantity, 1, 1)`.
pub fn weigh_quantity(quantity: &Quantity) -> QuantityTotal {
    Tup3::new(widen_quantity(*quantity), 1, 1)
}

/// Q18's per-order aggregate: the sum of the quantities of an order's lines.
pub struct Q18Aggregate;

impl PerOrderAggregate for Q18Aggregate {
    type Total = QuantityTotal;
    type Output = QuantitySum;
    const TOTALS: &'static str = "Q18 S⁺";
    const OUTPUTS: &'static str = "Q18 Q⁻";

    /// Every line takes part.
    fn takes_part(_line: &LineRow) -> bool {
        true
    }

    fn contribution(line: &LineitemByCustkeyOrderkeyLinenumberPayload) -> QuantityTotal {
        weigh_quantity(&line.l_quantity)
    }

    fn count(total: &QuantityTotal) -> i64 {
        total.1
    }

    fn output(total: &QuantityTotal) -> QuantitySum {
        total.0
    }
}

/// `S⁺`: the quantity sums after the transaction, driven by the lines of `ΔL`.
pub type QuantitySumsAfter = OrderTotalAfter<Q18Aggregate>;

/// `Q⁻`: the sums before the transaction. The upsert reads it at the aggregate's groups and the
/// join at the keys of `ΔJ`; one reader for both.
pub type QuantitySumsBefore = OrderOutputBefore<Q18Aggregate>;

// ---- Q18 as one query of COL's scan ----

/// Q18 as a query of COL's scan: the hook of its per-order aggregate. It must run after the
/// chain's query, whose decision about `ΔJ` it reads.
pub(crate) struct Q18Query {
    orders: OrderAccumulator<Q18Aggregate>,
    /// The chain's source on the shared `L⁻`: its requests are the nodes of `ΔJ`.
    delta_joined: SourceId,
}

impl Q18Query {
    /// `delta_joined` is the chain's source on `L⁻` ([`crate::q3::ChainQuery::lines_source`]).
    pub(crate) fn new(delta_joined: SourceId) -> Result<Self, String> {
        Ok(Self {
            orders: OrderAccumulator::new()?,
            delta_joined,
        })
    }

    /// Seals the readers.
    pub(crate) fn into_collected(self) -> Result<Q18Readers, String> {
        let (sums_after, sums_before) = self.orders.into_sealed()?;
        Ok(Q18Readers {
            sums_after,
            sums_before,
        })
    }
}

impl ColQuery for Q18Query {
    /// `S⁺` notes requests in the capture of `Dlt`; `Q⁻`'s requests come from the hook.
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        self.orders.capture_readers()
    }

    /// Both readers' rows are built by the hook, so the routing has none to fill.
    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        self.orders.stored_readers()
    }

    fn enter_group(&mut self, _prefix: &[u8]) -> Result<(), String> {
        self.orders.enter_group()
    }

    /// The hook's step at a position, after the chain's: at an order, the chain has decided
    /// whether it is a node of `ΔJ`, which asks `L⁻` for it.
    fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        shared: &mut SharedReaders,
    ) -> Result<(), String> {
        let stream = *position
            .key()
            .and_then(|key| key.last())
            .ok_or("a routed position has a key")?;
        match stream {
            INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY => {
                let delta_joined = shared.lines_before.source_mut(self.delta_joined).requests();
                self.orders
                    .order_position(position, |prefix| delta_joined.contains(prefix))
            }
            INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER => self.orders.line_position(position),
            _ => Ok(()),
        }
    }

    fn finish(&mut self) -> Result<(), String> {
        self.orders.finish()
    }
}

/// Q18's readers of one transaction, sealed.
pub(crate) struct Q18Readers {
    pub(crate) sums_after: SealedReader<QuantitySumsAfter>,
    pub(crate) sums_before: SealedReader<QuantitySumsBefore>,
}

impl Q18Readers {
    /// What each reader did, for the view `V18`.
    pub(crate) fn counts(&self) -> Vec<NamedReaderCounts> {
        vec![
            NamedReaderCounts::single("V18", "S+", self.sums_after.counts()),
            NamedReaderCounts::single("V18", "Q-", self.sums_before.counts()),
        ]
    }
}

// ---- The state's partner reads and the view ----

/// Where Q18's two sealed readers sit in a collected transaction.
const Q18_READERS: PerOrderReaders<Q18Aggregate> = PerOrderReaders {
    totals: |readers| &readers.q18().sums_after,
    outputs: |readers| &readers.q18().sums_before,
};

impl ColViews {
    /// Q18's `S⁺`: the quantity sums after the transaction at the orders of the aggregate's
    /// delta, which are the orders of `ΔL`.
    pub fn q18_sums_after(
        &self,
        delta: &SpineSnapshot<QuantityTotals>,
    ) -> Result<SpineSnapshot<QuantityTotals>, String> {
        self.order_totals_after(Q18_READERS, delta)
    }

    /// Q18's `Q⁻` for the aggregate's upsert: the sums before the transaction, at the keys of the
    /// upserts.
    pub fn q18_sums_before_at_groups(
        &self,
        keys: &UpsertedKeys<'_, OrderNode>,
    ) -> Result<SpineSnapshot<QuantitySums>, String> {
        self.order_outputs_before_at_groups(Q18_READERS, keys)
    }

    /// Q18's `Q⁻` for the join: the same reader at the nodes of `ΔJ`.
    pub fn q18_sums_before(
        &self,
        delta: &SpineSnapshot<JoinedByCustkeyOrderkeyVector>,
    ) -> Result<SpineSnapshot<QuantitySums>, String> {
        self.order_outputs_before(Q18_READERS, delta)
    }
}

/// `V18`: one row per order, maintained as `ΔV18 = ΔQ ⋈ J⁺ + Q⁻ ⋈ ΔJ` ([`aggregate_then_join`]).
/// `lines` is the chain's `ΔL` and `joined` its `ΔJ` (the join of `ΔO` and `ΔC` that every chain
/// consumer shares). The sum is computed once and the row projects it twice, as native's two
/// equal sums. `row` builds the row of `V18` from an order's node, its `J` row, and the sum.
pub fn view_v18<F, OV>(
    lines: &Stream<RootCircuit, LinesByNodeVector>,
    joined: &Stream<RootCircuit, JoinedByCustkeyOrderkeyVector>,
    state: ColViews,
    row: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&OrderNode, &ChainJoined, &QuantitySum) -> OV + Clone + 'static,
{
    // Every line contributes its quantity, one row per line, keyed by order.
    let quantities = lines.map_index(|(node, line)| (*node, line.9));
    aggregate_then_join::<Q18Aggregate, _, _, _, _, _, _>(
        &quantities,
        weigh_quantity,
        joined,
        state,
        Q18_READERS,
        |state, delta| state.chain_joined_orders_after(delta),
        move |node, sum, joined| Some((row(node, joined, sum), ())),
    )
    .map(|(row, _)| row.clone())
}

#[cfg(test)]
mod tests;
