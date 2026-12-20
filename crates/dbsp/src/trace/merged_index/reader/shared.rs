//! Readers that several views share: one partner side, several request sources.
//!
//! A [`ReaderDefinition`] has two sides. The *partner side* decides which
//! index rows the reader keeps: the partner stream, its state, the request depth, and how an entry
//! unfolds into a row. The *request side* decides which request nodes are asked for: the driving
//! delta, the request filter, and how a driving entry unfolds. Two views whose reads agree on the
//! partner side can share one reader that keeps the union of what they request. The rule, with the
//! worked example, is in `docs/design/merged-index/view-sharing.md`.
//!
//! The two sides are the traits [`PartnerDefinition`] and [`RequestSource`]. Every
//! `ReaderDefinition` is both through a blanket impl, so an existing definition needs no change
//! and [`Reader`](super::Reader) is unchanged. A definition that only describes one side
//! implements just that trait.
//!
//! A [`SharedReader`] holds one partner side and a list of sources, each a [`SourceRequests`]:
//!
//! * A source keeps its *own* [`Requests`] list, because [`Requests::push`] needs ascending order
//!   and the sources fill their lists in different orders: a stream source at the capture, in
//!   `Dlt`'s key order, and a join source ([`DrivingDelta::Join`]) during the scan, as the hook
//!   computes its rows.
//! * The routing asks every list and takes the union ([`SharedReader::has`] and
//!   [`StoredReader::keeps`]). A request is a byte prefix of a folded key and does not record
//!   which source made it, so any source whose prefixes name the reader's request node can feed it.
//! * A source's row types are erased where the generic layer meets them. It needs the driving
//!   entry only to apply the source's request filter, and that is a plain function pointer
//!   (`RowFilter`) built when the source is added. The typed driving deltas stay in
//!   [`Delta`](super::Delta), which the caller owns, one for each stream source.
//! * A reader has exactly the sources its caller adds, so a build whose view set leaves a consumer
//!   out simply does not add that consumer's source. The generic layer knows nothing of the view
//!   set.
//!
//! The counters keep the same split. [`ReaderCounts`] is the shared work (`keys_kept`,
//! `values_taken`, and the requests of the union); [`SourceCounts`] is what each source asked for.

use std::{collections::BTreeSet, sync::Arc};

use crate::{
    DBData, ZWeight,
    typed_batch::{Batch as TypedBatchTrait, BatchReader, SpineSnapshot},
};

use super::{
    ClassBatch, ClassInner, DeltaReader, DrivingDelta, MergedIndexDefinition, PartnerBatch,
    PartnerRows, PartnerState, ReaderClass, ReaderCounts, ReaderDefinition, Requests, SealedReader,
    StoredReader, driving_request_width, snapshot_of,
};

type IndexKey<D> = <D as MergedIndexDefinition>::Key;
type IndexPayload<D> = <D as MergedIndexDefinition>::Payload;

/// The partner side of a reader: which index rows it keeps and how they become rows of the partner
/// batch. See the [module docs](self).
pub trait PartnerDefinition {
    /// The index that the reader reads.
    type Index: MergedIndexDefinition;

    /// The key and value of the partner batch's rows.
    type Key: DBData;
    type Val: DBData;

    /// The kind of reader, which fixes the partner batch and its weight
    /// ([`ReaderDefinition::Class`]).
    type Class: ReaderClass<Self::Key, Self::Val>;

    /// The stream whose entries the partner batch keeps, or `None` if the hook builds the rows
    /// ([`ReaderDefinition::PARTNER_STREAM`]). Only a reader with a stream can be shared in the
    /// sense of the design, since a hook-built partner is a relation that only its hook defines.
    const PARTNER_STREAM: Option<u8>;

    /// The state of the partner that the reader keeps ([`ReaderDefinition::STATE`]).
    const STATE: PartnerState;

    /// How many leading fields of a key name the request node
    /// ([`ReaderDefinition::REQUEST_DEPTH`]). The stream and the depth together fix the node.
    const REQUEST_DEPTH: usize;

