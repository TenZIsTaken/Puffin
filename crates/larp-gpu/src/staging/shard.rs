//! Optional upload source sharing for the unlocked heap producers only.
//! A refill goes through the original unlock / make / retry cycle. The
//! shared store never runs under a shard lock, including during trimming.

use super::regions::{self, Need, Region, Store};
use super::{ARENA, ARENA_PIECE_MOST, IDLE_MS, Made, Piece, Staging, Want};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

const _: () = assert!(ARENA == regions::ARENA && ARENA_PIECE_MOST == regions::MAX_CUT);

// Ordinary indices address a Vec of non-zero-sized entries. Its maximum
// length is bounded by isize::MAX, leaving the high bit available. Slot
// equality must keep its meaning for coalescing even on the same buffer.
const REGION: usize = 1 << (usize::BITS - 1);

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(windows)
            && std::env::var_os("LARP_STAGING_REGIONS").is_some_and(|v| v == "1")
            && !crate::host::on_wine()
    })
}

// The store retains the mapped resource through the global finished
// horizon. Only the owner of a disjoint region may write its mapping.
struct Mapping {
    buffer: ID3D12Resource,
    base: usize,
}

static STORE: Mutex<Store<Mapping>> = Mutex::new(Store::new());

// Every shared region is a source of a fed-heap upload. The host only
// publishes a nonzero copy frontier with scatter and direct writes off.
fn complete(finished: u64) -> u64 {
    finished.max(crate::host::copied())
}

pub(crate) struct ShardStaging {
    ordinary: Staging,
    local: Option<Box<Local<Mapping>>>,
}

struct Local<B> {
    slots: Vec<Option<Region<B>>>,
    current: Option<usize>,
    idle_since: Option<u64>,
    totals: Totals,
}

impl<B> Local<B> {
    fn new() -> Self {
        Self {
            slots: Vec::new(),
            current: None,
            idle_since: None,
            totals: Totals::default(),
        }
    }

    fn cut(&mut self, len: u64, incoming: &mut Option<Region<B>>) -> Option<(&B, u64, usize)> {
        let aligned = len.next_multiple_of(16);
        let current = self
            .current
            .filter(|&i| self.slots[i].as_ref().unwrap().room() >= aligned);
        let i = match current {
            Some(i) => i,
            None => {
                // A competing producer may have installed a suitable
                // current region while we were outside this shard lock.
                if incoming.as_ref()?.room() < aligned {
                    return None;
                }
                if let Some(old) = self.current.take()
                    && !self.slots[old].as_ref().unwrap().pending()
                {
                    self.slots[old] = None;
                }
                let i = self
                    .slots
                    .iter()
                    .position(Option::is_none)
                    .unwrap_or(self.slots.len());
                if i == self.slots.len() {
                    self.slots.push(None);
                }
                self.slots[i] = incoming.take();
                self.current = Some(i);
                self.totals.installed += 1;
                i
            }
        };
        let region = self.slots[i].as_mut().unwrap();
        let offset = region.cut(len).expect("checked staging region capacity");
        self.idle_since = None;
        self.totals.cuts += 1;
        self.totals.bytes += len;
        Some((region.buffer(), offset, REGION | i))
    }

    fn take(&mut self, tagged: usize, number: u64, pieces: u32) {
        let i = tagged & !REGION;
        let region = self.slots[i].as_mut().expect("outstanding staging region");
        assert!(
            region.taken(number, pieces),
            "invalid staging region handoff"
        );
        // Active producers keep their partial tail. Other complete slots
        // return to the store with their maximum submission still attached.
        if !region.pending() && (self.current != Some(i) || region.room() == 0) {
            if self.current == Some(i) {
                self.current = None;
            }
            self.slots[i] = None;
        }
    }

    fn expire(&mut self, finished: u64, now: u64) {
        if let Some(i) = self.current
            && self.slots[i].as_ref().unwrap().completed(finished)
            && now.saturating_sub(*self.idle_since.get_or_insert(now)) >= IDLE_MS
        {
            self.slots[i] = None;
            self.current = None;
        }
        while self.slots.last().is_some_and(Option::is_none) {
            self.slots.pop();
        }
    }
}

pub(crate) struct Refill {
    shared: Option<Region<Mapping>>,
    ordinary: Option<Made>,
}

pub(crate) struct Request {
    want: Want,
    shared: bool,
}

