//! Read-ahead for file cursors.
//!
//! A cursor that visits a known, sorted set of keys, such as a join that seeks
//! its delta's keys or an index scan that visits its touched groups, can say so
//! up front. A [`Readahead`] then walks the file's block tree for the
//! cursor, ahead of it, and asks the device for the blocks that the cursor will
//! need, so that the cursor finds them in the buffer cache instead of waiting
//! for the device one block at a time.
//!
//! The read-ahead belongs to the cursor and runs entirely in storage. The cursor
//! calls [`Advance::advance`] with its own row each time it moves; nothing else
//! does. Each call drops the work behind the cursor, takes the blocks that have
//! landed, and asks for the next blocks until `window` of them are outstanding
//! in each column: that is the bound that keeps a prefetch from thrashing the
//! cache. Prior art: RocksDB's iterator read-ahead with `async_io`, and Linux's
//! file read-ahead window.
//!
//! * **Targets.** [`ReadaheadTargets`] is a sorted list of disjoint key
//!   intervals: `[k, k]` for an exact key, `[g, successor(g))` for a prefix.
//! * **The walk.** Like [`FetchIndexedZSet`](super::FetchIndexedZSet)'s, it
//!   descends every child of an index block whose bounds meet a target. A
//!   column-0 data block yields, for each target that meets its keys, the rows
//!   of column 1 that those keys own (a 2-column file only). No row is built.
//! * **Slots.** A requested block has a pending slot in the buffer cache
//!   (`pending.rs`) until a thread takes its bytes: a cursor that misses the
//!   block claims a block nobody has started to read, takes one that is read, or
//!   waits for one that is being read, so each block reaches the device once.
//!   The bytes are parsed, and the block is inserted into the cache, by the
//!   thread that takes them, so block expansions are counted for the consumer.
//!
//! A prefetch is advisory. A read that fails, or a block that does not parse, is
//! dropped here, and the cursor that needs the block reads it again and returns
//! the error itself.

use std::{cmp::Ordering, collections::VecDeque, ops::Range, sync::Arc};

use feldera_storage::tokio::TOKIO;
use tracing::warn;

use crate::{
    dynamic::{DataTrait, Factory},
    storage::{
        attribution::{CacheFill, ReadCharge, current_cache_fill},
        backend::{FileId, FileReader},
        buffer_cache::BufferCache,
    },
    trace::cursor::run_reads::count_prefetch_block,
};

use crate::dynamic::rkyv::DeserializeDyn;

use super::{
    DataBlock, Error, Factories, ImmutableFileRef, IndexBlock, Reader, TreeBlock, TreeNode,
    decompress,
};
use crate::storage::buffer_cache::{CacheKey, PendingSlot};

/// The end of a [`KeyInterval`].
#[derive(Debug)]
pub enum IntervalEnd<K: ?Sized> {
    /// The interval is the one key `start`.
    Exact,
    /// Every key from `start` up to and including this one.
    Inclusive(Box<K>),
    /// Every key from `start` up to, and not including, this one.
    Exclusive(Box<K>),
    /// Every key from `start` on.
    Unbounded,
}

/// The keys a cursor will visit that lie in one interval.
#[derive(Debug)]
pub struct KeyInterval<K: ?Sized> {
    /// The least key of the interval.
    pub start: Box<K>,
    /// How far the interval goes.
    pub end: IntervalEnd<K>,
}

impl<K: DataTrait + ?Sized> KeyInterval<K> {
    /// The interval of the one key `key`.
    pub fn exact(key: Box<K>) -> Self {
        Self {
            start: key,
            end: IntervalEnd::Exact,
        }
    }

    /// The interval of the keys that start with a prefix: from `start` up to
    /// `successor`, the least key above all of them, or to the end of the file
    /// if there is none.
    pub fn prefix(start: Box<K>, successor: Option<Box<K>>) -> Self {
        Self {
            start,
            end: successor.map_or(IntervalEnd::Unbounded, IntervalEnd::Exclusive),
        }
    }

    /// Whether this interval is a prefix interval, which a prefix filter can
    /// rule out, as opposed to an exact key, which a membership filter can.
    pub fn is_prefix(&self) -> bool {
        matches!(self.end, IntervalEnd::Exclusive(_) | IntervalEnd::Unbounded)
    }
}

