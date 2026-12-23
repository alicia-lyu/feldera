//! Readers: the partner reads of a circuit's joins, as typed batches that the
//! routing of one scan session fills.
//!
//! A circuit keeps DBSP's own operators. Only the partner reads of its joins
//! are taken from the merged index. Each read is a [`Reader`]. It holds:
//!
//! * the *requests* of its *driving delta*, the delta input of the join that
//!   the reader serves. The delta itself is not the reader's: [`build_deltas`]
//!   builds it into a [`Delta`] that the caller owns and moves to the
//!   circuit, after the scan. A driving delta that is the output of another
//!   join ([`DrivingDelta::Join`]) is requests only;
//! * a *partner batch*, the rows of the other input that the driving delta
//!   asks for, which the join seeks. It holds only the requested slice of
//!   the index: the rows of the requested nodes, not of the whole touched
//!   groups.
//!
//! The *requests* of a reader are the prefixes of its driving delta's keys at
//! the reader's request node: a sorted list of folded-key prefixes of a fixed
//! length. The reader keeps an index entry only if the entry belongs to its
//! partner stream and its key starts with a request.
//!
//! # Static and dynamic parts
//!
//! What the circuit fixes lives in the reader's type, a [`ReaderDefinition`]:
//! the partner stream, the state of the partner it reads ([`PartnerState`]),
//! the depth of the request node, the driving delta ([`DrivingDelta`]), and
//! the two functions that unfold an index entry into the typed rows of the
//! partner batch and of the driving delta. Only the requests come from the
//! data.
//!
//! # A transaction
//!
//! 1. [`capture`] reads `Dlt` once. It lists the touched groups, notes each
//!    driven reader's request ([`DeltaReader`]), and decodes the payload of
//!    every entry whose stream some reader drives or reads in the after state.
//!    The decoded entries ([`DecodedEntry`]) leave in [`Captured`].
//! 2. A [`ScanSession`] visits the touched groups over `Old` and the decoded
//!    entries of `Dlt` together, in key order. For each position, the routing
//!    asks each reader from the folded key alone whether it keeps the entry
//!    ([`StoredReader::keeps`]). [`route`] reads and decodes `Old`'s payloads
//!    once for all readers that keep it, and gives each keeper the values of
//!    its state: a before reader `Old`'s, an after reader `Old`'s and `Dlt`'s.
//! 3. Each reader unfolds a kept entry once, straight into its partner
//!    builder.
//! 4. [`build_deltas`] consumes the decoded entries, one at a time, into the
//!    typed driving deltas ([`Delta`]), so one decoded form is held at a time
//!    and nothing is cloned.
//!
//! A [`RowBuilder`] takes the rows of one folded key (at most three) as an
//! entry, which it may reorder and consolidate, because the packed payload
//! bytes of the index do not order like the typed values. Across entries the
//! rows must already arrive in strictly ascending order, and the builder
//! errors otherwise: it never sorts more than one entry.
//!
//! Whether a read is a path or a range read follows from the reader's request
//! node: the join seeks its driving delta's keys in the partner batch.
//!
//! # Sharing
//!
//! A [`ReaderDefinition`] is a partner side plus one request source. Views whose reads agree on
//! the partner side can share one reader that holds several sources; see [`shared`].

use std::{marker::PhantomData, sync::Arc};

use crate::{
    DBData, DBWeight, ZWeight,
    algebra::HasZero,
    dynamic::{DowncastTrait, DynWeight, Erase},
    trace::{
        Batch as DynBatch, BatchReader as DynBatchReader, Builder, Cursor,
        SpineSnapshot as DynamicSnapshot,
    },
    typed_batch::{
        Batch as TypedBatchTrait, BatchReader, OrdIndexedZSet, OrdWSet, OrdZSet, SpineSnapshot,
        TypedBatch,
    },
};

use super::{
    KeyTrie, MergedIndexBatch, MergedIndexDefinition, ScanSession,
    run_merge::DecodedEntry,
    session::{Decoded, Undecoded, split_key},
};

/// The unfolded key type of the index a reader serves.
type IndexKey<R> = <<R as ReaderDefinition>::Index as MergedIndexDefinition>::Key;

/// The decoded payload type of the index a reader serves.
type IndexPayload<R> = <<R as ReaderDefinition>::Index as MergedIndexDefinition>::Payload;

/// The batch that a class gives to rows of key `K` and value `V`.
type ClassBatch<C, K, V> = <C as ReaderClass<K, V>>::Batch;

/// The dynamically typed batch behind [`ClassBatch`].
type ClassInner<C, K, V> = <ClassBatch<C, K, V> as BatchReader>::Inner;

/// The batch of partner rows that a definition's reader builds.
pub type PartnerBatch<R> = ClassBatch<
    <R as ReaderDefinition>::Class,
    <R as ReaderDefinition>::Key,
    <R as ReaderDefinition>::Val,
>;

/// The weight of a definition's partner rows, which its reader's `push_row` takes.
pub type PartnerWeight<R> = <<R as ReaderDefinition>::Class as ReaderClass<
    <R as ReaderDefinition>::Key,
    <R as ReaderDefinition>::Val,
>>::Weight;

/// How a reader's driving delta arises.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DrivingDelta {
    /// The `Dlt` rows of the index stream with this id, unfolded into a batch
    /// that the reader owns.
    Stream(u8),
    /// The output of a join of other readers' rows, which the index-specific
    /// hook evaluates during the scan and passes in through [`Reader::request`].
    /// The reader keeps only the requests that its keys make, and no batch.
    Join,
}

/// Which state of the partner a reader reads.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartnerState {
    /// The partner before the transaction: `Old`'s values.
    Before,
    /// The partner after the transaction: `Old`'s values and `Dlt`'s,
    /// unconsolidated (`prop:overlay`). The reader's builder consolidates
    /// within each entry.
    After,
}

