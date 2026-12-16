//! Count the one-argument host signatures at the physical ExecuteIndirect
//! boundary. Arguments, count buffers and group dimensions remain opaque.
//! Never feed an indirect observation into the direct packet estimator.
use super::{Chunk, Cut, Pair, Pending, Row, plan::REASONS, stamp};
#[cfg(all(windows, not(feature = "diagnostics")))]
use super::{ARMED, COMMAND, HostList, HostPipeline, Relaxed, State};

#[cfg(test)]
mod tests;

const MESH: usize = 3;
const KINDS: usize = 5;
const SINGLE: usize = 0;
const TREATMENTS: usize = 7;
const FAMILIES: usize = 16;

fn kind(arg: u32) -> usize {
    match arg {
        0 => 0,
        1 => 1,
        2 => 2,
        10 => MESH,
        _ => 4,
    }
}

#[derive(Copy, Clone)]
struct Layout {
    original: (u32, u32, u32),
    execution: (u32, u32),
    signature: (u32, u32),
    counted: bool,
    rewritten: bool,
    parts: bool,
    single_bind: bool,
    bytes: u64,
    offset: u64,
}

impl Layout {
    // Caller supplied the real MeshBind. Cross-check its narrow physical
    // shape independently before enabling even the *observation* of roots.
    fn treatment(self) -> usize {
        let (k, stride, max) = self.original;
        if self.rewritten || self.parts || k != 10 || self.execution != (k, stride)
            || self.signature != self.execution
        {
            1
        } else if self.counted {
            2
        } else if max != 1 {
            3
        } else if stride != 12 {
            4
        } else if self.bytes != 12 || self.offset % 4 != 0 || self.offset.checked_add(12).is_none() {
            5
        } else if !self.single_bind {
            6
        } else {
            SINGLE
        }
    }
}

#[derive(Clone, Copy)]
struct Address {
    signature: usize,
    buffer: usize,
    offset: u64,
}

pub(super) struct Physical {
    layout: Layout,
    address: Address,
    pair: Option<Pair>,
    sibling: bool,
    ordinary: (usize, usize),
}

impl Physical {
    pub(super) fn needs_roots(&self) -> bool {
        self.sibling && self.pair.is_some() && self.layout.treatment() == SINGLE
    }
}

#[cfg(all(windows, not(feature = "diagnostics")))]
#[inline]
pub(in crate::draw) fn armed() -> bool {
    ARMED.load(Relaxed)
}

#[cfg(all(windows, not(feature = "diagnostics")))]
fn pair_of(p: &HostPipeline) -> Option<Pair> {
    fn hash(value: &str) -> Option<[u8; 16]> {
        let key = <[u8; 16]>::try_from(value.as_bytes()).ok()?;
        key.iter().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()).then_some(key)
    }
    match p.stages.as_slice() {
        [m, px] if m.shader.stage == "mesh" && px.shader.stage == "pixel" => {
            Some(Pair(hash(&m.shader.hash)?, hash(&px.shader.hash)?))
        }
        [m] if m.shader.stage == "mesh" => Some(Pair(hash(&m.shader.hash)?, [b'-'; 16])),
        _ => None,
    }
}

// No COM calls to inspect resources. Keep identities local to a thin chunk
// where the original state and submitted argument resources are still held.
#[cfg(all(windows, not(feature = "diagnostics")))]
#[allow(clippy::too_many_arguments)]
pub(in crate::draw) fn declare(
    s: &State,
    p: &HostPipeline,
    original: (u32, u32, u32),
    execution: (u32, u32),
    binding: crate::draw::MeshBind,
    counted: bool,
    rewritten: bool,
    parts: bool,
    bytes: u64,
    buffer: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    offset: u64,
) -> bool {
    use windows::core::Interface;
    COMMAND.with_borrow_mut(|slot| {
        let Some(pending) = slot else { return false };
        let Some(sig) = &s.last_sig.2 else {
            pending.invalid = true;
            return false;
        };
        if pending.x != 0 || pending.physical.is_some() || pending.drawn {
            pending.invalid = true;
            return false;
        }
        pending.physical = Some(Physical {
            layout: Layout {
                original,
                execution,
                signature: (s.last_sig.0, s.last_sig.1),
                counted,
                rewritten,
                parts,
                single_bind: binding == crate::draw::MeshBind::SingleIndirect,
                bytes,
                offset,
            },
            address: Address {
                signature: sig.0.as_raw() as usize,
                buffer: buffer.as_raw() as usize,
                offset,
            },
            pair: if p.mesh && !p.compute { pair_of(p) } else { None },
            sibling: p.batch.is_some(),
            ordinary: (p.pso.as_raw() as usize, p.root.as_raw() as usize),
        });
        true
    })
}