/// A cursor's targets: sorted, disjoint key intervals.
#[derive(Debug)]
pub struct ReadaheadTargets<K: ?Sized> {
    intervals: Vec<KeyInterval<K>>,
}

impl<K: DataTrait + ?Sized> ReadaheadTargets<K> {
    /// Targets from `intervals`, which must be sorted by `start` and disjoint.
    pub fn new(intervals: Vec<KeyInterval<K>>) -> Self {
        debug_assert!(
            intervals.windows(2).all(|pair| match &pair[0].end {
                IntervalEnd::Exact => pair[0].start < pair[1].start,
                IntervalEnd::Inclusive(end) => end < &pair[1].start,
                IntervalEnd::Exclusive(end) => end <= &pair[1].start,
                IntervalEnd::Unbounded => false,
            }),
            "read-ahead targets must be sorted and disjoint"
        );
        Self { intervals }
    }

    /// The intervals, in key order.
    pub fn intervals(&self) -> &[KeyInterval<K>] {
        &self.intervals
    }

    /// The number of intervals.
    pub fn len(&self) -> usize {
        self.intervals.len()
    }

    /// Whether there are no intervals.
    pub fn is_empty(&self) -> bool {
        self.intervals.is_empty()
    }
}

/// The targets that one run's filters let through, by position in the shared
/// [`ReadaheadTargets`], so that a run drops targets without copying keys.
struct Selected<K: ?Sized> {
    targets: Arc<ReadaheadTargets<K>>,
    pass: Option<Vec<u32>>,
}

impl<K: DataTrait + ?Sized> Selected<K> {
    fn len(&self) -> usize {
        self.pass
            .as_ref()
            .map_or(self.targets.len(), |pass| pass.len())
    }

    fn get(&self, index: usize) -> &KeyInterval<K> {
        match &self.pass {
            Some(pass) => &self.targets.intervals[pass[index] as usize],
            None => &self.targets.intervals[index],
        }
    }
}

/// What a cursor calls when it moves.
pub(crate) trait Advance: Send {
    /// The cursor is now at `row` of column 0, or just after the last row.
    fn advance(&mut self, row: u64);

    /// The blocks asked for and not yet taken, in column 0 and in column 1.
    #[cfg(test)]
    fn outstanding(&mut self) -> [usize; 2];
}

/// One of a read-ahead's columns, which the walk of column 0 hands row ranges to.
trait NextColumn: Send {
    /// A column-0 data block asked for `rows` of this column on behalf of the
    /// column-0 rows below `until_row`.
    fn request(&mut self, rows: Range<u64>, until_row: u64);

    /// Advances this column's walk; `row` is the cursor's row in column 0.
    fn advance(&mut self, io: &mut Io<'_>, row: u64) -> Result<(), Error>;

    /// Gives up the work in progress.
    fn cancel(&mut self, io: &mut Io<'_>);
}

/// The result of looking for a block that the walk wants.
enum Polled<K: DataTrait + ?Sized, A: DataTrait + ?Sized> {
    /// The block is in the cache, or its prefetched bytes were taken and parsed.
    Block(TreeBlock<K, A>),
    /// A prefetch has the block (this one's or another's) and has not finished.
    Outstanding,
    /// Nobody has asked for the block.
    Absent,
}

/// What asking for a block did.
enum Issued {
    /// A request is on its way, and counts toward the window.
    Requested,
    /// Another prefetch had asked for the block already.
    ByAnother,
    /// `window` blocks of this column are outstanding already.
    WindowFull,
}

/// A slot that this read-ahead asked for and has not seen finished.
struct Requested {
    slot: Arc<PendingSlot>,
    column: usize,
    offset: u64,
}

/// What every column of one read-ahead shares: the file, the cache, and the
/// slots it has asked for.
struct Io<'a> {
    file: &'a ImmutableFileRef,
    cache: Arc<BufferCache>,
    file_id: FileId,
    window: usize,
    requested: Vec<Requested>,
}

impl<'a> Io<'a> {
    fn new(file: &'a ImmutableFileRef, window: usize) -> Self {
        Self {
            file,
            cache: file.cache(),
            file_id: file.file_handle.file_id(),
            window,
            requested: Vec::new(),
        }
    }

