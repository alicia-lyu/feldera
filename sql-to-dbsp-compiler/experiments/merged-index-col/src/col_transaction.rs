//! One COL transaction: the publication and the one scan that every COL query shares.
//!
//! COL serves many queries, but a transaction reads the index once. A
//! [`ColTransaction`] owns the publication of `Old` and `Dlt` (the generic
//! [`TransactionViews`]) and runs the scan ([`ColTransaction::scan`]): one
//! capture of `Dlt`, one [`ScanSession`] over `Old` and the decoded entries of
//! `Dlt`, and one build of the driving deltas. What differs per query goes in a
//! [`ColQuery`]: its own readers and its steps at a position (the hook of the generic routing,
//! for the joins that `route` has no notion of). Reads that several queries share are not a
//! query's: the scan's caller owns them as [`SharedReaders`], and a query registers a request
//! source on them when it is built. A query owns no driving delta: the transaction has one of each
//! relation, built once ([`crate::col_deltas`]). Every query sees every position in key order; a
//! position's payloads of `Old` are read and decoded once for all of them
//! (`Position::decoded`).
//!
//! The order of a scan:
//!
//! 1. [`capture`] reads `Dlt` once: the touched groups, each query's requests
//!    (through its readers and the shared readers' sources), and the decoded entries of the
//!    streams that some reader drives or reads in the after state.
//! 2. For each touched group, in key order, every key of `Old` or `Dlt`: [`ColQuery::steps`] of
//!    every query, then one [`route`] of the position over every query's stored readers and the
//!    shared readers. [`ColQuery::finish`] follows the last group.
//! 3. [`build_deltas`] consumes the decoded entries into the transaction's driving deltas.
//!
//! Routing follows all the steps of a position because a hook may add a request that the
//! routing then honors. A hook requests at an entry's own position, and the entries a request
//! asks for come later in key order: the chain's `ΔJ` is requested at an order and asks for that
//! order's lines, which follow it. A request therefore never has to reach a reader at the
//! position that made it, so the order among the queries' steps does not matter either.
//!
//! The chain (V3, V10, and V5), Q12, and Q4 are the queries so far ([`crate::q3`], [`crate::q12`],
//! [`crate::q4`]).

use std::time::{Duration, Instant};

use dbsp::trace::merged_index::{
    build_deltas, capture, route, DeltaReader, DeltaSink, Pass, Position, ScanSession,
    SessionCounts, StoredReader, TransactionViews,
};

use crate::{col_scan::SharedReaders, CustomerOrdersLineitemDefinition as Definition};

/// What one query adds to the one scan of a COL transaction.
pub trait ColQuery {
    /// The query's own readers (not the shared ones), for the capture of `Dlt`: they note their
    /// requests, and tell which streams of `Dlt` to decode.
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>>;

    /// The query's own readers of stored rows, which the scan routes at every position. A reader
    /// whose rows the hook builds is not listed.
    fn stored_readers(&mut self) -> Vec<&mut dyn StoredReader<Definition>>;

    /// A touched group begins; `prefix` is its group prefix.
    fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String>;

    /// A position of the group: a key of `Old`, of `Dlt`, or of both. The query takes its own
    /// steps, which may request from the shared readers (`shared`). It does not route: the scan
    /// routes the position once, after every query's steps.
    fn steps(
        &mut self,
        position: &mut Position<'_, '_, Definition>,
        shared: &mut SharedReaders,
    ) -> Result<(), String>;

    /// The scan is over: no position follows. A query that acts at the end of a group of
    /// positions (Q4's order, which ends after its last line) closes the last one here. Most
    /// queries take no step.
    fn finish(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// What a scan did.
#[derive(Clone, Copy, Debug)]
pub struct ScanOutcome {
    /// The session's counts, with `payload_decodes_dlt` filled in from the capture.
    pub counts: SessionCounts,
    /// The time spent on the driving deltas: the capture of `Dlt` and the build
    /// of the deltas from its decoded entries, apart from the scan.
    pub delta_preparation: Duration,
}

/// The publication of one COL transaction, and its one scan. `C` is what the
/// queries' collection leaves for the joins, sealed (see [`TransactionViews`]).
pub struct ColTransaction<C> {
    views: TransactionViews<C>,
}

impl<C> Clone for ColTransaction<C> {
    fn clone(&self) -> Self {
        Self {
            views: self.views.clone(),
        }
    }
}

impl<C> ColTransaction<C> {
    /// No publication. `name` names the state in errors.
    pub fn new(name: &'static str) -> Self {
        Self {
            views: TransactionViews::new(name),
        }
    }

    /// The publication, the contract check, the partner reads, and `finish`.
    pub fn views(&self) -> &TransactionViews<C> {
        &self.views
    }

    /// Scans the published transaction once for every query in `queries`, on
    /// this thread, and builds the driving deltas `deltas` from `Dlt`'s decoded entries (the
    /// transaction's one `ΔC`, `ΔO`, and `ΔL`, [`crate::col_deltas`]). `shared` holds the readers
    /// that the queries share, whose sources the queries registered when they were built. The
    /// caller reads the readers out afterwards, and measures the read owners around the call
    /// ([`dbsp::trace::merged_index::measure_collection`]).
    pub fn scan(
        &self,
        pass: Pass,
        queries: &mut [&mut dyn ColQuery],
        shared: &mut SharedReaders,
        deltas: &mut [&mut dyn DeltaSink<Definition>],
    ) -> Result<ScanOutcome, String> {
        let published = self.views.published()?;

        let capture_started = Instant::now();
        let captured = {
            let mut readers: Vec<&mut dyn DeltaReader<Definition>> = Vec::new();
            for query in queries.iter_mut() {
                readers.extend(query.readers());
            }
            readers.extend(shared.capture_readers());
            capture::<Definition>(&published.dlt, &mut readers)?
        };
        let mut delta_preparation = capture_started.elapsed();

        let mut session = ScanSession::<Definition>::with_readahead(
            &published.old,
            &captured.decoded,
            &captured.touched,
            pass,
            self.views.readahead_window(),
        );
        while let Some(prefix) = session.next_group() {
            for query in queries.iter_mut() {
                query.enter_group(prefix)?;
            }
            while session.key().is_some() {
                {
                    let mut position = Position::at(&mut session);
                    for query in queries.iter_mut() {
                        query.steps(&mut position, shared)?;
                    }
                    let mut stored: Vec<&mut dyn StoredReader<Definition>> = Vec::new();
                    for query in queries.iter_mut() {
                        stored.extend(query.stored_readers());
                    }
                    stored.extend(shared.stored_readers());
                    route(&mut position, &mut stored)?;
                }
                session.step();
            }
        }
        for query in queries.iter_mut() {
            query.finish()?;
        }
        let counts = SessionCounts {
            payload_decodes_dlt: captured.payload_decodes_dlt,
            ..session.counts()
        };
        drop(session);

        // The scan is done with the decoded entries: the deltas consume them.
        let build_started = Instant::now();
        build_deltas::<Definition>(captured.decoded, deltas)?;
        delta_preparation += build_started.elapsed();

        Ok(ScanOutcome {
            counts,
            delta_preparation,
        })
    }
}
