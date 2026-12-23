//! A per-node aggregate over COL's index: an aggregate whose group is a node of the trie (an
//! order or a customer) and whose input is that node's children (its lines or its orders),
//! shared by the views that need one.
//!
//! Q4's `EXISTS` (a count of late lines per order), Q18's `SUM(l_quantity)` per order and Q22's
//! `NOT EXISTS` (a count of orders per customer) are the same operator: DBSP's `weigh`, then
//! incremental `aggregate`, then `Upsert`, whose input and output integrals the index supplies
//! (decided 2026-12-08 for Q4, extended 2026-12-18 to a sum and 2026-12-21 to a customer's
//! orders). What differs between the views is small, and a [`PerNodeAggregate`] supplies it. It is
//! a definition only, implemented by field-less types that are never instantiated: the one
//! statement (decided 2026-12-19) of the aggregate's level, σ and weight, which the circuit, the
//! readers, and the hook all use, so each is written once. The data is held elsewhere: by the hook
//! (the open node's totals), the readers, and DBSP's operators. A definition supplies:
//!
//! - its level ([`AggregateLevel`]): [`OrderLevel`] (an order and its lines) or [`CustomerLevel`]
//!   (a customer and its orders);
//! - the child filter ([`PerNodeAggregate::takes_part`]) and what a child that takes part
//!   contributes ([`PerNodeAggregate::contribution`]), both over the circuit's row of a child, or
//!   a constant contribution, which the hook counts without decoding a child;
//! - the accumulated total, which is the weight of the aggregate's input integral (Q4 and Q22: a
//!   count; Q18: `(sum, count, count)`), and the value of the output row computed from it.
//!
//! This module holds everything else:
//!
//! - **Two reader definitions.** [`NodeTotalAfter`] is the aggregate's input integral after the
//!   transaction (Q4's and Q22's `N⁺`, Q18's `S⁺`), a key-only batch of class [`AggregateInput`].
//!   [`NodeOutputBefore`] is its output before (Q4's and Q22's `D⁻`, Q18's `Q⁻`), which the upsert
//!   and the join following the aggregate both read. [`NodeChildren`] is the request side of the
//!   first, which a view also registers on a shared reader.
//! - **The hook** ([`AggregateHook`], walked by [`NodeAccumulator`]). The chain's hook acts at a
//!   parent, before its children, but a node's total is known only after its last child, so the
//!   hook acts at both ends of a node. The walk itself (open at the node or at its first child,
//!   the `Old` and `Dlt` sides, close at the next node, group or end of the scan) is
//!   [`crate::node_hook::NodeWalker`], which V21's supplier map also uses. [`AggregateHook`] is the
//!   aggregate's part: it adds each child's contribution before (`Old`) and after (`Old` plus
//!   `Dlt`) the transaction, and pushes the two readers' rows at the close.
//! - **The circuit** ([`aggregate`], and [`aggregate_then_join`] for an inner join after it): the
//!   aggregate over the children that take part.
//! - **The partner reads** of the two readers ([`ColViews::node_totals_after`] and the two output
//!   reads).

use std::marker::PhantomData;

use dbsp::{
    algebra::{AddAssignByRef, HasZero, MulByRef},
    circuit::RootCircuit,
    dynamic::{DynWeight, Erase},
    mono::UpsertedKeys,
    trace::merged_index::{
        AggregateInput, DeltaReader, DrivingDelta, JoinPartner, PartnerState, Reader,
        ReaderDefinition, RequestSource, SealedReader,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup2},
    DBData, DBWeight, OrdIndexedZSet, OrdWSet, Stream, ZWeight,
};

