//! The skeleton of a hook that accumulates a node's children, shared by the per-node aggregate
//! (V4, V18 and V22, [`crate::per_node`]) and by V21's supplier map ([`crate::q21`]).
//!
//! A node of the trie (an order or a customer) has its total only after its last child, but the
//! scan reaches a node before its children. A hook therefore acts at both ends of a node: it opens
//! the node at its position, adds each child's contribution before (`Old`) and after (`Old` plus
//! `Dlt`) the transaction, and closes the node when the next node, the next group, or the end of
//! the scan arrives, which is when its readers' rows are known. [`NodeWalker`] is that walk. What
//! differs between hooks is the state of an open node and the rows it emits, which a [`NodeHook`]
//! supplies:
//!
//! - **The skeleton** ([`NodeWalker`]) holds the open node and the request prefix of the last node
//!   the scan reached. It opens a node at its own entry or, if its children arrived first, at its
//!   first child; checks that a child belongs to the open node; splits each child into its `Old`
//!   and `Dlt` sides ([`Side`]); and closes the node.
//! - **The hook** ([`NodeHook`]) owns the readers. It decides which reader's requests count the
//!   node (`counted`), which readers the open node requests, how the node's state reads its own
//!   entry and adds a child, and what it emits into the readers at the close.

use dbsp::trace::merged_index::{DeltaReader, MergedIndexDefinition, Position, StoredReader};
use dbsp::ZWeight;

use super::{CustomerOrdersLineitemDefinition as Definition, Key, Payload};

/// Which side of the transaction a child's weight belongs to. A child in `Old` counts before the
/// transaction and after it; a child in `Dlt` counts after it only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Old,
    Dlt,
}

/// What a kind of per-node hook supplies to [`NodeWalker`].
pub(crate) trait NodeHook {
    /// The node as the hook keys it.
    type Node;
    /// What an open node accumulates.
    type Open;

    /// The length of a request prefix, which the hook's readers share.
    fn request_width(&self) -> usize;

    /// The node of a key at or below it: its own key, or a child's.
    fn node_of(key: &Key) -> Result<Self::Node, String>;

    /// Whether the reader that counts nodes requests the node with this request prefix. Only a
    /// counted node gets a row in that reader.
    fn counts(&mut self, prefix: &[u8]) -> bool;

    /// The node opens: requests it from the readers that read every open node, and starts its
    /// state.
    fn open(&mut self, node: &Self::Node, prefix: &[u8]) -> Result<Self::Open, String>;

    /// The node's own entry, if the scan is at it. A hook that takes something from the node's
    /// payload (V21's order status) reads it here; the default ignores the entry.
    fn read_own_entry(
        _open: &mut Self::Open,
        _position: &mut Position<'_, '_, Definition>,
    ) -> Result<(), String> {
        Ok(())
    }

    /// Whether every child adds the same amount for each unit of weight, so that the walker need
    /// decode no payload and calls [`Self::add_by_weight`] in place of [`Self::add_child`].
    fn adds_by_weight() -> bool {
        false
    }

    /// Adds `weight` copies of a child that adds the same amount whatever its payload.
    fn add_by_weight(_open: &mut Self::Open, _weight: ZWeight, _side: Side) -> Result<(), String> {
        Err("this hook decodes each child's payload".into())
    }

    /// Adds `weight` copies of a decoded child.
    fn add_child(
        open: &mut Self::Open,
        key: &Key,
        payload: &Payload,
        weight: ZWeight,
        side: Side,
    ) -> Result<(), String>;

    /// The node closes: emits its rows into the readers. Nodes close in ascending order, so the
    /// rows arrive ascending. `counted` is [`Self::counts`] at the node's opening.
    fn close(&mut self, node: Self::Node, counted: bool, open: Self::Open) -> Result<(), String>;

    /// The hook's readers that note their requests in the capture of `Dlt`.
    fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>>;
}

/// The node whose children the walker is accumulating.
struct OpenNode<H: NodeHook> {
    node: H::Node,
    /// The node's request prefix: the first `request_width` bytes of its key and its children's.
    prefix: Vec<u8>,
    /// Whether the counting reader requests the node. A node that is open for another reason is
    /// open for the readers that every open node requests alone.
    counted: bool,
    state: H::Open,
}

