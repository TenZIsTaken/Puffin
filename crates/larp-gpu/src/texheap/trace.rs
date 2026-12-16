//! Opt-in allocation metadata only. The shim issues per-attempt IDs before
//! allocation and retires successful pieces at the final COM release. Neither
//! descriptors, resource contents, addresses nor handles enter this stream.
//! No I/O or driver calls occur in the callback. Invalid or overflowing
//! captures carry an explicit error record.

use super::Allocator;
use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Write};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::HRESULT;
use zlib_rs::crc32::crc32;

type Event = extern "C" fn(u32, u32, u64, u64) -> u32;

unsafe extern "C" {
    pub(super) fn larp_d3d12ma_trace(heaps: *mut c_void, callback: Event);
    pub(super) fn larp_d3d12ma_trace_stats(heaps: *mut c_void, pairs: *mut u64) -> HRESULT;
}

const RECORD: usize = 32;
const QUEUE: usize = 65_536 * RECORD;
const LIMIT: u32 = 1 << 22;
const CHECK: u32 = 8;
const ERROR: u32 = 9;
const PAGE_CREATED: u32 = 10;
const PAGE_REMOVED: u32 = 11;
const PERIOD: Duration = Duration::from_millis(250);
static TRACE: OnceLock<Mutex<Trace>> = OnceLock::new();

struct Trace {
    start: Instant,
    data: Vec<u8>,
    serial: u32,
    events: u32,
    pending: u32,
    failed: bool,
    high_water: bool,
}

impl Trace {
    fn new(high_water: bool) -> Self {
        Self {
            start: Instant::now(),
            data: Vec::with_capacity(QUEUE),
            serial: 0,
            events: 0,
            pending: 0,
            failed: false,
            high_water,
        }
    }

    fn push(&mut self, us: u64, op: u32, id: u32, a: u64, b: u64) {
        self.data.extend_from_slice(&us.to_le_bytes());
        self.data.extend_from_slice(&op.to_le_bytes());
        self.data.extend_from_slice(&id.to_le_bytes());
        self.data.extend_from_slice(&a.to_le_bytes());
        self.data.extend_from_slice(&b.to_le_bytes());
        self.events += 1;
    }

    fn reserve(&mut self, count: u32) -> bool {
        if self.failed {
            return false;
        }
        // Leave one record for a terminal error.
        if self.events + count >= LIMIT || self.data.len() + count as usize * RECORD >= QUEUE {
            self.fail();
            return false;
        }
        true
    }

    fn fail(&mut self) {
        if !self.failed {
            self.push(self.start.elapsed().as_micros() as u64, ERROR, 0, 0, 0);
            self.failed = true;
        }
    }

    fn event(&mut self, mut op: u32, mut id: u32, a: u64, b: u64) -> u32 {
        if !self.reserve(1) {
            return 0;
        }
        match op {
            1 => {
                // Physical 0..4, dedicated 5, explicit 6, relocation bit 3.
                op |= id << 8;
                self.serial += 1;
                id = self.serial;
                self.pending += 1;
            }
            2 => {} // Occupied in a heap. The texture itself is still being made.
            5 => self.pending += 1,
            // No extra transaction. The first claim or the final release
            // already prevents a torn census. The ID is a page serial,
            // distinct from an ordinary heap epoch or request ID.
            PAGE_CREATED | PAGE_REMOVED if self.high_water && self.pending != 0
                && id != 0 && b == 65536 && a != 0 && a <= 64 << 20 && a % b == 0 => {}
            3 | 4 | 6 | 7 if self.pending > 0 => self.pending -= 1,
            _ => {
                self.fail();
                return 0;
            }
        }
        self.push(self.start.elapsed().as_micros() as u64, op, id, a, b);
        id
    }

    fn probe(&self) -> Option<u32> {
        (self.pending == 0 && !self.failed).then_some(self.events)
    }

    fn checkpoint(&mut self, before: u32, pairs: [u64; 12]) {
        // Reject torn reads, even if an allocation and release balance.
        if self.probe() == Some(before) && self.reserve(6) {
            let us = self.start.elapsed().as_micros() as u64;
            for (pool, pair) in pairs.chunks_exact(2).enumerate() {
                self.push(us, CHECK, pool as u32, pair[0], pair[1]);
            }
        }
    }
}