/// The types that are specific to a kind of reader (decided 2026-12-18,
/// `docs/design/merged-index/reader-classes.md`): the DBSP batch that the reader builds, with its
/// own builder, and the weight that its rows carry. A [`ReaderDefinition`] names its class, and
/// the class is checked against the definition's row types: a class whose batch holds no value
/// ([`AggregateInput`]) accepts only a unit value.
///
/// The index's own records are `(key, payload, ZWeight)`. A class decides what an index entry's
/// weight becomes in the reader's batch, and how two weights of one row add.
pub trait ReaderClass<K: DBData, V: DBData>: 'static {
    /// The weight of a row of the batch.
    type Weight: DBWeight;

    /// The batch that the reader builds, a DBSP batch that the operator reads as it is.
    type Batch: TypedBatchTrait<Key = K, Val = V, R = Self::Weight, Time = ()>;

    /// DBSP's own builder of [`Self::Batch`]. The class implements the calls below on it, since
    /// only the class knows how its rows erase into the batch's dynamic types.
    type Builder: Builder<<Self::Batch as TypedBatchTrait>::InnerBatch>;

    /// An empty builder.
    fn new_builder() -> Self::Builder;

    /// Adds one value of the open key, with its weight. Values of a key arrive in ascending
    /// order, and each key's last value is followed by [`push_key`](Self::push_key).
    fn push_value(builder: &mut Self::Builder, value: &V, weight: &Self::Weight);

    /// Closes the key whose values were pushed.
    fn push_key(builder: &mut Self::Builder, key: &K);

    /// Completes the batch.
    fn done(builder: Self::Builder) -> Self::Batch;

    /// The weight that an index entry's `ZWeight` gives its row, for a reader that stores
    /// entries ([`ReaderDefinition::PARTNER_STREAM`]). A class whose rows only a hook builds
    /// refuses.
    fn weight_of_index_entry(weight: ZWeight) -> Result<Self::Weight, String>;

    /// The sum of the weights of one row, which the builder takes within an entry.
    fn sum(left: Self::Weight, right: Self::Weight) -> Result<Self::Weight, String>;
}

/// The partner of a join: an [`OrdIndexedZSet`] with the index's own `ZWeight`s. Every reader
/// that a join reads, and the output integral of an aggregate's upsert, is of this class.
pub struct JoinPartner;

impl<K: DBData, V: DBData> ReaderClass<K, V> for JoinPartner {
    type Weight = ZWeight;
    type Batch = OrdIndexedZSet<K, V>;
    type Builder = <<OrdIndexedZSet<K, V> as BatchReader>::Inner as DynBatch>::Builder;

    fn new_builder() -> Self::Builder {
        Builder::new_builder(&OrdIndexedZSet::<K, V>::factories())
    }

    fn push_value(builder: &mut Self::Builder, value: &V, weight: &ZWeight) {
        builder.push_val_diff(value.erase(), weight.erase());
    }

    fn push_key(builder: &mut Self::Builder, key: &K) {
        builder.push_key(key.erase());
    }

    fn done(builder: Self::Builder) -> OrdIndexedZSet<K, V> {
        TypedBatch::new(builder.done())
    }

    fn weight_of_index_entry(weight: ZWeight) -> Result<ZWeight, String> {
        Ok(weight)
    }

    fn sum(left: ZWeight, right: ZWeight) -> Result<ZWeight, String> {
        left.checked_add(right)
            .ok_or_else(|| "reader row weight overflow".into())
    }
}

/// The input integral of an aggregate: native's own batch for it, an [`OrdWSet`] whose key-only
/// records weigh each key by the aggregate's accumulator `W` (as `aggregate_linear`'s `weigh`
/// produces them, with `DynWeight` as the erased weight). The rows come from a hook, since the
/// state is a function of an entry's children.
pub struct AggregateInput<W>(PhantomData<fn() -> W>);

impl<K: DBData, W: DBWeight + Erase<DynWeight>> ReaderClass<K, ()> for AggregateInput<W> {
    type Weight = W;
    type Batch = OrdWSet<K, W, DynWeight>;
    type Builder = <<OrdWSet<K, W, DynWeight> as BatchReader>::Inner as DynBatch>::Builder;

    fn new_builder() -> Self::Builder {
        Builder::new_builder(&OrdWSet::<K, W, DynWeight>::factories())
    }

    fn push_value(builder: &mut Self::Builder, value: &(), weight: &W) {
        builder.push_val_diff(value.erase(), weight.erase());
    }

    fn push_key(builder: &mut Self::Builder, key: &K) {
        builder.push_key(key.erase());
    }

    fn done(builder: Self::Builder) -> OrdWSet<K, W, DynWeight> {
        TypedBatch::new(builder.done())
    }

    fn weight_of_index_entry(_weight: ZWeight) -> Result<W, String> {
        Err("a reader of an aggregate's input holds only the rows that its hook builds".into())
    }

    fn sum(mut left: W, right: W) -> Result<W, String> {
        left.add_assign_by_ref(&right);
        Ok(left)
    }
}

/// The input of an operator that reads a plain Z-set as its integral, such as `distinct` with a
/// supplied snapshot reader: an [`OrdZSet`] whose key-only rows carry the index's `ZWeight`. As
/// for [`AggregateInput`], a hook builds the rows.
pub struct ZSetInput;

impl<K: DBData> ReaderClass<K, ()> for ZSetInput {
    type Weight = ZWeight;
    type Batch = OrdZSet<K>;
    type Builder = <<OrdZSet<K> as BatchReader>::Inner as DynBatch>::Builder;

    fn new_builder() -> Self::Builder {
        Builder::new_builder(&OrdZSet::<K>::factories())
    }

    fn push_value(builder: &mut Self::Builder, value: &(), weight: &ZWeight) {
        builder.push_val_diff(value.erase(), weight.erase());
    }

    fn push_key(builder: &mut Self::Builder, key: &K) {
        builder.push_key(key.erase());
    }

    fn done(builder: Self::Builder) -> OrdZSet<K> {
        TypedBatch::new(builder.done())
    }

    fn weight_of_index_entry(_weight: ZWeight) -> Result<ZWeight, String> {
        Err("a reader of a Z-set integral holds only the rows that its hook builds".into())
    }

