//! The transaction state of every COL view.
//!
//! COL serves many queries, and a transaction reads the index once ([`crate::col_transaction`]).
//! [`ColViews`] is the state of one such transaction as the driver sees it: it holds the
//! publication of `Old` and `Dlt`, runs the one scan with every query's [`ColQuery`](
//! crate::col_transaction::ColQuery), and keeps the queries' sealed readers for the joins. Each
//! query owns its part of the collection: its readers ([`CollectedReaders`]), its driving deltas
//! ([`Collection`]), and its partner reads (an `impl ColViews` in the query's module,
//! [`crate::q3`], [`crate::q12`], [`crate::q4`], [`crate::q10`], [`crate::q18`],
//! [`crate::q22`], [`crate::q13`]).
//!
//! The order of a transaction:
//!
//! 1. The caller maintains the secondary index, then [`ColViews::publish`]es the transaction's
//!    `Old` (the snapshot before it) and `Dlt` (its signed index changes).
//! 2. [`ColViews::collect`] runs COL's one scan ([`ColTransaction::scan`]), fills and seals each
//!    query's readers, and hands the driver the driving deltas for the circuit's input handles.
//! 3. The joins take their partner reads from the sealed readers, which are immutable, so the
//!    worker thread reads them through `&self` with no lock.
//! 4. [`ColViews::finish`] releases the readers once the view transaction has committed: a later
//!    join may flush after an earlier one has passed every group.
//!
//! A transaction maintains a chosen set of the views ([`ViewSet`], user decision of 2026-12-14):
//! [`ColViews::collect`] builds the queries of those views only, so a view outside the set is in
//! no list and registers no source, and the others' parts of the collection do not exist. The
//! driver builds its circuit for the same set, so no join reads a part that was not collected.
//!
//! The partner reads can check the contract that every key of the circuit's delta is one of their
//! reader's requests ([`ColViews::enable_contract_check`]). The check walks the circuit's delta, so
//! it is off by default and the measured driver never enables it; tests and the driver's
//! validation runs do.

use std::{sync::Arc, time::Duration};

use dbsp::{
    trace::merged_index::{
        measure_collection, MergedIndexBatch, Pass, Published, ReaderCounts, SourceCounts,
    },
    utils::{Tup1, Tup2},
};

use crate::{
    col_deltas::{ColDeltas, DrivingDeltas},
    col_scan::{CollectedReaders, SharedReaders},
    col_transaction::{ColQuery, ColTransaction},
    prefix_custkey, prefix_custkey_orderkey,
    q12::Q12Query,
    q13::Q13Query,
    q18::Q18Query,
    q21::Q21Query,
    q22::Q22Query,
    q3::ChainQuery,
    q4::Q4Query,
};

pub use dbsp::trace::merged_index::{OwnerExpansions, OwnerReads, SessionReads, SourceSnapshot};

/// A view that COL's one scan can maintain. A further COL view adds a variant here, its query to
/// [`ColViews::collect`], and its entry to the driver's list of views.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColView {
    V3,
    V12,
    V4,
    V10,
    V5,
    V18,
    V7,
    V8,
    V22,
    V13,
    V21,
}

impl ColView {
    /// Every view, in the order the driver lists them.
    pub const ALL: [ColView; 11] = [
        ColView::V3,
        ColView::V12,
        ColView::V4,
        ColView::V10,
        ColView::V5,
        ColView::V18,
        ColView::V7,
        ColView::V8,
        ColView::V22,
        ColView::V13,
        ColView::V21,
    ];

    /// The view's name in the driver's SQL and in [`NamedReaderCounts`].
    pub const fn name(self) -> &'static str {
        match self {
            ColView::V3 => "V3",
            ColView::V12 => "V12",
            ColView::V4 => "V4",
            ColView::V10 => "V10",
            ColView::V5 => "V5",
            ColView::V18 => "V18",
            ColView::V7 => "V7",
            ColView::V8 => "V8",
            ColView::V22 => "V22",
            ColView::V13 => "V13",
            ColView::V21 => "V21",
        }
    }

    const fn bit(self) -> u16 {
        1 << self as u16
    }
}