    /// The blocks of `column` that this read-ahead asked for and that no thread
    /// has finished with.
    fn outstanding(&mut self, column: usize) -> usize {
        self.requested.retain(|requested| !requested.slot.is_done());
        self.requested
            .iter()
            .filter(|requested| requested.column == column)
            .count()
    }

    /// Looks for the block of `node`: in the cache, or, if a prefetch read it,
    /// by taking and parsing its bytes.
    fn poll<K, A>(&self, node: &TreeNode) -> Result<Polled<K, A>, Error>
    where
        K: DataTrait + ?Sized,
        A: DataTrait + ?Sized,
    {
        #[allow(clippy::borrow_deref_ref)]
        if let Some(block) = TreeBlock::from_cache(node, &self.cache, &*self.file.file_handle)? {
            return Ok(Polled::Block(block));
        }
        let key = CacheKey::new(self.file_id, node.location.offset);
        let pending = self.cache.pending();
        let Some(slot) = pending.lookup(key) else {
            return Ok(Polled::Absent);
        };
        let Some((raw, work)) = pending.take_ready(&slot) else {
            return Ok(Polled::Outstanding);
        };
        let block = TreeBlock::from_raw_with_cache(
            decompress(self.file.compression, node.location, raw)?,
            node,
            &self.cache,
            self.file_id,
            self.file.version,
        )?;
        work.finish();
        Ok(Polled::Block(block))
    }

    /// Asks the device for the block of `node` in `column`, unless `window`
    /// blocks of the column are outstanding.
    ///
    /// One blocking task reads the block. It claims the slot just before its
    /// `pread`, and skips the read if a cursor claimed the slot first. The read
    /// is charged to the owner that is current when the block is asked for.
    fn issue(&mut self, node: &TreeNode, column: usize) -> Issued {
        if self.outstanding(column) >= self.window {
            return Issued::WindowFull;
        }
        let pending = self.cache.pending().clone();
        let Some(slot) = pending.request(CacheKey::new(self.file_id, node.location.offset)) else {
            return Issued::ByAnother;
        };
        let task = PrefetchTask {
            slot: slot.clone(),
            pending,
            file: self.file.file_handle.clone(),
            location: node.location,
            charge: ReadCharge::current(),
            stored: false,
        };
        TOKIO.spawn_blocking(move || task.run());
        count_prefetch_block();
        self.requested.push(Requested {
            slot,
            column,
            offset: node.location.offset,
        });
        Issued::Requested
    }

    /// The walk no longer wants the block at `offset`.
    fn cancel(&mut self, offset: u64) {
        let pending = self.cache.pending();
        self.requested.retain(|requested| {
            if requested.offset == offset {
                requested.slot.abandon(pending);
                false
            } else {
                true
            }
        });
    }

    fn cancel_all(&mut self) {
        let pending = self.cache.pending();
        for requested in self.requested.drain(..) {
            requested.slot.abandon(pending);
        }
    }
}

/// The task that reads one block for a slot.
struct PrefetchTask {
    slot: Arc<PendingSlot>,
    pending: Arc<crate::storage::buffer_cache::PendingReads>,
    file: Arc<dyn FileReader>,
    location: crate::storage::backend::BlockLocation,
    charge: ReadCharge,
    /// Whether the result reached the slot, so that a panic in the read cannot
    /// leave a waiter stuck.
    stored: bool,
}

impl PrefetchTask {
    fn run(mut self) {
        if !self.slot.claim_for_prefetch() {
            // A cursor claimed the block, and reads it itself.
            self.stored = true;
            return;
        }
        let charge = self.charge;
        let raw = self
            .file
            .read_block_charged(self.location, &|bytes| charge.record(bytes))
            .ok();
        self.stored = true;
        self.slot.store(&self.pending, raw);
    }
}

impl Drop for PrefetchTask {
    fn drop(&mut self) {
        if !self.stored {
            self.slot.store(&self.pending, None);
        }
    }
}

/// A read-ahead over one run's file.
pub(crate) struct Readahead<'a, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    io: Io<'a>,
    walk: Walk0<'a, K, A>,
    next: Option<Box<dyn NextColumn + 'a>>,
    /// An error ended the read-ahead; the cursor reads on its own.
    disabled: bool,
}

