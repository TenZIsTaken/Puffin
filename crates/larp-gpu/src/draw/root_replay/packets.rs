//! Recording-time evidence for indirect graphics packets. Only a direct
//! draw in a known thin chunk opens a scope. It must pass through one
//! successful graphics bind and one physical draw, in that order.
//! No holding title objects, replaying setters, or touching the device.
mod proof;
mod resolve;

use super::publish;
use crate::draw::{HostList, HostPipeline, State};
pub(crate) use proof::Gap;
use proof::{COUNT, Key, Reject, Resolved, Row};
pub(super) use resolve::{Attempts, Heap};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

static ACTIVE: AtomicBool = AtomicBool::new(false);

struct Request {
    path: PathBuf,
    skip: u64,
    attempts: AtomicU64,
    chunks: AtomicU64,
    entries: Mutex<Vec<(u64, u32, Vec<u8>)>>,
}

fn request() -> Option<&'static Request> {
    static REQUEST: OnceLock<Option<Request>> = OnceLock::new();
    REQUEST.get_or_init(|| {
        let path = PathBuf::from(std::env::var_os("LARP_ROOT_PACKET_CAPTURE")?);
        if !path.is_absolute() || path.extension().and_then(|e| e.to_str()) != Some("vkp")
            || !matches!(path.try_exists(), Ok(false))
        {
            tracing::warn!("LARP_ROOT_PACKET_CAPTURE requires a fresh absolute .vkp path");
            return None;
        }
        if cfg!(feature = "diagnostics") || larp_tracy::ON || crate::cardzones::times()
            || ["LARP_ROOT_REPLAY_CAPTURE", "LARP_FULLSCREEN_CAPTURE"].iter().any(|k| std::env::var_os(k).is_some())
        {
            tracing::warn!("packet capture requires ordinary replay recording without card markers, diagnostic or overlapping draw probes");
            return None;
        }
        let skip = match std::env::var("LARP_ROOT_PACKET_SKIP") {
            Err(std::env::VarError::NotPresent) => 0,
            v => match v.ok().and_then(|s| s.parse::<u64>().ok()).filter(|n| *n <= u64::MAX - COUNT as u64) {
                Some(n) => n,
                None => {
                    tracing::warn!("invalid unsigned LARP_ROOT_PACKET_SKIP or overflowing window");
                    return None;
                }
            },
        };
        tracing::info!(skip, draws = COUNT, "deferred draw packet capture armed");
        ACTIVE.store(true, Relaxed);
        Some(Request {
            path, skip, attempts: AtomicU64::new(0), chunks: AtomicU64::new(1),
            entries: Mutex::new(Vec::new()),
        })
    }).as_ref()
}

impl Request {
    // Entries become visible here only after the thin command has returned
    // and released its State lock. Keep concurrent chunks separate.
    fn push(&self, row: Row, data: Vec<u8>) {
        let mut entries = {
            let Ok(mut rows) = self.entries.lock() else {
                return;
            };
            rows.push((row.chunk, row.ordinal, data));
            if rows.len() != COUNT {
                return;
            }
            ACTIVE.store(false, Relaxed);
            std::mem::take(&mut *rows)
        };
        entries.sort_unstable_by_key(|&(chunk, n, _)| (chunk, n));
        let mut bytes = b"PFRPKT01".to_vec();
        bytes.extend(self.skip.to_le_bytes());
        bytes.extend((COUNT as u32).to_le_bytes());
        for (_, _, data) in entries {
            bytes.extend(data);
        }
        bytes.extend(blake3::hash(&bytes).as_bytes());
        match publish(&self.path, &bytes) {
            Ok(()) => tracing::info!(draws = COUNT, "deferred draw packet capture saved"),
            Err(error) => tracing::warn!(%error, "deferred draw packet capture failed"),
        }
    }
}

// The chunk (and the worker) may change between two commands on the
// same list. A new chunk always starts with a hard cut.
pub(crate) struct Chunk {
    request: &'static Request,
    number: u64,
    gap: Gap,
    previous: Option<Key>,
    tokens: HashMap<u64, u32>,
}

pub(crate) fn chunk() -> Option<Box<Chunk>> {
    let request = request()?;
    if !ACTIVE.load(Relaxed) {
        return None;
    }
    Some(Box::new(Chunk {
        request,
        number: request.chunks.fetch_add(1, Relaxed),
        gap: Gap::Chunk,
        previous: None,
        tokens: HashMap::new(),
    }))
}

struct Pending {
    row: Row,
    stamp: [u64; 4],
    work: u32,
    started: bool,
    physical: bool,
    result: Result<Resolved, Reject>,
}

thread_local! {
    static COMMAND: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

pub(crate) struct Step<'a> {
    chunk: &'a mut Chunk,
    abandoned: &'a AtomicBool,
    // A reentrant translation cannot inherit or overwrite an outer proof.
    outer: Option<Pending>,
}

