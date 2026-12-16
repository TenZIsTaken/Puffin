//! Read-only inventory for one grading invocation, before changing any PSO,
//! root or target. The two reviewed binaries have the same IA and reads.
//! Only the way they select the Texture2D differs.
//!
//! A Plan describes the required bytes and the recorded bindings. A CBV GPU
//! address is not a resource or a lifetime. Even a shape-matched slot can
//! contain a null descriptor. The separate opt-in payload path must prove
//! the allocation, live publication, access, aliasing and retirement first.

mod payload;
pub(super) use payload::Payload;

use super::{Arg, Draw, HostList, HostPipeline, Root, RootArgs, State, This, argument, call};
use crate::descriptor::{self, DecodedRecord, View, stage};
use crate::draw::VertexView;
use crate::pipeline::host::{Input, RectMode, SrvTarget, Stage};
use std::fmt::Write as _;
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_GRAPHICS_PIPELINE_STATE_DESC, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
    D3D12_INPUT_ELEMENT_DESC,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R32G32_FLOAT;
use windows::core::Interface;

const STRIP: Draw = Draw::Direct([3, 1, 3, 0]);
const POSITION_BYTES: u64 = 8;
// Three CBufferLoadLegacy rows. The last row's xy are consumed, but the
// source of the complete load must be live, including its last eight bytes.
pub(super) const CONSTANT_BYTES: u64 = 48;
const SHAPE_2D: u8 = 2;
const HEAP_RAW: u32 = 606_783;
const HEAP_NULL: u32 = 999_999;
const TABLE_DIGEST: &str = "b28abf91dd5404cbba4d68ec64b6651fa40c9461fe24e75881e5443d28b6fec1";
const INDEXED_DIGEST: &str = "539c479722729aef42bb37b67e0e5703ce035c42b3f7cd83c702325d09351670";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Table,
    Indexed,
}

/// Store with the *same* PSO's grade metadata. HostPipeline::inputs strips
/// semantics, step rates and per-instance attributes. It cannot prove this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Contract(Mode);

impl Contract {
    /// # Safety
    /// Call synchronously in grade::build while the final pipeline descriptor,
    /// bytecode, input elements and NUL-terminated semantic names are live.
    /// Do not reconstruct the program from a later shader cache lookup.
    pub(crate) unsafe fn from_pso(desc: &D3D12_GRAPHICS_PIPELINE_STATE_DESC) -> Option<Self> {
        let layout = &desc.InputLayout;
        let code = &desc.VS;
        if layout.NumElements != 1
            || layout.pInputElementDescs.is_null()
            || code.pShaderBytecode.is_null()
            || !matches!(code.BytecodeLength, 3697 | 3641)
        {
            return None;
        }
        // SAFETY: caller guarantees one live element and its original bytes.
        let element = unsafe { &*layout.pInputElementDescs };
        if element.SemanticName.0.is_null() {
            return None;
        }
        // SAFETY: the caller keeps the original semantic C string alive.
        let name = unsafe { std::ffi::CStr::from_ptr(element.SemanticName.0.cast()) };
        // SAFETY: same descriptor lifetime and bounded bytecode length.
        let bytes = unsafe {
            std::slice::from_raw_parts(code.pShaderBytecode.cast::<u8>(), code.BytecodeLength)
        };
        Self::reviewed(name.to_bytes(), element, bytes.len(), blake3::hash(bytes).to_hex().as_str())
    }

    fn reviewed(name: &[u8], e: &D3D12_INPUT_ELEMENT_DESC, size: usize, digest: &str) -> Option<Self> {
        if name != b"POSITION"
            || e.SemanticIndex != 0
            || e.Format != DXGI_FORMAT_R32G32_FLOAT
            || e.InputSlot != 0
            || e.AlignedByteOffset != 0
            || e.InputSlotClass != D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA
            || e.InstanceDataStepRate != 0
        {
            return None;
        }
        // See docs/windows-grade-eligibility.md. Keep the existing independent
        // program, store profile and sibling PSO checks in grade::build.
        match (size, digest) {
            (3697, TABLE_DIGEST) => Some(Self(Mode::Table)),
            (3641, INDEXED_DIGEST) => Some(Self(Mode::Indexed)),
            _ => None,
        }
    }
}

fn invocation(draw: Draw, title: u32, host: Option<u32>, slots: u32, layout: &[Input]) -> bool {
    draw == STRIP
        && title == 5
        && host == Some(5)
        && slots == 1
        && matches!(layout, [e] if !e.per_instance && e.slot == 0 && e.offset == 0
            && e.format == DXGI_FORMAT_R32G32_FLOAT.0 as u32)
}

