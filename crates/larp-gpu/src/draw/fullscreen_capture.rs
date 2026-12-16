//! Private inventory of the original fullscreen draw, with an optional
//! same-list image comparison. An opt-in complete input snapshot can be
//! independently checked against the original output before any replays.

mod bundle;
mod call;
mod compact;
mod payloads;
mod textures;
pub(crate) use textures::note_split;
mod twin;
pub(crate) mod vertex;

pub(super) use call::Draw;

type GradeLease = Option<Box<crate::descriptor::host::grade_bundle::GradeBundle>>;

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::{Arg, Had, HostList, HostPipeline, Root, RootArgs, State, This};
use crate::barriers;

// Shader order in scripts/fullscreen_reference.py. Three constants, three
// raw views, twenty typed views. Each pair is (guest table, 32-byte entry).
const ENTRIES: [(usize, u32); 26] = [
    (1, 42),
    (1, 41),
    (1, 40),
    (0, 4),
    (0, 6),
    (1, 3),
    (1, 38),
    (1, 4),
    (1, 36),
    (0, 21),
    (1, 37),
    (1, 29),
    (1, 39),
    (1, 22),
    (1, 18),
    (1, 32),
    (1, 24),
    (1, 35),
    (1, 6),
    (1, 31),
    (1, 0),
    (1, 8),
    (1, 14),
    (1, 1),
    (1, 5),
    (1, 33),
];
const TABLE_BYTES: usize = 4 * ENTRIES.len();

/// A staged slot can have been named by a different draw on the same
/// list. Verify the current replacement's table-read obligations too.
pub(crate) fn binding_contract(ps: &crate::pipeline::host::Stage) -> bool {
    use larp_shader::ResourceType::{Cbv, Srv};
    ENTRIES.iter().enumerate().all(|(i, &(table, k))| {
        let want = if i < 3 { Cbv } else { Srv };
        ps.plan.tables.iter().find(|p| usize::from(p.slot) == table).is_some_and(|p| {
            p.every_slot && p.halves.is_empty()
                && p.named.get(k as usize).copied().flatten() == Some(want)
        })
    })
}

struct Request {
    path: PathBuf,
    after: crate::frame::capture::Start,
    claimed: AtomicBool,
    notices: AtomicU64,
}

#[derive(Clone, Copy, Debug)]
enum Site {
    Draw(Draw),
    Mesh,
    Indirect(u32),
}

impl Site {
    fn class(self) -> u32 {
        match self {
            Self::Draw(Draw::Direct(_)) => 0,
            Self::Draw(Draw::Indexed { .. }) => 1,
            Self::Mesh => 2,
            Self::Indirect(0) => 3,
            Self::Indirect(1) => 4,
            Self::Indirect(10) => 5,
            Self::Indirect(_) => 6,
        }
    }
}

#[derive(Clone, Copy)]
enum Notice {
    Active,
    NoPipeline,
    OtherVertex,
    Waiting,
    Unsupported,
}

impl Request {
    // One sample per reason and physical command class, including racing
    // recorders. Unrelated draws need no atomic read-modify-write after it.
    fn first(&self, site: Site, notice: Notice) -> bool {
        let bit = 1u64 << (8 * notice as u32 + site.class());
        self.notices.load(Relaxed) & bit == 0 && self.notices.fetch_or(bit, Relaxed) & bit == 0
    }
}

#[inline]
fn request() -> Option<&'static Request> {
    static REQUEST: OnceLock<Option<Request>> = OnceLock::new();
    REQUEST
        .get_or_init(|| {
            let path = PathBuf::from(std::env::var_os("LARP_FULLSCREEN_CAPTURE")?);
            if !cfg!(windows) || crate::host::on_wine() {
                tracing::warn!("fullscreen inventory requires the Windows D3D12 path");
                return None;
            }
            if !path.is_absolute()
                || path.extension().and_then(|s| s.to_str()) != Some("fsprobe")
                || !matches!(path.try_exists(), Ok(false))
            {
                tracing::warn!(
                    "LARP_FULLSCREEN_CAPTURE requires an absolute new .fsprobe directory"
                );
                return None;
            }
            let after = match std::env::var("LARP_FULLSCREEN_AFTER") {
                Err(std::env::VarError::NotPresent) => crate::frame::capture::Start::Absolute(120),
                value => match value.ok().and_then(|s| crate::frame::capture::Start::parse(&s, 0)) {
                    Some(n) => n,
                    None => {
                        tracing::warn!("LARP_FULLSCREEN_AFTER requires an unsigned present count or pan+N");
                        return None;
                    }
                },
            };
            tracing::info!(
                ?after,
                twin = std::env::var_os("LARP_FULLSCREEN_TWIN").is_some(),
                "fullscreen inventory armed"
            );
            Some(Request {
                path,
                after,
                claimed: AtomicBool::new(false),
                notices: AtomicU64::new(0),
            })
        })
        .as_ref()
}

