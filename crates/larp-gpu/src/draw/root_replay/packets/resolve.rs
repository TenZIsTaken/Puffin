//! Closed subset of the current graphics ABI. Read only the PSO used
//! by State::bind and the original list-owned resolution, never title
//! pointers or a second PSO/descriptor lookup.
use super::proof::{Key, Kind, LIMIT, Reject, Resolved, Signature, Spec, index, srv_shape};
use crate::descriptor::{host::HostHeap, stage};
use crate::draw::{Arg, HostList, HostPipeline, RectMode, State};
use larp_shader::{ResourceType, emit};
use windows::core::Interface;

pub(in crate::draw::root_replay) type Heap<'a> = (&'a HostHeap, usize, bool);

pub(super) fn stamp() -> [u64; 4] {
    [
        crate::frame::current(),
        stage::seq(),
        stage::moved(),
        crate::bufobj::opened(),
    ]
}

// A cached Had in the current generation alone cannot prove a successful
// resolution. E.g. a missing root CBV may leave an old value in Sent.
pub(in crate::draw::root_replay) struct Attempts {
    recording: u64,
    pub(super) total: u16,
    pub(super) setters: u16,
    slots: [Option<(Arg, u64)>; LIMIT],
    invalid: bool,
}

impl Attempts {
    pub(in crate::draw::root_replay) fn new(recording: u64) -> Self {
        Self {
            recording,
            total: 0,
            setters: 0,
            slots: [None; LIMIT],
            invalid: false,
        }
    }

    // The mesh census has its own signature and values, but observes
    // exactly the same attempted setters. Never accept a cached Had alone.
    pub(in crate::draw::root_replay) fn complete(
        &self,
        recording: u64,
        count: usize,
    ) -> Option<(&[Option<(Arg, u64)>], u16, u16)> {
        let slots = self.slots.get(..count)?;
        (!self.invalid
            && self.recording == recording
            && usize::from(self.total) == count
            && slots.iter().all(Option::is_some))
        .then_some((slots, self.total, self.setters))
    }

    pub(in crate::draw::root_replay) fn note(
        &mut self,
        param: u32,
        kind: Arg,
        value: u64,
        changed: bool,
    ) {
        self.total = self.total.saturating_add(1);
        self.setters = self.setters.saturating_add(u16::from(changed));
        if let Some(slot) = self.slots.get_mut(param as usize) {
            self.invalid |= slot.replace((kind, value)).is_some();
        } else {
            self.invalid = true;
        }
    }
}

fn signature(p: &HostPipeline) -> Result<Vec<Spec>, Reject> {
    if p.compute || p.mesh || p.rects != RectMode::None || p.stages.is_empty() || p.stages.len() > 2
    {
        return Err(Reject::SpecialDraw);
    }
    let mut layout = Signature::default();
    for (i, stage) in p.stages.iter().enumerate() {
        let t = stage.translated();
        if stage.shader.stage != ["vertex", "pixel"][i] || t.replaced || t.host.indexed_srvs() {
            return Err(Reject::Replacement);
        }
        if t.stores
            || t.stores_images
            || t.stores_by_address
            || !stage.root_uavs.is_empty()
            || !stage.promoted_table_uavs.is_empty()
            || stage.promoted_uav_bundle.is_some()
            || t.used
                .iter()
                .any(|u| matches!(u.kind, ResourceType::Uav | ResourceType::Other(_)))
        {
            return Err(Reject::Writable);
        }
        // A deferred table list or volatile title sampler has no closed
        // per-entry lifetime proof from these handles. Shared system SRVs
        // are also outside the supported raw-root subset.
        if stage.plan.lists
            || stage.plan.structures
            || stage.plan.memory
            || stage.heap_structures
            || stage.walks_listed
            || stage.root_srvs.iter().any(|&(s, _)| {
                matches!(
                    s,
                    emit::SLOT_TABLES | emit::SLOT_MEMORY | emit::SLOT_STRIDES | emit::SLOT_SHIFTS
                ) || emit::sites::is_rtas_slot(s)
            })
        {
            return Err(Reject::IndirectReads);
        }
        if !stage.promoted_samplers.is_empty()
            || t.used.iter().any(|u| u.kind == ResourceType::Sampler)
        {
            return Err(Reject::Sampler);
        }
        let i = i as u8;
        if let Some((slot, words)) = stage.user_data {
            layout.add(i, slot, Kind::Words, words, 0)?;
        }
        for &(_, slot) in &stage.root_cbvs {
            layout.add(i, slot, Kind::Cbv, 1, 0)?;
        }
        for &(_, _, slot) in &stage.promoted_cbvs {
            layout.add(i, slot, Kind::Cbv, 1, 0)?;
        }
        for &(_, slot) in &stage.root_srvs {
            layout.add(i, slot, Kind::Raw, 1, 0)?;
        }
        for &(_, _, _, _, slot) in &stage.promoted_srvs {
            layout.add(i, slot, Kind::Raw, 1, 0)?;
        }
        for &(_, _, _, encoded, target) in &stage.promoted_table_srvs {
            let crate::pipeline::host::SrvTarget::Table(slot) = target else {
                return Err(Reject::Replacement);
            };
            layout.add(i, slot, Kind::Single, 1, encoded)?;
        }
        if let Some(bundle) = &stage.promoted_bundle {
            layout.add(i, bundle.param, Kind::Bundle, 1, bundle.count)?;
        }
    }
    layout.finish()
}

