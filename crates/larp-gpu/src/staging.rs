//! Upload memory for bytes the CPU sends to buffers in the card's memory.
//! A user cuts a piece of `n` bytes, writes the bytes into it, and queues a
//! copy out of it; the submission that takes the copy marks the piece taken
//! by its number. Pieces append to unused bytes of [`ARENA`]-byte arenas.
//! An arena rewinds only once nothing waits in it and the highest submission
//! that took a piece of it has finished. A piece of more than
//! [`ARENA_PIECE_MOST`] bytes is an upload buffer of its own, which the
//! caller retires once its copy is on a queue.
//!
//! Each user keeps its own [`Staging`] behind its own lock (the buffer
//! objects' uploads, `crate::shadow`; the fed heap, `crate::heapfeed`): the
//! arenas are written only under it.
//!
//! The lock protects the arenas; the host's call that makes upload memory is
//! made with no lock held, since the submitting thread waits for the users'
//! locks. So [`Staging::cut`] never makes memory: where no arena has room
//! and none is free, or the piece is a buffer of its own, it says what is
//! wanted ([`Want`]). The user lets its lock go, has it made
//! ([`Want::make`]), takes the lock again and cuts the piece from what was
//! made ([`Staging::cut_with`]). If another thread supplied an arena
//! meanwhile, the extra one is a spare until reused or trimmed.
//!
//! What the users keep for it: a piece's bytes are read and its copy queued
//! in one section of the user's lock, the cut included, so that a later
//! copy holds later bytes whichever threads make them.
//!
//! With LARP_STAGING_REGIONS=1, the eight heap producers can also lease
//! disjoint regions of a shared upload buffer. The ordinary Staging below
//! remains their fallback and the only path for the other owners.

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::host;

mod regions;
pub(crate) mod shard;

/// Bytes of an upload arena.
const ARENA: u64 = 16 << 20;
/// An upload of more than this gets a buffer of its own.
const ARENA_PIECE_MOST: u64 = 4 << 20;
/// Maximum number of idle spare arenas retained per [`Staging`] after each sweep (#1403).
const MAX_IDLE_ARENAS: usize = 4;
const IDLE_MS: u64 = 5_000;

#[cfg(feature = "replay")]
static EARLY_REWINDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "replay")]
pub(crate) fn take_early_rewinds() -> u64 {
    EARLY_REWINDS.swap(0, std::sync::atomic::Ordering::Relaxed)
}

/// Upload memory cut for one upload: the CPU writes the piece, and the
/// copy of the submission that takes it reads it.
pub(crate) struct Piece {
    pub(crate) buffer: ID3D12Resource,
    /// Where the piece begins in `buffer`.
    pub(crate) offset: u64,
    /// Where the CPU writes it (`buffer`'s mapping at `offset`).
    pub(crate) data: *mut u8,
    /// The arena it was cut from; none for a buffer of its own.
    pub(crate) arena: Option<usize>,
}

/// One arena of upload memory.
struct Arena<B = ID3D12Resource> {
    buffer: B,
    data: *mut u8,
    /// Bytes cut since it was last (re)started.
    used: u64,
    usage: Usage,
}

impl<B> Arena<B> {
    fn append(&mut self, piece: u64) -> u64 {
        let at = self.used;
        debug_assert!(at + piece <= ARENA);
        self.used += piece;
        self.usage.waiting += 1;
        self.usage.idle_since = None;
        at
    }
}

#[derive(Default)]
struct Usage {
    /// Pieces cut and not yet taken by a submission.
    waiting: u32,
    /// Latest submission with a graphics or otherwise unclassified reader.
    sent_in: u64,
    /// Latest submission using staging only as a copy queue source. A
    /// mixed arena must satisfy both debts, even when the latest is a copy.
    copy_in: u64,
    idle_since: Option<u64>,
}

impl Usage {
    fn ready(&self, finished: u64, copied: u64) -> bool {
        self.waiting == 0 && self.sent_in <= finished && self.copy_in <= finished.max(copied)
    }

