//! Query-specific partner reads for the Q14 view circuit.
//!
//! The view is `V = L ⋈ P` on `partkey`. Its delta rule has two partner
//! reads, `ΔV = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP`, each a [`Reader`]:
//!
//! | Reader | Requests of | Keeps |
//! | --- | --- | --- |
//! | `P⁺` ([`PartsAfter`]) | `ΔL` | the parts of `ΔL`, after: `Old`'s row and `ΔP`'s rows |
//! | `L⁻` ([`LineitemsBefore`]) | `ΔP` | the line items of each part in `ΔP`, before |
//!
//! Both requests are part groups (depth 1), so `P⁺` is a path read and `L⁻` a
//! range read of the group. The caller maintains the index and publishes a
//! transaction's `Old` and `Dlt`; [`Q14State::collect`] reads each once, as
//! `ColViews` does for Q3:
//!
//! 1. [`capture`] reads `Dlt` once: the touched parts, each reader's requests,
//!    and the decoded entries of `Dlt` (the parts and the line items).
//! 2. One scan session visits the touched parts' groups over `Old` and those
//!    decoded entries, and [`route`] copies the entries each reader keeps.
//! 3. [`build_deltas`] turns the decoded entries into the driving deltas `ΔP`
//!    and `ΔL` (moved to the caller in [`DrivingDeltas`]).
//!
//! `L⁻` is a before reader: `Old`'s rows, which `route` copies. `P⁺` is an
//! after reader (`PartnerState::After`): `Old`'s row plus `ΔP`'s rows, which
//! `route` gives it, in one entry, whether `Old` has the part or `ΔP` alone
//! inserts it. Q14 has one join, so nothing is computed at routing and there
//! is no hook. A Partsupp-only change touches its part's group, which the scan
//! enters and nobody keeps anything from.
//!
//! Only `L⁻` reads past a group's first entry, so the scan leaves a group that
//! `L⁻` does not request after that entry: for a refresh that changes only
//! line items, the session reads one entry per touched part.
//!
//! The query-independent state (the publication, the sealed readers, the
//! contract check, and the session reads) is DBSP's
//! [`TransactionViews`](dbsp::trace::merged_index::TransactionViews).

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use dbsp::{
    circuit::RootCircuit,
    trace::merged_index::{
        build_deltas, capture, measure_collection, route, Delta, DeltaReader, DeltaSink,
        DrivingDelta, JoinPartner, MergedIndexBatch, PartnerState, Pass, Position, Published,
        Reader, ReaderDefinition, ScanSession, SealedReader, SessionCounts, SessionReads,
        SourceSnapshot, StoredReader, TransactionViews,
    },
    typed_batch::SpineSnapshot,
    utils::{Tup1, Tup6},
    DBData, OrdIndexedZSet, OrdZSet, Stream,
};
use feldera_sqllib::{Date, SqlDecimal, SqlString};

use super::{
    prefix_partkey, Key, PartPartsuppLineitemDefinition, Payload,
    INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER, INDEX_ID_PART_BY_PARTKEY,
};

type Definition = PartPartsuppLineitemDefinition;

/// The parts, indexed by `partkey`: `(p_type)`.
pub type PartByPartkeyVector = OrdIndexedZSet<Tup1<i64>, Tup1<SqlString>>;

/// A line item's value in [`LineitemByPartkeyVector`]: `(l_suppkey,
/// l_orderkey, l_linenumber, l_extendedprice, l_discount, l_shipdate)`.
///
/// It starts with the trie's path fields below the part, in trie order, so
/// that the rows of a part arrive in value order as the index holds them, as
/// a [`Reader`]'s builder requires: without `l_suppkey`, the lines of a later
/// supplier could carry a smaller orderkey.
pub type LineValue = Tup6<i64, i64, i32, SqlDecimal<15, 2>, SqlDecimal<4, 2>, Date>;

/// The line items, indexed by `partkey`, with [`LineValue`]s.
pub type LineitemByPartkeyVector = OrdIndexedZSet<Tup1<i64>, LineValue>;

/// The driving deltas of one transaction, `ΔP` and `ΔL`: the batches that
/// `capture` built from `Dlt`, indexed by `partkey`.
pub struct DrivingDeltas {
    pub parts: PartByPartkeyVector,
    pub lines: LineitemByPartkeyVector,
}

/// What [`Q14State::collect`] hands the driver.
pub struct Collection {
    /// The driving deltas, for the view circuit's input handles. They leave
    /// `Q14State` here, once per transaction: collecting again errors.
    pub driving: DrivingDeltas,
    /// The time spent preparing the driving deltas (the capture of `Dlt` and
    /// building them from its decoded entries), apart from the scan.
    pub delta_preparation: Duration,
}

// ---- The two reader definitions ----

/// `P⁺`: the parts after the transaction, driven by `ΔL`. A path read of the
/// Part stream at `partkey`.
pub struct PartsAfter;

