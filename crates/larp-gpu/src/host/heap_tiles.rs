//! Opt-in single-dispatch publication of *the existing copy plan*.
//! Only mixed, non-linear heap batches matching the offline workload.
//! No cross-recording addresses, descriptor slots, or plan caches.
#[cfg(test)]
use super::copy_stream;
use super::copy_stream::{Plan, Upload};
use super::{CopyUp, ScatterEntry};
use std::sync::atomic::{AtomicU64, Ordering};
use windows::Win32::Graphics::Direct3D12::*;

const MAX_ROWS: usize = 2048;
// One mapped allocation. Each partition has a separate FINISHED watermark.
pub(super) const STRIDE: u64 = (MAX_ROWS * std::mem::size_of::<ScatterEntry>()) as u64;
pub(super) const SLOTS: u64 = 8;
const _: () = assert!(STRIDE == 32768);

#[derive(Clone, Copy)]
pub(super) enum Event {
    NoPrelude,
    Ineligible,
    Plan,
    Unavailable,
    Full,
    Issued,
    Bytes,
    PendingPair,
}

static EVENTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

pub(super) fn note(event: Event, value: u64) {
    if super::close_timings() {
        EVENTS[event as usize].fetch_add(value, Ordering::Relaxed);
    }
}

pub(super) fn report(frames: usize) {
    let [
        no_prelude,
        ineligible,
        declined_plan,
        unavailable,
        full,
        issued,
        bytes,
        pending_pair,
    ] = EVENTS.each_ref().map(|v| v.swap(0, Ordering::Relaxed));
    tracing::info!(
        frames,
        no_prelude,
        ineligible,
        declined_plan,
        unavailable,
        full,
        issued,
        bytes,
        pending_pair,
        "tiled heap publication"
    );
}

pub(super) fn slot_offsets(need: u64, pending: usize) -> Option<[u64; SLOTS as usize]> {
    (pending == 0 && (1..=STRIDE).contains(&need))
        .then(|| std::array::from_fn(|slot| slot as u64 * STRIDE))
}
const CHUNK: u64 = 16 * 1024;
pub(super) const SOURCE: &str = include_str!("heap_tiles.hlsl");

// Reject any other FXC emission until it has its own device checks.
pub(super) fn matches_kernel(bytes: &[u8]) -> bool {
    blake3::hash(bytes).to_hex().as_str()
        == "2091409a2ba18c153b6791bfd6c4428468066945e31c00485c6dfeeb3c426e99"
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "requires the device-checked Windows runtime shader compiler"]
fn checked_shader_identity() {
    use windows::core::s;
    let mut code = super::compile(SOURCE, s!("main"), s!("cs_5_1")).unwrap();
    if let Some(out) = std::env::var_os("LARP_TEST_TILE_OBJECT") {
        use std::io::Write;
        std::fs::File::create_new(out)
            .unwrap()
            .write_all(&code)
            .unwrap();
    }
    assert!(
        matches_kernel(&code),
        "unexpected shader {}",
        blake3::hash(&code)
    );
    code[5] ^= 1;
    assert!(!matches_kernel(&code));
}

pub(super) struct Packed {
    entries: Vec<ScatterEntry>,
    indices: [usize; 4],
    tiny: u32,
    pub(super) copies: u64,
    pub(super) bytes: u64,
}

impl Packed {
    fn has_bulk(&self) -> bool {
        self.count() > self.tiny as usize
    }

    fn groups(&self) -> u32 {
        self.tiny.div_ceil(4) + 4 * (self.entries.len() as u32 - self.tiny)
    }

    pub(super) fn count(&self) -> usize {
        self.entries.len()
    }
}

