//! The transaction state of every MI_P view: one publication, one scan, and
//! the partner reads that the views share.
//!
//! Every view joins Part with a table below it, on `partkey`: V14, V17 and V19
//! with Lineitem, V2, V16 and V20 with Partsupp, and V9 with the join of the two.
//! So each reads the part after the transaction for the rows of its child, and
//! the children before it for the rows of `ΔP`: `ΔV = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP`, or the
//! same with Partsupp. Reads that
//! agree on the stream, the state and the request depth are one reader, with
//! one request source for each distinct driving row set
//! (`docs/design/merged-index/view-sharing.md`):
//!
//! | Shared reader | Keeps | Sources (views: driving delta) |
//! | --- | --- | --- |
//! | `P⁺` ([`PartsAfterPartner`]) | the parts after the transaction, depth 1 | V9, V14 and V17: every line of `ΔL` ([`LinesDriving`]); V19: the lines that pass σ ([`PassingLines`]); V2, V9, V16 and V20: every row of `ΔPS` ([`SuppliesDriving`]) |
//! | `L⁻` ([`LinesBeforePartner`]) | the lines before the transaction, depth 1 | V14, V17 and V19: every row of `ΔP` ([`PartsDriving`]) |
//! | `PS⁻` ([`SuppliesBeforePartner`]) | the supplies before the transaction, depth 1 | V2, V16 and V20: every row of `ΔP` |
//!
//! Every request is a part group, so `P⁺` is a path read, and `L⁻` and `PS⁻` are
//! range reads of the group. V17 has four readers of its own, for its aggregate
//! and its join with it, which its hook builds while the scan passes a part
//! ([`crate::q17`]). V9 joins the
//! lines to their supplies first, at the supply, and that join to the parts, so it
//! has two readers of its own at depth 2 and one at depth 1, `J₁⁻`, which its hook
//! builds ([`crate::q9`]). `ΔJ₁` has rows at the parts of `ΔL` and `ΔPS`, so V9's
//! sources on `P⁺` are those of V14 and of V2. V2, V9 and V16 also read
//! tables outside the index, Supplier, Nation, Region and Orders: the circuit
//! joins them above a sort boundary, and nothing here knows of them.
//!
//! The order of a transaction is `ColViews`'s: the caller maintains the index
//! and [`publish`](MipViews::publish)es the transaction's `Old` and `Dlt`;
//! [`collect`](MipViews::collect) reads each once; the joins take their partner
//! reads from the sealed readers; [`finish`](MipViews::finish) releases them
//! once the view transaction has committed. `collect` works in three steps:
//!
//! 1. [`capture`] reads `Dlt` once: the touched parts, each source's requests,
//!    and the decoded entries of `Dlt` (the parts, the supplies and the line
//!    items).
//! 2. One scan session visits the touched parts' groups over `Old` and those
//!    decoded entries. At each entry V17's and V9's hooks act, and then [`route`]
//!    copies the entry to the readers that keep it.
//! 3. [`build_deltas`] turns the decoded entries into the driving deltas `ΔP`,
//!    `ΔPS` and `ΔL` ([`crate::mip_deltas`]).
//!
//! `L⁻` and `PS⁻` are before readers: `Old`'s rows. `P⁺` is an after reader:
//! `Old`'s row plus `ΔP`'s rows, whether `Old` has the part or `ΔP` alone inserts
//! it.
//!
//! A transaction maintains a chosen set of the views ([`ViewSet`]): a view
//! outside the set registers no source, so it requests nothing.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use dbsp::{
    trace::merged_index::{
        build_deltas, capture, measure_collection, route, DeltaReader, JoinPartner,
        MergedIndexBatch, PartnerDefinition, PartnerState, Pass, Position, Published, ReaderCounts,
        RequestSource, ScanSession, SealedSharedReader, SessionCounts, SessionReads, SharedReader,
        SourceCounts, SourceId, SourceSnapshot, TransactionViews,
    },
    typed_batch::SpineSnapshot,
    DBData, OrdIndexedZSet,
};