    fn reusable(&self, finished: u64) -> bool {
        self.ready(finished, crate::host::copied())
    }

    fn expired(&mut self, finished: u64, now: u64) -> bool {
        self.reusable(finished) && now.saturating_sub(*self.idle_since.get_or_insert(now)) >= IDLE_MS
    }
}

/// A user's arenas.
pub(crate) struct Staging<B = ID3D12Resource> {
    // Keep indices stable while queued pieces still refer to them.
    arenas: Vec<Option<Arena<B>>>,
    /// The arena pieces are cut from now.
    current: Option<usize>,
    /// The name its arenas are given on the host.
    name: &'static str,
    /// Told of every upload buffer made: whether an arena, and its bytes.
    made: fn(bool, u64),
}

// SAFETY: the arenas' mappings are written only by the holder of the
// `Staging` (each user keeps it behind its own lock); D3D12 objects are
// free-threaded.
unsafe impl<B: Send> Send for Staging<B> {}

impl<B> Staging<B> {
    /// Adapted from @frizzynero's Whiskey v0.1.1. When the current arena
    /// fills, prefer the tightest unused tail over restarting a free arena.
    /// A waiting or in-flight prefix is never rewound, even for an exact fit.
    fn next_arena(&mut self, piece: u64, finished: u64, tails: bool) -> Option<usize> {
        // Remember the first reusable arena during the tail search.
        // A miss should not scan the whole table twice under the upload lock.
        let mut free = None;
        let mut best = None;
        for (i, slot) in self.arenas.iter().enumerate() {
            let Some(a) = slot else { continue };
            if a.usage.reusable(finished) {
                free.get_or_insert(i);
                if !tails {
                    break;
                }
            } else if tails && a.used + piece <= ARENA && best.is_none_or(|(_, used)| a.used >= used) {
                best = Some((i, a.used));
            }
        }
        if let Some((i, _)) = best {
            return Some(i);
        }
        let i = free?;
        let arena = self.arenas[i].as_mut().unwrap();
        #[cfg(feature = "replay")]
        if arena.usage.copy_in > finished {
            EARLY_REWINDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        arena.used = 0;
        Some(i)
    }

    fn has_room(&self, piece: u64) -> bool {
        self.current.is_some_and(|i| self.arenas[i].as_ref().unwrap().used + piece <= ARENA)
    }

    /// Largest aligned ordinary cut that cannot change arenas. Measured
    /// under the same lock as the following cut, without reserving anything.
    pub(crate) fn packed_room(&self) -> u64 {
        self.current
            .and_then(|i| self.arenas[i].as_ref())
            .map_or(0, |a| (ARENA - a.used).min(ARENA_PIECE_MOST))
    }

    /// Select backing for the aligned cut. Keep the original length for
    /// a dedicated allocation if an arena cannot be made.
    fn prepare_cut(&mut self, len: u64) -> Result<u64, Want> {
        let (name, made) = (self.name, self.made);
        let want = |own| Want { len, own, name, made };
        if len > ARENA_PIECE_MOST {
            return Err(want(true));
        }
        let piece = len.max(1).next_multiple_of(16);
        if !self.has_room(piece) {
            static TAILS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let tails = *TAILS
                .get_or_init(|| std::env::var_os("LARP_UPLOAD_TAILS").is_some_and(|v| v == "1"));
            let Some(i) = self.next_arena(piece, crate::host::finished(), tails) else {
                return Err(want(false));
            };
            self.current = Some(i);
        }
        Ok(piece)
    }

    /// Submission `number` takes one piece of `arena`. Only the highest
    /// submission's completion, with no waiting pieces, permits a rewind.
    pub(crate) fn taken(&mut self, arena: Option<usize>, number: u64) {
        self.taken_many(arena, number, 1);
    }

    /// All cuts in a coalesced copy belong to the same arena and fence.
    pub(crate) fn taken_many(&mut self, arena: Option<usize>, number: u64, pieces: u32) {
        self.handoff(arena, number, pieces, false);
    }

    /// Only the two fed-heap drains and non-readback owned sends may use
    /// this path. Scatter and direct modes disable the entire fast frontier.
    pub(crate) fn taken_copy(&mut self, arena: Option<usize>, number: u64, pieces: u32) {
        self.handoff(arena, number, pieces, true);
    }

    fn handoff(&mut self, arena: Option<usize>, number: u64, pieces: u32, copy: bool) {
        if let Some(i) = arena {
            let usage = &mut self.arenas[i].as_mut().unwrap().usage;
            if pieces == 0 || pieces > usage.waiting {
                // Quarantine inconsistent ownership, including in release.
                usage.sent_in = u64::MAX;
                debug_assert!(false, "invalid upload piece handoff");
                return;
            }
            usage.waiting -= pieces;
            let debt = if copy { &mut usage.copy_in } else { &mut usage.sent_in };
            *debt = (*debt).max(number);
        }
    }

    /// Shards can stop receiving large writes after loading. Don't pin a
    /// 16 MiB current arena per dormant shard forever. Start the usual idle
    /// timer only after every cut is submitted and its fence is complete.
    /// An intervening append clears the timer. The next trim takes ownership
    /// of the expired slot so the caller releases it outside the shard lock.
    pub(crate) fn expire_shard_current(&mut self, finished: u64, now: u64) {
        if let Some(i) = self.current
            && self.arenas[i].as_mut().unwrap().usage.expired(finished, now)
        {
            self.current = None;
        }
    }

    /// Takes spare arenas beyond [`MAX_IDLE_ARENAS`] or unused for [`IDLE_MS`].
    /// Keeps the current arena ready for the next cut. The caller drops the
    /// returned buffers outside its lock.
    pub(crate) fn trim(&mut self, finished: u64, now: u64) -> Vec<B> {
        self.trim_with_limit(finished, now, MAX_IDLE_ARENAS)
    }

    /// Apply a lower spare limit only after a full sweep of inactivity.
    /// A cut clears `idle_since`, so arenas in regular rotation can survive
    /// a quiet frame. The usual hard cap and five-second expiry still apply.
    pub(crate) fn trim_with_limit(&mut self, finished: u64, now: u64, limit: usize) -> Vec<B> {
        let mut idle = 0usize;
        let mut released = Vec::new();
        for (i, slot) in self.arenas.iter_mut().enumerate() {
            if Some(i) == self.current {
                continue;
            }
            let Some(arena) = slot.as_mut() else {
                continue;
            };
            if arena.usage.reusable(finished) {
                let was_idle = arena.usage.idle_since.is_some();
                if arena.usage.expired(finished, now) || idle >= MAX_IDLE_ARENAS || (was_idle && idle >= limit) {
                    released.push(slot.take().unwrap().buffer);
                } else {
                    idle += 1;
                }
            }
        }
        while self.arenas.last().is_some_and(Option::is_none) {
            self.arenas.pop();
        }
        if self.arenas.is_empty() && self.arenas.capacity() > MAX_IDLE_ARENAS {
            self.arenas.shrink_to_fit();
        }
        released
    }
}

impl Staging {
    /// No arenas yet. `name`: what its arenas are called on the host;
    /// `made`: told of each upload buffer made (whether an arena, bytes).
    pub(crate) const fn new(name: &'static str, made: fn(bool, u64)) -> Staging {
        Staging { arenas: Vec::new(), current: None, name, made }
    }