#[cfg(all(windows, not(feature = "diagnostics")))]
pub(in crate::draw) fn issued(s: &State, list: &HostList) {
    use windows::core::Interface;
    COMMAND.with_borrow_mut(|slot| {
        let Some(pending) = slot else { return };
        let Some(call) = &pending.physical else {
            pending.invalid = true;
            return;
        };
        if call.layout.signature != (s.last_sig.0, s.last_sig.1)
            || s.last_sig.2.as_ref().map(|sig| sig.0.as_raw() as usize) != Some(call.address.signature)
        {
            pending.invalid = true;
        }
        if call.needs_roots() && call.ordinary != (s.host_pipeline, s.host_roots[0]) {
            pending.row = Err(Cut::Identity);
        }
    });
    // The same identity, work, epoch, query and target receipts as direct
    // draws. This is reached only *after* the one call or entire split loop.
    super::drawn(s, list, 0);
}

pub(super) struct Previous {
    row: Row,
    address: Address,
}

#[derive(Default, Clone)]
struct Profile {
    calls: u64,
    single: u64,
    siblings: u64,
    rows: u64,
    attempts: u64,
    setters: u64,
    // First four buckets have identical MS words, last four changed.
    adjacency: [u64; 8],
}

impl Profile {
    fn merge(&mut self, other: &Self) {
        self.calls += other.calls;
        self.single += other.single;
        self.siblings += other.siblings;
        self.rows += other.rows;
        self.attempts += other.attempts;
        self.setters += other.setters;
        add(&mut self.adjacency, &other.adjacency);
    }
}

fn add<const N: usize>(dest: &mut [u64; N], src: &[u64; N]) {
    for (a, b) in dest.iter_mut().zip(src) {
        *a += *b;
    }
}

#[derive(Default)]
pub(super) struct Counts {
    status: [u64; 5],
    original: [u64; KINDS],
    issued: [u64; KINDS],
    treatment: [u64; TREATMENTS],
    // Cap rows [zero, one, many] x count columns [absent, present].
    caps: [u64; 6],
    stride: [u64; 3],
    refused: [u64; REASONS],
    gaps: [u64; REASONS],
    starts: u64,
    all: Profile,
    unprofiled: Profile,
    // Separate capacities keep widespread unrelated pairs from displacing
    // the selected plan. Overflow is exact in aggregate, never a new pair.
    profiles: [Vec<(Pair, Profile)>; 2],
}

impl Counts {
    fn profile(&mut self, pair: Option<Pair>, sibling: bool) -> &mut Profile {
        let Some(pair) = pair else { return &mut self.unprofiled };
        let entries = &mut self.profiles[usize::from(sibling)];
        if let Some(i) = entries.iter().position(|(key, _)| key == &pair) {
            return &mut entries[i].1;
        }
        if entries.len() == FAMILIES {
            return &mut self.unprofiled;
        }
        let i = entries.len();
        entries.push((pair, Profile::default()));
        &mut entries[i].1
    }

    pub(super) fn merge(&mut self, other: &Self) {
        add(&mut self.status, &other.status);
        add(&mut self.original, &other.original);
        add(&mut self.issued, &other.issued);
        add(&mut self.treatment, &other.treatment);
        add(&mut self.caps, &other.caps);
        add(&mut self.stride, &other.stride);
        add(&mut self.refused, &other.refused);
        add(&mut self.gaps, &other.gaps);
        self.starts += other.starts;
        self.all.merge(&other.all);
        self.unprofiled.merge(&other.unprofiled);
        for (index, entries) in other.profiles.iter().enumerate() {
            for (pair, profile) in entries {
                self.profile(Some(*pair), index != 0).merge(profile);
            }
        }
    }

