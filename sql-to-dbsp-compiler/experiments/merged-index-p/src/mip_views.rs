//! The transaction state of every MI_P view: one publication, one scan, and
//! the two partner reads that the views share.
//!
//! Every view so far is `Part ⋈ Lineitem` on `partkey`, with its own constant
//! predicates and columns, so each has the same two partner reads:
//! `ΔV = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP`. Reads that agree on the stream, the state and
//! the request depth are one reader with one request source per view
//! (`docs/design/merged-index/view-sharing.md`):
//!
//! | Shared reader | Keeps | Sources (view: driving delta) |
//! | --- | --- | --- |
//! | `P⁺` ([`PartsAfterPartner`]) | the parts after the transaction, depth 1 | V14: every line of `ΔL` ([`LinesDriving`]); V19: the lines that pass σ ([`PassingLines`](crate::q19::PassingLines)) |
//! | `L⁻` ([`LinesBeforePartner`]) | the lines before the transaction, depth 1 | V14: every part of `ΔP` ([`PartsDriving`]); V19: every part of `ΔP`, as V14's ([`PartsDriving`]) |
//!
//! Both requests are part groups, so `P⁺` is a path read and `L⁻` a range read
//! of the group.
//!
//! The order of a transaction is `ColViews`'s: the caller maintains the index
//! and [`publish`](MipViews::publish)es the transaction's `Old` and `Dlt`;
//! [`collect`](MipViews::collect) reads each once; the joins take their partner
//! reads from the sealed readers; [`finish`](MipViews::finish) releases them
//! once the view transaction has committed. `collect` works in three steps:
//!
//! 1. [`capture`] reads `Dlt` once: the touched parts, each source's requests,
//!    and the decoded entries of `Dlt` (the parts and the line items).
//! 2. One scan session visits the touched parts' groups over `Old` and those
//!    decoded entries, and [`route`] copies the entries each reader keeps.
//! 3. [`build_deltas`] turns the decoded entries into the driving deltas `ΔP`
//!    and `ΔL` ([`crate::mip_deltas`]).
//!
//! `L⁻` is a before reader: `Old`'s rows. `P⁺` is an after reader: `Old`'s row
//! plus `ΔP`'s rows, whether `Old` has the part or `ΔP` alone inserts it.
//! Nothing is computed at routing, so there is no hook; a view that needs one
//! (Q17's average, Q9's second join) brings COL's `ColQuery` here. A
//! Partsupp-only change touches its part's group, which the scan enters and
//! nobody keeps anything from.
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
        ScanSession, SealedSharedReader, SessionCounts, SessionReads, SharedReader, SourceCounts,
        SourceId, SourceSnapshot, StoredReader, TransactionViews,
    },
    typed_batch::SpineSnapshot,
    DBData, OrdIndexedZSet,
};

use crate::{
    mip_deltas::{
        unfold_line, unfold_part, DrivingDeltas, LineRow, LineitemByPartkeyVector, LinesDriving,
        MipDeltas, PartByPartkeyVector, PartColumns, PartNode, PartsDriving,
    },
    prefix_partkey,
    q19::PassingLines,
    Key, PartPartsuppLineitemDefinition as Definition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER, INDEX_ID_PART_BY_PARTKEY,
};

// ---- The views ----

/// A view that MI_P's one scan can maintain. A further view adds a variant
/// here, its sources to [`SharedReaders::new`], and its entry to the driver's
/// list of views.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MipView {
    V14,
    V19,
}

impl MipView {
    /// Every view, in the order the driver lists them.
    pub const ALL: [MipView; 2] = [MipView::V14, MipView::V19];

    /// The view's name in the driver's SQL and in [`NamedReaderCounts`].
    pub const fn name(self) -> &'static str {
        match self {
            MipView::V14 => "V14",
            MipView::V19 => "V19",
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
        .with(MipView::V14, true)
        .with(MipView::V19, true);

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
}

// ---- The partner sides of the two shared readers ----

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

// ---- The readers of one transaction ----

/// Where one view's two sources sit on the shared readers, to read its
/// requests apart from the other views'.
#[derive(Clone, Copy)]
pub(crate) struct ViewSources {
    pub(crate) view: MipView,
    /// The view's source on `P⁺`.
    pub(crate) parts: SourceId,
    /// The view's source on `L⁻`.
    pub(crate) lines: SourceId,
}

/// The two readers while the scan fills them, with the sources of the views in
/// the set.
struct SharedReaders {
    parts_after: SharedReader<PartsAfterPartner>,
    lines_before: SharedReader<LinesBeforePartner>,
    sources: Vec<ViewSources>,
}

impl SharedReaders {
    /// The readers with the sources of every view in `views`.
    fn new(views: ViewSet) -> Result<Self, String> {
        let mut parts_after = SharedReader::<PartsAfterPartner>::new()?;
        let mut lines_before = SharedReader::<LinesBeforePartner>::new()?;
        let mut sources = Vec::new();
        for view in MipView::ALL {
            if !views.contains(view) {
                continue;
            }
            let (parts, lines) = match view {
                MipView::V14 => (
                    parts_after.add_source::<LinesDriving>()?,
                    lines_before.add_source::<PartsDriving>()?,
                ),
                MipView::V19 => (
                    parts_after.add_source::<PassingLines>()?,
                    lines_before.add_source::<PartsDriving>()?,
                ),
            };
            sources.push(ViewSources { view, parts, lines });
        }
        Ok(Self {
            parts_after,
            lines_before,
            sources,
        })
    }