/// A set of [`ColView`]s: the views a transaction maintains. It is a `const` value, so a build
/// can fix it from its Cargo features and compare it with another crate's set at compile time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewSet(u16);

impl ViewSet {
    /// The empty set, a starting point for [`ViewSet::with`].
    pub const NONE: ViewSet = ViewSet(0);

    /// Every view.
    pub const ALL: ViewSet = {
        let mut set = ViewSet::NONE;
        let mut position = 0;
        while position < ColView::ALL.len() {
            set = set.with(ColView::ALL[position], true);
            position += 1;
        }
        set
    };

    /// This set with `view` added if `enabled` (so a `const` set can follow `cfg!` flags).
    pub const fn with(self, view: ColView, enabled: bool) -> ViewSet {
        if enabled {
            ViewSet(self.0 | view.bit())
        } else {
            self
        }
    }

    pub const fn contains(self, view: ColView) -> bool {
        self.0 & view.bit() != 0
    }

    /// Whether the set holds the view called `name` (`"V12"`); false for an unknown name.
    pub const fn contains_name(self, name: &str) -> bool {
        let mut position = 0;
        while position < ColView::ALL.len() {
            let view = ColView::ALL[position];
            if same_name(view.name(), name) {
                return self.contains(view);
            }
            position += 1;
        }
        false
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The views of the set, in [`ColView::ALL`]'s order.
    pub fn iter(self) -> impl Iterator<Item = ColView> {
        ColView::ALL
            .into_iter()
            .filter(move |view| self.contains(*view))
    }
}

/// Whether two strings are equal; `==` on `str` is not a `const fn`.
const fn same_name(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    if left.len() != right.len() {
        return false;
    }
    let mut position = 0;
    while position < left.len() {
        if left[position] != right[position] {
            return false;
        }
        position += 1;
    }
    true
}

/// What [`ColViews::collect`] hands the driver: the transaction's driving deltas, which leave
/// `ColViews` here, once per transaction (collecting again errors). There is one delta of each
/// relation, shared by every view, so a relation that no view of the state's [`ViewSet`] reads
/// (`ΔC` without `V3` and `V10`) is empty.
pub struct Collection {
    /// `ΔC`, `ΔO`, and `ΔL` keyed by full trie path, with the union of the views' columns
    /// ([`crate::col_deltas`]), for the view circuit's input handles.
    pub driving: DrivingDeltas,
    /// The time spent preparing the driving deltas (the capture of `Dlt`, and the build of the
    /// deltas from its decoded entries after the scan), which the driver books as the
    /// preparation of the view's transaction delta, apart from the scan.
    pub delta_preparation: Duration,
}

/// What one reader did in the last collection, with the views it serves and its name. A reader
/// is reported once; its work is shared by its consumers, so it is never divided among them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NamedReaderCounts {
    /// The built views the reader serves: `"V12"`, `"V12+V4"`, or `"V3+V10+V5"` for the chain that
    /// V3, V10, and V5 share. The label names only the views of the state's [`ViewSet`].
    pub consumers: &'static str,
    /// The reader's name in the delta rules, such as `"C+"` or `"L-"`.
    pub reader: &'static str,
    /// The shared work: `requests` (the union of the sources), `keys_kept`, and `values_taken`.
    /// Its `entries_filtered` is the sum of the sources' own, so a report leaves it out.
    pub counts: ReaderCounts,
    /// What each source asked for, counted before the union: `(label, counts)` per enabled
    /// source. The label is a built view, the views that share a source (`J⁺`'s every-line
    /// source of `"V3+V5"`), or the chain's `"V3+V10+V5"`, which is one consumer. A source of a
    /// view outside the set is left out.
    pub sources: Vec<(&'static str, SourceCounts)>,
}

impl NamedReaderCounts {
    pub(crate) fn new(
        consumers: &'static str,
        reader: &'static str,
        counts: ReaderCounts,
        sources: Vec<(&'static str, SourceCounts)>,
    ) -> Self {
        Self {
            consumers,
            reader,
            counts,
            sources,
        }
    }

    /// A reader with one consumer and one source, whose counts are the reader's own.
    pub(crate) fn single(
        consumers: &'static str,
        reader: &'static str,
        counts: ReaderCounts,
    ) -> Self {
        let source = SourceCounts {
            requests: counts.requests,
            entries_filtered: counts.entries_filtered,
        };
        Self::new(consumers, reader, counts, vec![(consumers, source)])
    }
}

/// One externally prepared COL transaction's index views and readers, shared by the view
/// circuit's sources and joins: the state of every COL view's part of the transaction
/// ([`ColTransaction`]). Clones share the publication and the contract setting.
///
/// The caller must keep the publication unchanged until the view transaction has committed, then
/// call [`Self::finish`], and must restore the index, base state, and view circuit at the same
/// completed transaction.
#[derive(Clone)]
pub struct ColViews {
    pub(crate) transaction: ColTransaction<CollectedReaders>,
    views: ViewSet,
}

impl Default for ColViews {
    /// The state of a transaction that maintains every view.
    fn default() -> Self {
        Self::new(ViewSet::ALL)
    }
}

/// The request prefix of a customer node, and its description for errors.
pub(crate) fn customer_request(&Tup1(customer): &Tup1<i64>) -> (Vec<u8>, String) {
    (prefix_custkey(customer), format!("customer {customer}"))
}

/// The request prefix of an order node, and its description for errors.
pub(crate) fn order_request(&Tup2(customer, order): &Tup2<i64, i64>) -> (Vec<u8>, String) {
    (
        prefix_custkey_orderkey(customer, order),
        format!("order ({customer}, {order})"),
    )
}

impl ColViews {
    /// The state of a transaction that maintains `views`, which must hold at least one.
    pub fn new(views: ViewSet) -> Self {
        assert!(
            !views.is_empty(),
            "a COL transaction maintains at least one view"
        );
        Self {
            transaction: ColTransaction::new("COL"),
            views,
        }
    }

