//! Blocks that a prefetch has asked for and that have not reached the cache.
//!
//! A cursor that misses the cache reads the block itself, synchronously. Until
//! now, nothing recorded a read in progress, so a second reader of the same
//! block read it again. A *pending slot* records one requested block under the
//! same key as the cache (`file id`, `offset`). Both read paths follow "cache,
//! then pending slot, then device":
//!
//! ```text
//!        Queued ──claim by a cursor──▶ Reading ──┐         (the cursor reads the block itself)
//!          │                                     ▼
//!          └─claim by the prefetch task──▶ Reading ──pread done──▶ Ready ──take──▶ Parsing ──▶ Done
//!                                                                    (raw block)               (in the cache,
//!                                                                                               slot removed)
//! ```
//!
//! * `Queued`: the prefetch asked for the block, and no thread has started its
//!   `pread`.
//! * `Reading`: a thread's `pread` is in progress. A cursor that needs the
//!   block waits for it, at most one device read, instead of issuing a second.
//! * `Ready`: the prefetch task has read the raw block. Whoever needs the block
//!   first takes the bytes, parses them on its own thread, and inserts them into
//!   the cache, so a block expansion is counted for the consumer and not for the
//!   input/output thread.
//! * `Parsing`: a consumer took the bytes and is parsing them. Others wait.
//! * `Done`: the slot is finished and removed from the map. The block is in the
//!   cache unless the read failed or the cache is not filling.
//!
//! Each block reaches the device at most once: a cursor miss on a `Queued` slot
//! claims it (the prefetch task later finds the slot claimed and skips the
//! block), and a miss on a `Reading` slot waits.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use feldera_storage::fbuf::FBuf;

use super::CacheKey;

/// The slots of the blocks that prefetches have asked for, by cache key.
#[derive(Debug, Default)]
pub struct PendingReads {
    slots: Mutex<HashMap<CacheKey, Arc<PendingSlot>>>,

    /// The number of slots in `slots`, so that a cursor miss with no prefetch
    /// anywhere takes no lock.
    len: AtomicUsize,
}

/// What a slot is doing.
#[derive(Debug)]
enum Phase {
    Queued,
    Reading,
    Ready(Arc<FBuf>),
    Parsing,
    Done,
}

#[derive(Debug)]
struct SlotState {
    phase: Phase,

    /// The number of threads waiting on `Reading` or `Parsing`.
    waiters: usize,

    /// The prefetch that asked for the block no longer wants it.
    abandoned: bool,
}

/// One requested block.
#[derive(Debug)]
pub struct PendingSlot {
    key: CacheKey,
    state: Mutex<SlotState>,
    changed: Condvar,
}

/// A thread's claim on a slot's work, which it must finish: a cursor's own
/// read, or the parse of a prefetched block. Dropping the guard finishes the
/// slot, so that an error never leaves waiters stuck.
#[derive(Debug)]
pub struct SlotWork {
    slot: Arc<PendingSlot>,
    reads: Arc<PendingReads>,
}

/// What a cursor miss finds in the pending map.
#[derive(Debug)]
pub enum MissOutcome {
    /// No prefetch asked for the block. Read it as usual.
    NoSlot,

    /// A prefetch asked for the block and no thread had started reading it.
    /// The cursor claimed the slot and reads the block itself; the prefetch
    /// task will skip it. Finish the work after the block is in the cache.
    Claimed(SlotWork),

    /// The prefetch task has read the block. Parse these bytes instead of
    /// reading, and finish the work after the block is in the cache. The
    /// duration is how long the cursor waited for the read, if it did.
    Ready(Arc<FBuf>, SlotWork, Option<Duration>),

    /// Another thread was reading or parsing the block; the cursor waited
    /// this long. The block is in the cache now, unless that thread failed.
    Waited(Duration),
}

impl PendingReads {
    /// Records a request for the block at `key`.
    ///
    /// Returns the new slot, which the caller owns and must hand to a task that
    /// reads the block, or `None` if a slot for the block exists already.
    pub fn request(&self, key: CacheKey) -> Option<Arc<PendingSlot>> {
        let mut slots = self.slots.lock().unwrap();
        if slots.contains_key(&key) {
            return None;
        }
        let slot = Arc::new(PendingSlot {
            key,
            state: Mutex::new(SlotState {
                phase: Phase::Queued,
                waiters: 0,
                abandoned: false,
            }),
            changed: Condvar::new(),
        });
        slots.insert(key, slot.clone());
        self.len.store(slots.len(), Ordering::Release);
        Some(slot)
    }

