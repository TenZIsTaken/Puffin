//! Bounded, pointer-free input trace for the buffer copy planner. The
//! destination ordering matters to linear(), so assign IDs by sorted rank
//! within each list. There is no object lifetime inference across lists.
use super::super::{COPY_CLASSES, CopyUp};
use super::Upload;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

const FRAMES: u64 = 64;
const MAX_LISTS: usize = 8192;
const MAX_ROWS: usize = 262144;
const MAX_BATCH: usize = 65536;
const MAGIC: &[u8; 8] = b"PFCP0001";

struct Request {
    path: PathBuf,
    start: crate::frame::capture::Start,
    done: AtomicBool,
    data: Mutex<Option<Trace>>,
}

fn request() -> Option<&'static Request> {
    static REQUEST: OnceLock<Option<Request>> = OnceLock::new();
    REQUEST
        .get_or_init(|| {
            let path = PathBuf::from(std::env::var_os("LARP_COPY_REPLAY_CAPTURE")?);
            let start = std::env::var("LARP_COPY_REPLAY_AFTER").unwrap_or_else(|_| "3000".into());
            let Some(start) = crate::frame::capture::Start::parse(&start, FRAMES)
            else {
                tracing::warn!("copy replay refused invalid start");
                return None;
            };
            if !path.is_absolute()
                || path.extension().is_none_or(|s| s != "vku")
                || path.exists()
                || !path.parent().is_some_and(Path::is_dir)
            {
                tracing::warn!("copy replay requires a fresh absolute .vku path");
                return None;
            }
            Some(Request {
                path,
                start,
                done: AtomicBool::new(false),
                data: Mutex::new(None),
            })
        })
        .as_ref()
}

struct Trace {
    start: u64,
    seen: u64,
    lists: usize,
    rows: usize,
    bytes: Vec<u8>,
}

impl Trace {
    fn new(start: u64) -> Self {
        let mut bytes = Vec::from(MAGIC.as_slice());
        bytes.extend(start.to_le_bytes());
        bytes.extend((FRAMES as u32).to_le_bytes());
        Self {
            start,
            seen: 0,
            lists: 0,
            rows: 0,
            bytes,
        }
    }