    /// A stream whose path gives the request width when the reader has no partner stream
    /// ([`ReaderDefinition::REQUEST_PATH_STREAM`]).
    const REQUEST_PATH_STREAM: Option<u8> = None;

    /// Unfolds a partner entry into a row of the partner batch ([`ReaderDefinition::unfold`]).
    fn unfold_partner(
        _key: &IndexKey<Self::Index>,
        _payload: &IndexPayload<Self::Index>,
    ) -> Result<(Self::Key, Self::Val), String> {
        Err("this reader has no stored partner rows".into())
    }
}

impl<R: ReaderDefinition> PartnerDefinition for R {
    type Index = <R as ReaderDefinition>::Index;
    type Key = <R as ReaderDefinition>::Key;
    type Val = <R as ReaderDefinition>::Val;
    type Class = <R as ReaderDefinition>::Class;

    const PARTNER_STREAM: Option<u8> = <R as ReaderDefinition>::PARTNER_STREAM;
    const STATE: PartnerState = <R as ReaderDefinition>::STATE;
    const REQUEST_DEPTH: usize = <R as ReaderDefinition>::REQUEST_DEPTH;
    const REQUEST_PATH_STREAM: Option<u8> = <R as ReaderDefinition>::REQUEST_PATH_STREAM;

    fn unfold_partner(
        key: &IndexKey<Self::Index>,
        payload: &IndexPayload<Self::Index>,
    ) -> Result<(Self::Key, Self::Val), String> {
        <R as ReaderDefinition>::unfold(key, payload)
    }
}

/// The request side of a reader: which request nodes one consumer asks for. See the
/// [module docs](self).
pub trait RequestSource {
    /// The index whose entries drive the source.
    type Index: MergedIndexDefinition;

    /// The key and value of the driving delta's rows.
    type DeltaKey: DBData;
    type DeltaVal: DBData;

    /// How the driving delta arises ([`ReaderDefinition::DRIVING_DELTA`]).
    const DRIVING_DELTA: DrivingDelta;

    /// Whether [`requests_row`](Self::requests_row) can say no
    /// ([`ReaderDefinition::FILTERS_REQUESTS`]).
    const FILTERS_REQUESTS: bool = false;

    /// Whether a row of the driving delta makes a request ([`ReaderDefinition::requests_row`]).
    fn requests_row(_key: &Self::DeltaKey, _value: &Self::DeltaVal) -> bool {
        true
    }

    /// Unfolds an entry of the driving stream into a row of the driving delta
    /// ([`ReaderDefinition::unfold_delta`]). Only called for a [`DrivingDelta::Stream`].
    fn unfold_delta(
        _key: &IndexKey<Self::Index>,
        _payload: &IndexPayload<Self::Index>,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        Err("this source's driving delta is not a stream of the index".into())
    }
}

impl<R: ReaderDefinition> RequestSource for R {
    type Index = <R as ReaderDefinition>::Index;
    type DeltaKey = <R as ReaderDefinition>::DeltaKey;
    type DeltaVal = <R as ReaderDefinition>::DeltaVal;

    const DRIVING_DELTA: DrivingDelta = <R as ReaderDefinition>::DRIVING_DELTA;
    const FILTERS_REQUESTS: bool = <R as ReaderDefinition>::FILTERS_REQUESTS;

    fn requests_row(key: &Self::DeltaKey, value: &Self::DeltaVal) -> bool {
        <R as ReaderDefinition>::requests_row(key, value)
    }

    fn unfold_delta(
        key: &IndexKey<Self::Index>,
        payload: &IndexPayload<Self::Index>,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        <R as ReaderDefinition>::unfold_delta(key, payload)
    }
}

/// The request filter of a source with its row types erased: whether a driving entry, given its
/// unfolded key and one decoded payload, makes a request.
type RowFilter<D> = fn(&IndexKey<D>, &IndexPayload<D>) -> Result<bool, String>;