    /// Upload memory for `len` bytes: from an arena, or a buffer of its own
    /// over [`ARENA_PIECE_MOST`]. Makes nothing: where that takes upload
    /// memory not yet made, what is wanted, which the caller makes with its
    /// lock let go and cuts from with [`Staging::cut_with`].
    pub(crate) fn cut(&mut self, len: u64) -> Result<Piece, Want> {
        let piece = self.prepare_cut(len)?;
        Ok(self.cut_current(piece))
    }

    /// Upload memory for `len` bytes from `made` (a [`Want`]'s, made with
    /// no lock held): a buffer of its own is the piece; an arena is added
    /// to the arenas, becomes the current one if that has no room for the
    /// piece, and the piece is cut from the current one. `Err(made)`, with
    /// nothing changed, where `made` cannot hold the piece (an arena for a
    /// piece over [`ARENA_PIECE_MOST`], a buffer of its own shorter than
    /// `len`): never for the `len` of the [`Want`] it was made for. The
    /// caller drops it with its lock let go.
    pub(crate) fn cut_with(&mut self, len: u64, made: Made) -> Result<Piece, Made> {
        if made.own {
            if made.len < len {
                return Err(made);
            }
            return Ok(Piece { buffer: made.buffer, offset: 0, data: made.data, arena: None });
        }
        if len > ARENA_PIECE_MOST {
            return Err(made);
        }
        let arena = Some(Arena { buffer: made.buffer, data: made.data, used: 0, usage: Usage::default() });
        let i = self.arenas.iter().position(Option::is_none).unwrap_or(self.arenas.len());
        if i == self.arenas.len() {
            self.arenas.push(arena);
        } else {
            self.arenas[i] = arena;
        }
        let piece = len.max(1).next_multiple_of(16);
        if !self.has_room(piece) {
            self.current = Some(i);
        }
        Ok(self.cut_current(piece))
    }