    pub(super) fn report(&self, end: u64, steps: u64) {
        let all = &self.all;
        let profiles = self.profiles.each_ref().map(Vec::len);
        // The direct reader rejects *any* unknown line whose tracing target
        // contains "larp_gpu::draw::mesh_runs", including child modules.
        tracing::info!(target: "larp_gpu::draw::indirect_census",
            end, steps, status=?self.status, original=?self.original,
            issued=?self.issued, treatment=?self.treatment, caps=?self.caps, stride=?self.stride,
            refused=?self.refused, gaps=?self.gaps,
            mesh=all.calls, single=all.single, siblings=all.siblings, rows=all.rows,
            attempts=all.attempts, setters=all.setters, starts=self.starts, adjacency=?all.adjacency,
            profiles=?profiles, unprofiled=self.unprofiled.calls, unprofiled_rows=self.unprofiled.rows,
            "indirect signature census");
        for (sibling, entries) in self.profiles.iter().enumerate() {
            for (Pair(ms, ps), p) in entries {
                tracing::info!(target: "larp_gpu::draw::indirect_census",
                    end, sibling, ms=std::str::from_utf8(ms).unwrap_or("?"),
                    ps=std::str::from_utf8(ps).unwrap_or("?"), mesh=p.calls, single=p.single,
                    rows=p.rows, attempts=p.attempts, setters=p.setters, adjacency=?p.adjacency,
                    "indirect signature pair");
            }
        }
    }
}

// Compare argument ranges only after the ordinary state checks. Numerical
// adjacency without a common resource and signature is never sufficient.
fn edge(prev: &Previous, row: &Row, address: Address) -> Result<usize, Cut> {
    if prev.address.signature != address.signature {
        return Err(Cut::Identity);
    }
    if let Some(reason) = row.gap(&prev.row) {
        return Err(reason);
    }
    let location = if prev.address.buffer != address.buffer {
        3
    } else if prev.address.offset.checked_add(12) == Some(address.offset) {
        0
    } else if prev.address.offset == address.offset {
        1
    } else {
        2
    };
    let changed = row.roots.ms_words() != prev.row.roots.ms_words();
    Ok(location + usize::from(changed) * 4)
}

pub(super) fn finish(chunk: &mut Chunk, command: Option<&mut Pending>, abandoned: bool) {
    finish_at(chunk, command, abandoned, stamp);
}

fn finish_at(
    chunk: &mut Chunk,
    command: Option<&mut Pending>,
    abandoned: bool,
    current: impl FnOnce() -> [u64; 4],
) {
    let previous = chunk.previous_indirect.take();
    let totals = &mut chunk.totals.indirect;
    let status = if abandoned {
        0
    } else {
        match command.as_ref() {
            None => 1,
            Some(p) if p.invalid || p.x != 0 => 1,
            Some(p) if p.physical.is_none() => 2,
            Some(p) if !p.drawn => 3,
            _ => 4,
        }
    };
    totals.status[status] += 1;
    if status != 4 {
        return;
    }
    let Some(Pending { physical: Some(call), row, work, .. }) = command else { return };
    let layout = call.layout;
    totals.original[kind(layout.original.0)] += 1;
    let issued = kind(layout.signature.0);
    totals.issued[issued] += if layout.parts { u64::from(crate::indirect::SPLIT) } else { 1 };
    if issued != MESH {
        return;
    }
    let treatment = layout.treatment();
    totals.treatment[treatment] += 1;
    totals.caps[layout.original.2.min(2) as usize * 2 + usize::from(layout.counted)] += 1;
    totals.stride[match layout.signature.1 { 12 => 0, 16 => 1, _ => 2 }] += 1;
    let mut profile = Profile {
        calls: 1,
        single: u64::from(treatment == SINGLE),
        siblings: u64::from(call.sibling),
        ..Default::default()
    };
    if treatment == SINGLE {
        let accepted = (|| {
            if !call.sibling {
                return Err(Cut::NoBatch);
            }
            let pair = call.pair.ok_or(Cut::Layout)?;
            let row = std::mem::replace(row, Err(Cut::Missing))?;
            if row.pair != pair || row.x != 0 {
                return Err(Cut::Identity);
            }
            if *work != 1 {
                return Err(Cut::Preparation);
            }
            if row.hazard.global != current() {
                return Err(Cut::Hazard);
            }
            Ok(row)
        })();
        match accepted {
            Err(cut) => totals.refused[cut as usize] += 1,
            Ok(row) => {
                profile.rows = 1;
                profile.attempts = u64::from(row.roots.attempts);
                profile.setters = u64::from(row.roots.setters);
                match previous {
                    None => totals.starts += 1,
                    Some(prior) => match edge(&prior, &row, call.address) {
                        Ok(bin) => profile.adjacency[bin] += 1,
                        Err(reason) => totals.gaps[reason as usize] += 1,
                    },
                }
                chunk.previous_indirect = Some(Previous { row, address: call.address });
            }
        }
    }
    totals.all.merge(&profile);
    totals.profile(call.pair, call.sibling).merge(&profile);
}