use crate::{
    mip_deltas::{
        unfold_line, unfold_part, unfold_supply, DrivingDeltas, LineRow, LineitemByPartkeyVector,
        LinesDriving, MipDeltas, PartByPartkeyVector, PartColumns, PartNode, PartsDriving,
        PartsuppByPartkeyVector, SuppliesDriving, SupplyRow,
    },
    prefix_partkey,
    q17::{Q17Query, Q17Readers},
    q19::PassingLines,
    q9::{Q9Query, Q9Readers},
    Key, PartPartsuppLineitemDefinition as Definition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER, INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY,
    INDEX_ID_PART_BY_PARTKEY,
};

// ---- The views ----

/// A view that MI_P's one scan can maintain. A further view adds a variant
/// here, its sources to [`SharedReaders::new`], and its entry to the driver's
/// list of views.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MipView {
    V2,
    V9,
    V14,
    V16,
    V17,
    V19,
    V20,
}

impl MipView {
    /// Every view, in the order the driver lists them.
    pub const ALL: [MipView; 7] = [
        MipView::V2,
        MipView::V9,
        MipView::V14,
        MipView::V16,
        MipView::V17,
        MipView::V19,
        MipView::V20,
    ];

    /// The view's name in the driver's SQL and in [`NamedReaderCounts`].
    pub const fn name(self) -> &'static str {
        match self {
            MipView::V2 => "V2",
            MipView::V9 => "V9",
            MipView::V14 => "V14",
            MipView::V16 => "V16",
            MipView::V17 => "V17",
            MipView::V19 => "V19",
            MipView::V20 => "V20",
        }
    }

    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// A set of [`MipView`]s: the views a transaction maintains. It is a `const`
/// value, so a build can fix it from its Cargo features.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewSet(u8);

impl ViewSet {
    /// The empty set, a starting point for [`ViewSet::with`].
    pub const NONE: ViewSet = ViewSet(0);

    /// Every view.
    pub const ALL: ViewSet = ViewSet::NONE
        .with(MipView::V2, true)
        .with(MipView::V9, true)
        .with(MipView::V14, true)
        .with(MipView::V16, true)
        .with(MipView::V17, true)
        .with(MipView::V19, true)
        .with(MipView::V20, true);

    /// This set with `view` added if `enabled` (so a `const` set can follow
    /// `cfg!` flags).
    pub const fn with(self, view: MipView, enabled: bool) -> ViewSet {
        if enabled {
            ViewSet(self.0 | view.bit())
        } else {
            self
        }
    }

    pub const fn contains(self, view: MipView) -> bool {
        self.0 & view.bit() != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The names of the views of `among` that are in this set, joined with `+`:
    /// `"V14+V17"`. Empty if there are none.
    fn label(self, among: &[MipView]) -> String {
        let names: Vec<_> = among
            .iter()
            .filter(|view| self.contains(**view))
            .map(|view| view.name())
            .collect();
        names.join("+")
    }
}

// ---- The partner sides of the shared readers ----

/// `P⁺`'s partner side: the parts after the transaction.
pub struct PartsAfterPartner;

impl PartnerDefinition for PartsAfterPartner {
    type Index = Definition;
    type Key = PartNode;
    type Val = PartColumns;
    type Class = JoinPartner;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_PART_BY_PARTKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 1;

    fn unfold_partner(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_part(key, payload)
    }
}

/// `L⁻`'s partner side: the line items before the transaction, every one of a
/// requested part, with no view's predicate applied.
pub struct LinesBeforePartner;

impl PartnerDefinition for LinesBeforePartner {
    type Index = Definition;
    type Key = PartNode;
    type Val = LineRow;
    type Class = JoinPartner;
    const PARTNER_STREAM: Option<u8> =
        Some(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;

    fn unfold_partner(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_line(key, payload)
    }
}

/// `PS⁻`'s partner side: the supplies before the transaction, every one of a
/// requested part.
pub struct SuppliesBeforePartner;

impl PartnerDefinition for SuppliesBeforePartner {
    type Index = Definition;
    type Key = PartNode;
    type Val = SupplyRow;
    type Class = JoinPartner;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_PARTSUPP_BY_PARTKEY_SUPPKEY);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;