    fn append(&mut self, frame: u64, batches: &[Vec<Upload>]) -> Result<(), &'static str> {
        let relative = frame.checked_sub(self.start).ok_or("early frame")?;
        if relative >= FRAMES || relative + 1 < self.seen || relative > self.seen {
            return Err("missing or unordered frame");
        }
        if !(1..=2).contains(&batches.len()) || self.lists >= MAX_LISTS {
            return Err("list budget or grouping");
        }
        let mut ids = Vec::new();
        for batch in batches {
            if batch.is_empty() || batch.len() > MAX_BATCH || batch.len() > MAX_ROWS - self.rows {
                return Err("row budget");
            }
            self.rows += batch.len();
            for c in batch {
                if c.to == 0
                    || c.from == 0
                    || c.to == c.from
                    || c.class >= COPY_CLASSES
                    || c.len == 0
                    || c.at.checked_add(c.len).is_none()
                    || c.offset.checked_add(c.len).is_none()
                {
                    return Err("invalid upload");
                }
                ids.extend([c.to, c.from]);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        self.bytes.extend((relative as u32).to_le_bytes());
        self.bytes.extend((batches.len() as u32).to_le_bytes());
        self.bytes.extend((ids.len() as u32).to_le_bytes());
        for batch in batches {
            self.bytes.extend((batch.len() as u32).to_le_bytes());
            for c in batch {
                self.bytes.extend((c.class as u32).to_le_bytes());
                for id in [c.to, c.from] {
                    let rank = ids.binary_search(&id).map_err(|_| "missing resource ID")?;
                    self.bytes.extend((rank as u32).to_le_bytes());
                }
                self.bytes.extend(c.at.to_le_bytes());
                self.bytes.extend(c.offset.to_le_bytes());
                self.bytes.extend(c.len.to_le_bytes());
            }
        }
        self.lists += 1;
        self.seen = relative + 1;
        Ok(())
    }

    fn finish(mut self) -> io::Result<Vec<u8>> {
        if self.seen != FRAMES {
            return Err(io::Error::other("incomplete frame coverage"));
        }
        self.bytes.extend(u32::MAX.to_le_bytes());
        self.bytes.extend((self.lists as u32).to_le_bytes());
        self.bytes.extend((self.rows as u32).to_le_bytes());
        let hash = blake3::hash(&self.bytes);
        self.bytes.extend(hash.as_bytes());
        Ok(self.bytes)
    }
}

pub(in crate::host) fn record<R: std::borrow::Borrow<ID3D12Resource>>(batches: &[&[CopyUp<R>]]) {
    let Some(req) = request() else { return };
    if req.done.load(Relaxed) {
        return;
    }
    let Some(start) = req.start.first(FRAMES) else { return };
    let mut slot = req.data.lock().unwrap_or_else(|e| e.into_inner());
    let frame = crate::queue::presented();
    if req.done.load(Relaxed) || frame < start {
        return;
    }
    if frame < start + FRAMES {
        let trace = slot.get_or_insert_with(|| Trace::new(start));
        let captured = if batches.len() <= 2 && batches.iter().all(|b| b.len() <= MAX_BATCH) {
            let input: Vec<Vec<_>> = batches
                .iter()
                .map(|b| b.iter().map(CopyUp::upload).collect())
                .collect();
            trace.append(frame, &input)
        } else {
            Err("oversize batch")
        };
        if let Err(reason) = captured {
            req.done.store(true, Relaxed);
            trace.bytes = Vec::new();
            tracing::warn!(reason, frame, "copy replay capture refused");
        }
        return;
    }
    req.done.store(true, Relaxed);
    let data = slot.take().unwrap_or_else(|| Trace::new(start));
    drop(slot);
    let (rows, lists) = (data.rows, data.lists);
    let result = data
        .finish()
        .and_then(|bytes| File::create_new(&req.path)?.write_all(&bytes));
    match result {
        Ok(()) => tracing::info!(
            first = start,
            frames = FRAMES,
            rows,
            lists,
            "copy replay inventory saved"
        ),
        Err(error) => tracing::warn!(%error, "copy replay inventory incomplete"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(base: usize) -> [Vec<Upload>; 1] {
        [vec![
            Upload {
                to: base + 3,
                from: base + 1,
                at: 64,
                offset: 96,
                len: 128,
                class: 0,
            },
            Upload {
                to: base + 3,
                from: base + 2,
                at: 96,
                offset: 4,
                len: 256,
                class: 0,
            },
        ]]
    }

    #[test]
    fn ranks_ignore_addresses_and_keep_order_and_aliases() {
        let record = |base| {
            let mut t = Trace::new(7);
            for i in 7..7 + FRAMES {
                t.append(i, &list(base)).unwrap();
            }
            t.finish().unwrap()
        };
        let bytes = record(0xdeadbe00);
        assert_eq!(bytes, record(1));
        assert_eq!(bytes.len(), 20 + FRAMES as usize * (16 + 2 * 36) + 44);
        assert_eq!(&bytes[40..44], &2u32.to_le_bytes());
        assert_eq!(&bytes[44..48], &0u32.to_le_bytes());
        let split = bytes.len() - 32;
        assert_eq!(blake3::hash(&bytes[..split]).as_bytes(), &bytes[split..]);
    }

    #[test]
    fn reject_gaps_reordering_invalid_ranges_and_partial_coverage() {
        let mut t = Trace::new(2);
        assert!(t.append(3, &list(12)).is_err());
        t.append(2, &list(12)).unwrap();
        t.append(2, &list(12)).unwrap();
        t.append(3, &list(12)).unwrap();
        assert!(t.append(2, &list(12)).is_err());
        assert!(t.append(5, &list(12)).is_err());
        let mut bad = list(12);
        bad[0][0].at = u64::MAX;
        assert!(t.append(4, &bad).is_err());
        assert!(t.finish().is_err());
    }
}
