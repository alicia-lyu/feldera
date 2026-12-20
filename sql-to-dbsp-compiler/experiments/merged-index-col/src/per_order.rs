//! A per-order aggregate over the lines of COL's index, shared by the views that need one.
//!
//! Q4's `EXISTS` (a count of late lines per order) and Q18's `SUM(l_quantity)` per order are the
//! same operator: DBSP's `weigh`, then incremental `aggregate`, then `Upsert`, whose input and
//! output integrals the index supplies (decided 2026-12-08 for Q4, extended 2026-12-18 to a sum).
//! Q21 and Q22 will reuse it. What differs between the views is small, and a [`PerOrderAggregate`]
//! supplies it. It is a definition only, implemented by field-less types that are never
//! instantiated: the one statement (decided 2026-12-19) of the aggregate's σ and weight, which the
//! circuit, the readers, and the hook all use, so each is written once. The data is held
//! elsewhere: by the hook (the open order's totals), the readers, and DBSP's operators. A
//! definition supplies:
//!
//! - the line filter ([`PerOrderAggregate::takes_part`]) and what a line that takes part
//!   contributes ([`PerOrderAggregate::contribution`]), both over the circuit's row, [`LineRow`];
//! - the accumulated total, which is the weight of the aggregate's input integral (Q4: a count;
//!   Q18: `(sum, count, count)`), and the value of the output row computed from it.
//!
//! This module holds everything else:
//!
//! - **Two reader definitions.** [`OrderTotalAfter`] is the aggregate's input integral after the
//!   transaction (Q4's `N⁺`, Q18's `S⁺`), a key-only batch of class [`AggregateInput`].
//!   [`OrderOutputBefore`] is its output before (Q4's `D⁻`, Q18's `Q⁻`), which the upsert and the
//!   join following the aggregate both read. [`OrderLines`] is the request side of the first,
//!   which a view also registers on a shared reader.
//! - **The hook** ([`OrderAccumulator`]). The chain's hook acts at a parent, before its children,
//!   but an order's total is known only after its last line. The accumulator therefore acts at
//!   both ends of an order: it opens the order at its position, adds each line's contribution
//!   before (`Old`) and after (`Old` plus `Dlt`) the transaction, and closes the order when the
//!   next order, the next group, or the end of the scan arrives.
//! - **The circuit** ([`aggregate_then_join`]): the aggregate over the lines of `ΔL` that take
//!   part, then its join with a delta whose partner is read from the index.
//! - **The partner reads** of the two readers ([`ColViews::order_totals_after`] and the two
//!   output reads).

use std::marker::PhantomData;

use dbsp::{
    algebra::{AddAssignByRef, HasZero, MulByRef},
    circuit::RootCircuit,
    dynamic::{DynWeight, Erase},
    mono::UpsertedKeys,
    trace::merged_index::{
        AggregateInput, DeltaReader, DrivingDelta, JoinPartner, MergedIndexDefinition,
        PartnerState, Position, Reader, ReaderDefinition, RequestSource, SealedReader,
        StoredReader,
    },
    typed_batch::SpineSnapshot,
    utils::Tup2,
    DBData, DBWeight, OrdIndexedZSet, OrdWSet, Stream, ZWeight,
};

use super::{
    col_deltas::{unfold_line_row, LineRow},
    col_scan::{CollectedReaders, LinesByNodeVector, OrderNode},
    col_views::{order_request, ColViews},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// What distinguishes one view's per-order aggregate from another's.
pub trait PerOrderAggregate: 'static {
    /// An order's accumulated total: the weight of the aggregate's input integral.
    type Total: DBWeight + Erase<DynWeight> + MulByRef<ZWeight, Output = Self::Total>;
    /// The value of an order's output row, computed from its total.
    type Output: DBData;

    /// The name of the input reader in errors (`"Q4 N⁺"`).
    const TOTALS: &'static str;
    /// The name of the output reader in errors (`"Q4 D⁻"`).
    const OUTPUTS: &'static str;

    /// Whether the aggregate drops some lines (Q4's `EXISTS` is over the late ones). If it does
    /// not, its readers run no request filter and the circuit applies no σ.
    const FILTERS_LINES: bool = false;

    /// Whether a line can change an order's total, so that its order is requested, the line is
    /// weighed in the circuit, and the hook adds it. Only consulted if
    /// [`FILTERS_LINES`](Self::FILTERS_LINES); every line takes part otherwise.
    fn takes_part(_line: &LineRow) -> bool {
        true
    }

    /// What one line that takes part adds to its order's total, for a weight of one.
    fn contribution(line: &LineRow) -> Self::Total;

    /// The number of lines in a total. An order has an input row if it is not zero, and an
    /// output row before the transaction if it is positive.
    fn count(total: &Self::Total) -> i64;

    /// The value of the order's output row.
    fn output(total: &Self::Total) -> Self::Output;
}

