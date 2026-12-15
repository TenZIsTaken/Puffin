//! Optional D3D12 pipeline counters inside a sample of the existing timestamp
//! intervals. The readback follows both timestamp copies on direct lists.
//! Begin/EndQuery must stay on the same native list, even for a skipped draw.

use super::{DRAWS, Mark, Sum};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Once, OnceLock};
use windows::Win32::Graphics::Direct3D12::*;

#[cfg(test)]
mod tests;

const STEP: u32 = 16;

#[inline]
pub(crate) fn requested() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("LARP_CARD_TIMES").is_ok_and(|s| s.eq_ignore_ascii_case("stats"))
    })
}

pub(super) fn enabled_for(list: &ID3D12GraphicsCommandList) -> bool {
    // Pipeline statistics require direct lists. In particular a compute
    // dispatch on a direct list is eligible, an async compute list is not.
    // SAFETY: the title list is live.
    requested()
        && !crate::host::on_wine()
        && unsafe { list.GetType() } == D3D12_COMMAND_LIST_TYPE_DIRECT
}

fn mesh_supported(device: &ID3D12Device) -> bool {
    let mut features = D3D12_FEATURE_DATA_D3D12_OPTIONS9::default();
    let mut primitives = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
    // SAFETY: each feature query uses the corresponding SDK struct.
    let supported = unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS9,
            (&raw mut features).cast(),
            size_of_val(&features) as u32,
        )
    }
    .is_ok()
        && features.MeshShaderPipelineStatsSupported.as_bool();
    // SAFETY: same as above. Keep unknown distinct from false.
    let includes_culled = if supported
        && unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut primitives).cast(),
                size_of_val(&primitives) as u32,
            )
        }
        .is_ok()
    {
        primitives
            .MSPrimitivesPipelineStatisticIncludesCulledPrimitives
            .0
    } else {
        D3D12_TRI_STATE_UNKNOWN.0
    };
    tracing::info!(
        mesh_supported = supported,
        includes_culled,
        step = STEP,
        "GPU pipeline counter support"
    );
    supported
}

/// Each recording chooses a new first mark. Subsequent measurements are
/// equally spaced so even a full list cannot overflow its query heap.
#[derive(Clone, Copy, Default)]
struct Plan {
    first: u32,
}

impl Plan {
    fn next() -> Self {
        static SEED: AtomicU64 = AtomicU64::new(0);
        // Use high bits of a Weyl sequence to avoid always picking the
        // same lists when their number per frame is a multiple of STEP.
        let value = SEED.fetch_add(0x9e3779b97f4a7c15, Ordering::Relaxed);
        Self {
            first: (value >> 32) as u32 % STEP,
        }
    }

    fn slot(self, mark: u32) -> Option<u32> {
        (mark % STEP == self.first).then_some(mark / STEP)
    }

    fn count(self, marks: u32) -> u32 {
        marks.saturating_sub(self.first).div_ceil(STEP)
    }
}

pub(super) struct Sampler {
    heap: ID3D12QueryHeap,
    slots: u32,
    mesh: bool,
    plan: Plan,
}

impl Sampler {
    pub(super) fn new(device: &ID3D12Device, limit: u32) -> Option<Self> {
        static MESH: OnceLock<bool> = OnceLock::new();
        static WARN_MESH: Once = Once::new();
        static WARN_BASIC: Once = Once::new();
        if *MESH.get_or_init(|| mesh_supported(device)) {
            if let Some(stats) = Self::make(device, limit, true) {
                return Some(stats);
            }
            WARN_MESH.call_once(|| {
                tracing::warn!("GPU mesh counter heap unavailable, trying basic counters")
            });
        }
        let basic = Self::make(device, limit, false);
        if basic.is_none() {
            WARN_BASIC.call_once(|| {
                tracing::warn!("GPU pipeline counter heap unavailable, keeping timestamps only")
            });
        }
        basic
    }