impl<K, A> Readahead<'_, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    fn run(&mut self, row: u64) -> Result<(), Error> {
        self.walk
            .advance(&mut self.io, row, self.next.as_deref_mut())?;
        if let Some(next) = self.next.as_deref_mut() {
            next.advance(&mut self.io, row)?;
        }
        Ok(())
    }
}

impl<K, A> Advance for Readahead<'_, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    fn advance(&mut self, row: u64) {
        if self.disabled {
            return;
        }
        if let Err(error) = self.run(row) {
            // The cursor reads the same block and reports the same error.
            warn!("read-ahead stopped: {error}");
            self.disabled = true;
            self.walk.cancel(&mut self.io);
            if let Some(next) = self.next.as_deref_mut() {
                next.cancel(&mut self.io);
            }
            self.io.cancel_all();
        }
    }

    #[cfg(test)]
    fn outstanding(&mut self) -> [usize; 2] {
        self.outstanding_blocks()
    }
}

impl<K, A> Readahead<'_, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    #[cfg(test)]
    fn outstanding_blocks(&mut self) -> [usize; 2] {
        [self.io.outstanding(0), self.io.outstanding(1)]
    }
}

impl<K, A> Drop for Readahead<'_, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    fn drop(&mut self) {
        self.io.cancel_all();
    }
}

/// A node of column 0 to visit, with the targets that meet it.
struct Entry0 {
    node: TreeNode,
    targets: Range<usize>,
}

/// The walk of column 0, which the cursor's keys are in.
///
/// Entries are in file order. `waiting` holds the entries whose block a prefetch
/// is reading; `todo` is a stack of the entries not looked at yet, the next one
/// on top.
struct Walk0<'a, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    selected: Selected<K>,
    factories: Factories<K, A>,
    /// Whether column 0's data blocks lead to rows of a column 1.
    has_next_column: bool,
    waiting: VecDeque<Entry0>,
    todo: VecDeque<Entry0>,
    _reader: std::marker::PhantomData<&'a ()>,
}