fn table(state: &State, heap: Option<Heap<'_>>, handle: u64, spec: Spec) -> Result<u32, Reject> {
    let (host, key, staged) = heap.ok_or(Reject::Heap)?;
    if host.is_sampler()
        || state.heaps[0] == 0
        || state.last_staged_heap != (key, staged)
        || state.live.serial() == 0
        || state.seen.live != state.live.serial()
        || state.seen.list != state.kept_list
    {
        return Err(Reject::Heap);
    }
    let first = index(handle, host.gpu_handle(0).ptr, host.gpu_handle(1).ptr)?;
    let count = if spec.kind == Kind::Single {
        1
    } else {
        u32::from(spec.detail)
    };
    let end = first.checked_add(count).ok_or(Reject::Descriptor)?;
    for slot in first..end {
        // A dynamic run remains the list's through retirement. A staged
        // slot must belong to this physical heap and live serial.
        let dynamic = state
            .dynamic
            .iter()
            .any(|&(h, start, n)| h == key && slot >= start && slot - start < n);
        let pinned = staged && stage::numbered(slot).is_some_and(|n| state.seen.named.test(n));
        let shape = host.slot_shape(slot);
        if (!dynamic && !pinned)
            || !srv_shape(shape)
            || (spec.kind == Kind::Single && shape != spec.detail & 0x7f)
        {
            return Err(Reject::Descriptor);
        }
    }
    Ok(first)
}

pub(super) fn bound(
    state: &State,
    list: &HostList,
    p: &HostPipeline,
    heap: Option<Heap<'_>>,
    a: Attempts,
) -> Result<Resolved, Reject> {
    let id = list.id();
    let args = &state.sent.args[0];
    if a.recording != id
        || state.kept_list != id
        || state.host_pipeline != p.pso.as_raw() as usize
        || state.host_roots[0] != p.root.as_raw() as usize
        || !state.kept_ptrs.contains(&state.host_pipeline)
        || !state.kept_ptrs.contains(&state.host_roots[0])
        || !state.noted_pipelines.contains(&state.host_pipeline)
        || p.pso_unk.is_none()
        || p.root_unk.is_none()
        || state.host_heaps != state.heaps
        || state.pending_replay
        || state.dirty_targets
    {
        return Err(Reject::Pipeline);
    }
    if list.queries().open() {
        return Err(Reject::Query);
    }
    let shape = signature(p)?;
    if a.invalid
        || usize::from(a.total) != shape.len()
        || args
            .params
            .iter()
            .skip(shape.len())
            .any(|h| h.kind != 0 && h.generation == args.generation)
    {
        return Err(Reject::Missing);
    }
    let mut values = Vec::new();
    for (i, &spec) in shape.iter().enumerate() {
        let Some((kind, value)) = a.slots[i] else {
            return Err(Reject::Missing);
        };
        let had = args.params.get(i).ok_or(Reject::Missing)?;
        if had.generation != args.generation
            || had.kind != kind as u8
            || (kind != Arg::Constants && had.value != value)
        {
            return Err(Reject::Missing);
        }
        match (spec.kind, kind) {
            (Kind::Words, Arg::Constants) => {
                if had.len != spec.width || value != u64::from(spec.width) {
                    return Err(Reject::Missing);
                }
                let start = had.first as usize;
                let words = args
                    .words
                    .get(start..start + spec.width as usize)
                    .ok_or(Reject::Missing)?;
                values.extend(words.iter().map(|&w| u64::from(w)));
            }
            (Kind::Cbv, Arg::Cbv) | (Kind::Raw, Arg::Srv) => {
                // Sent::set requires a live list-held buffer (or process
                // lifetime zeros). Require the actual physical alignment
                // before replacing this address with an identity token.
                if value == 0 || !value.is_multiple_of(if kind == Arg::Cbv { 256 } else { 4 }) {
                    return Err(Reject::Alignment);
                }
                values.push(value);
            }
            (Kind::Single | Kind::Bundle, Arg::Table) => {
                values.push(u64::from(table(state, heap, value, spec)?))
            }
            _ => return Err(Reject::Missing),
        }
    }
    let key = Key {
        recording: id,
        pipeline: state.host_pipeline,
        signature: state.host_roots[0],
        root_generation: args.generation,
        heaps: state.host_heaps,
        host_view_heap: heap.map_or(0, |(host, _, _)| host.heap.as_raw() as usize),
        live: state.live.serial(),
        input: vec![u64::from(p.slots)],
        shape,
        ..Key::default()
    };
    Ok(Resolved { key, values })
}