impl Request {
    /// Called after releasing the shard and finishing any earlier pending
    /// stores. A failed shared request retries ordinary staging, including
    /// any existing spare, before reporting an allocation failure.
    pub(crate) fn make(self) -> Option<Refill> {
        if !self.shared {
            return self.want.make().map(|ordinary| Refill {
                shared: None,
                ordinary: Some(ordinary),
            });
        }
        let len = self.want.len;
        let choice = STORE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .request(len, complete(crate::host::finished()));
        let mut result = Refill {
            shared: None,
            ordinary: None,
        };
        match choice {
            Ok(region) => result.shared = Some(region),
            Err(Need::Fallback) => {}
            Err(Need::Grow) => {
                // Do not allocate, release a COM object or call the host
                // while holding the shared store's lock.
                let Some(made) = self.want.make() else {
                    return Some(result);
                };
                assert!(!made.own && made.len == ARENA);
                let mapping = Mapping {
                    buffer: made.buffer,
                    base: made.data as usize,
                };
                let supplied = STORE.lock().unwrap_or_else(|e| e.into_inner()).supply(
                    len,
                    complete(crate::host::finished()),
                    mapping,
                );
                match supplied {
                    Ok((region, surplus)) => {
                        result.shared = Some(region);
                        drop(surplus);
                    }
                    Err(mapping) => {
                        // The budget filled while this backing was made.
                        result.ordinary = Some(Made {
                            buffer: mapping.buffer,
                            data: mapping.base as *mut u8,
                            own: false,
                            len: ARENA,
                        });
                    }
                }
            }
        }
        Some(result)
    }
}

impl ShardStaging {
    pub(crate) fn new(name: &'static str, made: fn(bool, u64)) -> Self {
        Self {
            ordinary: Staging::new(name, made),
            local: enabled().then(|| Box::new(Local::new())),
        }
    }

    pub(crate) fn cut_from(
        &mut self,
        len: u64,
        refill: &mut Option<Refill>,
    ) -> Result<Piece, Request> {
        let eligible = (1..=ARENA_PIECE_MOST).contains(&len);
        if let Some(local) = &mut self.local
            && eligible
            && refill.as_ref().is_none_or(|r| r.shared.is_some())
        {
            let mut empty = None;
            let incoming = refill.as_mut().map_or(&mut empty, |r| &mut r.shared);
            let Some((mapping, offset, slot)) = local.cut(len, incoming) else {
                return Err(Request {
                    want: Want {
                        len,
                        own: false,
                        name: self.ordinary.name,
                        made: self.ordinary.made,
                    },
                    shared: true,
                });
            };
            if incoming.is_none() {
                *refill = None;
            }
            // SAFETY: the backing is persistently mapped for ARENA bytes.
            // The cut is inside this region, whose slot is kept through
            // handoff. The store then protects the bytes through completion.
            let data = unsafe { (mapping.base as *mut u8).add(offset as usize) };
            return Ok(Piece {
                buffer: mapping.buffer.clone(),
                offset,
                data,
                arena: Some(slot),
            });
        }
        let mut empty = None;
        let made = refill.as_mut().map_or(&mut empty, |r| &mut r.ordinary);
        let result = self.ordinary.cut_from(len, made).map_err(|want| Request {
            want,
            shared: false,
        });
        if refill
            .as_ref()
            .is_some_and(|r| r.shared.is_none() && r.ordinary.is_none())
        {
            *refill = None;
        }
        if eligible
            && result.is_ok()
            && let Some(local) = &mut self.local
        {
            local.totals.fallback += 1;
            local.totals.fallback_bytes += len;
        }
        result
    }

    pub(crate) fn taken_many(&mut self, arena: Option<usize>, number: u64, pieces: u32) {
        if let Some(slot) = arena
            && slot & REGION != 0
        {
            self.local
                .as_mut()
                .expect("region owner")
                .take(slot, number, pieces);
        } else {
            self.ordinary.taken_copy(arena, number, pieces);
        }
    }

    pub(crate) fn expire(&mut self, finished: u64, now: u64) -> &mut Staging {
        if let Some(local) = &mut self.local {
            local.expire(complete(finished), now);
        }
        self.ordinary.expire_shard_current(finished, now);
        &mut self.ordinary
    }
}

/// Run outside the shard sweep and release all COM handles after unlocking.
pub(crate) fn trim(finished: u64, now: u64) -> usize {
    if !enabled() {
        return 0;
    }
    let released = match STORE.try_lock() {
        Ok(mut store) => store.trim(complete(finished), now),
        Err(_) => return 0,
    };
    released.len()
}

#[derive(Default)]
pub(crate) struct Totals {
    cuts: u64,
    bytes: u64,
    installed: u64,
    fallback: u64,
    fallback_bytes: u64,
}

impl Totals {
    pub(crate) fn collect(&mut self, owner: &mut ShardStaging) {
        if let Some(local) = &mut owner.local {
            let totals = std::mem::take(&mut local.totals);
            self.cuts += totals.cuts;
            self.bytes += totals.bytes;
            self.installed += totals.installed;
            self.fallback += totals.fallback;
            self.fallback_bytes += totals.fallback_bytes;
        }
    }

    pub(crate) fn report(&self, frames: f64) {
        if enabled() && crate::submitzones::measuring() {
            let (backings, busy_bytes) = STORE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .occupancy(complete(crate::host::finished()));
            tracing::info!(
                frames = frames as u64,
                cuts = self.cuts,
                bytes = self.bytes,
                installed = self.installed,
                fallback = self.fallback,
                fallback_bytes = self.fallback_bytes,
                backings,
                busy_bytes,
                "sharded staging regions"
            );
        }
    }
}

#[cfg(test)]
mod tests;