impl<K, A> Walk0<'_, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    /// Whether the cursor, at `row`, is past everything under `entry`.
    fn is_behind(entry: &Entry0, row: u64) -> bool {
        entry.node.rows.end <= row
    }

    fn advance(
        &mut self,
        io: &mut Io<'_>,
        row: u64,
        mut next: Option<&mut (dyn NextColumn + '_)>,
    ) -> Result<(), Error> {
        // Entries that were waiting come first: they are the earliest in the file.
        let mut room = true;
        for entry in std::mem::take(&mut self.waiting) {
            if room {
                room = self.visit(entry, io, row, &mut next)?;
            } else {
                self.waiting.push_back(entry);
            }
        }
        while room && let Some(entry) = self.todo.pop_front() {
            room = self.visit(entry, io, row, &mut next)?;
        }
        Ok(())
    }

    /// Looks at one entry. Returns `false` if the window is full, so that the
    /// walk stops asking for more.
    fn visit(
        &mut self,
        entry: Entry0,
        io: &mut Io<'_>,
        row: u64,
        next: &mut Option<&mut (dyn NextColumn + '_)>,
    ) -> Result<bool, Error> {
        if Self::is_behind(&entry, row) {
            io.cancel(entry.node.location.offset);
            return Ok(true);
        }
        match io.poll::<K, A>(&entry.node)? {
            Polled::Block(block) => {
                self.expand(entry, block, next)?;
                Ok(true)
            }
            Polled::Outstanding => {
                self.waiting.push_back(entry);
                Ok(true)
            }
            Polled::Absent => match io.issue(&entry.node, 0) {
                Issued::Requested | Issued::ByAnother => {
                    self.waiting.push_back(entry);
                    Ok(true)
                }
                Issued::WindowFull => {
                    self.todo.push_front(entry);
                    Ok(false)
                }
            },
        }
    }

    /// Replaces an entry whose block is at hand with the entries below it, or,
    /// for a data block, with the rows of column 1 that it asks for.
    fn expand(
        &mut self,
        entry: Entry0,
        block: TreeBlock<K, A>,
        next: &mut Option<&mut (dyn NextColumn + '_)>,
    ) -> Result<(), Error> {
        match block {
            TreeBlock::Index(index) => {
                let children = self.children(&index, &entry.targets)?;
                // The first child goes in front.
                for child in children.into_iter().rev() {
                    self.todo.push_front(child);
                }
            }
            TreeBlock::Data(data) => {
                if let Some(next) = next.as_deref_mut()
                    && self.has_next_column
                {
                    self.request_rows(&data, &entry.targets, next)?;
                }
            }
        }
        Ok(())
    }

    /// The children of `index` that meet some target of `targets`, each with
    /// the targets that meet it.
    fn children(
        &self,
        index: &IndexBlock<K>,
        targets: &Range<usize>,
    ) -> Result<Vec<Entry0>, Error> {
        let key_factory: &dyn Factory<K> = self.factories.key_factory;
        let n_children = index.n_children();
        // SAFETY (for every `archived_bound` below): the bounds of an index
        // block are archived keys of the file's key type, and `2 * child + 1`
        // is below twice the number of children.
        let min = |child: usize| unsafe { index.archived_bound(key_factory, 2 * child) };
        let max = |child: usize| unsafe { index.archived_bound(key_factory, 2 * child + 1) };

        // The first child that can hold the first target.
        let first_start = &*self.selected.get(targets.start).start;
        let (mut low, mut high) = (0, n_children);
        while low < high {
            let mid = low.midpoint(high);
            if max(mid).cmp_target(first_start) == Ordering::Less {
                low = mid + 1;
            } else {
                high = mid;
            }
        }

        let mut children = Vec::new();
        let mut target = targets.start;
        let mut child = low;
        while child < n_children && target < targets.end {
            // Targets that end before this child begins.
            while target < targets.end
                && interval_ends_before(
                    &self.selected.get(target).end,
                    &self.selected.get(target).start,
                    min(child),
                )
            {
                target += 1;
            }
            if target >= targets.end {
                break;
            }
            // Targets that begin by this child's last key. The last of them may
            // run on into the next child.
            let mut end = target;
            while end < targets.end
                && max(child).cmp_target(&self.selected.get(end).start) != Ordering::Less
            {
                end += 1;
            }
            if end > target {
                children.push(Entry0 {
                    node: index.get_child(child)?,
                    targets: target..end,
                });
            }
            child += 1;
        }
        Ok(children)
    }

    /// Asks `next` for the rows of column 1 that the keys of `data` in
    /// `targets` own.
    fn request_rows(
        &self,
        data: &DataBlock<K, A>,
        targets: &Range<usize>,
        next: &mut (dyn NextColumn + '_),
    ) -> Result<(), Error> {
        if data.row_groups.is_none() {
            return Ok(());
        }
        for target in targets.clone() {
            let interval = self.selected.get(target);
            let first = self.partition(data, &interval.start, |order| order == Ordering::Less);
            let last = match &interval.end {
                IntervalEnd::Exact => {
                    self.partition(data, &interval.start, |order| order != Ordering::Greater)
                }
                IntervalEnd::Inclusive(end) => {
                    self.partition(data, end, |order| order != Ordering::Greater)
                }
                IntervalEnd::Exclusive(end) => {
                    self.partition(data, end, |order| order == Ordering::Less)
                }
                IntervalEnd::Unbounded => data.n_values(),
            };
            if first < last {
                let rows = data.row_group(first)?.start..data.row_group(last - 1)?.end;
                next.request(rows, data.rows().start + last as u64);
            }
        }
        Ok(())
    }

    /// The number of keys of `data` for which `before` holds of the key's
    /// order against `target`, where `before` holds for a prefix of the keys.
    fn partition(
        &self,
        data: &DataBlock<K, A>,
        target: &K,
        before: impl Fn(Ordering) -> bool,
    ) -> usize {
        let (mut low, mut high) = (0, data.n_values());
        while low < high {
            let mid = low.midpoint(high);
            // SAFETY: `mid` is below the block's number of values, and the
            // block holds archived `(K, A)` items.
            let order = unsafe {
                data.archived_item(&self.factories, mid)
                    .fst()
                    .cmp_target(target)
            };
            if before(order) {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        low
    }

    fn cancel(&mut self, io: &mut Io<'_>) {
        for entry in self.waiting.drain(..).chain(self.todo.drain(..)) {
            io.cancel(entry.node.location.offset);
        }
    }
}

/// Whether an interval that starts at `start` and ends at `end` lies wholly
/// below `bound`, a block's smallest key.
fn interval_ends_before<K>(end: &IntervalEnd<K>, start: &K, bound: &K::Archived) -> bool
where
    K: DataTrait + ?Sized,
{
    match end {
        IntervalEnd::Exact => bound.cmp_target(start) == Ordering::Greater,
        IntervalEnd::Inclusive(end) => bound.cmp_target(end) == Ordering::Greater,
        IntervalEnd::Exclusive(end) => bound.cmp_target(end) != Ordering::Less,
        IntervalEnd::Unbounded => false,
    }
}

/// A node of column 1 to visit, with the rows of it that are wanted.
struct Entry1 {
    node: TreeNode,
    rows: Range<u64>,
    /// The entry is of no use once the cursor is at or beyond this row of column 0.
    until_row: u64,
    /// The entry is still the file's root, so that a request for the rows that
    /// follow can join it.
    is_root: bool,
}

/// The walk of column 1, which holds the values of the keys of column 0.
struct Walk1<'a, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    root: Option<TreeNode>,
    waiting: VecDeque<Entry1>,
    todo: VecDeque<Entry1>,
    _marker: std::marker::PhantomData<(&'a (), fn(&K, &A))>,
}

impl<K, A> Walk1<'_, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    fn visit(&mut self, entry: Entry1, io: &mut Io<'_>, row: u64) -> Result<bool, Error> {
        if entry.until_row <= row {
            io.cancel(entry.node.location.offset);
            return Ok(true);
        }
        match io.poll::<K, A>(&entry.node)? {
            Polled::Block(TreeBlock::Index(index)) => {
                // The children that hold wanted rows, first on top.
                let mut children = Vec::new();
                // The request may begin before this node's rows: a sibling
                // of this node holds the first of them.
                let first_row = entry.rows.start.max(entry.node.rows.start);
                if first_row >= entry.node.rows.end {
                    return Ok(true);
                }
                let mut child = index.find_row(first_row)?;
                while child < index.n_children() {
                    let rows = index.get_rows(child);
                    if rows.start >= entry.rows.end {
                        break;
                    }
                    children.push(Entry1 {
                        node: index.get_child(child)?,
                        rows: entry.rows.clone(),
                        until_row: entry.until_row,
                        is_root: false,
                    });
                    child += 1;
                }
                for child in children.into_iter().rev() {
                    self.todo.push_front(child);
                }
                Ok(true)
            }
            // A data block needs nothing more than to be in the cache.
            Polled::Block(TreeBlock::Data(_)) => Ok(true),
            Polled::Outstanding => {
                self.waiting.push_back(entry);
                Ok(true)
            }
            Polled::Absent => match io.issue(&entry.node, 1) {
                Issued::Requested | Issued::ByAnother => {
                    self.waiting.push_back(entry);
                    Ok(true)
                }
                Issued::WindowFull => {
                    self.todo.push_front(entry);
                    Ok(false)
                }
            },
        }
    }
}

impl<K, A> NextColumn for Walk1<'_, K, A>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    fn request(&mut self, rows: Range<u64>, until_row: u64) {
        let Some(root) = &self.root else { return };
        // Requests come in file order. One that continues the last root entry
        // extends it, so that a run of adjacent keys is one walk from the root.
        if let Some(last) = self.todo.back_mut()
            && last.is_root
            && rows.start <= last.rows.end
        {
            last.rows.end = last.rows.end.max(rows.end);
            last.until_row = last.until_row.max(until_row);
            return;
        }
        self.todo.push_back(Entry1 {
            node: root.clone(),
            rows,
            until_row,
            is_root: true,
        });
    }

    fn advance(&mut self, io: &mut Io<'_>, row: u64) -> Result<(), Error> {
        let mut room = true;
        for entry in std::mem::take(&mut self.waiting) {
            if room {
                room = self.visit(entry, io, row)?;
            } else {
                self.waiting.push_back(entry);
            }
        }
        while room && let Some(entry) = self.todo.pop_front() {
            room = self.visit(entry, io, row)?;
        }
        Ok(())
    }

    fn cancel(&mut self, io: &mut Io<'_>) {
        for entry in self.waiting.drain(..).chain(self.todo.drain(..)) {
            io.cancel(entry.node.location.offset);
        }
    }
}

impl<T> Reader<T>
where
    T: super::ColumnSpec,
{
    /// The file's roots and the shared parts of a read-ahead, or `None` if
    /// there is nothing to read ahead: no window, no target, no root, or a thread
    /// that must not fill the cache.
    fn readahead_io<K: DataTrait + ?Sized>(
        &self,
        selected: &Selected<K>,
        window: usize,
    ) -> Option<Io<'_>> {
        if window == 0
            || selected.len() == 0
            || self.columns[0].root.is_none()
            || current_cache_fill() == CacheFill::NoFill
        {
            return None;
        }
        Some(Io::new(&self.file, window))
    }
}