    fn unfold_partner(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_supply(key, payload)
    }
}

// ---- The readers of one transaction ----

/// A request source of a shared reader, and the built views that it serves,
/// joined with `+`. Views that ask for the same rows name one source
/// (user decision of 2026-12-16 for COL's V3 and V5).
type LabeledSource = (String, SourceId);

/// The label of a view's second source on one reader, the one that `ΔL` drives:
/// `"V17 (lines)"`. Empty if `view` is.
pub(crate) fn by_lines(view: String) -> String {
    if view.is_empty() {
        view
    } else {
        view + " (lines)"
    }
}

/// A shared reader while the scan fills it, with its sources.
struct Shared<P: PartnerDefinition<Index = Definition>> {
    reader: SharedReader<P>,
    sources: Vec<LabeledSource>,
}

impl<P: PartnerDefinition<Index = Definition>> Shared<P> {
    fn new() -> Result<Self, String> {
        Ok(Self {
            reader: SharedReader::new()?,
            sources: Vec::new(),
        })
    }

    /// Adds the source `S` for those of `consumers` that are in `views`, if
    /// there are any.
    fn add<S>(self, views: ViewSet, consumers: &[MipView]) -> Result<Self, String>
    where
        S: RequestSource<Index = Definition>,
    {
        self.add_labeled::<S>(views.label(consumers))
    }

    /// Adds the source `S` under `label`, unless the label is empty.
    fn add_labeled<S>(mut self, label: String) -> Result<Self, String>
    where
        S: RequestSource<Index = Definition>,
    {
        if !label.is_empty() {
            self.sources.push((label, self.reader.add_source::<S>()?));
        }
        Ok(self)
    }

    /// The sources, which note their requests in the capture of `Dlt`.
    fn capture_readers(&mut self) -> impl Iterator<Item = &mut dyn DeltaReader<Definition>> {
        let sources = self.reader.sources_mut().iter_mut();
        sources.map(|source| source as &mut dyn DeltaReader<Definition>)
    }

    fn seal(self) -> Result<CollectedReader<P>, String> {
        Ok(CollectedReader {
            reader: self.reader.into_sealed()?,
            sources: self.sources,
        })
    }
}

/// The readers while the scan fills them. A view outside the set adds no
/// source, and without V17 or V9 its hook and its own readers are absent.
struct SharedReaders {
    parts_after: Shared<PartsAfterPartner>,
    supplies_before: Shared<SuppliesBeforePartner>,
    lines_before: Shared<LinesBeforePartner>,
    q9: Option<Q9Query>,
    q17: Option<Q17Query>,
}

impl SharedReaders {
    /// The readers with the sources of every view in `views`.
    fn new(views: ViewSet) -> Result<Self, String> {
        use MipView::{V14, V16, V17, V19, V2, V20, V9};
        Ok(Self {
            parts_after: Shared::new()?
                .add::<LinesDriving>(views, &[V9, V14, V17])?
                .add::<PassingLines>(views, &[V19])?
                .add::<SuppliesDriving>(views, &[V2, V9, V16, V20])?,
            supplies_before: Shared::new()?.add::<PartsDriving>(views, &[V2, V16, V20])?,
            lines_before: Shared::new()?.add::<PartsDriving>(views, &[V14, V17, V19])?,
            q9: views.contains(V9).then(Q9Query::new).transpose()?,
            q17: views.contains(V17).then(Q17Query::new).transpose()?,
        })
    }

    /// Every reader and source that notes requests in the capture of `Dlt`.
    fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        let mut readers: Vec<&mut dyn DeltaReader<Definition>> = Vec::new();
        readers.extend(self.parts_after.capture_readers());
        readers.extend(self.supplies_before.capture_readers());
        readers.extend(self.lines_before.capture_readers());
        readers.extend(self.q9.iter_mut().flat_map(Q9Query::capture_readers));
        readers.extend(self.q17.iter_mut().flat_map(Q17Query::capture_readers));
        readers
    }