/// Applies `S`'s [`requests_row`](RequestSource::requests_row) to one driving entry.
fn row_passes<S: RequestSource>(
    key: &IndexKey<S::Index>,
    payload: &IndexPayload<S::Index>,
) -> Result<bool, String> {
    let (delta_key, delta_value) = S::unfold_delta(key, payload)?;
    Ok(S::requests_row(&delta_key, &delta_value))
}

/// Which source of a [`SharedReader`]: its position in the order the sources were added.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceId(usize);

/// What one source asked for in a transaction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub struct SourceCounts {
    /// The distinct request prefixes of this source's list.
    pub requests: u64,
    /// The driving entries whose rows all failed the source's request filter, so they made no
    /// request.
    pub entries_filtered: u64,
}

/// One source of a [`SharedReader`]: its own list of requests, filled either at the capture (a
/// stream source, through [`DeltaReader`]) or by the hook ([`request`](Self::request), a join
/// source). Its row types are erased, so a reader's sources may differ in them.
pub struct SourceRequests<D: MergedIndexDefinition> {
    driving: DrivingDelta,
    /// The partner stream whose `Dlt` entries the reader's after state needs, if any. Every
    /// source reports it, so the capture decodes the stream while the reader has a source.
    after_stream: Option<u8>,
    /// The byte length of a request prefix, which is the request node's width.
    width: usize,
    /// Set only for a source that filters its requests.
    filter: Option<RowFilter<D>>,
    requests: Requests,
    entries_filtered: u64,
}

impl<D: MergedIndexDefinition> SourceRequests<D> {
    /// The requests of this source alone.
    pub fn requests(&self) -> &Requests {
        &self.requests
    }

    /// What this source asked for so far.
    pub fn counts(&self) -> SourceCounts {
        SourceCounts {
            requests: self.requests.len() as u64,
            entries_filtered: self.entries_filtered,
        }
    }

    /// Adds a request that the hook computed, for a [`DrivingDelta::Join`] source. The prefix
    /// must have the request node's width, and the hook's prefixes must ascend within the source.
    pub fn request(&mut self, prefix: &[u8]) -> Result<(), String> {
        if self.driving != DrivingDelta::Join {
            return Err("only a source driven by a join takes requests from the hook".into());
        }
        if prefix.len() != self.width {
            return Err(format!(
                "request {prefix:?} has {} bytes, but the request node has {}",
                prefix.len(),
                self.width
            ));
        }
        self.requests.push(prefix)
    }
}

impl<D: MergedIndexDefinition> DeltaReader<D> for SourceRequests<D> {
    fn driving_stream(&self) -> Option<u8> {
        match self.driving {
            DrivingDelta::Stream(stream) => Some(stream),
            _ => None,
        }
    }

    fn after_stream(&self) -> Option<u8> {
        self.after_stream
    }

    fn filters_requests(&self) -> bool {
        self.filter.is_some()
    }

    fn note_request(
        &mut self,
        folded: &[u8],
        entry: Option<(&D::Key, &[(D::Payload, ZWeight)])>,
    ) -> Result<(), String> {
        let prefix = folded
            .get(..self.width)
            .ok_or_else(|| format!("delta key {folded:?} is shorter than its request prefix"))?;
        if let Some(filter) = self.filter {
            let (key, values) =
                entry.ok_or("a source that filters its requests needs the entry")?;
            let mut passes = false;
            for (payload, _) in values {
                if filter(key, payload)? {
                    passes = true;
                    break;
                }
            }
            if !passes {
                self.entries_filtered += 1;
                return Ok(());
            }
        }
        self.requests.push(prefix)
    }
}

/// One partner read that several consumers share: one partner side `P` and a list of sources.
/// See the [module docs](self).
pub struct SharedReader<P: PartnerDefinition> {
    /// The byte length of a request prefix. Known from the partner or path stream, or else from
    /// the first stream source.
    request_width: Option<usize>,
    sources: Vec<SourceRequests<P::Index>>,
    partner: PartnerRows<P::Class, P::Key, P::Val>,
    /// The shared work: `keys_kept` and `values_taken`. The other fields are derived from the
    /// sources when asked.
    counts: ReaderCounts,
}

