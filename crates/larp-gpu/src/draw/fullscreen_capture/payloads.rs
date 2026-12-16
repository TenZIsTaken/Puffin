//! Private PS payloads. The original shader's table readback and the
//! GPU's raw shift table must corroborate the CPU side of every source.
//! A complete set still grants no authority to replace a draw.
use super::*;
use crate::descriptor::host::{grade_bundle::GradeBundle, physical::Lease};

const MAX_BYTES: u64 = 512 << 20;
const MAX_BUFFER: u64 = 16 << 20;

/// POOL_OWNER is also used to keep an append-only ownedslab heap alive.
/// Its presence alone never proves a disjoint range. Obtain the Placed
/// witness from the exact live Shadow that published this view (or IA /
/// b128 binding), never by matching a VA or scanning neighboring buffers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Slab {
    logical: u64,
    heap: [u32; 4],
}

impl Slab {
    fn origin(outside: bool, shared: Option<bool>) -> Result<Option<bool>, &'static str> {
        match (outside, shared) {
            (true, None) => Ok(None),
            (false, Some(shared)) => Ok(Some(shared)),
            _ => Err("alias-pool or unproven buffer placement"),
        }
    }

    fn checked(
        shared: bool, logical: u64, desc: D3D12_RESOURCE_DESC,
        properties: D3D12_HEAP_PROPERTIES, flags: D3D12_HEAP_FLAGS,
    ) -> Option<Self> {
        // ownedslab::make and ::fit create a never-reused range of
        // whole 64 KiB tiles. A recyclable upload tile, committed buffer
        // or arbitrary CUSTOM placement cannot provide this witness.
        let expected = if shared {
            (D3D12_HEAP_TYPE_CUSTOM, D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, D3D12_MEMORY_POOL_L0)
        } else {
            (D3D12_HEAP_TYPE_DEFAULT, D3D12_CPU_PAGE_PROPERTY_UNKNOWN, D3D12_MEMORY_POOL_UNKNOWN)
        };
        if logical == 0 || logical > 1 << 20
            || desc.Width != logical.next_multiple_of(1 << 16)
            || desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER
            || desc.Height != 1 || desc.DepthOrArraySize != 1 || desc.MipLevels != 1
            || desc.Format.0 != 0 || desc.Layout != D3D12_TEXTURE_LAYOUT_ROW_MAJOR
            || desc.SampleDesc.Count != 1 || desc.SampleDesc.Quality != 0
            || desc.Flags != D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
            || (properties.Type, properties.CPUPageProperty, properties.MemoryPoolPreference) != expected
            || flags != D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS
        {
            return None;
        }
        Some(Self { logical, heap: [properties.Type.0 as u32, properties.CPUPageProperty.0 as u32,
            properties.MemoryPoolPreference.0 as u32, flags.0 as u32] })
    }

    pub(super) fn of(shadow: &crate::shadow::Shadow) -> Result<Option<Self>, &'static str> {
        let resource = &shadow.buffer;
        let outside = crate::poolheap::outside_pool(resource);
        let Some(shared) = Self::origin(outside, shadow.capture_slab())? else {
            return Ok(None);
        };
        let mut heap = D3D12_HEAP_PROPERTIES::default();
        let mut flags = D3D12_HEAP_FLAGS::default();
        // SAFETY: the owning Shadow holds this resource and its Placed
        // token while the ordinary list and diagnostic retain it.
        let (d, gpu) = unsafe {
            resource.GetHeapProperties(Some(&mut heap), Some(&mut flags))
                .map_err(|_| "ownedslab heap query")?;
            (resource.GetDesc(), resource.GetGPUVirtualAddress())
        };
        let (start, len) = shadow.span();
        if start.checked_add(len).is_none() || gpu == 0
            || !gpu.is_multiple_of(1 << 16) || gpu != shadow.gpu(start)
            || gpu.checked_add(d.Width).is_none()
        {
            return Err("ownedslab resource identity");
        }
        Self::checked(shared, len, d, heap, flags).map(Some).ok_or("ownedslab properties or extent")
    }

    pub(super) fn covers(self, start: u64, bytes: u64) -> bool {
        bytes != 0 && start.checked_add(bytes).is_some_and(|end| end <= self.logical)
    }

    pub(super) fn describe(self, id: usize) -> [u64; 6] {
        let [ty, page, pool, flags] = self.heap.map(u64::from);
        [id as u64, self.logical, ty, page, pool, flags]
    }
}