    /// Every source, which notes its requests in the capture of `Dlt`.
    fn capture_readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>> {
        let parts = self.parts_after.sources_mut().iter_mut();
        let lines = self.lines_before.sources_mut().iter_mut();
        parts
            .map(|source| source as &mut dyn DeltaReader<Definition>)
            .chain(lines.map(|source| source as &mut dyn DeltaReader<Definition>))
            .collect()
    }

    /// Scans every touched group of `session`, routing each position to the
    /// two readers.
    ///
    /// Only `L⁻` keeps entries past a group's first: `P⁺` keeps the part's
    /// row, whose key (the group prefix, the terminator, the part's stream id)
    /// sorts below every child's, since the terminator is below every tag. So
    /// a group that no source of `L⁻` requests is left after its first entry,
    /// and the session moves on to the next group without reading the rest.
    /// For a refresh that changes only line items, the session reads one entry
    /// per touched part.
    ///
    /// The part's row sorts first because `KeyEncoder::finish` ends a complete key
    /// with the terminator `0x00`, where a child's key goes on with a tag, `0x01` or
    /// above. COL's scan leaves no group early: it reads each one end to end.
    fn scan(&mut self, session: &mut ScanSession<'_, Definition>) -> Result<(), String> {
        while let Some(group) = session.next_group() {
            let whole_group = self.lines_before.contains(group);
            while session.key().is_some() {
                {
                    let mut position = Position::at(session);
                    let readers: &mut [&mut dyn StoredReader<Definition>] =
                        &mut [&mut self.parts_after, &mut self.lines_before];
                    route(&mut position, readers)?;
                }
                if !whole_group {
                    break;
                }
                session.step();
            }
        }
        Ok(())
    }

    fn seal(self) -> Result<CollectedReaders, String> {
        Ok(CollectedReaders {
            parts_after: self.parts_after.into_sealed()?,
            lines_before: self.lines_before.into_sealed()?,
            sources: self.sources,
        })
    }
}

/// The readers of one transaction, sealed by [`MipViews::collect`]. Nothing in
/// it changes afterwards, so the joins share it without a lock.
pub(crate) struct CollectedReaders {
    pub(crate) parts_after: SealedSharedReader<PartsAfterPartner>,
    pub(crate) lines_before: SealedSharedReader<LinesBeforePartner>,
    /// The sources of the built views, in [`MipView::ALL`]'s order.
    pub(crate) sources: Vec<ViewSources>,
}

/// What one shared reader did in the last collection. Its work is shared by
/// the views, so it is reported once; only `sources` is split.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamedReaderCounts {
    /// The reader's name in the delta rule: `"P+"` or `"L-"`.
    pub reader: &'static str,
    /// The shared work: `requests` (the union of the sources), `keys_kept`,
    /// and `values_taken`. `entries_filtered` is the sum of the sources' own.
    pub counts: ReaderCounts,
    /// What each built view's source asked for, before the union.
    pub sources: Vec<(&'static str, SourceCounts)>,
}

impl CollectedReaders {
    fn counts(&self) -> Vec<NamedReaderCounts> {
        let sources = |counts_of: &dyn Fn(&ViewSources) -> SourceCounts| {
            self.sources
                .iter()
                .map(|source| (source.view.name(), counts_of(source)))
                .collect()
        };
        vec![
            NamedReaderCounts {
                reader: "P+",
                counts: self.parts_after.counts(),
                sources: sources(&|source| self.parts_after.source_counts(source.parts)),
            },
            NamedReaderCounts {
                reader: "L-",
                counts: self.lines_before.counts(),
                sources: sources(&|source| self.lines_before.source_counts(source.lines)),
            },
        ]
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
    transaction: TransactionViews<CollectedReaders>,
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

            let mut session = ScanSession::<Definition>::new(
                &published.old,
                &captured.decoded,
                &captured.touched,
                pass,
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
        self.transaction
            .partner(|readers| &readers.parts_after, delta, part_request, "P⁺")
    }

    /// `L⁻`: the line items before the transaction at the parts of `delta`:
    /// every line item of each part, no predicate applied.
    pub fn lines_before<V: DBData>(
        &self,
        delta: &SpineSnapshot<OrdIndexedZSet<PartNode, V>>,
    ) -> Result<SpineSnapshot<LineitemByPartkeyVector>, String> {
        self.transaction
            .partner(|readers| &readers.lines_before, delta, part_request, "L⁻")
    }
}

/// The request prefix of a part group, and its description for errors.
fn part_request(part: &PartNode) -> (Vec<u8>, String) {
    (prefix_partkey(part.0), format!("part {}", part.0))
}

#[cfg(test)]
mod tests;