extern "C" fn record(op: u32, id: u32, a: u64, b: u64) -> u32 {
    let Some(trace) = TRACE.get() else { return 0 };
    trace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .event(op, id, a, b)
}

struct Writer<W> {
    out: W,
    crc: u32,
    sequence: u32,
}

impl<W: Write> Writer<W> {
    fn new(mut out: W, block: u64, unix_us: u64, separate_xl: bool, high_water: bool) -> io::Result<Self> {
        // Same record ABI. Version 2 uses 64 MiB for pool 4 on a 128 MiB
        // top block. Old readers must refuse that different physical layout.
        // Version 3 has variable-size pages. Their physical identity
        // (top bit | serial) survives empty intervals in the spare.
        let magic = match (separate_xl, high_water) {
            (false, false) => *b"PFSTRM01",
            (true, false) if block == 128 << 20 => *b"PFSTRM02",
            (false, true) if block == 128 << 20 => *b"PFSTRM03",
            _ => return Err(io::ErrorKind::InvalidInput.into()),
        };
        let header = [magic, block.to_le_bytes(), unix_us.to_le_bytes()].concat();
        out.write_all(&header)?;
        Ok(Self {
            out,
            crc: crc32(0, &header),
            sequence: 0,
        })
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        let head = [
            self.sequence.to_le_bytes(),
            (data.len() as u32).to_le_bytes(),
        ]
        .concat();
        self.crc = crc32(crc32(self.crc, &head), data);
        self.out.write_all(&head)?;
        self.out.write_all(&self.crc.to_le_bytes())?;
        self.out.write_all(data)?;
        self.sequence += 1;
        Ok(())
    }
}

fn drain(mut writer: Writer<File>) {
    let Some(trace) = TRACE.get() else { return };
    let lock = || trace.lock().unwrap_or_else(|e| e.into_inner());
    let mut data = Vec::with_capacity(QUEUE);
    loop {
        std::thread::sleep(PERIOD);
        let before = lock().probe();
        if let Some(epoch) = before
            && let Some(Some(allocator)) = super::ALLOCATOR.get()
        {
            let mut pairs = [0u64; 12];
            // SAFETY: published, process-lived allocator. The shim writes
            // exactly six pairs. Never hold our lock across allocator calls.
            if unsafe { larp_d3d12ma_trace_stats(allocator.raw, pairs.as_mut_ptr()) }.is_ok() {
                lock().checkpoint(epoch, pairs);
            } else {
                lock().fail();
            }
        }
        let failed = {
            let mut state = lock();
            std::mem::swap(&mut data, &mut state.data);
            state.failed
        };
        if writer.write(&data).is_err() || failed {
            lock().failed = true;
            tracing::warn!("stream allocation trace stopped early, reject this capture");
            return;
        }
        data.clear();
    }
}

pub(super) fn start(allocator: &Allocator) {
    let Some(path) = std::env::var_os("LARP_STREAM_TRACE").map(std::path::PathBuf::from) else {
        return;
    };
    let init = || -> io::Result<()> {
        if !path.is_absolute() || path.extension().is_none_or(|ext| ext != "bin") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let file = File::create_new(path)?;
        let unix_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros() as u64;
        let state = Trace::new(allocator.high_water);
        let writer = Writer::new(file, allocator.block, unix_us, allocator.separate_xl, allocator.high_water)?;
        if TRACE.set(Mutex::new(state)).is_err() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        std::thread::Builder::new()
            .name("larp-stream-trace".into())
            .spawn(move || drain(writer))?;
        // SAFETY: still inside the allocator's OnceLock initializer. All
        // subsequent callers see the immutable callback and static trace.
        unsafe { larp_d3d12ma_trace(allocator.raw, record) };
        Ok(())
    };
    match init() {
        Ok(()) => tracing::info!("stream allocation trace enabled, metadata only"),
        Err(e) => {
            tracing::warn!(kind = ?e.kind(), "stream trace requires a new absolute .bin file")
        }
    }
}