    fn make(device: &ID3D12Device, limit: u32, mesh: bool) -> Option<Self> {
        let slots = limit.div_ceil(STEP);
        let kind = if mesh {
            D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS1
        } else {
            D3D12_QUERY_HEAP_TYPE_PIPELINE_STATISTICS
        };
        let mut heap = None;
        // SAFETY: a live device and a valid heap descriptor.
        unsafe {
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: kind,
                        Count: slots,
                        NodeMask: 0,
                    },
                    &mut heap,
                )
                .ok()?;
        }
        Some(Self {
            heap: heap?,
            slots,
            mesh,
            plan: Plan::default(),
        })
    }

    fn kind(&self) -> D3D12_QUERY_TYPE {
        if self.mesh {
            D3D12_QUERY_TYPE_PIPELINE_STATISTICS1
        } else {
            D3D12_QUERY_TYPE_PIPELINE_STATISTICS
        }
    }

    fn stride(&self) -> usize {
        if self.mesh {
            size_of::<D3D12_QUERY_DATA_PIPELINE_STATISTICS1>()
        } else {
            size_of::<D3D12_QUERY_DATA_PIPELINE_STATISTICS>()
        }
    }

    pub(super) fn bytes(&self) -> u64 {
        u64::from(self.slots) * self.stride() as u64
    }

    pub(super) fn begin(&mut self, list: &ID3D12GraphicsCommandList, mark: u32) {
        if mark == 0 {
            self.plan = Plan::next();
        }
        if let Some(slot) = self.plan.slot(mark) {
            debug_assert!(slot < self.slots);
            // SAFETY: an open direct list with one query slot per sampled stretch.
            unsafe { list.BeginQuery(&self.heap, self.kind(), slot) };
        }
    }

    pub(super) fn end(&self, list: &ID3D12GraphicsCommandList, next: u32) {
        if let Some(slot) = next.checked_sub(1).and_then(|i| self.plan.slot(i)) {
            // SAFETY: begin ran exactly once for this mark on the same list.
            unsafe { list.EndQuery(&self.heap, self.kind(), slot) };
        }
    }

    pub(super) fn resolve(
        &self,
        list: &ID3D12GraphicsCommandList,
        marks: u32,
        back: &ID3D12Resource,
        offset: u64,
    ) {
        let count = self.plan.count(marks);
        if count != 0 {
            debug_assert!(count <= self.slots);
            // SAFETY: only the contiguous initialized and ended prefix, into
            // its reserved eight-byte-aligned tail of the readback.
            unsafe { list.ResolveQueryData(&self.heap, self.kind(), 0, count, back, offset) };
        }
    }

    /// Safety: at points at the completed, mapped statistics range for this recording.
    pub(super) unsafe fn read(
        &self,
        at: *const u64,
        marks: &[Mark],
        t: &[u64],
        totals: &mut Totals,
    ) {
        totals.lists += 1;
        totals.mesh_lists += u64::from(self.mesh);
        totals.eligible += marks.len() as u64;
        for (slot, i) in (self.plan.first as usize..marks.len())
            .step_by(STEP as usize)
            .enumerate()
        {
            // The eleven UINT64 fields in the basic result also form the
            // prefix of STATISTICS1. Never read the suffix of a basic row.
            // SAFETY: one resolved result per sampled mark, in slot order.
            let row = unsafe { at.cast::<u8>().add(slot * self.stride()) };
            let basic = unsafe { row.cast::<D3D12_QUERY_DATA_PIPELINE_STATISTICS>().read() };
            let extended = self
                .mesh
                .then(|| unsafe { row.cast::<D3D12_QUERY_DATA_PIPELINE_STATISTICS1>().read() });
            totals.record(
                &marks[i].name,
                t[i + 1].saturating_sub(t[i]),
                basic,
                extended,
            );
        }
    }
}

/// Match the main report's last-stage grouping across draw pipelines.
/// A draw's counters still include every stage, including its mesh shader.
fn group(name: &str) -> &str {
    match name.strip_prefix(DRAWS) {
        Some(stages) => stages.rsplit(" + ").next().unwrap_or(stages),
        None => name,
    }
}

#[derive(Default)]
pub(super) struct Totals {
    lists: u64,
    mesh_lists: u64,
    eligible: u64,
    samples: HashMap<String, Sample>,
}

#[derive(Default)]
struct Sample {
    count: u64,
    ticks: u64,
    vs: u64,
    ps: u64,
    cs: u64,
    mesh_count: u64,
    amplification: u64,
    mesh: u64,
    primitives: u64,
}

impl Totals {
    fn record(
        &mut self,
        name: &str,
        ticks: u64,
        basic: D3D12_QUERY_DATA_PIPELINE_STATISTICS,
        extended: Option<D3D12_QUERY_DATA_PIPELINE_STATISTICS1>,
    ) {
        let name = group(name);
        let s = match self.samples.get_mut(name) {
            Some(s) => s,
            None => self.samples.entry(name.to_owned()).or_default(),
        };
        s.count += 1;
        s.ticks += ticks;
        s.vs += basic.VSInvocations;
        s.ps += basic.PSInvocations;
        s.cs += basic.CSInvocations;
        if let Some(mesh) = extended {
            s.mesh_count += 1;
            s.amplification += mesh.ASInvocations;
            s.mesh += mesh.MSInvocations;
            s.primitives += mesh.MSPrimitives;
        }
    }

    pub(super) fn report(&self, sums: &HashMap<String, Sum>, hz: u64, frames: u64) {
        if !requested() {
            return;
        }
        let mut groups: HashMap<&str, Sum> = HashMap::new();
        for (name, sum) in sums {
            let g = groups.entry(group(name)).or_default();
            g.stretches += sum.stretches;
            g.ticks += sum.ticks;
        }
        let mut rows: Vec<_> = groups.into_iter().collect();
        rows.sort_unstable_by_key(|(name, s)| (std::cmp::Reverse(s.ticks), *name));
        let samples: u64 = self.samples.values().map(|s| s.count).sum();
        tracing::info!(
            frames,
            hz,
            lists = self.lists,
            mesh_lists = self.mesh_lists,
            eligible = self.eligible,
            samples,
            groups = rows.len(),
            sampled_groups = self.samples.len(),
            "graphics queue pipeline counter coverage"
        );
        let missing = Sample::default();
        for (name, all) in rows.into_iter().take(20) {
            let s = self.samples.get(name).unwrap_or(&missing);
            tracing::info!(
                program = name,
                stretches = all.stretches,
                ticks = all.ticks,
                samples = s.count,
                sampled_ticks = s.ticks,
                vs = s.vs,
                ps = s.ps,
                cs = s.cs,
                mesh_samples = s.mesh_count,
                amplification = s.amplification,
                mesh = s.mesh,
                primitives = s.primitives,
                "graphics queue pipeline counters"
            );
        }
    }
}
