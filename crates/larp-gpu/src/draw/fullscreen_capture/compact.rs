//! One fourth CBV per private grading draw. The original table SRV is
//! unchanged. No descriptors or texture contents are copied. Keep the raw
//! words unmodified since the shader uses two different clamp limits.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Packet([u32; 24]);

const BYTES: u64 = 24 * 4;
const CAPTURE: u64 = BYTES + 3 * 4;

pub(super) struct Proof {
    pub(super) gpu: u64,
    pub(super) packet: Packet,
    readback: Copy,
}

impl Proof {
    pub(super) fn save(self, report: &mut String) -> io::Result<()> {
        let mut bytes = Vec::with_capacity(CAPTURE as usize);
        self.readback.write(&mut bytes)?;
        let words: Vec<_> = bytes.chunks_exact(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect();
        if bytes.len() != CAPTURE as usize || &words[..24] != self.packet.words()
            || words[24..].iter().any(|&n| !matches!(n, 0 | 4 | 8 | 12))
        {
            return Err(io::Error::other("changed compact binding or invalid raw shift"));
        }
        writeln!(report, "twin_indices={:?}\ntwin_gpu_indices={:?}\nraw_shift_slots={:?}\nraw_shift_bytes={:?}",
            self.packet.words(), &words[..24], self.packet.shifts(), &words[24..]).map_err(io::Error::other)
    }
}

impl Packet {
    #[cfg(test)]
    pub(super) fn test_slots(alpha: u32) -> Self {
        let mut words = std::array::from_fn(|i| i as u32 + 4);
        words[22] = alpha;
        words[23] = 0;
        Self(words)
    }

    pub(super) fn words(&self) -> &[u32; 24] {
        &self.0
    }

    pub(super) fn shifts(&self) -> [u32; 3] {
        let [a, b, c, ..] = self.0;
        [a, b, c].map(|v| v.min(2_097_151))
    }