fn slab_read(slab: Slab, lane: usize, offset: u64, bytes: u64, shift: u32) -> bool {
    // The physical SRV may extend into zeroed private placement padding
    // (typed views have VIEW_SLACK). Every shader byte must also be
    // inside the logical Shadow. Lane is zero-based after the three CBVs.
    let need = match lane {
        0 => 4, 1 => 1524, 2 => 56,
        17 if shift == 0 => 16,
        20 if shift == 0 => 32,
        _ => return false,
    };
    let end = u64::from(shift) + need;
    matches!(shift, 0 | 4 | 8 | 12) && end <= bytes && slab.covers(offset, end)
}

struct Buffer {
    source: ID3D12Resource,
    offset: u64,
    bytes: u64,
    output: Copy,
}

impl Buffer {
    fn plan(source: &ID3D12Resource, offset: u64, bytes: u64) -> Result<Self, &'static str> {
        // SAFETY: caller holds a live binding through capture.
        let d = unsafe { source.GetDesc() };
        if d.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || bytes == 0 || bytes > MAX_BUFFER
            || offset.checked_add(bytes).is_none_or(|end| end > d.Width)
        {
            return Err("physical buffer extent");
        }
        let row = bytes as usize;
        let buffer = readback(bytes).ok_or("physical buffer readback")?;
        Ok(Self {
            source: source.clone(), offset, bytes,
            output: Copy { buffer, row, pitch: row, rows: 1 },
        })
    }

    fn record(self, list: &HostList) -> Copy {
        list.keep(&self.source);
        list.keep(&self.output.buffer);
        // SAFETY: both extents checked above. Private COPY_DEST and
        // immutable read ranges, enclosed in the two global copy waits.
        unsafe {
            list.list.CopyBufferRegion(&self.output.buffer, 0, &self.source, self.offset, self.bytes);
        }
        self.output
    }
}

fn span(view: [u32; 10], raw: bool) -> Option<(u64, u64)> {
    if view[1] != 1 || view[3] != 0 || view[6] == 0 || view[7] != 0 || view[9] != 0 {
        return None;
    }
    let width = match (raw, view[0], view[8]) {
        (true, 39, 1) => 4, // R32_TYPELESS, RAW
        (false, 2, 0) => 16, // R32G32B32A32_FLOAT
        _ => return None,
    };
    let first = u64::from(view[4]) | (u64::from(view[5]) << 32);
    Some((first.checked_mul(width)?, u64::from(view[6]).checked_mul(width)?))
}

enum Input {
    Buffer(Buffer),
    Texture(textures::Plan),
}

pub(super) struct Payload {
    report: String,
    constants: [u32; 3],
    slots: [u32; 23],
    shifts: [u32; 3],
    observed: Vec<Copy>,
    files: Vec<Vec<Copy>>,
}