pub(crate) fn twin_requested() -> bool {
    std::env::var_os("LARP_FULLSCREEN_TWIN").is_some() && request().is_some()
}

fn argument(args: &RootArgs, param: u32, kind: Arg) -> Option<&Had> {
    let had = args.params.get(param as usize)?;
    (had.generation == args.generation && had.kind == kind as u8).then_some(had)
}

fn table_indices(ud: &[u32; 12], capacity: u64) -> Option<[u32; ENTRIES.len()]> {
    let mut indices = [0; ENTRIES.len()];
    for (index, (table, entry)) in indices.iter_mut().zip(ENTRIES) {
        let address = ud[8 + table].checked_add(entry * 32)?;
        *index = address >> 5;
        if address & 31 != 0 || (u64::from(*index) + 1) * 4 > capacity {
            return None;
        }
    }
    Some(indices)
}

struct Lookup {
    buffer: ID3D12Resource,
    staged: Option<[u32; 3]>,
    compact: Option<compact::Proof>,
    observed: Option<compact::Packet>,
}

fn lookup_words(
    state: &State,
    p: &HostPipeline,
    list: &HostList,
    out: &mut String,
) -> Option<Lookup> {
    let stage = &p.stages[1];
    let args = &state.sent.args[0];
    writeln!(
        out,
        "root_constants={:?}\nroot_srvs={:?}",
        stage.user_data, stage.root_srvs
    )
    .ok()?;
    let (param, count) = stage.user_data?;
    let constants = argument(args, param, Arg::Constants)?;
    if count != 12 || constants.len != 12 {
        return None;
    }
    let first = usize::from(constants.first);
    let ud: &[u32; 12] = args.words.get(first..first + 12)?.try_into().ok()?;
    writeln!(out, "pixel_words={ud:?}").ok()?;
    let binding = |slot, kind| {
        let &(_, param) = stage.root_srvs.iter().find(|&&(reg, _)| reg == slot)?;
        Some(argument(args, param, kind)?.value)
    };
    let table = binding(larp_shader::emit::SLOT_TABLES, Arg::Table)?;
    let shifts = binding(larp_shader::emit::SLOT_SHIFTS, Arg::Srv)?;
    if state.heaps[0] == 0 || state.host_heaps != state.heaps {
        return None;
    }
    let heap = crate::descriptor::heap(state.heaps[0] as This);
    let host = heap.host()?;
    if heap.samplers() || host.shifts_gpu()? != shifts {
        return None;
    }
    #[cfg(all(windows, not(feature = "diagnostics")))]
    if state.record_view_heap != host.heap.as_raw() as usize {
        return None;
    }
    let heap_key = std::ptr::from_ref(heap) as usize;
    let mut chunks = state
        .list_views
        .iter()
        .filter_map(|(&(key, chunk), &slot)| {
            (key == heap_key && chunk != 0 && host.gpu_handle(slot).ptr == table).then_some(chunk)
        });
    let chunk_key = chunks.next()?;
    let chunk = list.capture_scratch(chunk_key)?;
    if chunks.next().is_some() {
        return None;
    }
    // SAFETY: the list owns this upload chunk. State::place made the
    // corresponding raw SRV at byte zero across its entire width.
    let capacity = unsafe { chunk.GetDesc() }.Width;
    let indices = table_indices(ud, capacity)?;
    let staged = twin::staged_words(state, list.id(), heap_key, chunk_key, ud[9]);
    writeln!(out, "table_indices={indices:?}\nshift_buffer_bound=true").ok()?;
    // Validate each guest handle against the currently bound heap. A
    // recording-time view can change before submission, so this is only
    // a hint for designing the independent capture of the real inputs.
    for (i, (table, entry)) in ENTRIES.into_iter().enumerate() {
        let observed = (|| {
            let &Root::Table(base) = state.graphics.get(table)? else {
                return None;
            };
            let handle = base.checked_add(u64::from(entry) * 32)?;
            let index = heap.index(handle)?;
            if heap.handle(index)? != handle {
                return None;
            }
            let view = crate::descriptor::view(handle)?;
            Some((index, host.slot_shift(index), host.slot_shape(index), view))
        })();
        writeln!(out, "recording_view[{i}]={observed:?}").ok()?;
    }
    let buffer = readback(TABLE_BYTES as u64)?;
    list.keep(&buffer);
    list.keep(&chunk);
    // SAFETY: COPY_DEST is the readback heap's only state. These list
    // words are read from the same upload or GPU upload chunk as the
    // pixel shader, after the submission's fills. All regions fit.
    unsafe {
        for (i, index) in indices.into_iter().enumerate() {
            list.list
                .CopyBufferRegion(&buffer, i as u64 * 4, &chunk, u64::from(index) * 4, 4);
        }
    }
    let packed = p.grade.as_ref().is_some_and(|t| t.variant != crate::pipeline::host::grade::Variant::Constants);
    let observed = if staged.is_some() && (packed || crate::descriptor::host::physical::enabled()) {
        compact::observe(state, list.id(), heap_key, chunk_key, [ud[8], ud[9]], capacity)
    } else {
        None
    };
    let compact = observed.filter(|_| packed).and_then(|packet| packet.stage(list, host.shifts_buffer()?));
    Some(Lookup { buffer, staged, compact, observed })
}