    fn sum(left: ZWeight, right: ZWeight) -> Result<ZWeight, String> {
        left.checked_add(right)
            .ok_or_else(|| "reader row weight overflow".into())
    }
}

/// The static plan of one reader; see the [module docs](self).
pub trait ReaderDefinition {
    /// The index that the reader reads.
    type Index: MergedIndexDefinition;

    /// The kind of reader, which fixes the partner batch and its weight ([`ReaderClass`]).
    type Class: ReaderClass<Self::Key, Self::Val>;

    /// The key and value of the partner batch's rows.
    type Key: DBData;
    type Val: DBData;

    /// The key and value of the driving delta's rows.
    type DeltaKey: DBData;
    type DeltaVal: DBData;

    /// The stream whose entries the partner batch keeps, or `None` if the
    /// index-specific hook builds the partner rows ([`Reader::push_row`]),
    /// as for a join of other streams' rows.
    const PARTNER_STREAM: Option<u8>;

    /// The state of the partner that the reader keeps. A reader with no stored
    /// partner ([`PARTNER_STREAM`](Self::PARTNER_STREAM) is `None`) says
    /// `Before` and ignores it.
    const STATE: PartnerState;

    /// How many leading fields of a key name the request node: the node at
    /// which the join matches its driving delta's keys. `1` is the root
    /// domain, the group.
    const REQUEST_DEPTH: usize;

    const DRIVING_DELTA: DrivingDelta;

    /// A stream whose path gives the width of a request prefix, for a reader that has neither a
    /// partner stream nor a driving stream (a hook-built partner whose requests the hook
    /// computes, such as Q4's `D⁻`). Any stream on the path to the request node will do; it is
    /// ignored when the reader has a partner or a driving stream.
    const REQUEST_PATH_STREAM: Option<u8> = None;

    /// Whether [`requests_row`](Self::requests_row) can say no. A reader that
    /// keeps every row leaves it `false`, so the capture unfolds no driving row
    /// for it.
    const FILTERS_REQUESTS: bool = false;

    /// Whether a row of the driving delta makes a request. The join that this
    /// reader serves sees the whole delta, but a predicate below that join
    /// (such as Q12's, which no row of the partner can satisfy once the driving
    /// line fails it) may drop a row before it probes the partner; a reader
    /// that mirrors that asks only for the rows that pass. The default keeps
    /// every row. An entry makes a request if any of its rows (`Dlt`'s `-old`
    /// and `+new` of one folded key) passes. Set
    /// [`FILTERS_REQUESTS`](Self::FILTERS_REQUESTS) when overriding.
    fn requests_row(_key: &Self::DeltaKey, _value: &Self::DeltaVal) -> bool {
        true
    }

    /// Unfolds a partner entry, its unfolded key and decoded payload, into a
    /// row of the partner batch. Only called for a stored partner.
    fn unfold(
        _key: &<Self::Index as MergedIndexDefinition>::Key,
        _payload: &<Self::Index as MergedIndexDefinition>::Payload,
    ) -> Result<(Self::Key, Self::Val), String> {
        Err("this reader has no stored partner rows".into())
    }

    /// Unfolds an entry of the driving stream into a row of the driving delta.
    /// Only called for a [`DrivingDelta::Stream`].
    fn unfold_delta(
        _key: &<Self::Index as MergedIndexDefinition>::Key,
        _payload: &<Self::Index as MergedIndexDefinition>::Payload,
    ) -> Result<(Self::DeltaKey, Self::DeltaVal), String> {
        Err("this reader's driving delta is not a stream of the index".into())
    }
}

/// The folded-key prefixes that a driving delta requests, sorted, with a
/// pointer that only moves forward.
///
/// The questions the routing asks arrive in folded-key order, so
/// [`Self::has`] and [`Self::has_below`] advance the pointer over the
/// requests below the question and never search. They give wrong answers to
/// a question that goes back. [`Self::contains`] searches and has no such
/// restriction.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Requests {
    prefixes: Vec<Vec<u8>>,
    next: usize,
}

impl Requests {
    /// Adds a request. Requests must arrive in ascending order; a repeat of
    /// the last one is ignored.
    pub fn push(&mut self, prefix: &[u8]) -> Result<(), String> {
        match self.prefixes.last().map(|last| prefix.cmp(last.as_slice())) {
            Some(std::cmp::Ordering::Equal) => {}
            Some(std::cmp::Ordering::Less) => {
                return Err(format!(
                    "request {prefix:?} goes back from {:?}",
                    self.prefixes.last()
                ));
            }
            _ => self.prefixes.push(prefix.to_vec()),
        }
        Ok(())
    }

    /// Whether `prefix` is a request. Moves forward.
    pub fn has(&mut self, prefix: &[u8]) -> bool {
        self.advance_to(prefix);
        self.prefixes
            .get(self.next)
            .is_some_and(|next| next == prefix)
    }

    /// Whether some request starts with `prefix`, such as a group prefix for
    /// requests at a deeper node. Moves forward.
    pub fn has_below(&mut self, prefix: &[u8]) -> bool {
        self.advance_to(prefix);
        self.prefixes
            .get(self.next)
            .is_some_and(|next| next.starts_with(prefix))
    }

    /// Whether `prefix` is a request, by search.
    pub fn contains(&self, prefix: &[u8]) -> bool {
        self.prefixes
            .binary_search_by(|request| request.as_slice().cmp(prefix))
            .is_ok()
    }

    /// The number of requests.
    pub fn len(&self) -> usize {
        self.prefixes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.prefixes.is_empty()
    }

    /// The requests, ascending.
    pub fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.prefixes.iter().map(Vec::as_slice)
    }

    fn advance_to(&mut self, prefix: &[u8]) {
        while self
            .prefixes
            .get(self.next)
            .is_some_and(|request| request.as_slice() < prefix)
        {
            self.next += 1;
        }
    }
}

/// The most rows one entry may hold: an `Old` row, and `Dlt`'s `-old` and `+new` of the same
/// folded key.
pub const MAX_ROWS_PER_ENTRY: usize = 3;