#[cfg(all(windows, not(feature = "diagnostics")))]
pub(super) fn capture(
    state: &State, list: &HostList, target: &ID3D12Resource,
    constants: [u32; 3], packet: &compact::Packet,
    prelude: &mut textures::Prelude,
) -> Result<Payload, &'static str> {
    let (heap, slots) = bundle::sources(state, list, packet)?;
    let shifts = GradeBundle::inspect(&heap, state.record_view_heap, &slots)?;
    let cbvs = twin::constants(state).ok_or("physical constant view")?;
    if cbvs.each_ref().map(|v| v.word) != constants {
        return Err("physical constants changed");
    }
    let table = heap.shifts_buffer().ok_or("physical shift buffer")?;
    let mut probes = Vec::with_capacity(3);
    for slot in packet.shifts() {
        probes.push(Buffer::plan(table, u64::from(slot) * 4, 4)?);
    }
    let mut inputs = Vec::with_capacity(26);
    let mut report = String::new();
    let mut total = 12u64;
    let mut resources = Vec::new();
    let independent_target = crate::poolheap::outside_pool(target);
    // Intern actual, simultaneously live COM identities within the capture.
    // No address from the process is needed to join two captured views.
    let mut resource_id = |r: &ID3D12Resource, slab: Option<Slab>| {
        if r.as_raw() == target.as_raw()
            || (!independent_target && slab.is_none() && !crate::poolheap::outside_pool(r))
        {
            return Err("physical target alias");
        }
        if let Some(i) = resources.iter().position(|&id| id == r.as_raw()) {
            return Ok(i);
        }
        let i = resources.len();
        resources.push(r.as_raw());
        Ok(i)
    };
    for (i, (c, bytes)) in cbvs.iter().zip(twin::PADDED).enumerate() {
        let offset = c.shadow.offset_in(c.address).ok_or("physical constant address")?;
        let source = &c.shadow.buffer;
        let id = resource_id(source, None)?;
        inputs.push(Input::Buffer(Buffer::plan(source, offset, bytes)?));
        writeln!(report, "physical_cbv[{i}]=[{id}, {offset}, {bytes}]").map_err(|_| "CBV inventory")?;
        total += bytes;
    }
    let mut keep = Vec::with_capacity(slots.len());
    for (i, &slot) in slots.iter().enumerate() {
        let p = heap.physical_srv(slot).ok_or("physical publication missing")?;
        let r = p.owner.resource().ok_or("physical backing missing")?;
        // Lease::Buffer::resource is exactly shadow.buffer. A marker on
        // a texture or another alias-pool buffer has no such exemption.
        let slab = match &p.owner {
            Lease::Buffer(s) => Slab::of(s).inspect_err(|reason| {
                tracing::warn!(srv = i, input = i + 3, reason = *reason, "fullscreen buffer placement refused");
            })?,
            _ => None,
        };
        let id = resource_id(r, slab)?;
        if p.shift != shifts.get(i).copied().unwrap_or(0) {
            return Err("physical shift changed");
        }
        // SAFETY: the weak owner was upgraded and the exact resource checked.
        let d = unsafe { r.GetDesc() };
        let spec = [u64::from(slot), p.generation, id as u64, u64::from(p.shift),
            d.Dimension.0 as u64, d.Width, u64::from(d.Height), u64::from(d.DepthOrArraySize),
            u64::from(d.MipLevels), d.Format.0 as u64, u64::from(d.SampleDesc.Count),
            u64::from(d.SampleDesc.Quality), d.Layout.0 as u64, d.Flags.0 as u64];
        writeln!(report, "physical_srv[{i}]={spec:?}\nphysical_view[{i}]={:?}", p.view)
            .map_err(|_| "SRV inventory")?;
        let (plan, bytes) = if matches!(p.owner, Lease::Buffer(_)) {
            let (offset, bytes) = span(p.view, i < 3).ok_or("physical buffer format")?;
            if bytes <= u64::from(p.shift) || bytes > MAX_BYTES - total {
                return Err("physical raw extent");
            }
            if let Some(slab) = slab {
                if !slab_read(slab, i, offset, bytes, p.shift) {
                    tracing::warn!(srv = i, input = i + 3, "fullscreen ownedslab shader range refused");
                    return Err("ownedslab shader extent");
                }
                writeln!(report, "physical_slab[{i}]={:?}", slab.describe(id)).map_err(|_| "slab inventory")?;
            }
            (Input::Buffer(Buffer::plan(r, offset, bytes)?), bytes)
        } else {
            let plan = textures::plan(list, &p, MAX_BYTES - total, i + 3).inspect_err(|reason| {
                tracing::warn!(srv = i, input = i + 3, reason = *reason, "fullscreen texture planning refused");
            })?;
            let bytes = plan.bytes();
            (Input::Texture(plan), bytes)
        };
        total = total.checked_add(bytes).filter(|&n| n <= MAX_BYTES).ok_or("physical capture cap")?;
        inputs.push(plan);
        keep.push(p);
    }
    // Original program ownership holds these slots immutable. Require
    // matching physical generations after planning, before any copies.
    for (&slot, p) in slots.iter().zip(&keep) {
        if heap.physical_srv(slot).is_none_or(|q| q.generation != p.generation) {
            return Err("physical publication changed");
        }
    }
    // Keep the publication owners, in particular every Placed token,
    // beyond this function and any failed later step until recording
    // retirement. Buffer::record also retains each exact COM resource.
    list.hold(Box::new(keep));
    barriers::wait(list, barriers::Wait::CopyBefore);
    let observed = probes.into_iter().map(|b| b.record(list)).collect();
    let files = inputs.into_iter().map(|input| match input {
        Input::Buffer(b) => vec![b.record(list)],
        Input::Texture(t) => t.record(list, prelude),
    }).collect::<Vec<_>>();
    barriers::wait(list, barriers::Wait::CopyAfter);
    if files.iter().any(Vec::is_empty) {
        return Err("texture proof changed before physical copy");
    }
    Ok(Payload { report, constants, slots, shifts, observed, files })
}