fn readback(bytes: u64) -> Option<ID3D12Resource> {
    let properties = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Flags: D3D12_RESOURCE_FLAG_NONE,
        ..crate::poolheap::buffer_desc(bytes)
    };
    let mut buffer: Option<ID3D12Resource> = None;
    let device = &crate::host::host()?.device;
    // SAFETY: a private buffer with the sole state valid for readback.
    unsafe {
        device
            .CreateCommittedResource(
                &properties,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )
            .ok()?;
        let buffer = buffer?;
        crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &properties, &buffer);
        Some(buffer)
    }
}

#[derive(Clone, Copy)]
struct Shape {
    format: i32,
    width: usize,
    height: usize,
    row: usize,
}

fn shape(desc: D3D12_RESOURCE_DESC) -> Option<Shape> {
    let bpp = match desc.Format.0 {
        9..=14 => 8,
        23..=32 | 87 | 88 | 90..=93 => 4,
        _ => return None,
    };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || !(1..=4096).contains(&desc.Width)
        || !(1..=2160).contains(&desc.Height)
        || desc.MipLevels != 1
        || desc.DepthOrArraySize != 1
        || desc.SampleDesc.Count != 1
        || desc.SampleDesc.Quality != 0
    {
        return None;
    }
    let width = desc.Width as usize;
    Some(Shape {
        format: desc.Format.0,
        width,
        height: desc.Height as usize,
        row: width * bpp,
    })
}

struct Copy {
    buffer: ID3D12Resource,
    row: usize,
    pitch: usize,
    rows: usize,
}

fn copy(list: &HostList, texture: &ID3D12Resource, shape: Shape) -> Option<Copy> {
    let device = &crate::host::host()?.device;
    let [to_copy, restore] = barriers::read_first(texture, 4, false)?;
    barriers::record_textures(&list.list, &[to_copy]);
    let result = crate::capture::read_back(device, &list.list, texture);
    barriers::record_textures(&list.list, &[restore]);
    let (buffer, footprint) = result?;
    // The recording can survive a failed second copy or run again.
    list.keep(&buffer);
    list.keep(texture);
    let f = footprint.Footprint;
    if footprint.Offset != 0
        || f.Format.0 != shape.format
        || f.Width as usize != shape.width
        || f.Height as usize != shape.height
        || f.Depth != 1
        || f.RowPitch as usize != shape.row.next_multiple_of(256)
    {
        return None;
    }
    Some(Copy {
        buffer,
        row: shape.row,
        pitch: f.RowPitch as usize,
        rows: shape.height,
    })
}

pub(super) struct Pending {
    path: &'static Path,
    report: String,
    texture: ID3D12Resource,
    shape: Shape,
    before: Copy,
    words: Option<ID3D12Resource>,
    twin: Option<twin::Images>,
    vertex: Option<vertex::Payload>,
    pixel: Option<payloads::Payload>,
    prelude: textures::Prelude,
    original: Option<Arc<crate::pipeline::host::grade::Original>>,
}