use super::{
    col_chain::unfold_order_by_custkey,
    col_deltas::{unfold_line_row, LineRow},
    col_scan::{CollectedReaders, OrderNode},
    col_views::{customer_request, order_request, ColViews},
    node_hook::{NodeHook, NodeWalker, Side},
    q3::{ChainColumnsCol, ChainOrderRow},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload, INDEX_ID_CUSTOMER_BY_CUSTKEY,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

// ---- The level of an aggregate ----

/// The level of the trie at which an aggregate groups: its node, and the children that feed it.
pub trait AggregateLevel: 'static {
    /// The node, the aggregate's group key.
    type Node: DBData + Copy;
    /// A child as the circuit's row: the value of the children's stream, keyed by node.
    type Child: DBData;

    /// The stream of the nodes (an order's or a customer's).
    const NODE_STREAM: u8;
    /// The stream of the children (the lines' or the orders').
    const CHILD_STREAM: u8;
    /// The depth of a node's request prefix: 2 for an order, 1 for a customer.
    const REQUEST_DEPTH: usize;

    /// The node of a key at or below the node: the node's own key, or a child's (a node with no
    /// entry of its own is opened at its first child).
    fn node(key: &Key) -> Result<Self::Node, String>;

    /// A child's entry as its node and its row.
    fn unfold_child(key: &Key, payload: &Payload) -> Result<(Self::Node, Self::Child), String>;

    /// The request prefix of a node, and its description for errors.
    fn request(node: &Self::Node) -> (Vec<u8>, String);
}

/// An order and its lines (Q4, Q18).
pub struct OrderLevel;

impl AggregateLevel for OrderLevel {
    type Node = OrderNode;
    type Child = LineRow;
    const NODE_STREAM: u8 = INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY;
    const CHILD_STREAM: u8 = INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER;
    const REQUEST_DEPTH: usize = 2;

    fn node(key: &Key) -> Result<OrderNode, String> {
        match key {
            Key::OrdersByCustkeyOrderkey(key) => Ok(Tup2(key.custkey, key.orderkey)),
            Key::LineitemByCustkeyOrderkeyLinenumber(key) => Ok(Tup2(key.custkey, key.orderkey)),
            other => Err(format!(
                "expected an Orders or Lineitem key, found {other:?}"
            )),
        }
    }

    fn unfold_child(key: &Key, payload: &Payload) -> Result<(OrderNode, LineRow), String> {
        unfold_line_row(key, payload)
    }

    fn request(node: &OrderNode) -> (Vec<u8>, String) {
        order_request(node)
    }
}

/// A customer and its orders (Q22). A child is the chain's order row, the value of `ΔO` keyed by
/// customer, which the circuit already has.
pub struct CustomerLevel;

/// A customer node: `(custkey)`.
pub type CustomerNode = Tup1<i64>;

impl AggregateLevel for CustomerLevel {
    type Node = CustomerNode;
    type Child = ChainOrderRow;
    const NODE_STREAM: u8 = INDEX_ID_CUSTOMER_BY_CUSTKEY;
    const CHILD_STREAM: u8 = INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY;
    const REQUEST_DEPTH: usize = 1;

    fn node(key: &Key) -> Result<CustomerNode, String> {
        match key {
            Key::CustomerByCustkey(key) => Ok(Tup1(key.custkey)),
            Key::OrdersByCustkeyOrderkey(key) => Ok(Tup1(key.custkey)),
            other => Err(format!(
                "expected a Customer or Orders key, found {other:?}"
            )),
        }
    }

    fn unfold_child(key: &Key, payload: &Payload) -> Result<(CustomerNode, ChainOrderRow), String> {
        unfold_order_by_custkey::<ChainColumnsCol>(key, payload)
    }

    fn request(node: &CustomerNode) -> (Vec<u8>, String) {
        customer_request(node)
    }
}

