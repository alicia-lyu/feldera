//! The partner reads that COL's views share, and the readers of one transaction, sealed.
//!
//! Views that read the same relation in the same state through the same node make one partner
//! read, not one each ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md)).
//! The partner side of such a read, the rows it keeps, is shared; the request side is a list of
//! sources, one for each consumer that is built. COL has four shared reads and the chain's `J⁺`,
//! which has only a request side to share:
//!
//! | Shared reader | Partner side | Sources (consumer: driving delta) |
//! | --- | --- | --- |
//! | `C⁺` ([`CustomersAfter`]) | the customers after the transaction, at depth 1, the chain's customer columns | the chain: `ΔO`; V22: `ΔO` (both [`CustomersAfter`] as a request source); V13: `ΔO` ([`OrderDriving`](crate::q13::OrderDriving)) |
//! | `O⁻` ([`OrdersBefore`]) | the orders before the transaction, at depth 1, the chain's order rows | the chain: `ΔC` ([`OrdersBefore`] as a request source); V13: `ΔC` ([`CustomerDriving`](crate::q13::CustomerDriving)) and `ΔO` ([`OrderDriving`](crate::q13::OrderDriving)) |
//! | `O⁺` ([`OrdersAfterPartner`]) | the orders after the transaction, at depth 2, `(o_orderdate, o_orderpriority)` | V12: the lines of `ΔL` that pass σ ([`PassingLines`](crate::q12::PassingLines)); V4: its late lines ([`LateLines`](crate::q4::LateLines)) |
//! | `L⁻` ([`LinesBeforePartner`]) | the lines before the transaction, at depth 2, every column the views read | the chain: `ΔJ`, requested by its hook ([`ChainJoin`]); V12: `ΔO` ([`OrdersDriving`](crate::col_deltas::OrdersDriving)) |
//!
//! The chain's `J⁺` ([`crate::col_chain`]) and the aggregates' `N⁺` and `D⁻` ([`crate::q4`],
//! [`crate::q22`]) are hook-built or have one consumer, so they stay with their query.
//!
//! [`SharedReaders`] holds the four shared readers for one transaction. Each query that reads one
//! registers its source when it is built ([`crate::q3::ChainQuery`], [`crate::q12::Q12Query`],
//! [`crate::q4::Q4Query`], [`crate::q22::Q22Query`], [`crate::q13::Q13Query`]), so a reader has
//! exactly the sources of the built views, and a view
//! outside the set adds nothing. A further view whose read an existing shared reader serves adds
//! its source there; a read nobody shares adds a field.
//!
//! [`ColViews::collect`] builds the list of queries from the view set and lets
//! [`ColTransaction::scan`](crate::col_transaction::ColTransaction::scan) run them over the shared
//! readers; [`CollectedReaders`] is what the scan leaves, sealed for the joins.

use std::{collections::BTreeMap, sync::Mutex};

use dbsp::{
    trace::merged_index::{
        DeltaReader, DrivingDelta, JoinPartner, PartnerDefinition, PartnerState, RequestSource,
        SealedSharedReader, SharedReader, SourceCounts, StoredReader,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup2, Tup3},
    DBData, OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlString};