/// Absolute byte offsets into the retained IA resource. Copying an enclosing
/// interval could disclose unrelated data between vertices or before vertex 3.
fn positions(view: VertexView, offset: u64, width: u64) -> Option<[u64; 3]> {
    if !(8..=2048).contains(&view.stride)
        || !view.stride.is_multiple_of(4)
        || !offset.is_multiple_of(4)
        || offset.checked_add(u64::from(view.size))? > width
    {
        return None;
    }
    let mut result = [0; 3];
    for (vertex, at) in (3u64..=5).zip(&mut result) {
        let relative = u64::from(view.stride) * vertex;
        if relative.checked_add(POSITION_BYTES)? > u64::from(view.size) {
            return None;
        }
        *at = offset.checked_add(relative)?;
    }
    Some(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    table: u8,
    entry: u32,
}

impl Entry {
    // A second look at a valid guest handle is corroboration only. It can
    // never override an actual host argument or certify execution-time data.
    fn record(self, state: &State, heap: &descriptor::Heap) -> Option<DecodedRecord> {
        let &Root::Table(base) = state.graphics.get(usize::from(self.table))? else {
            return None;
        };
        let handle = base.checked_add(u64::from(self.entry) * 32)?;
        if base == 0
            || heap.handle(heap.index(base)?)? != base
            || heap.handle(heap.index(handle)?)? != handle
            || handle.checked_add(32)? > heap.end()
        {
            return None;
        }
        descriptor::record_from_words(descriptor::record_words(handle))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Roots {
    data: u32,
    cbv: u32,
    texture: SrvTarget,
    constants_source: Entry,
    texture_source: Entry,
}

fn roots(vs: &Stage, mode: Mode) -> Option<Roots> {
    let t = &vs.translated().host;
    let (data, count) = vs.user_data?;
    let &[(table, entry, cbv)] = vs.promoted_cbvs.as_slice() else {
        return None;
    };
    let &[(0xff, tex_table, tex_entry, SHAPE_2D, texture)] = vs.promoted_table_srvs.as_slice() else {
        return None;
    };
    if t.promoted_cbvs.as_slice() != [(128, table, entry)]
        || t.promoted_table_srvs.as_slice() != [(0, tex_table, tex_entry, SHAPE_2D)]
        || !vs.root_cbvs.is_empty()
        || vs.promoted_bundle.is_some()
        || data == cbv
        || (table, entry) == (tex_table, tex_entry)
        || t.user_data_dwords() != count
    {
        return None;
    }
    match (mode, count, texture, t.indexed_srv_inputs()?) {
        (Mode::Table, 12, SrvTarget::Table(param), []) if param != data && param != cbv => {}
        (Mode::Indexed, 4, SrvTarget::Word(2), [word]) if word.index == 2 => {}
        _ => return None,
    }
    Some(Roots {
        data,
        cbv,
        texture,
        constants_source: Entry { table, entry },
        texture_source: Entry { table: tex_table, entry: tex_entry },
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Physical {
    cbv_gpu: u64,
    texture_slot: u32,
}

/// Root generation alone doesn't detect a setter under the same signature.
/// Keep the complete VS values including the selector's dynamic zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Arguments {
    cbv_gpu: u64,
    words: [u32; 12],
    table: Option<u64>,
}

fn arguments(args: &RootArgs, roots: Roots) -> Option<Arguments> {
    if args.generation == 0 {
        return None;
    }
    let cbv_gpu = argument(args, roots.cbv, Arg::Cbv)?.value;
    if cbv_gpu == 0 || !cbv_gpu.is_multiple_of(256) {
        return None;
    }
    cbv_gpu.checked_add(CONSTANT_BYTES)?;
    let b0 = argument(args, roots.data, Arg::Constants)?;
    let start = usize::from(b0.first);
    let words = args.words.get(start..start + usize::from(b0.len))?;
    let table = match (roots.texture, words) {
        (SrvTarget::Table(param), words) if words.len() == 12 => {
            Some(argument(args, param, Arg::Table)?.value)
        }
        // The indexed DXIL uses b0[b0[0].y].z. Four dwords are bound,
        // so only row zero is available. Do not follow an arbitrary index.
        (SrvTarget::Word(2), [_, 0, _, _]) => None,
        _ => return None,
    };
    let mut saved = [0; 12];
    saved[..words.len()].copy_from_slice(words);
    Some(Arguments { cbv_gpu, words: saved, table })
}

fn physical(args: &RootArgs, roots: Roots, first: u64, step: u64) -> Option<Physical> {
    if first == 0 || step == 0 {
        return None;
    }
    let Arguments { cbv_gpu, words, table } = arguments(args, roots)?;
    let texture_slot = if let Some(handle) = table {
        let delta = handle.checked_sub(first)?;
        if !delta.is_multiple_of(step) {
            return None;
        }
        u32::try_from(delta / step).ok()?
    } else {
        words[2]
    };
    // Both promoted binders use single or staged slots, never the title
    // region or the permanently reserved raw view.
    if !(HEAP_RAW + 1..HEAP_NULL).contains(&texture_slot) {
        return None;
    }
    first.checked_add(u64::from(texture_slot).checked_mul(step)?)?;
    Some(Physical { cbv_gpu, texture_slot })
}

fn constant_range(address: u64, size: u32) -> Option<(u64, u32)> {
    address.checked_add(u64::from(size))?;
    (address != 0 && u64::from(size) >= CONSTANT_BYTES).then_some((address, size))
}

/// The source must also span the loads in the actual bound allocation.
/// The suballocation starts at the root address. The much larger enclosing
/// D3D12Resource by itself proves nothing about the bytes allocated there.
fn constant_offset(root: u64, base: u64, width: u64, offset: u64, allocated: u64) -> Option<u64> {
    if base == 0
        || !root.is_multiple_of(256)
        || base.checked_add(offset)? != root
        || allocated < CONSTANT_BYTES
        || offset.checked_add(allocated)? > width
    {
        return None;
    }
    base.checked_add(width)?;
    Some(offset)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConstantSource {
    /// Identical position in the process-lifetime fed buffer held by this
    /// list. A range match still does not prove barrier state or contents.
    Fed { offset: u64 },
    /// An exact hit in this epoch's cache. Could be deferred-fill scratch,
    /// an upload block or an aligned buffer. No suballocation proof yet.
    CachedAddress,
    /// Includes card_constants, uncached staging and the zero fallback.
    Unknown,
}

fn constants(
    state: &State,
    id: u64,
    record @ (address, size): (u64, u32),
    gpu: u64,
) -> Option<ConstantSource> {
    let size = u64::from(size);
    if let Some(shadow) = crate::heapfeed::copy_holding(address, size) {
        let offset = shadow.offset_in(address)?;
        let base = shadow.gpu(shadow.span().0);
        if base.checked_add(offset)?.is_multiple_of(256)
            && shadow.room(address) >= size.next_multiple_of(256)
        {
            if state.fed_held != (id, Arc::as_ptr(shadow) as usize)
                || offset.checked_add(size)? > shadow.span().1
            {
                return None;
            }
            let offset = constant_offset(gpu, base, shadow.host_shape().0, offset, size)?;
            return Some(ConstantSource::Fed { offset });
        }
    }
    match state.cbv_gpu_cache.get(&record) {
        Some(&cached) => (cached == gpu).then_some(ConstantSource::CachedAddress),
        None => Some(ConstantSource::Unknown),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    Staged,
    Single,
}

fn texture_hint(slot: u32, shape: u8, shift: u8, known_null: Option<u32>) -> bool {
    shape == SHAPE_2D && shift == 0 && known_null != Some(slot)
}

fn slot_path(
    state: &State,
    heap: &descriptor::host::HostHeap,
    record: &descriptor::Record,
    slot: u32,
) -> Option<Slot> {
    let key = state.heaps[0];
    let null = state.null_shape_slots.get(&(key, SHAPE_2D)).copied();
    if !texture_hint(slot, heap.slot_shape(slot), heap.slot_shift(slot), null) {
        return None;
    }
    if let Some(n) = stage::numbered(slot) {
        let quick = stage::quick(record)?;
        return (stage::region_in(&heap.heap)
            && state.seen.named.test(n)
            && quick.texture
            && quick.index == slot)
            .then_some(Slot::Staged);
    }
    let cached = state.table_srv_slot_cache.get(&(key, record.i, record.generation, SHAPE_2D))?;
    let held = state.dynamic.iter().any(|&(h, start, count)| {
        h == key && slot.checked_sub(start).is_some_and(|delta| delta < count)
    });
    (held && cached.slot == slot && cached.bias == 0).then_some(Slot::Single)
}

/// Ephemeral identities are only valid within this recording. In particular,
/// several draws may share these epochs. Never join separate observations on
/// these fields or serialize process pointers as replay resource identities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Epoch {
    list: u64,
    refresh: u64,
    indirect: u64,
    descriptors: u64,
    textures: u64,
    frame: u64,
    part: u64,
    live: u64,
    generation: u32,
}

impl Epoch {
    fn cbv_key(self) -> (u64, u64, u64, u64) {
        (self.list, self.refresh, self.indirect, self.descriptors)
    }

    fn ia_key(self) -> crate::draw::InputKey {
        ((self.list, self.refresh), self.descriptors, self.frame, 1)
    }
}

fn sample(state: &State, list: &HostList) -> Option<Epoch> {
    let (id, refresh) = list.refresh_key();
    let indirect = list.indirect_epoch();
    let descriptors = stage::seq();
    let frame = crate::frame::current();
    let live = state.live.serial();
    if id == 0 || live == 0 || state.sent.args[0].generation == 0
        || state.kept_list != id
        || state.seen.list != id
        || state.seen.live != live
    {
        return None;
    }
    Some(Epoch {
        list: id,
        refresh,
        indirect,
        descriptors,
        textures: list.texture_writes(),
        frame,
        part: state.part,
        live,
        generation: state.sent.args[0].generation,
    })
}

/// The guest fetch call conservatively marks this VS as a writer. The
/// original root values were resolved *before* bind_impl invalidates the
/// indirect epoch for later draws. Record those values at the VS itself.
/// No generation is rebased or published to the ordinary binding caches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::draw) struct Bound {
    at: Epoch,
    pso: usize,
    root: usize,
    heaps: [usize; 2],
    view_heap: usize,
    target: usize,
    target_last: Option<u32>,
    publication: Option<u64>,
    roots: Roots,
    values: Arguments,
}

// Preserve the first failure through the bind without logging other draws
// or publishing process identities. Neither a failed nor a pre-edge
// observation can be borrowed as a sealed payload.
type Check = Result<Bound, &'static str>;
pub(in crate::draw) struct Attempt(Box<Check>);
pub(in crate::draw) struct Witness(Box<Check>);

impl Attempt {
    pub(in crate::draw) fn before(mut self, state: &State, list: &HostList, p: &HostPipeline) -> Self {
        *self.0 = self.0.and_then(|vs| {
            let now = Bound::read(state, list, p)?;
            if vs.same_bind(now, state.cbv_cache_key) {
                Ok(vs)
            } else {
                Err(vs.difference(now, "vertex CBV cache changed during pixel binding"))
            }
        });
        self
    }

    pub(in crate::draw) fn after(mut self, state: &State, list: &HostList, p: &HostPipeline) -> Witness {
        *self.0 = self.0.and_then(|vs| {
            let now = Bound::read(state, list, p)?;
            if vs.exact_edge(now, state.cbv_cache_key) {
                Ok(vs)
            } else {
                Err(vs.advanced().ok_or("vertex indirect epoch overflow")?
                    .difference(now, "vertex CBV cache changed at invalidation"))
            }
        });
        Witness(self.0)
    }
}

impl Witness {
    fn sealed(&self) -> Option<&Bound> {
        self.0.as_ref().as_ref().ok()
    }
}

impl Bound {
    fn read(state: &State, list: &HostList, p: &HostPipeline) -> Check {
        let [vs, ps] = p.stages.as_slice() else { return Err("vertex stage pair changed") };
        // Only grade::build can attach this contract, after checking both
        // original binaries, IA layout, store profile and lack of UAVs.
        let contract = p.grade.as_ref().and_then(|pair| pair.vertex)
            .ok_or("missing reviewed vertex contract")?;
        #[cfg(all(windows, not(feature = "diagnostics")))]
        let view_heap = state.record_view_heap;
        #[cfg(not(all(windows, not(feature = "diagnostics"))))]
        let view_heap = 0;
        if view_heap == 0 || p.compute || p.mesh || list.compute
            || vs.shader.hash != "7affbd5bbaa830f3" || ps.shader.hash != "7c649c422f6208e4"
            || state.host_pipeline != p.pso.as_raw() as usize
            || state.host_roots[0] != p.root.as_raw() as usize
            || state.host_heaps != state.heaps || state.heaps[0] == 0
            || !state.kept_ptrs.contains(&state.host_pipeline)
            || !state.kept_ptrs.contains(&state.host_roots[0])
            || state.pending_replay
        {
            return Err("vertex pipeline or held roots changed");
        }
        let ([key], [view]) = (state.targets.as_slice(), state.target_views.as_slice()) else {
            return Err("missing single vertex target");
        };
        if *key == 0 || view.resource as usize != *key || state.depth != 0 {
            return Err("vertex target identity or depth changed");
        }
        let target = crate::resource::host_copy_made(*key as This).ok_or("unresolved vertex target")?;
        let roots = roots(vs, contract.0).ok_or("unrecognized vertex root mapping")?;
        Ok(Self {
            at: sample(state, list).ok_or("inconsistent vertex list, live serial or generation")?,
            pso: state.host_pipeline,
            root: state.host_roots[0],
            heaps: state.heaps,
            view_heap,
            target: Arc::as_ptr(&target) as usize,
            target_last: list.last_use(&target),
            publication: payload::publication(state, roots, view_heap),
            roots,
            values: arguments(&state.sent.args[0], roots).ok_or("incomplete vertex root arguments")?,
        })
    }

    // Explanations only. Comparisons above and below still require *all*
    // fields, even if a new field has no dedicated explanation.
    fn difference(&self, now: Self, fallback: &'static str) -> &'static str {
        if self.at.descriptors != now.at.descriptors { return "vertex descriptor sequence advanced"; }
        if self.at.refresh != now.at.refresh { return "vertex refresh epoch advanced"; }
        if self.at.textures != now.at.textures { return "unexpected vertex texture write epoch"; }
        if self.at.indirect != now.at.indirect { return "unexpected vertex indirect epoch"; }
        if self.at != now.at { return "vertex recording or generation changed"; }
        if self.target_last != now.target_last { return "vertex target usage changed"; }
        if self.publication != now.publication { return "vertex publication changed"; }
        if self.values != now.values { return "vertex arguments changed"; }
        if self != &now { return "vertex binding identity changed"; }
        fallback
    }

    fn same_bind(&self, now: Self, cache: (u64, u64, u64, u64)) -> bool {
        now == *self && cache == self.at.cbv_key()
    }

    fn advanced(&self) -> Option<Self> {
        let mut next = *self;
        next.at.indirect = self.at.indirect.checked_add(1)?;
        Some(next)
    }

    fn exact_edge(&self, now: Self, cache: (u64, u64, u64, u64)) -> bool {
        self.advanced() == Some(now) && cache == self.at.cbv_key()
    }

    fn after_targets(&self) -> Option<Self> {
        let mut expected = self.advanced()?;
        // targets_used runs after the exact edge. HostList::uses counts
        // only a transition *from another use* to writing the one target,
        // neither its first use nor a repeat RT write. No other drift.
        const RENDER_TARGET: u32 = 4;
        if self.target_last.is_some_and(|last| last != RENDER_TARGET) {
            expected.at.textures = expected.at.textures.checked_add(1)?;
        }
        expected.target_last = Some(RENDER_TARGET);
        Some(expected)
    }

    fn observed(
        &self, now: Self, cache: (u64, u64, u64, u64), ia: Option<crate::draw::InputKey>,
    ) -> Option<Epoch> {
        let expected = self.after_targets()?;
        (now == expected && cache == self.at.cbv_key() && ia == Some(now.at.ia_key()))
            .then_some(now.at)
    }
}

/// One allocation only on the armed diagnostic path. Numeric identities
/// are compared only, never dereferenced or used to retain resources.
pub(in crate::draw) fn bound(state: &State, list: &HostList, p: &HostPipeline) -> Option<Attempt> {
    let request = super::request()?;
    if request.claimed.load(std::sync::atomic::Ordering::Relaxed)
        || crate::queue::presented() < request.after.first(0)?
    {
        return None;
    }
    let first = Bound::read(state, list, p).and_then(|vs| {
        let cache = state.cbv_cache_key;
        if cache == vs.at.cbv_key() { Ok(vs) }
        else if cache.1 != vs.at.refresh { Err("vertex refresh advanced during CBV resolution") }
        else if cache.3 != vs.at.descriptors { Err("vertex descriptors advanced during CBV resolution") }
        else { Err("vertex CBV cache missing at bind") }
    });
    Some(Attempt(Box::new(first)))
}

fn epoch(state: &State, list: &HostList, p: &HostPipeline) -> Result<Epoch, &'static str> {
    let witness = state.grade_vertex.as_ref().ok_or("missing vertex invalidation witness")?;
    let vs = (*witness.0)?;
    let now = Bound::read(state, list, p)?;
    vs.observed(now, state.cbv_cache_key, state.input_vertex).ok_or_else(|| {
        let Some(expected) = vs.after_targets() else { return "vertex target epoch overflow" };
        expected.difference(now, if state.input_vertex != Some(now.at.ia_key()) {
            "vertex IA epoch differs from binding"
        } else { "vertex CBV cache changed after invalidation" })
    })
}

/// One borrowed observation. No ownership or access to the constant or
/// texture backing is established by this type. No resource is created.
pub(super) struct Plan<'a> {
    state: &'a State,
    pipeline: &'a HostPipeline,
    texture_record: descriptor::Record,
    pub(super) ia: &'a Arc<crate::shadow::Shadow>,
    pub(super) positions: [u64; 3],
    pub(super) cbv_gpu: u64,
    pub(super) cbv_record: (u64, u32),
    pub(super) cbv_source: ConstantSource,
    pub(super) texture_slot: u32,
    pub(super) slot_path: Slot,
    epoch: Epoch,
    roots: Roots,
    view: VertexView,
}

impl Plan<'_> {
    /// Metadata only. The offsets are into the retained Shadow and the texel
    /// is relative to the bound view, not necessarily resource mip zero.
    pub(super) fn describe(&self, out: &mut String) -> std::fmt::Result {
        let e = self.epoch;
        writeln!(out, "vs_scope=bindings_only\nvs_access_proven=false")?;
        writeln!(out, "vs_list={} part={} frame={} refresh={} indirect={} descriptors={} textures={} live={} root_generation={}",
            e.list, e.part, e.frame, e.refresh, e.indirect, e.descriptors, e.textures, e.live, e.generation)?;
        writeln!(out, "vs_position=POSITION0 format=16 slot=0 stride={} size={} width={} offsets={:?} bytes={POSITION_BYTES}",
            self.view.stride, self.view.size, self.ia.host_shape().0, self.positions)?;
        let cb = self.roots.constants_source;
        writeln!(out, "vs_b128_space1=cbv param={} table={} entry={} record_size={} bytes={CONSTANT_BYTES} aligned256={} source={:?}",
            self.roots.cbv, cb.table, cb.entry, self.cbv_record.1, self.cbv_gpu.is_multiple_of(256), self.cbv_source)?;
        let tex = self.roots.texture_source;
        writeln!(out, "vs_texture=Texture2D source={:?} b0_param={} table={} entry={} slot={} path={:?} view_mip=0 xy=0,0 channels=xy",
            self.roots.texture, self.roots.data, tex.table, tex.entry, self.texture_slot, self.slot_path)
    }
}

/// Call immediately after State::bind and input_buffers, before the real
/// draw or any twin. The caller still enforces the complete grading gates.
pub(super) fn plan<'a>(
    state: &'a State,
    list: &'a HostList,
    p: &'a HostPipeline,
    draw: Draw,
    contract: &Contract,
) -> Result<Plan<'a>, &'static str> {
    let [vs, ps] = p.stages.as_slice() else {
        return Err("vertex stage pair missing");
    };
    // The ordinary replay bind records the physical view heap and fed hold.
    // Neither witness is available on a diagnostics build.
    if !cfg!(all(windows, feature = "replay", not(feature = "diagnostics")))
        || p.grade.as_ref().and_then(|t| t.vertex.as_ref()) != Some(contract)
        || vs.shader.hash != "7affbd5bbaa830f3"
        || ps.shader.hash != "7c649c422f6208e4"
        || p.compute || p.mesh || list.compute || list.queries().open()
        || !state.topology_set || p.rects != RectMode::None
        || !invocation(draw, state.topology, state.host_topology, p.slots, &p.inputs)
        || state.pending_replay
        || state.host_pipeline != p.pso.as_raw() as usize
        || state.host_roots[0] != p.root.as_raw() as usize
        || state.host_heaps != state.heaps || state.heaps[0] == 0
        || state.last_staged_heap.0 != state.heaps[0]
        || !state.kept_ptrs.contains(&state.host_pipeline)
        || !state.kept_ptrs.contains(&state.host_roots[0])
    {
        return Err("unsupported original vertex pipeline or invocation");
    }
    let before = epoch(state, list, p)?;
    // Reuse the original range, identity and retained GPUVA checks.
    call::inputs(state, list, p, draw)?;
    let view = state.vertex[0];
    let (_, ia, _, _) = state.input_copies.iter().find(|c| !c.0).ok_or("missing IA owner")?;
    let offset = ia.offset_in(view.address).ok_or("unknown IA resource offset")?;
    let positions = positions(view, offset, ia.host_shape().0).ok_or("unsupported POSITION range")?;

    let roots = roots(vs, contract.0).ok_or("unexpected b128 or texture mapping")?;
    // The active root cache, nonzero live serial and matching seen.list
    // require State::bind to have initialized this heap already.
    let heap = descriptor::heap(state.heaps[0] as This);
    let owner = heap.published_owner().ok_or("missing bound vertex view heap")?;
    let host = owner.as_ref();
    if heap.samplers() || host.is_sampler()
        || host.title_null().checked_add(1) != Some(HEAP_RAW)
        || larp_shader::emit::heap_view_slot() != HEAP_RAW
        || larp_shader::emit::view_heap_limit() != HEAP_NULL
    {
        return Err("unexpected vertex heap layout");
    }
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    if state.record_view_heap != host.heap.as_raw() as usize {
        return Err("different physical vertex heap");
    }
    let first = host.gpu_handle(0).ptr;
    let step = host.gpu_handle(1).ptr.checked_sub(first).ok_or("invalid heap step")?;
    let Physical { cbv_gpu, texture_slot } = physical(&state.sent.args[0], roots, first, step)
        .ok_or("missing physical vertex roots or invalid slot")?;
    let observed = match roots.constants_source.record(state, heap) {
        Some(DecodedRecord::Constant(address, size)) => constant_range(address, size),
        Some(DecodedRecord::Staged(r)) => match descriptor::view_of_record(&r) {
            Some(View::Constant(address, size)) => constant_range(address, size),
            _ => None,
        },
        None => None,
    };
    let cbv_record = observed.ok_or("missing or truncated b128 source")?;
    let cbv_source = constants(state, before.list, cbv_record, cbv_gpu)
        .ok_or("conflicting b128 physical and guest ranges")?;
    let Some(DecodedRecord::Staged(texture_record)) = roots.texture_source.record(state, heap) else {
        return Err("missing vertex texture record");
    };
    let slot_path = slot_path(state, host, &texture_record, texture_slot)
        .ok_or("vertex texture slot lacks a matching live binding")?;
    if slot_path == Slot::Single
        && state.table_srv_cache_key != (
            before.list, before.refresh, before.descriptors, state.seen.objects_emptied, stage::moved(),
        )
    {
        return Err("vertex single slot cache generation expired");
    }
    if epoch(state, list, p)? != before {
        return Err("vertex binding epochs changed");
    }
    Ok(Plan {
        state, pipeline: p, texture_record,
        ia, positions, cbv_gpu, cbv_record, cbv_source, texture_slot,
        slot_path, epoch: before, roots, view,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D12::D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA;

    #[test]
    fn original_semantic_full_layout_and_bytecode_are_one_contract() {
        let table = "b28abf91dd5404cbba4d68ec64b6651fa40c9461fe24e75881e5443d28b6fec1";
        let indexed = "539c479722729aef42bb37b67e0e5703ce035c42b3f7cd83c702325d09351670";
        let e = D3D12_INPUT_ELEMENT_DESC {
            Format: DXGI_FORMAT_R32G32_FLOAT,
            ..Default::default()
        };
        let check = |name: &[u8], element: &D3D12_INPUT_ELEMENT_DESC| {
            Contract::reviewed(name, element, 3697, table)
        };
        assert_eq!(check(b"POSITION", &e), Some(Contract(Mode::Table)));
        assert_eq!(Contract::reviewed(b"POSITION", &e, 3641, indexed), Some(Contract(Mode::Indexed)));
        assert_eq!(Contract::reviewed(b"POSITION", &e, 3641, table), None);
        assert_eq!(Contract::reviewed(b"POSITION", &e, 3697, &table[..63]), None);
        assert_eq!(check(b"POSITION0", &e), None);
        for bad in [
            D3D12_INPUT_ELEMENT_DESC { InputSlot: 1, ..e },
            D3D12_INPUT_ELEMENT_DESC { SemanticIndex: 1, ..e },
            D3D12_INPUT_ELEMENT_DESC { Format: Default::default(), ..e },
            D3D12_INPUT_ELEMENT_DESC { AlignedByteOffset: 4, ..e },
            D3D12_INPUT_ELEMENT_DESC { InstanceDataStepRate: 1, ..e },
            D3D12_INPUT_ELEMENT_DESC { InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA, ..e },
        ] {
            assert_eq!(check(b"POSITION", &bad), None);
        }
        let mut desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC::default();
        desc.InputLayout.NumElements = 2;
        // SAFETY: no data pointers, rejected before inspection.
        assert_eq!(unsafe { Contract::from_pso(&desc) }, None);
    }

    #[test]
    fn original_strip_only_and_exact_sixth_element_extent() {
        let e = Input { slot: 0, format: 16, offset: 0, per_instance: false };
        assert!(invocation(STRIP, 5, Some(5), 1, &[e]));
        assert!(!invocation(Draw::Direct([3, 1, 0, 0]), 5, Some(5), 1, &[e]));
        assert!(!invocation(STRIP, 4, Some(4), 1, &[e]));
        assert!(!invocation(STRIP, 5, Some(4), 1, &[e]));
        assert!(!invocation(STRIP, 5, Some(5), 1, &[e, e]));
        assert!(!invocation(STRIP, 5, Some(5), 1, &[Input { per_instance: true, ..e }]));
        for stride in [8, 12, 16, 64, 2048] {
            let v = VertexView { address: 1024, size: 5 * stride + 8, stride };
            let limit = 128 + u64::from(v.size);
            let expected = [3, 4, 5].map(|i| 128 + i * u64::from(stride));
            assert_eq!(positions(v, 128, limit), Some(expected));
            assert_eq!(positions(v, 128, limit - 1), None);
            assert_eq!(positions(VertexView { size: v.size - 1, ..v }, 128, limit), None);
            assert_eq!(positions(v, u64::MAX - 3, u64::MAX), None);
        }
        for stride in [0, 4, 7, 9, 2049, u32::MAX] {
            let v = VertexView { address: 1024, size: u32::MAX, stride };
            assert_eq!(positions(v, 0, u64::MAX), None);
        }
    }

    #[test]
    fn b128_needs_all_three_rows_at_the_bound_offset() {
        for size in 0..48 {
            assert!(constant_range(1024, size).is_none());
            assert_eq!(constant_offset(0x1100, 0x1000, 1 << 22, 256, u64::from(size)), None);
        }
        assert_eq!(constant_range(1024, 48), Some((1024, 48)));
        assert_eq!(constant_range(0, 256), None);
        assert_eq!(constant_range(u64::MAX - 46, 48), None);
        assert_eq!(constant_offset(0x1100, 0x1000, 304, 256, 48), Some(256));
        assert_eq!(constant_offset(0x1100, 0x1000, 303, 256, 48), None);
        assert_eq!(constant_offset(0x1100, 0x1000, 512, 0, 48), None);
        assert_eq!(constant_offset(0x1104, 0x1000, 512, 260, 48), None);
        assert_eq!(constant_offset(0x1100, 0x1000, u64::MAX, 256, 48), None);
    }

    const FIRST: u64 = 0x20_0000;
    const STEP: u64 = 32;
    const SLOT: u32 = 844_567;

    fn args(target: SrvTarget) -> (RootArgs, Roots) {
        let mut args = RootArgs::default();
        args.begin();
        // Include a different stage's data before this parameter.
        let _ = args.changed_words(4, &[9; 12]);
        let roots = Roots {
            data: 0, cbv: 1, texture: target,
            constants_source: Entry { table: 0, entry: 4 },
            texture_source: Entry { table: 1, entry: 5 },
        };
        args.change(1, Arg::Cbv, 0x500);
        match target {
            SrvTarget::Table(i) => {
                let _ = args.changed_words(0, &[0; 12]);
                args.change(i, Arg::Table, FIRST + STEP * u64::from(SLOT));
            }
            SrvTarget::Word(_) => {
                let _ = args.changed_words(0, &[91, 0, SLOT, 19]);
            }
        }
        (args, roots)
    }

    fn snapshot(texture: SrvTarget) -> Bound {
        let (args, roots) = args(texture);
        Bound {
            at: Epoch {
                list: 3, refresh: 2, indirect: 11, descriptors: 42, textures: 5,
                frame: 66, part: 9, live: 7, generation: args.generation,
            },
            pso: 1, root: 2, heaps: [3, 4], view_heap: 5,
            target: 6, target_last: Some(4), publication: Some(17), roots,
            values: arguments(&args, roots).unwrap(),
        }
    }

    #[test]
    fn refusals_keep_the_first_reason_and_never_supply_payloads() {
        let refused = Witness(Box::new(Err("refused")));
        assert!(refused.sealed().is_none());
        let vs = snapshot(SrvTarget::Word(2));
        let expected = vs.after_targets().unwrap();
        assert_eq!(expected.difference(expected, "ia"), "ia");
        let changed = Bound { at: Epoch { descriptors: 99, ..expected.at }, ..expected };
        assert_eq!(expected.difference(changed, "ia"), "vertex descriptor sequence advanced");
        assert_eq!(vs.observed(changed, vs.at.cbv_key(), Some(changed.at.ia_key())), None);
        assert_eq!(std::mem::size_of::<Option<Witness>>(), std::mem::size_of::<usize>());
    }

    #[test]
    fn exact_vs_edge_requires_the_prewrite_cache_and_a_single_nonwrapping_bump() {
        let vs = snapshot(SrvTarget::Word(2));
        let key = (3, 2, 11, 42);
        let mut post = vs;
        post.at.indirect = 12;
        assert!(vs.same_bind(vs, key));
        assert!(!vs.same_bind(post, key));
        assert!(vs.exact_edge(post, key));
        for stale in [(4, 2, 11, 42), (3, 3, 11, 42), (3, 2, 10, 42), (3, 2, 12, 42), (3, 2, 11, 43)] {
            assert!(!vs.same_bind(vs, stale));
            assert!(!vs.exact_edge(post, stale));
            assert_eq!(vs.observed(post, stale, Some(post.at.ia_key())), None);
        }
        for epoch in [0, 10, 11, 13, u64::MAX] {
            let bad = Bound { at: Epoch { indirect: epoch, ..post.at }, ..post };
            assert!(!vs.exact_edge(bad, key));
            assert_eq!(vs.observed(bad, key, Some(post.at.ia_key())), None);
        }
        let last = Bound { at: Epoch { indirect: u64::MAX, ..vs.at }, ..vs };
        let wrapped = Bound { at: Epoch { indirect: 0, ..vs.at }, ..vs };
        assert!(!last.exact_edge(wrapped, last.at.cbv_key()));
        assert_eq!(last.observed(wrapped, last.at.cbv_key(), Some(vs.at.ia_key())), None);
    }

    #[test]
    fn vertex_edge_rejects_any_different_recording_or_binding_on_either_side() {
        let vs = snapshot(SrvTarget::Table(2));
        let key = vs.at.cbv_key();
        let at = vs.at;
        for changed in [
            Bound { at: Epoch { list: 13, ..at }, ..vs },
            Bound { at: Epoch { refresh: 7, ..at }, ..vs },
            Bound { at: Epoch { descriptors: 2, ..at }, ..vs },
            Bound { at: Epoch { frame: 88, ..at }, ..vs },
            Bound { at: Epoch { generation: 7, ..at }, ..vs },
            Bound { at: Epoch { live: 8, ..at }, ..vs },
            Bound { at: Epoch { textures: 6, ..at }, ..vs },
            Bound { at: Epoch { part: 10, ..at }, ..vs },
            Bound { pso: 55, ..vs },
            Bound { root: 55, ..vs },
            Bound { heaps: [3, 55], ..vs },
            Bound { view_heap: 55, ..vs },
            Bound { target: 55, ..vs },
            Bound { target_last: None, ..vs },
            Bound { publication: None, ..vs },
            Bound { publication: Some(18), ..vs },
            Bound { roots: Roots { cbv: 9, ..vs.roots }, ..vs },
            snapshot(SrvTarget::Word(2)),
        ] {
            assert!(!vs.same_bind(changed, key));
            let changed = changed.advanced().unwrap();
            assert!(!vs.exact_edge(changed, key));
            assert_eq!(vs.observed(changed, key, Some(changed.at.ia_key())), None);
        }
    }

    #[test]
    fn generation_alone_does_not_cover_later_setters_under_the_same_signature() {
        for texture in [SrvTarget::Table(2), SrvTarget::Word(2)] {
            let vs = snapshot(texture);
            let (mut args, roots) = args(texture);
            let verify = |a: &RootArgs| {
                assert_eq!(a.generation, vs.at.generation);
                let changed = Bound { values: arguments(a, roots).unwrap(), ..vs };
                assert!(!vs.same_bind(changed, vs.at.cbv_key()));
                assert!(!vs.exact_edge(changed.advanced().unwrap(), vs.at.cbv_key()));
            };
            args.change(1, Arg::Cbv, 0x600);
            verify(&args);
            args.change(1, Arg::Cbv, 0x500);
            let first = usize::from(args.params[0].first);
            args.words[first] ^= 1;
            verify(&args);
            args.words[first] ^= 1;
            match texture {
                SrvTarget::Table(param) => {
                    args.change(param, Arg::Table, FIRST + STEP * u64::from(SLOT + 1));
                }
                SrvTarget::Word(_) => args.words[first + 2] += 1,
            }
            verify(&args);
        }
    }

    #[test]
    fn ia_and_single_target_must_follow_the_sealed_vertex_edge() {
        let vs = snapshot(SrvTarget::Word(2));
        let key = vs.at.cbv_key();
        let ia = ((3, 2), 42, 66, 1);
        let post = vs.advanced().unwrap();
        for invalid in [
            None, Some(((4, 2), 42, 66, 1)), Some(((3, 3), 42, 66, 1)),
            Some(((3, 2), 43, 66, 1)), Some(((3, 2), 42, 67, 1)), Some(((3, 2), 42, 66, 2)),
        ] {
            assert_eq!(vs.observed(post, key, invalid), None);
        }
        for (last, writes) in [(None, 5), (Some(4), 5), (Some(crate::host::TEXTURE_READ), 6)] {
            let before = Bound { target_last: last, ..vs };
            for textures in [4, 5, 6, 7] {
                let now = Bound { at: Epoch { textures, ..post.at }, ..post };
                assert_eq!(before.observed(now, key, Some(ia)), (textures == writes).then_some(now.at));
                assert_eq!(before.observed(Bound { target_last: None, ..now }, key, Some(ia)), None);
            }
        }
        let full = Bound {
            at: Epoch { textures: u64::MAX, ..vs.at },
            target_last: Some(crate::host::TEXTURE_READ), ..vs
        };
        let wrapped = Bound { at: Epoch { textures: 0, ..post.at }, ..post };
        assert_eq!(full.observed(wrapped, key, Some(ia)), None);
    }

    #[test]
    fn same_read_via_table_or_index_requires_complete_current_root_values() {
        for target in [SrvTarget::Table(2), SrvTarget::Word(2)] {
            let (mut a, r) = args(target);
            let resolve = |a: &RootArgs| physical(a, r, FIRST, STEP);
            assert_eq!(resolve(&a), Some(Physical { cbv_gpu: 0x500, texture_slot: SLOT }));
            for gpu in [0, 1, 0x504] {
                a.change(1, Arg::Cbv, gpu);
                assert_eq!(resolve(&a), None);
            }
            a.change(1, Arg::Srv, 0x500);
            assert_eq!(resolve(&a), None);
            a.change(1, Arg::Cbv, 0x500);
            a.params[0].len -= 1;
            assert_eq!(resolve(&a), None);
            a.params[0].len += 1;
            a.params[0].kind = 0;
            assert_eq!(resolve(&a), None);
            a.params[0].kind = Arg::Constants as u8;
            assert!(resolve(&a).is_some());
            a.begin();
            assert_eq!(resolve(&a), None);
        }
    }

    #[test]
    fn vertex_texture_rejects_unbound_rows_bad_handles_and_known_nulls() {
        let (mut table, t) = args(SrvTarget::Table(2));
        let (mut indexed, i) = args(SrvTarget::Word(2));
        assert_eq!(physical(&table, t, FIRST, 0), None);
        for handle in [FIRST - STEP, FIRST + STEP * u64::from(SLOT) + 1, u64::MAX] {
            table.change(2, Arg::Table, handle);
            assert_eq!(physical(&table, t, FIRST, STEP), None);
        }
        for slot in [0, HEAP_RAW - 1, HEAP_RAW, HEAP_NULL, u32::MAX] {
            table.change(2, Arg::Table, FIRST + STEP * u64::from(slot));
            let _ = indexed.changed_words(0, &[SLOT, 0, slot, SLOT]);
            assert_eq!(physical(&table, t, FIRST, STEP), None);
            assert_eq!(physical(&indexed, i, FIRST, STEP), None);
        }
        for row in [1, 2, u32::MAX] {
            let _ = indexed.changed_words(0, &[0, row, SLOT, 0]);
            assert_eq!(physical(&indexed, i, FIRST, STEP), None);
        }
        assert!(texture_hint(SLOT, 2, 0, None));
        assert!(!texture_hint(SLOT, 2, 0, Some(SLOT)));
        assert!(!texture_hint(SLOT, 2, 4, None));
        for shape in [0, 7, 11, 0x42, 0x82] {
            assert!(!texture_hint(SLOT, shape, 0, None));
        }
    }
}