// Two passes over the same immutable projection. Count and bound every
// record first. Split large ranges only *after* the tiny/bulk decision.
// A short suffix of a long range is dispatched by the bulk path.
fn gather(plan: &Plan, upload: impl Fn(usize) -> Upload) -> Option<Packed> {
    let Plan::Spans(_) = plan else { return None };
    let mut ranks = [0usize; 4];
    let mut indices = [0usize; 4];
    let mut dest = None;
    let (mut tiny, mut rows, mut bytes, mut copies) = (0usize, 0usize, 0u64, 0u64);
    let mut invalid = false;
    plan.emit(&upload, |index, at, offset, len| {
        if invalid {
            return;
        }
        let source = upload(index);
        if source.from == 0
            || source.to == 0
            || source.from == source.to
            || *dest.get_or_insert(source.to) != source.to
            || len == 0
            || (at | offset | len) & 3 != 0
            || at.saturating_add(len) > u64::from(u32::MAX)
            || offset.saturating_add(len) > u64::from(u32::MAX)
        {
            invalid = true;
            return;
        }
        if rows == 0 {
            indices.fill(index);
        }
        if !ranks.contains(&source.from) {
            let Some(rank) = ranks.iter().position(|&id| id == 0) else {
                invalid = true;
                return;
            };
            ranks[rank] = source.from;
            indices[rank] = index;
        }
        tiny += usize::from(len <= 256);
        rows += len.div_ceil(CHUNK) as usize;
        invalid = rows > MAX_ROWS;
        bytes += len;
        copies += 1;
    });
    if invalid || tiny < 64 || rows > MAX_ROWS {
        return None;
    }
    let mut entries = Vec::new();
    entries.try_reserve_exact(rows).ok()?;
    entries.resize(
        rows,
        ScatterEntry {
            src_off: 0,
            dst_off: 0,
            len_dw: 0,
            _pad: 0,
        },
    );
    let (mut small, mut bulk) = (0, tiny);
    plan.emit(&upload, |index, at, offset, len| {
        let source = upload(index);
        let rank = ranks
            .iter()
            .position(|&id| id == source.from)
            .expect("immutable upload plan");
        let cursor = if len <= 256 { &mut small } else { &mut bulk };
        let mut done = 0;
        while done < len {
            let chunk = (len - done).min(CHUNK);
            entries[*cursor] = ScatterEntry {
                src_off: (offset + done) as u32,
                dst_off: (at + done) as u32,
                len_dw: (chunk / 4) as u32,
                _pad: 1 + rank as u32,
            };
            *cursor += 1;
            done += chunk;
        }
    });
    if small != tiny || bulk != rows {
        return None;
    }
    Some(Packed {
        entries,
        indices,
        tiny: tiny as u32,
        copies,
        bytes,
    })
}

pub(super) fn prepare(plan: &Plan, copies: &[CopyUp<&ID3D12Resource>]) -> Option<Packed> {
    let packet = gather(plan, |i| copies[i].upload())?;
    if !packet.has_bulk() {
        return None;
    }
    let dst = copies[0].to;
    // SAFETY: caller holds every staging buffer and the destination for
    // the duration of this recording. Bounds refer to the actual resources.
    let dest = unsafe { dst.GetDesc() };
    if dest.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER
        || !dest
            .Flags
            .contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
    {
        return None;
    }
    let mut widths = [0; 4];
    for (rank, &index) in packet.indices.iter().enumerate() {
        // SAFETY: as above. All unused ranks repeat the first valid source.
        let desc = unsafe { copies[index].from.GetDesc() };
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER
            || desc
                .Flags
                .contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
        {
            return None;
        }
        widths[rank] = desc.Width;
    }
    // Root SRVs have no view bounds. Even though the pinned shader
    // branches on each rank before Load/Load4, never require any source
    // binding to tolerate an out-of-range address for a different rank.
    let narrowest = widths.into_iter().min()?;
    for e in &packet.entries {
        let len = u64::from(e.len_dw) * 4;
        if !(1..=4).contains(&e._pad)
            || u64::from(e.src_off) + len > narrowest
            || u64::from(e.dst_off) + len > dest.Width
        {
            return None;
        }
    }
    Some(packet)
}

// Only used with the matching seven-parameter root signature. The caller
// owns the exact copies used in prepare, a writable entry range of count()
// rows and a fenced list with t0 bound. The existing submit path owns both
// resource state transitions, aliasing barrier, signal and retirement.
pub(super) unsafe fn record(
    packet: &Packed,
    list: &ID3D12GraphicsCommandList,
    copies: &[CopyUp<&ID3D12Resource>],
    data: *mut u8,
) {
    let constants = [packet.tiny, packet.entries.len() as u32 - packet.tiny];
    // SAFETY: see above. Source data is read-only across the dispatch.
    unsafe {
        std::ptr::copy_nonoverlapping(
            packet.entries.as_ptr(),
            data.cast::<ScatterEntry>(),
            packet.entries.len(),
        );
        list.SetComputeRoot32BitConstants(0, 2, constants.as_ptr().cast(), 0);
        for (rank, &index) in packet.indices.iter().enumerate() {
            list.SetComputeRootShaderResourceView(
                2 + rank as u32,
                copies[index].from.GetGPUVirtualAddress(),
            );
        }
        list.SetComputeRootUnorderedAccessView(6, copies[0].to.GetGPUVirtualAddress());
        list.Dispatch(packet.groups(), 1, 1);
    }
}

#[cfg(test)]
mod tests;