use super::{
    col_deltas::{line_columns, line_row, LineRow},
    col_views::{order_request, ColView, ColViews, NamedReaderCounts, ViewSet},
    q12::Q12Sources,
    q13::{Q13Query, Q13Readers},
    q18::{Q18Query, Q18Readers},
    q21::{Q21Query, Q21Readers},
    q22::{Q22Query, Q22Readers},
    q3::{ChainQuery, ChainReaders, CustomersAfter, OrdersBefore},
    q4::{Q4Query, Q4Readers},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// A node of the trie at which the views match: `(custkey, orderkey)`.
pub type OrderNode = Tup2<i64, i64>;

/// The columns of an order that `O⁺` holds: `(o_orderdate, o_orderpriority, o_orderstatus)`, the
/// columns that V12, V4 and V21 read.
pub type OrderAfter = Tup3<Date, SqlString, SqlString>;

/// The orders after or in `ΔO`, indexed by their node ([`OrderAfter`]).
pub type OrdersByNodeVector = OrdIndexedZSet<OrderNode, OrderAfter>;

/// The line items, indexed by their node, with every column the views read ([`LineRow`]).
pub type LinesByNodeVector = OrdIndexedZSet<OrderNode, LineRow>;

// ---- The partner sides of the two shared readers ----

/// `O⁺`'s partner side: the orders after the transaction ([`OrderAfter`]).
pub struct OrdersAfterPartner;

impl PartnerDefinition for OrdersAfterPartner {
    type Index = Definition;
    type Key = OrderNode;
    type Val = OrderAfter;
    type Class = JoinPartner;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;

    fn unfold_partner(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        match (key, payload) {
            (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
                Tup2(key.custkey, key.orderkey),
                Tup3(
                    payload.o_orderdate,
                    payload.o_orderpriority.clone(),
                    payload.o_orderstatus.clone(),
                ),
            )),
            other => Err(format!("expected an Orders entry, found {other:?}")),
        }
    }
}

/// `L⁻`'s partner side: the lines before the transaction, every one of a requested order.
pub struct LinesBeforePartner;

impl PartnerDefinition for LinesBeforePartner {
    type Index = Definition;
    type Key = OrderNode;
    type Val = LineRow;
    type Class = JoinPartner;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 2;

    fn unfold_partner(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        match (key, payload) {
            (
                Key::LineitemByCustkeyOrderkeyLinenumber(key),
                Payload::LineitemByCustkeyOrderkeyLinenumber(payload),
            ) => Ok((
                Tup2(key.custkey, key.orderkey),
                line_row(key.linenumber, &line_columns(payload)),
            )),
            other => Err(format!("expected a Lineitem entry, found {other:?}")),
        }
    }
}

/// The chain's source on `L⁻`: `ΔJ`, a join of intermediate results that the chain's hook
/// computes and requests, so the source has no driving stream.
pub struct ChainJoin;

impl RequestSource for ChainJoin {
    type Index = Definition;
    type DeltaKey = OrderNode;
    type DeltaVal = ();
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Join;
}

// ---- The shared readers of one transaction ----

/// The four readers that more than one view shares, for one transaction. The scan's caller owns
/// them, and each query registers its request sources when it is built, so a source exists only
/// for a built view.
pub struct SharedReaders {
    /// `C⁺`: the customers after the transaction.
    pub customers_after: SharedReader<CustomersAfter>,
    /// `O⁻`: the orders before the transaction.
    pub orders_before: SharedReader<OrdersBefore>,
    /// `O⁺`: the orders after the transaction.
    pub orders_after: SharedReader<OrdersAfterPartner>,
    /// `L⁻`: the lines before the transaction.
    pub lines_before: SharedReader<LinesBeforePartner>,
}

impl SharedReaders {
    /// Four readers with no source yet.
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            customers_after: SharedReader::new()?,
            orders_before: SharedReader::new()?,
            orders_after: SharedReader::new()?,
            lines_before: SharedReader::new()?,
        })
    }

    /// The sources of the readers, which note requests in the capture of `Dlt`.
    pub fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        let mut readers: Vec<&mut dyn DeltaReader<Definition>> = Vec::new();
        readers.extend(
            self.customers_after
                .sources_mut()
                .iter_mut()
                .map(|source| source as &mut dyn DeltaReader<Definition>),
        );
        readers.extend(
            self.orders_before
                .sources_mut()
                .iter_mut()
                .map(|source| source as &mut dyn DeltaReader<Definition>),
        );
        readers.extend(
            self.orders_after
                .sources_mut()
                .iter_mut()
                .map(|source| source as &mut dyn DeltaReader<Definition>),
        );
        readers.extend(
            self.lines_before
                .sources_mut()
                .iter_mut()
                .map(|source| source as &mut dyn DeltaReader<Definition>),
        );
        readers
    }

    /// The readers, for the routing: a reader with no source keeps nothing.
    pub fn stored_readers(&mut self) -> [&mut dyn StoredReader<Definition>; 4] {
        [
            &mut self.customers_after,
            &mut self.orders_before,
            &mut self.orders_after,
            &mut self.lines_before,
        ]
    }
}