impl<P: PartnerDefinition> SharedReader<P> {
    /// A reader with its partner side checked against the index's trie, and no source yet. Add
    /// the sources with [`add_source`](Self::add_source).
    pub fn new() -> Result<Self, String> {
        let trie = &<P::Index as MergedIndexDefinition>::TRIE;
        let partner_width = P::PARTNER_STREAM
            .map(|stream| trie.prefix_width(stream, P::REQUEST_DEPTH))
            .transpose()?;
        let path_width = P::REQUEST_PATH_STREAM
            .map(|stream| trie.prefix_width(stream, P::REQUEST_DEPTH))
            .transpose()?;
        Ok(Self {
            request_width: partner_width.or(path_width),
            sources: Vec::new(),
            partner: PartnerRows::Building(Box::default()),
            counts: ReaderCounts::default(),
        })
    }

    /// Adds a source `S`, which asks for request nodes of this reader's partner. Checks it as
    /// [`Reader::new`](super::Reader::new) checks a definition: a stream source's path must equal
    /// the partner's down to the request node. A view outside the build's view set adds no source.
    pub fn add_source<S: RequestSource<Index = P::Index>>(&mut self) -> Result<SourceId, String> {
        let trie = &<P::Index as MergedIndexDefinition>::TRIE;
        let stream_width =
            driving_request_width(trie, P::REQUEST_DEPTH, P::PARTNER_STREAM, S::DRIVING_DELTA)?;
        let request_width = match (self.request_width, stream_width) {
            (Some(known), Some(width)) if known != width => {
                return Err(format!(
                    "a source's request prefix has {width} bytes, but the reader's has {known}"
                ));
            }
            (known, width) => known.or(width),
        }
        .ok_or(
            "a reader needs a partner stream, a driving stream, or a request path stream to know its request width",
        )?;
        self.request_width = Some(request_width);
        self.sources.push(SourceRequests {
            driving: S::DRIVING_DELTA,
            after_stream: match P::STATE {
                PartnerState::After => P::PARTNER_STREAM,
                PartnerState::Before => None,
            },
            width: request_width,
            filter: S::FILTERS_REQUESTS.then_some(row_passes::<S> as RowFilter<P::Index>),
            requests: Requests::default(),
            entries_filtered: 0,
        });
        Ok(SourceId(self.sources.len() - 1))
    }

    /// The sources, in the order they were added, for the capture: each is a [`DeltaReader`].
    pub fn sources_mut(&mut self) -> &mut [SourceRequests<P::Index>] {
        &mut self.sources
    }

    /// One source. Panics on an id of another reader.
    pub fn source(&self, id: SourceId) -> &SourceRequests<P::Index> {
        &self.sources[id.0]
    }

    /// One source, for the hook's [`request`](SourceRequests::request). Panics on an id of
    /// another reader.
    pub fn source_mut(&mut self, id: SourceId) -> &mut SourceRequests<P::Index> {
        &mut self.sources[id.0]
    }

    /// The length of a request prefix, in bytes.
    pub fn request_width(&self) -> Option<usize> {
        self.request_width
    }

    /// Whether some source requests `prefix`. Moves forward in the lists it asks, so the
    /// questions must come in folded-key order ([`Requests::has`]).
    pub fn has(&mut self, prefix: &[u8]) -> bool {
        // A list that is not asked keeps its pointer, which a later question catches up. The
        // pointer only lags, and a lagging pointer never gives a wrong answer.
        self.sources
            .iter_mut()
            .any(|source| source.requests.has(prefix))
    }

    /// Whether some source has a request that starts with `prefix`, such as a group prefix for
    /// requests at a deeper node. Moves forward ([`Requests::has_below`]).
    pub fn has_below(&mut self, prefix: &[u8]) -> bool {
        self.sources
            .iter_mut()
            .any(|source| source.requests.has_below(prefix))
    }