/// What distinguishes one view's per-node aggregate from another's.
pub trait PerNodeAggregate: 'static {
    /// The aggregate's level: its node and children.
    type Level: AggregateLevel;
    /// A node's accumulated total: the weight of the aggregate's input integral.
    type Total: DBWeight + Erase<DynWeight> + MulByRef<ZWeight, Output = Self::Total>;
    /// The value of a node's output row, computed from its total.
    type Output: DBData;

    /// The name of the input reader in errors (`"Q4 N⁺"`).
    const TOTALS: &'static str;
    /// The name of the output reader in errors (`"Q4 D⁻"`).
    const OUTPUTS: &'static str;

    /// Whether the aggregate drops some children (Q4's `EXISTS` is over the late lines). If it
    /// does not, its readers run no request filter and the circuit applies no σ.
    const FILTERS_CHILDREN: bool = false;

    /// Whether a child can change a node's total, so that its node is requested, the child is
    /// weighed in the circuit, and the hook adds it. Only consulted if
    /// [`FILTERS_CHILDREN`](Self::FILTERS_CHILDREN); every child takes part otherwise.
    fn takes_part(_child: &Child<Self>) -> bool {
        true
    }

    /// What one child that takes part adds to its node's total, for a weight of one.
    fn contribution(child: &Child<Self>) -> Self::Total;

    /// The contribution of every child, if it does not depend on the child and no child is
    /// filtered (a count, Q22's). The hook then adds it by the children's weights, decoding no
    /// payload of `Old`.
    fn constant_contribution() -> Option<Self::Total> {
        None
    }

    /// The number of children in a total. A node has an input row if it is not zero, and an
    /// output row before the transaction if it is positive.
    fn count(total: &Self::Total) -> i64;

    /// The value of the node's output row.
    fn output(total: &Self::Total) -> Self::Output;
}

/// The node of an aggregate `A`.
pub type Node<A> = <<A as PerNodeAggregate>::Level as AggregateLevel>::Node;

/// A child of an aggregate `A`, as the circuit's row.
pub type Child<A> = <<A as PerNodeAggregate>::Level as AggregateLevel>::Child;

/// The batch that the aggregate's input integral reads: native's key-only batch, weighed by the
/// total.
pub type NodeTotals<A> = OrdWSet<Node<A>, <A as PerNodeAggregate>::Total, DynWeight>;

/// The batch that the output integral is read as: one row `(node, output)` per node.
pub type NodeOutputs<A> = OrdIndexedZSet<Node<A>, <A as PerNodeAggregate>::Output>;

/// The children of a transaction, keyed by their node: the aggregate's input in the circuit.
pub type ChildrenByNode<A> = OrdIndexedZSet<Node<A>, Child<A>>;

// ---- The reader definitions ----

/// The request side of the aggregate's input: the children of the transaction that take part.
pub struct NodeChildren<A>(PhantomData<fn() -> A>);

impl<A: PerNodeAggregate> RequestSource for NodeChildren<A> {
    type Index = Definition;
    type DeltaKey = Node<A>;
    type DeltaVal = Child<A>;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(A::Level::CHILD_STREAM);
    const FILTERS_REQUESTS: bool = A::FILTERS_CHILDREN;

    fn requests_row(_node: &Self::DeltaKey, child: &Self::DeltaVal) -> bool {
        A::takes_part(child)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        A::Level::unfold_child(key, payload)
    }
}

/// The aggregate's input integral after the transaction, driven by the children of the
/// transaction that take part. It holds no stored partner: the hook builds its rows when a node
/// ends.
pub struct NodeTotalAfter<A>(PhantomData<fn() -> A>);

impl<A: PerNodeAggregate> ReaderDefinition for NodeTotalAfter<A> {
    type Index = Definition;
    type Key = Node<A>;
    type Val = ();
    type Class = AggregateInput<A::Total>;
    type DeltaKey = Node<A>;
    type DeltaVal = Child<A>;
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = A::Level::REQUEST_DEPTH;
    const DRIVING_DELTA: DrivingDelta = <NodeChildren<A> as RequestSource>::DRIVING_DELTA;
    const FILTERS_REQUESTS: bool = <NodeChildren<A> as RequestSource>::FILTERS_REQUESTS;