    /// Scans every touched group of `session`: at each position V9's and V17's hooks
    /// act, and then the entry is routed to the readers of stored rows.
    ///
    /// V9 needs every entry of a touched group: each changed row of any table is a
    /// term of its delta rule, and `J₁⁻` joins a part's lines with their supplies.
    /// Of the others, only `L⁻`, `PS⁻` and V17's hook need entries past a group's
    /// first: the hook totals every line of a part that it opens. `P⁺` keeps the
    /// part's row, whose key (the group prefix, the terminator, the part's stream
    /// id) sorts below every child's, since the terminator is below every tag. So
    /// without V9, a group that neither V17's hook opens nor a source of `L⁻` or
    /// `PS⁻` requests is left after its first entry, and the session moves on to
    /// the next group without reading the rest. Without V9 and V17, a refresh
    /// that changes only line items reads one entry per touched part.
    ///
    /// The part's row sorts first because `KeyEncoder::finish` ends a complete key
    /// with the terminator `0x00`, where a child's key goes on with a tag, `0x01` or
    /// above. COL's scan leaves no group early: it reads each one end to end.
    fn scan(&mut self, session: &mut ScanSession<'_, Definition>) -> Result<(), String> {
        while let Some(group) = session.next_group() {
            let whole_group = self.q9.is_some()
                || self.q17.as_ref().is_some_and(|q17| q17.opens(group))
                || self.lines_before.reader.contains(group)
                || self.supplies_before.reader.contains(group);
            if let Some(q9) = &mut self.q9 {
                q9.enter_group(group);
            }
            if let Some(q17) = &mut self.q17 {
                q17.enter_group(group)?;
            }
            while session.key().is_some() {
                {
                    let mut position = Position::at(session);
                    if let Some(q17) = &mut self.q17 {
                        q17.steps(&mut position)?;
                    }
                    let parts = &mut self.parts_after.reader;
                    let supplies = &mut self.supplies_before.reader;
                    let lines = &mut self.lines_before.reader;
                    if let Some(q9) = &mut self.q9 {
                        q9.steps(&mut position)?;
                        let [costs, sold_lines] = q9.stored_readers();
                        route(
                            &mut position,
                            &mut [parts, supplies, lines, costs, sold_lines],
                        )?;
                    } else {
                        route(&mut position, &mut [parts, supplies, lines])?;
                    }
                }
                if !whole_group {
                    break;
                }
                session.step();
            }
        }
        if let Some(q17) = &mut self.q17 {
            q17.finish()?;
        }
        Ok(())
    }

    fn seal(self) -> Result<CollectedReaders, String> {
        Ok(CollectedReaders {
            parts_after: self.parts_after.seal()?,
            supplies_before: self.supplies_before.seal()?,
            lines_before: self.lines_before.seal()?,
            q9: self.q9.map(Q9Query::into_collected).transpose()?,
            q17: self.q17.map(Q17Query::into_collected).transpose()?,
        })
    }
}

/// A shared reader of one transaction, sealed, with its sources.
pub(crate) struct CollectedReader<P: PartnerDefinition<Index = Definition>> {
    pub(crate) reader: SealedSharedReader<P>,
    pub(crate) sources: Vec<LabeledSource>,
}

impl<P: PartnerDefinition<Index = Definition>> CollectedReader<P> {
    /// What the reader did, under `name`, unless no built view reads it.
    fn counts(&self, name: &'static str) -> Option<NamedReaderCounts> {
        (!self.sources.is_empty()).then(|| NamedReaderCounts {
            reader: name,
            counts: self.reader.counts(),
            sources: self
                .sources
                .iter()
                .map(|(views, source)| (views.clone(), self.reader.source_counts(*source)))
                .collect(),
        })
    }
}

/// The readers of one transaction, sealed by [`MipViews::collect`]. Nothing in
/// it changes afterwards, so the joins share it without a lock.
pub(crate) struct CollectedReaders {
    pub(crate) parts_after: CollectedReader<PartsAfterPartner>,
    pub(crate) supplies_before: CollectedReader<SuppliesBeforePartner>,
    pub(crate) lines_before: CollectedReader<LinesBeforePartner>,
    q9: Option<Q9Readers>,
    q17: Option<Q17Readers>,
}