    /// [`Staging::cut_with`] of `made` where there is some and it holds the
    /// piece, else [`Staging::cut`]. What of `made` is not used stays in it,
    /// for the caller to drop with its lock let go.
    pub(crate) fn cut_from(&mut self, len: u64, made: &mut Option<Made>) -> Result<Piece, Want> {
        match made.take().map(|m| self.cut_with(len, m)) {
            Some(Ok(piece)) => Ok(piece),
            Some(Err(m)) => {
                *made = Some(m);
                self.cut(len)
            }
            None => self.cut(len),
        }
    }

    /// A piece of `piece` bytes (on 16) from the current arena, which has
    /// room for it.
    fn cut_current(&mut self, piece: u64) -> Piece {
        let i = self.current.expect("an arena with room is current");
        let a = self.arenas[i].as_mut().unwrap();
        let at = a.append(piece);
        // SAFETY: inside the arena's mapping (`ARENA` bytes).
        Piece { buffer: a.buffer.clone(), offset: at, data: unsafe { a.data.add(at as usize) }, arena: Some(i) }
    }
}

/// Upload memory a [`Staging::cut`] wants made: an arena, or a buffer of
/// its own of `len` bytes.
pub(crate) struct Want {
    len: u64,
    own: bool,
    name: &'static str,
    made: fn(bool, u64),
}

impl Want {
    fn bytes(&self) -> u64 {
        if self.own { self.len } else { ARENA }
    }

    /// A close must capture the bytes now, before the caller reuses them.
    /// If a whole arena failed, try just this piece, still outside the lock.
    pub(crate) fn make_for_close(self) -> Option<Made> {
        self.make_for_close_with(|want| {
            #[cfg(all(test, windows))]
            if !want.own && crate::shadow::first_upload_tests::refuse_close_arena() {
                return None;
            }
            want.make()
        })
    }

    fn make_for_close_with<T>(self, mut make: impl FnMut(Self) -> Option<T>) -> Option<T> {
        if self.own {
            return make(self);
        }
        let dedicated = Self { own: true, ..self };
        make(self).or_else(|| make(dedicated))
    }

    /// Makes it on the host, with no lock of the user's held (the host's
    /// call may wait). `None` if the host made no upload buffer.
    pub(crate) fn make(self) -> Option<Made> {
        let host = host()?;
        let bytes = self.bytes();
        let (buffer, data) = host.upload_buffer(crate::hostmem::Pool::Upload, bytes)?;
        if !self.own {
            let name = self.name;
            crate::host::name(&buffer, || name.into());
        }
        (self.made)(!self.own, bytes);
        Some(Made { buffer, data, own: self.own, len: bytes })
    }
}

/// Upload memory made for a [`Want`], for [`Staging::cut_with`].
pub(crate) struct Made {
    buffer: ID3D12Resource,
    data: *mut u8,
    own: bool,
    len: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arena(id: usize, left: u64, waiting: u32, sent_in: u64) -> Option<Arena<usize>> {
        Some(Arena {
            buffer: id,
            data: std::ptr::null_mut(),
            used: ARENA - left,
            usage: Usage { waiting, sent_in, copy_in: 0, idle_since: None },
        })
    }