    fn requests_row(node: &Self::DeltaKey, child: &Self::DeltaVal) -> bool {
        <NodeChildren<A> as RequestSource>::requests_row(node, child)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        <NodeChildren<A> as RequestSource>::unfold_delta(key, payload)
    }
}

/// The aggregate's output before the transaction: the nodes that had a total, with their output
/// value. The upsert reads it at the aggregate's groups, and the join that follows reads it at the
/// keys of its other delta (one relation in one state, so one reader). Its requests are the nodes
/// that the aggregate's groups and the join's delta mention, which the hook finds in key order
/// during the scan.
pub struct NodeOutputBefore<A>(PhantomData<fn() -> A>);

impl<A: PerNodeAggregate> ReaderDefinition for NodeOutputBefore<A> {
    type Index = Definition;
    type Key = Node<A>;
    type Val = A::Output;
    type Class = JoinPartner;
    type DeltaKey = Node<A>;
    type DeltaVal = ();
    const PARTNER_STREAM: Option<u8> = None;
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = A::Level::REQUEST_DEPTH;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
    // The width of a node's prefix, which the hook's requests have.
    const REQUEST_PATH_STREAM: Option<u8> = Some(A::Level::NODE_STREAM);
}

// ---- The hook ----

/// An open node's totals: the children's contributions before the transaction (`Old`) and after
/// it (`Old` plus `Dlt`).
pub(crate) struct OpenTotals<A: PerNodeAggregate> {
    before: A::Total,
    after: A::Total,
}

impl<A: PerNodeAggregate> OpenTotals<A> {
    fn add(&mut self, contribution: &A::Total, side: Side) {
        if side == Side::Old {
            self.before.add_assign_by_ref(contribution);
        }
        self.after.add_assign_by_ref(contribution);
    }
}

/// The readers of a per-node aggregate, as a [`NodeHook`]: the input reader counts the nodes, and
/// every open node is requested for the output reader.
pub(crate) struct AggregateHook<A: PerNodeAggregate> {
    totals: Reader<NodeTotalAfter<A>>,
    outputs: Reader<NodeOutputBefore<A>>,
}

/// The hook of a per-node aggregate: [`AggregateHook`] walked by the skeleton.
pub(crate) type NodeAccumulator<A> = NodeWalker<AggregateHook<A>>;

impl<A: PerNodeAggregate> NodeWalker<AggregateHook<A>> {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self::around(AggregateHook {
            totals: Reader::new()?,
            outputs: Reader::new()?,
        }))
    }

    /// Seals the readers: the input reader, then the output reader.
    #[allow(clippy::type_complexity)]
    pub(crate) fn into_sealed(
        self,
    ) -> Result<
        (
            SealedReader<NodeTotalAfter<A>>,
            SealedReader<NodeOutputBefore<A>>,
        ),
        String,
    > {
        let hook = self.into_hook()?;
        Ok((hook.totals.into_sealed()?, hook.outputs.into_sealed()?))
    }
}

impl<A: PerNodeAggregate> AggregateHook<A> {
    /// What a child adds to a total, for the child's weight in a run: zero if it takes no part.
    fn weighed_contribution(
        key: &Key,
        payload: &Payload,
        weight: ZWeight,
    ) -> Result<A::Total, String> {
        let (_, child) = A::Level::unfold_child(key, payload)?;
        if A::FILTERS_CHILDREN && !A::takes_part(&child) {
            return Ok(A::Total::zero());
        }
        Ok(A::contribution(&child).mul_by_ref(&weight))
    }
}

impl<A: PerNodeAggregate> NodeHook for AggregateHook<A> {
    type Node = Node<A>;
    type Open = OpenTotals<A>;

    fn request_width(&self) -> usize {
        self.totals.request_width()
    }

    fn node_of(key: &Key) -> Result<Node<A>, String> {
        A::Level::node(key)
    }

