//! The transaction state of every COL view.
//!
//! COL serves many queries, and a transaction reads the index once ([`crate::col_transaction`]).
//! [`ColViews`] is the state of one such transaction as the driver sees it: it holds the
//! publication of `Old` and `Dlt`, runs the one scan with every query's [`ColQuery`](
//! crate::col_transaction::ColQuery), and keeps the queries' sealed readers for the joins. Each
//! query owns its part of the collection: its readers ([`CollectedReaders`]), its driving deltas
//! ([`Collection`]), and its partner reads (an `impl ColViews` in the query's module,
//! [`crate::q3`], [`crate::q12`], [`crate::q4`]).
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
//! The partner reads can check the contract that every key of the circuit's delta is one of their
//! reader's requests ([`ColViews::enable_contract_check`]). The check walks the circuit's delta, so
//! it is off by default and the measured driver never enables it; tests and the driver's
//! validation runs do.

use std::{sync::Arc, time::Duration};

use dbsp::{
    trace::merged_index::{measure_collection, MergedIndexBatch, Pass, Published, ReaderCounts},
    utils::Tup2,
};

use crate::{
    col_transaction::ColTransaction,
    prefix_custkey_orderkey,
    q12::{Q12DrivingDeltas, Q12Query, Q12Readers},
    q3::{DrivingDeltas, Q3Query, Q3Readers},
    q4::{Q4DrivingDeltas, Q4Query, Q4Readers},
};

pub use dbsp::trace::merged_index::{OwnerExpansions, OwnerReads, SessionReads, SourceSnapshot};

/// The readers of one transaction, one part per query, sealed by [`ColViews::collect`]. Nothing in
/// it changes after `collect`, so it is `Sync` and the joins' callbacks share it without a lock.
pub(crate) struct CollectedReaders {
    pub(crate) q3: Q3Readers,
    pub(crate) q12: Q12Readers,
    pub(crate) q4: Q4Readers,
}

/// What [`ColViews::collect`] hands the driver: each query's driving deltas, which leave
/// `ColViews` here, once per transaction (collecting again errors).
pub struct Collection {
    /// Q3's driving deltas, `ΔC`, `ΔO`, and `ΔL`, for the view circuit's input handles.
    pub q3: DrivingDeltas,
    /// Q12's driving deltas, `ΔO` and `ΔL`.
    pub q12: Q12DrivingDeltas,
    /// Q4's driving deltas, `ΔO` and `ΔL`.
    pub q4: Q4DrivingDeltas,
    /// The time spent preparing the driving deltas (the capture of `Dlt`, and the build of the
    /// deltas from its decoded entries after the scan), which the driver books as the
    /// preparation of the view's transaction delta, apart from the scan.
    pub delta_preparation: Duration,
}

/// What one reader did in the last collection, with the view it serves and its name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NamedReaderCounts {
    /// The view the reader serves: `"V3"`, `"V12"`, and so on.
    pub view: &'static str,
    /// The reader's name in the delta rules, such as `"C+"` or `"L-"`.
    pub reader: &'static str,
    pub counts: ReaderCounts,
}

impl NamedReaderCounts {
    pub(crate) fn new(view: &'static str, reader: &'static str, counts: ReaderCounts) -> Self {
        Self {
            view,
            reader,
            counts,
        }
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
}

impl Default for ColViews {
    fn default() -> Self {
        Self {
            transaction: ColTransaction::new("COL"),
        }
    }
}

/// The request prefix of an order node, and its description for errors.
pub(crate) fn order_request(&Tup2(customer, order): &Tup2<i64, i64>) -> (Vec<u8>, String) {
    (
        prefix_custkey_orderkey(customer, order),
        format!("order ({customer}, {order})"),
    )
}

impl ColViews {
    /// Makes every partner read check its contract (all clones of this state share the setting):
    /// each key of the circuit's delta must be one of its reader's requests, or the read errors.
    /// The check reads the circuit's delta once more, so a measured run must not enable it.
    pub fn enable_contract_check(&self) {
        self.transaction.views().enable_contract_check();
    }

    pub fn publish(&self, old: SourceSnapshot, dlt: Arc<MergedIndexBatch>) -> Result<(), String> {
        self.transaction.views().publish(old, dlt)
    }

    /// Reads `Dlt` and `Old` once each and fills every query's readers, which are sealed and kept
    /// until [`Self::finish`]. The index is read here, on the calling thread under the merged
    /// index's read owner, and nowhere else; the caller binds the runtime's buffer cache to this
    /// thread.
    ///
    /// Returns the driving deltas, which leave the state here, and the time spent preparing them.
    /// A second `collect` of one publication errors.
    pub fn collect(&self, pass: Pass) -> Result<Collection, String> {
        let views = self.views()?;
        let (collected, driver_reads, driver_expansions) = measure_collection(|| {
            let mut q3 = Q3Query::new()?;
            let mut q12 = Q12Query::new()?;
            let mut q4 = Q4Query::new()?;
            let scanned = self
                .transaction
                .scan(pass, &mut [&mut q3, &mut q12, &mut q4])?;
            let (q3_readers, q3_driving) = q3.into_collected()?;
            let (q12_readers, q12_driving) = q12.into_collected()?;
            let (q4_readers, q4_driving) = q4.into_collected()?;
            Ok::<_, String>((
                CollectedReaders {
                    q3: q3_readers,
                    q12: q12_readers,
                    q4: q4_readers,
                },
                q3_driving,
                q12_driving,
                q4_driving,
                scanned,
            ))
        });
        let (readers, q3_driving, q12_driving, q4_driving, scanned) = collected?;

        views.set_collected(
            readers,
            SessionReads::new(scanned.counts, driver_reads, driver_expansions),
        )?;
        Ok(Collection {
            q3: q3_driving,
            q12: q12_driving,
            q4: q4_driving,
            delta_preparation: scanned.delta_preparation,
        })
    }

    /// What each reader of the collected transaction did, per view: the requests it ended with,
    /// the entries it kept, and the values it took from decoded payloads. Errors before the
    /// collection. Read it before [`Self::finish`], which releases the readers.
    pub fn reader_counts(&self) -> Result<Vec<NamedReaderCounts>, String> {
        let views = self.views()?;
        let readers = views.collected()?;
        let mut counts = readers.q3.counts();
        counts.extend(readers.q12.counts());
        counts.extend(readers.q4.counts());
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
