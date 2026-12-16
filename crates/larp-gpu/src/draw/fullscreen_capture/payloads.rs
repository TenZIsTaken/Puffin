//! Private PS payloads. The original shader's table readback and the
//! GPU's raw shift table must corroborate the CPU side of every source.
//! A complete set still grants no authority to replace a draw.
use super::*;
use crate::descriptor::host::{grade_bundle::GradeBundle, physical::Lease};

const MAX_BYTES: u64 = 512 << 20;
const MAX_BUFFER: u64 = 16 << 20;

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
    let mut resource_id = |r: &ID3D12Resource| {
        if r.as_raw() == target.as_raw() || (!independent_target && !crate::poolheap::outside_pool(r)) {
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
        let id = resource_id(source)?;
        inputs.push(Input::Buffer(Buffer::plan(source, offset, bytes)?));
        writeln!(report, "physical_cbv[{i}]=[{id}, {offset}, {bytes}]").map_err(|_| "CBV inventory")?;
        total += bytes;
    }
    let mut keep = Vec::with_capacity(slots.len());
    for (i, &slot) in slots.iter().enumerate() {
        let p = heap.physical_srv(slot).ok_or("physical publication missing")?;
        let r = p.owner.resource().ok_or("physical backing missing")?;
        let id = resource_id(r)?;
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
            if bytes <= u64::from(p.shift) || bytes > MAX_BYTES - total || !crate::poolheap::outside_pool(r) {
                return Err("physical raw extent");
            }
            (Input::Buffer(Buffer::plan(r, offset, bytes)?), bytes)
        } else {
            let plan = textures::plan(list, &p, MAX_BYTES - total)?;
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
    barriers::wait(list, barriers::Wait::CopyBefore);
    let observed = probes.into_iter().map(|b| b.record(list)).collect();
    let files = inputs.into_iter().map(|input| match input {
        Input::Buffer(b) => vec![b.record(list)],
        Input::Texture(t) => t.record(list),
    }).collect();
    barriers::wait(list, barriers::Wait::CopyAfter);
    Ok(Payload { report, constants, slots, shifts, observed, files })
}

#[cfg(not(all(windows, not(feature = "diagnostics"))))]
pub(super) fn capture(
    _: &State, _: &HostList, _: &ID3D12Resource, _: [u32; 3], _: &compact::Packet,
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