/// Builds an indexed Z-set straight into DBSP's builder, one *entry* at a time. An entry is the
/// rows that one folded key yields: its `Old` row, and `Dlt`'s `-old` and `+new` rows, so at most
/// [`MAX_ROWS_PER_ENTRY`]. Rows are [`push`](Self::push)ed into the open entry, and
/// [`end_entry`](Self::end_entry) closes it.
///
/// Within an entry the rows may arrive in any order. They are sorted by `(key, value)` and
/// consolidated (weights of equal rows summed, zero sums dropped), so an `Old` row that a `Dlt`
/// pair replaces consolidates to the new row. The reorder is needed because the packed payload
/// bytes of the index do not order like the typed values (little-endian integers, length-prefixed
/// strings): the `-old` and `+new` of one folded key arrive in byte order, which is not always
/// typed order.
///
/// Across entries the rows must already arrive in strictly ascending `(key, value)` order, which
/// the folded keys' order gives the readers; the builder errors otherwise, and never sorts
/// beyond one entry. It also errors if one entry holds more than [`MAX_ROWS_PER_ENTRY`] rows.
pub struct RowBuilder<C, K, V>
where
    K: DBData,
    V: DBData,
    C: ReaderClass<K, V>,
{
    builder: C::Builder,
    /// The open entry.
    entry: Vec<(K, V, C::Weight)>,
    /// The last row pushed to the builder, and whether its key still awaits its `push_key`.
    last: Option<(K, V)>,
    key_open: bool,
}

impl<C: ReaderClass<K, V>, K: DBData, V: DBData> Default for RowBuilder<C, K, V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: ReaderClass<K, V>, K: DBData, V: DBData> RowBuilder<C, K, V> {
    pub fn new() -> Self {
        Self {
            builder: C::new_builder(),
            entry: Vec::with_capacity(MAX_ROWS_PER_ENTRY),
            last: None,
            key_open: false,
        }
    }

    /// Adds one row to the open entry. Errors if the entry already holds
    /// [`MAX_ROWS_PER_ENTRY`] rows.
    pub fn push(&mut self, key: K, value: V, weight: C::Weight) -> Result<(), String> {
        if self.entry.len() == MAX_ROWS_PER_ENTRY {
            return Err(format!(
                "one folded key yields more than {MAX_ROWS_PER_ENTRY} rows: {key:?}, {value:?}"
            ));
        }
        self.entry.push((key, value, weight));
        Ok(())
    }

    /// Closes the open entry: sorts and consolidates its rows, and pushes them. Errors if a row
    /// does not come strictly after the last row of an earlier entry.
    pub fn end_entry(&mut self) -> Result<(), String> {
        let mut rows = std::mem::take(&mut self.entry);
        rows.sort_by(|left, right| (&left.0, &left.1).cmp(&(&right.0, &right.1)));
        let mut rows = rows.into_iter().peekable();
        while let Some((key, value, mut weight)) = rows.next() {
            while let Some((_, _, next_weight)) =
                rows.next_if(|(next_key, next_value, _)| *next_key == key && *next_value == value)
            {
                weight = C::sum(weight, next_weight)?;
            }
            if !weight.is_zero() {
                self.emit(key, value, weight)?;
            }
        }
        Ok(())
    }

    /// Completes the batch, closing the open entry.
    pub fn finish(mut self) -> Result<ClassBatch<C, K, V>, String> {
        self.end_entry()?;
        if let (true, Some((key, _))) = (self.key_open, self.last.as_ref()) {
            C::push_key(&mut self.builder, key);
        }
        Ok(C::done(self.builder))
    }

    /// Pushes one consolidated row, which must come strictly after the last.
    fn emit(&mut self, key: K, value: V, weight: C::Weight) -> Result<(), String> {
        if let Some((last_key, last_value)) = self.last.as_mut() {
            if (&key, &value) <= (&*last_key, &*last_value) {
                return Err(format!(
                    "rows must arrive in ascending order across entries: ({key:?}, {value:?}) \
                     comes after ({last_key:?}, {last_value:?})"
                ));
            }
            if *last_key != key {
                C::push_key(&mut self.builder, last_key);
                self.key_open = false;
            }
        }
        // The builder copies the row; the last row is kept to check the order of the next.
        C::push_value(&mut self.builder, &value, &weight);
        self.key_open = true;
        self.last = Some((key, value));
        Ok(())
    }
}

/// The capture-phase side of a reader, whatever its row types.
pub trait DeltaReader<D: MergedIndexDefinition> {
    /// The id of the stream whose `Dlt` entries drive this reader, if any.
    fn driving_stream(&self) -> Option<u8>;

    /// The id of the stream whose `Dlt` entries this reader's after state needs,
    /// if any: its partner stream when it reads [`PartnerState::After`].
    fn after_stream(&self) -> Option<u8>;

    /// Whether the reader filters its requests by the driving row
    /// ([`ReaderDefinition::requests_row`]), so [`note_request`](Self::note_request)
    /// needs the entry's rows.
    fn filters_requests(&self) -> bool {
        false
    }

    /// Notes the request of one `Dlt` entry of the driving stream. `folded` is
    /// the entry's folded key. `entry` is the entry's unfolded key and decoded
    /// values, given when some reader of the stream
    /// [filters its requests](Self::filters_requests).
    fn note_request(
        &mut self,
        folded: &[u8],
        entry: Option<(&D::Key, &[(D::Payload, ZWeight)])>,
    ) -> Result<(), String>;
}

/// The driving delta as [`build_deltas`] fills it, whatever its row types.
pub trait DeltaSink<D: MergedIndexDefinition> {
    /// The id of the stream whose `Dlt` entries make this delta, if any.
    fn driving_stream(&self) -> Option<u8>;

    /// Takes one decoded row of the driving stream: unfolds it into the delta.
    /// `key` is the entry's unfolded key.
    fn push(&mut self, key: &D::Key, payload: &D::Payload, weight: ZWeight) -> Result<(), String>;