    pub(super) fn stage(self, list: &HostList, shifts: &ID3D12Resource) -> Option<Proof> {
        // SAFETY: the heap owns the bound CPU-written table for this
        // call. Upload is GENERIC_READ and the GPU-upload buffer starts
        // in COMMON. Only simultaneous read accesses are used here.
        let desc = unsafe { shifts.GetDesc() };
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER
            || self.shifts().iter().any(|&slot| (u64::from(slot) + 1) * 4 > desc.Width)
        {
            return None;
        }
        let (source, offset, gpu, cpu) = list.scratch_view(256)?;
        if gpu == 0 || !gpu.is_multiple_of(256) || cpu.is_null() {
            return None;
        }
        // SAFETY: this live scratch upload exposes its full buffer.
        if unsafe { source.GetGPUVirtualAddress() }.checked_add(offset)? != gpu
            || offset.checked_add(256)? > unsafe { source.GetDesc() }.Width
        {
            return None;
        }
        let buffer = super::readback(CAPTURE)?;
        list.keep(&buffer);
        list.keep(shifts);
        // SAFETY: scratch hands this recording 256 unshared upload bytes
        // until final reset. Use one forward write to write-combined memory.
        let mut block = [0u32; 64];
        block[..24].copy_from_slice(&self.0);
        unsafe { std::ptr::copy_nonoverlapping(block.as_ptr().cast::<u8>(), cpu, 256) };
        // SAFETY: all ranges above are in bounds. Both source allocations
        // are readable by COPY and graphics, the destination is private
        // COPY_DEST, and list ownership lasts through the final submission.
        unsafe {
            list.list.CopyBufferRegion(&buffer, 0, &*source, offset, BYTES);
            for (i, slot) in self.shifts().into_iter().enumerate() {
                list.list.CopyBufferRegion(&buffer, BYTES + i as u64 * 4, shifts, u64::from(slot) * 4, 4);
            }
        }
        let readback = Copy { buffer, row: CAPTURE as usize, pitch: CAPTURE as usize, rows: 1 };
        Some(Proof { gpu, packet: self, readback })
    }
}

#[cfg(all(windows, not(feature = "diagnostics")))]
pub(super) fn observe(
    state: &State,
    list: u64,
    heap: usize,
    chunk: usize,
    bases: [u32; 2],
    capacity: u64,
) -> Option<Packet> {
    let live = state.live.serial();
    if state.unverified_list_view || state.kept_list != list || live == 0
        || state.seen.list != list || state.seen.live != live
    {
        return None;
    }
    project(state, list, heap, chunk, bases, capacity, live)
}

#[cfg(not(all(windows, not(feature = "diagnostics"))))]
pub(super) fn observe(
    _: &State, _: u64, _: usize, _: usize, _: [u32; 2], _: u64,
) -> Option<Packet> {
    None
}

#[cfg(all(windows, not(feature = "diagnostics")))]
fn project(
    state: &State,
    list: u64,
    heap: usize,
    chunk: usize,
    bases: [u32; 2],
    capacity: u64,
    live: u64,
) -> Option<Packet> {
    use crate::pipeline::table_words::{Mirror, gather};
    let starts = &state.scratch.tables.as_deref()?.starts;
    if starts.len() != 2 || heap == 0 || list == 0 || chunk == 0 || live == 0 {
        return None;
    }
    let placed = |slot: u8| {
        let (offset, words) = twin::placed(state, list, heap, chunk, slot, bases[slot as usize], Some(live))?;
        if offset.checked_add((words.len() as u64).checked_mul(4)?)? > capacity {
            return None;
        }
        Some(Mirror { slot, len: words.len(), chunk, offset, words })
    };
    let tables = [placed(0)?, placed(1)?];
    let made = [(0, bases[0]), (1, bases[1])];
    let entries = ENTRIES.map(|(slot, index)| (slot as u8, index));
    let mut words = [0; 24];
    gather::<23>(&entries[3..], &made, chunk, tables, &mut words[..23]).then_some(Packet(words))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_indices_clamp_independently_of_descriptor_indices() {
        let mut p = Packet([0; 24]);
        p.0[..3].copy_from_slice(&[0, 1_000_015, u32::MAX]);
        assert_eq!(p.shifts(), [0, 1_000_015, 2_097_151]);
        assert_eq!(p.words()[2], u32::MAX);
    }

    #[test]
    #[cfg(all(windows, not(feature = "diagnostics")))]
    fn two_tables_must_resolve_every_lane_at_the_original_word() {
        use super::super::super::{At, Placed, Source};
        let mut state = State::default();
        let check = |s: &State| project(s, 10, 2, 31, [1024, 2048], 428, 19);
        let scratch = state.scratch.tables.get_or_insert_with(Default::default);
        scratch.words.extend(900..922);
        scratch.starts.push(Placed { slot: 1, source: Source::Table(At::Slot(1)), len: 43, chunk: 31, offset: 256 });
        scratch.starts.push(Placed { slot: 0, source: Source::Own(0), len: 22, chunk: 31, offset: 128 });
        assert!(check(&state).is_none());
        state.table_slots[0].resize_with(2, Default::default);
        let part = state.part;
        let b = state.built_mut(false, At::Slot(1));
        b.made = true;
        b.list = 10;
        b.part = part;
        b.live = 19;
        b.heap = 2;
        b.chunk = 31;
        b.offset = 256;
        b.words.extend(2000..2043);
        let packet = check(&state).unwrap();
        assert_eq!(packet.0, [
            904, 906, 2003, 2038, 2004, 2036, 921, 2037, 2029, 2039, 2022, 2018,
            2032, 2024, 2035, 2006, 2031, 2000, 2008, 2014, 2001, 2005, 2033, 0,
        ]);
        for (list, heap, chunk, base, cap, live) in [
            (10, 2, 31, 2048, 427, 19),
            (10, 2, 31, 2049, 428, 19),
            (10, 2, 31, 2048, 428, 20),
            (11, 2, 31, 2048, 428, 19),
            (10, 3, 31, 2048, 428, 19),
            (10, 2, 32, 2048, 428, 19),
        ] {
            assert!(project(&state, list, heap, chunk, [1024, base], cap, live).is_none());
        }
        state.scratch.tables.as_mut().unwrap().starts[1].len = 21;
        assert!(check(&state).is_none());
        let a = &mut state.scratch.tables.as_mut().unwrap().starts[1];
        a.len = 22;
        a.offset = 172;
        assert!(project(&state, 10, 2, 31, [1376, 2048], 428, 19).is_none());
    }
}