    /// The slot for `key`, if a prefetch has asked for the block and it is not
    /// done.
    pub fn lookup(&self, key: CacheKey) -> Option<Arc<PendingSlot>> {
        if self.len.load(Ordering::Acquire) == 0 {
            return None;
        }
        self.slots.lock().unwrap().get(&key).cloned()
    }

    /// The number of slots in flight.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.len.load(Ordering::Acquire)
    }

    /// Whether no block is pending.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn remove(&self, key: CacheKey) {
        let mut slots = self.slots.lock().unwrap();
        slots.remove(&key);
        self.len.store(slots.len(), Ordering::Release);
    }

    /// Resolves a cursor miss on `key`, after the cursor looked the cache up.
    pub fn resolve_miss(self: &Arc<Self>, key: CacheKey) -> MissOutcome {
        let Some(slot) = self.lookup(key) else {
            return MissOutcome::NoSlot;
        };
        let mut waited_from: Option<Instant> = None;
        let mut state = slot.state.lock().unwrap();
        loop {
            match std::mem::replace(&mut state.phase, Phase::Done) {
                Phase::Queued => {
                    state.phase = Phase::Reading;
                    return MissOutcome::Claimed(self.work(&slot));
                }
                Phase::Ready(raw) => {
                    state.phase = Phase::Parsing;
                    return MissOutcome::Ready(
                        raw,
                        self.work(&slot),
                        waited_from.map(|start| start.elapsed()),
                    );
                }
                Phase::Done => {
                    return match waited_from {
                        Some(start) => MissOutcome::Waited(start.elapsed()),
                        None => MissOutcome::NoSlot,
                    };
                }
                busy @ (Phase::Reading | Phase::Parsing) => {
                    state.phase = busy;
                    waited_from.get_or_insert_with(Instant::now);
                    state.waiters += 1;
                    state = slot.changed.wait(state).unwrap();
                    state.waiters -= 1;
                }
            }
        }
    }

    fn work(self: &Arc<Self>, slot: &Arc<PendingSlot>) -> SlotWork {
        SlotWork {
            slot: slot.clone(),
            reads: self.clone(),
        }
    }

    /// Takes the bytes of `slot` if the prefetch task has read them, so that
    /// the caller parses and inserts the block.
    pub fn take_ready(self: &Arc<Self>, slot: &Arc<PendingSlot>) -> Option<(Arc<FBuf>, SlotWork)> {
        let mut state = slot.state.lock().unwrap();
        match std::mem::replace(&mut state.phase, Phase::Done) {
            Phase::Ready(raw) => {
                state.phase = Phase::Parsing;
                Some((raw, self.work(slot)))
            }
            other => {
                state.phase = other;
                None
            }
        }
    }
}

impl PendingSlot {
    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.state.lock().unwrap()
    }

    /// Whether the slot is finished.
    pub fn is_done(&self) -> bool {
        matches!(self.lock().phase, Phase::Done)
    }

    /// The prefetch task's claim: `Queued` becomes `Reading`. Returns `false`
    /// if a cursor claimed the slot first, or the prefetch gave it up, in which
    /// case the task skips the read.
    pub fn claim_for_prefetch(&self) -> bool {
        let mut state = self.lock();
        if matches!(state.phase, Phase::Queued) {
            state.phase = Phase::Reading;
            true
        } else {
            false
        }
    }

    /// The prefetch task's result: the raw block, or `None` if the read failed.
    ///
    /// A failed read finishes the slot, so that waiters read the block
    /// themselves and see the error. A block that nobody wants any more is
    /// dropped, unless a thread is waiting for it.
    pub fn store(&self, reads: &PendingReads, raw: Option<Arc<FBuf>>) {
        let mut state = self.lock();
        match raw {
            Some(raw) if !state.abandoned || state.waiters > 0 => {
                state.phase = Phase::Ready(raw);
                drop(state);
                self.changed.notify_all();
            }
            _ => {
                state.phase = Phase::Done;
                drop(state);
                reads.remove(self.key);
                self.changed.notify_all();
            }
        }
    }

    /// The prefetch no longer wants the block. A slot that no thread has
    /// started reading, or whose bytes nobody took, is finished and removed; a
    /// read in progress finishes on its own and drops its result.
    pub fn abandon(&self, reads: &PendingReads) {
        let mut state = self.lock();
        state.abandoned = true;
        if matches!(state.phase, Phase::Queued | Phase::Ready(_)) && state.waiters == 0 {
            state.phase = Phase::Done;
            drop(state);
            reads.remove(self.key);
            self.changed.notify_all();
        }
    }
}