    /// Ends the entry that the last `push` calls took: the rows of one folded key.
    fn end_entry(&mut self) -> Result<(), String>;

    /// Ends the build: seals the delta.
    fn seal(&mut self) -> Result<(), String>;
}

/// The routing side of a reader that stores entries of an index stream.
pub trait StoredReader<D: MergedIndexDefinition> {
    /// Whether the reader keeps the entry with this folded key, from the key
    /// alone. Moves forward: ask in folded-key order.
    fn keeps(&mut self, folded: &[u8]) -> bool;

    /// The state of the partner that the reader keeps: whether `Dlt`'s values
    /// join `Old`'s in an entry.
    fn state(&self) -> PartnerState;

    /// Unfolds one row of a kept entry into the partner batch's open entry.
    fn push(&mut self, key: &D::Key, payload: &D::Payload, weight: ZWeight) -> Result<(), String>;

    /// Ends the entry: the rows of the kept folded key have all been pushed.
    fn end_entry(&mut self) -> Result<(), String>;
}

/// What one reader did in a transaction: the same counters for every reader,
/// so the views that share a scan can be compared reader by reader.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub struct ReaderCounts {
    /// The requests the reader ended with: distinct request prefixes.
    pub requests: u64,
    /// The driving entries whose rows all failed
    /// [`ReaderDefinition::requests_row`], so they made no request.
    pub entries_filtered: u64,
    /// The entries the reader kept: folded keys whose rows it took.
    pub keys_kept: u64,
    /// The values the reader took from decoded payloads: `Old`'s and, for an
    /// after reader, `Dlt`'s. A decode shared by several readers counts once for
    /// each reader that took it; the session's own counts hold the decodes.
    pub values_taken: u64,
}

impl std::ops::AddAssign for ReaderCounts {
    fn add_assign(&mut self, other: Self) {
        self.requests += other.requests;
        self.entries_filtered += other.entries_filtered;
        self.keys_kept += other.keys_kept;
        self.values_taken += other.values_taken;
    }
}

/// A partner batch under construction, then sealed and shared with the join.
enum PartnerRows<C: ReaderClass<K, V>, K: DBData, V: DBData> {
    Building(Box<RowBuilder<C, K, V>>),
    Sealed(Arc<ClassInner<C, K, V>>),
}

/// A driving delta under construction, then sealed. A driving delta is always a join's input
/// indexed Z-set, whatever the class of the reader that its requests serve.
enum DeltaRows<K: DBData, V: DBData> {
    Building(Box<RowBuilder<JoinPartner, K, V>>),
    Sealed(Box<OrdIndexedZSet<K, V>>),
}

/// One partner read: the requests of its driving delta, and its partner batch.
pub struct Reader<R: ReaderDefinition> {
    /// Byte length of a request prefix: the first `REQUEST_DEPTH` fields of a
    /// key, each a tag and a value.
    request_width: usize,
    /// The same, measured on a key of the driving stream.
    delta_width: usize,

    requests: Requests,
    partner: PartnerRows<R::Class, R::Key, R::Val>,
    counts: ReaderCounts,
}

impl<R: ReaderDefinition> Reader<R> {
    /// An empty reader. Checks the definition against the index's trie: the
    /// streams exist, the request node is on their paths, and a stored
    /// partner and a driving stream share the fields down to the request node.
    pub fn new() -> Result<Self, String> {
        let trie = &<R::Index as MergedIndexDefinition>::TRIE;
        let partner_width = R::PARTNER_STREAM
            .map(|stream| trie.prefix_width(stream, R::REQUEST_DEPTH))
            .transpose()?;
        let delta_width =
            driving_request_width(trie, R::REQUEST_DEPTH, R::PARTNER_STREAM, R::DRIVING_DELTA)?;
        let path_width = R::REQUEST_PATH_STREAM
            .map(|stream| trie.prefix_width(stream, R::REQUEST_DEPTH))
            .transpose()?;
        let request_width = partner_width.or(delta_width).or(path_width).ok_or(
            "a reader needs a partner stream, a driving stream, or a request path stream to know its request width",
        )?;
        Ok(Self {
            request_width,
            delta_width: delta_width.unwrap_or(request_width),
            requests: Requests::default(),
            partner: PartnerRows::Building(Box::default()),
            counts: ReaderCounts::default(),
        })
    }

    /// The requests of the driving delta.
    pub fn requests(&self) -> &Requests {
        &self.requests
    }

    /// The requests, for the routing's forward questions
    /// ([`Requests::has`], [`Requests::has_below`]).
    pub fn requests_mut(&mut self) -> &mut Requests {
        &mut self.requests
    }

    /// Adds a request that the index-specific hook computed, for a
    /// [`DrivingDelta::Join`].
    pub fn request(&mut self, prefix: &[u8]) -> Result<(), String> {
        self.requests.push(prefix)
    }

    /// The length of a request prefix, in bytes.
    pub fn request_width(&self) -> usize {
        self.request_width
    }

    /// Adds a partner row that the index-specific hook built: for a reader with
    /// no stored partner stream, or an extra row for a stored one.
    pub fn push_row(
        &mut self,
        key: R::Key,
        value: R::Val,
        weight: PartnerWeight<R>,
    ) -> Result<(), String> {
        match &mut self.partner {
            PartnerRows::Building(builder) => {
                self.counts.values_taken += 1;
                builder.push(key, value, weight)
            }
            PartnerRows::Sealed(_) => Err("the partner batch is already sealed".into()),
        }
    }

    /// Ends the partner batch's open entry (see [`RowBuilder`]): the routing calls it after the
    /// rows that it built from one folded key.
    pub fn end_entry(&mut self) -> Result<(), String> {
        match &mut self.partner {
            PartnerRows::Building(builder) => {
                self.counts.keys_kept += 1;
                builder.end_entry()
            }
            PartnerRows::Sealed(_) => Err("the partner batch is already sealed".into()),
        }
    }

    /// What this reader did so far.
    pub fn counts(&self) -> ReaderCounts {
        ReaderCounts {
            requests: self.requests.len() as u64,
            ..self.counts
        }
    }