pub(super) fn finish(
    state: &State,
    list: &HostList,
    args: &[u32],
    before: [u64; 4],
    key: &mut Key,
) -> Result<(), Reject> {
    if args[0] == 0
        || args[1] == 0
        || !matches!(state.topology, 1..=5)
        || state.host_topology != Some(state.topology)
    {
        return Err(Reject::SpecialDraw);
    }
    if list.id() != key.recording
        || list.queries().open()
        || state.live.serial() != key.live
        || key.root_generation != state.sent.args[0].generation
        || before != stamp()
    {
        return Err(Reject::Generation);
    }
    let uses = list.uses_key();
    let depth = if state.depth == 0 {
        0
    } else {
        state.depth_state
    };
    if !state.targets_set
        || state.target_views.len() != state.target_handles.len()
        || state.targets.len() != state.target_views.len()
        || state.targets.len() > 8
        || (state.depth != 0) != state.depth_view.is_some()
        || (state.depth_handle != 0) != state.depth_view.is_some()
        || state.targets_noted != Some((uses, depth))
    {
        return Err(Reject::Targets);
    }
    let refresh = list.refresh_key();
    let indexed = args.len() == 5;
    let slots = key.input[0] as u32;
    let expected = |mask| Some((refresh, before[1], before[0], mask));
    if state.input_vertex != expected(slots) || (indexed && state.input_index != expected(0)) {
        return Err(Reject::Input);
    }
    key.frame_seq_moved_opened = before;
    key.refresh_uses_writes_indirect = [
        refresh.1,
        uses.1,
        list.texture_writes(),
        list.indirect_epoch(),
    ];
    key.input
        .extend([u64::from(state.topology), u64::from(indexed)]);
    let mut views = crate::draw::vertex_input_slots(slots)
        .map(|slot| {
            let v = state.vertex[slot];
            (false, v.address, v.size, v.stride)
        })
        .collect::<Vec<_>>();
    if indexed {
        let v = state.index;
        views.push((true, v.address, v.size, v.format));
    }
    // Input slots can be set without issuing host commands. Match the
    // records to the specific copies, not just their guest addresses.
    for is_index in [false, true] {
        if is_index && !indexed {
            break;
        }
        let mut copies = state.input_copies.iter().filter(|c| c.0 == is_index);
        for &(_, addr, len, stride) in views.iter().filter(|v| v.0 == is_index) {
            let Some((_, copy, start, size)) = copies.next() else {
                return Err(Reject::Input);
            };
            if addr == 0 || len == 0 || addr != *start || u64::from(len) != *size {
                return Err(Reject::Input);
            }
            key.input.extend([
                addr,
                *size,
                u64::from(stride),
                std::sync::Arc::as_ptr(copy) as u64,
            ]);
        }
        if copies.next().is_some() {
            return Err(Reject::Input);
        }
    }
    Ok(())
}