/// Retain semantic inputs to the original PSO only. The table, buffer
/// and sampler locations must be rebuilt from independently checked
/// inputs, never replayed as captured GPU addresses.
fn original_state(
    state: &State, p: &HostPipeline, shape: Shape, report: &mut String,
) -> Option<Arc<crate::pipeline::host::grade::Original>> {
    let original = p.grade.as_ref()?.original.as_ref()?;
    let ([v], [s], [rt]) = (
        state.viewports.as_slice(), state.scissors.as_slice(), state.target_views.as_slice()
    ) else { return None };
    let dims = [shape.width as f32, shape.height as f32];
    let viewport = [v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth];
    let scissor = [s.left, s.top, s.right, s.bottom];
    let blend = state.blend?;
    let stencil = state.stencil?;
    let rtv = rt.desc()?;
    if viewport != [0., 0., dims[0], dims[1], 0., 1.]
        || scissor != [0, 0, shape.width as i32, shape.height as i32]
        || blend.iter().any(|x| !x.is_finite()) || stencil > 255
        || rtv.ViewDimension != D3D12_RTV_DIMENSION_TEXTURE2D || rtv.Format.0 != 24 || shape.format != 24
    {
        return None;
    }
    // SAFETY: this exact RTV descriptor selects the Texture2D member.
    let plane = unsafe { rtv.Anonymous.Texture2D };
    if plane.MipSlice != 0 || plane.PlaneSlice != 0 { return None; }
    let (param, width) = p.stages[0].user_data?;
    let words = &state.sent.args[0];
    let bound = argument(words, param, Arg::Constants)?;
    if !matches!(width, 4 | 12) || u32::from(bound.len) != width { return None; }
    let first = usize::from(bound.first);
    let vs = words.words.get(first..first + width as usize)?;
    writeln!(report, "dynamic_viewport={:?}\ndynamic_scissor={scissor:?}\ndynamic_blend={:?}\ndynamic_stencil={stencil}\ndynamic_rtv=[24, 4, 0, 0]\ndynamic_vertex={vs:?}",
        viewport.map(f32::to_bits), blend.map(f32::to_bits)).ok()?;
    Some(original.clone())
}

// Leave only the cached option and claim check on the disabled replay path.
#[inline]
fn candidate(state: &State, site: Site) -> Option<(&'static Request, &HostPipeline, u64)> {
    let request = request()?;
    if request.claimed.load(Relaxed) {
        return None;
    }
    let (p, presented) = inspect(request, state, site)?;
    Some((request, p, presented))
}

// Observe all physical graphics command classes. Never guess GPU indirect
// arguments or translate a mesh dispatch into an ordinary triangle.
fn inspect<'a>(request: &Request, state: &'a State, site: Site) -> Option<(&'a HostPipeline, u64)> {
    let presented = crate::queue::presented();
    let starts = request.after.first(0);
    let active = starts.is_some_and(|start| presented >= start);
    if active && request.first(site, Notice::Active) {
        tracing::info!(presented, ?starts, class = site.class(), "fullscreen inventory scanning graphics class");
    }
    let Some(p) = crate::pipeline::peek_host_pipeline(state.pipeline as This) else {
        if active && request.first(site, Notice::NoPipeline) {
            tracing::warn!(presented, ?site, "fullscreen inventory skipped unavailable prepared pipeline");
        }
        return None;
    };
    if !p.stages.iter().any(|s| s.shader.hash == "7c649c422f6208e4") {
        return None;
    }
    if !active {
        if request.first(site, Notice::Waiting) {
            tracing::info!(presented, ?starts, ?site, "fullscreen inventory saw grading pixel before capture window");
        }
        return None;
    }
    if p.compute || p.mesh || !matches!(p.stages.as_slice(), [vs, ps]
        if vs.shader.stage == "vertex" && vs.shader.hash == "7affbd5bbaa830f3"
        && ps.shader.stage == "pixel" && ps.shader.hash == "7c649c422f6208e4")
    {
        if request.first(site, Notice::OtherVertex) {
            tracing::warn!(presented, ?site, mesh = p.mesh, stages = p.stages.len(),
                "fullscreen inventory skipped grading pixel without the exact vertex pair");
        }
        return None;
    }
    let reason = match site {
        Site::Mesh => Some("mesh dispatch"),
        Site::Indirect(_) => Some("indirect arguments not proven"),
        Site::Draw(draw) if !draw.triangle() => Some("expected one three-element instance"),
        Site::Draw(draw) if p.rects != crate::pipeline::host::RectMode::None
            || !state.topology_set || !draw.supported(state.topology, state.host_topology) =>
                Some("unsupported physical topology, offset or expansion"),
        Site::Draw(_) => None,
    };
    if let Some(reason) = reason {
        if request.first(site, Notice::Unsupported) {
            tracing::warn!(presented, ?site, reason, topology = state.topology, host = ?state.host_topology,
                "fullscreen inventory skipped unsupported grading command");
        }
        return None;
    }
    Some((p, presented))
}

#[inline]
pub(super) fn mesh(state: &State) {
    let _ = candidate(state, Site::Mesh);
}

#[inline]
pub(super) fn indirect(state: &State, kind: u32) {
    let _ = candidate(state, Site::Indirect(kind));
}

#[inline]
pub(super) fn begin(state: &mut State, list: &HostList, draw: Draw) -> Option<Box<Pending>> {
    let (request, p, presented) = candidate(state, Site::Draw(draw))?;
    // Consume even a rejected attempt. Never keep allocating on failure.
    if request.claimed.swap(true, Relaxed) || state.grade_lease.is_some() {
        return None;
    }
    tracing::info!(presented, ?draw, list = list.id(), "fullscreen inventory claimed grading command");
    let mut lease = None;
    let result = record(state, list, p, request, presented, draw, &mut lease);
    // Even a failed readback can follow a successfully recorded draw.
    if lease.is_some() {
        state.grade_lease = lease;
    }
    match result {
        Ok(pending) => Some(Box::new(pending)),
        Err(reason) => {
            tracing::warn!(reason, presented, "fullscreen inventory refused");
            None
        }
    }
}