impl ReaderDefinition for PartsAfter {
    type Index = Definition;
    type Key = Tup1<i64>;
    type Val = Tup1<SqlString>;
    type Class = JoinPartner;
    type DeltaKey = Tup1<i64>;
    type DeltaVal = LineValue;
    const PARTNER_STREAM: Option<u8> = Some(INDEX_ID_PART_BY_PARTKEY);
    const STATE: PartnerState = PartnerState::After;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta =
        DrivingDelta::Stream(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        match (key, payload) {
            (Key::PartByPartkey(key), Payload::PartByPartkey(payload)) => {
                Ok((Tup1(key.partkey), Tup1(payload.p_type.clone())))
            }
            other => Err(format!("expected a Part entry, found {other:?}")),
        }
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        unfold_line(key, payload)
    }
}

/// `L⁻`: the line items before the transaction, driven by `ΔP`. A range read
/// of the Lineitem stream below the part.
pub struct LineitemsBefore;

impl ReaderDefinition for LineitemsBefore {
    type Index = Definition;
    type Key = Tup1<i64>;
    type Val = LineValue;
    type Class = JoinPartner;
    type DeltaKey = Tup1<i64>;
    type DeltaVal = Tup1<SqlString>;
    const PARTNER_STREAM: Option<u8> =
        Some(INDEX_ID_LINEITEM_BY_PARTKEY_SUPPKEY_ORDERKEY_LINENUMBER);
    const STATE: PartnerState = PartnerState::Before;
    const REQUEST_DEPTH: usize = 1;
    const DRIVING_DELTA: DrivingDelta = DrivingDelta::Stream(INDEX_ID_PART_BY_PARTKEY);

    fn unfold(key: &Key, payload: &Payload) -> Result<(Self::Key, Self::Val), String> {
        unfold_line(key, payload)
    }

    fn unfold_delta(
        key: &Key,
        payload: &Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        PartsAfter::unfold(key, payload)
    }
}

fn unfold_line(key: &Key, payload: &Payload) -> Result<(Tup1<i64>, LineValue), String> {
    match (key, payload) {
        (
            Key::LineitemByPartkeySuppkeyOrderkeyLinenumber(key),
            Payload::LineitemByPartkeySuppkeyOrderkeyLinenumber(payload),
        ) => Ok((
            Tup1(key.partkey),
            Tup6(
                key.suppkey,
                key.orderkey,
                key.linenumber,
                payload.l_extendedprice,
                payload.l_discount,
                payload.l_shipdate,
            ),
        )),
        other => Err(format!("expected a Lineitem entry, found {other:?}")),
    }
}

// ---- Routing: the generic route alone ----