// ---- The readers of one transaction, sealed ----

/// The readers of one transaction, sealed by [`ColViews::collect`]. Nothing in it changes after
/// `collect`, so it is `Sync` and the joins' callbacks share it without a lock. A query's part
/// exists only if its views are built.
pub(crate) struct CollectedReaders {
    chain: Option<ChainReaders>,
    q12: Option<Q12Sources>,
    q4: Option<Q4Readers>,
    q18: Option<Q18Readers>,
    q22: Option<Q22Readers>,
    q13: Option<Q13Readers>,
    q21: Option<Q21Readers>,
    pub(crate) customers_after: SealedSharedReader<CustomersAfter>,
    pub(crate) orders_before: SealedSharedReader<OrdersBefore>,
    pub(crate) orders_after: SealedSharedReader<OrdersAfterPartner>,
    pub(crate) lines_before: SealedSharedReader<LinesBeforePartner>,
}

impl CollectedReaders {
    /// Seals the shared readers and each built query's readers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn seal(
        chain: Option<ChainQuery>,
        q12: Option<Q12Sources>,
        q4: Option<Q4Query>,
        q18: Option<Q18Query>,
        q22: Option<Q22Query>,
        q13: Option<Q13Query>,
        q21: Option<Q21Query>,
        shared: SharedReaders,
    ) -> Result<Self, String> {
        Ok(Self {
            chain: chain.map(ChainQuery::into_collected).transpose()?,
            q12,
            q4: q4.map(Q4Query::into_collected).transpose()?,
            q18: q18.map(Q18Query::into_collected).transpose()?,
            q22: q22.map(Q22Query::into_collected).transpose()?,
            q13: q13.map(Q13Query::into_collected),
            q21: q21.map(Q21Query::into_collected).transpose()?,
            customers_after: shared.customers_after.into_sealed()?,
            orders_before: shared.orders_before.into_sealed()?,
            orders_after: shared.orders_after.into_sealed()?,
            lines_before: shared.lines_before.into_sealed()?,
        })
    }

    /// The chain's readers, if V3, V10, or V5 is built.
    #[cfg(test)]
    pub(crate) fn chain_readers(&self) -> Option<&ChainReaders> {
        self.chain.as_ref()
    }

    /// The chain's readers. The circuit is built for the same view set as the collection, so a
    /// join reads them only if V3, V10, or V5 is built; anything else is a bug.
    pub(crate) fn chain(&self) -> &ChainReaders {
        self.chain
            .as_ref()
            .expect("the chain's readers exist only if V3, V10, or V5 is built")
    }

    /// Q4's readers. As [`chain`](Self::chain), they exist only if V4 is built.
    pub(crate) fn q4(&self) -> &Q4Readers {
        self.q4
            .as_ref()
            .expect("Q4's readers exist only if V4 is built")
    }

    /// Q18's readers. As [`chain`](Self::chain), they exist only if V18 is built.
    pub(crate) fn q18(&self) -> &Q18Readers {
        self.q18
            .as_ref()
            .expect("Q18's readers exist only if V18 is built")
    }

    /// Q22's readers. As [`chain`](Self::chain), they exist only if V22 is built.
    pub(crate) fn q22(&self) -> &Q22Readers {
        self.q22
            .as_ref()
            .expect("Q22's readers exist only if V22 is built")
    }

    /// Q13's sources on the shared readers. As [`chain`](Self::chain), they exist only if V13 is
    /// built.
    pub(crate) fn q13(&self) -> &Q13Readers {
        self.q13
            .as_ref()
            .expect("Q13's sources exist only if V13 is built")
    }

    /// Q21's readers. As [`chain`](Self::chain), they exist only if V21 is built.
    pub(crate) fn q21(&self) -> &Q21Readers {
        self.q21
            .as_ref()
            .expect("Q21's readers exist only if V21 is built")
    }

    /// Q12's sources on the shared readers. They exist only if V12 is built.
    #[cfg(test)]
    pub(crate) fn q12(&self) -> &Q12Sources {
        self.q12
            .as_ref()
            .expect("Q12's sources exist only if V12 is built")
    }

    /// What each reader did, under the views that use it: a shared reader's work is shared, so
    /// it is reported once under the names of its consumers, not split by view. Only `sources`
    /// is split: each built consumer's own counts, before the union. The chain is one consumer
    /// of `L⁻`, labeled by its built views (`V3+V10+V5`).
    pub(crate) fn counts(&self, views: ViewSet) -> Vec<NamedReaderCounts> {
        let chain_label = consumers(views, &CHAIN_VIEWS);
        let mut counts = Vec::new();
        let mut customers_sources = Vec::new();
        if let Some(chain) = &self.chain {
            customers_sources.push((
                chain_label,
                self.customers_after.source_counts(chain.customers_source),
            ));
        }
        if let Some(q22) = &self.q22 {
            customers_sources.push((
                ColView::V22.name(),
                self.customers_after.source_counts(q22.customers_source),
            ));
        }
        if let Some(q13) = &self.q13 {
            customers_sources.push((
                ColView::V13.name(),
                self.customers_after.source_counts(q13.customers),
            ));
        }
        if !customers_sources.is_empty() {
            counts.push(NamedReaderCounts::new(
                consumers(views, &CUSTOMERS_AFTER_VIEWS),
                "C+",
                self.customers_after.counts(),
                customers_sources,
            ));
        }
        // V13 has two sources on `O⁻`, one for each driving delta; they are reported as one
        // consumer, the sum of their requests and filtered entries (each counted before the
        // union).
        let mut orders_before_sources = Vec::new();
        if let Some(chain) = &self.chain {
            orders_before_sources.push((
                chain_label,
                self.orders_before.source_counts(chain.orders_source),
            ));
        }
        if let Some(q13) = &self.q13 {
            let by_customers = self.orders_before.source_counts(q13.orders_by_customers);
            let by_orders = self.orders_before.source_counts(q13.orders_by_orders);
            orders_before_sources.push((
                ColView::V13.name(),
                SourceCounts {
                    requests: by_customers.requests + by_orders.requests,
                    entries_filtered: by_customers.entries_filtered + by_orders.entries_filtered,
                },
            ));
        }
        if !orders_before_sources.is_empty() {
            counts.push(NamedReaderCounts::new(
                consumers(views, &ORDERS_BEFORE_VIEWS),
                "O-",
                self.orders_before.counts(),
                orders_before_sources,
            ));
        }
        if let Some(chain) = &self.chain {
            counts.extend(chain.counts(chain_label));
        }
        let mut orders_sources = Vec::new();
        if let Some(q12) = &self.q12 {
            orders_sources.push((
                ColView::V12.name(),
                self.orders_after.source_counts(q12.orders),
            ));
        }
        if let Some(q4) = &self.q4 {
            orders_sources.push((
                ColView::V4.name(),
                self.orders_after.source_counts(q4.orders_source),
            ));
        }
        if let Some(q21) = &self.q21 {
            orders_sources.push((
                ColView::V21.name(),
                self.orders_after.source_counts(q21.orders_source),
            ));
        }
        if !orders_sources.is_empty() {
            counts.push(NamedReaderCounts::new(
                consumers(views, &[ColView::V12, ColView::V4, ColView::V21]),
                "O+",
                self.orders_after.counts(),
                orders_sources,
            ));
        }
        let mut lines_sources = Vec::new();
        if let Some(chain) = &self.chain {
            lines_sources.push((
                chain_label,
                self.lines_before.source_counts(chain.lines_source),
            ));
        }
        if let Some(q12) = &self.q12 {
            lines_sources.push((
                ColView::V12.name(),
                self.lines_before.source_counts(q12.lines),
            ));
        }
        // V21 has two sources on `L⁻`, reported as one consumer, the sum of their requests and
        // filtered entries (each counted before the union), as V13's on `O⁻`.
        if let Some(q21) = &self.q21 {
            let by_late_lines = self.lines_before.source_counts(q21.late_lines_source);
            let by_orders = self.lines_before.source_counts(q21.orders_driving_source);
            lines_sources.push((
                ColView::V21.name(),
                SourceCounts {
                    requests: by_late_lines.requests + by_orders.requests,
                    entries_filtered: by_late_lines.entries_filtered + by_orders.entries_filtered,
                },
            ));
        }
        if !lines_sources.is_empty() {
            counts.push(NamedReaderCounts::new(
                consumers(views, &LINES_BEFORE_VIEWS),
                "L-",
                self.lines_before.counts(),
                lines_sources,
            ));
        }
        if let Some(q4) = &self.q4 {
            counts.extend(q4.counts());
        }
        if let Some(q18) = &self.q18 {
            counts.extend(q18.counts());
        }
        if let Some(q22) = &self.q22 {
            counts.extend(q22.counts());
        }
        if let Some(q21) = &self.q21 {
            counts.extend(q21.counts());
        }
        counts
    }
}