    /// The views this state maintains: the scan visits their queries only.
    pub fn view_set(&self) -> ViewSet {
        self.views
    }

    /// Makes every partner read check its contract (all clones of this state share the setting):
    /// each key of the circuit's delta must be one of its reader's requests, or the read errors.
    /// The check reads the circuit's delta once more, so a measured run must not enable it.
    pub fn enable_contract_check(&self) {
        self.transaction.views().enable_contract_check();
    }

    /// Sets the window of the scan's read-ahead, in blocks per run and column, for every clone of
    /// this state; 0, the default, turns it off (see `ScanSession::with_readahead`).
    pub fn set_readahead_window(&self, window: usize) {
        self.transaction.views().set_readahead_window(window);
    }

    pub fn publish(&self, old: SourceSnapshot, dlt: Arc<MergedIndexBatch>) -> Result<(), String> {
        self.transaction.views().publish(old, dlt)
    }

    /// Reads `Dlt` and `Old` once each and fills the readers of every query in the state's
    /// [`ViewSet`], which are sealed and kept until [`Self::finish`]. The other queries are not
    /// built: they have no readers, and their driving deltas are empty. The index is read here, on
    /// the calling thread under the merged index's read owner, and nowhere else; the caller binds
    /// the runtime's buffer cache to this thread.
    ///
    /// Returns the driving deltas, which leave the state here, and the time spent preparing them.
    /// A second `collect` of one publication errors.
    pub fn collect(&self, pass: Pass) -> Result<Collection, String> {
        let views = self.views()?;
        let (collected, driver_reads, driver_expansions) = measure_collection(|| {
            let mut deltas = ColDeltas::new()?;
            let mut shared = SharedReaders::new()?;
            // One line for each query: a query is built, and registers its sources on the shared
            // readers, only if one of its views is in the set. A further view adds a line.
            let views = self.views;
            let mut chain = ChainQuery::serves(views)
                .then(|| ChainQuery::new(views, &mut shared))
                .transpose()?;
            let mut q12 = views
                .contains(ColView::V12)
                .then(|| Q12Query::new(&mut shared))
                .transpose()?;
            let mut q4 = views
                .contains(ColView::V4)
                .then(|| Q4Query::new(&mut shared))
                .transpose()?;
            // V18 reads the chain's decision about `ΔJ`, so it follows the chain in the list.
            let mut q18 = views
                .contains(ColView::V18)
                .then(|| {
                    let chain = chain.as_ref().ok_or("V18 is a consumer of the chain")?;
                    Q18Query::new(chain.lines_source())
                })
                .transpose()?;
            let mut q22 = views
                .contains(ColView::V22)
                .then(|| Q22Query::new(&mut shared))
                .transpose()?;
            let mut q13 = views
                .contains(ColView::V13)
                .then(|| Q13Query::new(&mut shared))
                .transpose()?;
            let mut q21 = views
                .contains(ColView::V21)
                .then(|| Q21Query::new(&mut shared))
                .transpose()?;
            let mut queries: Vec<&mut dyn ColQuery> = Vec::new();
            queries.extend(chain.as_mut().map(|query| query as &mut dyn ColQuery));
            queries.extend(q12.as_mut().map(|query| query as &mut dyn ColQuery));
            queries.extend(q4.as_mut().map(|query| query as &mut dyn ColQuery));
            queries.extend(q18.as_mut().map(|query| query as &mut dyn ColQuery));
            queries.extend(q22.as_mut().map(|query| query as &mut dyn ColQuery));
            queries.extend(q13.as_mut().map(|query| query as &mut dyn ColQuery));
            queries.extend(q21.as_mut().map(|query| query as &mut dyn ColQuery));
            let scanned =
                self.transaction
                    .scan(pass, &mut queries, &mut shared, &mut deltas.sinks())?;
            drop(queries);
            let readers = CollectedReaders::seal(
                chain,
                q12.map(Q12Query::into_collected),
                q4,
                q18,
                q22,
                q13,
                q21,
                shared,
            )?;
            Ok::<_, String>((readers, deltas.into_driving()?, scanned))
        });
        let (readers, driving, scanned) = collected?;

        views.set_collected(
            readers,
            SessionReads::new(scanned.counts, driver_reads, driver_expansions),
        )?;
        Ok(Collection {
            driving,
            delta_preparation: scanned.delta_preparation,
        })
    }

    /// What each reader of the collected transaction did, per view: the requests it ended with,
    /// the entries it kept, and the values it took from decoded payloads. Errors before the
    /// collection. Read it before [`Self::finish`], which releases the readers.
    pub fn reader_counts(&self) -> Result<Vec<NamedReaderCounts>, String> {
        let views = self.views()?;
        let readers = views.collected()?;
        let counts = readers.counts(self.views);
        Ok(counts)
    }

    /// Release the readers and published handles after all transaction consumers finish, and
    /// return what collecting them read from the index (nothing, if the transaction never
    /// collected).
    pub fn finish(&self) -> Result<SessionReads, String> {
        self.transaction.views().finish()
    }

    /// The published `Old` snapshot.
    pub fn old(&self) -> Result<SourceSnapshot, String> {
        Ok(self.views()?.old.clone())
    }

    /// The published `Dlt` run.
    pub fn dlt(&self) -> Result<Arc<MergedIndexBatch>, String> {
        Ok(self.views()?.dlt.clone())
    }

    pub(crate) fn views(&self) -> Result<Arc<Published<CollectedReaders>>, String> {
        self.transaction.views().published()
    }
}