fn record(
    state: &State,
    list: &HostList,
    p: &HostPipeline,
    request: &'static Request,
    presented: u64,
    draw: Draw,
    lease: &mut GradeLease,
) -> Result<Pending, &'static str> {
    let ps = &p.stages[1];
    if state.host_pipeline != p.pso.as_raw() as usize
        || state.host_roots[0] != p.root.as_raw() as usize
        || !ps.translated().replaced
        || ps.quad
        || ps.fallback
        || ps.lean
        || !ps.promoted_cbvs.is_empty()
        || !ps.promoted_table_srvs.is_empty()
        || list.queries().open()
        || list.compute
        || state.kept_list != list.id()
        || !state.kept_ptrs.contains(&state.host_pipeline)
        || !state.kept_ptrs.contains(&state.host_roots[0])
        || !state.noted_pipelines.contains(&state.host_pipeline)
        || p.pso_unk.is_none()
        || p.root_unk.is_none()
        || state.host_heaps != state.heaps
        || state.pending_replay
        || state.dirty_targets
    {
        return Err("unexpected pipeline variant, binding or open query");
    }
    let evidence = call::inputs(state, list, p, draw)?;
    let code = ps
        .shader
        .dxil_bytes(false, false)
        .ok_or("missing pixel code")?;
    let digest = blake3::hash(&code);
    if code.len() != 16960 || digest.to_hex().as_str() != crate::pipeline::host::grade::ORIGINAL {
        return Err("pixel program differs from measured original");
    }
    let ([key], [view]) = (state.targets.as_slice(), state.target_views.as_slice()) else {
        return Err("expected one bound color view");
    };
    if *key == 0
        || view.resource as usize != *key
        || state.depth != 0
        || state.depth_handle != 0
        || state.depth_view.is_some()
        || state.target_handles.len() != 1
        || !state.targets_set
        || state.targets_noted != Some((list.uses_key(), 0))
        || p.samples != 1
    {
        return Err("unexpected target, depth or sample count");
    }
    let target = crate::resource::host_copy_made(*key as This).ok_or("target unavailable")?;
    if list.last_use(&target) != Some(4) {
        return Err("unknown render target layout");
    }
    // SAFETY: live host texture held by the current recording.
    let desc = unsafe { target.texture.GetDesc() };
    let shape = shape(desc).ok_or("unsupported target shape")?;
    let rtv = view.desc().map(|v| (v.Format.0, v.ViewDimension.0));
    let mut report = format!(
        "FS_PROBE_3\nreplay_allowed=false\ncomplete=false\nsubmission_receipt=launcher\n\
        missing=host_view_identity,raw_shifts,resource_payloads,vertex_and_pso_reconstruction,original_output_replay\n\
        presents_at_record={presented}\nlist={}\nvertex={}\npixel={}\npixel_blake3={digest}\n\
        state={:?}\nsample_mask={}\nvertex_slots={}\ninputs={}\ntopology={:?}\n\
        target={desc:?}\nrtv={rtv:?}\nwidth={}\nheight={}\nformat={}\nrow_bytes={}\n\
        viewports={:?}\nscissors={:?}\nblend={:?}\nstencil={:?}\n",
        list.id(),
        p.stages[0].shader.hash,
        ps.shader.hash,
        p.state,
        p.sample_mask,
        p.slots,
        p.inputs.len(),
        state.host_topology,
        shape.width,
        shape.height,
        shape.format,
        shape.row,
        state.viewports,
        state.scissors,
        state.blend,
        state.stencil
    );
    writeln!(report, "title_topology={}\nexpanded=false", state.topology).map_err(|_| "topology inventory")?;
    evidence.describe(&mut report).map_err(|_| "draw inventory")?;
    // Optional evidence from the physical vertex binding. A declined
    // observation cannot change either the title draw or the CBV trial.
    let observation = p.grade.as_ref()
        .and_then(|t| t.vertex.as_ref())
        .ok_or("no audited vertex layout")
        .and_then(|contract| vertex::plan(state, list, p, draw, contract));
    match &observation {
        Ok(plan) => plan.describe(&mut report),
        Err(reason) => writeln!(report, "vs_unavailable={reason}"),
    }
    .map_err(|_| "vertex inventory")?;
    // last_use is the logical state. Native barriers queued by the title
    // must execute before our copies, even if the twin later declines.
    list.note_gpu_work();
    let physical = crate::descriptor::host::physical::enabled();
    let original = if physical { original_state(state, p, shape, &mut report) } else { None };
    let mut prelude = textures::Prelude::default();
    let vertex = if physical {
        match observation.and_then(|plan| plan.capture(list, &mut prelude)) {
            Ok(payload) => Some(payload),
            Err(reason) => {
                writeln!(report, "vs_payload_unavailable={reason}").ok();
                None
            }
        }
    } else { None };
    let mut words = lookup_words(state, p, list, &mut report);
    let before = copy(list, &target.texture, shape).ok_or("first readback unavailable")?;
    let twin = if std::env::var_os("LARP_FULLSCREEN_TWIN").is_some() {
        let images = match &mut words {
            Some(Lookup { staged: Some(staged), compact, .. }) => {
                twin::record(state, p, list, &target.texture, shape, *staged, compact.take(), draw, lease)
            }
            Some(_) => Err("ambiguous staged constant placement"),
            None => Err("unresolved GPU table"),
        };
        match images {
            Ok(pair) => Some(pair),
            Err(reason) => {
                tracing::warn!(reason, "fullscreen twin unavailable");
                writeln!(report, "twin_unavailable={reason}").ok();
                None
            }
        }
    } else { None };
    let pixel = if physical && twin.is_some() {
        let inputs = words.as_ref().and_then(|w| Some((w.staged?, w.observed?)));
        let capture = inputs.filter(|_| binding_contract(ps))
            .ok_or("unproven physical tables")
            .and_then(|(constants, packet)| {
                payloads::capture(state, list, &target.texture, constants, &packet, &mut prelude)
            });
        match capture {
            Ok(payload) => Some(payload),
            Err(reason) => {
                writeln!(report, "physical_unavailable={reason}").ok();
                None
            }
        }
    } else { None };
    tracing::info!(
        presented,
        table = words.is_some(),
        "fullscreen inventory recorded before original draw"
    );
    Ok(Pending {
        path: &request.path,
        report,
        texture: target.texture.clone(),
        shape,
        before,
        words: words.map(|v| v.buffer),
        twin,
        vertex,
        pixel,
        prelude,
        original,
    })
}