/// The walk over a node's children, for the hook `H`.
pub(crate) struct NodeWalker<H: NodeHook> {
    hook: H,
    open: Option<OpenNode<H>>,
    /// The request prefix of the last node the scan has reached, at its own entry or at its
    /// first child, so that a node is visited once.
    reached: Option<Vec<u8>>,
}

impl<H: NodeHook> NodeWalker<H> {
    pub(crate) fn around(hook: H) -> Self {
        Self {
            hook,
            open: None,
            reached: None,
        }
    }

    /// The hook's readers for the capture of `Dlt`.
    pub(crate) fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        self.hook.capture_readers()
    }

    /// The hook builds every reader's rows, so the routing has none to fill.
    pub(crate) fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>> {
        Vec::new()
    }

    /// The hook, once the scan has closed every node, to seal its readers.
    pub(crate) fn into_hook(self) -> Result<H, String> {
        if self.open.is_some() {
            return Err("a node is still open: the scan did not finish the query".into());
        }
        Ok(self.hook)
    }

    /// Closes the open node, if any.
    fn close_node(&mut self) -> Result<(), String> {
        let Some(open) = self.open.take() else {
            return Ok(());
        };
        self.hook.close(open.node, open.counted, open.state)
    }

    /// The node step: closes the node before this one, and opens this one if the counting reader
    /// requests it or `open_anyway` says so for the node's request prefix (the view's other
    /// reason: V4's `ΔO` has a row here, V18's chain put the order in `ΔJ`, V22's `ΔC` has a row
    /// here).
    pub(crate) fn node_position(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        open_anyway: impl FnOnce(&[u8]) -> bool,
    ) -> Result<(), String> {
        self.open_node(position, open_anyway, true)
    }

    /// Opens the node at the position, if it is to open. `at_own_entry` says whether the position
    /// is the node's own entry and not its first child.
    fn open_node(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        open_anyway: impl FnOnce(&[u8]) -> bool,
        at_own_entry: bool,
    ) -> Result<(), String> {
        self.close_node()?;
        let folded = position.key().ok_or("a routed position has a key")?;
        let prefix = self.node_prefix(folded)?;
        self.reached = Some(prefix.clone());
        let counted = self.hook.counts(&prefix);
        if !counted && !open_anyway(&prefix) {
            return Ok(());
        }
        let node = H::node_of(&Definition::unfold(folded)?)?;
        let mut state = self.hook.open(&node, &prefix)?;
        if at_own_entry {
            H::read_own_entry(&mut state, position)?;
        }
        self.open = Some(OpenNode {
            node,
            prefix,
            counted,
            state,
        });
        Ok(())
    }

    /// The request prefix of the node at or above `folded`.
    fn node_prefix(&self, folded: &[u8]) -> Result<Vec<u8>, String> {
        Ok(folded
            .get(..self.hook.request_width())
            .ok_or_else(|| format!("key {folded:?} is shorter than its node's request prefix"))?
            .to_vec())
    }

    /// The child step: adds the children at this position to the open node, before (`Old`) and
    /// after (`Old` plus `Dlt`), if they belong to it. The caller calls it at the children's
    /// stream only. A hook that adds by weight reads `Old`'s weight at the position and decodes no
    /// payload.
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
            self.open_node(position, |_| false, false)?;
        }
        let Some(open) = self.open.as_mut() else {
            return Ok(());
        };
        let folded = position.key().ok_or("a routed position has a key")?;
        if !folded.starts_with(&open.prefix) {
            return Ok(());
        }
        if H::adds_by_weight() {
            let old_weight = position.old_weight()?;
            H::add_by_weight(&mut open.state, old_weight, Side::Old)?;
            let dlt_weight: ZWeight = position.dlt().iter().map(|(_, weight)| weight).sum();
            return H::add_by_weight(&mut open.state, dlt_weight, Side::Dlt);
        }
        let key = Definition::unfold(folded)?;
        for (payload, weight) in position.dlt() {
            H::add_child(&mut open.state, &key, payload, *weight, Side::Dlt)?;
        }
        if position.in_old() {
            for (payload, weight) in &position.decoded()?.old {
                H::add_child(&mut open.state, &key, payload, *weight, Side::Old)?;
            }
        }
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
