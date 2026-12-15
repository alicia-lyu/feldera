//! The one query of COL's scan, with the partner reads that its views share.
//!
//! Views that read the same relation in the same state through the same node make one partner
//! read, not one each ([view-sharing.md](../../../docs/design/merged-index/view-sharing.md)).
//! The partner side of such a read, the rows it keeps, is shared; the request side is a list of
//! sources, one for each consumer, so that a consumer outside the build's view set asks for
//! nothing. COL has two shared reads and the chain's `J⁺`, which has only a request side to
//! share:
//!
//! | Shared reader | Partner side | Sources (consumer: driving delta) |
//! | --- | --- | --- |
//! | `O⁺` ([`OrdersAfterPartner`]) | the orders after the transaction, at depth 2, `(o_orderdate, o_orderpriority)` | V12: the lines of `ΔL` that pass σ ([`PassingLines`](crate::q12::PassingLines)); V4: its late lines ([`LateLines`](crate::q4::LateLines)) |
//! | `L⁻` ([`LinesBeforePartner`]) | the lines before the transaction, at depth 2, every column the views read | the chain: `ΔJ`, requested by its hook ([`ChainJoin`]); V12: `ΔO` ([`OrdersDriving`]) |
//!
//! The chain's `C⁺`, `O⁻` and `J⁺` ([`crate::col_chain`]) and Q4's `N⁺` and `D⁻` ([`crate::q4`])
//! are hook-built or have one consumer, so they stay unshared.
//!
//! [`ColScan`] is the one [`ColQuery`] of a COL transaction. It owns the chain, Q4's hook, and the
//! two shared readers, because the chain's hook puts requests into `L⁻` and the routing fills
//! every reader at every position. The view set decides which parts run: the chain's steps and
//! readers when V3 or V10 is built, Q4's hook when V4 is, and a shared reader's sources enabled by
//! their consumers' views. A part that does not run asks for no request, so its readers stay empty.

use dbsp::{
    trace::merged_index::{
        route, DeltaReader, DrivingDelta, PartnerDefinition, PartnerState, Position, RequestSource,
        SealedSharedReader, SharedReader, SourceId, StoredReader,
    },
    typed_batch::SpineSnapshot,
    utils::Tup2,
    DBData, OrdIndexedZSet,
};
use feldera_sqllib::{Date, SqlString};

use super::{
    col_chain::ColumnChain,
    col_deltas::{line_columns, line_row, LineRow, OrdersDriving},
    col_transaction::ColQuery,
    col_views::{order_request, ColView, ColViews, NamedReaderCounts, ViewSet},
    q12::PassingLines,
    q3::{new_chain, ChainColumnsCol, ChainReaders},
    q4::{LateLines, Q4Hook, Q4Readers},
    CustomerOrdersLineitemDefinition as Definition, Key, Payload,
    INDEX_ID_LINEITEM_BY_CUSTKEY_ORDERKEY_LINENUMBER, INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY,
};

/// A node of the trie at which the views match: `(custkey, orderkey)`.
pub type OrderNode = Tup2<i64, i64>;

/// The orders after or in `ΔO`, indexed by their node: `(o_orderdate, o_orderpriority)`, the
/// columns that V12 and V4 read.
pub type OrdersByNodeVector = OrdIndexedZSet<OrderNode, Tup2<Date, SqlString>>;

/// The line items, indexed by their node, with every column the views read ([`LineRow`]).
pub type LinesByNodeVector = OrdIndexedZSet<OrderNode, LineRow>;

// ---- The partner sides of the two shared readers ----

/// `O⁺`'s partner side: the orders after the transaction, `(o_orderdate, o_orderpriority)`.
pub struct OrdersAfterPartner;

impl PartnerDefinition for OrdersAfterPartner {
    type Index = Definition;
    type Key = OrderNode;
    type Val = Tup2<Date, SqlString>;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_ORDERS_BY_CUSTKEY_ORDERKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 2;