type Pair = (Box<Pending>, Copy, Arc<Recording>);
static SUBMITTED: OnceLock<(u64, Mutex<Option<Pair>>)> = OnceLock::new();

/// Called under Host::submit's serialization after this recording's
/// deferred steps and predecessor preludes, before its layout entries.
/// With no one-shot capture the fast path has only the OnceLock check.
#[inline]
pub(crate) fn before_list(list: &HostList) -> Option<ID3D12CommandList> {
    let (id, pair) = SUBMITTED.get()?;
    if *id != list.id() {
        return None;
    }
    let mut submitted = pair.lock().ok()?;
    let (pending, _, recording) = submitted.as_mut()?;
    if !recording.single() || !crate::descriptor::host::physical::enabled() {
        return None;
    }
    pending.prelude.attach(list)
}

// A fence only retires one execution of a recording. The list can submit
// it again, even after land() has written the files. Keep a reference in
// the deferred host step until reset/release drops the recording. The
// other reference belongs to land(). Only the last drop can certify it.
struct Recording {
    id: u64,
    submissions: std::sync::atomic::AtomicU8,
    saved: OnceLock<blake3::Hash>,
}

impl Recording {
    fn new(id: u64) -> Self {
        Self { id, submissions: 0.into(), saved: OnceLock::new() }
    }

    fn submit(&self) -> bool {
        use std::sync::atomic::Ordering::AcqRel;
        let previous = self.submissions.fetch_update(AcqRel, Relaxed, |n| (n < 2).then_some(n + 1));
        if previous == Ok(1) {
            tracing::warn!(list = self.id, "fullscreen recording submitted again");
        }
        previous == Ok(0)
    }

    fn single(&self) -> bool {
        self.submissions.load(std::sync::atomic::Ordering::Acquire) == 1
    }

    fn receipt(&self) -> Option<&blake3::Hash> {
        self.saved.get().filter(|_| self.single())
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some(hash) = self.receipt() {
            tracing::info!(list = self.id, inventory = %hash, "fullscreen recording closed once");
        }
    }
}