    /// Adds a row that the routing built in ascending order, as an entry of its own.
    pub fn push_ordered_row(
        &mut self,
        key: R::Key,
        value: R::Val,
        weight: PartnerWeight<R>,
    ) -> Result<(), String> {
        self.push_row(key, value, weight)?;
        self.end_entry()
    }

    /// Seals the partner batch, once the routing is done.
    pub fn seal_partner(&mut self) -> Result<(), String> {
        if let PartnerRows::Building(builder) = &mut self.partner {
            let builder = std::mem::take(builder);
            self.partner = PartnerRows::Sealed(Arc::new((*builder).finish()?.into_inner()));
        }
        Ok(())
    }

    /// The partner batch, as the one-batch snapshot that a join reads.
    pub fn partner(&self) -> Result<SpineSnapshot<PartnerBatch<R>>, String> {
        let PartnerRows::Sealed(batch) = &self.partner else {
            return Err("the partner batch is not sealed yet".into());
        };
        Ok(snapshot_of::<PartnerBatch<R>>(batch))
    }

    /// Ends the routing: seals the partner batch if it is still open, and
    /// keeps the requests with it as a [`SealedReader`], which no one can
    /// change and which threads can share. The row builder, which is not
    /// `Sync`, is gone.
    pub fn into_sealed(self) -> Result<SealedReader<R>, String> {
        let counts = self.counts();
        let partner = match self.partner {
            PartnerRows::Building(builder) => Arc::new((*builder).finish()?.into_inner()),
            PartnerRows::Sealed(batch) => batch,
        };
        Ok(SealedReader {
            requests: self.requests,
            partner,
            counts,
        })
    }
}

/// The byte length of a request prefix on the keys of a driving delta that is a stream, or `None`
/// for a [`DrivingDelta::Join`], whose width the partner side gives. Errors if the stream's path
/// above the request node (`depth` fields) differs from the partner stream's: a request is a prefix
/// of a folded key, so it names the same node in both only if the fields above it agree.
fn driving_request_width(
    trie: &KeyTrie,
    depth: usize,
    partner_stream: Option<u8>,
    driving: DrivingDelta,
) -> Result<Option<usize>, String> {
    let DrivingDelta::Stream(driving_stream) = driving else {
        return Ok(None);
    };
    let width = trie.prefix_width(driving_stream, depth)?;
    if let Some(partner_stream) = partner_stream {
        let fields = |stream| trie.stream_path(stream).map(|path| path[..depth].to_vec());
        if fields(partner_stream) != fields(driving_stream) {
            return Err(format!(
                "streams {partner_stream} and {driving_stream} differ above the request node"
            ));
        }
    }
    Ok(Some(width))
}

/// The one-batch snapshot of a sealed partner batch of type `B`.
fn snapshot_of<B: TypedBatchTrait<Time = ()>>(batch: &Arc<B::Inner>) -> SpineSnapshot<B> {
    let mut snapshot = TypedBatch::new(DynamicSnapshot::new(B::factories()));
    snapshot
        .inner_mut()
        .extend_with_batches([Arc::clone(batch)]);
    snapshot
}

/// A [`Reader`] after its routing: the requests of its driving delta and its
/// finished partner batch. Both are immutable, so the reader is `Sync`, and
/// the threads that run a join's partner reads share it without a lock.
pub struct SealedReader<R: ReaderDefinition> {
    requests: Requests,
    partner: Arc<<PartnerBatch<R> as BatchReader>::Inner>,
    counts: ReaderCounts,
}

impl<R: ReaderDefinition> SealedReader<R> {
    /// The requests of the driving delta, which a partner read checks the
    /// delta's keys against.
    pub fn requests(&self) -> &Requests {
        &self.requests
    }

    /// The partner batch, as the one-batch snapshot that a join reads.
    pub fn partner(&self) -> SpineSnapshot<PartnerBatch<R>> {
        snapshot_of::<PartnerBatch<R>>(&self.partner)
    }

    /// What the reader did in its transaction.
    pub fn counts(&self) -> ReaderCounts {
        self.counts
    }
}

/// The driving delta of reader `R`, built by [`build_deltas`] from `Dlt`'s entries of its
/// driving stream. The reader does not own it: whoever calls `build_deltas` owns it, and
/// moves it to the circuit's input handle ([`Delta::into_batch`]).
///
/// `S` is the reader's [`ReaderDefinition`], or, for a source of a [`shared::SharedReader`], its
/// [`shared::RequestSource`].
pub struct Delta<S: shared::RequestSource> {
    rows: DeltaRows<S::DeltaKey, S::DeltaVal>,
}

impl<S: shared::RequestSource> Delta<S> {
    /// An empty delta to build. `S` must be driven by a stream of the index; a
    /// [`DrivingDelta::Join`] has no batch.
    pub fn new() -> Result<Self, String> {
        match S::DRIVING_DELTA {
            DrivingDelta::Stream(_) => Ok(Self {
                rows: DeltaRows::Building(Box::default()),
            }),
            DrivingDelta::Join => {
                Err("a driving delta that is a join holds no batch, only requests".into())
            }
        }
    }

    /// Moves the batch out for the circuit's input handle. Nothing is cloned.
    pub fn into_batch(self) -> Result<OrdIndexedZSet<S::DeltaKey, S::DeltaVal>, String> {
        match self.rows {
            DeltaRows::Sealed(batch) => Ok(*batch),
            DeltaRows::Building(_) => Err("the driving delta is not sealed yet".into()),
        }
    }
}

impl<R: ReaderDefinition> DeltaReader<R::Index> for Reader<R> {
    fn driving_stream(&self) -> Option<u8> {
        match R::DRIVING_DELTA {
            DrivingDelta::Stream(stream) => Some(stream),
            DrivingDelta::Join => None,
        }
    }

    fn after_stream(&self) -> Option<u8> {
        match R::STATE {
            PartnerState::After => R::PARTNER_STREAM,
            PartnerState::Before => None,
        }
    }

    fn filters_requests(&self) -> bool {
        R::FILTERS_REQUESTS
    }