/// The batch that the aggregate's input integral reads: native's key-only batch, weighed by the
/// total.
pub type OrderTotals<A> = OrdWSet<OrderNode, <A as PerOrderAggregate>::Total, DynWeight>;

/// The batch that the output integral is read as: one row `(node, output)` per order.
pub type OrderOutputs<A> = OrdIndexedZSet<OrderNode, <A as PerOrderAggregate>::Output>;

// ---- The reader definitions ----

/// The request side of the aggregate's input: the lines of `ΔL` that take part.
pub struct OrderLines<A>(PhantomData<fn() -> A>);

impl<A: PerOrderAggregate> RequestSource for OrderLines<A> {
    type Index = Definition;
    type DeltaKey = OrderNode;
    type DeltaVal = LineRow;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const FILTERS_REQUESTS: bool = A::FILTERS_LINES;

    fn requests_row(_node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        A::takes_part(line)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line_row(key, payload)
    }
}

/// The aggregate's input integral after the transaction, driven by the lines of `ΔL` that take
/// part. It holds no stored partner: the hook builds its rows when an order ends.
pub struct OrderTotalAfter<A>(PhantomData<fn() -> A>);

impl<A: PerOrderAggregate> ReaderDefinition for OrderTotalAfter<A> {
    type Index = Definition;
    type Key = OrderNode;
    type Val = ();
    type Class = AggregateInput<A::Total>;
    type DeltaKey = OrderNode;
    type DeltaVal = LineRow;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;
    const DRIVING_DELTA: DrivingDelta = <OrderLines<A> as RequestSource>::DRIVING_DELTA;
    const FILTERS_REQUESTS: bool = <OrderLines<A> as RequestSource>::FILTERS_REQUESTS;

    fn requests_row(node: &Self::DeltaKey, line: &Self::DeltaVal) -> bool {
        <OrderLines<A> as RequestSource>::requests_row(node, line)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        <OrderLines<A> as RequestSource>::unfold_delta(key, payload)
    }
}

/// The aggregate's output before the transaction: the orders that had a total, with their output
/// value. The upsert reads it at the aggregate's groups, and the join that follows reads it at the
/// keys of its other delta (one relation in one state, so one reader). Its requests are the
/// orders that the aggregate's groups and the join's delta mention, which the hook finds in key
/// order during the scan.
pub struct OrderOutputBefore<A>(PhantomData<fn() -> A>);