impl Pending {
    pub(super) fn finish(self: Box<Self>, list: &HostList) {
        let Some(after) = copy(list, &self.texture, self.shape) else {
            tracing::warn!("fullscreen inventory refused after second copy failed");
            return;
        };
        let id = list.id();
        let pair = Mutex::new(Some((self, after)));
        let recording = Arc::new(Recording::new(id));
        tracing::info!(list = id, "fullscreen inventory awaiting submission");
        // A recording abandoned before submit drops its callback and
        // consumes the one-shot request without publishing anything.
        list.defer_host(move || {
            if !recording.submit() {
                return;
            }
            if let Some((pending, after)) = pair.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = SUBMITTED.set((id, Mutex::new(Some((pending, after, recording.clone())))));
                tracing::info!(list = id, "fullscreen inventory awaiting retirement");
            }
        });
    }

    fn save(mut self, after: Copy, recording: &Recording) -> io::Result<()> {
        std::fs::create_dir(self.path)?;
        // A missing or refused helper invalidates the physical set. Do
        // not map any of its readbacks or publish an FS_PROBE_4 receipt.
        if let Some(reason) = self.prelude.failure() {
            if self.vertex.take().is_some() {
                writeln!(self.report, "vs_payload_unavailable={reason}").map_err(io::Error::other)?;
            }
            if self.pixel.take().is_some() {
                writeln!(self.report, "physical_unavailable={reason}").map_err(io::Error::other)?;
            }
        }
        // Distinguish input candidates from the old metadata-only format.
        // Save errors leave no inventory. A final single-use receipt,
        // independent descriptor audit and exact copies are still required.
        if self.words.is_some() && self.pixel.is_some() && self.vertex.is_some()
            && self.original.is_some() && self.twin.is_some()
        {
            self.report = self.report.replacen("FS_PROBE_3\n", "FS_PROBE_4\n", 1)
                .replacen("host_view_identity,raw_shifts,resource_payloads,vertex_and_pso_reconstruction,original_output_replay",
                    "independent_inputs,original_output_replay", 1);
        }
        if let Some(buffer) = self.words.take() {
            let words = Copy {
                buffer,
                row: TABLE_BYTES,
                pitch: TABLE_BYTES,
                rows: 1,
            };
            let mut bytes = Vec::with_capacity(TABLE_BYTES);
            words.write(&mut bytes)?;
            let values: Vec<_> = bytes
                .chunks_exact(4)
                .map(|v| u32::from_le_bytes([v[0], v[1], v[2], v[3]]))
                .collect();
            writeln!(self.report, "table_words={values:?}").map_err(io::Error::other)?;
            if let Some(payload) = self.pixel {
                payload.save(self.path, &mut self.report, &values)?;
            }
        } else {
            self.report.push_str("table_words=unavailable\n");
        }
        if let Some(payload) = self.vertex {
            payload.save(self.path, &mut self.report)?;
        }
        if let Some(original) = self.original {
            original.save(self.path, &mut self.report)?;
        }
        for (name, image) in [("before", self.before), ("after", after)] {
            let file = std::fs::File::create_new(self.path.join(format!("{name}.bin")))?;
            let digest = image.write(file)?;
            writeln!(self.report, "{name}_blake3={digest}").map_err(io::Error::other)?;
        }
        if let Some(images) = self.twin {
            images.save(self.path, &mut self.report)?;
        }
        if !recording.single() {
            return Err(io::Error::other("repeated fullscreen recording"));
        }
        // Last file is the inventory, never a replay-ready marker.
        let mut file = std::fs::File::create_new(self.path.join("inventory.txt"))?;
        file.write_all(self.report.as_bytes())?;
        drop(file);
        let _ = recording.saved.set(blake3::hash(self.report.as_bytes()));
        Ok(())
    }
}

fn last_byte(row: usize, pitch: usize, rows: usize, capacity: u64) -> Option<usize> {
    if row == 0 || row > pitch {
        return None;
    }
    let end = (rows.checked_sub(1)?)
        .checked_mul(pitch)?
        .checked_add(row)?;
    (end as u64 <= capacity && end <= isize::MAX as usize).then_some(end)
}

impl Copy {
    fn write(self, mut out: impl io::Write) -> io::Result<blake3::Hash> {
        // SAFETY: caller holds the readback through this recording's fence.
        let capacity = unsafe { self.buffer.GetDesc() }.Width;
        let end = last_byte(self.row, self.pitch, self.rows, capacity)
            .ok_or_else(|| io::Error::other("invalid readback footprint"))?;
        let range = D3D12_RANGE { Begin: 0, End: end };
        let mut data = std::ptr::null_mut();
        // SAFETY: fence completed. Only bytes copied by the GPU enter a
        // slice. Row pitch padding and the tail of the allocation are skipped.
        unsafe {
            self.buffer
                .Map(0, Some(&range), Some(&mut data))
                .map_err(|e| io::Error::other(e.to_string()))?;
            let result = (|| {
                if data.is_null() {
                    return Err(io::Error::other("null readback mapping"));
                }
                let mut hash = blake3::Hasher::new();
                for y in 0..self.rows {
                    let row =
                        std::slice::from_raw_parts(data.cast::<u8>().add(y * self.pitch), self.row);
                    hash.update(row);
                    out.write_all(row)?;
                }
                Ok(hash.finalize())
            })();
            self.buffer.Unmap(0, Some(&D3D12_RANGE::default()));
            result
        }
    }
}