fn selected<K: DataTrait + ?Sized>(
    targets: &Arc<ReadaheadTargets<K>>,
    pass: Option<Vec<u32>>,
) -> Selected<K> {
    Selected {
        targets: targets.clone(),
        pass,
    }
}

impl<K, A> Reader<(&'static K, &'static A, ())>
where
    K: DataTrait + ?Sized,
    A: DataTrait + ?Sized,
{
    /// A read-ahead over this one-column file for `targets`, of which only the
    /// positions in `pass` (all if `None`) are wanted.
    pub(crate) fn readahead(
        &self,
        targets: &Arc<ReadaheadTargets<K>>,
        pass: Option<Vec<u32>>,
        window: usize,
    ) -> Option<Box<dyn Advance + '_>> {
        let selected = selected(targets, pass);
        let io = self.readahead_io(&selected, window)?;
        let root = self.columns[0].root.clone()?;
        let n_targets = selected.len();
        let mut walk = Walk0 {
            selected,
            factories: self.columns[0].factories.factories::<K, A>(),
            has_next_column: false,
            waiting: VecDeque::new(),
            todo: VecDeque::new(),
            _reader: std::marker::PhantomData,
        };
        walk.todo.push_back(Entry0 {
            node: root,
            targets: 0..n_targets,
        });
        Some(Box::new(Readahead {
            io,
            walk,
            next: None,
            disabled: false,
        }))
    }
}