impl<A: PerOrderAggregate> ReaderDefinition for OrderOutputBefore<A> {
    type Index = Definition;
    type Key = OrderNode;
    type Val = A::Output;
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

// ---- The hook ----

/// The order whose lines the hook is accumulating.
struct OpenOrder<A: PerOrderAggregate> {
    node: OrderNode,
    /// The order's request prefix: the first `REQUEST_DEPTH` fields of its key and its lines'.
    prefix: Vec<u8>,
    /// Whether the input reader requests the order (the aggregate reads its total). An order
    /// that is open for another reason is open for the output reader alone.
    counted: bool,
    /// The total of the order's lines before the transaction (`Old`).
    before: A::Total,
    /// The same after it (`Old` plus `Dlt`).
    after: A::Total,
}

/// The hook of a per-order aggregate: its two readers, and the order it is accumulating.
pub(crate) struct OrderAccumulator<A: PerOrderAggregate> {
    totals: Reader<OrderTotalAfter<A>>,
    outputs: Reader<OrderOutputBefore<A>>,
    open: Option<OpenOrder<A>>,
}

impl<A: PerOrderAggregate> OrderAccumulator<A> {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            totals: Reader::new()?,
            outputs: Reader::new()?,
            open: None,
        })
    }

    /// The input reader notes its requests in the capture of `Dlt`; the output reader's requests
    /// come from the hook.
    pub(crate) fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        vec![&mut self.totals]
    }

    /// Both readers' rows are built by the hook, so the routing has none to fill.
    pub(crate) fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        Vec::new()
    }

    /// Seals the readers: the input reader, then the output reader.
    #[allow(clippy::type_complexity)]
    pub(crate) fn into_sealed(
        self,
    ) -> Result<
        (
            SealedReader<OrderTotalAfter<A>>,
            SealedReader<OrderOutputBefore<A>>,
        ),
        String,
    > {
        if self.open.is_some() {
            return Err("an order is still open: the scan did not finish the query".into());
        }
        Ok((self.totals.into_sealed()?, self.outputs.into_sealed()?))
    }

    /// Closes the open order, if any: pushes the input reader's row with the after total, and the
    /// output reader's row if the order had a line before. Orders end in ascending order, so the
    /// rows arrive ascending.
    pub(crate) fn close_order(&mut self) -> Result<(), String> {
        let Some(order) = self.open.take() else {
            return Ok(());
        };
        if order.counted && A::count(&order.after) != 0 {
            self.totals.push_ordered_row(order.node, (), order.after)?;
        }
        if A::count(&order.before) > 0 {
            self.outputs
                .push_ordered_row(order.node, A::output(&order.before), 1)?;
        }
        Ok(())
    }

    /// The order step: closes the order before this one, and opens this one if the input reader
    /// requests it or `open_anyway` says so for the order's request prefix (the view's other
    /// reason: V4's `ΔO` has a row here, V18's chain put the order in `ΔJ`). An open order is
    /// requested for the output reader.
    pub(crate) fn order_position(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        open_anyway: impl FnOnce(&[u8]) -> bool,
    ) -> Result<(), String> {
        self.close_order()?;
        let folded = position.key().ok_or("a routed position has a key")?;
        let prefix = folded
            .get(..self.totals.request_width())
            .ok_or_else(|| format!("order key {folded:?} is shorter than its request prefix"))?
            .to_vec();
        let counted = self.totals.requests_mut().has(&prefix);
        if !counted && !open_anyway(&prefix) {
            return Ok(());
        }
        let node = match Definition::unfold(folded)? {
            Key::OrdersByCustkeyOrderkey(key) => Tup2(key.custkey, key.orderkey),
            other => return Err(format!("expected an Orders key, found {other:?}")),
        };
        self.outputs.request(&prefix)?;
        self.open = Some(OpenOrder {
            node,
            prefix,
            counted,
            before: A::Total::zero(),
            after: A::Total::zero(),
        });
        Ok(())
    }

    /// What a line adds to a total, for the line's weight in a run: zero if it takes no part.
    fn weighed_contribution(
        key: &Key,
        payload: &Payload,
        weight: &ZWeight,
    ) -> Result<A::Total, String> {
        let (_, line) = unfold_line_row(key, payload)?;
        if A::FILTERS_LINES && !A::takes_part(&line) {
            return Ok(A::Total::zero());
        }
        Ok(A::contribution(&line).mul_by_ref(weight))
    }

    /// The line step: adds the contribution of the lines at this position that take part, before
    /// (`Old`) and after (`Old` plus `Dlt`), to the open order, if the line belongs to it. This
    /// is what the circuit's σ then weigh sums over `ΔL`.
    pub(crate) fn line_position(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let Some(order) = &self.open else {
            return Ok(());
        };
        let folded = position.key().ok_or("a routed position has a key")?;
        if !folded.starts_with(&order.prefix) {
            return Ok(());
        }
        let key = Definition::unfold(folded)?;
        let mut dlt = A::Total::zero();
        for (payload, weight) in position.dlt() {
            dlt.add_assign_by_ref(&Self::weighed_contribution(&key, payload, weight)?);
        }
        let mut old = A::Total::zero();
        if position.in_old() {
            for (payload, weight) in &position.decoded()?.old {
                old.add_assign_by_ref(&Self::weighed_contribution(&key, payload, weight)?);
            }
        }
        let order = self.open.as_mut().expect("the order was open above");
        order.before.add_assign_by_ref(&old);
        order.after.add_assign_by_ref(&old);
        order.after.add_assign_by_ref(&dlt);
        Ok(())
    }

    /// A new group ends the last order of the previous one.
    pub(crate) fn enter_group(&mut self) -> Result<(), String> {
        self.close_order()
    }

    /// The last order of the scan ends here.
    pub(crate) fn finish(&mut self) -> Result<(), String> {
        self.close_order()
    }
}

// ---- The partner reads ----

/// Where the sealed readers of an aggregate sit in a collected transaction.
pub(crate) struct PerOrderReaders<A: PerOrderAggregate> {
    pub(crate) totals: fn(&CollectedReaders) -> &SealedReader<OrderTotalAfter<A>>,
    pub(crate) outputs: fn(&CollectedReaders) -> &SealedReader<OrderOutputBefore<A>>,
}

impl<A: PerOrderAggregate> Clone for PerOrderReaders<A> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A: PerOrderAggregate> Copy for PerOrderReaders<A> {}