    fn counts(&mut self, prefix: &[u8]) -> bool {
        self.totals.requests_mut().has(prefix)
    }

    fn open(&mut self, _node: &Node<A>, prefix: &[u8]) -> Result<OpenTotals<A>, String> {
        self.outputs.request(prefix)?;
        Ok(OpenTotals {
            before: A::Total::zero(),
            after: A::Total::zero(),
        })
    }

    /// With a constant contribution, a child adds it by its weight and no payload is decoded.
    fn adds_by_weight() -> bool {
        A::constant_contribution().is_some()
    }

    fn add_by_weight(open: &mut OpenTotals<A>, weight: ZWeight, side: Side) -> Result<(), String> {
        let unit =
            A::constant_contribution().ok_or("the aggregate's contribution is not constant")?;
        open.add(&unit.mul_by_ref(&weight), side);
        Ok(())
    }

    /// The contribution of the child, if it takes part. This is what the circuit's σ then weigh
    /// sums over the transaction's children.
    fn add_child(
        open: &mut OpenTotals<A>,
        key: &Key,
        payload: &Payload,
        weight: ZWeight,
        side: Side,
    ) -> Result<(), String> {
        open.add(&Self::weighed_contribution(key, payload, weight)?, side);
        Ok(())
    }

    /// Pushes the input reader's row with the after total, and the output reader's row if the
    /// node had a child before.
    fn close(&mut self, node: Node<A>, counted: bool, open: OpenTotals<A>) -> Result<(), String> {
        if counted && A::count(&open.after) != 0 {
            self.totals.push_ordered_row(node, (), open.after)?;
        }
        if A::count(&open.before) > 0 {
            self.outputs
                .push_ordered_row(node, A::output(&open.before), 1)?;
        }
        Ok(())
    }

    /// The input reader notes its requests in the capture of `Dlt`; the output reader's requests
    /// come from the hook.
    fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        vec![&mut self.totals]
    }
}

// ---- The partner reads ----

/// Where the sealed readers of an aggregate sit in a collected transaction.
pub(crate) struct PerNodeReaders<A: PerNodeAggregate> {
    pub(crate) totals: fn(&CollectedReaders) -> &SealedReader<NodeTotalAfter<A>>,
    pub(crate) outputs: fn(&CollectedReaders) -> &SealedReader<NodeOutputBefore<A>>,
}

impl<A: PerNodeAggregate> Clone for PerNodeReaders<A> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<A: PerNodeAggregate> Copy for PerNodeReaders<A> {}

impl ColViews {
    /// The aggregate's input integral after the transaction at the nodes of the aggregate's
    /// delta, which are the nodes of the transaction's children that take part.
    pub(crate) fn node_totals_after<A: PerNodeAggregate>(
        &self,
        readers: PerNodeReaders<A>,
        delta: &SpineSnapshot<NodeTotals<A>>,
    ) -> Result<SpineSnapshot<NodeTotals<A>>, String> {
        self.transaction
            .views()
            .partner(readers.totals, delta, A::Level::request, A::TOTALS)
    }

    /// The aggregate's output before the transaction, for the upsert: at the keys of the upserts.
    pub(crate) fn node_outputs_before_at_groups<A: PerNodeAggregate>(
        &self,
        readers: PerNodeReaders<A>,
        keys: &UpsertedKeys<'_, Node<A>>,
    ) -> Result<SpineSnapshot<NodeOutputs<A>>, String> {
        self.transaction.views().partner_for_keys(
            readers.outputs,
            || keys.iter().cloned().collect(),
            A::Level::request,
            &format!("{} at the aggregate's groups", A::OUTPUTS),
        )
    }

    /// The same reader for a join: at the keys of the join's other delta.
    pub(crate) fn node_outputs_before<A: PerNodeAggregate, V: DBData>(
        &self,
        readers: PerNodeReaders<A>,
        delta: &SpineSnapshot<OrdIndexedZSet<Node<A>, V>>,
    ) -> Result<SpineSnapshot<NodeOutputs<A>>, String> {
        self.transaction
            .views()
            .partner(readers.outputs, delta, A::Level::request, A::OUTPUTS)
    }
}

