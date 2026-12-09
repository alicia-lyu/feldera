//! One COL transaction: the publication and the one scan that every COL query shares.
//!
//! COL serves many queries, but a transaction reads the index once. A
//! [`ColTransaction`] owns the publication of `Old` and `Dlt` (the generic
//! [`TransactionViews`]) and runs the scan ([`ColTransaction::scan`]): one
//! capture of `Dlt`, one [`ScanSession`] over `Old` and the decoded entries of
//! `Dlt`, and one build of the driving deltas. What differs per query goes in a
//! [`ColQuery`]: its readers, its driving deltas, and its steps at a position
//! (the hook of the generic routing, for the joins that `route` has no notion
//! of). A query's steps run before its readers route the position, and every
//! query sees every position in key order; a position's payloads of `Old` are
//! read and decoded once for all of them (`Position::decoded`).
//!
//! The order of a scan:
//!
//! 1. [`capture`] reads `Dlt` once: the touched groups, each query's requests
//!    (through its readers), and the decoded entries of the streams that some
//!    reader drives or reads in the after state.
//! 2. For each touched group, in key order, every key of `Old` or `Dlt`:
//!    [`ColQuery::visit`] of each query, then [`ColQuery::finish`] after the last group.
//! 3. [`build_deltas`] consumes the decoded entries into the queries' driving
//!    deltas.
//!
//! Q3, Q12, and Q4 are the queries so far ([`crate::q3`], [`crate::q12`], [`crate::q4`]).

use std::time::{Duration, Instant};

use dbsp::trace::merged_index::{
    build_deltas, capture, DeltaReader, DeltaSink, Pass, Position, ScanSession, SessionCounts,
    TransactionViews,
};

use crate::CustomerOrdersLineitemDefinition as Definition;

/// What one query adds to the one scan of a COL transaction.
pub trait ColQuery {
    /// The query's readers, for the capture of `Dlt`: they note their requests,
    /// and tell which streams of `Dlt` to decode.
    fn readers(&mut self) -> Vec<&mut dyn DeltaReader<Definition>>;

    /// The query's driving deltas, which the build after the scan fills.
    fn deltas(&mut self) -> Vec<&mut dyn DeltaSink<Definition>>;

    /// A touched group begins; `prefix` is its group prefix.
    fn enter_group(&mut self, prefix: &[u8]) -> Result<(), String>;

    /// A position of the group: a key of `Old`, of `Dlt`, or of both. The query
    /// takes its own steps, then routes the position to its readers.
    fn visit(&mut self, position: &mut Position<'_, '_, Definition>) -> Result<(), String>;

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
    /// this thread. The caller reads the queries' readers and deltas out
    /// afterwards, and measures the read owners around the call
    /// ([`dbsp::trace::merged_index::measure_collection`]).
    pub fn scan(
        &self,
        pass: Pass,
        queries: &mut [&mut dyn ColQuery],
    ) -> Result<ScanOutcome, String> {
        let published = self.views.published()?;

        let capture_started = Instant::now();
        let captured = {
            let mut readers: Vec<&mut dyn DeltaReader<Definition>> = Vec::new();
            for query in queries.iter_mut() {
                readers.extend(query.readers());
            }
            capture::<Definition>(&published.dlt, &mut readers)?
        };
        let mut delta_preparation = capture_started.elapsed();

        let mut session = ScanSession::<Definition>::new(
            &published.old,
            &captured.decoded,
            &captured.touched,
            pass,
        );
        while let Some(prefix) = session.next_group() {
            for query in queries.iter_mut() {
                query.enter_group(prefix)?;
            }
            while session.key().is_some() {
                {
                    let mut position = Position::at(&mut session);
                    for query in queries.iter_mut() {
                        query.visit(&mut position)?;
                    }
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
        {
            let mut deltas: Vec<&mut dyn DeltaSink<Definition>> = Vec::new();
            for query in queries.iter_mut() {
                deltas.extend(query.deltas());
            }
            build_deltas::<Definition>(captured.decoded, &mut deltas)?;
        }
        delta_preparation += build_started.elapsed();

        Ok(ScanOutcome {
            counts,
            delta_preparation,
        })
    }
}