    #[test]
    fn mixed_owners_require_all_consumers_and_every_unsubmitted_piece() {
        for order in [false, true] {
            let mut s = Staging {
                arenas: vec![arena(0, 0, 5, 0)],
                current: None,
                name: "mixed",
                made: |_, _| {},
            };
            if order {
                s.taken(Some(0), 12);
                s.taken_copy(Some(0), 24, 3);
            } else {
                s.taken_copy(Some(0), 24, 3);
                s.taken(Some(0), 12);
            }
            assert!(!s.arenas[0].as_ref().unwrap().usage.ready(99,99));
            s.taken_copy(Some(0), 17, 1);
            let usage = &s.arenas[0].as_ref().unwrap().usage;
            for finished in 0..=26 {
                for copied in 0..=26 {
                    assert_eq!(usage.ready(finished, copied),
                        finished >= 12 && (finished >= 24 || copied >= 24));
                }
            }
        }
    }

    #[test]
    fn packed_room_never_moves_or_rewinds_an_arena() {
        let mut staging = Staging {
            arenas: vec![arena(0, 48, 1, 12), arena(1, ARENA, 0, 0)],
            current: None,
            name: "packed test",
            made: |_, _| {},
        };
        assert_eq!(staging.packed_room(), 0);
        staging.current = Some(1);
        assert_eq!(staging.packed_room(), ARENA_PIECE_MOST);
        staging.current = Some(0);
        assert_eq!(staging.packed_room(), 48);
        let a = staging.arenas[0].as_mut().unwrap();
        assert_eq!(a.append(48), ARENA - 48);
        assert_eq!(staging.packed_room(), 0);
        staging.taken(Some(0), 23);
        let usage = &staging.arenas[0].as_ref().unwrap().usage;
        assert_eq!(usage.waiting, 1);
        assert_eq!(usage.sent_in, 23);
        assert!(!usage.reusable(23));
        staging.taken(Some(0), 17);
        let usage = &staging.arenas[0].as_ref().unwrap().usage;
        assert!(!usage.reusable(22));
        assert!(usage.reusable(23));
        assert_eq!(staging.current, Some(0));
    }

    #[test]
    fn dormant_shard_waits_for_every_cut_and_restarts_idle_clock_after_writes() {
        let mut s = Staging {
            arenas: vec![arena(0, 128, 6, 0)],
            current: Some(0),
            name: "shard test",
            made: |_, _| {},
        };
        s.taken_many(Some(0), 15, 5);
        s.expire_shard_current(15, 0);
        s.expire_shard_current(15, IDLE_MS);
        assert_eq!(s.current, Some(0));
        s.taken(Some(0), 18);
        s.expire_shard_current(17, 2 * IDLE_MS);
        s.expire_shard_current(18, 3 * IDLE_MS);
        assert_eq!(s.current, Some(0));
        s.arenas[0].as_mut().unwrap().append(16);
        s.taken(Some(0), 19);
        s.expire_shard_current(19, 4 * IDLE_MS);
        assert!(s.trim(19, 4 * IDLE_MS).is_empty());
        s.expire_shard_current(19, 5 * IDLE_MS);
        assert_eq!(s.trim(19, 5 * IDLE_MS), [0]);
        assert!(s.current.is_none() && s.arenas.is_empty());
        assert!(!s.has_room(16));
    }