impl SlotWork {
    /// Finishes the slot: the block is in the cache (or never will be), and
    /// waiters can look again.
    pub fn finish(self) {
        drop(self);
    }
}

impl Drop for SlotWork {
    fn drop(&mut self) {
        let mut state = self.slot.lock();
        state.phase = Phase::Done;
        drop(state);
        self.reads.remove(self.slot.key);
        self.slot.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::thread;

    use super::*;
    use crate::storage::backend::FileId;

    fn key(offset: u64) -> CacheKey {
        CacheKey::new(FileId::new(), offset)
    }

    fn raw() -> Arc<FBuf> {
        Arc::new(FBuf::with_capacity(512))
    }

    #[test]
    fn a_miss_with_nothing_pending_finds_no_slot() {
        let reads = Arc::new(PendingReads::default());
        assert!(matches!(reads.resolve_miss(key(0)), MissOutcome::NoSlot));
    }

    #[test]
    fn a_second_request_for_a_block_returns_no_new_slot() {
        let reads = PendingReads::default();
        let k = key(0);
        assert!(reads.request(k).is_some());
        assert!(reads.request(k).is_none());
        assert_eq!(reads.len(), 1);
    }

    /// A cursor miss on a queued slot claims it, and the prefetch task then
    /// skips the read.
    #[test]
    fn a_cursor_claims_a_queued_slot_and_the_prefetch_skips_it() {
        let reads = Arc::new(PendingReads::default());
        let k = key(0);
        let slot = reads.request(k).unwrap();
        let MissOutcome::Claimed(work) = reads.resolve_miss(k) else {
            panic!("expected a claim");
        };
        assert!(!slot.claim_for_prefetch());
        work.finish();
        assert!(slot.is_done());
        assert!(reads.is_empty());
    }

    /// A cursor miss on a slot that is being read waits for it, then finds the
    /// slot finished.
    #[test]
    fn a_cursor_waits_for_a_read_in_progress() {
        let reads = Arc::new(PendingReads::default());
        let k = key(0);
        let slot = reads.request(k).unwrap();
        assert!(slot.claim_for_prefetch());

        let waiter = {
            let reads = reads.clone();
            thread::spawn(move || reads.resolve_miss(k))
        };
        // Wait until the cursor thread is parked on the slot.
        while slot.lock().waiters == 0 {
            thread::yield_now();
        }
        slot.store(&reads, Some(raw()));
        // The waiter now takes the bytes and finishes the work, as a consumer would.
        match waiter.join().unwrap() {
            MissOutcome::Ready(_, work, _) => work.finish(),
            other => panic!("expected the prefetched bytes, got {other:?}"),
        }
        assert!(reads.is_empty());
    }

    #[test]
    fn a_failed_read_finishes_the_slot_so_the_waiter_reads_itself() {
        let reads = Arc::new(PendingReads::default());
        let k = key(0);
        let slot = reads.request(k).unwrap();
        assert!(slot.claim_for_prefetch());
        let waiter = {
            let reads = reads.clone();
            thread::spawn(move || reads.resolve_miss(k))
        };
        while slot.lock().waiters == 0 {
            thread::yield_now();
        }
        slot.store(&reads, None);
        assert!(matches!(
            waiter.join().unwrap(),
            MissOutcome::Waited(_) | MissOutcome::NoSlot
        ));
        assert!(reads.is_empty());
    }

    #[test]
    fn abandoning_a_queued_slot_removes_it_and_the_task_skips_it() {
        let reads = Arc::new(PendingReads::default());
        let slot = reads.request(key(0)).unwrap();
        slot.abandon(&reads);
        assert!(reads.is_empty());
        assert!(!slot.claim_for_prefetch());
    }

    #[test]
    fn a_result_nobody_wants_is_dropped() {
        let reads = Arc::new(PendingReads::default());
        let slot = reads.request(key(0)).unwrap();
        assert!(slot.claim_for_prefetch());
        slot.abandon(&reads);
        // A read in progress is not interrupted.
        assert_eq!(reads.len(), 1);
        slot.store(&reads, Some(raw()));
        assert!(reads.is_empty());
    }
}