    /// Whether some source requests `prefix`, by search. No ordering is needed.
    pub fn contains(&self, prefix: &[u8]) -> bool {
        self.sources
            .iter()
            .any(|source| source.requests.contains(prefix))
    }

    /// Adds a partner row that the hook built ([`Reader::push_row`](super::Reader::push_row)).
    pub fn push_row(
        &mut self,
        key: P::Key,
        value: P::Val,
        weight: <P::Class as ReaderClass<P::Key, P::Val>>::Weight,
    ) -> Result<(), String> {
        match &mut self.partner {
            PartnerRows::Building(builder) => {
                self.counts.values_taken += 1;
                builder.push(key, value, weight)
            }
            PartnerRows::Sealed(_) => Err("the partner batch is already sealed".into()),
        }
    }

    /// Ends the partner batch's open entry ([`RowBuilder`](super::RowBuilder)).
    pub fn end_entry(&mut self) -> Result<(), String> {
        match &mut self.partner {
            PartnerRows::Building(builder) => {
                self.counts.keys_kept += 1;
                builder.end_entry()
            }
            PartnerRows::Sealed(_) => Err("the partner batch is already sealed".into()),
        }
    }

    /// What the reader did so far: the work it shares among its sources, and the requests of
    /// their union. `entries_filtered` is the total over the sources.
    pub fn counts(&self) -> ReaderCounts {
        ReaderCounts {
            requests: distinct_requests(self.sources.iter().map(|source| &source.requests)),
            entries_filtered: self
                .sources
                .iter()
                .map(|source| source.entries_filtered)
                .sum(),
            ..self.counts
        }
    }

    /// What one source asked for. Panics on an id of another reader.
    pub fn source_counts(&self, id: SourceId) -> SourceCounts {
        self.source(id).counts()
    }

    /// The partner batch, as the one-batch snapshot that a join reads, once
    /// [`seal_partner`](Self::seal_partner) has sealed it.
    pub fn partner(&self) -> Result<SpineSnapshot<ClassBatch<P::Class, P::Key, P::Val>>, String> {
        let PartnerRows::Sealed(batch) = &self.partner else {
            return Err("the partner batch is not sealed yet".into());
        };
        Ok(snapshot_of::<ClassBatch<P::Class, P::Key, P::Val>>(batch))
    }

    /// Seals the partner batch, once the routing is done.
    pub fn seal_partner(&mut self) -> Result<(), String> {
        if let PartnerRows::Building(builder) = &mut self.partner {
            let builder = std::mem::take(builder);
            self.partner = PartnerRows::Sealed(Arc::new((*builder).finish()?.into_inner()));
        }
        Ok(())
    }

    /// Ends the routing: seals the partner batch if it is still open, and keeps the sources'
    /// requests with it as a [`SealedSharedReader`], which no one can change and which threads
    /// can share.
    pub fn into_sealed(self) -> Result<SealedSharedReader<P>, String> {
        let counts = self.counts();
        let partner = match self.partner {
            PartnerRows::Building(builder) => Arc::new((*builder).finish()?.into_inner()),
            PartnerRows::Sealed(batch) => batch,
        };
        Ok(SealedSharedReader {
            sources: self
                .sources
                .into_iter()
                .map(|source| SealedSource {
                    counts: source.counts(),
                    requests: source.requests,
                })
                .collect(),
            partner,
            counts,
        })
    }
}

/// The number of distinct prefixes over several request lists.
fn distinct_requests<'a>(lists: impl Iterator<Item = &'a Requests>) -> u64 {
    let lists: Vec<_> = lists.collect();
    if let [only] = lists.as_slice() {
        return only.len() as u64;
    }
    lists
        .iter()
        .flat_map(|list| list.iter())
        .collect::<BTreeSet<_>>()
        .len() as u64
}

impl<P: PartnerDefinition> StoredReader<P::Index> for SharedReader<P> {
    fn keeps(&mut self, folded: &[u8]) -> bool {
        let Some(stream) = P::PARTNER_STREAM else {
            return false;
        };
        let Some(width) = self.request_width else {
            return false;
        };
        folded.last() == Some(&stream) && folded.get(..width).is_some_and(|prefix| self.has(prefix))
    }