/// What one reader did in the last collection. A shared reader's work is
/// shared by its views, so it is reported once; only `sources` is split.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamedReaderCounts {
    /// The reader's name in the delta rules: `"P+"`, `"PS-"`, `"L-"`, one of V17's
    /// own, `"S+"`, `"A-"`, `"A+"`, `"V17 J1-"`, or one of V9's own, `"V9 PS+"`,
    /// `"V9 L-"`, `"V9 J1-"`.
    pub reader: &'static str,
    /// The shared work: `requests` (the union of the sources), `keys_kept`,
    /// and `values_taken`. `entries_filtered` is the sum of the sources' own.
    pub counts: ReaderCounts,
    /// What each source asked for, before the union, by the built views that it
    /// serves. V17 has two sources on `A⁺`; the one that `ΔL` drives is
    /// `"V17 (lines)"`.
    pub sources: Vec<(String, SourceCounts)>,
}

impl CollectedReaders {
    /// V9's readers; see [`Self::q17`].
    pub(crate) fn q9(&self) -> &Q9Readers {
        self.q9
            .as_ref()
            .expect("Q9's readers exist only if V9 is built")
    }

    /// V17's readers. The circuit is built for the same view set as the
    /// collection, so a join reads them only if V17 is built.
    pub(crate) fn q17(&self) -> &Q17Readers {
        self.q17
            .as_ref()
            .expect("Q17's readers exist only if V17 is built")
    }

    fn counts(&self) -> Vec<NamedReaderCounts> {
        let mut counts = Vec::new();
        counts.extend(self.parts_after.counts("P+"));
        counts.extend(self.supplies_before.counts("PS-"));
        counts.extend(self.lines_before.counts("L-"));
        counts.extend(self.q9.iter().flat_map(Q9Readers::counts));
        counts.extend(self.q17.iter().flat_map(Q17Readers::counts));
        counts
    }
}

// ---- The state of one transaction ----

/// What [`MipViews::collect`] hands the driver.
pub struct Collection {
    /// The driving deltas, for the view circuit's input handles. They leave
    /// `MipViews` here, once per transaction: collecting again errors.
    pub driving: DrivingDeltas,
    /// The time spent preparing the driving deltas (the capture of `Dlt` and
    /// building them from its decoded entries), apart from the scan.
    pub delta_preparation: Duration,
}

/// One externally prepared transaction's index views and readers, shared by
/// the joins of the view circuit. Clones share the publication and the
/// contract setting.
///
/// The partner reads can check that every key of the circuit's delta is one of
/// its reader's requests ([`Self::enable_contract_check`]); a measured run must
/// not enable it.
#[derive(Clone)]
pub struct MipViews {
    pub(crate) transaction: TransactionViews<CollectedReaders>,
    views: ViewSet,
}

impl Default for MipViews {
    /// The state of a transaction that maintains every view.
    fn default() -> Self {
        Self::new(ViewSet::ALL)
    }
}

impl MipViews {
    /// The state of a transaction that maintains `views`, at least one.
    pub fn new(views: ViewSet) -> Self {
        assert!(
            !views.is_empty(),
            "an MI_P transaction maintains at least one view"
        );
        Self {
            transaction: TransactionViews::new("MI_P"),
            views,
        }
    }

    /// The views this state maintains.
    pub fn view_set(&self) -> ViewSet {
        self.views
    }

    /// Makes every partner read check its contract (all clones share the
    /// setting).
    pub fn enable_contract_check(&self) {
        self.transaction.enable_contract_check();
    }

    /// Sets the window of the scan's read-ahead, in blocks per run and column,
    /// for every clone of this state; 0, the default, turns it off (see
    /// `ScanSession::with_readahead`).
    pub fn set_readahead_window(&self, window: usize) {
        self.transaction.set_readahead_window(window);
    }