/// The host calls this after the recording's fence, before reuse.
pub(crate) fn land(list: &HostList) {
    let Some((id, pair)) = SUBMITTED.get() else {
        return;
    };
    if list.id() != *id {
        return;
    }
    let Some((pending, after, recording)) = pair.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    if !recording.single() {
        tracing::warn!("fullscreen inventory rejected after repeated submission");
        return;
    }
    match pending.save(after, &recording) {
        Ok(()) => tracing::info!("fullscreen inventory saved, replay remains disabled"),
        Err(error) => tracing::warn!(%error,"fullscreen inventory incomplete"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_resubmit_invalidates_even_a_saved_inventory() {
        let state = Arc::new(Recording::new(1));
        assert!(!state.single());
        assert!(state.submit());
        assert!(state.receipt().is_none());
        let land = state.clone();
        let digest = blake3::hash(b"inventory");
        land.saved.set(digest).unwrap();
        drop(land);
        assert_eq!(state.receipt(), Some(&digest));
        for _ in 0..512 {
            assert!(!state.submit());
            assert!(state.receipt().is_none());
        }
    }

    #[test]
    fn command_notices_are_bounded_and_do_not_claim_the_capture() {
        let request = Request {
            path: PathBuf::new(),
            after: crate::frame::capture::Start::AfterPan(1),
            claimed: AtomicBool::new(false),
            notices: AtomicU64::new(0),
        };
        for site in [
            Site::Draw(Draw::Direct([3, 1, 0, 0])),
            Site::Draw(Draw::Indexed { count: 3, instances: 1, first: 4, base: 7, first_instance: 8 }),
            Site::Mesh, Site::Indirect(0), Site::Indirect(1), Site::Indirect(10), Site::Indirect(123),
        ] {
            for notice in [Notice::Active, Notice::NoPipeline, Notice::OtherVertex,
                           Notice::Waiting, Notice::Unsupported] {
                assert!(request.first(site, notice));
                assert!(!request.first(site, notice));
            }
        }
        assert!(!request.first(Site::Indirect(u32::MAX), Notice::Unsupported));
        assert!(!request.claimed.load(Relaxed));
    }

    #[test]
    fn table_words_are_buffer_offsets_in_dwords() {
        let mut data = [0; 12];
        data[8] = 32 * 10;
        data[9] = 32 * 80;
        let indices = table_indices(&data, 123 * 4).unwrap();
        assert_eq!(&indices[..6], &[122, 121, 120, 14, 16, 83]);
        assert!(table_indices(&data, 123 * 4 - 1).is_none());
        data[8] += 1;
        assert!(table_indices(&data, u64::MAX).is_none());
        data[8] = u32::MAX - 31;
        assert!(table_indices(&data, u64::MAX).is_none());
    }

    #[test]
    fn stale_or_different_argument_never_confirms_a_binding() {
        let mut args = RootArgs::default();
        args.begin();
        args.change(1, Arg::Table, 100);
        assert_eq!(argument(&args, 1, Arg::Table).unwrap().value, 100);
        assert!(argument(&args, 1, Arg::Srv).is_none());
        args.begin();
        assert!(argument(&args, 1, Arg::Table).is_none());
    }

    #[test]
    fn only_single_sample_single_plane_color_and_bounded_shapes() {
        let mut desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 2560,
            Height: 1440,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R16G16B16A16_FLOAT,
            ..Default::default()
        };
        desc.SampleDesc.Count = 1;
        assert_eq!(shape(desc).unwrap().row, 2560 * 8);
        for invalid in [
            D3D12_RESOURCE_DESC {
                Width: 4097,
                ..desc
            },
            D3D12_RESOURCE_DESC { Height: 0, ..desc },
            D3D12_RESOURCE_DESC {
                MipLevels: 2,
                ..desc
            },
            D3D12_RESOURCE_DESC {
                DepthOrArraySize: 2,
                ..desc
            },
            D3D12_RESOURCE_DESC {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_D24_UNORM_S8_UINT,
                ..desc
            },
        ] {
            assert!(shape(invalid).is_none());
        }
        desc.SampleDesc.Count = 2;
        assert!(shape(desc).is_none());
    }

    #[test]
    fn footprint_ends_on_the_last_real_texel() {
        assert_eq!(last_byte(36, 256, 2, 292), Some(292));
        assert_eq!(last_byte(36, 256, 2, 291), None);
        assert_eq!(last_byte(36, 35, 2, 292), None);
        assert_eq!(last_byte(36, 256, 0, 292), None);
        assert_eq!(last_byte(36, usize::MAX, 2, u64::MAX), None);
    }
}