/// The views that consume the chain `C ⋈ O ⋈ L`: its readers are reported under their names.
pub(crate) const CHAIN_VIEWS: [ColView; 6] = [
    ColView::V3,
    ColView::V10,
    ColView::V5,
    ColView::V18,
    ColView::V7,
    ColView::V8,
];

/// The views that read `C⁺`: the chain's consumers, V22 and V13.
pub(crate) const CUSTOMERS_AFTER_VIEWS: [ColView; 8] = [
    ColView::V3,
    ColView::V10,
    ColView::V5,
    ColView::V18,
    ColView::V7,
    ColView::V8,
    ColView::V22,
    ColView::V13,
];

/// The views that read `O⁻`: the chain's consumers and V13.
pub(crate) const ORDERS_BEFORE_VIEWS: [ColView; 7] = [
    ColView::V3,
    ColView::V10,
    ColView::V5,
    ColView::V18,
    ColView::V7,
    ColView::V8,
    ColView::V13,
];

/// The views that read `L⁻`: the chain's consumers and V12.
pub(crate) const LINES_BEFORE_VIEWS: [ColView; 8] = [
    ColView::V3,
    ColView::V10,
    ColView::V5,
    ColView::V18,
    ColView::V7,
    ColView::V8,
    ColView::V12,
    ColView::V21,
];