    #[test]
    fn tightest_busy_tail_preserves_the_prefix_and_spares_the_free_arena() {
        let mut staging = Staging {
            arenas: vec![arena(0, 0, 0, 8), None, arena(2, 128, 1, 7), arena(3, 48, 0, 10)],
            current: Some(0),
            name: "tail test",
            made: |_, _| {},
        };
        let i = staging.next_arena(32, 8, true).unwrap();
        assert_eq!(i, 3);
        let tail = staging.arenas[i].as_mut().unwrap();
        assert_eq!(tail.append(32), ARENA - 48);
        assert_eq!(tail.append(16), ARENA - 16);
        assert_eq!(tail.used, ARENA);
        assert_eq!(tail.usage.waiting, 2);
        assert_eq!(tail.usage.sent_in, 10);
        assert_eq!(staging.arenas[0].as_ref().unwrap().used, ARENA);
        assert_eq!(staging.next_arena(128, 8, true), Some(2));
        assert_eq!(staging.next_arena(128, 8, false), Some(0));
        assert_eq!(staging.arenas[0].as_ref().unwrap().used, 0);
    }

    #[test]
    fn tail_miss_only_rewinds_the_first_free_slot_and_ties_keep_the_last_fit() {
        let mut staging = Staging {
            arenas: vec![None, arena(1, 8, 0, 2), arena(2, 32, 0, 4), arena(3, 64, 0, 1), arena(4, 32, 1, 0)],
            current: None,
            name: "tail selection",
            made: |_, _| {},
        };
        assert_eq!(staging.next_arena(32, 2, true), Some(4));
        assert_eq!(staging.arenas[1].as_ref().unwrap().used, ARENA - 8);
        assert_eq!(staging.next_arena(48, 2, true), Some(1));
        assert_eq!(staging.arenas[1].as_ref().unwrap().used, 0);
        for (i, left) in [(2, 32), (3, 64), (4, 32)] {
            assert_eq!(staging.arenas[i].as_ref().unwrap().used, ARENA - left);
        }
    }

    #[test]
    fn tail_waits_for_all_cuts_and_the_highest_fence_before_rewind_or_trim() {
        let mut staging = Staging {
            arenas: vec![arena(0, 32, 1, 12)],
            current: None,
            name: "tail test",
            made: |_, _| {},
        };
        assert_eq!(staging.next_arena(32, 12, true), Some(0));
        assert_eq!(staging.arenas[0].as_mut().unwrap().append(32), ARENA - 32);
        staging.taken(Some(0), 16);
        assert_eq!(staging.next_arena(16, 12, true), None);
        assert!(staging.trim(12, 0).is_empty());
        staging.taken(Some(0), 14);
        assert_eq!(staging.next_arena(16, 15, true), None);
        assert!(staging.trim(15, IDLE_MS).is_empty());
        assert_eq!(staging.arenas[0].as_ref().unwrap().used, ARENA);
        assert_eq!(staging.next_arena(16, 16, true), Some(0));
        let a = staging.arenas[0].as_mut().unwrap();
        assert_eq!(a.append(16), 0);
        staging.taken(Some(0), 17);
        assert!(staging.trim(17, IDLE_MS).is_empty());
        assert_eq!(staging.trim(17, 2 * IDLE_MS), [0]);
    }

    #[test]
    fn busy_short_tail_and_failed_arena_retry_only_the_unpadded_bytes() {
        let mut staging = Staging {
            arenas: vec![arena(0, 0, 1, 0), arena(1, 16, 1, 0)],
            current: Some(0),
            name: "tail test",
            made: |_, _| {},
        };
        let want = staging.prepare_cut(17).unwrap_err();
        let mut attempts = Vec::new();
        let size = want.make_for_close_with(|request| {
            attempts.push(request.bytes());
            request.own.then_some(request.bytes())
        });
        assert_eq!(attempts, [ARENA, 17]);
        assert_eq!(size, Some(17));
        assert_eq!(staging.current, Some(0));
        assert_eq!(staging.arenas[1].as_ref().unwrap().used, ARENA - 16);
    }