    fn state(&self) -> PartnerState {
        P::STATE
    }

    fn push(
        &mut self,
        key: &IndexKey<P::Index>,
        payload: &IndexPayload<P::Index>,
        weight: ZWeight,
    ) -> Result<(), String> {
        let (row_key, row_value) = P::unfold_partner(key, payload)?;
        let weight = <P::Class as ReaderClass<P::Key, P::Val>>::weight_of_index_entry(weight)?;
        self.push_row(row_key, row_value, weight)
    }

    fn end_entry(&mut self) -> Result<(), String> {
        SharedReader::end_entry(self)
    }
}

/// One source's finished requests.
struct SealedSource {
    requests: Requests,
    counts: SourceCounts,
}

/// A [`SharedReader`] after its routing: the sources' requests and the finished partner batch.
/// Both are immutable, so the reader is `Sync`, and the threads that run a join's partner reads
/// share it without a lock.
pub struct SealedSharedReader<P: PartnerDefinition> {
    sources: Vec<SealedSource>,
    partner: Arc<ClassInner<P::Class, P::Key, P::Val>>,
    counts: ReaderCounts,
}

impl<P: PartnerDefinition> SealedSharedReader<P> {
    /// The partner batch, as the one-batch snapshot that a join reads.
    pub fn partner(&self) -> SpineSnapshot<ClassBatch<P::Class, P::Key, P::Val>> {
        snapshot_of::<ClassBatch<P::Class, P::Key, P::Val>>(&self.partner)
    }

    /// The requests of one source. Panics on an id of another reader.
    pub fn requests_of(&self, id: SourceId) -> &Requests {
        &self.sources[id.0].requests
    }

    /// Whether some source requested `prefix`.
    pub fn contains_request(&self, prefix: &[u8]) -> bool {
        self.sources
            .iter()
            .any(|source| source.requests.contains(prefix))
    }

    /// What the reader did in its transaction, the sources together.
    pub fn counts(&self) -> ReaderCounts {
        self.counts
    }

    /// What one source asked for. Panics on an id of another reader.
    pub fn source_counts(&self, id: SourceId) -> SourceCounts {
        self.sources[id.0].counts
    }
}

/// A sealed reader whose partner batch a join reads, and whose requests the contract check
/// ([`TransactionViews::partner`](crate::trace::merged_index::TransactionViews::partner)) tests
/// against: [`SealedReader`] and [`SealedSharedReader`].
pub trait SealedPartner {
    /// The partner batch's type, the reader's class batch ([`ReaderClass::Batch`]).
    type Batch: TypedBatchTrait<Time = ()>;

    /// The partner batch, as the one-batch snapshot that a join reads.
    fn partner_snapshot(&self) -> SpineSnapshot<Self::Batch>;

    /// Whether `prefix` is a request of the reader, or of any of its sources.
    fn is_requested(&self, prefix: &[u8]) -> bool;

    /// The number of distinct requests, for an error message.
    fn request_count(&self) -> usize;
}

impl<R: ReaderDefinition> SealedPartner for SealedReader<R> {
    type Batch = PartnerBatch<R>;

    fn partner_snapshot(&self) -> SpineSnapshot<PartnerBatch<R>> {
        self.partner()
    }

    fn is_requested(&self, prefix: &[u8]) -> bool {
        self.requests().contains(prefix)
    }

    fn request_count(&self) -> usize {
        self.requests().len()
    }
}

impl<P: PartnerDefinition> SealedPartner for SealedSharedReader<P> {
    type Batch = ClassBatch<P::Class, P::Key, P::Val>;

    fn partner_snapshot(&self) -> SpineSnapshot<ClassBatch<P::Class, P::Key, P::Val>> {
        self.partner()
    }

    fn is_requested(&self, prefix: &[u8]) -> bool {
        self.contains_request(prefix)
    }

    fn request_count(&self) -> usize {
        self.counts.requests as usize
    }
}