    fn note_request(
        &mut self,
        folded: &[u8],
        entry: Option<(&IndexKey<R>, &[(IndexPayload<R>, ZWeight)])>,
    ) -> Result<(), String> {
        let prefix = folded
            .get(..self.delta_width)
            .ok_or_else(|| format!("delta key {folded:?} is shorter than its request prefix"))?;
        if R::FILTERS_REQUESTS {
            let (key, values) =
                entry.ok_or("a reader that filters its requests needs the entry")?;
            let mut passes = false;
            for (payload, _) in values {
                let (delta_key, delta_value) = R::unfold_delta(key, payload)?;
                if R::requests_row(&delta_key, &delta_value) {
                    passes = true;
                    break;
                }
            }
            if !passes {
                self.counts.entries_filtered += 1;
                return Ok(());
            }
        }
        self.requests.push(prefix)
    }
}

impl<S: shared::RequestSource> DeltaSink<S::Index> for Delta<S> {
    fn driving_stream(&self) -> Option<u8> {
        match S::DRIVING_DELTA {
            DrivingDelta::Stream(stream) => Some(stream),
            DrivingDelta::Join => None,
        }
    }

    fn push(
        &mut self,
        key: &<S::Index as MergedIndexDefinition>::Key,
        payload: &<S::Index as MergedIndexDefinition>::Payload,
        weight: ZWeight,
    ) -> Result<(), String> {
        let (delta_key, delta_value) = S::unfold_delta(key, payload)?;
        match &mut self.rows {
            DeltaRows::Building(builder) => builder.push(delta_key, delta_value, weight),
            DeltaRows::Sealed(_) => Err("the driving delta is already sealed".into()),
        }
    }

    fn end_entry(&mut self) -> Result<(), String> {
        match &mut self.rows {
            DeltaRows::Building(builder) => builder.end_entry(),
            DeltaRows::Sealed(_) => Err("the driving delta is already sealed".into()),
        }
    }

    fn seal(&mut self) -> Result<(), String> {
        if let DeltaRows::Building(builder) = &mut self.rows {
            let builder = std::mem::take(builder);
            self.rows = DeltaRows::Sealed(Box::new((*builder).finish()?));
        }
        Ok(())
    }
}

impl<R: ReaderDefinition> StoredReader<R::Index> for Reader<R> {
    fn keeps(&mut self, folded: &[u8]) -> bool {
        let Some(stream) = R::PARTNER_STREAM else {
            return false;
        };
        folded.last() == Some(&stream)
            && folded
                .get(..self.request_width)
                .is_some_and(|prefix| self.requests.has(prefix))
    }

    fn state(&self) -> PartnerState {
        R::STATE
    }

    fn push(
        &mut self,
        key: &IndexKey<R>,
        payload: &IndexPayload<R>,
        weight: ZWeight,
    ) -> Result<(), String> {
        let (row_key, row_value) = R::unfold(key, payload)?;
        let weight = <R::Class as ReaderClass<R::Key, R::Val>>::weight_of_index_entry(weight)?;
        self.push_row(row_key, row_value, weight)
    }

    fn end_entry(&mut self) -> Result<(), String> {
        Reader::end_entry(self)
    }
}

/// What [`capture`] learned from `Dlt`.
pub struct Captured<P> {
    /// The touched groups: the group prefix of each `Dlt` key, ascending.
    pub touched: Vec<Vec<u8>>,
    /// The payloads of `Dlt` decoded: one per delta value of a stream that some
    /// reader drives or reads in the after state, however many readers take it.
    pub payload_decodes_dlt: u64,
    /// The decoded entries of those streams, ascending by folded key: the delta
    /// source of the scan, then the input of [`build_deltas`].
    pub decoded: Vec<DecodedEntry<P>>,
}

/// Phase A: reads `Dlt` once, in folded-key order. Lists the touched groups,
/// notes the requests of the readers that an entry drives, and decodes the
/// payloads of each entry whose stream some reader drives or reads in the
/// after state, once however many readers take it. Builds no delta: that is
/// [`build_deltas`], after the scan.
pub fn capture<D: MergedIndexDefinition>(
    dlt: &MergedIndexBatch,
    readers: &mut [&mut dyn DeltaReader<D>],
) -> Result<Captured<D::Payload>, String> {
    let group_width = 1 + D::TRIE.root_width();
    let mut captured = Captured {
        touched: Vec::new(),
        payload_decodes_dlt: 0,
        decoded: Vec::new(),
    };
    let mut cursor = dlt.cursor();
    while cursor.key_valid() {
        let folded = cursor.key().downcast_checked::<Vec<u8>>();
        let group = folded
            .get(..group_width)
            .ok_or_else(|| format!("delta key {folded:?} is shorter than a group prefix"))?;
        if captured.touched.last().map(Vec::as_slice) != Some(group) {
            captured.touched.push(group.to_vec());
        }
        let (_, stream) = split_key(folded)?;
        let drives = readers
            .iter()
            .any(|reader| reader.driving_stream() == Some(stream));
        let reads_after = readers
            .iter()
            .any(|reader| reader.after_stream() == Some(stream));
        if drives || reads_after {
            // The cursor moves through the values below, so the key is copied out.
            let folded = folded.clone();
            let mut values = Vec::new();
            while cursor.val_valid() {
                let weight = *cursor.weight().downcast_checked::<ZWeight>();
                let payload =
                    D::decode_payload(stream, cursor.val().downcast_checked::<Vec<u8>>())?;
                captured.payload_decodes_dlt += 1;
                values.push((payload, weight));
                cursor.step_val();
            }
            let filters = readers
                .iter()
                .any(|reader| reader.driving_stream() == Some(stream) && reader.filters_requests());
            let key = filters.then(|| D::unfold(&folded)).transpose()?;
            for reader in readers
                .iter_mut()
                .filter(|reader| reader.driving_stream() == Some(stream))
            {
                let entry = key.as_ref().map(|key| (key, values.as_slice()));
                reader.note_request(&folded, entry)?;
            }
            captured.decoded.push(DecodedEntry { folded, values });
        }
        cursor.step_key();
    }
    Ok(captured)
}