impl ColViews {
    /// The aggregate's input integral after the transaction at the orders of the aggregate's
    /// delta, which are the orders that take part in `ΔL`.
    pub(crate) fn order_totals_after<A: PerOrderAggregate>(
        &self,
        readers: PerOrderReaders<A>,
        delta: &SpineSnapshot<OrderTotals<A>>,
    ) -> Result<SpineSnapshot<OrderTotals<A>>, String> {
        self.transaction
            .views()
            .partner(readers.totals, delta, order_request, A::TOTALS)
    }

    /// The aggregate's output before the transaction, for the upsert: at the keys of the upserts.
    pub(crate) fn order_outputs_before_at_groups<A: PerOrderAggregate>(
        &self,
        readers: PerOrderReaders<A>,
        keys: &UpsertedKeys<'_, OrderNode>,
    ) -> Result<SpineSnapshot<OrderOutputs<A>>, String> {
        self.transaction.views().partner_for_keys(
            readers.outputs,
            || keys.iter().cloned().collect(),
            order_request,
            &format!("{} at the aggregate's groups", A::OUTPUTS),
        )
    }

    /// The same reader for the join: at the keys of the join's other delta.
    pub(crate) fn order_outputs_before<A: PerOrderAggregate, V: DBData>(
        &self,
        readers: PerOrderReaders<A>,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<OrderOutputs<A>>, String> {
        self.transaction
            .views()
            .partner(readers.outputs, delta, order_request, A::OUTPUTS)
    }
}

// ---- The circuit ----

/// The aggregate over the contributing lines, joined to another delta of the same orders:
///
/// ```text
/// ΔT  = weigh(σ(lines))         -- each line that takes part weighed by its contribution
/// ΔA  = aggregate(ΔT)           -- the upsert: output changes of the touched orders
/// ΔV  = ΔA ⋈ P⁺ + A⁻ ⋈ ΔP       -- P is the other relation (V4: Orders, V18: the chain's J)
/// ```
///
/// The aggregate's input and output integrals, and the join's right partner, come from the
/// collected readers: `readers` names the two of the aggregate, and `partner_after` reads `P⁺` at
/// the keys of `ΔA`. `lines` is `ΔL` keyed by order. The aggregate's σ and weight are `A`'s: only
/// the lines that take part reach the aggregate, so that the contract check sees only the orders
/// the input reader requested.
#[allow(clippy::too_many_arguments)]
pub(crate) fn aggregate_then_join<A, V2, OK, OV, P, F>(
    lines: &Stream<RootCircuit, LinesByNodeVector>,
    other: &Stream<RootCircuit, OrdIndexedZSet<OrderNode, V2>>,
    state: ColViews,
    readers: PerOrderReaders<A>,
    partner_after: P,
    join: F,
) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
where
    A: PerOrderAggregate,
    V2: DBData,
    OK: DBData,
    OV: DBData,
    P: Fn(
            &ColViews,
            &SpineSnapshot<OrderOutputs<A>>,
        ) -> Result<SpineSnapshot<OrdIndexedZSet<OrderNode, V2>>, String>
        + 'static,
    F: Fn(&OrderNode, &A::Output, &V2) -> Option<(OK, OV)> + Clone + 'static,
{
    let (totals_state, groups_state, partner_state, before_state) =
        (state.clone(), state.clone(), state.clone(), state.clone());
    drop(state);
    // The lines that take part, each as its contribution to its order: `s3` of the native plan.
    let contributions = lines.flat_map_index(|(node, line)| {
        (!A::FILTERS_LINES || A::takes_part(line)).then(|| (*node, A::contribution(line)))
    });
    let changed = contributions.aggregate_linear_postprocess_with_snapshot_readers(
        |contribution: &A::Total| contribution.clone(),
        |total| A::output(&total),
        move |delta| {
            totals_state
                .order_totals_after(readers, delta)
                .unwrap_or_else(|error| panic!("{} reconstruction failed: {error}", A::TOTALS))
        },
        move |keys| {
            groups_state
                .order_outputs_before_at_groups(readers, keys)
                .unwrap_or_else(|error| {
                    panic!(
                        "{} reconstruction failed for the aggregate: {error}",
                        A::OUTPUTS
                    )
                })
        },
    );
    changed.join_index_with_snapshot_readers(
        other,
        move |delta| {
            partner_after(&partner_state, delta)
                .unwrap_or_else(|error| panic!("the join's partner reconstruction failed: {error}"))
        },
        move |delta| {
            before_state
                .order_outputs_before(readers, delta)
                .unwrap_or_else(|error| {
                    panic!("{} reconstruction failed for the join: {error}", A::OUTPUTS)
                })
        },
        move |node, output, other| join(node, output, other),
    )
}