impl Chunk {
    pub(crate) fn cut(&mut self, reason: Gap) {
        if self.gap == Gap::Continue {
            self.gap = reason;
        }
    }

    pub(crate) fn draw<'a>(
        &'a mut self,
        words: &[u64],
        count: usize,
        abandoned: &'a AtomicBool,
    ) -> Option<Step<'a>> {
        let r = self.request;
        let ordinal = r.attempts.fetch_add(1, Relaxed).checked_sub(r.skip)?;
        if ordinal >= COUNT as u64 {
            return None;
        }
        let args: Vec<u32> = (0..count)
            .map(|i| words.get(i).copied().unwrap_or(0) as u32)
            .collect();
        let row = Row {
            ordinal: ordinal as u32,
            chunk: self.number,
            gap: self.gap,
            args,
            attempts: 0,
            setters: 0,
        };
        let mut pending = Pending {
            row,
            stamp: resolve::stamp(),
            work: 0,
            started: false,
            physical: false,
            result: Err(Reject::NotDrawn),
        };
        let outer = COMMAND.with_borrow_mut(|cell| {
            if let Some(prev) = cell.as_mut() {
                prev.result = Err(Reject::Unexpected);
                pending.result = Err(Reject::Unexpected);
            }
            if words.len() != count {
                pending.result = Err(Reject::Unexpected);
            }
            cell.replace(pending)
        });
        Some(Step {
            chunk: self,
            abandoned,
            outer,
        })
    }
}

impl Drop for Step<'_> {
    fn drop(&mut self) {
        let Some(mut pending) = COMMAND.replace(self.outer.take()) else {
            return;
        };
        let chunk = &mut self.chunk;
        if self.abandoned.load(std::sync::atomic::Ordering::Acquire) {
            pending.result = Err(Reject::Abandoned);
        } else if pending.result.is_ok() && (!pending.physical || pending.work == 0) {
            pending.result = Err(Reject::NotDrawn);
        }
        let row = &mut pending.row;
        if row.gap == Gap::Continue
            && let Ok(now) = &pending.result
        {
            row.gap = chunk
                .previous
                .as_ref()
                .map_or(Gap::PreviousRejected, |prev| now.key.gap(prev));
            // One call is the draw itself. Any other use of the list,
            // including a mark-only texture note, cuts conservatively.
            if row.gap == Gap::Continue && pending.work != 1 {
                row.gap = Gap::Preparation;
            }
        }
        let data = row.encode(pending.result.as_ref().map_err(|&e| e), &mut chunk.tokens);
        chunk.previous = pending.result.ok().map(|r| r.key);
        chunk.gap = if chunk.previous.is_some() {
            Gap::Continue
        } else {
            Gap::PreviousRejected
        };
        chunk.request.push(pending.row, data);
    }
}

#[inline]
pub(crate) fn host_work() {
    super::super::mesh_runs::work();
    if ACTIVE.load(Relaxed) {
        COMMAND.with_borrow_mut(|cell| {
            if let Some(p) = cell {
                p.work = p.work.saturating_add(1);
                if p.physical {
                    p.result = Err(Reject::Unexpected);
                }
            }
        });
    }
}

#[inline]
pub(super) fn binding(list: u64, compute: bool) -> Option<Box<Attempts>> {
    if !ACTIVE.load(Relaxed) {
        return None;
    }
    COMMAND.with_borrow_mut(|cell| {
        let p = cell.as_mut()?;
        if compute || p.started || p.physical || !matches!(p.result, Err(Reject::NotDrawn)) {
            p.result = Err(Reject::Unexpected);
            return None;
        }
        p.started = true;
        Some(Box::new(Attempts::new(list)))
    })
}

pub(super) fn bound(
    state: &State,
    list: &HostList,
    pipeline: &HostPipeline,
    heap: Option<Heap<'_>>,
    attempts: Attempts,
) {
    COMMAND.with_borrow_mut(|cell| {
        let Some(p) = cell else { return };
        if !matches!(p.result, Err(Reject::NotDrawn)) || !p.started {
            p.result = Err(Reject::Unexpected);
            return;
        }
        p.row.attempts = attempts.total;
        p.row.setters = attempts.setters;
        p.result = resolve::bound(state, list, pipeline, heap, attempts);
    });
}

#[inline]
pub(crate) fn drawn(state: &State, list: &HostList, args: &[u32]) {
    if !ACTIVE.load(Relaxed) {
        return;
    }
    COMMAND.with_borrow_mut(|cell| {
        let Some(p) = cell else { return };
        if p.physical || !p.started || p.row.args != args {
            p.result = Err(Reject::Unexpected);
        } else if let Ok(resolved) = &mut p.result
            && let Err(reason) = resolve::finish(state, list, args, p.stamp, &mut resolved.key)
        {
            p.result = Err(reason);
        }
        p.physical = true;
    });
}