    /// Publishes a transaction's `Old` and `Dlt`.
    pub fn publish(&self, old: SourceSnapshot, dlt: Arc<MergedIndexBatch>) -> Result<(), String> {
        self.transaction.publish(old, dlt)
    }

    /// Reads `Dlt` and `Old` once each and fills the readers, which are
    /// sealed and kept until [`Self::finish`]. The index is read here, on the
    /// calling thread under the merged index's read owner, and nowhere else.
    ///
    /// Returns the driving deltas, which leave the state here, and the time
    /// spent preparing them. A second `collect` of one publication errors.
    pub fn collect(&self, pass: Pass) -> Result<Collection, String> {
        let published = self.published()?;
        let (collected, driver_reads, driver_expansions) = measure_collection(|| {
            let mut readers = SharedReaders::new(self.views)?;

            let capture_started = Instant::now();
            let captured = capture::<Definition>(&published.dlt, &mut readers.capture_readers())?;
            let mut delta_preparation = capture_started.elapsed();

            let mut session = ScanSession::<Definition>::with_readahead(
                &published.old,
                &captured.decoded,
                &captured.touched,
                pass,
                self.transaction.readahead_window(),
            );
            readers.scan(&mut session)?;
            let counts = SessionCounts {
                payload_decodes_dlt: captured.payload_decodes_dlt,
                ..session.counts()
            };
            drop(session);

            // The scan is done with the decoded entries: the deltas consume them.
            let build_started = Instant::now();
            let mut deltas = MipDeltas::new()?;
            build_deltas::<Definition>(captured.decoded, &mut deltas.sinks())?;
            delta_preparation += build_started.elapsed();

            Ok::<_, String>((
                readers.seal()?,
                deltas.into_driving()?,
                counts,
                delta_preparation,
            ))
        });
        let (readers, driving, counts, delta_preparation) = collected?;
        published.set_collected(
            readers,
            SessionReads::new(counts, driver_reads, driver_expansions),
        )?;
        Ok(Collection {
            driving,
            delta_preparation,
        })
    }

    /// What each reader of the collected transaction did. Errors before the
    /// collection. Read it before [`Self::finish`], which releases the readers.
    pub fn reader_counts(&self) -> Result<Vec<NamedReaderCounts>, String> {
        Ok(self.published()?.collected()?.counts())
    }

    /// Releases the readers and published views after the view transaction,
    /// and returns what collecting them read (nothing, if never collected).
    pub fn finish(&self) -> Result<SessionReads, String> {
        self.transaction.finish()
    }

    pub(crate) fn published(&self) -> Result<Arc<Published<CollectedReaders>>, String> {
        self.transaction.published()
    }

    /// `P⁺`: the parts after the transaction at the parts of `delta`, each with
    /// `Old`'s row and `ΔP`'s rows, consolidated. Only the keys of `delta`
    /// matter, for the contract check.
    pub fn parts_after<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<PartNode, V>>,
    ) -> Result<SpineSnapshot<PartByPartkeyVector>, String> {
        self.transaction.partner(
            |readers| &readers.parts_after.reader,
            delta,
            part_request,
            "P⁺",
        )
    }

    /// `L⁻`: the line items before the transaction at the parts of `delta`:
    /// every line item of each part, no predicate applied.
    pub fn lines_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<PartNode, V>>,
    ) -> Result<SpineSnapshot<LineitemByPartkeyVector>, String> {
        self.transaction.partner(
            |readers| &readers.lines_before.reader,
            delta,
            part_request,
            "L⁻",
        )
    }

    /// `PS⁻`: the supplies before the transaction at the parts of `delta`.
    pub fn supplies_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<PartNode, V>>,
    ) -> Result<SpineSnapshot<PartsuppByPartkeyVector>, String> {
        self.transaction.partner(
            |readers| &readers.supplies_before.reader,
            delta,
            part_request,
            "PS⁻",
        )
    }
}

/// The request prefix of a part group, and its description for errors.
pub(crate) fn part_request(part: &PartNode) -> (Vec<u8>, String) {
    (prefix_partkey(part.0), format!("part {}", part.0))
}

#[cfg(test)]
mod tests;
