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
//! - **The hook** ([`NodeAccumulator`]). The chain's hook acts at a parent, before its children,
//!   but a node's total is known only after its last child. The accumulator therefore acts at both
//!   ends of a node: it opens the node at its position, adds each child's contribution before
//!   (`Old`) and after (`Old` plus `Dlt`) the transaction, and closes the node when the next node,
//!   the next group, or the end of the scan arrives.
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
        AggregateInput, DeltaReader, DrivingDelta, JoinPartner, MergedIndexDefinition,
        PartnerState, Position, Reader, ReaderDefinition, RequestSource, SealedReader,
        StoredReader,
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

/// The node whose children the hook is accumulating.
struct OpenNode<A: PerNodeAggregate> {
    node: Node<A>,
    /// The node's request prefix: the first `REQUEST_DEPTH` fields of its key and its children's.
    prefix: Vec<u8>,
    /// Whether the input reader requests the node (the aggregate reads its total). A node that
    /// is open for another reason is open for the output reader alone.
    counted: bool,
    /// The total of the node's children before the transaction (`Old`).
    before: A::Total,
    /// The same after it (`Old` plus `Dlt`).
    after: A::Total,
}

/// The hook of a per-node aggregate: its two readers, and the node it is accumulating.
pub(crate) struct NodeAccumulator<A: PerNodeAggregate> {
    totals: Reader<NodeTotalAfter<A>>,
    outputs: Reader<NodeOutputBefore<A>>,
    open: Option<OpenNode<A>>,
    /// The request prefix of the last node the scan has reached, at its own entry or at its
    /// first child, so that a node is visited once.
    reached: Option<Vec<u8>>,
}

impl<A: PerNodeAggregate> NodeAccumulator<A> {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            totals: Reader::new()?,
            outputs: Reader::new()?,
            open: None,
            reached: None,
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
            SealedReader<NodeTotalAfter<A>>,
            SealedReader<NodeOutputBefore<A>>,
        ),
        String,
    > {
        if self.open.is_some() {
            return Err("a node is still open: the scan did not finish the query".into());
        }
        Ok((self.totals.into_sealed()?, self.outputs.into_sealed()?))
    }

    /// Closes the open node, if any: pushes the input reader's row with the after total, and the
    /// output reader's row if the node had a child before. Nodes end in ascending order, so the
    /// rows arrive ascending.
    pub(crate) fn close_node(&mut self) -> Result<(), String> {
        let Some(node) = self.open.take() else {
            return Ok(());
        };
        if node.counted && A::count(&node.after) != 0 {
            self.totals.push_ordered_row(node.node, (), node.after)?;
        }
        if A::count(&node.before) > 0 {
            self.outputs
                .push_ordered_row(node.node, A::output(&node.before), 1)?;
        }
        Ok(())
    }

    /// The node step: closes the node before this one, and opens this one if the input reader
    /// requests it or `open_anyway` says so for the node's request prefix (the view's other
    /// reason: V4's `ΔO` has a row here, V18's chain put the order in `ΔJ`, V22's `ΔC` has a row
    /// here). An open node is requested for the output reader.
    pub(crate) fn node_position(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        open_anyway: impl FnOnce(&[u8]) -> bool,
    ) -> Result<(), String> {
        self.close_node()?;
        let folded = position.key().ok_or("a routed position has a key")?;
        let prefix = self.node_prefix(folded)?;
        self.reached = Some(prefix.clone());
        let counted = self.totals.requests_mut().has(&prefix);
        if !counted && !open_anyway(&prefix) {
            return Ok(());
        }
        let node = A::Level::node(&Definition::unfold(folded)?)?;
        self.outputs.request(&prefix)?;
        self.open = Some(OpenNode {
            node,
            prefix,
            counted,
            before: A::Total::zero(),
            after: A::Total::zero(),
        });
        Ok(())
    }

    /// The request prefix of the node at or above `folded`.
    fn node_prefix(&self, folded: &[u8]) -> Result<Vec<u8>, String> {
        Ok(folded
            .get(..self.totals.request_width())
            .ok_or_else(|| format!("key {folded:?} is shorter than its node's request prefix"))?
            .to_vec())
    }

    /// What a child adds to a total, for the child's weight in a run: zero if it takes no part.
    fn weighed_contribution(
        key: &Key,
        payload: &Payload,
        weight: &ZWeight,
    ) -> Result<A::Total, String> {
        let (_, child) = A::Level::unfold_child(key, payload)?;
        if A::FILTERS_CHILDREN && !A::takes_part(&child) {
            return Ok(A::Total::zero());
        }
        Ok(A::contribution(&child).mul_by_ref(weight))
    }

    /// The child step: adds the contribution of the children at this position that take part,
    /// before (`Old`) and after (`Old` plus `Dlt`), to the open node, if the child belongs to it.
    /// This is what the circuit's σ then weigh sums over the transaction's children. The caller
    /// calls it at the children's stream only. With a constant contribution, it reads `Old`'s
    /// weight at the position and decodes no payload.
    ///
    /// A node with no entry of its own in `Old` or `Dlt` (Q22: orders that arrived before their
    /// customer) is reached at its first child, which opens it as [`Self::node_position`] would,
    /// with no other reason to open it.
    pub(crate) fn child_position(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        let folded = position.key().ok_or("a routed position has a key")?;
        let prefix = self.node_prefix(folded)?;
        if self.reached.as_ref() != Some(&prefix) {
            self.node_position(position, |_| false)?;
        }
        let Some(node) = &self.open else {
            return Ok(());
        };
        let folded = position.key().ok_or("a routed position has a key")?;
        if !folded.starts_with(&node.prefix) {
            return Ok(());
        }
        let (old, dlt) = match A::constant_contribution() {
            Some(unit) => {
                let dlt_weight: ZWeight = position.dlt().iter().map(|(_, weight)| weight).sum();
                (
                    unit.mul_by_ref(&position.old_weight()?),
                    unit.mul_by_ref(&dlt_weight),
                )
            }
            None => {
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
                (old, dlt)
            }
        };
        let node = self.open.as_mut().expect("the node was open above");
        node.before.add_assign_by_ref(&old);
        node.after.add_assign_by_ref(&old);
        node.after.add_assign_by_ref(&dlt);
        Ok(())
    }

    /// A new group ends the last node of the previous one.
    pub(crate) fn enter_group(&mut self) -> Result<(), String> {
        self.close_node()
    }

    /// The last node of the scan ends here.
    pub(crate) fn finish(&mut self) -> Result<(), String> {
        self.close_node()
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