/// Scans every touched group of `session`, routing each position to the two
/// readers. Q14 adds no step of its own.
///
/// Only `L⁻` keeps entries past a group's first: `P⁺` keeps the part's row,
/// whose key (the group prefix, the terminator, the part's stream id) sorts
/// below every child's: `KeyEncoder::finish` ends a complete key with the
/// terminator `0x00`, where a child's key goes on with a tag
/// (`KeyEncoder::field`), and tags start at `0x01`. So a group that `L⁻` does
/// not request is left after its first entry, and the session moves on to the
/// next group without reading the rest of this one. COL's scan has no such step:
/// it reads each touched group end to end.
fn scan(
    session: &mut ScanSession<'_, Definition>,
    parts: &mut Reader<PartsAfter>,
    lines: &mut Reader<LineitemsBefore>,
) -> Result<(), String> {
    while let Some(group) = session.next_group() {
        let whole_group = lines.requests().contains(group);
        while session.key().is_some() {
            {
                let mut position = Position::at(session);
                let readers: &mut [&mut dyn StoredReader<Definition>] = &mut [parts, lines];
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

// ---- The state of one transaction ----

/// The readers of one transaction, sealed by [`Q14State::collect`].
struct CollectedReaders {
    parts: SealedReader<PartsAfter>,
    lines: SealedReader<LineitemsBefore>,
}

/// One externally prepared transaction's index views and readers, shared by
/// the view circuit's join. The order of a transaction is `ColViews`'s:
/// [`publish`](Self::publish), [`collect`](Self::collect), the join's
/// partner reads, then [`finish`](Self::finish) once the view transaction
/// has committed.
///
/// The partner reads can check that every key of the circuit's delta is one
/// of its reader's requests ([`Self::enable_contract_check`]); a measured run
/// must not enable it.
#[derive(Clone)]
pub struct Q14State {
    views: TransactionViews<CollectedReaders>,
}

impl Default for Q14State {
    fn default() -> Self {
        Self {
            views: TransactionViews::new("Q14"),
        }
    }
}

impl Q14State {
    /// Makes every partner read check its contract (all clones share the
    /// setting).
    pub fn enable_contract_check(&self) {
        self.views.enable_contract_check();
    }

    /// Publishes a transaction's `Old` and `Dlt`.
    pub fn publish(&self, old: SourceSnapshot, dlt: Arc<MergedIndexBatch>) -> Result<(), String> {
        self.views.publish(old, dlt)
    }

    /// Reads `Dlt` and `Old` once each and fills the readers, which are
    /// sealed and kept until [`Self::finish`]. The index is read here, on the
    /// calling thread under the merged index's read owner, and nowhere else.
    ///
    /// Returns the driving deltas, which leave `Q14State` here, and the time
    /// spent preparing them. A second `collect` of one publication errors.
    pub fn collect(&self, pass: Pass) -> Result<Collection, String> {
        let views = self.views()?;
        let (collected, driver_reads, driver_expansions) = measure_collection(|| {
            let mut parts = Reader::<PartsAfter>::new()?;
            let mut lines = Reader::<LineitemsBefore>::new()?;

            let capture_started = Instant::now();
            let drivers: &mut [&mut dyn DeltaReader<Definition>] = &mut [&mut parts, &mut lines];
            let captured = capture::<Definition>(&views.dlt, drivers)?;
            let mut delta_preparation = capture_started.elapsed();

            let mut session = ScanSession::<Definition>::new(
                &views.old,
                &captured.decoded,
                &captured.touched,
                pass,
            );
            scan(&mut session, &mut parts, &mut lines)?;
            let counts = SessionCounts {
                payload_decodes_dlt: captured.payload_decodes_dlt,
                ..session.counts()
            };
            drop(session);

            // The driving deltas, `ΔL` of `P⁺` and `ΔP` of `L⁻`, are built from the decoded
            // entries that the scan has finished with.
            let build_started = Instant::now();
            let mut delta_lines = Delta::<PartsAfter>::new()?;
            let mut delta_parts = Delta::<LineitemsBefore>::new()?;
            let deltas: &mut [&mut dyn DeltaSink<Definition>] =
                &mut [&mut delta_lines, &mut delta_parts];
            build_deltas::<Definition>(captured.decoded, deltas)?;
            delta_preparation += build_started.elapsed();

            let readers = CollectedReaders {
                parts: parts.into_sealed()?,
                lines: lines.into_sealed()?,
            };
            // The deltas are moved out, not cloned.
            let driving = DrivingDeltas {
                parts: delta_parts.into_batch()?,
                lines: delta_lines.into_batch()?,
            };
            Ok::<_, String>((readers, driving, counts, delta_preparation))
        });
        let (readers, driving, counts, delta_preparation) = collected?;
        views.set_collected(
            readers,
            SessionReads::new(counts, driver_reads, driver_expansions),
        )?;
        Ok(Collection {
            driving,
            delta_preparation,
        })
    }

    /// Releases the readers and published views after the view transaction,
    /// and returns what collecting them read (nothing, if never collected).
    pub fn finish(&self) -> Result<SessionReads, String> {
        self.views.finish()
    }

    fn views(&self) -> Result<Arc<Published<CollectedReaders>>, String> {
        self.views.published()
    }

    /// `P⁺`: the parts after the transaction, driven by `ΔL`: for each part
    /// of `ΔL`, `Old`'s row and `ΔP`'s rows, consolidated.
    pub fn parts_after(
        &self,
        delta: &SpineSnapshot<LineitemByPartkeyVector>,
    ) -> Result<SpineSnapshot<PartByPartkeyVector>, String> {
        self.views
            .partner(|readers| &readers.parts, delta, part_request, "P⁺")
    }

    /// `L⁻`: the line items before the transaction, driven by `ΔP`: every
    /// line item of each part of `ΔP`.
    pub fn lineitems_before(
        &self,
        delta: &SpineSnapshot<PartByPartkeyVector>,
    ) -> Result<SpineSnapshot<LineitemByPartkeyVector>, String> {
        self.views
            .partner(|readers| &readers.lines, delta, part_request, "L⁻")
    }
}

/// The request prefix of a part group, and its description for errors.
fn part_request(&Tup1(part): &Tup1<i64>) -> (Vec<u8>, String) {
    (prefix_partkey(part), format!("part {part}"))
}

/// `V = L ⋈ P` on `partkey`, with both historical operands read from the
/// collected readers: `ΔV = ΔL ⋈ P⁺ + L⁻ ⋈ ΔP`.
pub fn join_lineitems_parts<F, OV>(
    lines: &Stream<RootCircuit, LineitemByPartkeyVector>,
    parts: &Stream<RootCircuit, PartByPartkeyVector>,
    state: Q14State,
    join: F,
) -> Stream<RootCircuit, OrdZSet<OV>>
where
    OV: DBData,
    F: Fn(&Tup1<i64>, &LineValue, &Tup1<SqlString>) -> OV + Clone + 'static,
{
    let before = state.clone();
    lines.join_with_snapshot_readers(
        parts,
        move |delta| {
            state
                .parts_after(delta)
                .expect("Q14 P+ reconstruction failed")
        },
        move |delta| {
            before
                .lineitems_before(delta)
                .expect("Q14 L- reconstruction failed")
        },
        join,
    )
}

#[cfg(test)]
mod tests;