#[cfg(not(all(windows, not(feature = "diagnostics"))))]
pub(super) fn capture(
    _: &State, _: &HostList, _: &ID3D12Resource, _: [u32; 3], _: &compact::Packet,
    _: &mut textures::Prelude,
) -> Result<Payload, &'static str> {
    Err("native replay required")
}

fn corroborated(
    constants: &[u32; 3], slots: &[u32; 23], shifts: &[u32; 3], table: &[u32], raw: &[u8],
) -> bool {
    table.len() == 26 && &table[..3] == constants && &table[3..] == slots
        && raw.len() == 12 && raw.chunks_exact(4).zip(shifts).all(|(bytes, s)| {
            matches!(s, 0 | 4 | 8 | 12) && bytes == s.to_le_bytes()
        })
}

impl Payload {
    pub(super) fn save(self, path: &Path, report: &mut String, words: &[u32]) -> io::Result<()> {
        let mut raw = Vec::with_capacity(12);
        for probe in self.observed {
            probe.write(&mut raw)?;
        }
        if !corroborated(&self.constants, &self.slots, &self.shifts, words, &raw) || self.files.len() != 26 {
            return Err(io::Error::other("physical GPU bindings differ from captured inputs"));
        }
        report.push_str(&self.report);
        writeln!(report, "physical_gpu_shifts={:?}", self.shifts).map_err(io::Error::other)?;
        for (i, files) in self.files.into_iter().enumerate() {
            if files.is_empty() { return Err(io::Error::other("empty physical input")); }
            for (j, payload) in files.into_iter().enumerate() {
                let file = std::fs::File::create_new(path.join(format!("ps_{i:02}_{j:03}.bin")))?;
                let (row, rows) = (payload.row, payload.rows);
                let digest = payload.write(file)?;
                writeln!(report, "physical_file[{i},{j}]={row},{rows},{digest}").map_err(io::Error::other)?;
            }
        }
        report.push_str("physical_ps=bindings_and_payloads_v1\n");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slab_marker_without_a_placed_token_never_authorizes_an_alias() {
        assert_eq!(Slab::origin(true, None), Ok(None));
        assert!(Slab::origin(false, None).is_err());
        for shared in [false, true] {
            assert!(Slab::origin(true, Some(shared)).is_err());
            assert_eq!(Slab::origin(false, Some(shared)), Ok(Some(shared)));
        }
        let d = crate::poolheap::buffer_desc(65536);
        let card = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let cpu = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM, CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0, ..Default::default()
        };
        let flags = D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS;
        for (shared, heap, words) in [
            (true, cpu, [2, 257, 4, 3, 1, 192]),
            (false, card, [2, 257, 1, 0, 0, 192]),
        ] {
            let proof = Slab::checked(shared, 257, d, heap, flags).unwrap();
            assert_eq!(proof.describe(2), words);
            assert!(Slab::checked(!shared, 257, d, heap, flags).is_none());
            assert!(Slab::checked(shared, 257, d, heap, D3D12_HEAP_FLAG_NONE).is_none());
            for len in [0, 65537, u64::MAX] {
                assert!(Slab::checked(shared, len, d, heap, flags).is_none());
            }
            for bad in [
                D3D12_RESOURCE_DESC { Width: 257, ..d },
                D3D12_RESOURCE_DESC { Flags: D3D12_RESOURCE_FLAG_NONE, ..d },
                D3D12_RESOURCE_DESC { Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN, ..d },
            ] {
                assert!(Slab::checked(shared, 257, bad, heap, flags).is_none());
            }
        }
        for bad in [
            D3D12_HEAP_PROPERTIES { CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_COMBINE, ..cpu },
            D3D12_HEAP_PROPERTIES { MemoryPoolPreference: D3D12_MEMORY_POOL_L1, ..cpu },
            D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..cpu },
        ] {
            assert!(Slab::checked(true, 257, d, bad, flags).is_none());
        }
    }

    #[test]
    fn each_physical_buffer_load_must_fit_even_if_the_view_has_slack() {
        for (lane, size) in [(0, 4), (1, 1524), (2, 56), (17, 16), (20, 32)] {
            for shift in [0, 4, 8, 12] {
                let need = size + u64::from(shift);
                let proof = Slab { logical: 256 + need, heap: [1, 0, 0, 192] };
                assert_eq!(slab_read(proof, lane, 256, need, shift), lane < 3 || shift == 0);
                assert!(!slab_read(proof, lane, 256, need - 1, shift));
                assert!(!slab_read(proof, lane, 257, need + 4096, shift));
                assert!(!slab_read(proof, lane, u64::MAX, need, shift));
                assert!(!slab_read(proof, lane, 0, 4096, 1));
                assert!(!slab_read(proof, 3, 0, 4096, 0));
            }
        }
    }

    #[test]
    fn compare_all_constants_descriptors_and_gpu_shifts_before_saving() {
        let table: [u32; 26] = std::array::from_fn(|i| i as u32 + 3);
        let shifts = [4u32, 8, 12];
        let raw = shifts.map(u32::to_le_bytes).concat();
        let check = |t: &[u32], r: &[u8]| corroborated(
            table[..3].try_into().unwrap(), table[3..].try_into().unwrap(), &shifts, t, r);
        assert!(check(&table, &raw));
        for i in 0..26 {
            let mut bad = table;
            bad[i] ^= 1;
            assert!(!check(&bad, &raw));
        }
        for i in 0..12 {
            let mut bad = raw.clone();
            bad[i] ^= 1;
            assert!(!check(&table, &bad));
        }
        assert!(!check(&table[..25], &raw));
        assert!(!check(&table, &raw[..11]));
    }

    #[test]
    fn raw_windows_preserve_leading_bias_and_typed_offsets_stay_wide() {
        let mut d = [39, 1, 5768, 0, 4, 1, 69, 0, 1, 0];
        assert_eq!(span(d, true), Some(((1u64 << 34) + 16, 276)));
        assert!(span(d, false).is_none());
        d[0] = 2;
        d[8] = 0;
        assert_eq!(span(d, false), Some(((1u64 << 36) + 64, 1104)));
        d[5] = u32::MAX;
        assert!(span(d, false).is_none());
    }
}