    #[test]
    fn close_upload_retries_only_a_failed_arena_at_exact_size() {
        const SMALL: u64 = 4099;
        const LARGE: u64 = ARENA_PIECE_MOST + 1;
        for (len, succeeds_on, expected) in [
            (SMALL, Some(1), &[(false, ARENA)][..]),
            (SMALL, Some(2), &[(false, ARENA), (true, SMALL)][..]),
            (SMALL, None, &[(false, ARENA), (true, SMALL)][..]),
            (LARGE, Some(1), &[(true, LARGE)][..]),
            (LARGE, None, &[(true, LARGE)][..]),
        ] {
            let mut staging = Staging::new("close test", |_, _| {});
            let Err(want) = staging.cut(len) else {
                panic!("empty staging needs backing");
            };
            let mut attempts = Vec::new();
            let made = want.make_for_close_with(|request| {
                attempts.push((request.own, request.bytes()));
                (Some(attempts.len()) == succeeds_on).then_some(request.bytes())
            });
            assert_eq!(attempts, expected);
            assert_eq!(made, succeeds_on.map(|i| expected[i - 1].1));
        }
    }

    #[test]
    fn a_spare_waits_for_every_piece_and_its_last_submission() {
        let mut usage = Usage { waiting: 1, sent_in: 12, copy_in: 0, idle_since: None };
        assert!(!usage.expired(12, 0));
        usage.waiting = 0;
        assert!(!usage.expired(11, 0));
        assert!(!usage.expired(12, 100));
        assert!(!usage.expired(12, 100 + IDLE_MS - 1));
        assert!(usage.expired(12, 100 + IDLE_MS));
    }

    fn make_arena(id: usize, waiting: u32, sent_in: u64, idle_since: Option<u64>) -> Option<Arena<usize>> {
        Some(Arena {
            buffer: id,
            data: std::ptr::null_mut(),
            used: ARENA,
            usage: Usage { waiting, sent_in, copy_in: 0, idle_since },
        })
    }

    #[test]
    fn one_spare_limit_allows_a_full_idle_sweep_and_protects_live_uploads() {
        let mut staging = Staging {
            arenas: vec![
                make_arena(0, 0, 5, None), // current
                make_arena(1, 0, 5, None),
                make_arena(2, 0, 5, None),
                make_arena(3, 0, 5, None),
                make_arena(4, 1, 5, None), // waiting for submission
                make_arena(5, 0, 11, None), // in flight
            ],
            current: Some(0),
            name: "feed upload",
            made: |_, _| {},
        };
        assert!(staging.trim_with_limit(10, 0, 1).is_empty());
        // A cut from arena 2 between sweeps resets its idle time.
        staging.arenas[2].as_mut().unwrap().usage.idle_since = None;
        assert_eq!(staging.trim_with_limit(10, 1_000, 1), vec![3]);
        assert_eq!(staging.trim_with_limit(10, 2_000, 1), vec![2]);
        assert_eq!(staging.trim_with_limit(10, IDLE_MS, 1), vec![1]);
        for i in [0, 4, 5] {
            assert!(staging.arenas[i].is_some());
        }
    }

    #[test]
    fn trim_evicts_excess_idle_arenas_and_pops_trailing_none() {
        let mut staging = Staging {
            arenas: vec![
                None,
                make_arena(1, 1, 5, Some(0)),
                make_arena(2, 0, 11, Some(0)),
                make_arena(3, 0, 5, Some(0)),
                make_arena(4, 0, 5, Some(0)),
                make_arena(5, 0, 5, Some(IDLE_MS)),
                make_arena(6, 0, 5, Some(IDLE_MS)),
                make_arena(7, 0, 5, Some(IDLE_MS)),
                make_arena(8, 0, 5, Some(IDLE_MS)),
                make_arena(9, 0, 5, Some(IDLE_MS)),
                make_arena(10, 0, 5, Some(IDLE_MS)),
                None,
            ],
            current: Some(3),
            name: "test upload",
            made: |_, _| {},
        };
        let released = staging.trim(10, IDLE_MS + 1);
        assert_eq!(released, vec![4, 9, 10]);
        assert_eq!(staging.arenas.len(), 9);
        assert!(staging.arenas[0].is_none());
        assert!(staging.arenas[4].is_none());
    }
}