// ---- The circuit ----

/// The aggregate over the contributing children:
///
/// ```text
/// ΔT  = weigh(σ(children))      -- each child that takes part weighed by its contribution
/// ΔA  = aggregate(ΔT)           -- the upsert: output changes of the touched nodes
/// ```
///
/// The aggregate's input and output integrals come from the collected readers that `readers`
/// names. `children` is the transaction's children keyed by node. The aggregate's σ and weight are
/// `A`'s: only the children that take part reach the aggregate, so that the contract check sees
/// only the nodes the input reader requested.
pub(crate) fn aggregate<A: PerNodeAggregate>(
    children: &Stream<RootCircuit, ChildrenByNode<A>>,
    state: ColViews,
    readers: PerNodeReaders<A>,
) -> Stream<RootCircuit, NodeOutputs<A>> {
    let (totals_state, groups_state) = (state.clone(), state);
    // The children that take part, each as its contribution to its node: `s3` of Q4's native
    // plan.
    let contributions = children.flat_map_index(|(node, child)| {
        (!A::FILTERS_CHILDREN || A::takes_part(child)).then(|| (*node, A::contribution(child)))
    });
    contributions.aggregate_linear_postprocess_with_snapshot_readers(
        |contribution: &A::Total| contribution.clone(),
        |total| A::output(&total),
        move |delta| {
            totals_state
                .node_totals_after(readers, delta)
                .unwrap_or_else(|error| panic!("{} reconstruction failed: {error}", A::TOTALS))
        },
        move |keys| {
            groups_state
                .node_outputs_before_at_groups(readers, keys)
                .unwrap_or_else(|error| {
                    panic!(
                        "{} reconstruction failed for the aggregate: {error}",
                        A::OUTPUTS
                    )
                })
        },
    )
}

/// [`aggregate`], joined to another delta of the same nodes:
///
/// ```text
/// ΔV  = ΔA ⋈ P⁺ + A⁻ ⋈ ΔP       -- P is the other relation (V4: Orders, V18: the chain's J)
/// ```
///
/// `partner_after` reads `P⁺` at the keys of `ΔA`, and the join reads `A⁻` from the output reader.
pub(crate) fn aggregate_then_join<A, V2, OK, OV, P, F>(
    children: &Stream<RootCircuit, ChildrenByNode<A>>,
    other: &Stream<RootCircuit, OrdIndexedZSet<Node<A>, V2>>,
    state: ColViews,
    readers: PerNodeReaders<A>,
    partner_after: P,
    join: F,
) -> Stream<RootCircuit, OrdIndexedZSet<OK, OV>>
where
    A: PerNodeAggregate,
    V2: DBData,
    OK: DBData,
    OV: DBData,
    P: Fn(
            &ColViews,
            &SpineSnapshot<NodeOutputs<A>>,
        ) -> Result<SpineSnapshot<OrdIndexedZSet<Node<A>, V2>>, String>
        + 'static,
    F: Fn(&Node<A>, &A::Output, &V2) -> Option<(OK, OV)> + Clone + 'static,
{
    let (partner_state, before_state) = (state.clone(), state.clone());
    let changed = aggregate(children, state, readers);
    changed.join_index_with_snapshot_readers(
        other,
        move |delta| {
            partner_after(&partner_state, delta)
                .unwrap_or_else(|error| panic!("the join's partner reconstruction failed: {error}"))
        },
        move |delta| {
            before_state
                .node_outputs_before(readers, delta)
                .unwrap_or_else(|error| {
                    panic!("{} reconstruction failed for the join: {error}", A::OUTPUTS)
                })
        },
        move |node, output, other| join(node, output, other),
    )
}