/// Build a standalone PFSTRM03 stream from a fresh test allocator. The
/// callback tuples include the raw op1 flags and 1-based request IDs.
/// This replays metadata only. Its timestamps are not device timings.
#[cfg(test)]
pub(super) fn write_test_capture(path: &std::path::Path, events: &[(u32, u32, u64, u64)], pairs: [u64; 12]) {
    let file = File::create_new(path).expect("new test trace");
    let unix_us = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_micros() as u64;
    let mut writer = Writer::new(file, 128 << 20, unix_us, false, true).unwrap();
    let mut trace = Trace::new(true);
    trace.checkpoint(0, [0; 12]);
    let first = trace.start.elapsed().as_micros();
    for &(op, id, a, b) in events {
        if trace.data.len() + 8 * RECORD >= QUEUE {
            writer.write(&trace.data).unwrap();
            trace.data.clear();
        }
        trace.event(op, id, a, b);
        assert!(!trace.failed, "invalid or overflowing test stream");
    }
    if trace.start.elapsed().as_micros() <= first {
        std::thread::sleep(Duration::from_millis(1));
    }
    let before = trace.probe().expect("unclosed test transaction");
    trace.checkpoint(before, pairs);
    assert_eq!(trace.probe(), Some(before + 6));
    writer.write(&trace.data).unwrap();
    writer.out.sync_all().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_rejects_pending_allocations_and_balanced_changes() {
        let mut t = Trace::new(false);
        let before = t.probe().unwrap();
        let id = t.event(1, 2, 4096, 4096);
        assert_eq!(t.probe(), None);
        t.event(2, id, 1, 0);
        t.event(3, id, 0, 0);
        t.event(5, id, 0, 0);
        assert_eq!(t.probe(), None);
        t.event(6, id, 0, 0);
        t.checkpoint(before, [0; 12]);
        assert_eq!(t.events, 5);
        t.checkpoint(t.probe().unwrap(), [0; 12]);
        assert_eq!(t.events, 11);
        let mut writer = Writer::new(Vec::new(), 128 << 20, 1000, false, false).unwrap();
        let xl = Writer::new(Vec::new(), 128 << 20, 1000, true, false).unwrap();
        assert_eq!(&xl.out[..8], b"PFSTRM02");
        assert_ne!(writer.crc, xl.crc);
        writer.write(&t.data).unwrap();
        assert_eq!(writer.out.len(), 24 + 12 + 11 * RECORD);
        assert_eq!(&writer.out[..8], b"PFSTRM01");
        let crc = crc32(crc32(0, &writer.out[..32]), &writer.out[36..]);
        assert_eq!(writer.out[32..36], crc.to_le_bytes());
    }

    #[test]
    fn explicit_page_events_stay_in_their_transactions() {
        let mut t = Trace::new(true);
        let id = t.event(1, 6, 65536, 65536);
        assert_eq!(t.event(PAGE_CREATED, 1, 64 << 20, 65536), 1);
        t.event(2, id, (1 << 63) | 1, 0);
        assert_eq!(t.probe(), None);
        t.event(3, id, 0, 0);
        assert_eq!(t.probe(), Some(4));
        t.event(5, id, 0, 0);
        t.event(PAGE_REMOVED, 1, 64 << 20, 65536);
        assert_eq!(t.probe(), None);
        t.event(6, id, 0, 0);
        assert_eq!(t.probe(), Some(7));
        t.event(PAGE_REMOVED, 2, 64 << 20, 65536);
        assert!(t.failed);
        let mut ordinary = Trace::new(false);
        ordinary.event(1, 0, 65536, 65536);
        ordinary.event(PAGE_CREATED, 1, 64 << 20, 65536);
        assert!(ordinary.failed);
        let explicit = Writer::new(Vec::new(), 128 << 20, 1000, false, true).unwrap();
        assert_eq!(&explicit.out[..8], b"PFSTRM03");
        assert!(Writer::new(Vec::new(), 64 << 20, 1000, false, true).is_err());
        assert!(Writer::new(Vec::new(), 128 << 20, 1000, true, true).is_err());
    }

    #[test]
    fn limits_always_leave_room_for_a_terminal_error() {
        for file_limit in [true, false] {
            let mut t = Trace::new(false);
            if file_limit {
                t.events = LIMIT - 1;
            } else {
                t.data.resize(QUEUE - RECORD, 0);
            }
            assert_eq!(t.event(1, 0, 4096, 4096), 0);
            assert!(t.failed);
            assert_eq!(t.probe(), None);
            assert!(t.data.len() <= QUEUE);
            let last = &t.data[t.data.len() - RECORD..];
            assert_eq!(last[8..12], ERROR.to_le_bytes());
        }
    }
}