/// Phase C: builds the driving deltas from the decoded entries that [`capture`]
/// made, after the scan has finished with them. Consumes the entries one at a
/// time, so only one decoded form is alive at once (user decision of
/// 2026-11-12: decode `Dlt` once, clone nothing), unfolds each into every
/// delta its stream drives, and seals the deltas.
pub fn build_deltas<D: MergedIndexDefinition>(
    decoded: Vec<DecodedEntry<D::Payload>>,
    deltas: &mut [&mut dyn DeltaSink<D>],
) -> Result<(), String> {
    for entry in decoded {
        let (_, stream) = split_key(&entry.folded)?;
        if !deltas
            .iter()
            .any(|delta| delta.driving_stream() == Some(stream))
        {
            continue;
        }
        let key = D::unfold(&entry.folded)?;
        for (payload, weight) in &entry.values {
            for delta in deltas
                .iter_mut()
                .filter(|delta| delta.driving_stream() == Some(stream))
            {
                delta.push(&key, payload, *weight)?;
            }
        }
        // The rows of this folded key are one entry.
        for delta in deltas
            .iter_mut()
            .filter(|delta| delta.driving_stream() == Some(stream))
        {
            delta.end_entry()?;
        }
    }
    for delta in deltas {
        delta.seal()?;
    }
    Ok(())
}

/// One position of the scan, whose payloads of `Old` are read and decoded at
/// most once, however many parties ask for them. `Dlt`'s values at the position
/// were decoded by the capture and are only shown.
pub struct Position<'s, 'a, D: MergedIndexDefinition> {
    session: &'s mut ScanSession<'a, D>,
    old: OldRead<'a, D::Payload>,
}

/// How far a position's payloads of `Old` have been read.
enum OldRead<'a, P> {
    /// Not yet.
    Nothing,
    /// Read, for their weights, but not decoded.
    Undecoded(Undecoded),
    /// Read and decoded.
    Decoded(Decoded<'a, P>),
}

impl<'s, 'a, D: MergedIndexDefinition> Position<'s, 'a, D> {
    /// The session's current position.
    pub fn at(session: &'s mut ScanSession<'a, D>) -> Self {
        Self {
            session,
            old: OldRead::Nothing,
        }
    }

    /// The folded key at the position, while it lies in the group.
    pub fn key(&self) -> Option<&[u8]> {
        self.session.key()
    }

    /// Whether `Old` holds the position's key.
    pub fn in_old(&self) -> bool {
        self.session.in_old()
    }

    /// Whether `Dlt` holds the position's key.
    pub fn in_dlt(&self) -> bool {
        self.session.in_dlt()
    }

    /// `Dlt`'s decoded values at the position, shown without reading `Old`.
    pub fn dlt(&self) -> &'a [(D::Payload, ZWeight)] {
        self.session.dlt_values()
    }

    /// The position's decoded payloads: `Old`'s with their summed weights, and
    /// `Dlt`'s. The first call reads `Old`'s from the index (and counts the
    /// decodes); later calls return the same.
    pub fn decoded(&mut self) -> Result<&Decoded<'a, D::Payload>, String> {
        self.old = match std::mem::replace(&mut self.old, OldRead::Nothing) {
            OldRead::Nothing => OldRead::Decoded(self.session.take_and_decode()?),
            OldRead::Undecoded(undecoded) => OldRead::Decoded(self.session.decode(undecoded)?),
            decoded @ OldRead::Decoded(_) => decoded,
        };
        match &self.old {
            OldRead::Decoded(decoded) => Ok(decoded),
            _ => unreachable!("the payloads were decoded above"),
        }
    }

    /// The net weight of `Old` at the position (zero if `Old` lacks the key,
    /// or if its runs cancel there), read without decoding a payload. A
    /// later [`Self::decoded`] decodes them then, once, as it would have.
    pub fn old_weight(&mut self) -> Result<ZWeight, String> {
        if let OldRead::Nothing = self.old {
            self.old = OldRead::Undecoded(self.session.take_undecoded()?);
        }
        Ok(match &self.old {
            OldRead::Nothing => unreachable!("the payloads were read above"),
            OldRead::Undecoded(undecoded) => undecoded.weight(),
            OldRead::Decoded(decoded) => decoded.old.iter().map(|(_, weight)| weight).sum(),
        })
    }
}

/// Phase B for stored partners: offers the position to each reader, by its
/// folded key alone. A reader keeps the entry if its requests say so and, in
/// the before state, if `Old` holds the key. If some keep it, reads and decodes
/// `Old`'s payloads once, unfolds the key once, and gives each keeper the
/// values of its state: a before reader `Old`'s, an after reader `Old`'s and
/// `Dlt`'s.
pub fn route<D: MergedIndexDefinition>(
    position: &mut Position<'_, '_, D>,
    readers: &mut [&mut dyn StoredReader<D>],
) -> Result<(), String> {
    assert!(readers.len() <= 64, "at most 64 readers are routed at once");
    let in_old = position.in_old();
    let folded = position.key().ok_or("route outside a group's range")?;
    let mut keepers = 0_u64;
    for (index, reader) in readers.iter_mut().enumerate() {
        // Ask every reader, so that each one's forward pointer moves.
        if reader.keeps(folded) && (in_old || reader.state() == PartnerState::After) {
            keepers |= 1 << index;
        }
    }
    if keepers == 0 {
        return Ok(());
    }
    let key = D::unfold(folded)?;
    let decoded = position.decoded()?;
    for (index, reader) in readers.iter_mut().enumerate() {
        if keepers & (1 << index) != 0 {
            for (payload, weight) in &decoded.old {
                reader.push(&key, payload, *weight)?;
            }
            if reader.state() == PartnerState::After {
                for (payload, weight) in &decoded.dlt {
                    reader.push(&key, payload, *weight)?;
                }
            }
            reader.end_entry()?;
        }
    }
    Ok(())
}

pub mod shared;

#[cfg(test)]
mod tests;