/// The names of the built views among `among`, joined with `+`: `"V12+V4"`. A shared reader is
/// reported under them. A label is built once for each set of views and kept for the life of the
/// process (there are at most 2^10), since the reports hold `&'static str`.
pub(crate) fn consumers(views: ViewSet, among: &[ColView]) -> &'static str {
    static LABELS: Mutex<BTreeMap<u16, &'static str>> = Mutex::new(BTreeMap::new());
    let named: Vec<ColView> = ColView::ALL
        .into_iter()
        .filter(|view| views.contains(*view) && among.contains(view))
        .collect();
    let mask = named
        .iter()
        .fold(0u16, |mask, view| mask | 1 << *view as u16);
    let mut labels = LABELS
        .lock()
        .expect("the label table is never left poisoned");
    labels.entry(mask).or_insert_with(|| {
        let label = named
            .iter()
            .map(|view| view.name())
            .collect::<Vec<_>>()
            .join("+");
        Box::leak(label.into_boxed_str())
    })
}

// ---- The partner reads of the shared readers ----

impl ColViews {
    /// `O⁺`: the orders after the transaction at the nodes of `delta`, each with `Old`'s row and
    /// `Dlt`'s, consolidated. V12 reads it at the lines of `ΔL` that pass σ, V4 at the orders of
    /// `ΔD`, whose keys are late lines of `ΔL`. Only the keys of `delta` matter, for the contract
    /// check.
    pub fn orders_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<OrdersByNodeVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.orders_after,
            delta,
            order_request,
            "O⁺",
        )
    }

    /// `L⁻`: the lines before the transaction at the nodes of `delta`: every line of each
    /// requested order, σ unapplied. The chain reads it at `ΔJ`, V12 at `ΔO`.
    pub fn lines_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<OrderNode, V>>,
    ) -> Result<SpineSnapshot<LinesByNodeVector>, String> {
        self.transaction.views().partner(
            |readers| &readers.lines_before,
            delta,
            order_request,
            "L⁻",
        )
    }
}

#[cfg(test)]
mod tests;