    fn unfold_partner(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        match (key, payload) {
            (Key::OrdersByCustkeyOrderkey(key), Payload::OrdersByCustkeyOrderkey(payload)) => Ok((
                Tup2(key.custkey, key.orderkey),
                Tup2(payload.o_orderdate, payload.o_orderpriority.clone()),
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

// ---- The scan ----

/// The sources of the two shared readers, to read each consumer's requests apart.
#[derive(Clone, Copy)]
pub(crate) struct SharedSources {
    pub(crate) orders_v12: SourceId,
    pub(crate) orders_v4: SourceId,
    pub(crate) lines_chain: SourceId,
    pub(crate) lines_v12: SourceId,
}

/// The one query of a COL transaction: the chain of V3 and V10, Q4's hook, and the shared readers
/// of V12 and V4 (and the chain), run for the views of a [`ViewSet`].
pub(crate) struct ColScan {
    run_chain: bool,
    run_q4: bool,
    chain: ColumnChain<ChainColumnsCol>,
    chain_line_sources: [SourceId; 2],
    q4: Q4Hook,
    orders_after: SharedReader<OrdersAfterPartner>,
    lines_before: SharedReader<LinesBeforePartner>,
    sources: SharedSources,
}

impl ColScan {
    pub(crate) fn new(views: ViewSet) -> Result<Self, String> {
        let (chain, chain_line_sources) = new_chain(views)?;
        let run_chain = views.contains(ColView::V3) || views.contains(ColView::V10);
        let mut orders_after = SharedReader::new()?;
        let mut lines_before = SharedReader::new()?;
        let sources = SharedSources {
            orders_v12: orders_after.add_source::<PassingLines>(views.contains(ColView::V12))?,
            orders_v4: orders_after.add_source::<LateLines>(views.contains(ColView::V4))?,
            lines_chain: lines_before.add_source::<ChainJoin>(run_chain)?,
            lines_v12: lines_before.add_source::<OrdersDriving>(views.contains(ColView::V12))?,
        };
        Ok(Self {
            run_chain,
            run_q4: views.contains(ColView::V4),
            chain,
            chain_line_sources,
            q4: Q4Hook::new()?,
            orders_after,
            lines_before,
            sources,
        })
    }

    /// Seals every reader, so that the worker thread can share them.
    pub(crate) fn into_collected(self) -> Result<CollectedReaders, String> {
        Ok(CollectedReaders {
            chain: ChainReaders::seal(self.chain, self.chain_line_sources)?,
            q4: self.q4.into_collected()?,
            orders_after: self.orders_after.into_sealed()?,
            lines_before: self.lines_before.into_sealed()?,
            sources: self.sources,
        })
    }
}

impl ColQuery for ColScan {
    /// The readers that note requests in the capture of `Dlt`. The chain's and Q4's are listed
    /// only if their views are built: their readers are driven whether or not a view uses them.
    /// The shared readers list their sources, which a disabled source leaves out.
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        let mut readers: Vec<&mut dyn DeltaReader<Definition>> = Vec::new();
        if self.run_chain {
            readers.extend(self.chain.capture_readers());
        }
        if self.run_q4 {
            readers.push(self.q4.capture_reader());
        }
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

    fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String> {
        if self.run_chain {
            self.chain.enter_group(prefix)?;
        }
        if self.run_q4 {
            self.q4.enter_group()?;
        }
        Ok(())
    }

    /// The hooks' steps (the chain's: `J⁺` and `ΔJ`; Q4's: the counts of an order), then the
    /// routing of every stored reader. A reader that no consumer requests keeps nothing.
    fn visit(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String> {
        if self.run_chain {
            let lines = self.lines_before.source_mut(self.sources.lines_chain);
            self.chain.steps(position, lines)?;
        }
        if self.run_q4 {
            self.q4.step(position)?;
        }
        let mut stored: Vec<&mut dyn StoredReader<Definition>> = Vec::new();
        if self.run_chain {
            stored.extend(self.chain.stored_readers());
        }
        stored.push(&mut self.orders_after);
        stored.push(&mut self.lines_before);
        route(position, &mut stored)
    }

    fn finish(&mut self) -> Result<(), String> {
        if self.run_q4 {
            self.q4.finish()?;
        }
        Ok(())
    }
}

// ---- The readers of one transaction, sealed ----

/// The readers of one transaction, sealed by [`ColViews::collect`]. Nothing in it changes after
/// `collect`, so it is `Sync` and the joins' callbacks share it without a lock.
pub(crate) struct CollectedReaders {
    pub(crate) chain: ChainReaders,
    pub(crate) q4: Q4Readers,
    pub(crate) orders_after: SealedSharedReader<OrdersAfterPartner>,
    pub(crate) lines_before: SealedSharedReader<LinesBeforePartner>,
    pub(crate) sources: SharedSources,
}

impl CollectedReaders {
    /// What each reader did, under the views that use it: a shared reader's work is shared, so
    /// it is reported once under the names of its consumers, not split by view. Only
    /// `requests_by_view` is split: each built consumer's own requests, before the union. The
    /// chain is one consumer of `L⁻`, labeled `V3+V10`.
    pub(crate) fn counts(&self, views: ViewSet) -> Vec<NamedReaderCounts> {
        let chain = consumers(views, &[ColView::V3, ColView::V10]);
        let mut counts = Vec::new();
        if !chain.is_empty() {
            counts.extend(self.chain.counts(chain, views));
        }
        if views.contains(ColView::V12) || views.contains(ColView::V4) {
            let reader = &self.orders_after;
            let sources = [
                (ColView::V12, self.sources.orders_v12),
                (ColView::V4, self.sources.orders_v4),
            ];
            counts.push(NamedReaderCounts::new(
                consumers(views, &[ColView::V12, ColView::V4]),
                "O+",
                reader.counts(),
                sources
                    .into_iter()
                    .filter(|(view, _)| views.contains(*view))
                    .map(|(view, id)| (view.name(), reader.source_counts(id).requests))
                    .collect(),
            ));
        }
        if !chain.is_empty() || views.contains(ColView::V12) {
            let reader = &self.lines_before;
            let mut by_view = Vec::new();
            if !chain.is_empty() {
                by_view.push((
                    chain,
                    reader.source_counts(self.sources.lines_chain).requests,
                ));
            }
            if views.contains(ColView::V12) {
                by_view.push(("V12", reader.source_counts(self.sources.lines_v12).requests));
            }
            counts.push(NamedReaderCounts::new(
                consumers(views, &[ColView::V3, ColView::V10, ColView::V12]),
                "L-",
                reader.counts(),
                by_view,
            ));
        }
        if views.contains(ColView::V4) {
            counts.extend(self.q4.counts());
        }
        counts
    }
}

/// The names of the built views among `among`, joined with `+`: `"V12+V4"`. A shared reader is
/// reported under them.
pub(crate) fn consumers(views: ViewSet, among: &[ColView]) -> &'static str {
    const LABELS: [&str; 16] = [
        "",
        "V3",
        "V12",
        "V3+V12",
        "V4",
        "V3+V4",
        "V12+V4",
        "V3+V12+V4",
        "V10",
        "V3+V10",
        "V12+V10",
        "V3+V12+V10",
        "V4+V10",
        "V3+V4+V10",
        "V12+V4+V10",
        "V3+V12+V4+V10",
    ];
    let mask = ColView::ALL
        .iter()
        .enumerate()
        .filter(|(_, view)| views.contains(**view) && among.contains(view))
        .fold(0, |mask, (position, _)| mask | 1 << position);
    LABELS[mask]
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