impl<K0, A0, K1, A1> Reader<(&'static K0, &'static A0, (&'static K1, &'static A1, ()))>
where
    K0: DataTrait + ?Sized,
    A0: DataTrait + ?Sized,
    K1: DataTrait + ?Sized,
    A1: DataTrait + ?Sized,
{
    /// A read-ahead over this two-column file for `targets`, which also asks
    /// for the column-1 blocks of the rows that the targets' keys own.
    pub(crate) fn readahead_two_columns(
        &self,
        targets: &Arc<ReadaheadTargets<K0>>,
        pass: Option<Vec<u32>>,
        window: usize,
    ) -> Option<Box<dyn Advance + '_>> {
        let selected = selected(targets, pass);
        let io = self.readahead_io(&selected, window)?;
        let root = self.columns[0].root.clone()?;
        let n_targets = selected.len();
        let mut walk = Walk0 {
            selected,
            factories: self.columns[0].factories.factories::<K0, A0>(),
            has_next_column: true,
            waiting: VecDeque::new(),
            todo: VecDeque::new(),
            _reader: std::marker::PhantomData,
        };
        walk.todo.push_back(Entry0 {
            node: root,
            targets: 0..n_targets,
        });
        let next: Box<dyn NextColumn + '_> = Box::new(Walk1::<K1, A1> {
            root: self.columns[1].root.clone(),
            waiting: VecDeque::new(),
            todo: VecDeque::new(),
            _marker: std::marker::PhantomData,
        });
        Some(Box::new(Readahead {
            io,
            walk,
            next: Some(next),
            disabled: false,
        }))
    }
}
